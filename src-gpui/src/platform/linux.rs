//! Linux platform adapter for the GPUI host.

use crate::{Options, native_runtime::Host};
use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(crate) fn attach_window(host: &Host, options: &Options, window: &mut Window, _cx: &mut App) {
    if let Ok(handle) = window.window_handle() {
        match handle.as_raw() {
            RawWindowHandle::Xlib(h) => crate::shell::set_main_window_x11(h.window as u32),
            RawWindowHandle::Xcb(h) => crate::shell::set_main_window_x11(h.window.get()),
            _ => {}
        }
    }
    if !options.test {
        crate::shell::hotkey::init(host);
        crate::shell::build_tray(host);
    }
}

pub(crate) fn keep_on_top(_host: &Host, on: bool) {
    crate::shell::keep_on_top_x11(on);
}

pub(crate) fn supports_backdrop() -> bool {
    false
}

pub(crate) fn is_dark(theme: crate::settings::Theme) -> bool {
    crate::shell::dark(theme)
}

pub(crate) fn system_motion() -> bool {
    true
}

pub(crate) fn process_window(_pid: u32) -> Option<argus_core::app_windows::ProcessWindow> {
    None
}

pub(crate) fn window_state(_handle: isize) -> Option<argus_core::app_windows::WindowState> {
    None
}

pub(crate) fn start_window_picker(_host: &Host) {}

pub(crate) fn cancel_window_picker(_host: &Host) {}

pub(crate) fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(400)
}

pub(crate) const KERNEL_SENSORS_SUPPORTED: bool = false;

pub(crate) const INSTALLER_ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

pub(crate) fn update_targets() -> [String; 2] {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    [platform.clone(), format!("{platform}-appimage")]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NonInteractiveSession {
    pub reason: String,
}

impl NonInteractiveSession {
    pub(crate) fn session_label(&self) -> String {
        self.reason.clone()
    }

    pub(crate) fn station_flags_label(&self) -> String {
        "none".into()
    }
}

impl std::fmt::Display for NonInteractiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "cannot start Argus without a graphical display ({})",
            self.reason
        )
    }
}

pub(crate) fn require_interactive_desktop() -> Result<(), NonInteractiveSession> {
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    if has_wayland || has_x11 {
        Ok(())
    } else {
        Err(NonInteractiveSession {
            reason: "neither WAYLAND_DISPLAY nor DISPLAY is set".into(),
        })
    }
}
