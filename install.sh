#!/usr/bin/env bash
# Build and install cosmic-oled-guard for the current user (dev / no-root install).
#
#   ./install.sh             build, install binaries, applet, icon and autostart
#   ./install.sh --uninstall remove everything except settings
#
# For a system-wide install use the RPM/DEB produced by ./package.sh instead.
# Override the install prefix with PREFIX=/some/dir (default: ~/.local).

set -euo pipefail

cd "$(dirname "$0")"

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/scalable/apps"
AUTOSTART_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/autostart"

APPLET_DESKTOP="$APP_DIR/io.github.cosmic_oled_guard.desktop"
AUTOSTART_FILE="$AUTOSTART_DIR/cosmic-oled-guard.desktop"
ICON_FULL="$ICON_DIR/io.github.cosmic_oled_guard.svg"
ICON_SYMBOLIC="$ICON_DIR/io.github.cosmic_oled_guard-symbolic.svg"
# systemd-xdg-autostart-generator escapes "-" as "\x2d" in unit names.
AUTOSTART_UNIT='app-cosmic\x2doled\x2dguard@autostart.service'

reload_user_manager() {
    # systemd's xdg-autostart-generator turns autostart/*.desktop into user
    # units on daemon-reload; cosmic-session.target wants them in
    # xdg-desktop-autostart.target on Fedora/COSMIC.
    if command -v systemctl >/dev/null 2>&1; then
        systemctl --user daemon-reload 2>/dev/null || true
    fi
}

if [[ "${1:-}" == "--uninstall" ]]; then
    systemctl --user stop "$AUTOSTART_UNIT" 2>/dev/null || true
    pkill -f "$BIN_DIR/cosmic-oled-guard$" 2>/dev/null || true
    pkill -f "$BIN_DIR/cosmic-oled-guard-applet" 2>/dev/null || true
    rm -f "$BIN_DIR/cosmic-oled-guard" "$BIN_DIR/cosmic-oled-guard-applet" \
        "$APPLET_DESKTOP" "$AUTOSTART_FILE" "$ICON_FULL" "$ICON_SYMBOLIC"
    reload_user_manager
    echo "removed: binaries, applet desktop entry, icons and autostart entry"
    echo "settings are kept in ${XDG_CONFIG_HOME:-$HOME/.config}/cosmic/io.github.cosmic_oled_guard"
    exit 0
fi

if [[ $# -gt 0 && "${1:-}" != "-h" && "${1:-}" != "--help" ]]; then
    echo "usage: $0 [--uninstall]" >&2
    exit 2
fi
if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    sed -n '2,9p' "$0"
    exit 0
fi

echo "==> building release binaries"
cargo build --release

echo "==> installing binaries to $BIN_DIR"
install -Dm755 target/release/cosmic-oled-guard "$BIN_DIR/cosmic-oled-guard"
install -Dm755 target/release/cosmic-oled-guard-applet "$BIN_DIR/cosmic-oled-guard-applet"

echo "==> installing applet desktop entry to $APPLET_DESKTOP"
install -Dm644 resources/io.github.cosmic_oled_guard.desktop "$APPLET_DESKTOP"
# absolute path: the panel resolves Exec without depending on the session PATH
sed -i "s|^Exec=.*|Exec=$BIN_DIR/cosmic-oled-guard-applet %F|" "$APPLET_DESKTOP"

echo "==> installing icons to $ICON_DIR"
install -Dm644 resources/icons/io.github.cosmic_oled_guard.svg "$ICON_FULL"
install -Dm644 resources/icons/io.github.cosmic_oled_guard-symbolic.svg "$ICON_SYMBOLIC"

echo "==> installing autostart entry to $AUTOSTART_FILE"
install -Dm644 resources/cosmic-oled-guard-autostart.desktop "$AUTOSTART_FILE"
sed -i "s|^Exec=.*|Exec=$BIN_DIR/cosmic-oled-guard|" "$AUTOSTART_FILE"
reload_user_manager

echo
echo "Done."
echo "  * The daemon starts at the next login (or now: systemctl --user start '$AUTOSTART_UNIT')."
echo "  * The daemon adds the applet to the top panel on its first start (or add it manually:"
echo "    COSMIC Settings -> Desktop -> Panel -> Configure panel applets -> Add -> OLED Guard)."
echo "  * Click the applet icon to open all settings."
