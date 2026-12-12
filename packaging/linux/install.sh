#!/usr/bin/env bash
set -euo pipefail

# Install Argus for the current user (~/.local) or system-wide (--system -> /usr/local).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

PREFIX="${HOME}/.local"
BINARY_PATH=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --system)
            PREFIX="/usr/local"
            shift
            ;;
        --prefix)
            PREFIX="$2"
            shift 2
            ;;
        --binary)
            BINARY_PATH="$2"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--system] [--prefix DIR] [--binary PATH]"
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

if [[ -z "$BINARY_PATH" ]]; then
    if [[ -x "$REPO_ROOT/target/release/argus" ]]; then
        BINARY_PATH="$REPO_ROOT/target/release/argus"
    elif [[ -x "$REPO_ROOT/target/debug/argus" ]]; then
        BINARY_PATH="$REPO_ROOT/target/debug/argus"
    else
        echo "No built argus binary found. Build first with: cargo build --release -p argus" >&2
        exit 1
    fi
fi

BIN_DIR="$PREFIX/bin"
APP_DIR="$PREFIX/share/applications"
ICON_SVG_DIR="$PREFIX/share/icons/hicolor/scalable/apps"
ICON_PNG_DIR="$PREFIX/share/icons/hicolor/32x32/apps"

install -Dm755 "$BINARY_PATH" "$BIN_DIR/argus"
install -Dm644 "$REPO_ROOT/resources/logo.svg" "$ICON_SVG_DIR/argus.svg"
install -Dm644 "$REPO_ROOT/resources/icons/32x32.png" "$ICON_PNG_DIR/argus.png"

mkdir -p "$APP_DIR"
sed "s|^Exec=argus$|Exec=$BIN_DIR/argus|" "$SCRIPT_DIR/argus.desktop" > "$APP_DIR/argus.desktop"
chmod 644 "$APP_DIR/argus.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" 2>/dev/null || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" 2>/dev/null || true
fi

echo "Installed argus to $BIN_DIR/argus"
echo "Installed desktop entry to $APP_DIR/argus.desktop"
