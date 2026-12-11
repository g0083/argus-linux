//! On-demand per-process details on Linux from `/proc/<pid>/*`.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::details::{Architecture, Integrity, PriorityClass, ProcessDetails};
use crate::identity::ProcessBirthMs;
use crate::meta::VersionInfo;

use super::actions::read_proc_stat_fields;

fn read_cmdline(pid: u32) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    if raw.is_empty() {
        return None;
    }
    let parts: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn resolve_uid_name(uid: u32) -> String {
    if let Ok(passwd) = fs::read_to_string("/etc/passwd") {
        for line in passwd.lines() {
            let mut cols = line.split(':');
            let Some(name) = cols.next() else { continue };
            let _pw = cols.next();
            let Some(id_str) = cols.next() else { continue };
            if id_str.parse::<u32>().ok() == Some(uid) {
                return name.to_owned();
            }
        }
    }
    format!("uid:{uid}")
}

fn read_uid(pid: u32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Real, Effective, Saved, FS UID; use Effective if present else Real.
            let mut parts = rest.split_whitespace();
            let real = parts.next().and_then(|s| s.parse::<u32>().ok());
            let eff = parts.next().and_then(|s| s.parse::<u32>().ok());
            return eff.or(real);
        }
    }
    None
}

fn read_elf_architecture(exe_path: &Path) -> Option<Architecture> {
    let mut buf = [0u8; 20];
    let mut f = File::open(exe_path).ok()?;
    f.read_exact(&mut buf).ok()?;
    if &buf[0..4] != b"\x7fELF" {
        return None;
    }
    let e_machine = u16::from_le_bytes([buf[18], buf[19]]);
    match e_machine {
        0x3E => Some(Architecture::X64),
        0x03 => Some(Architecture::X86),
        0xB7 => Some(Architecture::Arm64),
        0x28 => Some(Architecture::Arm),
        _ => None,
    }
}

fn nice_to_priority_class(nice: i32) -> PriorityClass {
    if nice >= 15 {
        PriorityClass::Idle
    } else if nice > 0 {
        PriorityClass::BelowNormal
    } else if nice == 0 {
        PriorityClass::Normal
    } else if nice >= -7 {
        PriorityClass::AboveNormal
    } else if nice >= -12 {
        PriorityClass::High
    } else {
        PriorityClass::Realtime
    }
}

pub fn query_instance(
    pid: u32,
    _create_time: ProcessBirthMs,
    path: Option<&str>,
) -> ProcessDetails {
    let proc_dir = Path::new("/proc").join(pid.to_string());
    if !proc_dir.exists() {
        return ProcessDetails {
            pid,
            accessible: false,
            ..ProcessDetails::default()
        };
    }

    let command_line = read_cmdline(pid);
    let uid = read_uid(pid);
    let elevated = uid.map(|u| u == 0);
    let integrity = uid.map(|u| {
        if u == 0 {
            Integrity::High
        } else {
            Integrity::Medium
        }
    });
    let user = uid.map(resolve_uid_name);
    let priority_class = read_proc_stat_fields(pid).map(|(_, _, nice)| nice_to_priority_class(nice));

    let exe_path = fs::read_link(proc_dir.join("exe"))
        .ok()
        .or_else(|| path.map(std::path::PathBuf::from));
    let architecture = exe_path
        .as_deref()
        .and_then(read_elf_architecture)
        .or_else(|| {
            if cfg!(target_arch = "x86_64") {
                Some(Architecture::X64)
            } else if cfg!(target_arch = "aarch64") {
                Some(Architecture::Arm64)
            } else {
                None
            }
        });

    let accessible = command_line.is_some() || uid.is_some();

    ProcessDetails {
        pid,
        accessible,
        command_line,
        user,
        integrity,
        elevated,
        architecture,
        priority_class,
        version: VersionInfo::default(),
    }
}
