use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How the image is fitted to the screen. Stored in the config file as lowercase text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    #[default]
    Zoom,
    Scaled,
    Stretched,
    Centered,
    Spanned,
    Tiled,
}

impl FromStr for FitMode {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "zoom" => Ok(Self::Zoom),
            "scaled" => Ok(Self::Scaled),
            "stretched" => Ok(Self::Stretched),
            "centered" => Ok(Self::Centered),
            "spanned" => Ok(Self::Spanned),
            "tiled" => Ok(Self::Tiled),
            other => Err(format!(
                "unknown fit mode '{other}' (use: zoom, scaled, stretched, centered, spanned, tiled)"
            )),
        }
    }
}

impl fmt::Display for FitMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Zoom => "zoom",
            Self::Scaled => "scaled",
            Self::Stretched => "stretched",
            Self::Centered => "centered",
            Self::Spanned => "spanned",
            Self::Tiled => "tiled",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Error)]
pub enum SetterError {
    #[error("image not found: {0}")]
    NotFound(PathBuf),
    #[error("unsupported desktop environment: {0}")]
    UnsupportedDesktop(String),
    #[error("backend error: {0}")]
    Backend(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, SetterError>;

/// One implementation per desktop environment / protocol
/// (GNOME via GSettings, KDE via Plasma, wlroots via swaybg, a Flatpak portal, ...).
///
/// `Send + Sync` because the daemon shares one setter between async tasks.
pub trait WallpaperSetter: Send + Sync {
    /// Short identifier, shown by `wallexpress info`.
    fn name(&self) -> &'static str;

    /// Set `image` as the desktop wallpaper.
    fn set(&self, image: &Path, fit: FitMode) -> Result<()>;

    /// The picture the desktop is showing right now, whoever set it (for display only).
    /// `None` when it can't be told, or isn't a plain image file.
    fn current(&self) -> Option<PathBuf> {
        None
    }
}
