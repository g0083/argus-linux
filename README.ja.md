<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus ロゴ">

# Argus Linux

**Rust + GPUI 製タスクマネージャー [Argus](https://github.com/Ray-lea/Argus) の Linux ネイティブ移植版**

[English](README.md) · [日本語](README.ja.md) · [Upstream Argus](https://github.com/Ray-lea/Argus)

[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%20%C2%B7%20Vulkan)-FCC624?logo=linux&logoColor=black)](#ビルドと実行)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)
[![Status](https://img.shields.io/badge/Status-Phase%202%20完了%20%7C%20Phase%203%20進行中-2ea44f)](#移植ロードマップと進捗)

</div>

`argus-linux` は [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (v0.8.0) の Linux 移植プロジェクトです。Rust + GPUI Kit による UI と履歴分析エンジンを活かしつつ、Windows 固有の情報取得 API・デスクトップホスト機能を Linux ネイティブ API（`/proc`、`/sys`、NVML、DRM/hwmon、`systemctl`、XDG autostart、fontconfig、Vulkan/Wayland/X11）へ置き換えています。

> **開発中**: 現在の開発は `feat/linux-port` ブランチで進めています。Ubuntu 24.04 上でのライブ監視、プロセス操作、GPU/hwmon センサー監視、`systemd` サービス管理、XDG スタートアップ管理、およびネイティブ GPUI バイナリのビルドまで完了しています。残るタスクはシステムトレイ（`StatusNotifierItem`）、グローバルホットキー、パッケージ化です。

## 移植ロードマップと進捗

| Phase | 内容 | 状態 |
| --- | --- | --- |
| **Phase 0** | クロスプラットフォーム分離（`argus-core`、`argus-service` スタブ、`argus-app`、`src-gpui` の Linux 向け platform/host/shell/fontconfig アダプタ） | 完了 |
| **Phase 1** | `/proc`・`/sys` からの実機データ収集、Unix `flock` による履歴ロック、GPUI ネイティブビルド | 完了 |
| **Phase 2** | プロセス操作（`SIGTERM`/`SIGKILL`/`SIGSTOP`/`SIGCONT`、ツリー終了、`setpriority`/nice）、プロセス詳細、`/proc/net/*` ネットワーク接続、`/proc/[pid]/fd` ファイルロック検出、NVIDIA NVML + AMD/Intel DRM GPU 監視、`/sys/class/hwmon` CPU 温度・ファンセンサー | 完了 |
| **Phase 3** | `systemd` サービス一覧・操作（`systemctl`）、XDG スタートアップ管理、`flock` 単一インスタンス制御、`.desktop` 自動起動、GNOME ダークモード検出、`xdg-open` フォルダ表示（`argus-core` テスト 187/187 パス）。トレイ・グローバルホットキー・パッケージ化が残タスク | 進行中 |

## Linux 移植の構成

- `crates/argus-core/src/linux/`: `/proc/stat`・`/proc/meminfo`・`/proc/[pid]/*`・`/proc/diskstats`・`/proc/net/{dev,tcp,tcp6,udp,udp6}`・`/sys/class/{drm,hwmon,power_supply,net,block}`、NVIDIA NVML（`nvml-wrapper`）、プロセス操作（`actions.rs`）、詳細情報（`details.rs`）、ファイルロック（`filelock.rs`）、`systemd` サービス（`services.rs`）、XDG スタートアップ（`startup.rs`）の実装と、`history/watch/store.rs` の Unix `flock(LOCK_EX | LOCK_NB)` ロック。
- `crates/argus-service/src/stub.rs`: `systemd`/D-Bus 連携を実装するまでの非 Windows 向け API スタブ。
- `crates/argus-app/src/sampler.rs`: Linux コレクターと履歴レコーダーに接続したライブ `Sampler::spawn`。
- `src-gpui/src/`: Linux 向けプラットフォーム（`platform/linux.rs`）、ホスト（`linux_host.rs`）、シェル（`shell_linux.rs`）、XDG パス解決（`native_runtime.rs`）、`/etc/os-release` 診断（`diagnostics.rs`）、fontconfig フォント列挙（`system_fonts_linux.rs`）。

## ビルドと実行

### 必要な環境（Ubuntu 24.04 / Debian 系）

- Rust ツールチェーン `1.100.0` 以上（Rust edition 2024）
- GPUI 向けシステム開発パッケージ（Wayland / X11 / Vulkan / fontconfig / オーディオ）:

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

### テストと起動

```bash
git clone -b feat/linux-port https://github.com/g0083/argus-linux.git
cd argus-linux

# argus-core の Linux ユニットテストを実行（/proc・/sys 実機スナップショット含む）
cargo test --lib -p argus-core

# GPUI 版 Argus をビルドして起動
cargo build -p argus
./target/debug/argus
```

## アップストリームとライセンス

- **アップストリーム**: [Ray-lea/Argus](https://github.com/Ray-lea/Argus)
- **ライセンス**: `AGPL-3.0-or-later`（詳細は [LICENSE](LICENSE) を参照）

本リポジトリの Linux 固有実装は、Linux カーネルの公開インターフェースと寛容なライセンス（MIT / Apache-2.0 / BSD）のクレートを用いてクリーンルーム実装し、`AGPL-3.0-or-later` との整合性を保っています。
