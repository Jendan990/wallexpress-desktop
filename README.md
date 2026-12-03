# WallExpress

A fast, native wallpaper manager for Linux. Sibling of the Android WallExpress apps.

Planned: your own image sets, and downloads from Unsplash and other libraries through your own
account or API key.

## Status

- Step 1: CLI that sets the wallpaper on GNOME (Wayland and X11)
- Step 2: background daemon with a shuffle timer, controlled over D-Bus (`zbus`)
- Step 3: settings saved to a config file, plus time-of-day schedules

## Layout

| Crate | Binary | Purpose |
|-------|--------|---------|
| `crates/core` | | `WallpaperSetter` trait, `FitMode`, image library, config + schedule logic |
| `crates/setter` | | Per-desktop setters (GNOME for now) and desktop detection |
| `crates/daemon` | `wallexpressd` | Shuffle engine + D-Bus service `org.wallexpress.Daemon` |
| `crates/cli` | `wallexpress` | Command line client |

## Build

```sh
sudo apt install build-essential pkg-config libglib2.0-dev
# Rust: https://rustup.rs
cargo build
cargo test
```

## Use

```sh
# one-off, no daemon needed
cargo run -p wallexpress-cli -- info
cargo run -p wallexpress-cli -- set ~/Pictures/example.jpg --fit scaled

# shuffling: terminal 1
cargo run -p wallexpress-daemon
# terminal 2 (shorter: cargo install --path crates/cli, then just `wallexpress ...`)
wallexpress add ~/Pictures/wallpapers      # files or a folder (not subfolders)
wallexpress interval 10m                   # 90, 90s, 10m, 2h
wallexpress fit scaled
wallexpress next | pause | resume | status
```

## Schedules

A schedule rule changes the shuffle interval (or pauses shuffling) during part of the day.

```sh
wallexpress schedule add work    --from 09:00 --to 17:00 --days mon-fri --every 1h
wallexpress schedule add evening --from 18:00 --to 23:00 --every 5m
wallexpress schedule add night   --from 23:00 --to 07:00 --pause      # crosses midnight
wallexpress schedule list
wallexpress schedule remove evening
```

- Times are 24-hour local time. `--to` is exclusive. A `--to` earlier than `--from` means the
  window runs past midnight, and `--days` then refers to the day it *starts* on.
- `--days` accepts `mon-fri`, `sat,sun`, `fri-mon`, `weekdays`, `weekends`, `all` (default).
- The **first** rule in the list that matches the current time wins. Outside every rule, the
  base `interval` applies. A manual `pause` overrides all rules.

## Config file

`~/.config/wallexpress/config.toml` (run `wallexpress config` to print the path). The daemon
creates it on first start and saves every change you make through the CLI.

```toml
interval_secs = 1800
fit = "zoom"
paused = false

[[schedule]]
name = "work"
from = "09:00"
to = "17:00"
days = ["mon", "tue", "wed", "thu", "fri"]
every = 3600

[[schedule]]
name = "night"
from = "23:00"
to = "07:00"
pause = true
```

Edit it by hand, then run `wallexpress reload`. A file with mistakes (unknown keys, bad times)
is refused: `reload` keeps the running settings, and the daemon won't start until it's fixed.
Comments in the file are lost whenever the CLI changes a setting.

Images live in `~/.local/share/wallexpress/images/`.

## Run the daemon on login (systemd user service)

```sh
cargo install --path crates/daemon
cargo install --path crates/cli
mkdir -p ~/.config/systemd/user
cp packaging/wallexpressd.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now wallexpressd
journalctl --user -u wallexpressd -f      # logs
busctl --user introspect org.wallexpress.Daemon /org/wallexpress/Daemon   # the D-Bus API
```

## Roadmap

1. CLI + one desktop setter (done)
2. Daemon with a timer and a D-Bus interface (done)
3. Persist settings and schedules (done)
4. GTK4 + libadwaita UI
5. Unsplash and other providers, account linking
6. Flatpak packaging (swap the setter for the Wallpaper portal)
