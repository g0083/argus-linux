//! Linux hardware discovery and telemetry from `/proc` and `/sys`.
//!
//! Covers CPU identity/topology/clocks, memory capacity, physical block disks
//! and I/O rates, network adapters and throughput, batteries, and hwmon/RAPL
//! temperature and power readings.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::collector::HardwareSource;
use crate::gpu_process::GpuAdapters;
use crate::hardware::{
    BatteryInfo, BatteryStats, CoreTemperature, CpuFanReading, CpuInfo, CpuPower, CpuSensors,
    CpuThread, DiskInfo, DiskStats, Hardware, MemoryInfo, NicInfo, NicStats, SensorState,
};

use super::gpu::LinuxGpuTracker;

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_u64(path: impl AsRef<Path>) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn parse_cache_size(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if let Some(num) = raw.strip_suffix('K').or_else(|| raw.strip_suffix('k')) {
        return num.trim().parse::<u64>().ok().map(|v| v.saturating_mul(1024));
    }
    if let Some(num) = raw.strip_suffix('M').or_else(|| raw.strip_suffix('m')) {
        return num
            .trim()
            .parse::<u64>()
            .ok()
            .map(|v| v.saturating_mul(1024 * 1024));
    }
    raw.parse::<u64>().ok()
}

fn read_cpu_info() -> CpuInfo {
    let mut info = CpuInfo::default();
    let mut sockets = HashSet::new();
    let mut physical_cores = HashSet::new();
    let mut threads = Vec::new();
    let mut cur_processor: Option<u32> = None;
    let mut cur_physical_id: u32 = 0;
    let mut cur_core_id: u32 = 0;

    if let Ok(text) = fs::read_to_string("/proc/cpuinfo") {
        let flush_thread = |proc_id: Option<u32>,
                            phys: u32,
                            core: u32,
                            sockets: &mut HashSet<u32>,
                            physical_cores: &mut HashSet<(u32, u32)>,
                            threads: &mut Vec<CpuThread>| {
            if let Some(id) = proc_id {
                sockets.insert(phys);
                physical_cores.insert((phys, core));
                threads.push(CpuThread {
                    group: 0,
                    processor: id.min(u8::MAX as u32) as u8,
                    core,
                    efficient: false,
                    low_power: false,
                });
            }
        };

        for line in text.lines() {
            if line.trim().is_empty() {
                flush_thread(
                    cur_processor,
                    cur_physical_id,
                    cur_core_id,
                    &mut sockets,
                    &mut physical_cores,
                    &mut threads,
                );
                cur_processor = None;
                cur_physical_id = 0;
                cur_core_id = 0;
                continue;
            }
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "processor" => cur_processor = val.parse().ok(),
                "physical id" => cur_physical_id = val.parse().unwrap_or(0),
                "core id" => cur_core_id = val.parse().unwrap_or(0),
                "model name" if info.name.is_empty() => info.name = val.to_owned(),
                "vendor_id" if info.vendor.is_empty() => info.vendor = val.to_owned(),
                "cpu family" if info.family == 0 => info.family = val.parse().unwrap_or(0),
                "model" if info.model == 0 => info.model = val.parse().unwrap_or(0),
                "stepping" if info.stepping == 0 => info.stepping = val.parse().unwrap_or(0),
                "cpu MHz" if info.base_mhz == 0 => {
                    if let Ok(mhz) = val.parse::<f64>() {
                        info.base_mhz = mhz.round() as u32;
                    }
                }
                "flags" if !info.virtualization => {
                    for flag in val.split_whitespace() {
                        if flag == "vmx" || flag == "svm" {
                            info.virtualization = true;
                        }
                    }
                }
                _ => {}
            }
        }
        flush_thread(
            cur_processor,
            cur_physical_id,
            cur_core_id,
            &mut sockets,
            &mut physical_cores,
            &mut threads,
        );
    }

    if let Some(base_khz) = read_u64("/sys/devices/system/cpu/cpu0/cpufreq/base_frequency")
        .or_else(|| read_u64("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"))
    {
        info.base_mhz = (base_khz / 1000) as u32;
    }

    info.logical = if !threads.is_empty() {
        threads.len() as u32
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1)
    };
    info.sockets = sockets.len().max(1) as u32;
    info.cores = if !physical_cores.is_empty() {
        physical_cores.len() as u32
    } else {
        info.logical
    };
    info.threads = threads;

    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu/cpu0/cache") {
        let mut l1_per_core = 0u64;
        let mut l2_per_core = 0u64;
        let mut l3_total = 0u64;
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(level) = read_u64(p.join("level")) else {
                continue;
            };
            let Some(size) = read_trimmed(p.join("size")).and_then(|s| parse_cache_size(&s)) else {
                continue;
            };
            match level {
                1 => l1_per_core = l1_per_core.saturating_add(size),
                2 => l2_per_core = l2_per_core.saturating_add(size),
                3 => l3_total = l3_total.max(size),
                _ => {}
            }
        }
        info.l1 = l1_per_core.saturating_mul(info.cores as u64);
        info.l2 = l2_per_core.saturating_mul(info.cores as u64);
        info.l3 = l3_total.saturating_mul(info.sockets as u64);
    }

    info
}

fn read_core_clocks(logical: u32) -> (Option<u32>, Vec<u32>) {
    let mut clocks = vec![0u32; logical as usize];
    let mut any_sysfs = false;
    for (idx, slot) in clocks.iter_mut().enumerate() {
        let path = format!("/sys/devices/system/cpu/cpu{idx}/cpufreq/scaling_cur_freq");
        if let Some(khz) = read_u64(path) {
            *slot = (khz / 1000) as u32;
            any_sysfs = true;
        }
    }
    if !any_sysfs {
        if let Ok(text) = fs::read_to_string("/proc/cpuinfo") {
            let mut idx = 0usize;
            for line in text.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim() == "cpu MHz" {
                        if let Ok(mhz) = v.trim().parse::<f64>() {
                            if idx < clocks.len() {
                                clocks[idx] = mhz.round() as u32;
                            }
                            idx += 1;
                        }
                    }
                }
            }
        }
    }
    let valid: Vec<u64> = clocks
        .iter()
        .copied()
        .filter(|&m| m > 0)
        .map(u64::from)
        .collect();
    let avg = if valid.is_empty() {
        None
    } else {
        Some((valid.iter().sum::<u64>() / valid.len() as u64) as u32)
    };
    (avg, clocks)
}

fn read_memory_info() -> MemoryInfo {
    let mut info = MemoryInfo::default();
    if let Ok(text) = fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    info.installed = kb.saturating_mul(1024);
                    break;
                }
            }
        }
    }
    info
}

#[derive(Clone, Copy, Default)]
struct DiskSample {
    reads_completed: u64,
    sectors_read: u64,
    read_ms: u64,
    writes_completed: u64,
    sectors_written: u64,
    write_ms: u64,
    io_ms: u64,
}

fn parse_diskstats() -> HashMap<String, DiskSample> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string("/proc/diskstats") else {
        return map;
    };
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 14 {
            continue;
        }
        let name = cols[2].to_owned();
        let sample = DiskSample {
            reads_completed: cols[3].parse().unwrap_or(0),
            sectors_read: cols[5].parse().unwrap_or(0),
            read_ms: cols[6].parse().unwrap_or(0),
            writes_completed: cols[7].parse().unwrap_or(0),
            sectors_written: cols[9].parse().unwrap_or(0),
            write_ms: cols[10].parse().unwrap_or(0),
            io_ms: cols[12].parse().unwrap_or(0),
        };
        map.insert(name, sample);
    }
    map
}

fn read_mount_points_by_block() -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return map;
    };
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let Some(dev) = cols.next() else { continue };
        let Some(mount) = cols.next() else { continue };
        let Some(name) = dev.strip_prefix("/dev/") else {
            continue;
        };
        let base = if name.starts_with("nvme") || name.starts_with("mmcblk") {
            name.split_once('p').map_or(name, |(b, _)| b)
        } else {
            name.trim_end_matches(|c: char| c.is_ascii_digit())
        };
        let entry = map.entry(base.to_owned()).or_default();
        if !entry.iter().any(|m| m == mount) {
            entry.push(mount.to_owned());
        }
    }
    map
}

fn is_physical_block_device(name: &str) -> bool {
    !(name.starts_with("loop")
        || name.starts_with("ram")
        || name.starts_with("zram")
        || name.starts_with("dm-")
        || name.starts_with("sr")
        || name.starts_with("fd"))
}

fn classify_disk_bus(name: &str, block_path: &Path) -> &'static str {
    if name.starts_with("nvme") {
        return "nvme";
    }
    if name.starts_with("mmcblk") {
        return "sd";
    }
    if name.starts_with("vd") || name.starts_with("xvd") {
        return "virtual";
    }
    if let Ok(link) = fs::read_link(block_path) {
        let s = link.to_string_lossy();
        if s.contains("/usb") {
            return "usb";
        }
        if s.contains("/ata") {
            return "sata";
        }
        if s.contains("/nvme") {
            return "nvme";
        }
    }
    if name.starts_with("sd") {
        return "sata";
    }
    "other"
}

fn read_disk_temperature(block_path: &Path) -> Option<f32> {
    let hwmon_dir = block_path.join("device/hwmon");
    let entries = fs::read_dir(hwmon_dir).ok()?;
    for entry in entries.flatten() {
        if let Some(milli_c) = read_u64(entry.path().join("temp1_input")) {
            let c = milli_c as f32 / 1000.0;
            if (1.0..=150.0).contains(&c) {
                return Some(c);
            }
        }
    }
    None
}

#[derive(Clone, Copy, Default)]
struct NetBytes {
    rx: u64,
    tx: u64,
}

fn parse_proc_net_dev() -> HashMap<String, NetBytes> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string("/proc/net/dev") else {
        return map;
    };
    for line in text.lines().skip(2) {
        let Some((iface, rest)) = line.split_once(':') else {
            continue;
        };
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() < 9 {
            continue;
        }
        let rx = cols[0].parse().unwrap_or(0);
        let tx = cols[8].parse().unwrap_or(0);
        map.insert(iface.trim().to_owned(), NetBytes { rx, tx });
    }
    map
}

fn read_interface_ips() -> HashMap<String, (Vec<String>, Vec<String>)> {
    let mut out: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    #[cfg(unix)]
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 {
            return out;
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
                if let Ok(name) = std::ffi::CStr::from_ptr(ifa.ifa_name).to_str() {
                    let family = (*ifa.ifa_addr).sa_family as i32;
                    if family == libc::AF_INET {
                        let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string();
                        let entry = out.entry(name.to_owned()).or_default();
                        if !entry.0.contains(&ip) {
                            entry.0.push(ip);
                        }
                    } else if family == libc::AF_INET6 {
                        let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                        let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr).to_string();
                        let entry = out.entry(name.to_owned()).or_default();
                        if !entry.1.contains(&ip) {
                            entry.1.push(ip);
                        }
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    out
}

fn read_batteries() -> Vec<BatteryStats> {
    let mut list = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return list;
    };
    let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for path in dirs {
        if read_trimmed(path.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        let id = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("BAT0")
            .to_owned();
        let voltage_uv = read_u64(path.join("voltage_now"));
        let to_mwh = |energy_uwh: Option<u64>, charge_uah: Option<u64>| -> Option<u32> {
            if let Some(e) = energy_uwh {
                return Some((e / 1000) as u32);
            }
            let c = charge_uah?;
            let v = voltage_uv?;
            Some(((c as u128 * v as u128) / 1_000_000_000) as u32)
        };
        let designed_capacity = to_mwh(
            read_u64(path.join("energy_full_design")),
            read_u64(path.join("charge_full_design")),
        );
        let full_capacity = to_mwh(
            read_u64(path.join("energy_full")),
            read_u64(path.join("charge_full")),
        );
        let capacity = to_mwh(
            read_u64(path.join("energy_now")),
            read_u64(path.join("charge_now")),
        );
        let status_raw = read_trimmed(path.join("status")).unwrap_or_default();
        let (state, plugged_in) = match status_raw.as_str() {
            "Charging" => ("charging", true),
            "Discharging" => ("discharging", false),
            "Full" => ("full", true),
            _ => ("idle", true),
        };
        let power_mw = read_u64(path.join("power_now"))
            .map(|uw| (uw / 1000) as i32)
            .or_else(|| {
                let ua = read_u64(path.join("current_now"))?;
                let uv = voltage_uv?;
                Some(((ua as u128 * uv as u128) / 1_000_000_000) as i32)
            })
            .map(|mw| if state == "discharging" { -mw } else { mw });
        let percent = read_u64(path.join("capacity"))
            .map(|c| c.min(100) as f32)
            .or_else(|| {
                let rem = capacity? as f32;
                let full = full_capacity? as f32;
                (full > 0.0).then(|| (rem / full * 100.0).clamp(0.0, 100.0))
            })
            .unwrap_or(0.0);

        let info = Arc::new(BatteryInfo {
            id: id.clone(),
            name: read_trimmed(path.join("model_name")).unwrap_or(id),
            manufacturer: read_trimmed(path.join("manufacturer")).unwrap_or_default(),
            serial: read_trimmed(path.join("serial_number")).unwrap_or_default(),
            chemistry: read_trimmed(path.join("technology")).unwrap_or_default(),
            designed_capacity,
            full_capacity,
            cycle_count: read_u64(path.join("cycle_count")).map(|v| v as u32),
            manufactured: None,
        });

        list.push(BatteryStats {
            info,
            percent,
            capacity,
            rate: power_mw,
            voltage: voltage_uv.map(|uv| (uv / 1000) as u32),
            state,
            plugged_in,
            critical: percent <= 5.0 && !plugged_in,
            ..BatteryStats::default()
        });
    }
    list
}

fn read_rapl_package_uj() -> Option<u64> {
    let base = Path::new("/sys/class/powercap/intel-rapl:0");
    read_u64(base.join("energy_uj"))
}

fn read_hwmon_cpu_sensors(package_watts: Option<f32>) -> Option<CpuSensors> {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return None;
    };

    let mut package_celsius: Option<f32> = None;
    let mut control_celsius: Option<f32> = None;
    let mut acpi_fallback_celsius: Option<f32> = None;
    let mut core_temperatures: Vec<CoreTemperature> = Vec::new();
    let mut board_fans: Vec<CpuFanReading> = Vec::new();
    let mut board_sensor: Option<String> = None;
    let mut fan_channel: u8 = 0;

    let mut dirs: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    for dir in dirs {
        let name = read_trimmed(dir.join("name")).unwrap_or_default();
        let lower = name.to_ascii_lowercase();

        let is_cpu_temp = matches!(
            lower.as_str(),
            "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "soc_thermal"
        );
        let is_acpi = lower == "acpitz";

        if is_cpu_temp || is_acpi {
            if let Ok(files) = fs::read_dir(&dir) {
                let mut temp_indices: Vec<u32> = Vec::new();
                for f in files.flatten() {
                    if let Ok(fname) = f.file_name().into_string() {
                        if let Some(rest) = fname
                            .strip_prefix("temp")
                            .and_then(|s| s.strip_suffix("_input"))
                        {
                            if let Ok(idx) = rest.parse::<u32>() {
                                temp_indices.push(idx);
                            }
                        }
                    }
                }
                temp_indices.sort_unstable();

                for idx in temp_indices {
                    let Some(milli_c) = read_u64(dir.join(format!("temp{idx}_input"))) else {
                        continue;
                    };
                    let celsius = milli_c as f32 / 1000.0;
                    if !(0.0..=150.0).contains(&celsius) {
                        continue;
                    }
                    let label = read_trimmed(dir.join(format!("temp{idx}_label")))
                        .unwrap_or_default();
                    let label_lower = label.to_ascii_lowercase();

                    if is_acpi {
                        if acpi_fallback_celsius.is_none() {
                            acpi_fallback_celsius = Some(celsius);
                        }
                        continue;
                    }

                    if label_lower.starts_with("package")
                        || label_lower == "tdie"
                        || (label_lower.is_empty() && package_celsius.is_none())
                    {
                        package_celsius = Some(celsius);
                    } else if label_lower == "tctl" {
                        control_celsius = Some(celsius);
                    } else if let Some(core_str) = label_lower.strip_prefix("core ") {
                        if let Ok(core_idx) = core_str.trim().parse::<u32>() {
                            core_temperatures.push(CoreTemperature {
                                group: 0,
                                processor: core_idx.min(u8::MAX as u32) as u8,
                                celsius,
                            });
                        }
                    }
                }
            }
        }

        // Collect fan RPM readings from any hwmon chip exposing fan*_input.
        if let Ok(files) = fs::read_dir(&dir) {
            let mut fan_indices: Vec<u32> = Vec::new();
            for f in files.flatten() {
                if let Ok(fname) = f.file_name().into_string() {
                    if let Some(rest) = fname
                        .strip_prefix("fan")
                        .and_then(|s| s.strip_suffix("_input"))
                    {
                        if let Ok(idx) = rest.parse::<u32>() {
                            fan_indices.push(idx);
                        }
                    }
                }
            }
            fan_indices.sort_unstable();
            for idx in fan_indices {
                if let Some(rpm) = read_u64(dir.join(format!("fan{idx}_input"))) {
                    if rpm > 0 && rpm <= 20_000 {
                        if board_sensor.is_none() && !name.is_empty() {
                            board_sensor = Some(name.clone());
                        }
                        board_fans.push(CpuFanReading {
                            channel: fan_channel,
                            rpm: rpm as f32,
                        });
                        fan_channel = fan_channel.saturating_add(1);
                    }
                }
            }
        }
    }

    let pkg = package_celsius.or(acpi_fallback_celsius);
    if pkg.is_none()
        && control_celsius.is_none()
        && core_temperatures.is_empty()
        && board_fans.is_empty()
        && package_watts.is_none()
    {
        return None;
    }

    Some(CpuSensors {
        state: SensorState::Ready,
        package_celsius: pkg,
        control_celsius,
        core_temperatures,
        package_watts,
        board_sensor,
        board_fans,
        ..CpuSensors::default()
    })
}

pub struct LinuxHardwareSource {
    cpu: Arc<CpuInfo>,
    memory: Arc<MemoryInfo>,
    gpu: LinuxGpuTracker,
    prev_instant: Option<Instant>,
    prev_disks: HashMap<String, DiskSample>,
    prev_nics: HashMap<String, NetBytes>,
    prev_rapl_uj: Option<u64>,
}

impl LinuxHardwareSource {
    pub fn new() -> Self {
        Self {
            cpu: Arc::new(read_cpu_info()),
            memory: Arc::new(read_memory_info()),
            gpu: LinuxGpuTracker::new(),
            prev_instant: None,
            prev_disks: HashMap::new(),
            prev_nics: HashMap::new(),
            prev_rapl_uj: read_rapl_package_uj(),
        }
    }

    fn sample_disks(&mut self, dt_secs: Option<f64>) -> Vec<DiskStats> {
        let mut out = Vec::new();
        let diskstats = parse_diskstats();
        let mounts = read_mount_points_by_block();

        let Ok(entries) = fs::read_dir("/sys/block") else {
            return out;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| is_physical_block_device(n))
            .collect();
        names.sort();

        for (index, name) in names.into_iter().enumerate() {
            let block_path = Path::new("/sys/block").join(&name);
            let size_sectors = read_u64(block_path.join("size")).unwrap_or(0);
            if size_sectors == 0 {
                continue;
            }
            let model = read_trimmed(block_path.join("device/model")).unwrap_or_else(|| name.clone());
            let ssd = read_u64(block_path.join("queue/rotational")).map(|r| r == 0);
            let removable = read_u64(block_path.join("removable")).unwrap_or(0) != 0;
            let bus = classify_disk_bus(&name, &block_path);
            let volumes = mounts.get(&name).cloned().unwrap_or_default();

            let cur = diskstats.get(&name).copied();
            let prev = self.prev_disks.get(&name).copied();
            let (read_bps, write_bps, active, response_ms) = match (prev, cur, dt_secs) {
                (Some(p), Some(c), Some(dt)) if dt > 0.001 => {
                    let dr_bytes = c
                        .sectors_read
                        .saturating_sub(p.sectors_read)
                        .saturating_mul(512);
                    let dw_bytes = c
                        .sectors_written
                        .saturating_sub(p.sectors_written)
                        .saturating_mul(512);
                    let r_bps = (dr_bytes as f64 / dt).round() as u64;
                    let w_bps = (dw_bytes as f64 / dt).round() as u64;
                    let io_ms = c.io_ms.saturating_sub(p.io_ms) as f64;
                    let active_pct = ((io_ms / (dt * 1000.0)) * 100.0).clamp(0.0, 100.0) as f32;
                    let ops = c
                        .reads_completed
                        .saturating_sub(p.reads_completed)
                        .saturating_add(c.writes_completed.saturating_sub(p.writes_completed));
                    let total_wait_ms = c
                        .read_ms
                        .saturating_sub(p.read_ms)
                        .saturating_add(c.write_ms.saturating_sub(p.write_ms));
                    let resp = if ops > 0 {
                        Some(total_wait_ms as f32 / ops as f32)
                    } else {
                        Some(0.0)
                    };
                    (Some(r_bps), Some(w_bps), Some(active_pct), resp)
                }
                _ => (None, None, None, None),
            };
            if let Some(c) = cur {
                self.prev_disks.insert(name.clone(), c);
            }

            let info = Arc::new(DiskInfo {
                index: index as u32,
                history_id: name,
                model,
                size: size_sectors.saturating_mul(512),
                bus,
                ssd,
                removable,
                volumes,
            });

            out.push(DiskStats {
                info,
                active,
                read: read_bps,
                write: write_bps,
                response_ms,
                temperature: read_disk_temperature(&block_path),
                temperature_warning: None,
                performance_volumes: None,
            });
        }
        out
    }

    fn sample_nics(&mut self, dt_secs: Option<f64>) -> Vec<NicStats> {
        let mut out = Vec::new();
        let net_dev = parse_proc_net_dev();
        let ips = read_interface_ips();

        let Ok(entries) = fs::read_dir("/sys/class/net") else {
            return out;
        };
        let mut names: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string() {
                if name != "lo" {
                    names.insert(name, entry.path());
                }
            }
        }

        for (name, path) in names {
            let operstate = read_trimmed(path.join("operstate")).unwrap_or_default();
            let has_ip = ips
                .get(&name)
                .is_some_and(|(v4, v6)| !v4.is_empty() || !v6.is_empty());
            if operstate == "down" && !has_ip {
                continue;
            }
            let kind = if path.join("wireless").exists() || path.join("phy80211").exists() {
                "wifi"
            } else if !path.join("device").exists() {
                "virtual"
            } else {
                "ethernet"
            };
            let mac = read_trimmed(path.join("address"))
                .filter(|m| m != "00:00:00:00:00:00")
                .map(|m| m.to_ascii_uppercase());
            let link_speed = read_u64(path.join("speed"))
                .filter(|&mbps| mbps < 1_000_000)
                .map(|mbps| mbps.saturating_mul(1_000_000))
                .unwrap_or(0);
            let (ipv4, ipv6) = ips.get(&name).cloned().unwrap_or_default();

            let cur = net_dev.get(&name).copied().unwrap_or_default();
            let (rx, tx) = match (self.prev_nics.get(&name).copied(), dt_secs) {
                (Some(prev), Some(dt)) if dt > 0.001 => (
                    (cur.rx.saturating_sub(prev.rx) as f64 / dt).round() as u64,
                    (cur.tx.saturating_sub(prev.tx) as f64 / dt).round() as u64,
                ),
                _ => (0, 0),
            };
            self.prev_nics.insert(name.clone(), cur);

            let info = Arc::new(NicInfo {
                id: name.clone(),
                history_guid: name.clone(),
                name: name.clone(),
                description: name,
                kind,
                link_speed,
                receive_link_speed: link_speed,
                transmit_link_speed: link_speed,
                mac,
                ipv4,
                ipv6,
            });
            out.push(NicStats { info, rx, tx });
        }
        out
    }
}

impl Default for LinuxHardwareSource {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareSource for LinuxHardwareSource {
    fn sample(&mut self, _busy_gpus: &[u64]) -> Hardware {
        let now = Instant::now();
        let dt_secs = self
            .prev_instant
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64());

        let (cpu_mhz, core_mhz) = read_core_clocks(self.cpu.logical);
        let disks = self.sample_disks(dt_secs);
        let nics = self.sample_nics(dt_secs);
        let batteries = read_batteries();

        let mut power = CpuPower::default();
        if let Some(cur_uj) = read_rapl_package_uj() {
            if let (Some(prev_uj), Some(dt)) = (self.prev_rapl_uj, dt_secs) {
                if dt > 0.01 && cur_uj >= prev_uj {
                    let watts = ((cur_uj - prev_uj) as f64 / 1_000_000.0 / dt) as f32;
                    if watts.is_finite() && (0.0..=1000.0).contains(&watts) {
                        power.package = Some(watts);
                    }
                }
            }
            self.prev_rapl_uj = Some(cur_uj);
        }

        let gpus = self.gpu.sample_gpus();
        let cpu_sensors = read_hwmon_cpu_sensors(power.package);

        self.prev_instant = Some(now);

        Hardware {
            cpu: self.cpu.clone(),
            cpu_mhz,
            core_mhz,
            power,
            cpu_sensors,
            memory: self.memory.clone(),
            disks,
            nics,
            gpus,
            batteries,
            ..Hardware::default()
        }
    }

    fn gpu_node_engine(&self, _luid: u64, _node: u32) -> Option<usize> {
        None
    }

    fn refresh_gpus(&mut self, _unknown: &HashSet<u64>) {}

    fn gpu_adapters(&self) -> GpuAdapters {
        GpuAdapters::default()
    }
}
