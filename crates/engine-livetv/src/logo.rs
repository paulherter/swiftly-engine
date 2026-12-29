//! Channel logos: the logo of a channel is only an address in the playlist, so it is fetched once,
//! checked and kept in a cache folder. The address goes through the same guard as a stream
//! address (`guard::check_stream_url`: a LAN host only when it is the tuner's own host or the admin
//! allowed it), no redirect is followed, the answer is capped and must be a real picture.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::guard::{check_stream_url, client, parse_tuner_source, with_login};
use crate::store::{Channel, Tuner};

/// Largest logo kept.
pub const MAX_LOGO_BYTES: usize = 2 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// A cached logo.
#[derive(Debug, Clone)]
pub struct LogoFile {
    pub path: PathBuf,
    pub content_type: &'static str,
    pub tag: String,
}

/// The cache tag of a logo address: the picture under it is fetched once, so the tag follows the address.
pub fn tag_for(url: &str) -> String {
    blake3::hash(url.trim().as_bytes()).to_hex()[..16].to_owned()
}

/// A channel without a playlist logo takes the `<icon src>` of its guide channel (Jellyfin does the
/// same: the playlist wins, the guide fills the gap). Only the address is filled here; the picture
/// is fetched later through the same guarded cache.
pub fn fill_from_guide(channels: &mut [Channel], guide: &[crate::xmltv::XmlChannel]) {
    let icons: HashMap<&str, &str> = guide
        .iter()
        .filter_map(|g| Some((g.id.as_str(), g.icon.as_deref()?.trim())))
        .filter(|(_, i)| !i.is_empty())
        .collect();
    if icons.is_empty() {
        return;
    }
    for c in channels {
        if c.logo.as_deref().is_none_or(|l| l.trim().is_empty())
            && let Some(i) = c.guide_id.as_deref().and_then(|g| icons.get(g))
        {
            c.logo = Some((*i).to_owned());
        }
    }
}

/// Does the channel carry a logo address that could be fetched at all?
pub fn has_logo(c: &Channel) -> bool {
    c.logo
        .as_deref()
        .is_some_and(|l| engine_requests::net::check_fetch_url(l.trim()).is_ok())
}

/// The picture type by its first bytes. SVG (script carrier) and unknown data give `None`.
fn sniff(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(("png", "image/png"))
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some(("gif", "image/gif"))
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

fn content_type_for(ext: &str) -> Option<&'static str> {
    match ext {
        "jpg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The cache folder of logos. Cheap to clone.
#[derive(Debug, Clone)]
pub struct LogoCache {
    dir: PathBuf,
    /// Tags whose fetch failed lately, with how long they rest.
    failed: Arc<Mutex<HashMap<String, (Instant, Duration)>>>,
    /// A guide page asks for every logo at once; Wikimedia answers 429 to the later ones of such a
    /// burst, so only a few fetches run at a time.
    fetching: Arc<tokio::sync::Semaphore>,
}

const RETRY_AFTER: Duration = Duration::from_secs(600);
/// After "too many requests" or "busy" the host is asked again soon, not after ten minutes.
const RETRY_AFTER_BUSY: Duration = Duration::from_secs(60);
const PARALLEL_FETCHES: usize = 2;
/// Each further failure of the same logo doubles its rest, up to this.
const MAX_REST: Duration = Duration::from_secs(6 * 3600);

impl LogoCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            failed: Arc::default(),
            fetching: Arc::new(tokio::sync::Semaphore::new(PARALLEL_FETCHES)),
        }
    }

    fn resting(&self, tag: &str) -> bool {
        self.failed
            .lock()
            .is_ok_and(|m| m.get(tag).is_some_and(|(at, rest)| at.elapsed() < *rest))
    }

    fn stem(&self, tag: &str) -> PathBuf {
        self.dir.join(tag)
    }

    /// The cached file of a tag, when there is one.
    pub fn cached(&self, tag: &str) -> Option<LogoFile> {
        for ext in ["jpg", "png", "gif", "webp"] {
            let path = self.dir.join(format!("{tag}.{ext}"));
            if path.is_file() {
                return Some(LogoFile {
                    content_type: content_type_for(ext)?,
                    path,
                    tag: tag.to_owned(),
                });
            }
        }
        None
    }

    /// The logo of a channel: from the cache, else fetched, checked and stored.
    pub async fn get(&self, channel: &Channel, tuner: &Tuner) -> Result<LogoFile, String> {
        let url = channel.logo.as_deref().ok_or("the channel has no logo")?;
        let tag = tag_for(url);
        if let Some(f) = self.cached(&tag) {
            return Ok(f);
        }
        if self.resting(&tag) {
            return Err("the logo could not be fetched a moment ago".into());
        }
        let _permit = self
            .fetching
            .acquire()
            .await
            .map_err(|_| "the logo cache is closed".to_owned())?;
        // Another request may have fetched or failed it while this one waited.
        if let Some(f) = self.cached(&tag) {
            return Ok(f);
        }
        if self.resting(&tag) {
            return Err("the logo could not be fetched a moment ago".into());
        }
        let got = match fetch(url.trim(), tuner).await {
            Ok(b) => sniff(&b)
                .map(|k| (b, k))
                .ok_or(("the logo is not a picture".to_owned(), RETRY_AFTER)),
            Err(e) => Err(e),
        };
        let (bytes, (ext, content_type)) = match got {
            Ok(v) => v,
            Err((e, rest)) => {
                if let Ok(mut m) = self.failed.lock() {
                    if m.len() > 2000 {
                        m.clear();
                    }
                    let rest = m
                        .get(&tag)
                        .map_or(rest, |(_, before)| (*before * 2).max(rest))
                        .min(MAX_REST);
                    m.insert(tag, (Instant::now(), rest));
                }
                return Err(e);
            }
        };
        let path = self.dir.join(format!("{tag}.{ext}"));
        write_atomic(&self.dir, &self.stem(&tag), &path, &bytes)?;
        Ok(LogoFile {
            path,
            content_type,
            tag,
        })
    }
}

fn write_atomic(dir: &Path, stem: &Path, path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|_| "cannot create the logo folder".to_owned())?;
    let tmp = stem.with_extension("part");
    std::fs::write(&tmp, bytes).map_err(|_| "cannot store the logo".to_owned())?;
    std::fs::rename(&tmp, path).map_err(|_| {
        let _ = std::fs::remove_file(&tmp);
        "cannot store the logo".to_owned()
    })
}

/// The logo's bytes, or why not and how long to rest before asking again.
async fn fetch(text: &str, tuner: &Tuner) -> Result<Vec<u8>, (String, Duration)> {
    let long = |e: String| (e, RETRY_AFTER);
    let src = parse_tuner_source(&tuner.source).map_err(long)?;
    let (url, reach) = check_stream_url(text, &src, tuner.reach()).map_err(long)?;
    let c = client(reach, Some(FETCH_TIMEOUT)).map_err(long)?;
    let request = c.get(with_login(&url, &src));
    let mut r = request.send().await.map_err(|e| {
        (
            format!("not reachable: {}", e.without_url()),
            RETRY_AFTER_BUSY,
        )
    })?;
    let status = r.status();
    if !status.is_success() {
        let busy = status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status == reqwest::StatusCode::SERVICE_UNAVAILABLE;
        let rest = if busy { RETRY_AFTER_BUSY } else { RETRY_AFTER };
        return Err((format!("the server answered {}", status.as_u16()), rest));
    }
    let is_image = r
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().to_ascii_lowercase().starts_with("image/"));
    if !is_image {
        return Err(long("the answer is not an image".into()));
    }
    if r.content_length()
        .is_some_and(|n| n > MAX_LOGO_BYTES as u64)
    {
        return Err(long("the logo is too large".into()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|e| {
        (
            format!("download failed: {}", e.without_url()),
            RETRY_AFTER_BUSY,
        )
    })? {
        if body.len() + chunk.len() > MAX_LOGO_BYTES {
            return Err(long("the logo is too large".into()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_follow_the_address() {
        assert_eq!(tag_for("http://a/x.png"), tag_for(" http://a/x.png "));
        assert_ne!(tag_for("http://a/x.png"), tag_for("http://a/y.png"));
        assert_eq!(tag_for("http://a/x.png").len(), 16);
    }

    #[test]
    fn only_pictures_pass() {
        assert!(sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").is_none());
        assert!(sniff(b"<html>").is_none());
        assert_eq!(
            sniff(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
                .unwrap()
                .0,
            "png"
        );
    }
}
