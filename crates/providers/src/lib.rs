//! Online wallpaper sources behind one small interface.
//!
//! To add a source: write a type that implements [`Provider`] (see `wallhaven.rs`) and list
//! it in [`all`]. Searching and `photo` lookups are provider-specific; the safe downloader is
//! shared, so every source gets the same checks.

mod error;
mod http;
mod types;
pub mod wallhaven;

use std::path::{Path, PathBuf};

pub use error::ProviderError;
pub use http::existing as existing_download;
pub use types::{
    parse_ratio, parse_resolution, DownloadPolicy, Photo, SearchPage, SearchQuery, Sort,
};

pub trait Provider: Send + Sync {
    /// Short id used on the command line, e.g. `wallhaven`.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// One line for `wallexpress sources`: what it offers and its limits.
    fn notes(&self) -> &'static str;

    fn search(&self, query: &SearchQuery) -> Result<SearchPage, ProviderError>;
    /// Look one wallpaper up by its id.
    fn photo(&self, id: &str) -> Result<Photo, ProviderError>;

    fn download_policy(&self) -> DownloadPolicy;

    /// The preview image's bytes (JPEG/PNG/WebP), checked like a download but much smaller.
    fn thumbnail(&self, photo: &Photo) -> Result<Vec<u8>, ProviderError> {
        http::thumbnail(photo, &self.download_policy())
    }

    /// Download into `dir` as `<provider>-<id>.<ext>`. Shared and strict; rarely overridden.
    fn download(&self, photo: &Photo, dir: &Path) -> Result<PathBuf, ProviderError> {
        http::download(photo, &self.download_policy(), dir)
    }
}

/// Download one photo into the library unless it is already there, and write its source
/// info (provider, page, author) next to it. Returns the path and whether it was new.
/// Shared by the CLI and the app. The source info is best-effort: a failure to write it
/// does not fail the download.
pub fn save_photo(
    provider: &dyn Provider,
    photo: &Photo,
) -> Result<(PathBuf, bool), ProviderError> {
    use wallexpress_core::{library, meta};

    let dir = library::library_dir()?;
    if let Some(path) = existing_download(&dir, photo.provider, &photo.id) {
        return Ok((path, false));
    }
    let path = provider.download(photo, &dir)?;
    let source = meta::ImageMeta::new(
        photo.provider,
        &photo.id,
        &photo.page_url,
        photo.author.clone(),
        photo.author_url.clone(),
    );
    let _ = meta::save(&path, &source);
    Ok((path, true))
}

/// Every available source.
pub fn all() -> Vec<Box<dyn Provider>> {
    vec![Box::new(wallhaven_from_env())]
}

pub fn by_id(id: &str) -> Option<Box<dyn Provider>> {
    all()
        .into_iter()
        .find(|p| p.id().eq_ignore_ascii_case(id.trim()))
}

/// `WALLEXPRESS_WALLHAVEN_URL` points the Wallhaven source at another server (a local mirror
/// or a test server). Normal use never sets it.
fn wallhaven_from_env() -> wallhaven::Wallhaven {
    match std::env::var("WALLEXPRESS_WALLHAVEN_URL") {
        Ok(url) if !url.trim().is_empty() => wallhaven::Wallhaven::with_base_url(url.trim()),
        _ => wallhaven::Wallhaven::new(),
    }
}

/// A tiny local HTTP server, so the tests need no network and no extra crates.
#[cfg(test)]
pub(crate) mod testserver {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    pub struct Reply {
        pub status: u16,
        pub content_type: &'static str,
        pub body: Vec<u8>,
    }

    impl Reply {
        pub fn json(body: &str) -> Self {
            Self::bytes(200, "application/json", body.as_bytes().to_vec())
        }
        pub fn bytes(status: u16, content_type: &'static str, body: Vec<u8>) -> Self {
            Self {
                status,
                content_type,
                body,
            }
        }
        pub fn status(status: u16) -> Self {
            Self::bytes(status, "text/plain", Vec::new())
        }
    }

    pub struct TestServer {
        /// `http://127.0.0.1:<port>`
        pub url: String,
        /// Request targets (path + query) in the order they arrived.
        pub seen: Arc<Mutex<Vec<String>>>,
    }

    impl TestServer {
        pub fn start(handler: impl Fn(&str) -> Reply + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&seen);

            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };

                    let mut request = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..n]);
                        if request.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&request);
                    let target = text.split_whitespace().nth(1).unwrap_or("/").to_string();
                    log.lock().unwrap().push(target.clone());

                    let reply = handler(&target);
                    let head = format!(
                        "HTTP/1.1 {} Status\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.status,
                        reply.content_type,
                        reply.body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&reply.body);
                }
            });

            Self { url, seen }
        }

        pub fn requests(&self) -> Vec<String> {
            self.seen.lock().unwrap().clone()
        }
    }
}
