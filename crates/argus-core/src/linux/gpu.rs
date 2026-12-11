//! Linux GPU telemetry via NVML (NVIDIA, dynamically loaded at runtime) and
//! `/sys/class/drm` + `hwmon` fallback for AMD and Intel adapters.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(target_os = "linux")]
use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor, TemperatureThreshold};
#[cfg(target_os = "linux")]
use nvml_wrapper::enums::device::UsedGpuMemory;
#[cfg(target_os = "linux")]
use nvml_wrapper::Nvml;

use crate::gpu_process::ProcessGpu;
use crate::hardware::{GpuInfo, GpuPowerSource, GpuStats, GpuUtilSource};

fn read_trimmed(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_u64(path: impl AsRef<Path>) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn read_hwmon_metrics(device_dir: &Path) -> (Option<f32>, Option<u32>, Option<f32>, Option<f32>) {
    let hwmon_root = device_dir.join("hwmon");
    let Ok(entries) = fs::read_dir(&hwmon_root) else {
        return (None, None, None, None);
    };
    let mut temp_c = None;
    let mut fan_rpm = None;
    let mut power_w = None;
    let mut power_cap_w = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        if temp_c.is_none() {
            if let Some(milli_c) = read_u64(dir.join("temp1_input")) {
                let c = milli_c as f32 / 1000.0;
                if (0.0..=150.0).contains(&c) {
                    temp_c = Some(c);
                }
            }
        }
        if fan_rpm.is_none() {
            if let Some(rpm) = read_u64(dir.join("fan1_input")) {
                fan_rpm = Some(rpm.min(u32::MAX as u64) as u32);
            }
        }
        if power_w.is_none() {
            if let Some(uw) =
                read_u64(dir.join("power1_average")).or_else(|| read_u64(dir.join("power1_input")))
            {
                let w = uw as f32 / 1_000_000.0;
                if (0.0..=2000.0).contains(&w) {
                    power_w = Some(w);
                }
            }
        }
        if power_cap_w.is_none() {
            if let Some(uw) = read_u64(dir.join("power1_cap")) {
                let w = uw as f32 / 1_000_000.0;
                if (1.0..=2000.0).contains(&w) {
                    power_cap_w = Some(w);
                }
            }
        }
    }
    (temp_c, fan_rpm, power_w, power_cap_w)
}

fn read_pci_slot(device_dir: &Path) -> Option<String> {
    let uevent = fs::read_to_string(device_dir.join("uevent")).ok()?;
    for line in uevent.lines() {
        if let Some(slot) = line.strip_prefix("PCI_SLOT_NAME=") {
            let slot = slot.trim();
            if !slot.is_empty() {
                return Some(slot.to_ascii_lowercase());
            }
        }
    }
    None
}

fn drm_card_name(vendor_hex: &str, device_dir: &Path, card_name: &str) -> String {
    let device_hex = read_trimmed(device_dir.join("device")).unwrap_or_default();
    match vendor_hex {
        "0x10de" => format!("NVIDIA GPU ({card_name}, {device_hex})"),
        "0x1002" => format!("AMD Radeon GPU ({card_name}, {device_hex})"),
        "0x8086" => format!("Intel Graphics ({card_name}, {device_hex})"),
        _ => format!("Linux DRM GPU ({card_name})"),
    }
}

pub struct LinuxGpuTracker {
    #[cfg(target_os = "linux")]
    nvml: Option<Nvml>,
    #[cfg(target_os = "linux")]
    nvml_driver_version: Option<String>,
    info_cache: HashMap<String, Arc<GpuInfo>>,
}

impl LinuxGpuTracker {
    pub fn new() -> Self {
        #[cfg(target_os = "linux")]
        let (nvml, nvml_driver_version) = match Nvml::init() {
            Ok(n) => {
                let ver = n.sys_driver_version().ok();
                (Some(n), ver)
            }
            Err(_) => (None, None),
        };

        Self {
            #[cfg(target_os = "linux")]
            nvml,
            #[cfg(target_os = "linux")]
            nvml_driver_version,
            info_cache: HashMap::new(),
        }
    }

    pub fn has_nvml(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.nvml.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    pub fn sample_gpus(&mut self) -> Vec<GpuStats> {
        let mut out = Vec::new();
        let mut covered_nvml = false;

        #[cfg(target_os = "linux")]
        if let Some(nvml) = &self.nvml {
            if let Ok(count) = nvml.device_count() {
                for idx in 0..count {
                    let Ok(dev) = nvml.device_by_index(idx) else {
                        continue;
                    };
                    covered_nvml = true;
                    let id = format!("nvml:{idx}");
                    let mem = dev.memory_info().ok();
                    let dedicated_total = mem.as_ref().map(|m| m.total).unwrap_or(0);
                    let dedicated_used = mem.as_ref().map(|m| m.used).unwrap_or(0);

                    let info = self
                        .info_cache
                        .entry(id.clone())
                        .or_insert_with(|| {
                            let name = dev
                                .name()
                                .unwrap_or_else(|_| format!("NVIDIA GPU {idx}"));
                            let temp_max = dev
                                .temperature_threshold(TemperatureThreshold::Slowdown)
                                .ok()
                                .map(|v| v as f32);
                            Arc::new(GpuInfo {
                                id: id.clone(),
                                history_id: Some(id.clone()),
                                name,
                                dedicated_total,
                                shared_total: 0,
                                engines: vec![
                                    "3D".to_owned(),
                                    "Memory".to_owned(),
                                    "Video Encode".to_owned(),
                                    "Video Decode".to_owned(),
                                ],
                                temperature_max: temp_max,
                                intel_integrated: false,
                                driver_version: self.nvml_driver_version.clone(),
                                driver_date: None,
                                direct_x: None,
                            })
                        })
                        .clone();

                    let util_rates = dev.utilization_rates().ok();
                    let gpu_util = util_rates.as_ref().map(|u| u.gpu as f32).unwrap_or(0.0);
                    let mem_util = util_rates.as_ref().map(|u| u.memory as f32).unwrap_or(0.0);
                    let enc_util = dev
                        .encoder_utilization()
                        .ok()
                        .map(|u| u.utilization as f32)
                        .unwrap_or(0.0);
                    let dec_util = dev
                        .decoder_utilization()
                        .ok()
                        .map(|u| u.utilization as f32)
                        .unwrap_or(0.0);
                    let util = gpu_util.max(enc_util).max(dec_util).clamp(0.0, 100.0);

                    let temperature = dev
                        .temperature(TemperatureSensor::Gpu)
                        .ok()
                        .map(|t| t as f32);
                    let board_power = dev.power_usage().ok().map(|mw| mw as f32 / 1000.0);
                    let board_power_limit = dev
                        .enforced_power_limit()
                        .or_else(|_| dev.power_management_limit())
                        .ok()
                        .map(|mw| mw as f32 / 1000.0);
                    let power = match (board_power, board_power_limit) {
                        (Some(w), Some(lim)) if lim > 0.1 => Some((w / lim * 100.0).clamp(0.0, 200.0)),
                        _ => None,
                    };
                    let clock_mhz = dev.clock_info(Clock::Graphics).ok().map(|c| c as f32);
                    let clock_max_mhz = dev.max_clock_info(Clock::Graphics).ok().map(|c| c as f32);
                    let memory_clock_mhz = dev.clock_info(Clock::Memory).ok().map(|c| c as f32);

                    out.push(GpuStats {
                        info,
                        util,
                        util_source: GpuUtilSource::Nvml,
                        engines: vec![gpu_util, mem_util, enc_util, dec_util],
                        dedicated_used,
                        shared_used: 0,
                        temperature,
                        fan_rpm: None,
                        power,
                        board_power,
                        board_power_limit,
                        power_source: board_power.map(|_| GpuPowerSource::Nvml),
                        clock_mhz,
                        clock_max_mhz,
                        voltage_mv: None,
                        memory_clock_mhz,
                        core_vid_mv: None,
                        kernel_sensor_state: None,
                        kernel_sensor_supported: false,
                        integrated_sensors: None,
                        low_power: false,
                    });
                }
            }
        }

        // Discover non-NVIDIA (or fallback NVIDIA) DRM cards from /sys/class/drm/card*
        self.sample_drm_cards(covered_nvml, &mut out);
        out
    }

    fn sample_drm_cards(&mut self, skip_nvidia: bool, out: &mut Vec<GpuStats>) {
        let Ok(entries) = fs::read_dir("/sys/class/drm") else {
            return;
        };
        let mut cards: BTreeMap<String, PathBuf> = BTreeMap::new();
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if let Some(rest) = name.strip_prefix("card") {
                if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                    cards.insert(name, entry.path());
                }
            }
        }

        for (card_name, card_path) in cards {
            let device_dir = card_path.join("device");
            let Some(vendor) = read_trimmed(device_dir.join("vendor")) else {
                continue;
            };
            let vendor_lower = vendor.to_ascii_lowercase();
            if skip_nvidia && vendor_lower == "0x10de" {
                continue;
            }

            let pci_slot = read_pci_slot(&device_dir).unwrap_or_else(|| card_name.clone());
            let id = format!("drm:{pci_slot}");
            let intel_integrated = vendor_lower == "0x8086"
                && (pci_slot.ends_with(":00:02.0") || pci_slot == "0000:00:02.0");

            let dedicated_total = read_u64(device_dir.join("mem_info_vram_total")).unwrap_or(0);
            let dedicated_used = read_u64(device_dir.join("mem_info_vram_used")).unwrap_or(0);
            let util = read_u64(device_dir.join("gpu_busy_percent"))
                .map(|v| (v as f32).clamp(0.0, 100.0))
                .unwrap_or(0.0);

            let (temperature, fan_rpm, board_power, board_power_limit) =
                read_hwmon_metrics(&device_dir);
            let power = match (board_power, board_power_limit) {
                (Some(w), Some(lim)) if lim > 0.1 => Some((w / lim * 100.0).clamp(0.0, 200.0)),
                _ => None,
            };

            let clock_mhz = read_u64(card_path.join("gt_cur_freq_mhz")).map(|v| v as f32);
            let clock_max_mhz = read_u64(card_path.join("gt_max_freq_mhz")).map(|v| v as f32);

            let info = self
                .info_cache
                .entry(id.clone())
                .or_insert_with(|| {
                    Arc::new(GpuInfo {
                        id: id.clone(),
                        history_id: Some(id.clone()),
                        name: drm_card_name(&vendor_lower, &device_dir, &card_name),
                        dedicated_total,
                        shared_total: 0,
                        engines: vec!["3D".to_owned()],
                        temperature_max: None,
                        intel_integrated,
                        driver_version: None,
                        driver_date: None,
                        direct_x: None,
                    })
                })
                .clone();

            out.push(GpuStats {
                info,
                util,
                util_source: GpuUtilSource::Windows,
                engines: vec![util],
                dedicated_used,
                shared_used: 0,
                temperature,
                fan_rpm,
                power,
                board_power,
                board_power_limit,
                power_source: None,
                clock_mhz,
                clock_max_mhz,
                voltage_mv: None,
                memory_clock_mhz: None,
                core_vid_mv: None,
                kernel_sensor_state: None,
                kernel_sensor_supported: false,
                integrated_sensors: None,
                low_power: false,
            });
        }
    }

    pub fn sample_process_gpu(&self) -> HashMap<u32, ProcessGpu> {
        let mut out: HashMap<u32, ProcessGpu> = HashMap::new();
        #[cfg(target_os = "linux")]
        if let Some(nvml) = &self.nvml {
            if let Ok(count) = nvml.device_count() {
                for idx in 0..count {
                    let Ok(dev) = nvml.device_by_index(idx) else {
                        continue;
                    };
                    let mut record = |pid: u32, used: UsedGpuMemory| {
                        let bytes = match used {
                            UsedGpuMemory::Used(b) => b,
                            UsedGpuMemory::Unavailable => 0,
                        };
                        let entry = out.entry(pid).or_default();
                        entry.dedicated = Some(entry.dedicated.unwrap_or(0).saturating_add(bytes));
                    };
                    if let Ok(procs) = dev.running_graphics_processes() {
                        for p in procs {
                            record(p.pid, p.used_gpu_memory);
                        }
                    }
                    if let Ok(procs) = dev.running_compute_processes() {
                        for p in procs {
                            record(p.pid, p.used_gpu_memory);
                        }
                    }
                }
            }
        }
        out
    }
}

impl Default for LinuxGpuTracker {
    fn default() -> Self {
        Self::new()
    }
}
