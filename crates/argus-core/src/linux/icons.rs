//! Linux `.desktop` metadata and Freedesktop PNG/SVG icon resolver for `MetaStore`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::meta::VersionInfo;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const SVG_TARGET_PX: u32 = 48;
const MAX_SVG_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
struct DesktopApp {
    name: Option<String>,
    comment: Option<String>,
    icon: Option<String>,
}

/// Parsed fields from a Linux `MetaStore` lookup key.
///
/// Plain keys are just an executable path (e.g. `/usr/bin/firefox`).
/// Enriched process keys append `\0`-separated metadata hints:
/// `exe_path\0app=<name>\0cgroup=<stem>\0script=<path>`
#[derive(Debug, Default)]
struct LookupQuery<'a> {
    exe_path: &'a str,
    app_hint: Option<&'a str>,
    cgroup_hint: Option<&'a str>,
    script_hint: Option<&'a str>,
}

fn parse_lookup_query(raw: &str) -> LookupQuery<'_> {
    let mut parts = raw.split('\0');
    let exe_path = parts.next().unwrap_or("");
    let mut q = LookupQuery {
        exe_path,
        ..LookupQuery::default()
    };
    for part in parts {
        if let Some(v) = part.strip_prefix("app=") {
            if !v.is_empty() {
                q.app_hint = Some(v);
            }
        } else if let Some(v) = part.strip_prefix("cgroup=") {
            if !v.is_empty() {
                q.cgroup_hint = Some(v);
            }
        } else if let Some(v) = part.strip_prefix("script=") {
            if !v.is_empty() {
                q.script_hint = Some(v);
            }
        }
    }
    q
}

fn is_generic_runtime(file_name_lower: &str) -> bool {
    matches!(
        file_name_lower,
        "python"
            | "python3"
            | "qtwebengineprocess"
            | "node"
            | "nodejs"
            | "bash"
            | "sh"
            | "dash"
            | "zsh"
            | "fish"
            | "electron"
            | "java"
            | "ruby"
            | "perl"
            | "env"
    ) || file_name_lower.starts_with("python3.")
        || file_name_lower.starts_with("python2.")
}

fn is_dedicated_app_dir(dir: &Path) -> bool {
    let s = dir.to_string_lossy();
    let lower = s.to_lowercase();
    if matches!(
        lower.as_str(),
        "/" | "/bin"
            | "/sbin"
            | "/usr"
            | "/usr/bin"
            | "/usr/sbin"
            | "/usr/local"
            | "/usr/local/bin"
            | "/usr/local/sbin"
            | "/usr/libexec"
            | "/usr/lib"
            | "/opt"
            | "/home"
            | "/tmp"
            | "/var"
    ) {
        return false;
    }
    if lower.ends_with("/.local/bin") || lower.ends_with("/bin") {
        return false;
    }
    // Require at least 3 path components (e.g. /opt/myapp or /home/user/myapp)
    dir.components().count() >= 3
}

pub(crate) struct LinuxIconIndex {
    /// Exact executable path (lowercased) -> DesktopApp
    by_path: HashMap<String, DesktopApp>,
    /// Executable basename, desktop stem, Name, or StartupWMClass (lowercased) -> DesktopApp
    by_name: HashMap<String, DesktopApp>,
    /// Dedicated app directory of `Exec=` (lowercased, trailing slash stripped) -> DesktopApp
    by_exec_dir: HashMap<String, DesktopApp>,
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
            by_exec_dir: HashMap::new(),
            themes: detect_icon_themes(),
            icon_dirs: collect_icon_dirs(),
            icon_cache: HashMap::new(),
        };
        index.scan_desktop_dirs(&collect_desktop_dirs());
        index
    }

    pub(crate) fn resolve(&mut self, raw_key: &str) -> (VersionInfo, Option<Vec<u8>>) {
        let query = parse_lookup_query(raw_key);
        let exe_path = query.exe_path;
        let lower_path = exe_path.to_lowercase();
        let file_name = Path::new(exe_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();

        let generic = is_generic_runtime(&file_name);

        // 1. Look up matching .desktop metadata.
        // Generic runtimes (python, QtWebEngineProcess, node, bash...) prioritize
        // app/cgroup/script hints so wrapper-launched desktop apps get their real
        // icon and display name. Specific executables (lm-studio, firefox...)
        // match by executable path/name first so a mismatched cgroup never
        // overrides their identity.
        let app = if generic {
            self.lookup_by_hints(&query)
                .or_else(|| self.lookup_by_exe(&lower_path, &file_name))
        } else {
            self.lookup_by_exe(&lower_path, &file_name)
                .or_else(|| self.lookup_by_hints(&query))
        };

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

    fn lookup_by_exe(&self, lower_path: &str, file_name: &str) -> Option<DesktopApp> {
        self.by_path
            .get(lower_path)
            .or_else(|| self.by_name.get(file_name))
            .or_else(|| {
                let stripped = file_name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
                (!stripped.is_empty())
                    .then(|| self.by_name.get(stripped))
                    .flatten()
            })
            .cloned()
    }

    fn lookup_by_hints(&self, query: &LookupQuery<'_>) -> Option<DesktopApp> {
        if let Some(app_hint) = query.app_hint {
            let key = app_hint.trim().to_lowercase();
            if let Some(app) = self.by_name.get(&key) {
                return Some(app.clone());
            }
            let hyphenated = key.replace(' ', "-");
            if let Some(app) = self.by_name.get(&hyphenated) {
                return Some(app.clone());
            }
        }
        if let Some(cgroup_hint) = query.cgroup_hint {
            let key = cgroup_hint.trim().to_lowercase();
            if let Some(app) = self.by_name.get(&key) {
                return Some(app.clone());
            }
            if let Some((_, tail)) = key.rsplit_once('.') {
                if let Some(app) = self.by_name.get(tail) {
                    return Some(app.clone());
                }
            }
        }
        if let Some(script_hint) = query.script_hint {
            let lower_script = script_hint.to_lowercase();
            if let Some(app) = self.by_path.get(&lower_script) {
                return Some(app.clone());
            }
            // Walk up parent directories of the script to match a `.desktop`'s Exec= directory
            let mut cur = Path::new(script_hint).parent();
            let mut depth = 0usize;
            while let Some(dir) = cur {
                if depth >= 4 || !is_dedicated_app_dir(dir) {
                    break;
                }
                let dir_key = dir.to_string_lossy().trim_end_matches('/').to_lowercase();
                if let Some(app) = self.by_exec_dir.get(&dir_key) {
                    return Some(app.clone());
                }
                cur = dir.parent();
                depth += 1;
            }
        }
        None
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

    fn register_desktop(&mut self, stem: Option<&str>, parsed: ParsedDesktop) {
        let app = DesktopApp {
            name: parsed.name.clone(),
            comment: parsed.comment,
            icon: parsed.icon,
        };

        // Register by Exec / TryExec path, basename, and dedicated app directory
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
                    if let Some(parent) = p.parent()
                        && is_dedicated_app_dir(parent)
                    {
                        let dir_key = parent
                            .to_string_lossy()
                            .trim_end_matches('/')
                            .to_lowercase();
                        self.by_exec_dir
                            .entry(dir_key)
                            .or_insert_with(|| app.clone());
                    }
                }
                if let Some(base) = p.file_name().and_then(|n| n.to_str()) {
                    self.by_name
                        .entry(base.to_lowercase())
                        .or_insert_with(|| app.clone());
                }
            }
        }

        // Register by Name and StartupWMClass (for --application-name / WM_CLASS matching)
        if let Some(name) = parsed.name.as_deref() {
            self.by_name
                .entry(name.to_lowercase())
                .or_insert_with(|| app.clone());
        }
        if let Some(wm_class) = parsed.startup_wm_class.as_deref() {
            self.by_name
                .entry(wm_class.to_lowercase())
                .or_insert_with(|| app.clone());
        }

        // Register by desktop file stem (e.g. `io.missioncenter.MissionCenter` -> `missioncenter`)
        if let Some(stem) = stem {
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
                let stem = path.file_stem().and_then(|s| s.to_str());
                self.register_desktop(stem, parsed);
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
    startup_wm_class: Option<String>,
}

fn parse_desktop_file(text: &str) -> Option<ParsedDesktop> {
    let mut in_section = false;
    let mut name = None;
    let mut comment = None;
    let mut exec = None;
    let mut try_exec = None;
    let mut icon = None;
    let mut startup_wm_class = None;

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
            "StartupWMClass" if startup_wm_class.is_none() => startup_wm_class = Some(v.to_owned()),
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
        startup_wm_class,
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

fn rasterize_svg_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > MAX_SVG_BYTES {
        return None;
    }
    let opts = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &opts).ok()?;
    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }
    let scale = (SVG_TARGET_PX as f32 / size.width()).min(SVG_TARGET_PX as f32 / size.height());
    let tx = (SVG_TARGET_PX as f32 - size.width() * scale) * 0.5;
    let ty = (SVG_TARGET_PX as f32 - size.height() * scale) * 0.5;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(SVG_TARGET_PX, SVG_TARGET_PX)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

fn read_svg_as_png(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() as usize > MAX_SVG_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    rasterize_svg_bytes(&bytes)
}

fn resolve_snap_icon(exe_path: &str) -> Option<Vec<u8>> {
    let rest = exe_path.strip_prefix("/snap/")?;
    let snap_name = rest.split('/').next()?;
    if snap_name.is_empty() {
        return None;
    }
    let gui_dir = PathBuf::from("/snap").join(snap_name).join("current/meta/gui");
    if let Some(png) = read_valid_png(&gui_dir.join("icon.png")) {
        return Some(png);
    }
    if let Some(png) = read_svg_as_png(&gui_dir.join("icon.svg")) {
        return Some(png);
    }
    let entries = fs::read_dir(&gui_dir).ok()?;
    let mut svg_fallback = None;
    for entry in entries.flatten() {
        let p = entry.path();
        match p.extension().and_then(|e| e.to_str()) {
            Some("png") => {
                if let Some(png) = read_valid_png(&p) {
                    return Some(png);
                }
            }
            Some("svg") if svg_fallback.is_none() => {
                svg_fallback = Some(p);
            }
            _ => {}
        }
    }
    svg_fallback.as_deref().and_then(read_svg_as_png)
}

fn find_icon_png(icon_name: &str, themes: &[String], icon_dirs: &[PathBuf]) -> Option<Vec<u8>> {
    let direct = Path::new(icon_name);
    if direct.is_absolute() {
        if direct.extension().and_then(|e| e.to_str()) == Some("svg") {
            return read_svg_as_png(direct);
        }
        if let Some(png) = read_valid_png(direct) {
            return Some(png);
        }
        if let Some(png) = read_valid_png(&direct.with_extension("png")) {
            return Some(png);
        }
        if let Some(png) = read_svg_as_png(&direct.with_extension("svg")) {
            return Some(png);
        }
        return None;
    }

    let stem = icon_name
        .strip_suffix(".png")
        .or_else(|| icon_name.strip_suffix(".svg"))
        .unwrap_or(icon_name);
    let png_name = format!("{stem}.png");
    let svg_name = format!("{stem}.svg");

    // 1. Direct pixmaps lookup (`/usr/share/pixmaps/<name>.{png,svg}`)
    for base in icon_dirs {
        if let Some(png) = read_valid_png(&base.join(&png_name)) {
            return Some(png);
        }
        if let Some(png) = read_svg_as_png(&base.join(&svg_name)) {
            return Some(png);
        }
    }

    // 2. Freedesktop icon theme hierarchy (PNG sizes first, then scalable SVG per theme)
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
                    if let Some(png) = read_valid_png(&theme_dir.join(size).join(cat).join(&png_name))
                    {
                        return Some(png);
                    }
                    if let Some(png) = read_valid_png(&theme_dir.join(cat).join(size).join(&png_name))
                    {
                        return Some(png);
                    }
                }
            }
            for cat in CATS {
                if let Some(png) = read_svg_as_png(&theme_dir.join("scalable").join(cat).join(&svg_name))
                {
                    return Some(png);
                }
                if let Some(png) = read_svg_as_png(&theme_dir.join(cat).join("scalable").join(&svg_name))
                {
                    return Some(png);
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
StartupWMClass=missioncenter
Type=Application
";
        let parsed = parse_desktop_file(sample).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("Mission Center"));
        assert_eq!(
            parsed.icon.as_deref(),
            Some("io.missioncenter.MissionCenter")
        );
        assert_eq!(parsed.startup_wm_class.as_deref(), Some("missioncenter"));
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

    #[test]
    fn rasterizes_svg_into_valid_png() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="28" fill="#4f46e5"/></svg>"##;
        let png = rasterize_svg_bytes(svg).expect("svg should rasterize to png");
        assert!(png.len() > PNG_MAGIC.len());
        assert_eq!(&png[..8], PNG_MAGIC);
    }

    #[test]
    fn resolves_wrapper_launched_app_via_app_and_script_hints() {
        let mut index = LinuxIconIndex {
            by_path: HashMap::new(),
            by_name: HashMap::new(),
            by_exec_dir: HashMap::new(),
            themes: Vec::new(),
            icon_dirs: Vec::new(),
            icon_cache: HashMap::new(),
        };
        let desktop = parse_desktop_file(
            "\
[Desktop Entry]
Name=Local Shell Control
Exec=/home/user/projects/local-shell-mcp/open-control.sh
Icon=/nonexistent/app-icon.png
",
        )
        .unwrap();
        index.register_desktop(Some("local-shell-control"), desktop);

        // QtWebEngineProcess with --application-name hint
        let (ver_qt, _) =
            index.resolve("/usr/lib/qt6/QtWebEngineProcess\0app=Local Shell Control");
        assert_eq!(ver_qt.description.as_deref(), Some("Local Shell Control"));

        // Python process running script inside the wrapper's project directory
        let (ver_py, _) = index.resolve(
            "/usr/bin/python3.12\0script=/home/user/projects/local-shell-mcp/control-panel/main.py",
        );
        assert_eq!(ver_py.description.as_deref(), Some("Local Shell Control"));

        // Specific exe keeps its own match even if cgroup hint differs
        let lm = parse_desktop_file(
            "\
[Desktop Entry]
Name=LM Studio
Exec=/opt/lm-studio/lm-studio
Icon=lm-studio
",
        )
        .unwrap();
        index.register_desktop(Some("lm-studio"), lm);
        let (ver_lm, _) = index.resolve("/opt/lm-studio/lm-studio\0cgroup=local-shell-control");
        assert_eq!(ver_lm.description.as_deref(), Some("LM Studio"));
    }
}
