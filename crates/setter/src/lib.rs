//! Desktop-specific wallpaper setters and environment detection.

pub mod gnome;

pub use gnome::GnomeSetter;

use wallexpress_core::setter::{Result, SetterError, WallpaperSetter};

/// Entries of `XDG_CURRENT_DESKTOP`, e.g. Ubuntu reports `ubuntu:GNOME`.
pub fn current_desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `wayland`, `x11`, `tty`, or `unknown`.
pub fn session_type() -> String {
    std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into())
}

/// Pick the right setter for the running desktop.
pub fn detect() -> Result<Box<dyn WallpaperSetter>> {
    let desktops = current_desktops();

    if desktops.iter().any(|d| d.eq_ignore_ascii_case("gnome")) {
        return Ok(Box::new(GnomeSetter::new()?));
    }

    // Future adapters go here: KDE, XFCE, Sway/Hyprland, Flatpak portal...
    let label = if desktops.is_empty() {
        "unknown".to_string()
    } else {
        desktops.join(":")
    };
    Err(SetterError::UnsupportedDesktop(label))
}
