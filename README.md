<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus Logo">

# Argus Linux

**Native Linux port of [Argus](https://github.com/Ray-lea/Argus), a fast and modern task manager built with Rust and GPUI.**

[English](README.md) · [日本語](README.ja.md) · [Upstream Argus](https://github.com/Ray-lea/Argus)

[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%20%C2%B7%20Vulkan)-FCC624?logo=linux&logoColor=black)](#build-from-source)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)
[![Status](https://img.shields.io/badge/Status-Phase%203%20Complete-2ea44f)](#porting-status)

</div>

`argus-linux` is a Linux port of [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (v0.8.0). It preserves the Rust + GPUI Kit interface and core history/analytics engine while replacing Windows-specific telemetry and desktop host APIs with native Linux interfaces (`/proc`, `/sys`, NVML, DRM/hwmon, `systemctl`, XDG autostart, Freedesktop icons + SVG rasterization, `StatusNotifierItem` D-Bus tray, X11 window/hotkey controls, fontconfig, and Vulkan/Wayland/X11).

> **Branch & Upstream Sync**: Active Linux port lives on `main` (synced with upstream `Ray-lea/Argus` through `acddf326`: expanded per-app taskbar window rows, 16 monitor thresholds, battery power readouts, separate Wi-Fi Rx/Tx link speeds, and 640x480 minimum window layout). Verified on Ubuntu 24.04 LTS (GNOME / X11 & XWayland / NVIDIA RTX 4070).

## Porting Status

| Phase | Scope | Status |
| --- | --- | --- |
| **Phase 0** | Cross-platform gating (`argus-core`, `argus-service` stub, `argus-app`, `src-gpui` Linux platform/host/shell/fontconfig adapters) | Completed |
| **Phase 1** | Live Linux system & process data collection (`/proc`, `/sys`), Unix `flock` watch/history store lock, native GPUI binary build | Completed |
| **Phase 2** | Process control (`SIGTERM`/`SIGKILL`/`SIGSTOP`/`SIGCONT`, tree kill, `setpriority`/nice), process details, `/proc/net/*` connections, `/proc/[pid]/fd` file locks, NVIDIA NVML + AMD/Intel DRM GPU telemetry, `/sys/class/hwmon` CPU temp & fan sensors | Completed |
| **Phase 3** | PSS process memory (`/proc/[pid]/smaps_rollup` with RSS fallback), XDG `.desktop` + PNG/SVG (`resvg`) + wrapper-app icon resolution, GUI app vs background grouping (`x11rb` `_NET_CLIENT_LIST` + systemd `app.slice`), native server-side titlebar handling, `systemd` services (`systemctl`), XDG autostart, `StatusNotifierItem` D-Bus tray with live CPU/Memory tooltip, X11 global hotkeys, desktop notifications, Ubuntu-orange Linux icon, and `.desktop` / `.deb` packaging | Completed |

## Architecture (Linux Port)

- `crates/argus-core/src/linux/`: Live collectors for `/proc/stat`, `/proc/meminfo`, `/proc/[pid]/{stat,status,smaps_rollup,cgroup,io,cmdline,exe,fd}`, `/proc/diskstats`, `/proc/net/{dev,tcp,tcp6,udp,udp6}`, `/sys/class/{drm,hwmon,power_supply,net,block}`, NVIDIA NVML (`nvml-wrapper`), Freedesktop PNG/SVG icon & `.desktop` resolver (`icons.rs`), process control (`actions.rs`), details (`details.rs`), file locks (`filelock.rs`), `systemd` services (`services.rs`), and XDG autostart (`startup.rs`), plus Unix `flock(LOCK_EX | LOCK_NB)` locking in `history/watch/store.rs`.
- `crates/argus-service/src/stub.rs`: Non-Windows stub preserving the service API surface.
- `crates/argus-app/src/sampler.rs`: Live `Sampler::spawn` loop wired to the Linux collector and history recorder.
- `src-gpui/src/`: Linux platform (`platform/linux.rs`), host (`linux_host.rs`), shell with `StatusNotifierItem` tray + X11 window/hotkey controls + notifications (`shell_linux.rs`), XDG path resolution (`native_runtime.rs`), `/etc/os-release` diagnostics (`diagnostics.rs`), and fontconfig enumeration (`system_fonts_linux.rs`).
- `packaging/linux/`: Freedesktop desktop entry (`argus.desktop`), user/system installer (`install.sh`), and Debian package builder (`build-deb.sh`).

## Build from Source

### Prerequisites (Ubuntu 24.04 / Debian)

- Rust toolchain `>= 1.100.0` (Rust edition 2024)
- System libraries for GPUI (Wayland / X11 / Vulkan / fontconfig / audio):

```bash
sudo apt-get update
sudo apt-get install -y \
  build-essential pkg-config clang mold \
  libxkbcommon-dev libxkbcommon-x11-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libwayland-dev libvulkan-dev \
  libfontconfig1-dev libfreetype-dev \
  libasound2-dev libssl-dev
```

### Test and Run

```bash
git clone https://github.com/g0083/argus-linux.git
cd argus-linux

# Run core Linux unit tests (includes live /proc & /sys snapshot test)
cargo test --lib -p argus-core

# Build and launch the GPUI task manager
cargo build -p argus
./target/debug/argus
```

### Install & Packaging (Linux)

```bash
# Install binary, icons, and .desktop launcher to ~/.local (or pass --system for /usr/local)
./packaging/linux/install.sh

# Build a Debian package under target/package/
./packaging/linux/build-deb.sh
```

## Upstream & License

- **Upstream project**: [Ray-lea/Argus](https://github.com/Ray-lea/Argus)
- **License**: `AGPL-3.0-or-later` (see [LICENSE](LICENSE))

Linux-specific implementations in this repository are written cleanly against Linux kernel interfaces and permissively licensed Rust crates (MIT / Apache-2.0 / BSD) to maintain full compatibility with `AGPL-3.0-or-later`.
