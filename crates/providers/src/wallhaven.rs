//! Wallhaven (<https://wallhaven.cc>): a wallpaper site with a public JSON API
//! (<https://wallhaven.cc/help/api>).
//!
//! No account or key is needed. Only SFW wallpapers are supported: `purity=100` is hard-wired
//! into every search, and anything not explicitly marked "sfw" is dropped even if the server
//! sends it. The API allows 45 requests per minute. "All images remain property of their
//! original owners": they are fine as your own wallpapers, but not yours to republish.

use serde::Deserialize;
use ureq::http::Uri;

use crate::http::{api_agent, get_json};
use crate::{DownloadPolicy, Photo, Provider, ProviderError, SearchPage, SearchQuery, Sort};

const ID: &str = "wallhaven";
const DEFAULT_BASE: &str = "https://wallhaven.cc/api/v1";

pub struct Wallhaven {
    base: String,
    agent: ureq::Agent,
    policy: DownloadPolicy,
}

impl Wallhaven {
    pub fn new() -> Self {
        Self {
            base: DEFAULT_BASE.to_string(),
            agent: api_agent(),
            policy: DownloadPolicy {
                hosts: vec!["w.wallhaven.cc".into(), "wallhaven.cc".into()],
                thumb_hosts: vec!["th.wallhaven.cc".into()],
                ..DownloadPolicy::default()
            },
        }
    }

    /// Talk to a different server (tests, local mirrors). Plain `http://` and that server's
    /// own host are accepted for downloads too.
    pub fn with_base_url(base: &str) -> Self {
        let host = base
            .parse::<Uri>()
            .ok()
            .and_then(|u| u.host().map(str::to_string))
            .unwrap_or_default();
        Self {
            base: base.trim_end_matches('/').to_string(),
            agent: api_agent(),
            policy: DownloadPolicy {
                hosts: vec![host.clone()],
                thumb_hosts: vec![host],
                allow_http: true,
                ..DownloadPolicy::default()
            },
        }
    }
}

impl Default for Wallhaven {
    fn default() -> Self {
        Self::new()
    }
}

// --- the parts of Wallhaven's JSON we use (unknown fields are ignored) --------------------

#[derive(Deserialize)]
struct SearchResponse {
    data: Vec<Wall>,
    #[serde(default)]
    meta: Meta,
}

#[derive(Deserialize, Default)]
struct Meta {
    #[serde(default)]
    current_page: u32,
    #[serde(default)]
    last_page: u32,
    #[serde(default)]
    total: u64,
}

#[derive(Deserialize)]
struct WallResponse {
    data: Wall,
}

#[derive(Deserialize)]
struct Wall {
    id: String,
    url: String,
    /// The full-size image file.
    path: String,
    #[serde(default)]
    purity: Option<String>,
    #[serde(default)]
    dimension_x: u32,
    #[serde(default)]
    dimension_y: u32,
    #[serde(default)]
    file_size: u64,
    #[serde(default)]
    file_type: Option<String>,
    #[serde(default)]
    thumbs: Option<Thumbs>,
    /// Only present on the single-wallpaper endpoint.
    #[serde(default)]
    uploader: Option<Uploader>,
}

#[derive(Deserialize)]
struct Thumbs {
    #[serde(default)]
    large: Option<String>,
    #[serde(default)]
    small: Option<String>,
}

#[derive(Deserialize)]
struct Uploader {
    username: String,
}

impl Wall {
    /// Strict on purpose: if the purity is missing or anything but "sfw", it is not shown.
    fn is_sfw(&self) -> bool {
        self.purity.as_deref() == Some("sfw")
    }

    fn into_photo(self) -> Photo {
        let author_url = self
            .uploader
            .as_ref()
            .map(|u| format!("https://wallhaven.cc/user/{}", u.username));
        Photo {
            provider: ID,
            id: self.id,
            page_url: self.url,
            download_url: self.path,
            thumb_url: self.thumbs.and_then(|t| t.large.or(t.small)),
            width: self.dimension_x,
            height: self.dimension_y,
            file_size: (self.file_size > 0).then_some(self.file_size),
            mime: self.file_type,
            author: self.uploader.map(|u| u.username),
            author_url,
        }
    }
}

// --- request building ----------------------------------------------------------------------

fn sorting(sort: Sort) -> &'static str {
    match sort {
        Sort::Relevance => "relevance",
        Sort::Random => "random",
        Sort::Latest => "date_added",
        Sort::Views => "views",
        Sort::Favorites => "favorites",
        Sort::Toplist => "toplist",
    }
}

/// general / anime / people -> the three-digit flag string the API wants (`100`, `101`, ...).
fn category_bits(names: &[String]) -> Result<String, ProviderError> {
    if names.is_empty() {
        return Ok("111".to_string());
    }
    let (mut general, mut anime, mut people) = (false, false, false);
    for name in names {
        match name.trim().to_ascii_lowercase().as_str() {
            "general" => general = true,
            "anime" => anime = true,
            "people" => people = true,
            other => {
                return Err(ProviderError::Invalid(format!(
                    "unknown category '{other}' (use general, anime, people)"
                )))
            }
        }
    }
    let bit = |on: bool| if on { '1' } else { '0' };
    Ok([bit(general), bit(anime), bit(people)].iter().collect())
}

impl Provider for Wallhaven {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        "Wallhaven"
    }

    fn notes(&self) -> &'static str {
        "wallpapers, full resolution, SFW only; no account needed; 45 requests/minute"
    }

    fn download_policy(&self) -> DownloadPolicy {
        self.policy.clone()
    }

    fn search(&self, query: &SearchQuery) -> Result<SearchPage, ProviderError> {
        let mut params: Vec<(&str, String)> = vec![
            ("categories", category_bits(&query.categories)?),
            ("purity", "100".to_string()), // SFW only, always
            ("sorting", sorting(query.sort).to_string()),
            ("order", "desc".to_string()),
            ("page", query.page.max(1).to_string()),
        ];
        let text = query.text.trim();
        if !text.is_empty() {
            params.push(("q", text.to_string()));
        }
        if let Some((w, h)) = query.min_resolution {
            if w > 0 && h > 0 {
                params.push(("atleast", format!("{w}x{h}")));
            }
        }
        if let Some(ratio) = &query.ratio {
            params.push(("ratios", ratio.clone()));
        }

        let response: SearchResponse =
            get_json(&self.agent, ID, &format!("{}/search", self.base), &params)?;

        Ok(SearchPage {
            page: response.meta.current_page.max(1),
            last_page: response.meta.last_page.max(1),
            total: response.meta.total,
            photos: response
                .data
                .into_iter()
                .filter(Wall::is_sfw)
                .map(Wall::into_photo)
                .collect(),
        })
    }

    fn photo(&self, id: &str) -> Result<Photo, ProviderError> {
        let id = id.trim();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(ProviderError::Invalid(format!(
                "'{id}' is not a Wallhaven id (something like 94x38z)"
            )));
        }
        let response: WallResponse =
            get_json(&self.agent, ID, &format!("{}/w/{id}", self.base), &[]).map_err(
                |e| match e {
                    ProviderError::NotFound(_) => {
                        ProviderError::NotFound(format!("no wallpaper with id '{id}' on Wallhaven"))
                    }
                    other => other,
                },
            )?;
        if !response.data.is_sfw() {
            return Err(ProviderError::Rejected(
                "this wallpaper is not marked SFW, and WallExpress only downloads SFW images"
                    .to_string(),
            ));
        }
        Ok(response.data.into_photo())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testserver::{Reply, TestServer};

    const SEARCH_JSON: &str = r#"{
      "data": [
        {"id":"94x38z","url":"https://wallhaven.cc/w/94x38z","path":"https://w.wallhaven.cc/full/94/wallhaven-94x38z.jpg",
         "purity":"sfw","category":"general","dimension_x":3840,"dimension_y":2160,"resolution":"3840x2160",
         "file_size":5242880,"file_type":"image/jpeg",
         "thumbs":{"large":"https://th.wallhaven.cc/lg/94/94x38z.jpg","original":"x","small":"https://th.wallhaven.cc/small/94/94x38z.jpg"}},
        {"id":"abc123","url":"https://wallhaven.cc/w/abc123","path":"https://w.wallhaven.cc/full/ab/wallhaven-abc123.png",
         "purity":"sfw","category":"anime","dimension_x":1920,"dimension_y":1080,"file_size":0,"file_type":"image/png"},
        {"id":"bad999","url":"https://wallhaven.cc/w/bad999","path":"https://w.wallhaven.cc/full/ba/wallhaven-bad999.jpg",
         "purity":"sketchy","dimension_x":1920,"dimension_y":1080,"file_type":"image/jpeg"},
        {"id":"nopur1","url":"https://wallhaven.cc/w/nopur1","path":"https://w.wallhaven.cc/full/no/wallhaven-nopur1.jpg",
         "dimension_x":1920,"dimension_y":1080,"file_type":"image/jpeg"}
      ],
      "meta": {"current_page":1,"last_page":3,"per_page":"24","total":57,"query":null,"seed":null}
    }"#;

    fn server_with_search() -> TestServer {
        TestServer::start(|target| {
            if target.starts_with("/api/v1/search") {
                Reply::json(SEARCH_JSON)
            } else {
                Reply::status(404)
            }
        })
    }

    fn provider(server: &TestServer) -> Wallhaven {
        Wallhaven::with_base_url(&format!("{}/api/v1", server.url))
    }

    #[test]
    fn search_sends_the_right_query_and_parses_results() {
        let server = server_with_search();
        let query = SearchQuery {
            text: "mountain lake".into(),
            page: 2,
            min_resolution: Some((1920, 1080)),
            ratio: Some("16x9".into()),
            sort: Sort::Random,
            categories: vec!["general".into()],
        };
        let page = provider(&server).search(&query).unwrap();

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        let sent = &requests[0];
        for expected in [
            "categories=100",
            "purity=100",
            "sorting=random",
            "order=desc",
            "page=2",
            "atleast=1920x1080",
            "ratios=16x9",
            "q=mountain",
        ] {
            assert!(sent.contains(expected), "missing {expected} in {sent}");
        }
        assert!(sent.contains("lake"), "{sent}");

        // The sketchy one and the one without a purity are dropped.
        let ids: Vec<_> = page.photos.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["94x38z", "abc123"]);
        assert_eq!((page.page, page.last_page, page.total), (1, 3, 57));

        let first = &page.photos[0];
        assert_eq!((first.width, first.height), (3840, 2160));
        assert_eq!(first.file_size, Some(5_242_880));
        assert_eq!(first.page_url, "https://wallhaven.cc/w/94x38z");
        assert_eq!(
            first.download_url,
            "https://w.wallhaven.cc/full/94/wallhaven-94x38z.jpg"
        );
        assert_eq!(page.photos[1].file_size, None); // 0 means unknown
        assert_eq!(
            first.thumb_url.as_deref(),
            Some("https://th.wallhaven.cc/lg/94/94x38z.jpg")
        );
        assert_eq!(page.photos[1].thumb_url, None);
    }

    #[test]
    fn empty_search_and_default_filters() {
        let server = server_with_search();
        provider(&server).search(&SearchQuery::default()).unwrap();
        let sent = &server.requests()[0];
        assert!(sent.contains("categories=111"), "{sent}");
        assert!(sent.contains("purity=100"), "{sent}");
        assert!(!sent.contains("q="), "{sent}");
        assert!(!sent.contains("atleast"), "{sent}");
    }

    #[test]
    fn category_flags() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(category_bits(&[]).unwrap(), "111");
        assert_eq!(category_bits(&names(&["general"])).unwrap(), "100");
        assert_eq!(
            category_bits(&names(&["People", "general"])).unwrap(),
            "101"
        );
        assert!(category_bits(&names(&["nsfw"])).is_err());
    }

    #[test]
    fn rate_limit_and_errors_are_reported_clearly() {
        let limited = TestServer::start(|_| Reply::status(429));
        assert!(matches!(
            provider(&limited).search(&SearchQuery::default()),
            Err(ProviderError::RateLimited { .. })
        ));

        let denied = TestServer::start(|_| Reply::status(401));
        assert!(matches!(
            provider(&denied).photo("abc123"),
            Err(ProviderError::Unauthorized { status: 401, .. })
        ));

        let missing = TestServer::start(|_| Reply::status(404));
        assert!(matches!(
            provider(&missing).photo("abc123"),
            Err(ProviderError::NotFound(_))
        ));

        let broken = TestServer::start(|_| Reply::json("this is not json"));
        assert!(matches!(
            provider(&broken).search(&SearchQuery::default()),
            Err(ProviderError::BadResponse { .. })
        ));
    }

    #[test]
    fn photo_lookup_includes_the_uploader() {
        let server = TestServer::start(|target| {
            if target == "/api/v1/w/94x38z" {
                Reply::json(
                    r#"{"data":{"id":"94x38z","url":"https://wallhaven.cc/w/94x38z",
                    "path":"https://w.wallhaven.cc/full/94/wallhaven-94x38z.jpg","purity":"sfw",
                    "dimension_x":3840,"dimension_y":2160,"file_size":100,"file_type":"image/jpeg",
                    "uploader":{"username":"alice","group":"User"}}}"#,
                )
            } else {
                Reply::status(404)
            }
        });
        let photo = provider(&server).photo(" 94x38z ").unwrap();
        assert_eq!(photo.author.as_deref(), Some("alice"));
        assert_eq!(
            photo.author_url.as_deref(),
            Some("https://wallhaven.cc/user/alice")
        );
    }

    #[test]
    fn photo_lookup_refuses_non_sfw_and_odd_ids() {
        let server = TestServer::start(|_| {
            Reply::json(r#"{"data":{"id":"x1","url":"u","path":"p","purity":"sketchy"}}"#)
        });
        assert!(matches!(
            provider(&server).photo("x1"),
            Err(ProviderError::Rejected(_))
        ));
        // Ids end up in a URL path and a file name, so anything odd is refused up front.
        for bad in ["", "../etc/passwd", "a/b", "a b", "a?x=1"] {
            assert!(
                matches!(provider(&server).photo(bad), Err(ProviderError::Invalid(_))),
                "{bad:?}"
            );
        }
        assert_eq!(
            server.requests().len(),
            1,
            "bad ids must not reach the network"
        );
    }

    // --- downloads ---------------------------------------------------------------------

    fn photo_at(server_url: &str, id: &str, path: &str) -> Photo {
        Photo {
            provider: ID,
            id: id.to_string(),
            page_url: "https://wallhaven.cc/w/x".into(),
            download_url: format!("{server_url}{path}"),
            thumb_url: None,
            width: 1,
            height: 1,
            file_size: None,
            mime: None,
            author: None,
            author_url: None,
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wallexpress-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn download_saves_a_finished_file_and_can_find_it_again() {
        let server = TestServer::start(|_| Reply::bytes(200, "image/jpeg", b"JPEGDATA".to_vec()));
        let dir = temp_dir("dl-ok");
        let p = provider(&server);
        let photo = photo_at(&server.url, "abc123", "/full/ab/wallhaven-abc123.jpg");

        let saved = p.download(&photo, &dir).unwrap();
        assert_eq!(saved.file_name().unwrap(), "wallhaven-abc123.jpg");
        assert_eq!(std::fs::read(&saved).unwrap(), b"JPEGDATA");
        // No half-finished files are left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(leftovers.is_empty());

        assert_eq!(
            crate::existing_download(&dir, "wallhaven", "abc123"),
            Some(saved)
        );
        assert_eq!(crate::existing_download(&dir, "wallhaven", "zzz999"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_refuses_what_it_should() {
        let dir = temp_dir("dl-refuse");

        // Not an image.
        let html = TestServer::start(|_| Reply::bytes(200, "text/html", b"<html>".to_vec()));
        let photo = photo_at(&html.url, "abc123", "/x");
        assert!(matches!(
            provider(&html).download(&photo, &dir),
            Err(ProviderError::Rejected(_))
        ));

        // Server errors.
        let gone = TestServer::start(|_| Reply::status(404));
        let photo = photo_at(&gone.url, "abc123", "/x");
        assert!(matches!(
            provider(&gone).download(&photo, &dir),
            Err(ProviderError::NotFound(_))
        ));

        // Redirects are not followed (they would sidestep the host check).
        let redirect = TestServer::start(|_| Reply::status(302));
        let photo = photo_at(&redirect.url, "abc123", "/x");
        assert!(provider(&redirect).download(&photo, &dir).is_err());

        // Unsafe ids never reach the network.
        let ok = TestServer::start(|_| Reply::bytes(200, "image/png", b"PNG".to_vec()));
        for bad in ["../evil", "a/b", ""] {
            let photo = photo_at(&ok.url, bad, "/x");
            assert!(matches!(
                provider(&ok).download(&photo, &dir),
                Err(ProviderError::Rejected(_))
            ));
        }
        assert!(ok.requests().is_empty());

        // The real configuration only accepts https and Wallhaven's own hosts.
        let real = Wallhaven::new();
        let wrong_host = photo_at("https://evil.example", "abc123", "/x.jpg");
        assert!(
            matches!(real.download(&wrong_host, &dir), Err(ProviderError::Rejected(m)) if m.contains("host"))
        );
        let plain_http = photo_at("http://w.wallhaven.cc", "abc123", "/x.jpg");
        assert!(
            matches!(real.download(&plain_http, &dir), Err(ProviderError::Rejected(m)) if m.contains("https"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_enforces_the_size_limit_and_cleans_up() {
        let server = TestServer::start(|_| Reply::bytes(200, "image/png", vec![0u8; 5000]));
        let dir = temp_dir("dl-big");
        let mut policy = provider(&server).download_policy();
        policy.max_bytes = 1000;
        let photo = photo_at(&server.url, "big1", "/x");

        let result = crate::http::download(&photo, &policy, &dir);
        assert!(
            matches!(result, Err(ProviderError::Rejected(_))),
            "{result:?}"
        );
        let files: Vec<_> = std::fs::read_dir(&dir)
            .map(|d| d.filter_map(|e| e.ok()).collect())
            .unwrap_or_default();
        assert!(files.is_empty(), "no partial file may remain: {files:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- thumbnails --------------------------------------------------------------------

    #[test]
    fn thumbnail_is_fetched_checked_and_capped() {
        let server = TestServer::start(|t| match t {
            "/t/ok.jpg" => Reply::bytes(200, "image/jpeg", b"THUMB".to_vec()),
            "/t/big.jpg" => Reply::bytes(200, "image/jpeg", vec![0u8; 5000]),
            "/t/page.html" => Reply::bytes(200, "text/html", b"<html>".to_vec()),
            _ => Reply::status(404),
        });
        let p = provider(&server);
        let with = |path: &str| {
            let mut photo = photo_at(&server.url, "abc123", "/x");
            photo.thumb_url = Some(format!("{}{path}", server.url));
            photo
        };

        assert_eq!(p.thumbnail(&with("/t/ok.jpg")).unwrap(), b"THUMB");
        assert!(matches!(
            p.thumbnail(&with("/t/page.html")),
            Err(ProviderError::Rejected(_))
        ));
        assert!(matches!(
            p.thumbnail(&with("/t/missing.jpg")),
            Err(ProviderError::NotFound(_))
        ));

        let mut policy = p.download_policy();
        policy.max_thumb_bytes = 1000;
        assert!(matches!(
            crate::http::thumbnail(&with("/t/big.jpg"), &policy),
            Err(ProviderError::Rejected(_))
        ));

        // No preview URL: nothing is requested.
        let before = server.requests().len();
        let none = photo_at(&server.url, "abc123", "/x");
        assert!(p.thumbnail(&none).is_err());
        assert_eq!(server.requests().len(), before);

        // The real configuration only takes previews from Wallhaven's thumbnail host.
        let real = Wallhaven::new();
        let mut evil = photo_at("https://evil.example", "abc123", "/x");
        evil.thumb_url = Some("https://evil.example/t.jpg".into());
        assert!(
            matches!(real.thumbnail(&evil), Err(ProviderError::Rejected(m)) if m.contains("host"))
        );
        let mut full_host = photo_at("https://w.wallhaven.cc", "abc123", "/x");
        full_host.thumb_url = Some("https://w.wallhaven.cc/full/x.jpg".into());
        assert!(
            real.thumbnail(&full_host).is_err(),
            "full-size host is not a thumbnail host"
        );
    }
}
