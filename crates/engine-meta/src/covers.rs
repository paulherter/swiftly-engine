//! Front covers of MusicBrainz releases for the browser. The page never loads a picture from the
//! cover archive itself (its content security policy keeps outside hosts out): the engine fetches
//! it by id, keeps it on disk and serves it from its own address.
//!
//! The caller gives a kind and an id, never an address. The only host asked is
//! `coverartarchive.org`; its redirect goes on only to `coverartarchive.org` or `*.archive.org`
//! over https (no port, no user info), at most [`MAX_HOPS`] times.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use engine_domain::music_requests::{CoverFut, CoverImage, CoverSource};
use engine_domain::{EngineError, Result};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};
use tokio::sync::Semaphore;

use crate::musicbrainz::{CAA_HOST, is_uuid};

/// Redirects followed for one cover.
const MAX_HOPS: usize = 4;
/// Largest picture taken.
const MAX_COVER_BYTES: usize = 3 * 1024 * 1024;
/// All covers on disk together; the oldest go first.
pub const CACHE_CAP_BYTES: u64 = 256 * 1024 * 1024;
/// A found cover is kept this long; "no cover" for a shorter time.
const HIT_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const MISS_TTL: Duration = Duration::from_secs(24 * 3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Pictures fetched from the archive at the same time.
const PARALLEL: usize = 4;

/// An address the covers may come from: https, no port, no user info, and only the cover archive
/// itself or a host below `archive.org` (where it stores the files).
pub fn host_allowed(u: &Url) -> bool {
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return false;
    }
    match u.host_str() {
        Some(h) => h == CAA_HOST || h == "archive.org" || h.ends_with(".archive.org"),
        None => false,
    }
}

/// The picture kind from its first bytes; anything else (an SVG, a page) is no cover.
pub(crate) fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

pub struct MusicCovers<T> {
    transport: T,
    dir: PathBuf,
    gate: Semaphore,
}

impl<T: HttpTransport> MusicCovers<T> {
    pub fn new(transport: T, dir: PathBuf) -> Self {
        MusicCovers {
            transport,
            dir,
            gate: Semaphore::new(PARALLEL),
        }
    }

    fn external() -> EngineError {
        EngineError::External {
            provider: "coverartarchive".into(),
        }
    }

    fn age(path: &Path) -> Option<Duration> {
        let m = std::fs::metadata(path).ok()?.modified().ok()?;
        Some(SystemTime::now().duration_since(m).unwrap_or_default())
    }

    /// The cover for `key` from disk: `Some(Some(_))` a hit, `Some(None)` a known "no cover".
    fn on_disk(&self, key: &str) -> Option<Option<CoverImage>> {
        let img = self.dir.join(format!("{key}.img"));
        if Self::age(&img).is_some_and(|a| a < HIT_TTL)
            && let Ok(bytes) = std::fs::read(&img)
            && let Some(content_type) = sniff(&bytes)
        {
            return Some(Some(CoverImage {
                bytes,
                content_type,
            }));
        }
        if Self::age(&self.dir.join(format!("{key}.none"))).is_some_and(|a| a < MISS_TTL) {
            return Some(None);
        }
        None
    }

    /// Writes a hit or a miss marker; runs on the blocking pool (the prune scans the folder).
    fn store(dir: &Path, key: &str, bytes: Option<&[u8]>) {
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let (name, data) = match bytes {
            Some(b) => (format!("{key}.img"), b),
            None => (format!("{key}.none"), &[][..]),
        };
        let tmp = dir.join(format!("{name}.tmp"));
        if std::fs::write(&tmp, data).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(&name));
        }
        let _ = std::fs::remove_file(&tmp);
        Self::prune(dir);
    }

    /// Keeps the folder under the cap: oldest files first.
    fn prune(dir: &Path) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = rd
            .filter_map(|e| {
                let e = e.ok()?;
                let m = e.metadata().ok()?;
                m.is_file().then(|| {
                    (
                        m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        m.len(),
                        e.path(),
                    )
                })
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        if total <= CACHE_CAP_BYTES {
            return;
        }
        files.sort();
        for (_, len, path) in files {
            if total <= CACHE_CAP_BYTES / 10 * 9 {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
    }

    async fn fetch(
        &self,
        release_group: bool,
        mbid: &str,
        size: u16,
    ) -> Result<Option<CoverImage>> {
        let kind = if release_group {
            "release-group"
        } else {
            "release"
        };
        let mut url = Url::parse(&format!("https://{CAA_HOST}/{kind}/{mbid}/front-{size}"))
            .map_err(|_| Self::external())?;
        for _ in 0..=MAX_HOPS {
            if !host_allowed(&url) {
                return Err(Self::external());
            }
            let mut req = HttpRequest::new(Method::Get, url.clone());
            req.set_header(
                "User-Agent",
                concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION")),
            );
            req.set_header("Accept", "image/*");
            req.timeout = Some(FETCH_TIMEOUT);
            let resp = self
                .transport
                .send(req)
                .await
                .map_err(|_| Self::external())?;
            match resp.status {
                200 => {
                    if resp.body.len() > MAX_COVER_BYTES {
                        return Err(Self::external());
                    }
                    let content_type = sniff(&resp.body).ok_or_else(Self::external)?;
                    return Ok(Some(CoverImage {
                        bytes: resp.body,
                        content_type,
                    }));
                }
                404 | 410 => return Ok(None),
                301 | 302 | 303 | 307 | 308 => {
                    let next = resp
                        .header("location")
                        .and_then(|l| url.join(l.trim()).ok())
                        .ok_or_else(Self::external)?;
                    url = next;
                }
                _ => return Err(Self::external()),
            }
        }
        Err(Self::external())
    }

    pub async fn cover(
        &self,
        release_group: bool,
        mbid: &str,
        size: u16,
    ) -> Result<Option<CoverImage>> {
        if !is_uuid(mbid) {
            return Err(EngineError::invalid("mbid", "not an id"));
        }
        let mbid = mbid.to_ascii_lowercase();
        let size = if size == 500 { 500 } else { 250 };
        let key = format!("{}-{mbid}-{size}", if release_group { "rg" } else { "r" });
        if let Some(hit) = self.on_disk(&key) {
            return Ok(hit);
        }
        let _slot = self.gate.acquire().await.map_err(|_| Self::external())?;
        // Another request may have fetched it while this one waited.
        if let Some(hit) = self.on_disk(&key) {
            return Ok(hit);
        }
        let found = self.fetch(release_group, &mbid, size).await?;
        let dir = self.dir.clone();
        let found = tokio::task::spawn_blocking(move || {
            Self::store(&dir, &key, found.as_ref().map(|c| c.bytes.as_slice()));
            found
        })
        .await
        .map_err(|_| Self::external())?;
        Ok(found)
    }
}

impl<T: HttpTransport + 'static> CoverSource for MusicCovers<T> {
    fn cover(&self, release_group: bool, mbid: String, size: u16) -> CoverFut<'_> {
        Box::pin(async move { MusicCovers::cover(self, release_group, &mbid, size).await })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use swiftly_net::{HttpResponse, MockTransport};

    use super::*;

    #[derive(Clone)]
    struct Shared(Arc<MockTransport>);
    impl HttpTransport for Shared {
        async fn send(
            &self,
            r: HttpRequest,
        ) -> std::result::Result<HttpResponse, swiftly_net::ErrorKind> {
            self.0.send(r).await
        }
    }

    const ID: &str = "bbbbbbbb-2222-3333-4444-555555555555";
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    fn redirect(to: &str) -> HttpResponse {
        let mut r = HttpResponse::new(307, "");
        r.headers.push(("Location".into(), to.into()));
        r
    }

    fn covers(m: &Arc<MockTransport>, dir: &Path) -> MusicCovers<Shared> {
        MusicCovers::new(Shared(Arc::clone(m)), dir.to_path_buf())
    }

    #[tokio::test]
    async fn a_cover_follows_the_archive_redirect_and_is_then_served_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(
            MockTransport::new()
                .route_response(
                    &format!("/release-group/{ID}/front-250"),
                    redirect("https://ia800000.us.archive.org/1/items/x/cover.jpg"),
                )
                .route_response("/1/items/x/cover.jpg", HttpResponse::new(200, JPEG)),
        );
        let c = covers(&m, tmp.path());
        let got = c
            .cover(true, &ID.to_uppercase(), 250)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.content_type, got.bytes.as_slice()),
            ("image/jpeg", JPEG)
        );
        assert_eq!(m.requests().len(), 2);
        // The second ask comes from disk, also from a new instance (restart).
        assert!(c.cover(true, ID, 250).await.unwrap().is_some());
        assert!(
            covers(&m, tmp.path())
                .cover(true, ID, 250)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(m.requests().len(), 2);
    }

    #[tokio::test]
    async fn a_redirect_to_another_host_is_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        for to in [
            "https://evil.example/x.jpg",
            "https://notarchive.org/x.jpg",
            "http://ia800000.us.archive.org/x.jpg",
            "https://ia800000.us.archive.org:8443/x.jpg",
            "https://u:p@ia800000.us.archive.org/x.jpg",
            "https://archive.org.evil.example/x.jpg",
        ] {
            let m = Arc::new(
                MockTransport::new()
                    .route_response(&format!("/release/{ID}/front-250"), redirect(to)),
            );
            assert!(
                covers(&m, tmp.path()).cover(false, ID, 250).await.is_err(),
                "{to}"
            );
            assert_eq!(m.requests().len(), 1, "{to}");
        }
    }

    #[tokio::test]
    async fn only_ids_no_cover_is_remembered_and_only_pictures_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let m = Arc::new(MockTransport::new().route(
            &format!("/release-group/{ID}/front-250"),
            404,
            "",
        ));
        let c = covers(&m, tmp.path());
        assert!(c.cover(true, "https://evil.example/x", 250).await.is_err());
        assert!(c.cover(true, "../../etc/passwd", 250).await.is_err());
        assert!(m.requests().is_empty());
        assert!(c.cover(true, ID, 250).await.unwrap().is_none());
        assert!(c.cover(true, ID, 250).await.unwrap().is_none());
        assert_eq!(m.requests().len(), 1);
        // An SVG or a page is no cover.
        let m = Arc::new(MockTransport::new().route(
            &format!("/release/{ID}/front-500"),
            200,
            "<svg onload=alert(1)/>",
        ));
        assert!(covers(&m, tmp.path()).cover(false, ID, 500).await.is_err());
    }

    #[test]
    fn the_folder_stays_under_its_cap() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path()).unwrap();
        for i in 0..3 {
            let f = std::fs::File::create(tmp.path().join(format!("f{i}.img"))).unwrap();
            f.set_len(CACHE_CAP_BYTES / 2).unwrap();
        }
        MusicCovers::<Shared>::prune(tmp.path());
        let left: u64 = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(left <= CACHE_CAP_BYTES);
    }
}
