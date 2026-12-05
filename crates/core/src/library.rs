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

fn same_content(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.len() == y.len() => {
            matches!((fs::read(a), fs::read(b)), (Ok(p), Ok(q)) if p == q)
        }
        _ => false,
    }
}

/// Copy `src` into the library so the wallpaper keeps working if the original
/// is moved or deleted. Returns the path inside the library. If `src` is already
/// in the library, or an identical copy is, that path is returned; other name collisions
/// get a `-N` suffix.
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
        // The very same picture again: reuse the copy we already have.
        if same_content(&src, &dest) {
            return Ok(dest);
        }
        dest = dir.join(format!("{stem}-{n}{ext}"));
        n += 1;
    }

    fs::copy(&src, &dest)?;
    Ok(dest)
}

/// Import files, and the images directly inside any folders, into the library. Returns how
/// many images were added or already present, and how many entries were skipped because they
/// are not supported images.
pub fn import_paths(paths: &[PathBuf]) -> io::Result<(usize, usize)> {
    let (mut added, mut skipped) = (0, 0);
    for path in paths {
        let files: Vec<PathBuf> = if path.is_dir() {
            fs::read_dir(path)?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|p| p.is_file())
                .collect()
        } else {
            vec![path.clone()]
        };
        for file in files {
            if !is_supported_image(&file) {
                skipped += 1;
                continue;
            }
            import_image(&file)?;
            added += 1;
        }
    }
    Ok((added, skipped))
}

/// Delete an image from the library, together with its source info. Refuses anything that
/// is not inside the library folder.
pub fn remove_image(path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    let dir = library_dir()?.canonicalize()?;
    if !path.starts_with(&dir) || path == dir {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not an image in the library",
        ));
    }
    fs::remove_file(&path)?;
    crate::meta::remove(&path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_dedupes_and_remove_stays_inside_the_library() {
        let root = std::env::temp_dir().join(format!("wallexpress-lib-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // Set before the library folder is first looked up in this process.
        std::env::set_var("XDG_DATA_HOME", root.join("data"));

        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.png"), b"AAAA").unwrap();
        fs::write(src.join("notes.txt"), b"hi").unwrap();

        let (added, skipped) = import_paths(std::slice::from_ref(&src)).unwrap();
        assert_eq!((added, skipped), (1, 1));
        // Same picture again: no "-1" copy.
        import_paths(&[src.join("a.png")]).unwrap();
        assert_eq!(list_images().unwrap().len(), 1);
        // A different picture with the same name still gets its own copy.
        let other = root.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("a.png"), b"BBBB").unwrap();
        import_paths(&[other.join("a.png")]).unwrap();
        assert_eq!(list_images().unwrap().len(), 2);

        // Remove works inside the library, and refuses outside it.
        let inside = list_images().unwrap().remove(0);
        remove_image(&inside).unwrap();
        assert_eq!(list_images().unwrap().len(), 1);
        assert!(remove_image(&src.join("a.png")).is_err());
        assert!(src.join("a.png").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
