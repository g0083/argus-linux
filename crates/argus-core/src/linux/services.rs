//! Linux `systemd` service listing and control via `systemctl`.

use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;

use crate::actions::ActionError;
use crate::services::{ServiceAction, ServiceInfo, StartType};

fn map_start_type(unit_file_state: &str) -> Option<&'static str> {
    match unit_file_state {
        "enabled" | "enabled-runtime" => Some("auto"),
        "static" | "indirect" | "generated" | "transient" | "alias" => Some("manual"),
        "disabled" | "masked" | "masked-runtime" => Some("disabled"),
        _ => None,
    }
}

fn map_state(active: &str, sub: &str) -> &'static str {
    match (active, sub) {
        ("active", "running" | "exited" | "listening" | "mounted" | "plugged") => "running",
        ("activating", _) => "startPending",
        ("deactivating", _) => "stopPending",
        ("reloading", _) => "continuePending",
        ("inactive" | "failed", _) => "stopped",
        ("active", _) => "running",
        _ => "stopped",
    }
}

fn validate_unit_name(name: &str) -> Result<String, ActionError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains('/')
        || trimmed.contains("..")
    {
        return Err(ActionError::Failed);
    }
    if trimmed.ends_with(".service") {
        Ok(trimmed.to_owned())
    } else {
        Ok(format!("{trimmed}.service"))
    }
}

fn parse_unit_files(stdout: &str) -> HashMap<String, &'static str> {
    let mut map = HashMap::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(unit) = parts.next() else {
            continue;
        };
        let Some(state) = parts.next() else {
            continue;
        };
        if let Some(mapped) = map_start_type(state) {
            map.insert(unit.to_owned(), mapped);
        }
    }
    map
}

#[derive(Debug, Default)]
struct UnitShowMeta {
    pid: u32,
    path: Option<Arc<str>>,
    account: Option<Arc<str>>,
}

fn parse_show_output(stdout: &str) -> HashMap<String, UnitShowMeta> {
    let mut map = HashMap::new();
    let mut current_id: Option<String> = None;
    let mut current = UnitShowMeta::default();

    let flush = |id: &mut Option<String>,
                 meta: &mut UnitShowMeta,
                 out: &mut HashMap<String, UnitShowMeta>| {
        if let Some(unit) = id.take() {
            out.insert(unit, std::mem::take(meta));
        }
    };

    for line in stdout.lines() {
        if line.trim().is_empty() {
            flush(&mut current_id, &mut current, &mut map);
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        match key {
            "Id" => {
                if current_id.is_some() {
                    flush(&mut current_id, &mut current, &mut map);
                }
                current_id = Some(val.to_owned());
            }
            "MainPID" => {
                current.pid = val.parse::<u32>().unwrap_or(0);
            }
            "FragmentPath" if !val.is_empty() => {
                current.path = Some(Arc::from(val));
            }
            "User" if !val.is_empty() => {
                current.account = Some(Arc::from(val));
            }
            _ => {}
        }
    }
    flush(&mut current_id, &mut current, &mut map);
    map
}

fn parse_list_units(
    stdout: &str,
    start_types: &HashMap<String, &'static str>,
    show_meta: &HashMap<String, UnitShowMeta>,
) -> Vec<ServiceInfo> {
    let mut services = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut iter = trimmed.split_whitespace();
        let Some(unit) = iter.next() else {
            continue;
        };
        if !unit.ends_with(".service") {
            continue;
        }
        let Some(_load) = iter.next() else {
            continue;
        };
        let Some(active) = iter.next() else {
            continue;
        };
        let Some(sub) = iter.next() else {
            continue;
        };

        // Remainder of line is description.
        let desc = iter.collect::<Vec<_>>().join(" ");
        let state = map_state(active, sub);
        let short_name = unit.strip_suffix(".service").unwrap_or(unit);
        let meta = show_meta.get(unit);

        services.push(ServiceInfo {
            name: short_name.to_owned(),
            display_name: if desc.is_empty() {
                short_name.to_owned()
            } else {
                desc.clone()
            },
            description: if desc.is_empty() {
                None
            } else {
                Some(Arc::from(desc))
            },
            state,
            start_type: start_types.get(unit).copied(),
            pending_start_type: None,
            registry_start_type_allowed: false,
            pid: meta.map_or(0, |m| m.pid),
            path: meta.and_then(|m| m.path.clone()),
            account: meta
                .and_then(|m| m.account.clone())
                .or_else(|| Some(Arc::from("root"))),
            can_stop: state == "running",
            shared: false,
        });
    }
    services.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    services
}

pub fn list() -> Result<Vec<ServiceInfo>, ActionError> {
    let units_out = Command::new("systemctl")
        .args([
            "list-units",
            "--type=service",
            "--all",
            "--no-pager",
            "--no-legend",
            "--plain",
        ])
        .output()
        .map_err(|_| ActionError::Failed)?;

    if !units_out.status.success() {
        return Err(ActionError::Failed);
    }

    let files_out = Command::new("systemctl")
        .args([
            "list-unit-files",
            "--type=service",
            "--no-pager",
            "--no-legend",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let units_stdout = String::from_utf8_lossy(&units_out.stdout);
    let start_types = parse_unit_files(&files_out);

    // Collect running/active unit names to fetch MainPID, User, FragmentPath in one call.
    let active_units: Vec<&str> = units_stdout
        .lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let unit = it.next()?;
            let _load = it.next()?;
            let active = it.next()?;
            if unit.ends_with(".service") && active == "active" {
                Some(unit)
            } else {
                None
            }
        })
        .collect();

    let show_meta = if !active_units.is_empty() {
        let mut cmd = Command::new("systemctl");
        cmd.args([
            "show",
            "--no-pager",
            "--property=Id,MainPID,FragmentPath,User",
        ]);
        cmd.args(&active_units);
        cmd.output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_show_output(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    Ok(parse_list_units(&units_stdout, &start_types, &show_meta))
}

fn run_systemctl(args: &[&str]) -> Result<(), ActionError> {
    let out = Command::new("systemctl")
        .args(args)
        .output()
        .map_err(|_| ActionError::Failed)?;

    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("access denied")
        || lower.contains("interactive authentication required")
        || lower.contains("permission denied")
        || lower.contains("authentication is required")
    {
        Err(ActionError::AccessDenied)
    } else if lower.contains("not found") || lower.contains("not loaded") {
        Err(ActionError::NotFound)
    } else {
        Err(ActionError::Failed)
    }
}

fn run_systemctl_with_elevation(verb: &str, unit: &str) -> Result<(), ActionError> {
    match run_systemctl(&[verb, "--no-ask-password", unit]) {
        Err(ActionError::AccessDenied) => {
            let has_gui = std::env::var_os("DISPLAY").is_some()
                || std::env::var_os("WAYLAND_DISPLAY").is_some();
            if !has_gui || !std::path::Path::new("/usr/bin/pkexec").is_file() {
                return Err(ActionError::AccessDenied);
            }
            let output = Command::new("/usr/bin/pkexec")
                .args(["/usr/bin/systemctl", verb, unit])
                .output()
                .map_err(|_| ActionError::AccessDenied)?;
            if output.status.success() {
                Ok(())
            } else if matches!(output.status.code(), Some(126 | 127)) {
                Err(ActionError::AccessDenied)
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
                if stderr.contains("not found") || stderr.contains("not loaded") {
                    Err(ActionError::NotFound)
                } else if stderr.contains("access denied") || stderr.contains("permission denied") {
                    Err(ActionError::AccessDenied)
                } else {
                    Err(ActionError::Failed)
                }
            }
        }
        other => other,
    }
}

pub fn control(name: &str, action: ServiceAction) -> Result<(), ActionError> {
    let unit = validate_unit_name(name)?;
    let verb = match action {
        ServiceAction::Start => "start",
        ServiceAction::Stop => "stop",
        ServiceAction::Restart => "restart",
    };
    run_systemctl_with_elevation(verb, &unit)
}

pub fn set_start_type(name: &str, start_type: StartType) -> Result<(), ActionError> {
    let unit = validate_unit_name(name)?;
    let verb = match start_type {
        StartType::Auto | StartType::AutoDelayed => "enable",
        StartType::Manual | StartType::Disabled => "disable",
    };
    run_systemctl_with_elevation(verb, &unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_systemctl_outputs_into_service_info() {
        let unit_files = "\
ssh.service enabled enabled
cron.service enabled enabled
cups.service disabled enabled
systemd-journald.service static -
";
        let units = "\
ssh.service loaded active running OpenBSD Secure Shell server
cups.service loaded inactive dead CUPS Scheduler
systemd-journald.service loaded active running Journal Service
";
        let show = "\
Id=ssh.service
MainPID=1024
FragmentPath=/usr/lib/systemd/system/ssh.service
User=

Id=systemd-journald.service
MainPID=412
FragmentPath=/usr/lib/systemd/system/systemd-journald.service
User=root
";
        let st = parse_unit_files(unit_files);
        let meta = parse_show_output(show);
        let list = parse_list_units(units, &st, &meta);

        assert_eq!(list.len(), 3);
        let ssh = list.iter().find(|s| s.name == "ssh").unwrap();
        assert_eq!(ssh.state, "running");
        assert_eq!(ssh.start_type, Some("auto"));
        assert_eq!(ssh.pid, 1024);
        assert_eq!(
            ssh.path.as_deref(),
            Some("/usr/lib/systemd/system/ssh.service")
        );
        assert!(ssh.can_stop);

        let cups = list.iter().find(|s| s.name == "cups").unwrap();
        assert_eq!(cups.state, "stopped");
        assert_eq!(cups.start_type, Some("disabled"));
        assert_eq!(cups.pid, 0);
        assert!(!cups.can_stop);
    }

    #[test]
    fn validates_unit_names() {
        assert_eq!(validate_unit_name("ssh").unwrap(), "ssh.service");
        assert_eq!(validate_unit_name("ssh.service").unwrap(), "ssh.service");
        assert!(validate_unit_name("--flag").is_err());
        assert!(validate_unit_name("../etc").is_err());
        assert!(validate_unit_name("bad unit").is_err());
    }
}
