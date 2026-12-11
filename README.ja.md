<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus ロゴ">

# Argus Linux

**Rust + GPUI 製タスクマネージャー [Argus](https://github.com/Ray-lea/Argus) の Linux ネイティブ移植版**

[English](README.md) · [日本語](README.ja.md) · [Upstream Argus](https://github.com/Ray-lea/Argus)

[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%20%C2%B7%20Vulkan)-FCC624?logo=linux&logoColor=black)](#ビルドと実行)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)
[![Status](https://img.shields.io/badge/Status-Phase%201%20完了-2ea44f)](#移植ロードマップと進捗)

</div>

`argus-linux` は [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (v0.8.0) の Linux 移植プロジェクトです。Rust + GPUI Kit による UI と履歴分析エンジンを活かしつつ、Windows 固有の情報取得 API・デスクトップホスト機能を Linux ネイティブ API（`/proc`、`/sys`、fontconfig、XDG、Vulkan/Wayland/X11、および今後追加する NVML/DRM/hwmon/D-Bus）へ置き換えています。

> **開発中**: 現在の開発は `feat/linux-port` ブランチで進めています。Ubuntu 24.04 上でのライブ監視とネイティブ GPUI バイナリのビルドまで完了しており、プロセス操作・GPU/センサー監視・デスクトップ統合は Phase 2 / Phase 3 で実装予定です。

## 移植ロードマップと進捗

| Phase | 内容 | 状態 |
| --- | --- | --- |
| **Phase 0** | クロスプラットフォーム分離（`argus-core`、`argus-service` スタブ、`argus-app`、`src-gpui` の Linux 向け platform/host/shell/fontconfig アダプタ） | 完了 |
| **Phase 1** | `/proc`・`/sys` からの実機データ収集、Unix `flock` による履歴ロック（`argus-core` テスト 180/180 パス）、GPUI ネイティブビルド | 完了 |
| **Phase 2** | プロセス操作（`SIGTERM`/`SIGKILL`/`SIGSTOP`/`SIGCONT`、`renice`、CPU アフィニティ）、NVIDIA GPU 監視（`nvml-wrapper`）、AMD/Intel DRM・`/sys/class/hwmon` センサー | 予定 |
| **Phase 3** | デスクトップ統合（StatusNotifierItem トレイ、`.desktop` 自動起動、Wayland ポータル連携、`systemd` サービス管理、パッケージ化） | 予定 |

## Linux 移植の構成

- `crates/argus-core/src/linux/`: `/proc/stat`・`/proc/meminfo`・`/proc/[pid]/*`・`/proc/diskstats`・`/proc/net/dev`・`/sys` からのライブ収集と、`history/watch/store.rs` の Unix `flock(LOCK_EX | LOCK_NB)` 実装。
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
