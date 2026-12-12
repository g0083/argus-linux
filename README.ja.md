<div align="center">

<img src="resources/logo.svg" width="112" height="112" alt="Argus ロゴ">

# Argus Linux

**Rust + GPUI 製タスクマネージャー [Argus](https://github.com/Ray-lea/Argus) の Linux ネイティブ移植版**

[English](README.md) · [日本語](README.ja.md) · [Upstream Argus](https://github.com/Ray-lea/Argus)

[![Platform](https://img.shields.io/badge/Platform-Linux%20(Wayland%20%2F%20X11%20%C2%B7%20Vulkan)-FCC624?logo=linux&logoColor=black)](#ビルドと実行)
[![License](https://img.shields.io/badge/License-AGPL--3.0--or--later-A42E2B?logo=gnu&logoColor=white)](LICENSE)
[![Status](https://img.shields.io/badge/Status-Phase%203%20完了-2ea44f)](#移植ロードマップと進捗)

</div>

`argus-linux` は [Ray-lea/Argus](https://github.com/Ray-lea/Argus) (v0.8.0) の Linux 移植プロジェクトです。Rust + GPUI Kit による UI と履歴分析エンジンを活かしつつ、Windows 固有の情報取得 API・デスクトップホスト機能を Linux ネイティブ API（`/proc`、`/sys`、NVML、DRM/hwmon、`systemctl`、XDG autostart、Freedesktop アイコン + SVG ラスタライズ、`StatusNotifierItem` D-Bus トレイ、X11 ウィンドウ・グローバルホットキー制御、fontconfig、Vulkan/Wayland/X11）へ置き換えています。

> **ブランチ・アップストリーム同期**: Linux 移植の最新コードは `main` ブランチに統合済みです（アップストリーム `Ray-lea/Argus` の `acddf326` まで取り込み済み：アプリ別のウィンドウ一覧展開、16 項目の監視しきい値、バッテリー充放電電力、Wi-Fi 送受信リンク速度分離、最小ウィンドウサイズ 640x480 など）。Ubuntu 24.04 LTS（GNOME / X11 & XWayland / NVIDIA RTX 4070）で実機検証済みです。

## 移植ロードマップと進捗

| Phase | 内容 | 状態 |
| --- | --- | --- |
| **Phase 0** | クロスプラットフォーム分離（`argus-core`、`argus-service` スタブ、`argus-app`、`src-gpui` の Linux 向け platform/host/shell/fontconfig アダプタ） | 完了 |
| **Phase 1** | `/proc`・`/sys` からの実機データ収集、Unix `flock` による履歴ロック、GPUI ネイティブビルド | 完了 |
| **Phase 2** | プロセス操作（`SIGTERM`/`SIGKILL`/`SIGSTOP`/`SIGCONT`、ツリー終了、`setpriority`/nice）、プロセス詳細、`/proc/net/*` ネットワーク接続、`/proc/[pid]/fd` ファイルロック検出、NVIDIA NVML + AMD/Intel DRM GPU 監視、`/sys/class/hwmon` CPU 温度・ファンセンサー | 完了 |
| **Phase 3** | PSS メモリ集計（`/proc/[pid]/smaps_rollup` + RSS フォールバック）、XDG `.desktop` + PNG/SVG（`resvg`）+ ラッパー起動アプリ対応アイコン解決、GUI アプリ/バックグラウンド分類・X11 ウィンドウ一覧取得（`x11rb` `_NET_CLIENT_LIST` + `_NET_WM_NAME` + systemd `app.slice`）、ネイティブタイトルバー対応、`systemd` サービス管理、XDG スタートアップ管理、`StatusNotifierItem` D-Bus システムトレイ（CPU/メモリツールチップ付き）、X11 グローバルホットキー、デスクトップ通知、Ubuntu オレンジアイコン・`dev.argus.taskmanager` ドック紐付け、`.desktop` / `.deb` パッケージ化 | 完了 |

## Linux 移植の構成

- `crates/argus-core/src/linux/`: `/proc/stat`・`/proc/meminfo`・`/proc/[pid]/{stat,status,smaps_rollup,cgroup,io,cmdline,exe,fd}`・`/proc/diskstats`・`/proc/net/{dev,tcp,tcp6,udp,udp6}`・`/sys/class/{drm,hwmon,power_supply,net,block}`、NVIDIA NVML（`nvml-wrapper`）、Freedesktop PNG/SVG アイコン・`.desktop` 解決（`icons.rs`）、プロセス操作（`actions.rs`）、詳細情報（`details.rs`）、ファイルロック（`filelock.rs`）、`systemd` サービス（`services.rs`）、XDG スタートアップ（`startup.rs`）の実装と、`history/watch/store.rs` の Unix `flock(LOCK_EX | LOCK_NB)` ロック。
- `crates/argus-service/src/stub.rs`: 非 Windows 向けサービス API スタブ。
- `crates/argus-app/src/sampler.rs`: Linux コレクターと履歴レコーダーに接続したライブ `Sampler::spawn`。
- `src-gpui/src/`: Linux 向けプラットフォーム（`platform/linux.rs`）、ホスト（`linux_host.rs`）、`StatusNotifierItem` トレイ・X11 ウィンドウ/ホットキー制御・通知を備えたシェル（`shell_linux.rs`）、XDG パス解決（`native_runtime.rs`）、`/etc/os-release` 診断（`diagnostics.rs`）、fontconfig フォント列挙（`system_fonts_linux.rs`）。
- `packaging/linux/`: Freedesktop デスクトップエントリ（`argus.desktop`）、インストールスクリプト（`install.sh`）、Debian パッケージ生成スクリプト（`build-deb.sh`）。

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
git clone https://github.com/g0083/argus-linux.git
cd argus-linux

# argus-core の Linux ユニットテストを実行（/proc・/sys 実機スナップショット含む）
cargo test --lib -p argus-core

# GPUI 版 Argus をビルドして起動
cargo build -p argus
./target/debug/argus
```

### インストールとパッケージ化（Linux）

```bash
# ~/.local にバイナリ・アイコン・.desktop ランチャーを導入（システム全体は --system）
./packaging/linux/install.sh

# target/package/ に .deb パッケージを生成
./packaging/linux/build-deb.sh
```

## アップストリームとライセンス

- **アップストリーム**: [Ray-lea/Argus](https://github.com/Ray-lea/Argus)
- **ライセンス**: `AGPL-3.0-or-later`（詳細は [LICENSE](LICENSE) を参照）

本リポジトリの Linux 固有実装は、Linux カーネルの公開インターフェースと寛容なライセンス（MIT / Apache-2.0 / BSD）のクレートを用いてクリーンルーム実装し、`AGPL-3.0-or-later` との整合性を保っています。
