//! Linux `.desktop` metadata and Freedesktop PNG icon resolver for `MetaStore`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::meta::VersionInfo;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone)]
struct DesktopApp {
    name: Option<String>,
    comment: Option<String>,
    icon: Option<String>,
}

pub(crate) struct LinuxIconIndex {
    /// Exact executable path (lowercased) -> DesktopApp
    by_path: HashMap<String, DesktopApp>,
    /// Executable basename or desktop stem (lowercased) -> DesktopApp
    by_name: HashMap<String, DesktopApp>,
    /// Active & fallback icon theme names in priority order
    themes: Vec<String>,
    /// Icon search roots (XDG icon dirs + Flatpak + pixmaps)
    icon_dirs: Vec<PathBuf>,
    /// Memoized icon name -> resolved PNG bytes
    icon_cache: HashMap<String, Option<Vec<u8>>>,
}

impl LinuxIconIndex {
    pub(crate) fn build() -> Self {
        let mut index = Self {
            by_path: HashMap::new(),
            by_name: HashMap::new(),
            themes: detect_icon_themes(),
            icon_dirs: collect_icon_dirs(),
            icon_cache: HashMap::new(),
        };
        index.scan_desktop_dirs(&collect_desktop_dirs());
        index
    }

    pub(crate) fn resolve(&mut self, exe_path: &str) -> (VersionInfo, Option<Vec<u8>>) {
        let lower_path = exe_path.to_lowercase();
        let file_name = Path::new(exe_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();

        // 1. Look up matching .desktop metadata
        let app = self
            .by_path
            .get(&lower_path)
            .or_else(|| self.by_name.get(&file_name))
            .or_else(|| {
                // Strip version suffix like `python3.12` -> `python3` -> `python`
                let stripped = file_name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
                (!stripped.is_empty()).then(|| self.by_name.get(stripped)).flatten()
            })
            .cloned();

        let version = match &app {
            Some(a) => VersionInfo {
                description: a.name.clone().or_else(|| a.comment.clone()),
                product_name: a.name.clone(),
                company: None,
                file_version: None,
            },
            None => VersionInfo::default(),
        };

        // 2. Try Snap package icon directly if executable lives under /snap/<pkg>/
        if let Some(png) = resolve_snap_icon(exe_path) {
            return (version, Some(png));
        }

        // 3. Try icon from matched .desktop entry
        if let Some(icon_key) = app.as_ref().and_then(|a| a.icon.as_deref()) {
            if let Some(png) = self.load_icon_png(icon_key) {
                return (version, Some(png));
            }
        }

        // 4. Try well-known Linux executable -> Freedesktop icon name fallbacks
        for candidate in fallback_icon_names(&file_name) {
            if let Some(png) = self.load_icon_png(candidate) {
                return (version, Some(png));
            }
        }

        // 5. Finally try the executable basename itself as an icon name
        if !file_name.is_empty() {
            if let Some(png) = self.load_icon_png(&file_name) {
                return (version, Some(png));
            }
        }

        (version, None)
    }

    fn load_icon_png(&mut self, icon_name: &str) -> Option<Vec<u8>> {
        let key = icon_name.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.icon_cache.get(key) {
            return cached.clone();
        }
        let resolved = find_icon_png(key, &self.themes, &self.icon_dirs);
        self.icon_cache.insert(key.to_owned(), resolved.clone());
        resolved
    }

    fn scan_desktop_dirs(&mut self, dirs: &[PathBuf]) {
        for dir in dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let Ok(text) = fs::read_to_string(&path) else {
                    continue;
                };
                let Some(parsed) = parse_desktop_file(&text) else {
                    continue;
                };
                let app = DesktopApp {
                    name: parsed.name,
                    comment: parsed.comment,
                    icon: parsed.icon,
                };

                // Register by Exec / TryExec path and basename
                for raw_exec in [parsed.exec.as_deref(), parsed.try_exec.as_deref()]
                    .into_iter()
                    .flatten()
                {
                    if let Some(tok) = extract_exec_binary(raw_exec) {
                        let p = Path::new(&tok);
                        if p.is_absolute() {
                            self.by_path
                                .entry(tok.to_lowercase())
                                .or_insert_with(|| app.clone());
                        }
                        if let Some(base) = p.file_name().and_then(|n| n.to_str()) {
                            self.by_name
                                .entry(base.to_lowercase())
                                .or_insert_with(|| app.clone());
                        }
                    }
                }

                // Register by desktop file stem (e.g. `io.missioncenter.MissionCenter` -> `missioncenter`)
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let lower_stem = stem.to_lowercase();
                    self.by_name
                        .entry(lower_stem.clone())
                        .or_insert_with(|| app.clone());
                    if let Some((_, tail)) = lower_stem.rsplit_once('.') {
                        if !tail.is_empty() {
                            self.by_name
                                .entry(tail.to_owned())
                                .or_insert_with(|| app.clone());
                        }
                    }
                }
            }
        }
    }
}

struct ParsedDesktop {
    name: Option<String>,
    comment: Option<String>,
    exec: Option<String>,
    try_exec: Option<String>,
    icon: Option<String>,
}

fn parse_desktop_file(text: &str) -> Option<ParsedDesktop> {
    let mut in_section = false;
    let mut name = None;
    let mut comment = None;
    let mut exec = None;
    let mut try_exec = None;
    let mut icon = None;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == "[Desktop Entry]";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k.trim() {
            "Name" if name.is_none() => name = Some(v.to_owned()),
            "Comment" if comment.is_none() => comment = Some(v.to_owned()),
            "Exec" if exec.is_none() => exec = Some(v.to_owned()),
            "TryExec" if try_exec.is_none() => try_exec = Some(v.to_owned()),
            "Icon" if icon.is_none() => icon = Some(v.to_owned()),
            _ => {}
        }
    }

    if icon.is_none() && name.is_none() {
        return None;
    }

    Some(ParsedDesktop {
        name,
        comment,
        exec,
        try_exec,
        icon,
    })
}

/// Extracts the actual binary token from a `.desktop` `Exec=` line, skipping
/// leading `env KEY=VAL` wrappers or `flatpak run <app>` wrappers.
fn extract_exec_binary(exec: &str) -> Option<String> {
    let tokens = shell_split(exec);
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = tokens[idx].as_str();
        if tok == "env" || tok == "/usr/bin/env" {
            idx += 1;
            while idx < tokens.len() && (tokens[idx].contains('=') || tokens[idx].starts_with('-'))
            {
                idx += 1;
            }
            continue;
        }
        if tok.contains('=') && !tok.starts_with('/') {
            idx += 1;
            continue;
        }
        if tok == "flatpak" || tok.ends_with("/flatpak") {
            // `flatpak run ... <app.id>` -> return app id last segment
            if let Some(app_id) = tokens
                .iter()
                .skip(idx + 1)
                .find(|t| !t.starts_with('-') && *t != "run" && t.contains('.'))
            {
                return Some(app_id.clone());
            }
        }
        return Some(tok.to_owned());
    }
    None
}

fn shell_split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = s.chars();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\'
                    && let Some(next) = chars.next()
                {
                    cur.push(next);
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                } else if ch == '\\'
                    && let Some(next) = chars.next()
                {
                    cur.push(next);
                } else {
                    cur.push(ch);
                }
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn collect_desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        dirs.push(PathBuf::from(xdg).join("applications"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&home).join(".local/share/applications"));
        dirs.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/applications"));
    }
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/var/lib/snapd/desktop/applications"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/applications"));
    dirs
}

fn collect_icon_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        dirs.push(PathBuf::from(xdg).join("icons"));
    } else if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(&home).join(".local/share/icons"));
        dirs.push(PathBuf::from(&home).join(".local/share/flatpak/exports/share/icons"));
    }
    dirs.push(PathBuf::from("/usr/local/share/icons"));
    dirs.push(PathBuf::from("/usr/share/icons"));
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share/icons"));
    dirs.push(PathBuf::from("/usr/share/pixmaps"));
    dirs
}

fn detect_icon_themes() -> Vec<String> {
    let mut themes = Vec::new();
    if let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .output()
        && out.status.success()
    {
        let raw = String::from_utf8_lossy(&out.stdout);
        let theme = raw.trim().trim_matches('\'').trim_matches('"');
        if !theme.is_empty() {
            themes.push(theme.to_owned());
        }
    }
    for fallback in ["Yaru", "Adwaita", "hicolor", "breeze", "Papirus", "gnome"] {
        if !themes.iter().any(|t| t == fallback) {
            themes.push(fallback.to_owned());
        }
    }
    themes
}

fn read_valid_png(path: &Path) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() >= PNG_MAGIC.len() && &bytes[..8] == PNG_MAGIC {
        Some(bytes)
    } else {
        None
    }
}

fn resolve_snap_icon(exe_path: &str) -> Option<Vec<u8>> {
    let rest = exe_path.strip_prefix("/snap/")?;
    let snap_name = rest.split('/').next()?;
    if snap_name.is_empty() {
        return None;
    }
    let gui_dir = PathBuf::from("/snap").join(snap_name).join("current/meta/gui");
    let direct = gui_dir.join("icon.png");
    if let Some(png) = read_valid_png(&direct) {
        return Some(png);
    }
    let entries = fs::read_dir(&gui_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("png") {
            if let Some(png) = read_valid_png(&p) {
                return Some(png);
            }
        }
    }
    None
}

fn find_icon_png(icon_name: &str, themes: &[String], icon_dirs: &[PathBuf]) -> Option<Vec<u8>> {
    let direct = Path::new(icon_name);
    if direct.is_absolute() {
        if let Some(png) = read_valid_png(direct) {
            return Some(png);
        }
        let with_png = direct.with_extension("png");
        if let Some(png) = read_valid_png(&with_png) {
            return Some(png);
        }
        return None;
    }

    let stem = icon_name.strip_suffix(".png").unwrap_or(icon_name);
    let png_name = format!("{stem}.png");

    // 1. Direct pixmaps lookup (`/usr/share/pixmaps/<name>.png`)
    for base in icon_dirs {
        let candidate = base.join(&png_name);
        if let Some(png) = read_valid_png(&candidate) {
            return Some(png);
        }
    }

    // 2. Freedesktop icon theme hierarchy (`<base>/<theme>/<size>/<cat>/<name>.png` and `<cat>/<size>`)
    const SIZES: &[&str] = &["48x48", "32x32", "64x64", "24x24", "128x128", "256x256", "16x16"];
    const CATS: &[&str] = &["apps", "categories", "devices", "places", "status", "mimetypes", "legacy"];

    for theme in themes {
        for base in icon_dirs {
            let theme_dir = base.join(theme);
            if !theme_dir.is_dir() {
                continue;
            }
            for size in SIZES {
                for cat in CATS {
                    let p1 = theme_dir.join(size).join(cat).join(&png_name);
                    if let Some(png) = read_valid_png(&p1) {
                        return Some(png);
                    }
                    let p2 = theme_dir.join(cat).join(size).join(&png_name);
                    if let Some(png) = read_valid_png(&p2) {
                        return Some(png);
                    }
                }
            }
        }
    }

    None
}

fn fallback_icon_names(exe_lower: &str) -> &'static [&'static str] {
    match exe_lower {
        "gnome-shell" => &["org.gnome.Shell", "gnome-shell", "desktop", "preferences-desktop"],
        "gnome-control-center" => &["org.gnome.Settings", "gnome-control-center", "preferences-system"],
        "gnome-terminal-server" | "gnome-terminal" => &["org.gnome.Terminal", "utilities-terminal"],
        "missioncenter" | "missioncenter-magpie-glibc" | "missioncenter-magpie" => {
            &["io.missioncenter.MissionCenter", "utilities-system-monitor"]
        }
        "argus" => &["utilities-system-monitor"],
        "bash" | "zsh" | "fish" | "sh" | "dash" | "tmux" => &["utilities-terminal"],
        "python" | "python3" => &["python", "python3", "text-x-python", "application-x-executable"],
        "qtwebengineprocess" => &["web-browser", "applications-internet"],
        "xorg" | "xwayland" => &["xorg", "video-display"],
        "nautilus" => &["org.gnome.Nautilus", "system-file-manager"],
        "code" => &["vscode", "com.visualstudio.code", "code"],
        "firefox" | "firefox-bin" => &["firefox", "org.mozilla.firefox"],
        "chrome" | "google-chrome" => &["google-chrome", "chromium"],
        "chromium" | "chromium-browser" => &["chromium", "chromium-browser"],
        "systemd" => &["system-run", "preferences-system"],
        _ if exe_lower.starts_with("python3.") => {
            &["python", "python3", "text-x-python", "application-x-executable"]
        }
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_and_extracts_exec_binary() {
        let sample = "\
[Desktop Entry]
Name=Mission Center
Comment=Monitor your CPU, Memory, Disk, Network and GPU usage
Exec=env GDK_BACKEND=wayland /usr/bin/missioncenter --start-hidden
Icon=io.missioncenter.MissionCenter
Type=Application
";
        let parsed = parse_desktop_file(sample).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("Mission Center"));
        assert_eq!(
            parsed.icon.as_deref(),
            Some("io.missioncenter.MissionCenter")
        );
        assert_eq!(
            extract_exec_binary(parsed.exec.as_deref().unwrap()).as_deref(),
            Some("/usr/bin/missioncenter")
        );
    }

    #[test]
    fn extracts_flatpak_app_id_from_exec() {
        assert_eq!(
            extract_exec_binary("/usr/bin/flatpak run --branch=stable io.missioncenter.MissionCenter")
                .as_deref(),
            Some("io.missioncenter.MissionCenter")
        );
    }
}
