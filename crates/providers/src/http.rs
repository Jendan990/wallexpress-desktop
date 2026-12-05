//! The shared HTTP plumbing: JSON requests and the careful image downloader.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use ureq::http::Uri;

use crate::{DownloadPolicy, Photo, ProviderError};

fn builder() -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::Agent::config_builder()
        .user_agent(concat!("wallexpress/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(Duration::from_secs(60)))
        // We look at the status ourselves, to give good messages (429, 401, ...).
        .http_status_as_error(false)
}

/// For API calls (JSON). Follows redirects like a normal client.
pub(crate) fn api_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(builder().build())
}

/// For image downloads. Never follows redirects: the host allow-list is checked on the URL
/// we were given, and a redirect would sidestep it.
fn download_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(builder().max_redirects(0).build())
}

fn check_status(provider: &'static str, url: &str, status: u16) -> Result<(), ProviderError> {
    match status {
        200..=299 => Ok(()),
        401 | 403 => Err(ProviderError::Unauthorized { provider, status }),
        404 => Err(ProviderError::NotFound(url.to_string())),
        429 => Err(ProviderError::RateLimited { provider }),
        _ => Err(ProviderError::Status { provider, status }),
    }
}

pub(crate) fn get_json<T: DeserializeOwned>(
    agent: &ureq::Agent,
    provider: &'static str,
    url: &str,
    params: &[(&str, String)],
) -> Result<T, ProviderError> {
    let mut request = agent.get(url);
    for (key, value) in params {
        request = request.query(key, value);
    }
    let mut response = request.call()?;
    check_status(provider, url, response.status().as_u16())?;
    response
        .body_mut()
        .read_json::<T>()
        .map_err(|e| ProviderError::BadResponse {
            provider,
            message: e.to_string(),
        })
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn extension_for(mime: &str) -> Option<&'static str> {
    match mime {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/tiff" => Some("tiff"),
        _ => None,
    }
}

/// An already-downloaded copy of this photo in `dir`, if any (`<provider>-<id>.<ext>`).
pub fn existing(dir: &Path, provider: &str, id: &str) -> Option<PathBuf> {
    let prefix = format!("{provider}-{id}.");
    fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&prefix))
        })
}

/// The URL checks every network fetch goes through: https only (unless the policy allows
/// http, for tests), and the host must be on the allow-list.
fn check_url(url: &str, hosts: &[String], allow_http: bool) -> Result<(), ProviderError> {
    let uri: Uri = url
        .parse()
        .map_err(|_| ProviderError::Rejected(format!("bad URL '{url}'")))?;
    match uri.scheme_str() {
        Some("https") => {}
        Some("http") if allow_http => {}
        other => {
            return Err(ProviderError::Rejected(format!(
                "only https downloads are allowed (got {})",
                other.unwrap_or("no scheme")
            )))
        }
    }
    let host = uri.host().unwrap_or_default();
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
        return Err(ProviderError::Rejected(format!(
            "unexpected image host '{host}'"
        )));
    }
    Ok(())
}

/// Fetch a small preview image into memory. Same distrust as `download`: allow-listed host,
/// no redirects, must be an image, and a hard size cap. The caller decodes it, so a hostile
/// file can at worst fail to decode.
pub(crate) fn thumbnail(photo: &Photo, policy: &DownloadPolicy) -> Result<Vec<u8>, ProviderError> {
    let url = photo
        .thumb_url
        .as_deref()
        .ok_or_else(|| ProviderError::Rejected("this wallpaper has no preview".to_string()))?;
    check_url(url, &policy.thumb_hosts, policy.allow_http)?;

    let mut response = download_agent().get(url).call()?;
    check_status(photo.provider, url, response.status().as_u16())?;

    let mime = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if extension_for(&mime).is_none() {
        return Err(ProviderError::Rejected(format!(
            "not an image (content type '{mime}')"
        )));
    }

    response
        .body_mut()
        .with_config()
        .limit(policy.max_thumb_bytes)
        .read_to_vec()
        .map_err(|e| ProviderError::Rejected(format!("preview failed or too large: {e}")))
}

/// Download `photo` into `dir` as `<provider>-<id>.<ext>` and return the path.
///
/// Everything that came from the network is treated as untrusted:
/// the id must be file-name safe, the host must be on the allow-list, the content type must
/// be an image, the size is capped, and the file only appears under its final name once it
/// is complete.
pub(crate) fn download(
    photo: &Photo,
    policy: &DownloadPolicy,
    dir: &Path,
) -> Result<PathBuf, ProviderError> {
    if !valid_id(&photo.id) {
        return Err(ProviderError::Rejected(format!(
            "unsafe wallpaper id '{}'",
            photo.id
        )));
    }

    check_url(&photo.download_url, &policy.hosts, policy.allow_http)?;

    fs::create_dir_all(dir)?;

    let mut response = download_agent().get(&photo.download_url).call()?;
    check_status(
        photo.provider,
        &photo.download_url,
        response.status().as_u16(),
    )?;

    let mime = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let ext = extension_for(&mime)
        .ok_or_else(|| ProviderError::Rejected(format!("not an image (content type '{mime}')")))?;

    let announced = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if announced.is_some_and(|n| n > policy.max_bytes) {
        return Err(ProviderError::Rejected(format!(
            "file is larger than the {} MB limit",
            policy.max_bytes / (1024 * 1024)
        )));
    }

    let name = format!("{}-{}.{}", photo.provider, photo.id, ext);
    let final_path = dir.join(&name);
    let part_path = dir.join(format!(".{name}.part"));

    let result = (|| -> Result<(), ProviderError> {
        // The limit also covers servers that don't announce a length.
        let mut reader = response
            .body_mut()
            .with_config()
            .limit(policy.max_bytes)
            .reader();
        let mut file = File::create(&part_path)?;
        io::copy(&mut reader, &mut file).map_err(|e| {
            ProviderError::Rejected(format!("download failed or file too large: {e}"))
        })?;
        file.sync_all()?;
        Ok(())
    })();

    match result {
        Ok(()) => {
            fs::rename(&part_path, &final_path)?;
            Ok(final_path)
        }
        Err(e) => {
            let _ = fs::remove_file(&part_path);
            Err(e)
        }
    }
}
