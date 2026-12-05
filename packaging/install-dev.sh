#!/bin/sh
# For working on WallExpress from a source checkout: register the programs you built with
# `cargo build` WITHOUT installing them, so that
#   - the desktop shows "WallExpress" and its icon (instead of "org.wallexpress.WallExpress"),
#   - the app, the CLI and the shell can start the daemon on demand (D-Bus activation).
# Everything points into this checkout's target/ folder, so each rebuild is picked up.
#
#   sh packaging/install-dev.sh            # uses target/debug
#   sh packaging/install-dev.sh release    # uses target/release
#   sh packaging/install-dev.sh --remove   # undo
set -eu

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APPS="$DATA/applications/org.wallexpress.WallExpress.desktop"
BUS="$DATA/dbus-1/services/org.wallexpress.Daemon.service"
ICON="$DATA/icons/hicolor/scalable/apps/org.wallexpress.WallExpress.svg"

if [ "${1:-}" = "--remove" ]; then
    rm -f "$APPS" "$BUS" "$ICON"
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA/applications" || true
    echo "Removed the development entries."
    exit 0
fi

PROFILE="${1:-debug}"
case "$PROFILE" in
    debug)   cargo build --workspace ;;
    release) cargo build --workspace --release ;;
    *) echo "usage: $0 [debug|release|--remove]" >&2; exit 2 ;;
esac
BINDIR="$ROOT/target/$PROFILE"

mkdir -p "$DATA/applications" "$DATA/dbus-1/services" "$DATA/icons/hicolor/scalable/apps"
sed "s#@BINDIR@#$BINDIR#g" packaging/org.wallexpress.WallExpress.desktop > "$APPS"
# No systemd unit in this mode: the bus starts the daemon binary directly.
sed -e "s#@BINDIR@#$BINDIR#g" -e '/^SystemdService=/d' packaging/org.wallexpress.Daemon.service > "$BUS"
cp packaging/icons/hicolor/scalable/apps/org.wallexpress.WallExpress.svg "$ICON"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA/applications" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -f -t "$DATA/icons/hicolor" || true

echo "Registered the $PROFILE build in $BINDIR."
echo "Run the app from the application menu or with: $BINDIR/wallexpress-gui"
echo "(Log out and in once if the menu entry or name doesn't show up yet.)"
