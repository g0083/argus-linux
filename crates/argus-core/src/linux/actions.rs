//! Linux process control operations via POSIX signals and `setpriority`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;

use crate::actions::{ActionError, Priority, TreeKillReport};
use crate::identity::{BirthTime, ProcessBirthMs};

use super::{clock_ticks_per_sec, read_boot_time_secs};

fn map_errno(err: io::Error) -> ActionError {
    match err.raw_os_error() {
        Some(libc::ESRCH) => ActionError::NotFound,
        Some(libc::EPERM) | Some(libc::EACCES) => ActionError::AccessDenied,
        _ => ActionError::Failed,
    }
}

/// Reads `(ppid, start_ticks, nice)` from `/proc/<pid>/stat`.
pub(crate) fn read_proc_stat_fields(pid: u32) -> Option<(u32, u64, i32)> {
    let text = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = text.rfind(')')?;
    let rest = text.get(rparen + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After `comm`: 0=state, 1=ppid, ..., 16=nice, ..., 19=starttime
    if fields.len() < 20 {
        return None;
    }
    let ppid = fields[1].parse::<u32>().ok()?;
    let nice = fields[16].parse::<i32>().ok()?;
    let start_ticks = fields[19].parse::<u64>().ok()?;
    Some((ppid, start_ticks, nice))
}

fn process_birth_ms(start_ticks: u64) -> Option<i64> {
    let boot = read_boot_time_secs()?;
    let hz = clock_ticks_per_sec().max(1);
    let secs = boot.saturating_add(start_ticks / hz);
    let rem_ms = ((start_ticks % hz) * 1000) / hz;
    Some((secs as i64).saturating_mul(1000).saturating_add(rem_ms as i64))
}

pub(crate) fn verify_pid_instance(pid: u32, create_time: ProcessBirthMs) -> Result<(), ActionError> {
    let Some((_, start_ticks, _)) = read_proc_stat_fields(pid) else {
        return Err(ActionError::NotFound);
    };
    if let BirthTime::Verified(expected) = create_time.birth() {
        if let Some(actual_ms) = process_birth_ms(start_ticks) {
            if (actual_ms - expected.get()).abs() > 5_000 {
                return Err(ActionError::NotFound);
            }
        }
    }
    Ok(())
}


fn can_use_pkexec() -> bool {
    let has_gui = std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    has_gui && std::path::Path::new("/usr/bin/pkexec").is_file()
}

fn run_pkexec(program: &str, args: &[&str]) -> Result<(), ActionError> {
    if !can_use_pkexec() {
        return Err(ActionError::AccessDenied);
    }
    let output = std::process::Command::new("/usr/bin/pkexec")
        .arg(program)
        .args(args)
        .output()
        .map_err(|_| ActionError::AccessDenied)?;
    if output.status.success() {
        Ok(())
    } else if matches!(output.status.code(), Some(126 | 127)) {
        Err(ActionError::AccessDenied)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if stderr.contains("no such process") {
            Err(ActionError::NotFound)
        } else {
            Err(ActionError::Failed)
        }
    }
}

fn send_signal(pid: u32, sig: libc::c_int) -> Result<(), ActionError> {
    if pid == 0 || pid == 1 || pid == std::process::id() {
        return Err(ActionError::Refused);
    }
    // SAFETY: `kill` with a positive PID and valid signal number has no memory safety preconditions.
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    if rc == 0 {
        Ok(())
    } else {
        let err = map_errno(io::Error::last_os_error());
        if err == ActionError::AccessDenied {
            let sig_arg = format!("-{sig}");
            let pid_arg = pid.to_string();
            let kill_bin = if std::path::Path::new("/usr/bin/kill").is_file() {
                "/usr/bin/kill"
            } else {
                "/bin/kill"
            };
            return run_pkexec(kill_bin, &[&sig_arg, &pid_arg]);
        }
        Err(err)
    }
}

pub fn terminate(pid: u32, create_time: ProcessBirthMs, force: bool) -> Result<(), ActionError> {
    if pid == 0 || pid == 1 || pid == std::process::id() {
        return Err(ActionError::Refused);
    }
    verify_pid_instance(pid, create_time)?;
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    send_signal(pid, sig)
}

pub fn terminate_tree(pid: u32, create_time: ProcessBirthMs) -> Result<TreeKillReport, ActionError> {
    if pid == 0 || pid == 1 || pid == std::process::id() {
        return Err(ActionError::Refused);
    }
    verify_pid_instance(pid, create_time)?;

    // Build parent -> children map from `/proc/[pid]/stat`.
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(child_pid) = name.parse::<u32>() else {
                continue;
            };
            if let Some((ppid, _, _)) = read_proc_stat_fields(child_pid) {
                children_map.entry(ppid).or_default().push(child_pid);
            }
        }
    }

    // Collect descendants in post-order (children before parent).
    let mut order = Vec::new();
    let mut visited = HashSet::new();
    let mut stack: Vec<(u32, bool)> = vec![(pid, false)];
    while let Some((curr, expanded)) = stack.pop() {
        if expanded {
            order.push(curr);
            continue;
        }
        if !visited.insert(curr) {
            continue;
        }
        stack.push((curr, true));
        if let Some(kids) = children_map.get(&curr) {
            for &kid in kids {
                if !visited.contains(&kid) {
                    stack.push((kid, false));
                }
            }
        }
    }

    let mut report = TreeKillReport {
        terminated: 0,
        failed: 0,
        criticality_unknown: 0,
        service_outdated: false,
    };

    for target in order {
        if target == pid {
            send_signal(target, libc::SIGTERM)?;
            report.terminated += 1;
        } else {
            match send_signal(target, libc::SIGTERM) {
                Ok(()) | Err(ActionError::NotFound) => report.terminated += 1,
                Err(_) => report.failed += 1,
            }
        }
    }
    Ok(report)
}

pub(crate) fn priority_to_nice(priority: Priority) -> i32 {
    match priority {
        Priority::Idle => 19,
        Priority::BelowNormal => 5,
        Priority::Normal => 0,
        Priority::AboveNormal => -5,
        Priority::High => -10,
        Priority::Realtime => -15,
    }
}

pub(crate) fn nice_to_priority(nice: i32) -> Priority {
    if nice >= 15 {
        Priority::Idle
    } else if nice > 0 {
        Priority::BelowNormal
    } else if nice == 0 {
        Priority::Normal
    } else if nice >= -7 {
        Priority::AboveNormal
    } else if nice >= -12 {
        Priority::High
    } else {
        Priority::Realtime
    }
}

pub fn set_priority(
    pid: u32,
    create_time: ProcessBirthMs,
    priority: Priority,
) -> Result<Priority, ActionError> {
    if pid == 0 || pid == 1 {
        return Err(ActionError::Refused);
    }
    verify_pid_instance(pid, create_time)?;
    let nice = priority_to_nice(priority);
    // SAFETY: `setpriority` with `PRIO_PROCESS` and a valid PID has no memory safety preconditions.
    let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
    if rc != 0 {
        let err = map_errno(io::Error::last_os_error());
        if err == ActionError::AccessDenied {
            let nice_arg = nice.to_string();
            let pid_arg = pid.to_string();
            run_pkexec("/usr/bin/renice", &["-n", &nice_arg, "-p", &pid_arg])?;
        } else {
            return Err(err);
        }
    }
    let actual_nice = read_proc_stat_fields(pid).map(|(_, _, n)| n).unwrap_or(nice);
    Ok(nice_to_priority(actual_nice))
}

pub fn set_efficiency_mode(
    pid: u32,
    create_time: ProcessBirthMs,
    on: bool,
) -> Result<(), ActionError> {
    let target = if on { Priority::Idle } else { Priority::Normal };
    set_priority(pid, create_time, target).map(|_| ())
}

pub fn set_suspended(
    pid: u32,
    create_time: ProcessBirthMs,
    suspend: bool,
) -> Result<(), ActionError> {
    if pid == 0 || pid == 1 || pid == std::process::id() {
        return Err(ActionError::Refused);
    }
    verify_pid_instance(pid, create_time)?;
    let sig = if suspend { libc::SIGSTOP } else { libc::SIGCONT };
    send_signal(pid, sig)
}
