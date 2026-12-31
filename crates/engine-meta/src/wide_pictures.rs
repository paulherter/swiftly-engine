//! The wide picture of an artist, from the Lidarr the admin connected. Only Lidarr's own origin is asked
//! ([`engine_requests::net`]: no redirects, capped answers) and the picture is kept on disk; an artist's page
//! shows it when it comes and never waits for it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use engine_domain::music_requests::{ArtistWideSource, CoverFut, CoverImage};
use engine_domain::{EngineError, Result};
use engine_requests::MusicRequests;
use tokio::sync::Semaphore;

use crate::covers::sniff;
use crate::musicbrainz::is_uuid;

/// Largest picture taken. The ones Lidarr keeps are 1920 wide and seldom over 2 MB.
pub const MAX_WIDE_BYTES: usize = 4 * 1024 * 1024;
const HIT_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// Short: an artist who was just asked for is in Lidarr a moment later.
const MISS_TTL: Duration = Duration::from_secs(10 * 60);
/// Most files kept; the oldest go first.
const KEEP_FILES: usize = 200;
const PARALLEL: usize = 2;

pub struct WidePictures {
    music: MusicRequests,
    dir: PathBuf,
    gate: Semaphore,
}

fn away() -> EngineError {
    EngineError::External {
        provider: "lidarr".into(),
    }
}

fn age(path: &Path) -> Option<Duration> {
    let m = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(m).unwrap_or_default())
}

/// The picture on disk, if it is not older than `ttl`.
fn kept(dir: &Path, key: &str, ttl: Duration) -> Option<CoverImage> {
    let img = dir.join(format!("{key}.img"));
    if age(&img)? >= ttl {
        return None;
    }
    let bytes = std::fs::read(&img).ok()?;
    let content_type = sniff(&bytes)?;
    Some(CoverImage {
        bytes,
        content_type,
    })
}

/// `Some(None)`: known to have none.
fn on_disk(dir: &Path, key: &str) -> Option<Option<CoverImage>> {
    if age(&dir.join(format!("{key}.none"))).is_some_and(|a| a < MISS_TTL) {
        return Some(None);
    }
    kept(dir, key, HIT_TTL).map(Some)
}

/// Keeps a picture, or that there is none, and says what may be shown. Bytes that are no picture, or one too large to draw, are none.
fn store(dir: &Path, key: &str, bytes: Option<Vec<u8>>) -> Option<CoverImage> {
    let none = dir.join(format!("{key}.none"));
    let img = dir.join(format!("{key}.img"));
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{key}.{}.tmp",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let found = bytes.and_then(|bytes| {
        let content_type = sniff(&bytes).filter(|_| bytes.len() <= MAX_WIDE_BYTES)?;
        std::fs::create_dir_all(dir).ok()?;
        std::fs::write(&tmp, &bytes).ok()?;
        engine_images::dimensions(&tmp).ok()?;
        std::fs::rename(&tmp, &img).ok()?;
        let _ = std::fs::remove_file(&none);
        Some(CoverImage {
            bytes,
            content_type,
        })
    });
    if found.is_none() {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&img);
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(&none, []);
    }
    prune(dir);
    found
}

fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(|e| {
            let e = e.ok()?;
            let m = e.metadata().ok()?;
            m.is_file()
                .then(|| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), e.path()))
        })
        .collect();
    files.sort();
    let extra = files.len().saturating_sub(KEEP_FILES);
    for (_, p) in files.into_iter().take(extra) {
        let _ = std::fs::remove_file(p);
    }
}

impl WidePictures {
    pub fn new(music: MusicRequests, dir: PathBuf) -> Self {
        WidePictures {
            music,
            dir,
            gate: Semaphore::new(PARALLEL),
        }
    }

    /// Runs on the blocking pool.
    async fn there<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Path) -> T + Send + 'static,
    ) -> Result<T> {
        let dir = self.dir.clone();
        tokio::task::spawn_blocking(move || f(&dir))
            .await
            .map_err(|_| away())
    }

    async fn wide(&self, mbid: &str) -> Result<Option<CoverImage>> {
        if !is_uuid(mbid) {
            return Err(EngineError::invalid("mbid", "not an id"));
        }
        let key = mbid.to_ascii_lowercase();
        // Without a Lidarr nothing of it is shown any more, not even what is kept.
        let music = self.music.clone();
        let live = tokio::task::spawn_blocking(move || music.lidarr_live());
        if !live.await.map_err(|_| away())? {
            return Ok(None);
        }
        let look = |key: String| self.there(move |d| on_disk(d, &key));
        if let Some(hit) = look(key.clone()).await? {
            return Ok(hit);
        }
        let _slot = self.gate.acquire().await.map_err(|_| away())?;
        // Another page may have fetched it while this one waited.
        if let Some(hit) = look(key.clone()).await? {
            return Ok(hit);
        }
        match self.music.artist_wide(&key).await {
            Ok(bytes) => self.there(move |d| store(d, &key, bytes)).await,
            // It does not answer: the old picture is better than none.
            Err(e) => match self.there(move |d| kept(d, &key, Duration::MAX)).await? {
                Some(old) => Ok(Some(old)),
                None => Err(e),
            },
        }
    }
}

impl ArtistWideSource for WidePictures {
    fn wide(&self, mbid: String) -> CoverFut<'_> {
        Box::pin(async move { WidePictures::wide(self, &mbid).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHO: &str = "a74b1b7f-71a5-4011-9441-d0b5e4122711";

    fn picture(w: u32, h: u32) -> Vec<u8> {
        let mut b = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(w, h)
            .write_to(&mut b, image::ImageFormat::Png)
            .unwrap();
        b.into_inner()
    }

    #[test]
    fn a_picture_is_kept_and_what_is_none_is_none_for_a_while() {
        let d = tempfile::tempdir().unwrap();
        assert!(on_disk(d.path(), WHO).is_none());
        assert_eq!(store(d.path(), WHO, None), None);
        assert_eq!(on_disk(d.path(), WHO), Some(None));
        // The artist came to Lidarr.
        let b = picture(16, 9);
        assert_eq!(
            store(d.path(), WHO, Some(b.clone())).unwrap().content_type,
            "image/png"
        );
        assert_eq!(on_disk(d.path(), WHO).unwrap().unwrap().bytes, b);
        // And went again.
        assert_eq!(store(d.path(), WHO, None), None);
        assert_eq!(on_disk(d.path(), WHO), Some(None));
    }

    #[test]
    fn only_pictures_of_a_sane_size_are_taken() {
        let d = tempfile::tempdir().unwrap();
        let mut long = picture(16, 9);
        long.resize(MAX_WIDE_BYTES + 1, 0);
        // A header that says more pixels than a browser should draw.
        let huge = b"GIF89a\xFF\xFF\xFF\xFF\0\0\0;".to_vec();
        for bad in [
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            b"<html>sign in</html>".to_vec(),
            Vec::new(),
            long,
            huge,
        ] {
            assert_eq!(store(d.path(), WHO, Some(bad)), None);
            assert_eq!(on_disk(d.path(), WHO), Some(None));
        }
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [format!("{WHO}.none")]);
    }
}
