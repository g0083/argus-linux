//! Linux / non-Windows collection backends and platform helpers for `argus-core`.
//!
//! Phase 1 implements live `/proc` and `/sys` collectors for system metrics,
//! processes, CPU/memory/disk/network/battery hardware telemetry, and basic
//! hwmon/RAPL sensors.

mod hardware;
mod process;
mod system;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use hardware::LinuxHardwareSource;
pub use process::LinuxProcessSource;
pub use system::LinuxSystemSource;

use crate::collector::{CollectorWith, GpuSource};
use crate::gpu_process::{GpuAdapters, ProcessGpu};
use crate::meta::MetaStore;

#[derive(Default)]
pub struct LinuxGpuSource {
    unknown: HashSet<u64>,
}

impl GpuSource for LinuxGpuSource {
    fn sample(&mut self) -> HashMap<u32, ProcessGpu> {
        HashMap::new()
    }

    fn memory_available(&self) -> [bool; 2] {
        [false, false]
    }

    fn unknown_adapters(&self) -> &HashSet<u64> {
        &self.unknown
    }

    fn set_adapters(&mut self, _adapters: GpuAdapters) {}
}

pub type Collector =
    CollectorWith<LinuxSystemSource, LinuxProcessSource, LinuxGpuSource, LinuxHardwareSource>;

impl Collector {
    pub fn new(_meta: Arc<MetaStore>) -> Self {
        Self::with_sources(
            LinuxSystemSource::new(),
            LinuxProcessSource::new(),
            LinuxHardwareSource::new(),
            Some(LinuxGpuSource::default()),
        )
    }

    pub fn enable_process_network(&mut self, _session_name: &str) -> bool {
        false
    }
}

/// Shared Linux kernel clock ticks per second (`_SC_CLK_TCK`).
pub(crate) fn clock_ticks_per_sec() -> u64 {
    #[cfg(unix)]
    {
        // SAFETY: `sysconf` with `_SC_CLK_TCK` is thread-safe and has no preconditions.
        let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if v > 0 {
            return v as u64;
        }
    }
    100
}

/// Shared OS page size in bytes (`_SC_PAGESIZE`).
pub(crate) fn page_size_bytes() -> u64 {
    #[cfg(unix)]
    {
        // SAFETY: `sysconf` with `_SC_PAGESIZE` is thread-safe and has no preconditions.
        let v = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if v > 0 {
            return v as u64;
        }
    }
    4096
}

/// System boot time as Unix seconds from `/proc/stat`'s `btime` line.
pub(crate) fn read_boot_time_secs() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            if let Ok(secs) = rest.trim().parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

pub mod privilege {
    pub fn is_elevated() -> bool {
        #[cfg(unix)]
        {
            // SAFETY: `geteuid` has no preconditions and cannot fail.
            unsafe { libc::geteuid() == 0 }
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub fn raise_self_priority() {}

    pub fn enable_debug_privilege() {}

    pub fn lower_current_thread_priority() {}
}

pub mod dump {
    pub fn holds_credentials(_name: &str) -> bool {
        false
    }
}

pub mod net_process {
    pub fn stop_session(_session: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_produces_live_linux_snapshot() {
        let meta = MetaStore::new();
        let mut collector = Collector::new(meta);
        let first = collector.sample();
        std::thread::sleep(std::time::Duration::from_millis(80));
        let second = collector.sample();

        assert!(second.system.logical_cpus >= 1);
        assert!(second.system.mem_total > 0);
        assert!(second.system.uptime_ms > 0);
        assert!(!second.processes.is_empty());

        let self_pid = std::process::id();
        let self_row = second
            .processes
            .iter()
            .find(|p| p.pid == self_pid)
            .expect("current test process must be present in snapshot");
        assert!(!self_row.name.is_empty());
        assert!(self_row.working_set > 0);
        assert!(self_row.threads >= 1);

        assert!(second.hardware.cpu.logical >= 1);
        assert!(second.hardware.memory.installed > 0);
        assert!(second.seq > first.seq);

        println!(
            "LIVE SNAPSHOT: cpu={:.1}% ({} logical, {} cores, {}), mem={}/{} MiB, procs={}, disks={}, nics={}, batteries={}",
            second.system.cpu,
            second.hardware.cpu.logical,
            second.hardware.cpu.cores,
            second.hardware.cpu.name,
            second.system.mem_used / (1024 * 1024),
            second.system.mem_total / (1024 * 1024),
            second.processes.len(),
            second.hardware.disks.len(),
            second.hardware.nics.len(),
            second.hardware.batteries.len(),
        );
    }
}
