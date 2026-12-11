//! Linux host adapters for Windows-specific desktop lifecycle modules.

pub(crate) mod window_state {
    use std::path::PathBuf;

    pub fn install(_hwnd: isize, _path: PathBuf) {}
    pub fn flush() {}
}

pub(crate) mod window_motion {
    use std::sync::atomic::{AtomicBool, Ordering};

    static ENABLED: AtomicBool = AtomicBool::new(true);

    pub fn enabled() -> bool {
        ENABLED.load(Ordering::Acquire)
    }

    pub fn set_enabled(_hwnd: Option<isize>, on: bool) {
        ENABLED.store(on, Ordering::Release);
    }
}

pub(crate) mod memory_pressure {
    pub fn available_memory() -> usize {
        let Ok(text) = std::fs::read_to_string("/proc/meminfo") else {
            return 4 * 1024 * 1024 * 1024;
        };
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(kib) = rest.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()) {
                    return kib.saturating_mul(1024).min(usize::MAX as u64) as usize;
                }
            }
        }
        4 * 1024 * 1024 * 1024
    }

    pub fn reduced(headroom: usize, current: bool) -> bool {
        const ENTER: usize = 512 * 1024 * 1024;
        const EXIT: usize = 1024 * 1024 * 1024;
        if current {
            headroom < EXIT
        } else {
            headroom < ENTER
        }
    }

    pub fn decommit_unused_heaps() {}

    pub fn release_process_memory() {}
}

pub(crate) mod instance {
    use crate::native_runtime::Host;

    pub struct Owner;

    #[derive(Debug)]
    pub struct InstanceError(pub i32);

    #[derive(Clone, Copy, Debug)]
    pub struct Code(pub i32);

    impl InstanceError {
        pub fn report(&self) {}
        pub fn code(&self) -> Code {
            Code(self.0)
        }
    }

    pub fn acquire(_id: &str, _args: &[String]) -> Result<Option<Owner>, InstanceError> {
        Ok(Some(Owner))
    }

    pub fn shutdown(_host: &Host) {}
}

pub(crate) mod autostart {
    use crate::native_runtime::Host;
    use std::path::Path;

    pub fn enabled(_name: &str) -> bool {
        false
    }

    pub fn disable(_name: &str) -> Result<(), String> {
        Ok(())
    }

    pub fn running_as_copy() -> bool {
        false
    }

    pub fn enable_admin(_app: &Host, _path: &Path) -> Result<(), String> {
        Err("Autostart is not yet implemented on Linux.".into())
    }

    pub fn enable_installed(_name: &str) -> Result<(), String> {
        Err("Autostart is not yet implemented on Linux.".into())
    }

    pub fn enable_current(_name: &str) -> Result<(), String> {
        Err("Autostart is not yet implemented on Linux.".into())
    }

    pub fn installed(_name: &str) -> Option<std::path::PathBuf> {
        None
    }

    pub fn follow_admin(_app: &Host, _old_source: Option<&Path>) {}
}

pub(crate) mod packaging {
    pub fn run_mode() -> Option<i32> {
        None
    }

    pub fn is_installed() -> bool {
        false
    }
}

pub(crate) mod leftovers {
    pub fn is_close_arg(arg: &str) -> bool {
        arg == "--argus-close-copies"
    }

    pub fn close_copies(_id: &str) {}
}

pub(crate) mod automation {
    use crate::native_runtime::Host;
    use argus_app::automation::AccessStatus;

    pub fn run_mode(_id: &str) -> Option<i32> {
        None
    }

    pub fn apply(_host: &Host, _on: bool) {}

    pub fn status(_host: &Host) -> AccessStatus {
        AccessStatus::default()
    }

    pub fn shutdown() {}
}
