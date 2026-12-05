//! Where an image came from. Downloaded wallpapers get a small sidecar file next to the
//! library (`~/.local/share/wallexpress/meta/<image file name>.toml`), so the app can credit
//! the source and author later (in `wallexpress status` now, in the UI later).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageMeta {
    /// Provider id, e.g. `wallhaven`.
    pub provider: String,
    /// The provider's own id for the image.
    pub id: String,
    /// The page where the image lives.
    pub page_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_url: Option<String>,
    /// Date downloaded (UTC), `YYYY-MM-DD`.
    pub fetched: String,
}

impl ImageMeta {
    pub fn new(
        provider: &str,
        id: &str,
        page_url: &str,
        author: Option<String>,
        author_url: Option<String>,
    ) -> Self {
        Self {
            provider: provider.to_string(),
            id: id.to_string(),
            page_url: page_url.to_string(),
            author,
            author_url,
            fetched: chrono::Utc::now().format("%Y-%m-%d").to_string(),
        }
    }

    /// One line for humans: `wallhaven · by alice · https://wallhaven.cc/w/94x38z`.
    pub fn credit(&self) -> String {
        match &self.author {
            Some(author) => format!("{} · by {} · {}", self.provider, author, self.page_url),
            None => format!("{} · {}", self.provider, self.page_url),
        }
    }
}

/// `~/.local/share/wallexpress/meta`, next to the `images` folder.
pub fn meta_dir() -> io::Result<PathBuf> {
    let images = library::library_dir()?;
    Ok(images
        .parent()
        .map(|p| p.join("meta"))
        .unwrap_or_else(|| images.join("meta")))
}

fn sidecar_path(dir: &Path, image: &Path) -> Option<PathBuf> {
    let name = image.file_name()?.to_str()?;
    Some(dir.join(format!("{name}.toml")))
}

pub fn save(image: &Path, meta: &ImageMeta) -> io::Result<()> {
    save_in(&meta_dir()?, image, meta)
}

/// Forget an image's source info (used when the image is deleted). Best effort.
pub fn remove(image: &Path) {
    if let Some(path) = meta_dir().ok().and_then(|d| sidecar_path(&d, image)) {
        let _ = fs::remove_file(path);
    }
}

/// `None` when the image has no sidecar (your own images never do) or it can't be read.
pub fn load(image: &Path) -> Option<ImageMeta> {
    load_from(&meta_dir().ok()?, image)
}

pub fn save_in(dir: &Path, image: &Path, meta: &ImageMeta) -> io::Result<()> {
    let path = sidecar_path(dir, image)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "image has no file name"))?;
    fs::create_dir_all(dir)?;
    let text = toml::to_string_pretty(meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    fs::write(path, text)
}

pub fn load_from(dir: &Path, image: &Path) -> Option<ImageMeta> {
    let text = fs::read_to_string(sidecar_path(dir, image)?).ok()?;
    toml::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_a_sidecar() {
        let dir = std::env::temp_dir().join(format!("wallexpress-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let image = Path::new("/somewhere/images/wallhaven-94x38z.jpg");

        assert_eq!(load_from(&dir, image), None);

        let meta = ImageMeta::new(
            "wallhaven",
            "94x38z",
            "https://wallhaven.cc/w/94x38z",
            Some("alice".into()),
            None,
        );
        save_in(&dir, image, &meta).unwrap();
        assert_eq!(load_from(&dir, image), Some(meta.clone()));
        assert!(dir.join("wallhaven-94x38z.jpg.toml").is_file());
        assert_eq!(
            meta.credit(),
            "wallhaven · by alice · https://wallhaven.cc/w/94x38z"
        );

        // Without an author the line just leaves it out.
        let anonymous = ImageMeta::new("wallhaven", "x", "https://wallhaven.cc/w/x", None, None);
        assert_eq!(anonymous.credit(), "wallhaven · https://wallhaven.cc/w/x");
        assert_eq!(anonymous.fetched.len(), 10);

        let _ = fs::remove_dir_all(&dir);
    }
}
