# WallExpress

A fast, native wallpaper manager for Linux. Sibling of the Android WallExpress apps.

Your own pictures, time-of-day shuffle schedules, and wallpapers downloaded from the web.

## Status

- Step 1: CLI that sets the wallpaper on GNOME (Wayland and X11)
- Step 2: background daemon with a shuffle timer, controlled over D-Bus (`zbus`)
- Step 3: settings saved to a config file, plus time-of-day schedules
- Step 5: online sources (Wallhaven), with search, download and source credits
- Step 4: GTK 4 + libadwaita app (Now, Library, Schedules, Discover)

## Layout

| Crate | Binary | Purpose |
|-------|--------|---------|
| `crates/core` | | `WallpaperSetter` trait, `FitMode`, image library, image source info, config + schedule logic |
| `crates/setter` | | Per-desktop setters (GNOME for now) and desktop detection |
| `crates/providers` | | `Provider` trait, Wallhaven, the shared safe downloader |
| `crates/daemon` | `wallexpressd` | Shuffle engine + D-Bus service `org.wallexpress.Daemon` |
| `crates/cli` | `wallexpress` | Command line client |
| `crates/gui` | `wallexpress-gui` | GTK 4 + libadwaita app; talks to the daemon over D-Bus |

## Build

```sh
sudo apt install build-essential pkg-config libglib2.0-dev libgtk-4-dev libadwaita-1-dev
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

## The app

```sh
cargo build --workspace
cargo run -p wallexpress-gui
```

The app starts the daemon for you if it isn't running (it looks for `wallexpressd` next to
itself, which is where `cargo build` puts it), so a plain build is enough to try it.

- **Now**: the current wallpaper (your desktop's own until WallExpress sets one) and where it
  came from, Next / Pause, the shuffle interval and the fit mode.
- **Library**: your pictures. Add files or a whole folder, double-click one to set it, remove
  what you don't want. The list follows the folder, so `wallexpress add` shows up live.
- **Schedules**: add and remove time-of-day rules; the one active right now is marked.
- **Discover**: search Wallhaven (safe-for-work only). Tiles load as you scroll; click one for
  a large preview with *Add* and *Set*; tick several and press *Download* to get them all.

The window goes down to 360x294, every page scrolls, and `Ctrl+?` lists the keyboard shortcuts.
A full menu bar (File, Wallpaper, View, Help) is exported on the session bus for global-menu
extensions.

The app is only a window onto the daemon: it asks the daemon to do things and shows what the
daemon reports (the daemon announces every change over D-Bus), so the CLI, the app and
hand-edited config all stay in step. If the daemon stops, the app says so and offers to start it.

### Showing as "WallExpress" (name, icon) while developing

GNOME takes an app's name and icon from its `.desktop` file, so a binary that was only built
shows up under its id, `org.wallexpress.WallExpress`. To register your build without installing:

```sh
sh packaging/install-dev.sh            # target/debug  (or: install-dev.sh release)
sh packaging/install-dev.sh --remove   # undo
```

That also lets the bus start the daemon on demand for the CLI and the shell, not just the app.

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

## Online sources

```sh
wallexpress sources                                       # what's available
wallexpress search mountain lake --min-res 2560x1440 --ratio 16x9 --sort toplist
wallexpress get 94x38z                                    # one wallpaper, by id
wallexpress fetch "dark forest" -n 10 --sort random       # the next 10 you don't have yet
```

Downloads go into the library like any other image, so the shuffler picks them up (the CLI
tells a running daemon). Each one is saved as `<source>-<id>.<ext>`, and a small file under
`~/.local/share/wallexpress/meta/` remembers where it came from and who uploaded it;
`wallexpress status` shows that for the current wallpaper. `fetch` skips images you already have.

**Wallhaven** is the first source: it's a wallpaper site with a public API, full-resolution
files, and no account or key. WallExpress only ever requests and keeps SFW wallpapers. The API
allows 45 requests per minute. "All images remain property of their original owners": fine as
your own wallpapers, not yours to republish.

Everything that comes from the network is checked before it touches your disk: file-name-safe
ids, an allow-list of image hosts over https, redirects refused, image content types only, a
64 MB cap, and a finished file only appears under its final name once it's complete.

**Why not Unsplash or Pexels?** Their API rules rule wallpaper apps out. Unsplash's guidelines
say "You cannot replicate the core user experience of Unsplash (unofficial clients, wallpaper
applications, etc.)" and "Applications should not require users to register for a developer
account". Pexels says "you may not copy our core functionality with the API. This includes:
Wallpaper apps". The `Provider` trait in `crates/providers` is ready for more sources if you
get their permission, or want to use a source with friendlier terms.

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

## Install for your user (daemon at login, app in the menu)

```sh
sh packaging/install-user.sh
```

That builds the three programs into `~/.cargo/bin` and installs:

| File | Goes to | Why |
|------|---------|-----|
| `wallexpressd.service` | `~/.config/systemd/user/` | starts the daemon at login |
| `org.wallexpress.Daemon.service` | `~/.local/share/dbus-1/services/` | lets the app or CLI start the daemon on demand (through the unit above) |
| `org.wallexpress.WallExpress.desktop` | `~/.local/share/applications/` | the application menu entry (gives the app its name) |
| `org.wallexpress.WallExpress.svg` | `~/.local/share/icons/hicolor/scalable/apps/` | the app icon |

Useful afterwards:

```sh
journalctl --user -u wallexpressd -f      # daemon logs
busctl --user introspect org.wallexpress.Daemon /org/wallexpress/Daemon   # the D-Bus API
busctl --user monitor org.wallexpress.Daemon                               # watch the change signals
```

## Roadmap

1. CLI + one desktop setter (done)
2. Daemon with a timer and a D-Bus interface (done)
3. Persist settings and schedules (done)
4. GTK4 + libadwaita UI (done)
5. Online sources (Wallhaven done; account linking for Wallhaven collections, with the key kept
   in the system keyring, is a possible follow-up)
6. Flatpak packaging (swap the setter for the Wallpaper portal)
