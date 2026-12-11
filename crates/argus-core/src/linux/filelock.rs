//! Linux open-file / folder locker detection via `/proc/<pid>/fd/*` and `/proc/<pid>/cwd`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::actions::ActionError;
use crate::filelock::{LockReport, Locker};
use crate::identity::ProcessBirthMs;

fn normalize_target(raw: &str) -> PathBuf {
    let p = Path::new(raw);
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn path_matches(open_path: &Path, targets: &[PathBuf]) -> bool {
    targets
        .iter()
        .any(|t| open_path == t || open_path.starts_with(t))
}

pub fn find_lockers(paths: &[String]) -> Result<LockReport, ActionError> {
    if paths.is_empty() {
        return Ok(LockReport::default());
    }
    let targets: Vec<PathBuf> = paths.iter().map(|p| normalize_target(p)).collect();
    let mut by_pid: HashMap<u32, Locker> = HashMap::new();

    let Ok(entries) = fs::read_dir("/proc") else {
        return Ok(LockReport {
            files_checked: targets.len(),
            ..LockReport::default()
        });
    };

    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let proc_path = entry.path();
        let mut matched_count = 0usize;
        let mut sample_path: Option<String> = None;

        if let Ok(fds) = fs::read_dir(proc_path.join("fd")) {
            for fd in fds.flatten() {
                if let Ok(target) = fs::read_link(fd.path()) {
                    if path_matches(&target, &targets) {
                        matched_count += 1;
                        if sample_path.is_none() {
                            sample_path = Some(target.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
        if let Ok(cwd) = fs::read_link(proc_path.join("cwd")) {
            if path_matches(&cwd, &targets) {
                matched_count += 1;
                if sample_path.is_none() {
                    sample_path = Some(cwd.to_string_lossy().into_owned());
                }
            }
        }

        if matched_count > 0 {
            let app_name = fs::read_to_string(proc_path.join("comm"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("pid:{pid}"));
            by_pid.insert(
                pid,
                Locker {
                    pid,
                    create_time: ProcessBirthMs::PENDING,
                    app_name,
                    service: None,
                    kind: "other".into(),
                    handle_count: matched_count,
                    handle_path: sample_path,
                },
            );
        }
    }

    let mut lockers: Vec<Locker> = by_pid.into_values().collect();
    lockers.sort_by_key(|l| l.pid);

    Ok(LockReport {
        lockers,
        files_checked: targets.len(),
        unchecked: 0,
        truncated: false,
        handles: None,
        restart_error: None,
    })
}
