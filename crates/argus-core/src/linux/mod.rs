//! Linux / non-Windows collection backends and platform helpers for `argus-core`.
//!
//! Phase 1 implements live `/proc` and `/sys` collectors for system metrics,
//! processes, CPU/memory/disk/network/battery hardware telemetry, and basic
//! hwmon/RAPL sensors.

pub mod actions;
pub mod connections;
pub mod details;
pub mod filelock;
mod gpu;
mod hardware;
pub(crate) mod icons;
pub mod inspector;
mod process;
pub mod services;
pub mod startup;
mod system;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use gpu::LinuxGpuTracker;
pub use hardware::LinuxHardwareSource;
pub use process::LinuxProcessSource;
pub use system::LinuxSystemSource;

use crate::collector::{CollectorWith, GpuSource};
use crate::gpu_process::{GpuAdapters, ProcessGpu};
use crate::meta::MetaStore;

#[derive(Default)]
pub struct LinuxGpuSource {
    tracker: LinuxGpuTracker,
    unknown: HashSet<u64>,
}

impl GpuSource for LinuxGpuSource {
    fn sample(&mut self) -> HashMap<u32, ProcessGpu> {
        self.tracker.sample_process_gpu()
    }

    fn memory_available(&self) -> [bool; 2] {
        [self.tracker.has_nvml(), false]
    }

    fn unknown_adapters(&self) -> &HashSet<u64> {
        &self.unknown
    }

    fn set_adapters(&mut self, _adapters: GpuAdapters) {}
}

pub type Collector =
    CollectorWith<LinuxSystemSource, LinuxProcessSource, LinuxGpuSource, LinuxHardwareSource>;

impl Collector {
    pub fn new(meta: Arc<MetaStore>) -> Self {
        Self::with_sources(
            LinuxSystemSource::new(),
            LinuxProcessSource::with_meta(meta),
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
            "LIVE SNAPSHOT: cpu={:.1}% ({} logical, {} cores, {}), mem={}/{} MiB, procs={}, disks={}, nics={}, gpus={}, batteries={}",
            second.system.cpu,
            second.hardware.cpu.logical,
            second.hardware.cpu.cores,
            second.hardware.cpu.name,
            second.system.mem_used / (1024 * 1024),
            second.system.mem_total / (1024 * 1024),
            second.processes.len(),
            second.hardware.disks.len(),
            second.hardware.nics.len(),
            second.hardware.gpus.len(),
            second.hardware.batteries.len(),
        );
        for g in &second.hardware.gpus {
            println!(
                "  GPU [{}]: {} | util={:.0}% | vram={}/{} MiB | temp={:?}C | power={:?}W | clk={:?}MHz",
                g.info.id,
                g.info.name,
                g.util,
                g.dedicated_used / (1024 * 1024),
                g.info.dedicated_total / (1024 * 1024),
                g.temperature,
                g.board_power,
                g.clock_mhz,
            );
        }
        if let Some(s) = &second.hardware.cpu_sensors {
            println!(
                "  CPU SENSORS: pkg={:?}C | cores={} | fans={}",
                s.package_celsius,
                s.core_temperatures.len(),
                s.board_fans.len(),
            );
        }
    }

    #[test]
    fn linux_details_connections_and_filelock_work() {
        let self_pid = std::process::id();
        let det = details::query_instance(self_pid, crate::identity::ProcessBirthMs::PENDING, None);
        assert_eq!(det.pid, self_pid);
        assert!(det.accessible);
        assert!(det.user.is_some());
        assert!(det.priority_class.is_some());

        let conns = connections::list();
        // Verify parser runs cleanly; on a live desktop there are usually listening sockets.
        for c in &conns {
            assert!(c.protocol == "tcp" || c.protocol == "udp");
            assert!(!c.local_address.is_empty());
        }

        // Open a temporary file and verify filelock::find_lockers detects our own PID.
        let tmp_path = std::env::temp_dir().join(format!("argus_filelock_test_{self_pid}.tmp"));
        let _file = std::fs::File::create(&tmp_path).expect("create temp file");
        let report = filelock::find_lockers(&[tmp_path.to_string_lossy().into_owned()])
            .expect("find_lockers");
        assert!(
            report.lockers.iter().any(|l| l.pid == self_pid),
            "expected self_pid {self_pid} in lockers: {:?}",
            report.lockers
        );
        drop(_file);
        let _ = std::fs::remove_file(&tmp_path);
    }

    #[test]
    fn linux_process_control_spawns_and_terminates_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn sleep");
        let pid = child.id();

        // Suspend and resume
        actions::set_suspended(pid, crate::identity::ProcessBirthMs::PENDING, true)
            .expect("SIGSTOP child");
        actions::set_suspended(pid, crate::identity::ProcessBirthMs::PENDING, false)
            .expect("SIGCONT child");

        // Lower priority (unprivileged users can increase nice value)
        let eff = actions::set_priority(
            pid,
            crate::identity::ProcessBirthMs::PENDING,
            crate::actions::Priority::BelowNormal,
        )
        .expect("set_priority BelowNormal");
        assert_eq!(eff, crate::actions::Priority::BelowNormal);

        // Terminate child
        actions::terminate(pid, crate::identity::ProcessBirthMs::PENDING, false)
            .expect("SIGTERM child");
        let status = child.wait().expect("wait child");
        assert!(!status.success());
    }

    #[test]
    fn linux_services_and_startup_enumerate() {
        let startup_items = startup::list(&crate::MetaStore::inactive());
        eprintln!("STARTUP ITEMS: {}", startup_items.len());
        for item in startup_items.iter().take(3) {
            eprintln!("  startup: {} [{}] enabled={}", item.name, item.location, item.enabled);
        }

        if let Ok(svcs) = services::list() {
            eprintln!("SYSTEMD SERVICES: {}", svcs.len());
            assert!(!svcs.is_empty(), "expected systemd services on Ubuntu");
            let running = svcs.iter().filter(|s| s.state == "running").count();
            eprintln!("  running services: {running}");
            assert!(running > 0);
        }
    }
}
