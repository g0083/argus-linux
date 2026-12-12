//! Linux process inspector backed by `/proc/<pid>/{fd,fdinfo,maps,task}`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::actions::ActionError;
use crate::inspector::{Entry, Kind, MAX_ENTRIES, Report, Request};

use super::actions::verify_pid_instance;
use super::clock_ticks_per_sec;

fn map_io_error(err: &io::Error) -> ActionError {
    match err.kind() {
        io::ErrorKind::NotFound => ActionError::NotFound,
        io::ErrorKind::PermissionDenied => ActionError::AccessDenied,
        _ => match err.raw_os_error() {
            Some(libc::ENOENT | libc::ESRCH) => ActionError::NotFound,
            Some(libc::EACCES | libc::EPERM) => ActionError::AccessDenied,
            _ => ActionError::Failed,
        },
    }
}

/// Parses octal `flags:` from `/proc/<pid>/fdinfo/<fd>`.
pub(crate) fn parse_fdinfo_flags(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("flags:") {
            return u32::from_str_radix(rest.trim(), 8).ok();
        }
    }
    None
}

fn read_fd_flags(pid: u32, fd_name: &str) -> Option<u32> {
    let text = fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd_name}")).ok()?;
    parse_fdinfo_flags(&text)
}

/// Classifies a `/proc/<pid>/fd/<n>` symlink target into a human-readable object type.
pub(crate) fn classify_fd_target(target: &str) -> &'static str {
    if target.starts_with("socket:") {
        "Socket"
    } else if target.starts_with("pipe:") {
        "Pipe"
    } else if target.starts_with("anon_inode:") {
        "AnonInode"
    } else if target.starts_with("/dev/") {
        "Device"
    } else if target.starts_with('/') {
        "File"
    } else {
        "Fd"
    }
}

fn scan_fds(pid: u32, files_only: bool) -> Result<(Vec<Entry>, bool), ActionError> {
    let dir = format!("/proc/{pid}/fd");
    let entries = fs::read_dir(&dir).map_err(|e| map_io_error(&e))?;
    let mut rows: Vec<(u64, String, Option<u32>)> = Vec::new();
    let mut incomplete = false;

    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(fd_num) = name.parse::<u64>() else {
            continue;
        };
        let target = match fs::read_link(entry.path()) {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        if files_only && !target.starts_with('/') {
            continue;
        }
        let flags = read_fd_flags(pid, &name);
        rows.push((fd_num, target, flags));
        if rows.len() >= MAX_ENTRIES {
            incomplete = true;
            break;
        }
    }

    rows.sort_by_key(|(fd, _, _)| *fd);
    let out = if files_only {
        rows.into_iter()
            .map(|(value, path, access)| Entry::File {
                value,
                path: Some(path),
                access,
            })
            .collect()
    } else {
        rows.into_iter()
            .map(|(value, target, flags)| Entry::Handle {
                value,
                object_type: Some(classify_fd_target(&target).to_owned()),
                name: Some(target),
                access: flags.unwrap_or(0),
            })
            .collect()
    };
    Ok((out, incomplete))
}

/// Parses `/proc/<pid>/maps` into deduplicated file-backed modules `(base, total_size, path)`.
pub(crate) fn parse_maps_modules(text: &str) -> (Vec<Entry>, bool) {
    let mut by_path: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(range) = parts.next() else {
            continue;
        };
        let Some((start_s, end_s)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (
            u64::from_str_radix(start_s, 16),
            u64::from_str_radix(end_s, 16),
        ) else {
            continue;
        };
        let Some(_) = parts.next() else { continue };
        let Some(_) = parts.next() else { continue };
        let Some(_) = parts.next() else { continue };
        let Some(_) = parts.next() else { continue };
        let pathname: String = parts.collect::<Vec<_>>().join(" ");
        if !pathname.starts_with('/') {
            continue;
        }
        let len = end.saturating_sub(start);
        by_path
            .entry(pathname)
            .and_modify(|(base, total)| {
                if start < *base {
                    *base = start;
                }
                *total = total.saturating_add(len);
            })
            .or_insert((start, len));
    }

    let mut modules: Vec<(u64, u32, String)> = by_path
        .into_iter()
        .map(|(path, (base, total))| (base, total.min(u64::from(u32::MAX)) as u32, path))
        .collect();
    modules.sort_by_key(|(base, _, _)| *base);

    let incomplete = modules.len() > MAX_ENTRIES;
    modules.truncate(MAX_ENTRIES);
    let entries = modules
        .into_iter()
        .map(|(base, size, path)| Entry::Module {
            base,
            size: Some(size),
            path: Some(path),
        })
        .collect();
    (entries, incomplete)
}

fn scan_modules(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let text = fs::read_to_string(format!("/proc/{pid}/maps")).map_err(|e| map_io_error(&e))?;
    Ok(parse_maps_modules(&text))
}

fn map_thread_state(ch: char) -> (u32, u32) {
    match ch {
        'R' => (2, 0),
        'S' | 'I' => (5, 0),
        'D' => (5, 1),
        'T' | 't' => (6, 0),
        'Z' | 'X' => (4, 0),
        _ => (0, 0),
    }
}

pub(crate) fn parse_status_switches(text: &str) -> u32 {
    let mut total: u64 = 0;
    for line in text.lines() {
        if let Some(v) = line
            .strip_prefix("voluntary_ctxt_switches:")
            .or_else(|| line.strip_prefix("nonvoluntary_ctxt_switches:"))
        {
            if let Ok(n) = v.trim().parse::<u64>() {
                total = total.saturating_add(n);
            }
        }
    }
    total.min(u64::from(u32::MAX)) as u32
}

pub(crate) fn parse_thread_stat(
    tid: u32,
    stat_text: &str,
    switches: u32,
    hz: u64,
) -> Option<Entry> {
    let rparen = stat_text.rfind(')')?;
    let rest = stat_text.get(rparen + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() < 18 {
        return None;
    }
    let state_ch = fields[0].chars().next().unwrap_or('?');
    let (state, wait_reason) = map_thread_state(state_ch);
    let utime = fields[11].parse::<u64>().unwrap_or(0);
    let stime = fields[12].parse::<u64>().unwrap_or(0);
    let priority = fields[15].parse::<i32>().unwrap_or(0);
    let start = fields
        .get(25)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let cpu_ms = utime
        .saturating_add(stime)
        .saturating_mul(1000)
        .checked_div(hz.max(1))
        .unwrap_or(0);

    Some(Entry::Thread {
        tid,
        start,
        priority,
        state,
        wait_reason,
        cpu_ms,
        switches,
    })
}

fn scan_threads(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let task_dir = format!("/proc/{pid}/task");
    let entries = fs::read_dir(&task_dir).map_err(|e| map_io_error(&e))?;
    let hz = clock_ticks_per_sec().max(1);
    let mut tids: Vec<u32> = Vec::new();
    let mut incomplete = false;

    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Ok(tid) = name.parse::<u32>() {
            tids.push(tid);
        }
    }
    tids.sort_unstable();
    if tids.len() > MAX_ENTRIES {
        tids.truncate(MAX_ENTRIES);
        incomplete = true;
    }

    let mut out = Vec::with_capacity(tids.len());
    for tid in tids {
        let base = Path::new(&task_dir).join(tid.to_string());
        let Ok(stat_text) = fs::read_to_string(base.join("stat")) else {
            incomplete = true;
            continue;
        };
        let switches = fs::read_to_string(base.join("status"))
            .map(|s| parse_status_switches(&s))
            .unwrap_or(0);
        if let Some(entry) = parse_thread_stat(tid, &stat_text, switches, hz) {
            out.push(entry);
        }
    }
    Ok((out, incomplete))
}

/// Runs an on-demand read-only process inspection query on Linux.
pub fn query(request: Request) -> Report {
    if let Err(err) = verify_pid_instance(request.pid, request.create_time) {
        return Report {
            request,
            entries: Vec::new(),
            error: Some(err),
            incomplete: false,
        };
    }

    let result = match request.kind {
        Kind::Files => scan_fds(request.pid, true),
        Kind::Handles => scan_fds(request.pid, false),
        Kind::Modules => scan_modules(request.pid),
        Kind::Threads => scan_threads(request.pid),
    };

    match result {
        Ok((entries, incomplete)) => Report {
            request,
            entries,
            error: None,
            incomplete,
        },
        Err(err) => Report {
            request,
            entries: Vec::new(),
            error: Some(err),
            incomplete: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProcessBirthMs;

    #[test]
    fn parses_fdinfo_flags_and_classifies_targets() {
        let fdinfo = "pos:\t0\nflags:\t02000002\nmnt_id:\t24\n";
        assert_eq!(parse_fdinfo_flags(fdinfo), Some(0o2000002));
        assert_eq!(classify_fd_target("socket:[12345]"), "Socket");
        assert_eq!(classify_fd_target("pipe:[999]"), "Pipe");
        assert_eq!(classify_fd_target("anon_inode:[eventpoll]"), "AnonInode");
        assert_eq!(classify_fd_target("/dev/null"), "Device");
        assert_eq!(classify_fd_target("/usr/lib/libc.so.6"), "File");
    }

    #[test]
    fn parses_maps_into_deduplicated_modules() {
        let maps = "\
555555554000-555555556000 r--p 00000000 08:01 100 /usr/bin/app
555555556000-55555555a000 r-xp 00002000 08:01 100 /usr/bin/app
7f0000000000-7f0000010000 r--p 00000000 08:01 200 /usr/lib/libc.so.6
7fff00000000-7fff00021000 rw-p 00000000 00:00 0 [stack]
";
        let (entries, incomplete) = parse_maps_modules(maps);
        assert!(!incomplete);
        assert_eq!(entries.len(), 2);
        match &entries[0] {
            Entry::Module { base, size, path } => {
                assert_eq!(*base, 0x5555_5555_4000);
                assert_eq!(*size, Some(0x6000));
                assert_eq!(path.as_deref(), Some("/usr/bin/app"));
            }
            _ => panic!("expected Module"),
        }
    }

    #[test]
    fn parses_thread_stat_and_context_switches() {
        let stat = "1234 (worker (1)) R 100 100 100 0 -1 4194304 10 0 0 0 150 50 0 0 20 0 4 0 1000 0 0 0 0 0 0 140737488347136 0 0 0 0 0 0 0 0 17 0 0 0 0 0 0";
        let status = "Name:\tworker\nvoluntary_ctxt_switches:\t120\nnonvoluntary_ctxt_switches:\t30\n";
        let switches = parse_status_switches(status);
        assert_eq!(switches, 150);
        let entry = parse_thread_stat(1234, stat, switches, 100).unwrap();
        match entry {
            Entry::Thread {
                tid,
                priority,
                state,
                wait_reason,
                cpu_ms,
                switches,
                ..
            } => {
                assert_eq!(tid, 1234);
                assert_eq!(priority, 20);
                assert_eq!(state, 2);
                assert_eq!(wait_reason, 0);
                assert_eq!(cpu_ms, 2000);
                assert_eq!(switches, 150);
            }
            _ => panic!("expected Thread"),
        }
    }

    #[test]
    fn queries_current_process_for_all_inspector_kinds() {
        let pid = std::process::id();
        for kind in Kind::ALL {
            let report = query(Request {
                pid,
                create_time: ProcessBirthMs::default(),
                kind,
            });
            assert_eq!(report.error, None, "kind={kind:?}");
            if matches!(kind, Kind::Threads | Kind::Modules | Kind::Handles) {
                assert!(!report.entries.is_empty(), "kind={kind:?} should be non-empty");
            }
        }
    }
}
