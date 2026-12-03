use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

const SUPPORTED_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "tif", "tiff", "svg"];

/// `~/.local/share/wallexpress/images` (follows `XDG_DATA_HOME`). Created if missing.
pub fn library_dir() -> io::Result<PathBuf> {
    let dirs = ProjectDirs::from("org", "wallexpress", "WallExpress").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine home directory",
        )
    })?;
    let dir = dirs.data_dir().join("images");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Every supported image currently in the library, sorted by path.
pub fn list_images() -> io::Result<Vec<PathBuf>> {
    let mut images: Vec<PathBuf> = fs::read_dir(library_dir()?)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_supported_image(path))
        .collect();
    images.sort();
    Ok(images)
}

/// Copy `src` into the library so the wallpaper keeps working if the original
/// is moved or deleted. Returns the path inside the library. If `src` is already
/// in the library it is returned unchanged; name collisions get a `-N` suffix.
pub fn import_image(src: &Path) -> io::Result<PathBuf> {
    let src = src.canonicalize()?;
    let dir = library_dir()?.canonicalize()?;
    if src.starts_with(&dir) {
        return Ok(src);
    }

    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wallpaper".into());
    let ext = src
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    let mut dest = dir.join(format!("{stem}{ext}"));
    let mut n = 1;
    while dest.exists() {
        dest = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }

    fs::copy(&src, &dest)?;
    Ok(dest)
}
