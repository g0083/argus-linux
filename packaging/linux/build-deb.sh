#!/usr/bin/env bash
set -euo pipefail
umask 0022

# Package a built Argus Linux binary into a Debian (.deb) package.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

BINARY_PATH=""
OUT_DIR="$REPO_ROOT/target/package"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary)
            BINARY_PATH="$2"
            shift 2
            ;;
        --output)
            OUT_DIR="$2"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--binary PATH] [--output DIR] [BINARY_PATH]"
            exit 0
            ;;
        --*)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
        *)
            if [[ -z "$BINARY_PATH" ]]; then
                BINARY_PATH="$1"
                shift
            else
                echo "Unexpected argument: $1" >&2
                exit 1
            fi
            ;;
    esac
done

BINARY_PATH="${BINARY_PATH:-$REPO_ROOT/target/release/argus}"
if [[ ! -x "$BINARY_PATH" ]]; then
    if [[ -x "$REPO_ROOT/target/debug/argus" ]]; then
        BINARY_PATH="$REPO_ROOT/target/debug/argus"
    else
        echo "Binary not found: $BINARY_PATH" >&2
        echo "Build first with: cargo build --release -p argus" >&2
        exit 1
    fi
fi

VERSION="$(grep -m1 '^version = ' "$REPO_ROOT/Cargo.toml" | sed 's/version = "\(.*\)"/\1/')"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

PKG_ROOT="$STAGE_DIR/argus_${VERSION}_${ARCH}"
install -Dm755 "$BINARY_PATH" "$PKG_ROOT/usr/bin/argus"
install -Dm644 "$SCRIPT_DIR/argus.desktop" "$PKG_ROOT/usr/share/applications/argus.desktop"
install -Dm644 "$REPO_ROOT/resources/logo.svg" "$PKG_ROOT/usr/share/icons/hicolor/scalable/apps/argus.svg"
install -Dm644 "$REPO_ROOT/resources/icons/32x32.png" "$PKG_ROOT/usr/share/icons/hicolor/32x32/apps/argus.png"
install -Dm644 "$REPO_ROOT/LICENSE" "$PKG_ROOT/usr/share/doc/argus/LICENSE"

mkdir -p -m 0755 "$PKG_ROOT/DEBIAN"
chmod 0755 "$PKG_ROOT"
cat > "$PKG_ROOT/DEBIAN/control" <<EOF
Package: argus
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Maintainer: argus-linux contributors
Depends: libc6, libfontconfig1, libfreetype6, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libssl3 | libssl3t64
Description: Native GPU-accelerated Linux task manager and system monitor
 Argus is a Linux port of the Rust/GPUI task manager featuring PSS memory
 accounting, NVIDIA NVML and AMD/Intel DRM GPU telemetry, hwmon sensors,
 systemd service control, XDG startup management, and StatusNotifierItem tray.
EOF

mkdir -p "$OUT_DIR"
OUT_DEB="$OUT_DIR/argus_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKG_ROOT" "$OUT_DEB"
echo "Built Debian package: $OUT_DEB"
