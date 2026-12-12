//! Linux process enumeration and per-process CPU/memory/I/O rates from `/proc`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::collector::ProcessSource;
use crate::identity::ProcessBirthMs;
use crate::meta::{FileMeta, MetaStore};
use crate::process::{Facts, ProcessCounters, ProcessRow};
use crate::system::CycleUsage;

use super::{clock_ticks_per_sec, page_size_bytes, read_boot_time_secs};

#[derive(Clone, Debug)]
struct ProcStat {
    comm: String,
    state: char,
    ppid: u32,
    minflt: u64,
    majflt: u64,
    utime: u64,
    stime: u64,
    priority: i32,
    threads: u32,
    starttime: u64,
    vsize: u64,
    rss_pages: u64,
}

fn parse_proc_stat_file(text: &str) -> Option<ProcStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = text[open + 1..close].to_owned();
    let rest = text.get(close + 2..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() < 22 {
        return None;
    }
    let state = fields[0].chars().next().unwrap_or('?');
    let ppid = fields[1].parse().unwrap_or(0);
    let minflt = fields[7].parse().unwrap_or(0);
    let majflt = fields[9].parse().unwrap_or(0);
    let utime = fields[11].parse().unwrap_or(0);
    let stime = fields[12].parse().unwrap_or(0);
    let priority = fields[15].parse().unwrap_or(20);
    let threads = fields[17].parse().unwrap_or(1);
    let starttime = fields[19].parse().unwrap_or(0);
    let vsize = fields[20].parse().unwrap_or(0);
    let rss_pages = fields[21].parse::<i64>().unwrap_or(0).max(0) as u64;

    Some(ProcStat {
        comm,
        state,
        ppid,
        minflt,
        majflt,
        utime,
        stime,
        priority,
        threads,
        starttime,
        vsize,
        rss_pages,
    })
}

#[derive(Default)]
struct ProcStatusInfo {
    euid: Option<u32>,
    vm_data_bytes: u64,
    vm_swap_bytes: u64,
    rss_anon_bytes: Option<u64>,
}

fn parse_proc_status(text: &str) -> ProcStatusInfo {
    let mut info = ProcStatusInfo::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            info.euid = rest
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<u32>().ok());
        } else if let Some(rest) = line.strip_prefix("VmData:") {
            if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                info.vm_data_bytes = kb.saturating_mul(1024);
            }
        } else if let Some(rest) = line.strip_prefix("VmSwap:") {
            if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                info.vm_swap_bytes = kb.saturating_mul(1024);
            }
        } else if let Some(rest) = line.strip_prefix("RssAnon:") {
            if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse::<u64>().ok()) {
                info.rss_anon_bytes = Some(kb.saturating_mul(1024));
            }
        }
    }
    info
}

fn parse_smaps_rollup_pss(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .map(|kb| kb.saturating_mul(1024));
        }
    }
    None
}

fn read_proc_pss_bytes(proc_dir: &Path) -> Option<u64> {
    let text = fs::read_to_string(proc_dir.join("smaps_rollup")).ok()?;
    parse_smaps_rollup_pss(&text)
}

#[derive(Clone, Copy, Default)]
struct ProcIo {
    rchar: u64,
    wchar: u64,
    read_bytes: u64,
    write_bytes: u64,
}

fn read_proc_io(proc_dir: &Path) -> Option<ProcIo> {
    let text = fs::read_to_string(proc_dir.join("io")).ok()?;
    let mut io = ProcIo::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let Ok(val) = v.trim().parse::<u64>() else {
            continue;
        };
        match k {
            "rchar" => io.rchar = val,
            "wchar" => io.wchar = val,
            "read_bytes" => io.read_bytes = val,
            "write_bytes" => io.write_bytes = val,
            _ => {}
        }
    }
    Some(io)
}

fn read_cmdline(proc_dir: &Path) -> Option<Arc<str>> {
    let bytes = fs::read(proc_dir.join("cmdline")).ok()?;
    if bytes.is_empty() {
        return None;
    }
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(Arc::from(parts.join(" ")))
    }
}

fn read_exe_path(proc_dir: &Path) -> Option<Arc<str>> {
    let path = fs::read_link(proc_dir.join("exe")).ok()?;
    let s = path.to_string_lossy();
    let trimmed = s.strip_suffix(" (deleted)").unwrap_or(&s);
    if trimmed.is_empty() {
        None
    } else {
        Some(Arc::from(trimmed))
    }
}

fn count_fds(proc_dir: &Path) -> u32 {
    fs::read_dir(proc_dir.join("fd"))
        .map(|rd| rd.count() as u32)
        .unwrap_or(0)
}

fn host_arch_label() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        "arm" => "arm",
        _ => "x64",
    }
}

/// Returns true if a Linux process's `/proc/<pid>/cgroup` belongs to a desktop
/// application scope/slice (GNOME/KDE `.scope`, Flatpak app scope, Snap app
/// scope, or GNOME Terminal slice), excluding known background helper daemons.
fn is_desktop_app_cgroup(cgroup_text: &str, comm: &str) -> bool {
    const EXCLUDED_COMMS: &[&str] = &[
        "bwrap",
        "flatpak-spawn",
        "crashhelper",
        "forkserver",
        "snapd-desktop-i",
        "snapd-desktop-integration",
        "xdg-desktop-por",
        "xdg-desktop-portal",
        "xdg-desktop-portal-gnome",
        "xdg-desktop-portal-gtk",
        "at-spi-bus-laun",
        "at-spi2-registr",
        "evolution-alarm",
    ];
    let comm_lower = comm.to_lowercase();
    if EXCLUDED_COMMS.iter().any(|&ex| comm_lower == ex || comm_lower.starts_with(ex)) {
        return false;
    }

    for line in cgroup_text.lines() {
        let Some(path) = line.splitn(3, ':').nth(2) else {
            continue;
        };
        if !path.contains("/app.slice/") {
            continue;
        }
        let unit = path.rsplit('/').next().unwrap_or("");
        // Exclude background portal/helper services inside app.slice
        if unit.starts_with("flatpak-session-helper")
            || unit.starts_with("xdg-")
            || unit.starts_with("at-spi")
            || unit.starts_with("gvfs")
            || unit.starts_with("snap.snapd-desktop-integration.")
        {
            return false;
        }
        if unit.starts_with("app-gnome-") && unit.ends_with(".scope") {
            return true;
        }
        if unit.starts_with("app-flatpak-") && unit.ends_with(".scope") {
            return true;
        }
        if unit.starts_with("app-kde-") && unit.ends_with(".scope") {
            return true;
        }
        if unit.starts_with("snap.") && unit.ends_with(".scope") {
            return true;
        }
        if path.contains("/app-org.gnome.Terminal.slice/") && unit == "gnome-terminal-server.service"
        {
            return true;
        }
    }
    false
}

fn read_cgroup_info(proc_dir: &Path, comm: &str) -> (bool, Option<String>) {
    let Ok(text) = fs::read_to_string(proc_dir.join("cgroup")) else {
        return (false, None);
    };
    let in_scope = is_desktop_app_cgroup(&text, comm);
    let stem = extract_cgroup_app_stem(&text);
    (in_scope, stem)
}

fn unescape_systemd_unit(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() && bytes[i + 1] == b'x' {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 2..i + 4])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts a `.desktop` stem from a systemd `app.slice` cgroup unit name
/// (e.g. `app-gnome-local\x2dshell\x2dcontrol-8086.scope` -> `local-shell-control`).
fn extract_cgroup_app_stem(cgroup_text: &str) -> Option<String> {
    for line in cgroup_text.lines() {
        let Some(path) = line.splitn(3, ':').nth(2) else {
            continue;
        };
        if !path.contains("/app.slice/") {
            continue;
        }
        let unit = path.rsplit('/').next().unwrap_or("");
        if let Some(rest) = unit.strip_suffix(".scope") {
            let trimmed = rest
                .strip_prefix("app-gnome-")
                .or_else(|| rest.strip_prefix("app-flatpak-"))
                .or_else(|| rest.strip_prefix("app-kde-"))
                .or_else(|| rest.strip_prefix("app-"));
            if let Some(body) = trimmed {
                // Strip trailing `-<pid>` or `@<instance>` suffix
                let body = body.split('@').next().unwrap_or(body);
                let stem = match body.rsplit_once('-') {
                    Some((prefix, tail))
                        if !prefix.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) =>
                    {
                        prefix
                    }
                    _ => body,
                };
                if !stem.is_empty() {
                    return Some(unescape_systemd_unit(stem));
                }
            }
            if let Some(snap_rest) = rest.strip_prefix("snap.") {
                if let Some(pkg) = snap_rest.split('.').next()
                    && !pkg.is_empty()
                {
                    return Some(pkg.to_owned());
                }
            }
        }
    }
    None
}

/// Extracts `(app_name_hint, script_path_hint)` from `/proc/<pid>/cmdline`.
fn extract_cmdline_hints(cmdline: &str) -> (Option<String>, Option<String>) {
    let mut app_hint = None;
    let mut script_hint = None;
    let mut tokens = cmdline.split_whitespace();
    let _argv0 = tokens.next();
    let mut expect_app_name = false;

    for tok in tokens {
        if expect_app_name {
            let decoded = percent_decode(tok);
            if !decoded.is_empty() {
                app_hint = Some(decoded);
            }
            expect_app_name = false;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--application-name=") {
            let decoded = percent_decode(val);
            if !decoded.is_empty() {
                app_hint = Some(decoded);
            }
        } else if tok == "--application-name" {
            expect_app_name = true;
        } else if script_hint.is_none() && tok.starts_with('/') && !tok.starts_with("/dev/") {
            script_hint = Some(tok.to_owned());
        }
    }

    (app_hint, script_hint)
}

fn build_meta_lookup_key(
    exe_or_name: &str,
    command_line: Option<&str>,
    cgroup_stem: Option<&str>,
) -> String {
    let (app_hint, script_hint) = command_line
        .map(extract_cmdline_hints)
        .unwrap_or((None, None));
    if app_hint.is_none() && cgroup_stem.is_none() && script_hint.is_none() {
        return exe_or_name.to_owned();
    }
    let mut key = String::from(exe_or_name);
    if let Some(app) = app_hint {
        key.push(' ');
        key.push_str("app=");
        key.push_str(&app);
    }
    if let Some(cg) = cgroup_stem {
        key.push(' ');
        key.push_str("cgroup=");
        key.push_str(cg);
    }
    if let Some(script) = script_hint {
        key.push(' ');
        key.push_str("script=");
        key.push_str(&script);
    }
    key
}

/// Queries the active X11/XWayland window manager (`_NET_CLIENT_LIST` +
/// `_NET_WM_PID` + `_NET_WM_NAME`) for top-level desktop windows.
#[cfg(target_os = "linux")]
fn x11_taskbar_windows() -> Vec<crate::app_windows::TaskbarWindow> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    use x11rb::rust_connection::RustConnection;

    let mut out = Vec::new();
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return out;
    }
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return out;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return out;
    };
    let root = screen.root;

    let Ok(atom_clients) = conn
        .intern_atom(false, b"_NET_CLIENT_LIST")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom)
        .ok_or(())
    else {
        return out;
    };
    let Ok(atom_pid) = conn
        .intern_atom(false, b"_NET_WM_PID")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom)
        .ok_or(())
    else {
        return out;
    };
    let atom_net_wm_name = conn
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom);
    let atom_utf8 = conn
        .intern_atom(false, b"UTF8_STRING")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom);
    let atom_wtype = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom);
    let atom_desktop = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_DESKTOP")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom);
    let atom_dock = conn
        .intern_atom(false, b"_NET_WM_WINDOW_TYPE_DOCK")
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.atom);

    let Ok(Some(reply)) = conn
        .get_property(false, root, atom_clients, AtomEnum::WINDOW, 0, 1024)
        .map(|c| c.reply().ok())
    else {
        return out;
    };
    let Some(windows) = reply.value32() else {
        return out;
    };

    for wid in windows {
        // Skip desktop wallpaper and dock/panel windows.
        if let Some(wt_atom) = atom_wtype
            && let Some(wt_reply) = conn
                .get_property(false, wid, wt_atom, AtomEnum::ATOM, 0, 16)
                .ok()
                .and_then(|c| c.reply().ok())
            && let Some(types) = wt_reply.value32()
        {
            let is_shell_chrome = types
                .into_iter()
                .any(|t| Some(t) == atom_desktop || Some(t) == atom_dock);
            if is_shell_chrome {
                continue;
            }
        }

        if let Some(pid_reply) = conn
            .get_property(false, wid, atom_pid, AtomEnum::CARDINAL, 0, 1)
            .ok()
            .and_then(|c| c.reply().ok())
            && let Some(pid) = pid_reply.value32().and_then(|mut it| it.next())
            && pid > 0
        {
            let title = atom_net_wm_name
                .zip(atom_utf8)
                .and_then(|(name_atom, utf8_atom)| {
                    conn.get_property(false, wid, name_atom, utf8_atom, 0, 256)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .filter(|r| !r.value.is_empty())
                        .map(|r| String::from_utf8_lossy(&r.value).trim().to_string())
                })
                .or_else(|| {
                    conn.get_property(false, wid, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 256)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .filter(|r| !r.value.is_empty())
                        .map(|r| String::from_utf8_lossy(&r.value).trim().to_string())
                })
                .unwrap_or_default();
            out.push(crate::app_windows::TaskbarWindow {
                pid,
                handle: wid as isize,
                title: Arc::from(title),
            });
        }
    }

    out
}

#[cfg(not(target_os = "linux"))]
fn x11_taskbar_windows() -> Vec<crate::app_windows::TaskbarWindow> {
    Vec::new()
}

#[derive(Clone)]
struct CachedMeta {
    starttime: u64,
    name: Arc<str>,
    path: Option<Arc<str>>,
    command_line: Option<Arc<str>>,
    elevated: Option<bool>,
    session_id: u32,
    in_app_scope: bool,
    meta_lookup_key: String,
    file_meta: Option<Arc<FileMeta>>,
}

#[derive(Clone, Copy)]
struct PrevSample {
    starttime: u64,
    total_ticks: u64,
    io: Option<ProcIo>,
    peak_ws: u64,
}

pub struct LinuxProcessSource {
    clk_tck: u64,
    page_size: u64,
    boot_time_secs: u64,
    current_uid: u32,
    meta: Arc<MetaStore>,
    last_started: Option<Instant>,
    prev_instant: Option<Instant>,
    prev_samples: HashMap<u32, PrevSample>,
    meta_cache: HashMap<u32, CachedMeta>,
}

impl LinuxProcessSource {
    pub fn new() -> Self {
        Self::with_meta(MetaStore::inactive())
    }

    pub fn with_meta(meta: Arc<MetaStore>) -> Self {
        #[cfg(unix)]
        let current_uid = unsafe { libc::geteuid() };
        #[cfg(not(unix))]
        let current_uid = 0;

        Self {
            clk_tck: clock_ticks_per_sec(),
            page_size: page_size_bytes(),
            boot_time_secs: read_boot_time_secs().unwrap_or(0),
            current_uid,
            meta,
            last_started: None,
            prev_instant: None,
            prev_samples: HashMap::new(),
            meta_cache: HashMap::new(),
        }
    }

    fn birth_ms(&self, starttime_ticks: u64) -> ProcessBirthMs {
        if self.boot_time_secs == 0 || self.clk_tck == 0 {
            return ProcessBirthMs::default();
        }
        let offset_ms = (starttime_ticks as u128 * 1000) / self.clk_tck as u128;
        let unix_ms = (self.boot_time_secs as u128 * 1000).saturating_add(offset_ms);
        ProcessBirthMs(unix_ms.min(i64::MAX as u128) as i64)
    }
}

impl Default for LinuxProcessSource {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSource for LinuxProcessSource {
    fn sample_started(&self) -> Option<Instant> {
        self.last_started
    }

    fn set_extra_counters(&mut self, _rows: crate::ExtraCounters) {}

    fn sample(&mut self, logical_cpus: u32, _precise_idle_fraction: Option<f64>) -> Vec<ProcessRow> {
        let now = Instant::now();
        self.last_started = Some(now);
        let elapsed_secs = self
            .prev_instant
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .filter(|&s| s > 0.001);
        let cpus = logical_cpus.max(1) as f64;
        let arch = Some(host_arch_label());

        let mut rows = Vec::new();
        let mut next_prev = HashMap::new();
        let mut seen_pids = HashSet::new();

        let Ok(entries) = fs::read_dir("/proc") else {
            self.prev_instant = Some(now);
            return rows;
        };

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(pid_str) = file_name.to_str() else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            let proc_dir = entry.path();
            let Ok(stat_text) = fs::read_to_string(proc_dir.join("stat")) else {
                continue;
            };
            let Some(stat) = parse_proc_stat_file(&stat_text) else {
                continue;
            };

            seen_pids.insert(pid);

            let status_info = fs::read_to_string(proc_dir.join("status"))
                .ok()
                .map(|t| parse_proc_status(&t))
                .unwrap_or_default();

            let needs_refresh = !matches!(
                self.meta_cache.get(&pid),
                Some(cached) if cached.starttime == stat.starttime
            );
            if needs_refresh {
                let path = read_exe_path(&proc_dir);
                let command_line = read_cmdline(&proc_dir);
                let name: Arc<str> = if stat.comm.len() >= 15 {
                    path.as_deref()
                        .and_then(|p| Path::new(p).file_name())
                        .and_then(|n| n.to_str())
                        .map(Arc::from)
                        .unwrap_or_else(|| Arc::from(stat.comm.as_str()))
                } else {
                    Arc::from(stat.comm.as_str())
                };
                let elevated = status_info.euid.map(|uid| uid == 0);
                let session_id = if status_info.euid == Some(self.current_uid) {
                    1
                } else {
                    0
                };
                let (in_app_scope, cgroup_stem) = read_cgroup_info(&proc_dir, &stat.comm);
                let exe_or_name = path.as_deref().unwrap_or(name.as_ref());
                let meta_lookup_key = build_meta_lookup_key(
                    exe_or_name,
                    command_line.as_deref(),
                    cgroup_stem.as_deref(),
                );
                self.meta_cache.insert(
                    pid,
                    CachedMeta {
                        starttime: stat.starttime,
                        name,
                        path,
                        command_line,
                        elevated,
                        session_id,
                        in_app_scope,
                        meta_lookup_key,
                        file_meta: None,
                    },
                );
            }

            let working_set = stat.rss_pages.saturating_mul(self.page_size);
            // Report Proportional Set Size (PSS) from `/proc/<pid>/smaps_rollup`
            // in the primary Memory column so multi-process Electron/Chromium/Qt
            // groups do not double-count shared libraries, falling back to RSS
            // when `smaps_rollup` is unreadable (e.g. root-owned daemons).
            let can_read_smaps =
                working_set > 0 && (self.current_uid == 0 || status_info.euid == Some(self.current_uid));
            let private_ws = if can_read_smaps {
                read_proc_pss_bytes(&proc_dir).unwrap_or(working_set)
            } else {
                working_set
            };
            let commit = status_info
                .vm_data_bytes
                .saturating_add(status_info.vm_swap_bytes)
                .max(private_ws);

            let total_ticks = stat.utime.saturating_add(stat.stime);
            let cpu_user_time = (stat.utime as u128 * 1000 / self.clk_tck as u128) as u64;
            let cpu_kernel_time = (stat.stime as u128 * 1000 / self.clk_tck as u128) as u64;
            let cpu_time = cpu_user_time.saturating_add(cpu_kernel_time);

            let cur_io = read_proc_io(&proc_dir);
            let prev = self
                .prev_samples
                .get(&pid)
                .copied()
                .filter(|p| p.starttime == stat.starttime);

            let cpu = match (prev, elapsed_secs) {
                (Some(p), Some(dt)) => {
                    let delta_ticks = total_ticks.saturating_sub(p.total_ticks) as f64;
                    let cpu_secs = delta_ticks / self.clk_tck as f64;
                    ((cpu_secs / (dt * cpus)) * 100.0).clamp(0.0, 100.0) as f32
                }
                _ => 0.0,
            };

            let (io_read, io_write, disk_read, disk_write) =
                match (prev.and_then(|p| p.io), cur_io, elapsed_secs) {
                    (Some(pi), Some(ci), Some(dt)) => {
                        let rchar_rate =
                            (ci.rchar.saturating_sub(pi.rchar) as f64 / dt).round() as u64;
                        let wchar_rate =
                            (ci.wchar.saturating_sub(pi.wchar) as f64 / dt).round() as u64;
                        let dr = (ci.read_bytes.saturating_sub(pi.read_bytes) as f64 / dt).round()
                            as u64;
                        let dw = (ci.write_bytes.saturating_sub(pi.write_bytes) as f64 / dt).round()
                            as u64;
                        (rchar_rate.max(dr), wchar_rate.max(dw), Some(dr), Some(dw))
                    }
                    _ => (0, 0, None, None),
                };

            let peak_ws = prev.map_or(working_set, |p| p.peak_ws.max(working_set));
            next_prev.insert(
                pid,
                PrevSample {
                    starttime: stat.starttime,
                    total_ticks,
                    io: cur_io,
                    peak_ws,
                },
            );

            let create_time = self.birth_ms(stat.starttime);
            let handles = count_fds(&proc_dir);
            let cached = self.meta_cache.get_mut(&pid).expect("inserted above");
            let is_kernel_thread =
                pid == 2 || stat.ppid == 2 || (cached.command_line.is_none() && working_set == 0);
            if !is_kernel_thread && cached.file_meta.is_none() && !cached.meta_lookup_key.is_empty() {
                cached.file_meta = self.meta.get_or_request(&cached.meta_lookup_key);
            }
            let file_meta = cached.file_meta.as_deref();

            rows.push(ProcessRow {
                pid,
                ppid: stat.ppid,
                create_time,
                name: cached.name.clone(),
                path: cached.path.clone(),
                description: file_meta.and_then(|m| m.description.clone()),
                company: file_meta.and_then(|m| m.company.clone()),
                version: file_meta.and_then(|m| m.version.clone()),
                facts: Facts {
                    command_line: cached.command_line.clone(),
                    architecture: arch,
                    elevated: cached.elevated,
                },
                icon: file_meta.and_then(|m| m.icon),
                cpu,
                cpu_time,
                counters: ProcessCounters {
                    cpu_user_time,
                    cpu_kernel_time,
                    peak_working_set: peak_ws,
                    virtual_size: stat.vsize,
                    page_faults: stat.minflt.saturating_add(stat.majflt).min(u32::MAX as u64) as u32,
                    io_read_total: cur_io.map_or(0, |i| i.read_bytes),
                    io_write_total: cur_io.map_or(0, |i| i.write_bytes),
                    io_other_total: 0,
                },
                private_ws,
                working_set,
                commit,
                io_read,
                io_write,
                io_other: 0,
                disk_read,
                disk_write,
                threads: stat.threads,
                handles,
                session_id: cached.session_id,
                base_priority: stat.priority,
                suspended: matches!(stat.state, 'T' | 't'),
                windows_process: is_kernel_thread || pid == 1,
                windows_core: is_kernel_thread || pid == 1,
                ..ProcessRow::default()
            });
        }

        self.meta_cache.retain(|pid, _| seen_pids.contains(pid));
        self.meta.sweep();
        self.prev_samples = next_prev;
        self.prev_instant = Some(now);
        rows
    }

    fn cycle_usage(&self) -> Option<&CycleUsage> {
        None
    }

    fn taskbar_windows(&self) -> Vec<crate::app_windows::TaskbarWindow> {
        let mut windows = x11_taskbar_windows();
        let seen_pids: HashSet<u32> = windows.iter().map(|w| w.pid).collect();
        for (&pid, cached) in &self.meta_cache {
            if cached.in_app_scope && !seen_pids.contains(&pid) {
                windows.push(crate::app_windows::TaskbarWindow {
                    pid,
                    handle: 0,
                    title: Arc::from(""),
                });
            }
        }
        windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_with_spaces_and_parens_in_comm() {
        let line = "4210 (Web (Content) Helper) S 100 4210 100 0 -1 4194304 1234 0 5 0 150 45 0 0 20 0 12 0 98765 536870912 4096 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 1 0 0 0 0 0";
        let parsed = parse_proc_stat_file(line).expect("valid stat line");
        assert_eq!(parsed.comm, "Web (Content) Helper");
        assert_eq!(parsed.state, 'S');
        assert_eq!(parsed.ppid, 100);
        assert_eq!(parsed.minflt, 1234);
        assert_eq!(parsed.majflt, 5);
        assert_eq!(parsed.utime, 150);
        assert_eq!(parsed.stime, 45);
        assert_eq!(parsed.priority, 20);
        assert_eq!(parsed.threads, 12);
        assert_eq!(parsed.starttime, 98765);
        assert_eq!(parsed.vsize, 536_870_912);
        assert_eq!(parsed.rss_pages, 4096);
    }

    #[test]
    fn detects_systemd_desktop_app_cgroups() {
        assert!(is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.firefox.firefox-1234.scope\n",
            "firefox"
        ));
        assert!(is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-io.missioncenter.MissionCenter-5878.scope\n",
            "missioncenter"
        ));
        assert!(is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.Settings-11082.scope\n",
            "gnome-control-c"
        ));
        assert!(is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.gnome.Terminal.slice/gnome-terminal-server.service\n",
            "gnome-terminal-"
        ));
        assert!(!is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/flatpak-session-helper.service\n",
            "missioncenter-m"
        ));
        assert!(!is_desktop_app_cgroup(
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-io.missioncenter.MissionCenter-5878.scope\n",
            "bwrap"
        ));
        assert!(!is_desktop_app_cgroup(
            "0::/system.slice/snapd.service\n",
            "snapd"
        ));
    }

    #[test]
    fn parses_smaps_rollup_pss_bytes() {
        let sample = "55a4c1c00000-7fff12345000 ---p 00000000 00:00 0 [rollup]\nRss:              391600 kB\nPss:              307169 kB\nPss_Dirty:        253152 kB\n";
        assert_eq!(parse_smaps_rollup_pss(sample), Some(307_169 * 1024));
    }

    #[test]
    fn extracts_cgroup_stem_and_cmdline_hints() {
        assert_eq!(
            extract_cgroup_app_stem(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-local\x2dshell\x2dcontrol-8086.scope\n"
            )
            .as_deref(),
            Some("local-shell-control")
        );
        assert_eq!(
            extract_cgroup_app_stem(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-io.missioncenter.MissionCenter-5878.scope\n"
            )
            .as_deref(),
            Some("io.missioncenter.MissionCenter")
        );
        let (app, script) = extract_cmdline_hints(
            "/usr/lib/qt6/QtWebEngineProcess --type=renderer --application-name=Local%20Shell%20Control --lang=ja",
        );
        assert_eq!(app.as_deref(), Some("Local Shell Control"));
        assert_eq!(script, None);

        let (app2, script2) = extract_cmdline_hints(
            "/home/user/app/.venv/bin/python -u /home/user/app/control-panel/main.py --port 8080",
        );
        assert_eq!(app2, None);
        assert_eq!(
            script2.as_deref(),
            Some("/home/user/app/control-panel/main.py")
        );
    }
}
