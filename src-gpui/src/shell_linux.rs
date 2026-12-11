//! Linux desktop shell adapter for Argus (replaces Windows tray/taskbar/DWM shell).

use std::time::{Duration, Instant};

use crate::{
    native_runtime::Host,
    sampler::WindowState,
    settings::{Settings, TaskbarMonitor, TaskbarPlace, Theme, Thresholds, ValueFormat},
};
pub(crate) use crate::tray_anchor::Anchor;
pub(crate) use argus_view_logic::taskbar_layout::{
    Group as TaskbarGroup, Look as TaskbarLook, Target as TaskbarTarget,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowHandle(pub(crate) isize);

impl WindowHandle {
    pub(crate) fn raw(self) -> isize {
        self.0
    }
}

pub struct TextImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskbarAdjust {
    Start,
    To(u16),
    By(i32),
    TestDrag(i32),
    End { keep: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reach {
    pub side: TaskbarPlace,
    pub vertical: bool,
    pub offset: u16,
    pub whole: Option<u16>,
    pub most: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskbarAdjusted {
    pub reach: Reach,
    pub cut: usize,
    pub moved: bool,
    pub held: bool,
    pub taskbar: isize,
}

pub fn open_url(url: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn dark(theme: Theme) -> bool {
    match theme {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => {
            if let Ok(output) = std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", "color-scheme"])
                .output()
                && output.status.success()
            {
                let stdout = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
                if stdout.contains("prefer-dark") {
                    return true;
                }
                if stdout.contains("prefer-light") || stdout.contains("default") {
                    return false;
                }
            }
            if let Ok(gtk) = std::env::var("GTK_THEME") {
                let lower = gtk.to_ascii_lowercase();
                if lower.contains("dark") {
                    return true;
                }
                if lower.contains("light") {
                    return false;
                }
            }
            true
        }
    }
}

pub fn animations_enabled() -> bool {
    true
}

pub fn supports_mica() -> bool {
    false
}

pub fn show_main(_app: &Host) {}
pub fn toggle_main(_app: &Host) {}
pub fn apply_language(_app: &Host) {}
pub fn apply_theme(_app: &Host, _theme: Theme) {}
pub fn apply_tray(_settings: &Settings) {}
pub fn apply_thresholds(_thresholds: &Thresholds) {}
pub fn apply_taskbar_monitor(_app: &Host, _monitor: &TaskbarMonitor) {}
pub fn shutdown(_app: &Host) {}

pub fn test_tray_delay() -> Option<Duration> {
    None
}

pub fn set_tray_reading(_cpu: f64, _mem: f64) {}
pub fn set_tray_update(_app: &Host, _version: Option<&str>) {}
pub fn notify_update(_title: &str, _body: &str) {}
pub fn mark_right_press() {}
pub fn right_press() -> Option<Instant> {
    None
}
pub fn tray_hover(_app: &Host, _rest: bool) {}
pub fn sample_anchor() -> Anchor {
    Anchor {
        icon: [0, 0, 24, 24],
        work: [0, 0, 1920, 1080],
        monitor: [0, 0, 1920, 1080],
        scale: 1.0,
        overflow: None,
        aside: None,
    }
}

pub fn sampling_state(_hwnd: isize) -> WindowState {
    WindowState::Shown
}

pub fn window_state() -> WindowState {
    WindowState::Shown
}

pub fn flyout_open() -> bool {
    false
}
pub fn set_flyout_open(_open: bool) {}
pub fn set_card_open(_open: bool) {}
pub fn set_desktop_monitor_shown(_shown: bool) {}
pub fn cursor() -> [i32; 2] {
    [0, 0]
}
pub fn clear_preview_painter() {}
pub fn taskbar_default_family() -> &'static str {
    "Sans"
}
pub fn taskbar_light() -> bool {
    false
}
pub fn taskbar_color(_light: bool) -> u32 {
    0xFF1A1A1A
}
pub fn taskbar_preview(
    _groups: &[TaskbarGroup],
    _look: TaskbarLook,
    _family: &str,
    _light: bool,
    _scale: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    None
}
pub(crate) fn text_image(
    _text: &str,
    _family: &str,
    _size: f32,
    _color: [f32; 3],
) -> Option<TextImage> {
    None
}

pub fn set_taskbar_readings(_groups: Vec<TaskbarGroup>, _format: ValueFormat) {}
pub fn taskbar_cut() -> Vec<String> {
    Vec::new()
}
pub fn taskbar_reach() -> Option<Reach> {
    None
}
pub(crate) fn taskbar_adjusted() -> Option<TaskbarAdjusted> {
    None
}
pub(crate) fn taskbar_adjust(_action: TaskbarAdjust) {}
pub fn taskbar_monitor_anchor() -> Option<Anchor> {
    None
}
pub fn taskbar_monitor_rect() -> Option<[i32; 4]> {
    None
}
pub fn taskbar_monitor_on() -> Option<(String, bool)> {
    None
}
pub(crate) fn taskbar_hovered() -> Option<(TaskbarTarget, Anchor)> {
    None
}
pub(crate) fn rest_on_test_taskbar(_target: TaskbarTarget) -> Option<(TaskbarTarget, Anchor)> {
    None
}
pub(crate) fn taskbar_lit() -> Option<(TaskbarTarget, [i32; 4], Vec<([i32; 4], String)>)> {
    None
}
pub fn desk_monitor_rect() -> Option<[i32; 4]> {
    None
}
pub fn desk_hovered() -> Option<(String, Anchor)> {
    None
}
pub fn desk_spot(_reading: &str) -> Option<Anchor> {
    None
}
pub fn set_test_taskbar_edge(_edge: &str) -> bool {
    false
}
pub fn set_test_taskbar_length(_length: Option<i32>) {}
pub fn set_test_taskbar_work(_height: Option<i32>) {}
pub(crate) fn set_test_taskbar_hover(_target: Option<TaskbarTarget>) {}
pub fn test_taskbar_panel_anchor() -> Option<Anchor> {
    None
}

pub(crate) mod displays {
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Display {
        pub key: String,
        pub name: String,
        pub primary: bool,
        pub rect: [i32; 4],
        #[serde(skip)]
        pub monitor: isize,
    }

    impl Display {
        pub fn width(&self) -> i32 {
            self.rect[2] - self.rect[0]
        }

        pub fn height(&self) -> i32 {
            self.rect[3] - self.rect[1]
        }
    }

    pub fn displays() -> Vec<Display> {
        Vec::new()
    }

    pub fn set_test(_displays: Option<Vec<Display>>) {}
}

pub(crate) mod flyout {
    use super::WindowHandle;

    pub fn install(_window: &gpui_kit::gpui::Window) -> WindowHandle {
        WindowHandle(0)
    }
    pub fn set_alpha(_hwnd: WindowHandle, _alpha: Option<u8>) {}
    pub fn set_passive(_passive: bool) {}
    pub fn rect(_hwnd: WindowHandle) -> [i32; 4] {
        [0, 0, 0, 0]
    }
    pub fn place(_hwnd: WindowHandle, _x: i32, _y: i32, _w: i32, _h: i32) {}
    pub fn move_to(_hwnd: WindowHandle, _x: i32, _y: i32) {}
    pub fn dismiss_on_foreground(_pair: Option<(WindowHandle, isize)>) {}
    pub fn activate(_hwnd: WindowHandle) {}
    pub fn hide(_hwnd: WindowHandle) {}
    pub fn visible(_hwnd: WindowHandle) -> bool {
        false
    }
}

pub(crate) mod desk {
    use super::WindowHandle;
    use crate::settings::DesktopMonitor;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) struct Spot {
        pub reading: String,
        pub rect: [i32; 4],
    }

    pub fn install(_window: &gpui_kit::gpui::Window) -> WindowHandle {
        WindowHandle(0)
    }
    pub fn position(_hwnd: WindowHandle) -> (i32, i32) {
        (0, 0)
    }
    pub fn origin(
        _position: Option<[i32; 2]>,
        _w: i32,
        _h: i32,
        _margin: i32,
    ) -> (i32, i32) {
        (0, 0)
    }
    pub fn resized(_x: i32, _y: i32, _before: i32, _w: i32, _h: i32) -> (i32, i32) {
        (0, 0)
    }
    pub fn show(_hwnd: WindowHandle, _settings: &DesktopMonitor, _x: i32, _y: i32, _w: i32, _h: i32) {}
    pub fn work_width(_at: Option<(i32, i32)>) -> i32 {
        1920
    }
    pub fn set_spots(_spots: Vec<Spot>) {}
    pub fn visible(_hwnd: WindowHandle) -> bool {
        false
    }
    pub fn on_screen(_hwnd: WindowHandle) -> bool {
        false
    }
    pub fn spot_count() -> usize {
        0
    }
}

pub(crate) mod hotkey {
    use crate::hotkey::HotkeyError;
    use crate::native_runtime::Host;
    use crate::settings::Unsaved;

    pub struct HotkeyChange {
        pub unsaved: Unsaved,
        pub finish: HotkeyFinish,
    }

    pub struct HotkeyFinish;

    impl HotkeyFinish {
        pub fn run(
            self,
            _app: &Host,
            saved: std::io::Result<()>,
        ) -> (Result<(), HotkeyError>, Option<Unsaved>) {
            (saved.map_err(|_| HotkeyError::SaveFailed), None)
        }
    }

    pub fn error(_app: &Host) -> Option<HotkeyError> {
        None
    }

    pub fn set(app: &Host, hotkey: &str) -> Result<HotkeyChange, HotkeyError> {
        let value = hotkey.to_owned();
        let unsaved = app.settings().change(move |s| {
            s.hotkey = value.clone();
        });
        Ok(HotkeyChange {
            unsaved,
            finish: HotkeyFinish,
        })
    }

    pub fn set_enabled(app: &Host, enabled: bool) -> Result<HotkeyChange, HotkeyError> {
        let unsaved = app.settings().change(move |s| {
            s.hotkey_enabled = enabled;
        });
        Ok(HotkeyChange {
            unsaved,
            finish: HotkeyFinish,
        })
    }

    pub fn suspend(_app: &Host) {}
    pub fn resume(_app: &Host) {}
}
