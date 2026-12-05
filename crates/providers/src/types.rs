use std::fmt;
use std::str::FromStr;

/// One wallpaper as a provider describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Photo {
    /// Provider id, e.g. `wallhaven`.
    pub provider: &'static str,
    /// The provider's own id. Only `[A-Za-z0-9_-]` is accepted for downloads, because it
    /// becomes part of a file name.
    pub id: String,
    /// The human-readable page for this wallpaper.
    pub page_url: String,
    /// The full-resolution image file.
    pub download_url: String,
    /// A small preview image (a few KB), for browsing. Fetch it with `Provider::thumbnail`.
    pub thumb_url: Option<String>,
    pub width: u32,
    pub height: u32,
    pub file_size: Option<u64>,
    pub mime: Option<String>,
    pub author: Option<String>,
    pub author_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Relevance,
    Random,
    Latest,
    Views,
    Favorites,
    Toplist,
}

impl FromStr for Sort {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "relevance" => Ok(Self::Relevance),
            "random" => Ok(Self::Random),
            "latest" | "date" => Ok(Self::Latest),
            "views" => Ok(Self::Views),
            "favorites" | "favourites" => Ok(Self::Favorites),
            "toplist" | "top" => Ok(Self::Toplist),
            other => Err(format!(
                "unknown sort '{other}' (use: relevance, random, latest, views, favorites, toplist)"
            )),
        }
    }
}

impl fmt::Display for Sort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Relevance => "relevance",
            Self::Random => "random",
            Self::Latest => "latest",
            Self::Views => "views",
            Self::Favorites => "favorites",
            Self::Toplist => "toplist",
        })
    }
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    /// Search words; may be empty to just browse.
    pub text: String,
    /// 1-based.
    pub page: u32,
    /// Minimum width and height; `(0, 0)` or `None` means no limit.
    pub min_resolution: Option<(u32, u32)>,
    /// Aspect ratio such as `16x9`.
    pub ratio: Option<String>,
    pub sort: Sort,
    /// Provider-specific category names (Wallhaven: general, anime, people). Empty = all.
    pub categories: Vec<String>,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            text: String::new(),
            page: 1,
            min_resolution: None,
            ratio: None,
            sort: Sort::default(),
            categories: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchPage {
    pub photos: Vec<Photo>,
    pub page: u32,
    pub last_page: u32,
    pub total: u64,
}

/// What a provider's downloads are allowed to do. These are safety checks on data that
/// comes from the network, so they are strict by default.
#[derive(Debug, Clone)]
pub struct DownloadPolicy {
    /// Hosts the image files may come from (the host in `Photo::download_url`).
    pub hosts: Vec<String>,
    /// Hosts the preview images may come from (the host in `Photo::thumb_url`).
    pub thumb_hosts: Vec<String>,
    /// Accept plain `http://` URLs. Only for tests and local mirrors.
    pub allow_http: bool,
    /// Refuse files bigger than this.
    pub max_bytes: u64,
    /// Refuse previews bigger than this.
    pub max_thumb_bytes: u64,
}

impl Default for DownloadPolicy {
    fn default() -> Self {
        Self {
            hosts: Vec::new(),
            thumb_hosts: Vec::new(),
            allow_http: false,
            max_bytes: 64 * 1024 * 1024,
            max_thumb_bytes: 2 * 1024 * 1024,
        }
    }
}

/// `1920x1080` -> `(1920, 1080)`.
pub fn parse_resolution(s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("'{s}' is not a resolution (use WIDTHxHEIGHT, like 1920x1080)");
    let (w, h) = s
        .trim()
        .to_ascii_lowercase()
        .split_once('x')
        .map(|(w, h)| (w.to_string(), h.to_string()))
        .ok_or_else(bad)?;
    let w: u32 = w.parse().map_err(|_| bad())?;
    let h: u32 = h.parse().map_err(|_| bad())?;
    Ok((w, h))
}

/// `16x9` -> `"16x9"` (validated).
pub fn parse_ratio(s: &str) -> Result<String, String> {
    let (w, h) = parse_resolution(s)
        .map_err(|_| format!("'{s}' is not an aspect ratio (use WxH, like 16x9)"))?;
    if w == 0 || h == 0 {
        return Err(format!("'{s}' is not an aspect ratio (use WxH, like 16x9)"));
    }
    Ok(format!("{w}x{h}"))
}
