#!/bin/sh
# Install WallExpress for the current user (no root needed):
#   the three programs, the background daemon (started at login), D-Bus activation so the app
#   can start the daemon by itself, and the application menu entry and icon.
#
# Run it from anywhere:   sh packaging/install-user.sh
set -eu

cd "$(dirname "$0")/.."
BINDIR="${CARGO_HOME:-$HOME/.cargo}/bin"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"

echo "==> building and installing the programs into $BINDIR"
cargo install --path crates/daemon --locked
cargo install --path crates/cli --locked
cargo install --path crates/gui --locked

# The packaging files name the install folder as @BINDIR@ (or %h/.cargo/bin in the unit).
fill() { sed -e "s#@BINDIR@#$BINDIR#g" -e "s#%h/.cargo/bin#$BINDIR#g" "$1" > "$2"; }

echo "==> installing the D-Bus activation file, the systemd user unit and the menu entry"
mkdir -p "$DATA/dbus-1/services" "$CONFIG/systemd/user" "$DATA/applications" \
         "$DATA/icons/hicolor/scalable/apps"
cp packaging/icons/hicolor/scalable/apps/org.wallexpress.WallExpress.svg "$DATA/icons/hicolor/scalable/apps/"
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -f -t "$DATA/icons/hicolor" || true
fill packaging/org.wallexpress.Daemon.service "$DATA/dbus-1/services/org.wallexpress.Daemon.service"
fill packaging/wallexpressd.service "$CONFIG/systemd/user/wallexpressd.service"
fill packaging/org.wallexpress.WallExpress.desktop "$DATA/applications/org.wallexpress.WallExpress.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA/applications" || true

echo "==> starting the daemon (and every login from now on)"
systemctl --user daemon-reload
systemctl --user enable --now wallexpressd

echo
echo "Done. Open WallExpress from the application menu, or run: wallexpress-gui"
echo "(If the menu entry doesn't show up yet, log out and in once.)"
