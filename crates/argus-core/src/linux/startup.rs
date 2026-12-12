//! Linux XDG autostart entries (`~/.config/autostart` and `/etc/xdg/autostart`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::actions::ActionError;
use crate::startup::StartupItem;

const SYSTEM_AUTOSTART_DIR: &str = "/etc/xdg/autostart";

fn user_autostart_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("autostart"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("autostart"))
}

#[derive(Debug, Default, Clone)]
struct DesktopEntry {
    name: Option<String>,
    exec: Option<String>,
    try_exec: Option<String>,
    comment: Option<String>,
    hidden: Option<bool>,
    gnome_enabled: Option<bool>,
}

fn parse_desktop_entry(text: &str) -> DesktopEntry {
    let mut entry = DesktopEntry::default();
    let mut in_section = false;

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
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Name" if entry.name.is_none() => entry.name = Some(val.to_owned()),
            "Exec" => entry.exec = Some(val.to_owned()),
            "TryExec" => entry.try_exec = Some(val.to_owned()),
            "Comment" if entry.comment.is_none() => entry.comment = Some(val.to_owned()),
            "Hidden" => entry.hidden = Some(val.eq_ignore_ascii_case("true")),
            "X-GNOME-Autostart-enabled" => {
                entry.gnome_enabled = Some(val.eq_ignore_ascii_case("true"))
            }
            _ => {}
        }
    }

    entry
}

fn first_exec_token(exec: &str) -> Option<String> {
    let mut chars = exec.trim().chars().peekable();
    let mut token = String::new();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\'
                    && let Some(next) = chars.next()
                {
                    token.push(next);
                } else {
                    token.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !token.is_empty() {
                        break;
                    }
                } else if ch == '\\'
                    && let Some(next) = chars.next()
                {
                    token.push(next);
                } else {
                    token.push(ch);
                }
            }
        }
    }

    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn resolve_executable(token: &str) -> (Option<String>, bool) {
    let p = Path::new(token);
    if p.is_absolute() {
        let exists = p.exists();
        return (Some(token.to_owned()), exists);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(token);
            if candidate.is_file() {
                return (Some(candidate.to_string_lossy().into_owned()), true);
            }
        }
    }
    (Some(token.to_owned()), false)
}

fn build_item(
    file_name: &str,
    entry: DesktopEntry,
    location: &'static str,
    machine: bool,
) -> Option<StartupItem> {
    let command = entry.exec.clone().unwrap_or_default();
    if command.is_empty() && entry.name.is_none() {
        return None;
    }

    let enabled = !entry.hidden.unwrap_or(false) && entry.gnome_enabled.unwrap_or(true);
    let exec_candidate = entry
        .try_exec
        .as_deref()
        .or_else(|| first_exec_token(&command).as_deref().map(|_| ""))
        .and_then(|_| {
            entry
                .try_exec
                .clone()
                .or_else(|| first_exec_token(&command))
        });

    let (path, exists) = match exec_candidate {
        Some(tok) => resolve_executable(&tok),
        None => (None, false),
    };

    let fallback_name = file_name.strip_suffix(".desktop").unwrap_or(file_name);
    let name = entry.name.unwrap_or_else(|| fallback_name.to_owned());

    Some(StartupItem {
        id: format!("{location}|{file_name}"),
        name,
        entry: file_name.to_owned(),
        command,
        path,
        location,
        machine,
        enabled,
        blocked: None,
        exists,
        publisher: None,
        description: entry.comment,
        icon: None,
    })
}

fn read_dir_entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            out.push((name.to_owned(), path));
        }
    }
    out
}

pub fn list(meta: &crate::MetaStore) -> Vec<StartupItem> {
    let mut items: BTreeMap<String, StartupItem> = BTreeMap::new();
    let mut user_overrides: HashSet<String> = HashSet::new();

    if let Some(user_dir) = user_autostart_dir() {
        for (file_name, path) in read_dir_entries(&user_dir) {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let parsed = parse_desktop_entry(&text);
            user_overrides.insert(file_name.clone());
            if let Some(item) = build_item(&file_name, parsed, "userFolder", false) {
                items.insert(file_name, item);
            }
        }
    }

    let sys_dir = Path::new(SYSTEM_AUTOSTART_DIR);
    for (file_name, path) in read_dir_entries(sys_dir) {
        if user_overrides.contains(&file_name) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let parsed = parse_desktop_entry(&text);
        if let Some(item) = build_item(&file_name, parsed, "commonFolder", true) {
            items.insert(file_name, item);
        }
    }

    let mut result: Vec<StartupItem> = items
        .into_values()
        .map(|mut item| {
            if let Some(p) = item.path.as_deref() {
                item.icon = meta.get_or_request(p).and_then(|m| m.icon);
            }
            item
        })
        .collect();
    result.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    result
}

fn validate_desktop_filename(name: &str) -> Result<(), ActionError> {
    if name.is_empty()
        || !name.ends_with(".desktop")
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        return Err(ActionError::Failed);
    }
    Ok(())
}

fn rewrite_desktop_enabled(text: &str, enabled: bool) -> String {
    let hidden_val = if enabled { "false" } else { "true" };
    let gnome_val = if enabled { "true" } else { "false" };

    let mut out = Vec::new();
    let mut in_section = false;
    let mut saw_section = false;
    let mut wrote_hidden = false;
    let mut wrote_gnome = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_section {
                if !wrote_hidden {
                    out.push(format!("Hidden={hidden_val}"));
                    wrote_hidden = true;
                }
                if !wrote_gnome {
                    out.push(format!("X-GNOME-Autostart-enabled={gnome_val}"));
                    wrote_gnome = true;
                }
            }
            in_section = trimmed == "[Desktop Entry]";
            if in_section {
                saw_section = true;
            }
            out.push(line.to_owned());
            continue;
        }

        if in_section {
            if let Some((key, _)) = trimmed.split_once('=') {
                match key.trim() {
                    "Hidden" => {
                        out.push(format!("Hidden={hidden_val}"));
                        wrote_hidden = true;
                        continue;
                    }
                    "X-GNOME-Autostart-enabled" => {
                        out.push(format!("X-GNOME-Autostart-enabled={gnome_val}"));
                        wrote_gnome = true;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        out.push(line.to_owned());
    }

    if !saw_section {
        out.push("[Desktop Entry]".into());
        out.push("Type=Application".into());
    }
    if !wrote_hidden {
        out.push(format!("Hidden={hidden_val}"));
    }
    if !wrote_gnome {
        out.push(format!("X-GNOME-Autostart-enabled={gnome_val}"));
    }

    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<(), ActionError> {
    let Some((location, file_name)) = id.split_once('|') else {
        return Err(ActionError::Failed);
    };
    validate_desktop_filename(file_name)?;

    let user_dir = user_autostart_dir().ok_or(ActionError::Failed)?;
    let user_path = user_dir.join(file_name);
    let sys_path = Path::new(SYSTEM_AUTOSTART_DIR).join(file_name);

    let source_path = match location {
        "userFolder" => {
            if user_path.exists() {
                user_path.clone()
            } else if sys_path.exists() {
                sys_path
            } else {
                return Err(ActionError::NotFound);
            }
        }
        "commonFolder" => {
            if user_path.exists() {
                user_path.clone()
            } else if sys_path.exists() {
                sys_path
            } else {
                return Err(ActionError::NotFound);
            }
        }
        _ => return Err(ActionError::Failed),
    };

    let text = fs::read_to_string(&source_path).map_err(|_| ActionError::Failed)?;
    let updated = rewrite_desktop_enabled(&text, enabled);

    fs::create_dir_all(&user_dir).map_err(|_| ActionError::Failed)?;
    fs::write(&user_path, updated).map_err(|_| ActionError::Failed)
}

pub fn delete(id: &str) -> Result<(), ActionError> {
    let Some((location, file_name)) = id.split_once('|') else {
        return Err(ActionError::Failed);
    };
    validate_desktop_filename(file_name)?;

    let target = match location {
        "userFolder" => user_autostart_dir()
            .ok_or(ActionError::Failed)?
            .join(file_name),
        "commonFolder" => Path::new(SYSTEM_AUTOSTART_DIR).join(file_name),
        _ => return Err(ActionError::Failed),
    };

    match fs::remove_file(&target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ActionError::NotFound),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(ActionError::AccessDenied),
        Err(_) => Err(ActionError::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_entry_and_toggles_enabled() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=Argus Monitor
Comment=System monitor
Exec=\"/usr/bin/env\" argus --minimized
Hidden=false
X-GNOME-Autostart-enabled=true
";
        let entry = parse_desktop_entry(sample);
        assert_eq!(entry.name.as_deref(), Some("Argus Monitor"));
        assert_eq!(entry.comment.as_deref(), Some("System monitor"));
        assert_eq!(entry.hidden, Some(false));
        assert_eq!(entry.gnome_enabled, Some(true));
        assert_eq!(
            first_exec_token(entry.exec.as_deref().unwrap()).as_deref(),
            Some("/usr/bin/env")
        );

        let disabled = rewrite_desktop_enabled(sample, false);
        let parsed_disabled = parse_desktop_entry(&disabled);
        assert_eq!(parsed_disabled.hidden, Some(true));
        assert_eq!(parsed_disabled.gnome_enabled, Some(false));

        let reenabled = rewrite_desktop_enabled(&disabled, true);
        let parsed_reenabled = parse_desktop_entry(&reenabled);
        assert_eq!(parsed_reenabled.hidden, Some(false));
        assert_eq!(parsed_reenabled.gnome_enabled, Some(true));
    }

    #[test]
    fn rejects_path_traversal_in_desktop_name() {
        assert!(validate_desktop_filename("../evil.desktop").is_err());
        assert!(validate_desktop_filename("foo/bar.desktop").is_err());
        assert!(validate_desktop_filename("not-a-desktop").is_err());
        assert!(validate_desktop_filename("good-app.desktop").is_ok());
    }
}
