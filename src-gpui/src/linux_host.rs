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
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;

    use crate::native_runtime::Host;

    pub struct Owner {
        _lock_file: File,
    }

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

    fn lock_path(id: &str) -> PathBuf {
        let safe: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join(format!("{safe}.lock"));
        }
        let uid = unsafe { libc::geteuid() };
        PathBuf::from(format!("/tmp/{safe}-{uid}.lock"))
    }

    pub fn acquire(id: &str, _args: &[String]) -> Result<Option<Owner>, InstanceError> {
        let path = lock_path(id);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| InstanceError(e.raw_os_error().unwrap_or(1)))?;

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Ok(Some(Owner { _lock_file: file }))
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
                Ok(None)
            } else {
                Err(InstanceError(err.raw_os_error().unwrap_or(1)))
            }
        }
    }

    pub fn shutdown(_host: &Host) {}
}

pub(crate) mod autostart {
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::native_runtime::Host;

    fn autostart_dir() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("autostart"));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("autostart"))
    }

    fn desktop_path(name: &str) -> Option<PathBuf> {
        let safe = name.to_ascii_lowercase().replace(' ', "-");
        autostart_dir().map(|d| d.join(format!("{safe}.desktop")))
    }

    fn write_desktop_entry(name: &str, exe: &Path) -> Result<(), String> {
        let path = desktop_path(name).ok_or_else(|| "HOME is not set".to_owned())?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let exec = exe.to_string_lossy();
        let content = format!(
            "[Desktop Entry]\nType=Application\nName={name}\nExec=\"{exec}\"\nHidden=false\nNoDisplay=false\nX-GNOME-Autostart-enabled=true\n"
        );
        fs::write(&path, content).map_err(|e| e.to_string())
    }

    pub fn enabled(name: &str) -> bool {
        let Some(path) = desktop_path(name) else {
            return false;
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return false;
        };
        let mut hidden = false;
        let mut gnome_enabled = true;
        for line in text.lines() {
            if let Some((k, v)) = line.trim().split_once('=') {
                if k.trim() == "Hidden" {
                    hidden = v.trim().eq_ignore_ascii_case("true");
                } else if k.trim() == "X-GNOME-Autostart-enabled" {
                    gnome_enabled = v.trim().eq_ignore_ascii_case("true");
                }
            }
        }
        !hidden && gnome_enabled
    }

    pub fn disable(name: &str) -> Result<(), String> {
        let Some(path) = desktop_path(name) else {
            return Ok(());
        };
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn running_as_copy() -> bool {
        false
    }

    pub fn enable_admin(_app: &Host, path: &Path) -> Result<(), String> {
        write_desktop_entry("argus", path)
    }

    pub fn enable_installed(name: &str) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        write_desktop_entry(name, &exe)
    }

    pub fn enable_current(name: &str) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        write_desktop_entry(name, &exe)
    }

    pub fn installed(name: &str) -> Option<std::path::PathBuf> {
        let path = desktop_path(name)?;
        path.exists().then_some(path)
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
