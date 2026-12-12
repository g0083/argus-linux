//! Linux desktop shell adapter for Argus:
//! - X11/XWayland window activation, minimize/toggle, always-on-top, and display enumeration (`x11rb`)
//! - Freedesktop `org.kde.StatusNotifierItem` system tray icon with live CPU/Memory tooltip (`zbus`)
//! - Global show/hide hotkey via X11 `GrabKey` (`x11rb`)
//! - Desktop notifications (`notify-rust`)

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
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
    #[allow(dead_code)]
    pub(crate) fn raw(self) -> isize {
        self.0
    }
}

#[allow(dead_code)]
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

static MAIN_X11_WINDOW: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_main_window_x11(window_id: u32) {
    MAIN_X11_WINDOW.store(window_id, Ordering::Release);
}

fn main_window_x11() -> Option<u32> {
    let wid = MAIN_X11_WINDOW.load(Ordering::Acquire);
    (wid != 0).then_some(wid)
}

fn send_x11_client_message(
    conn: &x11rb::rust_connection::RustConnection,
    root: u32,
    window: u32,
    msg_type: u32,
    data: [u32; 5],
) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    let event = ClientMessageEvent::new(32, window, msg_type, data);
    let _ = conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    );
    let _ = conn.flush();
}

pub(crate) fn keep_on_top_x11(on: bool) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    use x11rb::rust_connection::RustConnection;

    let Some(wid) = main_window_x11() else {
        return;
    };
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return;
    };
    let Ok(Some(atom_state)) = conn
        .intern_atom(false, b"_NET_WM_STATE")
        .map(|c| c.reply().ok().map(|r| r.atom))
    else {
        return;
    };
    let Ok(Some(atom_above)) = conn
        .intern_atom(false, b"_NET_WM_STATE_ABOVE")
        .map(|c| c.reply().ok().map(|r| r.atom))
    else {
        return;
    };
    let action = if on { 1u32 } else { 0u32 };
    send_x11_client_message(&conn, screen.root, wid, atom_state, [action, atom_above, 0, 1, 0]);
}

fn show_main_x11() {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    use x11rb::rust_connection::RustConnection;

    let Some(wid) = main_window_x11() else {
        return;
    };
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return;
    };
    let _ = conn.map_window(wid);
    if let Ok(Some(atom_active)) = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .map(|c| c.reply().ok().map(|r| r.atom))
    {
        send_x11_client_message(&conn, screen.root, wid, atom_active, [1, 0, 0, 0, 0]);
    } else {
        let _ = conn.flush();
    }
}

fn toggle_main_x11() {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    use x11rb::rust_connection::RustConnection;

    let Some(wid) = main_window_x11() else {
        return;
    };
    let Ok((conn, screen_num)) = RustConnection::connect(None) else {
        return;
    };
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return;
    };
    let is_active = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| {
            conn.get_property(false, screen.root, r.atom, AtomEnum::WINDOW, 0, 1)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|prop| prop.value32().and_then(|mut it| it.next()))
        })
        == Some(wid);

    if is_active {
        if let Ok(Some(atom_change)) = conn
            .intern_atom(false, b"WM_CHANGE_STATE")
            .map(|c| c.reply().ok().map(|r| r.atom))
        {
            // IconicState = 3
            send_x11_client_message(&conn, screen.root, wid, atom_change, [3, 0, 0, 0, 0]);
        }
    } else {
        show_main_x11();
    }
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

#[allow(dead_code)]
pub fn supports_mica() -> bool {
    false
}

pub fn show_main(_app: &Host) {
    show_main_x11();
}

#[allow(dead_code)]
pub fn toggle_main(_app: &Host) {
    toggle_main_x11();
}

pub fn apply_language(_app: &Host) {}
pub fn apply_theme(_app: &Host, _theme: Theme) {}

pub fn apply_tray(settings: &Settings) {
    tray_sni::set_enabled(settings.tray_visible);
}

pub fn apply_thresholds(_thresholds: &Thresholds) {}
pub fn apply_taskbar_monitor(_app: &Host, _monitor: &TaskbarMonitor) {}

pub(crate) fn build_tray(host: &Host) {
    tray_sni::start(host.settings().get().tray_visible);
}

pub fn shutdown(_app: &Host) {
    hotkey::shutdown();
    tray_sni::shutdown();
}

pub fn test_tray_delay() -> Option<Duration> {
    None
}

pub fn set_tray_reading(cpu: f64, mem: f64) {
    tray_sni::set_reading(cpu, mem);
}

pub fn set_tray_update(_app: &Host, _version: Option<&str>) {}

pub fn notify_update(title: &str, body: &str) {
    let title = title.to_owned();
    let body = body.to_owned();
    let _ = std::thread::Builder::new()
        .name("argus-notify".into())
        .spawn(move || {
            let _ = notify_rust::Notification::new()
                .appname("Argus")
                .summary(&title)
                .body(&body)
                .icon("utilities-system-monitor")
                .show();
        });
}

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

#[allow(dead_code)]
pub fn window_state() -> WindowState {
    WindowState::Shown
}

pub fn window_title(_window: &gpui_kit::Window) -> String {
    argus_app::config::app_title()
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
#[allow(dead_code)]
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

/// Freedesktop `org.kde.StatusNotifierItem` D-Bus tray implementation.
mod tray_sni {
    use super::*;
    use smol::channel::{self, Sender};

    const APP_ICON_PNG: &[u8] = include_bytes!("../../resources/icons/32x32.png");

    enum TrayCmd {
        Reading(u8, u8),
        Enabled(bool),
        Shutdown,
    }

    static TRAY_TX: LazyLock<Mutex<Option<Sender<TrayCmd>>>> =
        LazyLock::new(|| Mutex::new(None));
    static LAST_CPU: AtomicU32 = AtomicU32::new(u32::MAX);
    static LAST_MEM: AtomicU32 = AtomicU32::new(u32::MAX);

    pub(super) fn decode_icon_argb32(png_bytes: &[u8]) -> Vec<(i32, i32, Vec<u8>)> {
        let Ok(img) = image::load_from_memory(png_bytes) else {
            return Vec::new();
        };
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut argb = Vec::with_capacity((w * h * 4) as usize);
        for px in rgba.pixels() {
            // StatusNotifierItem expects network byte order ARGB32
            argb.push(px[3]);
            argb.push(px[0]);
            argb.push(px[1]);
            argb.push(px[2]);
        }
        vec![(w as i32, h as i32, argb)]
    }

    pub(super) fn format_tooltip(cpu: u8, mem: u8) -> String {
        format!("CPU: {cpu}%  |  Memory: {mem}%")
    }

    struct ArgusSni {
        enabled: bool,
        cpu: u8,
        mem: u8,
        pixmap: Vec<(i32, i32, Vec<u8>)>,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl ArgusSni {
        #[zbus(property)]
        async fn category(&self) -> &'static str {
            "SystemServices"
        }

        #[zbus(property)]
        async fn id(&self) -> &'static str {
            "argus"
        }

        #[zbus(property)]
        async fn title(&self) -> &'static str {
            "Argus"
        }

        #[zbus(property)]
        async fn status(&self) -> &'static str {
            if self.enabled { "Active" } else { "Passive" }
        }

        #[zbus(property)]
        async fn icon_name(&self) -> &'static str {
            if self.pixmap.is_empty() {
                "utilities-system-monitor"
            } else {
                ""
            }
        }

        #[zbus(property)]
        async fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
            self.pixmap.clone()
        }

        #[zbus(property)]
        async fn item_is_menu(&self) -> bool {
            false
        }

        #[zbus(property)]
        async fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
            (
                String::new(),
                Vec::new(),
                "Argus".to_owned(),
                format_tooltip(self.cpu, self.mem),
            )
        }

        async fn activate(&self, _x: i32, _y: i32) {
            show_main_x11();
        }

        async fn secondary_activate(&self, _x: i32, _y: i32) {
            toggle_main_x11();
        }

        #[zbus(signal)]
        async fn new_tool_tip(emitter: &zbus::object_server::SignalEmitter<'_>) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn new_status(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            status: &str,
        ) -> zbus::Result<()>;
    }

    pub(super) fn start(initial_enabled: bool) {
        let mut slot = TRAY_TX.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let (tx, rx) = channel::bounded::<TrayCmd>(32);
        *slot = Some(tx);
        drop(slot);

        let _ = std::thread::Builder::new()
            .name("argus-linux-tray".into())
            .spawn(move || {
                smol::block_on(async move {
                    let item = ArgusSni {
                        enabled: initial_enabled,
                        cpu: 0,
                        mem: 0,
                        pixmap: decode_icon_argb32(APP_ICON_PNG),
                    };
                    let Ok(builder) = zbus::connection::Builder::session()
                        .and_then(|b| b.serve_at("/StatusNotifierItem", item))
                    else {
                        return;
                    };
                    let Ok(conn) = builder.build().await else {
                        return;
                    };

                    if let Some(unique_name) = conn.unique_name() {
                        if let Ok(proxy) = zbus::Proxy::new(
                            &conn,
                            "org.kde.StatusNotifierWatcher",
                            "/StatusNotifierWatcher",
                            "org.kde.StatusNotifierWatcher",
                        )
                        .await
                        {
                            let _: Result<(), _> = proxy
                                .call("RegisterStatusNotifierItem", &(unique_name.as_str(),))
                                .await;
                        }
                    }

                    while let Ok(cmd) = rx.recv().await {
                        match cmd {
                            TrayCmd::Shutdown => break,
                            TrayCmd::Reading(cpu, mem) => {
                                if let Ok(iface_ref) = conn
                                    .object_server()
                                    .interface::<_, ArgusSni>("/StatusNotifierItem")
                                    .await
                                {
                                    {
                                        let mut iface = iface_ref.get_mut().await;
                                        iface.cpu = cpu;
                                        iface.mem = mem;
                                    }
                                    let _ = ArgusSni::new_tool_tip(iface_ref.signal_emitter()).await;
                                }
                            }
                            TrayCmd::Enabled(enabled) => {
                                if let Ok(iface_ref) = conn
                                    .object_server()
                                    .interface::<_, ArgusSni>("/StatusNotifierItem")
                                    .await
                                {
                                    let status = if enabled { "Active" } else { "Passive" };
                                    {
                                        let mut iface = iface_ref.get_mut().await;
                                        iface.enabled = enabled;
                                    }
                                    let _ =
                                        ArgusSni::new_status(iface_ref.signal_emitter(), status)
                                            .await;
                                }
                            }
                        }
                    }
                });
            });
    }

    pub(super) fn set_reading(cpu: f64, mem: f64) {
        let cpu_u = cpu.round().clamp(0.0, 100.0) as u32;
        let mem_u = mem.round().clamp(0.0, 100.0) as u32;
        if LAST_CPU.swap(cpu_u, Ordering::Relaxed) == cpu_u
            && LAST_MEM.swap(mem_u, Ordering::Relaxed) == mem_u
        {
            return;
        }
        if let Some(tx) = TRAY_TX.lock().unwrap().as_ref() {
            let _ = tx.try_send(TrayCmd::Reading(cpu_u as u8, mem_u as u8));
        }
    }

    pub(super) fn set_enabled(enabled: bool) {
        if let Some(tx) = TRAY_TX.lock().unwrap().as_ref() {
            let _ = tx.try_send(TrayCmd::Enabled(enabled));
        }
    }

    pub(super) fn shutdown() {
        if let Some(tx) = TRAY_TX.lock().unwrap().take() {
            let _ = tx.try_send(TrayCmd::Shutdown);
        }
    }
}

pub(crate) mod displays {
    use serde::{Deserialize, Serialize};
    use x11rb::connection::Connection;
    use x11rb::rust_connection::RustConnection;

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
        let Ok((conn, default_screen)) = RustConnection::connect(None) else {
            return Vec::new();
        };
        conn.setup()
            .roots
            .iter()
            .enumerate()
            .map(|(i, s)| Display {
                key: format!("x11-screen-{i}"),
                name: format!("Display {}", i + 1),
                primary: i == default_screen,
                rect: [0, 0, i32::from(s.width_in_pixels), i32::from(s.height_in_pixels)],
                monitor: i as isize,
            })
            .collect()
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

/// Global show/hide hotkey via X11 `GrabKey` on the root window.
pub(crate) mod hotkey {
    use super::*;
    use crate::hotkey::{Accelerator, HotkeyError};
    use crate::native_runtime::Host;
    use crate::settings::Unsaved;

    const MOD_ALT: u32 = 1;
    const MOD_CTRL: u32 = 2;
    const MOD_SHIFT: u32 = 4;
    const MOD_WIN: u32 = 8;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct HotkeySpec {
        pub(super) mods: u32,
        pub(super) vk: u16,
    }

    struct HotkeyRuntime {
        desired: Option<HotkeySpec>,
        suspended: bool,
        generation: u64,
    }

    static RUNTIME: LazyLock<Mutex<HotkeyRuntime>> = LazyLock::new(|| {
        Mutex::new(HotkeyRuntime {
            desired: None,
            suspended: false,
            generation: 0,
        })
    });
    static RUNNING: AtomicBool = AtomicBool::new(false);

    pub(super) fn vk_to_x11_keysym(vk: u16) -> Option<u32> {
        match vk {
            0x41..=0x5A => Some(u32::from(vk) + 0x20), // 'a'..='z'
            0x30..=0x39 => Some(u32::from(vk)),        // '0'..='9'
            0x70..=0x7B => Some(0xFFBE + u32::from(vk - 0x70)), // F1..F12
            0x1B => Some(0xFF1B),                      // Escape
            0x20 => Some(0x0020),                      // Space
            0x09 => Some(0xFF09),                      // Tab
            0x0D => Some(0xFF0D),                      // Return
            0x08 => Some(0xFF08),                      // BackSpace
            0x2E => Some(0xFFFF),                      // Delete
            0x2D => Some(0xFF63),                      // Insert
            0x24 => Some(0xFF50),                      // Home
            0x23 => Some(0xFF57),                      // End
            0x21 => Some(0xFF55),                      // Page_Up
            0x22 => Some(0xFF56),                      // Page_Down
            0x25 => Some(0xFF51),                      // Left
            0x26 => Some(0xFF52),                      // Up
            0x27 => Some(0xFF53),                      // Right
            0x28 => Some(0xFF54),                      // Down
            0xBA => Some(0x003B),                      // ;
            0xBB => Some(0x003D),                      // =
            0xBC => Some(0x002C),                      // ,
            0xBD => Some(0x002D),                      // -
            0xBE => Some(0x002E),                      // .
            0xBF => Some(0x002F),                      // /
            0xC0 => Some(0x0060),                      // `
            0xDB => Some(0x005B),                      // [
            0xDC => Some(0x005C),                      // \
            0xDD => Some(0x005D),                      // ]
            0xDE => Some(0x0027),                      // '
            _ => None,
        }
    }

    fn x11_mod_mask(mods: u32) -> u16 {
        use x11rb::protocol::xproto::ModMask;
        let mut mask = 0u16;
        if mods & MOD_SHIFT != 0 {
            mask |= u16::from(ModMask::SHIFT);
        }
        if mods & MOD_CTRL != 0 {
            mask |= u16::from(ModMask::CONTROL);
        }
        if mods & MOD_ALT != 0 {
            mask |= u16::from(ModMask::M1);
        }
        if mods & MOD_WIN != 0 {
            mask |= u16::from(ModMask::M4);
        }
        mask
    }

    fn resolve_keycode(
        conn: &x11rb::rust_connection::RustConnection,
        keysym: u32,
    ) -> Option<u8> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;

        let min_kc = conn.setup().min_keycode;
        let max_kc = conn.setup().max_keycode;
        let count = max_kc.saturating_sub(min_kc).saturating_add(1);
        let reply = conn
            .get_keyboard_mapping(min_kc, count)
            .ok()?
            .reply()
            .ok()?;
        let per = usize::from(reply.keysyms_per_keycode);
        if per == 0 {
            return None;
        }
        for (idx, chunk) in reply.keysyms.chunks(per).enumerate() {
            if chunk.iter().take(2).any(|&ks| ks == keysym) {
                return Some(min_kc.saturating_add(idx as u8));
            }
        }
        None
    }

    fn update_desired(spec: Option<HotkeySpec>) {
        let mut rt = RUNTIME.lock().unwrap();
        rt.desired = spec;
        rt.generation = rt.generation.wrapping_add(1);
    }


    pub(super) fn spec_to_xdg_trigger(spec: HotkeySpec) -> Option<String> {
        let key = match spec.vk {
            0x41..=0x5A => ((spec.vk as u8) as char).to_ascii_lowercase().to_string(),
            0x30..=0x39 => ((spec.vk as u8) as char).to_string(),
            0x70..=0x7B => format!("F{}", spec.vk - 0x70 + 1),
            0x1B => "Escape".into(),
            0x20 => "space".into(),
            0x09 => "Tab".into(),
            0x0D => "Return".into(),
            0x08 => "BackSpace".into(),
            0x2E => "Delete".into(),
            0x2D => "Insert".into(),
            0x24 => "Home".into(),
            0x23 => "End".into(),
            0x21 => "Page_Up".into(),
            0x22 => "Page_Down".into(),
            0x25 => "Left".into(),
            0x26 => "Up".into(),
            0x27 => "Right".into(),
            0x28 => "Down".into(),
            _ => return None,
        };
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if spec.mods & MOD_CTRL != 0 {
            parts.push("CTRL");
        }
        if spec.mods & MOD_ALT != 0 {
            parts.push("ALT");
        }
        if spec.mods & MOD_SHIFT != 0 {
            parts.push("SHIFT");
        }
        if spec.mods & MOD_WIN != 0 {
            parts.push("LOGO");
        }
        let mut out = parts.join("+");
        if !out.is_empty() {
            out.push('+');
        }
        out.push_str(&key);
        Some(out)
    }

    fn run_wayland_portal_loop() -> bool {
        use std::collections::HashMap;
        use zbus::blocking::{Connection, MessageIterator, Proxy};
        use zbus::zvariant::{OwnedObjectPath, Value};

        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        let Ok(conn) = Connection::session() else {
            return false;
        };
        let Ok(proxy) = Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.GlobalShortcuts",
        ) else {
            return false;
        };

        let pid = std::process::id();
        let session_token = format!("argus_gs_{pid}");
        let create_token = format!("argus_gs_create_{pid}");
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("handle_token", Value::from(create_token.as_str()));
        opts.insert("session_handle_token", Value::from(session_token.as_str()));

        let Ok(_req_path): Result<OwnedObjectPath, _> = proxy.call("CreateSession", &(opts,)) else {
            return false;
        };

        let sender = conn
            .unique_name()
            .map(|n| n.as_str().trim_start_matches(':').replace('.', "_"))
            .unwrap_or_default();
        if sender.is_empty() {
            return false;
        }
        let session_path = format!("/org/freedesktop/portal/desktop/session/{sender}/{session_token}");
        let Ok(session_obj) = OwnedObjectPath::try_from(session_path) else {
            return false;
        };

        std::thread::sleep(Duration::from_millis(150));

        let initial_spec = {
            let rt = RUNTIME.lock().unwrap();
            if rt.suspended { None } else { rt.desired }
        };
        if let Some(spec) = initial_spec
            && let Some(trigger) = spec_to_xdg_trigger(spec)
        {
            let mut s_opts: HashMap<&str, Value<'_>> = HashMap::new();
            s_opts.insert("description", Value::from("Show or hide Argus"));
            s_opts.insert("preferred_trigger", Value::from(trigger.as_str()));
            let shortcuts: Vec<(&str, HashMap<&str, Value<'_>>)> = vec![("toggle-argus", s_opts)];
            let mut bind_opts: HashMap<&str, Value<'_>> = HashMap::new();
            let bind_token = format!("argus_gs_bind_{pid}");
            bind_opts.insert("handle_token", Value::from(bind_token.as_str()));
            if proxy
                .call::<_, _, OwnedObjectPath>("BindShortcuts", &(&session_obj, shortcuts, "", bind_opts))
                .is_err()
            {
                return false;
            }
        }

        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.portal.GlobalShortcuts")
            .and_then(|b| b.member("Activated"))
            .map(|b| b.build());
        let Ok(rule) = rule else {
            return false;
        };
        let Ok(stream) = MessageIterator::for_match_rule(rule, &conn, Some(16)) else {
            return false;
        };
        for msg in stream {
            if !RUNNING.load(Ordering::Acquire) {
                break;
            }
            if let Ok(msg) = msg {
                let suspended = RUNTIME.lock().unwrap().suspended;
                if !suspended {
                    if let Ok((_session, shortcut_id, _ts, _opts)) =
                        msg.body().deserialize::<(OwnedObjectPath, String, u64, HashMap<String, zbus::zvariant::OwnedValue>)>()
                    {
                        if shortcut_id == "toggle-argus" {
                            toggle_main_x11();
                        }
                    }
                }
            }
        }
        true
    }

    fn ensure_thread() {
        if RUNNING.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("argus-linux-hotkey".into())
            .spawn(move || {
                if run_wayland_portal_loop() {
                    RUNNING.store(false, Ordering::Release);
                    return;
                }
                use x11rb::connection::Connection;
                use x11rb::protocol::Event;
                use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};
                use x11rb::rust_connection::RustConnection;

                let Ok((conn, screen_num)) = RustConnection::connect(None) else {
                    RUNNING.store(false, Ordering::Release);
                    return;
                };
                let Some(root) = conn.setup().roots.get(screen_num).map(|s| s.root) else {
                    RUNNING.store(false, Ordering::Release);
                    return;
                };

                let mut applied_gen = u64::MAX;
                let mut grabbed: Option<(u8, u16)> = None;
                let ignore_masks: [u16; 4] = [
                    0,
                    u16::from(ModMask::LOCK),
                    u16::from(ModMask::M2),
                    u16::from(ModMask::LOCK) | u16::from(ModMask::M2),
                ];

                while RUNNING.load(Ordering::Acquire) {
                    let (gen_now, target) = {
                        let rt = RUNTIME.lock().unwrap();
                        let active = if rt.suspended { None } else { rt.desired };
                        (rt.generation, active)
                    };
                    if gen_now != applied_gen {
                        if let Some((kc, base_mask)) = grabbed.take() {
                            for extra in ignore_masks {
                                let _ = conn.ungrab_key(kc, root, (base_mask | extra).into());
                            }
                            let _ = conn.flush();
                        }
                        if let Some(spec) = target
                            && let Some(ks) = vk_to_x11_keysym(spec.vk)
                            && let Some(kc) = resolve_keycode(&conn, ks)
                        {
                            let base_mask = x11_mod_mask(spec.mods);
                            for extra in ignore_masks {
                                let _ = conn.grab_key(
                                    false,
                                    root,
                                    (base_mask | extra).into(),
                                    kc,
                                    GrabMode::ASYNC,
                                    GrabMode::ASYNC,
                                );
                            }
                            let _ = conn.flush();
                            grabbed = Some((kc, base_mask));
                        }
                        applied_gen = gen_now;
                    }

                    while let Ok(Some(ev)) = conn.poll_for_event() {
                        if let Event::KeyPress(kp) = ev
                            && let Some((kc, _)) = grabbed
                            && kp.detail == kc
                        {
                            toggle_main_x11();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }

                if let Some((kc, base_mask)) = grabbed.take() {
                    for extra in ignore_masks {
                        let _ = conn.ungrab_key(kc, root, (base_mask | extra).into());
                    }
                    let _ = conn.flush();
                }
            });
    }

    pub(crate) fn init(host: &Host) {
        let s = host.settings().get();
        if s.hotkey_enabled && !s.hotkey.is_empty() {
            if let Ok(acc) = crate::hotkey::parse(&s.hotkey) {
                update_desired(Some(HotkeySpec {
                    mods: acc.modifiers(),
                    vk: acc.virtual_key(),
                }));
            }
        }
        ensure_thread();
    }

    pub(super) fn shutdown() {
        RUNNING.store(false, Ordering::Release);
    }

    pub struct HotkeyChange {
        pub unsaved: Unsaved,
        pub finish: HotkeyFinish,
    }

    pub struct HotkeyFinish {
        spec: Option<HotkeySpec>,
    }

    impl HotkeyFinish {
        pub fn run(
            self,
            _app: &Host,
            saved: std::io::Result<()>,
        ) -> (Result<(), HotkeyError>, Option<Unsaved>) {
            if saved.is_ok() {
                update_desired(self.spec);
                ensure_thread();
                (Ok(()), None)
            } else {
                (Err(HotkeyError::SaveFailed), None)
            }
        }
    }

    pub fn error(_app: &Host) -> Option<HotkeyError> {
        None
    }

    fn parse_spec(hotkey: &str) -> Result<Accelerator, HotkeyError> {
        crate::hotkey::parse(hotkey).map_err(|issue| HotkeyError::Invalid {
            shortcut: hotkey.to_owned(),
            issue,
        })
    }

    pub fn set(app: &Host, hotkey: &str) -> Result<HotkeyChange, HotkeyError> {
        let acc = parse_spec(hotkey)?;
        let canonical = acc.canonical();
        let enabled = app.settings().get().hotkey_enabled;
        let spec = enabled.then_some(HotkeySpec {
            mods: acc.modifiers(),
            vk: acc.virtual_key(),
        });
        let unsaved = app.settings().change(move |s| {
            s.hotkey = canonical.clone();
        });
        Ok(HotkeyChange {
            unsaved,
            finish: HotkeyFinish { spec },
        })
    }

    pub fn set_enabled(app: &Host, enabled: bool) -> Result<HotkeyChange, HotkeyError> {
        let current = app.settings().get().hotkey;
        let spec = if enabled && !current.is_empty() {
            crate::hotkey::parse(&current).ok().map(|acc| HotkeySpec {
                mods: acc.modifiers(),
                vk: acc.virtual_key(),
            })
        } else {
            None
        };
        let unsaved = app.settings().change(move |s| {
            s.hotkey_enabled = enabled;
        });
        Ok(HotkeyChange {
            unsaved,
            finish: HotkeyFinish { spec },
        })
    }

    pub fn suspend(_app: &Host) {
        let mut rt = RUNTIME.lock().unwrap();
        rt.suspended = true;
        rt.generation = rt.generation.wrapping_add(1);
    }

    pub fn resume(_app: &Host) {
        let mut rt = RUNTIME.lock().unwrap();
        rt.suspended = false;
        rt.generation = rt.generation.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_decodes_to_nonempty_argb32() {
        let pixmaps = tray_sni::decode_icon_argb32(include_bytes!("../../resources/icons/32x32.png"));
        assert_eq!(pixmaps.len(), 1);
        let (w, h, bytes) = &pixmaps[0];
        assert_eq!(*w, 32);
        assert_eq!(*h, 32);
        assert_eq!(bytes.len(), (32 * 32 * 4) as usize);
        assert_eq!(tray_sni::format_tooltip(12, 48), "CPU: 12%  |  Memory: 48%");
    }

    #[test]
    fn maps_common_vk_codes_to_x11_keysyms() {
        assert_eq!(hotkey::vk_to_x11_keysym(0x41), Some(b'a' as u32));
        assert_eq!(hotkey::vk_to_x11_keysym(0x5A), Some(b'z' as u32));
        assert_eq!(hotkey::vk_to_x11_keysym(0x70), Some(0xFFBE)); // F1
        assert_eq!(hotkey::vk_to_x11_keysym(0x1B), Some(0xFF1B)); // Escape
    }

    #[test]
    fn xdg_portal_trigger_formats_modifiers_and_keys() {
        let spec = hotkey::HotkeySpec {
            mods: 2 | 4,
            vk: 0x1B,
        };
        assert_eq!(
            hotkey::spec_to_xdg_trigger(spec).as_deref(),
            Some("CTRL+SHIFT+Escape")
        );
        let alt_f4 = hotkey::HotkeySpec {
            mods: 1,
            vk: 0x73,
        };
        assert_eq!(
            hotkey::spec_to_xdg_trigger(alt_f4).as_deref(),
            Some("ALT+F4")
        );
    }
}
