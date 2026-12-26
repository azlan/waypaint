#!/usr/bin/env bash
# Build waypaint and install it for the current user:
#   ~/.local/bin/waypaint
#   ~/.local/share/icons/hicolor/scalable/apps/waypaint.svg
#   ~/.local/share/applications/waypaint.desktop
# Re-running updates everything in place.
set -euo pipefail
cd "$(dirname "$0")"

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
DATA_DIR="${XDG_DATA_HOME:-$PREFIX/share}"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"
APP_DIR="$DATA_DIR/applications"

# waygui is a sibling repo (path dependency): check out github.com/azlan/waygui
# next to this repo (~/programming/waygui) or the build cannot resolve it.
if [ ! -f ../waygui/Cargo.toml ]; then
    echo "error: ../waygui/Cargo.toml not found" >&2
    echo "  clone it next to this repo first:" >&2
    echo "    git clone git@github.com:azlan/waygui.git ../waygui" >&2
    exit 1
fi

echo "==> building release"
cargo build --release -p waypaint

echo "==> installing binary to $BIN_DIR"
install -d "$BIN_DIR"
install -m755 target/release/waypaint "$BIN_DIR/waypaint"

echo "==> installing icon"
install -d "$ICON_DIR"
install -m644 packaging/waypaint.svg "$ICON_DIR/waypaint.svg"

echo "==> writing desktop entry"
install -d "$APP_DIR"
cat > "$APP_DIR/waypaint.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Waypaint
GenericName=Raster Image Editor
Comment=Minimal Paint.NET-style image editor for Wayland
Exec=$BIN_DIR/waypaint %F
Icon=waypaint
Terminal=false
Categories=Graphics;RasterGraphics;2DGraphics;
MimeType=image/png;image/jpeg;image/bmp;image/gif;
Keywords=image;paint;editor;wayland;
StartupWMClass=waypaint
StartupNotify=true
EOF
chmod 644 "$APP_DIR/waypaint.desktop"

# Refresh caches when the tools are available.
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$APP_DIR"
fi
if command -v gtk-update-icon-cache >/dev/null; then
    gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true
fi
# KDE keeps its own service database: without a refresh Plasma cannot
# match the window (app_id "waypaint") to the desktop entry, so the
# taskbar and titlebar show no icon.
if [ "${XDG_CURRENT_DESKTOP:-}" = "KDE" ] || [ -n "${KDE_FULL_SESSION:-}" ]; then
    if command -v kbuildsycoca6 >/dev/null; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    elif command -v kbuildsycoca5 >/dev/null; then
        kbuildsycoca5 >/dev/null 2>&1 || true
    fi
fi

echo "==> done"
echo "    binary:        $BIN_DIR/waypaint"
echo "    desktop entry: $APP_DIR/waypaint.desktop"
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "note: $BIN_DIR is not on PATH" ;;
esac
