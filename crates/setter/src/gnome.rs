use std::path::Path;

use gio::glib;
use gio::prelude::*;
use wallexpress_core::setter::{FitMode, Result, SetterError, WallpaperSetter};

const SCHEMA: &str = "org.gnome.desktop.background";

/// Sets the wallpaper through GSettings. GNOME's compositor (mutter) reads these
/// keys, so this works the same on Wayland and X11.
pub struct GnomeSetter;

impl GnomeSetter {
    pub fn new() -> Result<Self> {
        let has_schema = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA, true))
            .is_some();

        if has_schema {
            Ok(Self)
        } else {
            Err(SetterError::Backend(format!(
                "GSettings schema {SCHEMA} is not installed"
            )))
        }
    }
}

fn backend_err(e: glib::BoolError) -> SetterError {
    SetterError::Backend(e.to_string())
}

fn picture_option(fit: FitMode) -> &'static str {
    match fit {
        FitMode::Zoom => "zoom",
        FitMode::Scaled => "scaled",
        FitMode::Stretched => "stretched",
        FitMode::Centered => "centered",
        FitMode::Spanned => "spanned",
        FitMode::Tiled => "wallpaper", // GNOME's name for tiling
    }
}

impl WallpaperSetter for GnomeSetter {
    fn name(&self) -> &'static str {
        "gnome-gsettings"
    }

    fn set(&self, image: &Path, fit: FitMode) -> Result<()> {
        if !image.is_file() {
            return Err(SetterError::NotFound(image.to_path_buf()));
        }

        let abs = image.canonicalize()?;
        let uri = gio::File::for_path(&abs).uri(); // percent-encodes spaces etc.

        let settings = gio::Settings::new(SCHEMA);
        settings
            .set_string("picture-uri", &uri)
            .map_err(backend_err)?;

        // Dark-mode key (GNOME 42+); skip quietly on older versions.
        let has_dark = settings
            .settings_schema()
            .map(|schema| schema.has_key("picture-uri-dark"))
            .unwrap_or(false);
        if has_dark {
            settings
                .set_string("picture-uri-dark", &uri)
                .map_err(backend_err)?;
        }

        settings
            .set_string("picture-options", picture_option(fit))
            .map_err(backend_err)?;

        // A short-lived CLI can exit before dconf has been written; flush explicitly.
        gio::Settings::sync();
        Ok(())
    }
}
