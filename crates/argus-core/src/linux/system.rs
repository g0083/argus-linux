//! Linux system-wide CPU, memory, uptime, and session sampling from `/proc`.

use std::fs;
use std::sync::Arc;

use crate::collector::SystemSource;
use crate::sessions::LogonSession;
use crate::system::{CompressionStore, MemoryLists, SystemStats};

#[derive(Clone, Copy, Debug, Default)]
struct CpuTicks {
    user: u64,
    nice: u64,
    system: u64,
    idle: u64,
    iowait: u64,
    irq: u64,
    softirq: u64,
    steal: u64,
}

impl CpuTicks {
    fn total(self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.system)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
            .saturating_add(self.steal)
    }

    fn idle_all(self) -> u64 {
        self.idle.saturating_add(self.iowait)
    }

    fn kernel_all(self) -> u64 {
        self.system
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
    }

    /// Returns `(total_pct, kernel_pct)` in `0.0..=100.0`, or `None` if no ticks elapsed.
    fn delta_usage(self, prev: Self) -> Option<(f32, f32)> {
        let total = self.total().saturating_sub(prev.total());
        if total == 0 {
            return None;
        }
        let idle = self.idle_all().saturating_sub(prev.idle_all());
        let busy = total.saturating_sub(idle);
        let kernel = self.kernel_all().saturating_sub(prev.kernel_all());
        let cpu = ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32;
        let cpu_kernel = ((kernel as f64 / total as f64) * 100.0).clamp(0.0, cpu as f64) as f32;
        Some((cpu, cpu_kernel))
    }
}

fn parse_cpu_line(rest: &str) -> Option<CpuTicks> {
    let mut parts = rest.split_whitespace();
    let user = parts.next()?.parse().ok()?;
    let nice = parts.next()?.parse().ok()?;
    let system = parts.next()?.parse().ok()?;
    let idle = parts.next()?.parse().ok()?;
    let iowait = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let irq = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let softirq = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let steal = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    Some(CpuTicks {
        user,
        nice,
        system,
        idle,
        iowait,
        irq,
        softirq,
        steal,
    })
}

fn parse_proc_stat(text: &str) -> (Option<CpuTicks>, Vec<CpuTicks>) {
    let mut agg = None;
    let mut cores = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("cpu ") {
            agg = parse_cpu_line(rest);
        } else if let Some(rest) = line.strip_prefix("cpu") {
            let mut split = rest.splitn(2, char::is_whitespace);
            let idx_str = split.next().unwrap_or("");
            if !idx_str.is_empty() && idx_str.bytes().all(|b| b.is_ascii_digit()) {
                if let (Ok(idx), Some(nums)) = (idx_str.parse::<usize>(), split.next()) {
                    if let Some(ticks) = parse_cpu_line(nums) {
                        if cores.len() <= idx {
                            cores.resize(idx + 1, CpuTicks::default());
                        }
                        cores[idx] = ticks;
                    }
                }
            }
        }
    }
    (agg, cores)
}

#[derive(Default)]
struct MemInfo {
    total: u64,
    free: u64,
    available: u64,
    buffers: u64,
    cached: u64,
    sreclaimable: u64,
    sunreclaim: u64,
    swap_total: u64,
    committed_as: u64,
    commit_limit: u64,
    dirty: u64,
    writeback: u64,
    has_available: bool,
    has_commit_limit: bool,
}

fn parse_meminfo(text: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(kb) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        else {
            continue;
        };
        let bytes = kb.saturating_mul(1024);
        match key {
            "MemTotal" => m.total = bytes,
            "MemFree" => m.free = bytes,
            "MemAvailable" => {
                m.available = bytes;
                m.has_available = true;
            }
            "Buffers" => m.buffers = bytes,
            "Cached" => m.cached = bytes,
            "SReclaimable" => m.sreclaimable = bytes,
            "SUnreclaim" => m.sunreclaim = bytes,
            "SwapTotal" => m.swap_total = bytes,
            "Committed_AS" => m.committed_as = bytes,
            "CommitLimit" => {
                m.commit_limit = bytes;
                m.has_commit_limit = true;
            }
            "Dirty" => m.dirty = bytes,
            "Writeback" => m.writeback = bytes,
            _ => {}
        }
    }
    m
}

fn read_uptime_ms() -> u64 {
    let Ok(text) = fs::read_to_string("/proc/uptime") else {
        return 0;
    };
    let Some(secs_str) = text.split_whitespace().next() else {
        return 0;
    };
    secs_str
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|s| (s * 1000.0) as u64)
        .unwrap_or(0)
}

fn current_username() -> String {
    if let Ok(user) = std::env::var("USER") {
        if !user.trim().is_empty() {
            return user;
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` and `getpwuid` are standard POSIX calls; we copy the C string immediately.
        unsafe {
            let uid = libc::geteuid();
            let pw = libc::getpwuid(uid);
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                if let Ok(name) = std::ffi::CStr::from_ptr((*pw).pw_name).to_str() {
                    return name.to_owned();
                }
            }
        }
    }
    "user".into()
}

fn hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

pub struct LinuxSystemSource {
    logical_cpus: u32,
    prev_agg: Option<CpuTicks>,
    prev_cores: Vec<CpuTicks>,
    last_idle_fraction: Option<f64>,
    session: LogonSession,
}

impl LinuxSystemSource {
    pub fn new() -> Self {
        let mut logical_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let mut prev_agg = None;
        let mut prev_cores = Vec::new();
        if let Ok(stat) = fs::read_to_string("/proc/stat") {
            let (agg, cores) = parse_proc_stat(&stat);
            prev_agg = agg;
            if !cores.is_empty() {
                logical_cpus = cores.len() as u32;
                prev_cores = cores;
            }
        }
        let session = LogonSession {
            id: 1,
            user: Arc::from(current_username()),
            domain: Arc::from(hostname()),
            current: true,
            disconnected: false,
        };
        Self {
            logical_cpus,
            prev_agg,
            prev_cores,
            last_idle_fraction: None,
            session,
        }
    }
}

impl Default for LinuxSystemSource {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemSource for LinuxSystemSource {
    fn sample(&mut self) -> SystemStats {
        let mut stats = SystemStats {
            logical_cpus: self.logical_cpus,
            uptime_ms: read_uptime_ms(),
            ..SystemStats::default()
        };

        if let Ok(stat_text) = fs::read_to_string("/proc/stat") {
            let (agg, cores) = parse_proc_stat(&stat_text);
            if !cores.is_empty() {
                self.logical_cpus = cores.len() as u32;
                stats.logical_cpus = self.logical_cpus;
            }
            if let (Some(cur), Some(prev)) = (agg, self.prev_agg) {
                let total_delta = cur.total().saturating_sub(prev.total());
                if total_delta > 0 {
                    let idle_delta = cur.idle_all().saturating_sub(prev.idle_all());
                    self.last_idle_fraction =
                        Some((idle_delta as f64 / total_delta as f64).clamp(0.0, 1.0));
                }
                if let Some((cpu, kernel)) = cur.delta_usage(prev) {
                    stats.cpu = cpu;
                    stats.cpu_kernel = kernel;
                }
            }
            if !cores.is_empty() {
                let mut core_usage = Vec::with_capacity(cores.len());
                let mut core_kernel = Vec::with_capacity(cores.len());
                for (i, cur) in cores.iter().enumerate() {
                    if let Some(prev) = self.prev_cores.get(i).copied() {
                        if let Some((u, k)) = cur.delta_usage(prev) {
                            core_usage.push(Some(u));
                            core_kernel.push(Some(k));
                            continue;
                        }
                    }
                    core_usage.push(None);
                    core_kernel.push(None);
                }
                stats.cores = core_usage;
                stats.core_kernel = core_kernel;
            }
            self.prev_agg = agg;
            self.prev_cores = cores;
        }

        if let Ok(mem_text) = fs::read_to_string("/proc/meminfo") {
            let m = parse_meminfo(&mem_text);
            let cached = m
                .buffers
                .saturating_add(m.cached)
                .saturating_add(m.sreclaimable);
            let available = if m.has_available {
                m.available
            } else {
                m.free.saturating_add(cached).min(m.total)
            };
            stats.mem_total = m.total;
            stats.mem_available = available;
            stats.mem_used = m.total.saturating_sub(available);
            stats.cached = cached;
            stats.commit_used = m.committed_as;
            stats.commit_limit = if m.has_commit_limit && m.commit_limit > 0 {
                m.commit_limit
            } else {
                m.total.saturating_add(m.swap_total)
            };
            stats.kernel_paged = m.sreclaimable;
            stats.kernel_nonpaged = m.sunreclaim;
            if m.total > 0 {
                let modified = m.dirty.saturating_add(m.writeback);
                let standby = cached.saturating_sub(modified);
                stats.memory_lists = Some(MemoryLists {
                    modified,
                    standby,
                    free: m.free,
                });
            }
        }

        stats
    }

    fn logical_cpus(&self) -> u32 {
        self.logical_cpus
    }

    fn precise_idle_fraction(&self) -> Option<f64> {
        self.last_idle_fraction
    }

    fn compression_store(&self) -> Option<CompressionStore> {
        None
    }

    fn sessions(&mut self) -> Vec<LogonSession> {
        vec![self.session.clone()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_and_computes_deltas() {
        let sample1 = "\
cpu  100 0 50 850 0 0 0 0 0 0
cpu0 50 0 25 425 0 0 0 0 0 0
cpu1 50 0 25 425 0 0 0 0 0 0
intr 12345
";
        let sample2 = "\
cpu  130 0 70 900 0 0 0 0 0 0
cpu0 70 0 35 445 0 0 0 0 0 0
cpu1 60 0 35 455 0 0 0 0 0 0
";
        let (agg1, cores1) = parse_proc_stat(sample1);
        let (agg2, cores2) = parse_proc_stat(sample2);
        let (cpu, kernel) = agg2.unwrap().delta_usage(agg1.unwrap()).unwrap();
        assert!((cpu - 50.0).abs() < 0.1, "expected ~50%, got {cpu}");
        assert!((kernel - 20.0).abs() < 0.1, "expected ~20%, got {kernel}");
        assert_eq!(cores1.len(), 2);
        assert_eq!(cores2.len(), 2);
        let (c0, _) = cores2[0].delta_usage(cores1[0]).unwrap();
        assert!((c0 - 60.0).abs() < 0.1, "expected ~60%, got {c0}");
    }

    #[test]
    fn parses_proc_meminfo_fields() {
        let text = "\
MemTotal:       16384000 kB
MemFree:         2000000 kB
MemAvailable:    8000000 kB
Buffers:          500000 kB
Cached:          4000000 kB
SReclaimable:     500000 kB
SUnreclaim:       200000 kB
Dirty:             10000 kB
Writeback:          5000 kB
Committed_AS:    9000000 kB
CommitLimit:    24000000 kB
";
        let m = parse_meminfo(text);
        assert_eq!(m.total, 16_384_000 * 1024);
        assert_eq!(m.available, 8_000_000 * 1024);
        assert_eq!(m.cached, 4_000_000 * 1024);
        assert_eq!(m.committed_as, 9_000_000 * 1024);
    }
}
