//! Offline copies of music tracks (MU-7): a track re-encoded to mp3, AAC, Opus or FLAC at a
//! chosen rate, written once into the cache and served like a file (Range, `Content-Length`,
//! `ETag`), so Swiftly Music can download it with progress and resume. Tags and the cover stay in
//! the copy (`engine_ffmpeg::audio::transcode_copy`).
//!
//! The copies live in `<cache>/optimized/audio/<file id>/<codec>-<kbps>.<ext>` and count against
//! the storage cap of the optimized versions (OPT-1), oldest use first; no setting of their own.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_domain::{EngineError, Id, OptimizedState, Result};
use engine_ffmpeg::audio::{self, CopyTarget, Quality};

use crate::optimized::cap_bytes;
use crate::play::{StreamOutcome, StreamPlan};
use crate::range::{RangeResult, parse_range};
use crate::settings::Key;
use crate::{Core, Session};

/// What the route does with a copy.
#[derive(Debug)]
pub enum AudioCopy {
    /// A finished copy on disk.
    Ready(PathBuf),
    /// Another request is writing this copy right now; `part` is the growing file.
    Building { part: PathBuf, done: PathBuf },
    /// No cache dir, or the copy would not fit the storage cap: stream without caching.
    Uncached,
    /// Too many sound conversions run: ask again a little later.
    Busy,
}

/// How long a build goes on after the last client left: a player that seeks closes its connection
/// and opens the next one at once.
const LEFT_GRACE: Duration = Duration::from_secs(5);

/// One copy somebody waits for.
#[derive(Default)]
struct Wanted {
    /// Requests that wait for the copy or read it while it grows.
    clients: usize,
    /// The running build: setting the flag ends it.
    build: Option<Arc<AtomicBool>>,
    /// When the running build started.
    began: Option<Instant>,
    /// How the last build went (`true`: the copy is there).
    ended: Option<bool>,
}

/// Where the build of a copy is, for a client that waits for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Build {
    /// Not started (yet).
    None,
    /// Running for this long.
    Running(Duration),
    Done,
    /// ffmpeg failed or was ended: what was written so far is not a whole song.
    Failed,
}

/// The paths of a copy and what it will weigh.
#[derive(Debug, Clone)]
pub struct CopyPlan {
    /// The file that grows while the copy is made.
    pub part: PathBuf,
    pub done: PathBuf,
    /// About how many bytes the finished copy has ([`estimate_bytes`]).
    pub expect: u64,
}

/// A copy that is finished this soon after its start is sent whole, with its length and ranges.
pub const WHOLE_WAIT: Duration = Duration::from_secs(5);
/// How fast a build is can be told after this long.
const LOOK_AFTER: Duration = Duration::from_millis(500);
/// Enough to play: the header of every target and the first sound.
const PLAYABLE: u64 = 32 * 1024;

/// Send the growing file now? `ran`: how long the build runs, `written`: what is there of about
/// `expect` bytes. A song that is nearly done is worth the short wait, a long one is not.
pub fn send_growing(ran: Duration, written: u64, expect: u64) -> bool {
    if written < PLAYABLE || ran < LOOK_AFTER {
        return false;
    }
    let whole = ran.as_secs_f64() * expect as f64 / written as f64;
    ran >= WHOLE_WAIT || whole > WHOLE_WAIT.as_secs_f64()
}

/// In-flight builds, by final path (a second request for the same copy joins the first), and the
/// clients that wait for them. A build whose clients are all gone is ended.
pub struct Builds {
    wanted: Mutex<HashMap<PathBuf, Wanted>>,
    grace: Duration,
    /// How long a build runs that began then; tests pass a fake.
    ran: Box<dyn Fn(Instant) -> Duration + Send + Sync>,
}

impl Default for Builds {
    fn default() -> Self {
        Builds {
            wanted: Mutex::default(),
            grace: LEFT_GRACE,
            ran: Box::new(|began| began.elapsed()),
        }
    }
}

/// A client of a copy, from its request to the last byte it reads. Dropping it says it is gone.
pub struct CopyClient {
    builds: Arc<Builds>,
    path: PathBuf,
}

/// What [`Builds::start`] found.
enum Start {
    /// This call writes the copy; the flag ends it.
    Go(Arc<AtomicBool>),
    /// Another request writes it.
    Joined,
    /// The build is just being ended, or nobody waits any more.
    Later,
}

impl Builds {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Wanted>> {
        self.wanted.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn client(self: &Arc<Self>, p: &Path) -> CopyClient {
        self.map().entry(p.to_path_buf()).or_default().clients += 1;
        CopyClient {
            builds: Arc::clone(self),
            path: p.to_path_buf(),
        }
    }

    fn start(&self, p: &Path) -> Start {
        let mut m = self.map();
        let Some(w) = m.get_mut(p).filter(|w| w.clients > 0) else {
            return Start::Later;
        };
        match &w.build {
            Some(stop) if stop.load(Ordering::SeqCst) => Start::Later,
            Some(_) => Start::Joined,
            None => {
                let stop = Arc::new(AtomicBool::new(false));
                w.build = Some(Arc::clone(&stop));
                w.began = Some(Instant::now());
                w.ended = None;
                Start::Go(stop)
            }
        }
    }

    fn finish(&self, p: &Path, made: bool) {
        let mut m = self.map();
        if let Some(w) = m.get_mut(p) {
            w.build = None;
            w.ended = Some(made);
            if w.clients == 0 {
                m.remove(p);
            }
        }
    }

    fn joined(&self, p: &Path) -> bool {
        self.map()
            .get(p)
            .and_then(|w| w.build.as_ref())
            .is_some_and(|stop| !stop.load(Ordering::SeqCst))
    }
}

impl CopyClient {
    /// Where the build of the copy is.
    pub fn build(&self) -> Build {
        let m = self.builds.map();
        match m.get(&self.path) {
            Some(w) if w.build.is_some() => {
                Build::Running(w.began.map_or(Duration::ZERO, &self.builds.ran))
            }
            Some(w) => match w.ended {
                Some(true) => Build::Done,
                Some(false) => Build::Failed,
                None => Build::None,
            },
            None => Build::None,
        }
    }
}

impl Drop for CopyClient {
    fn drop(&mut self) {
        let mut m = self.builds.map();
        let Some(w) = m.get_mut(&self.path) else {
            return;
        };
        w.clients = w.clients.saturating_sub(1);
        if w.clients > 0 {
            return;
        }
        let Some(stop) = w.build.clone() else {
            m.remove(&self.path);
            return;
        };
        drop(m);
        let (builds, path) = (Arc::clone(&self.builds), self.path.clone());
        let end = move || {
            std::thread::sleep(builds.grace);
            let m = builds.map();
            // Only when still nobody waits; a build that ended meanwhile no longer reads its flag.
            if m.get(&path).is_none_or(|w| w.clients == 0) {
                stop.store(true, Ordering::SeqCst);
            }
        };
        let _ = std::thread::Builder::new()
            .name("copy-left".into())
            .spawn(end);
    }
}

/// The folder of all audio copies.
pub fn copies_dir(cache: &Path) -> PathBuf {
    cache.join("optimized").join("audio")
}

/// Where one copy lives: `<cache>/optimized/audio/<file id>/<codec>-<kbps>.<ext>`. The name
/// comes from the file id, the codec table and a number only, never from the request.
pub fn copy_path(cache: &Path, file: Id, t: &CopyTarget, q: impl Into<Quality>) -> PathBuf {
    copies_dir(cache)
        .join(file.to_string())
        .join(audio::copy_name(t, q))
}

/// One finished copy on disk (for the eviction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCopy {
    pub path: PathBuf,
    pub bytes: u64,
    /// Last served (the file's mtime, touched on every serve).
    pub used_ns: i128,
}

/// Every finished copy below `cache` (`.part` files are skipped).
pub fn stored_copies(cache: &Path) -> Vec<StoredCopy> {
    let mut out = Vec::new();
    let Ok(dirs) = std::fs::read_dir(copies_dir(cache)) else {
        return out;
    };
    for d in dirs.flatten() {
        let Ok(files) = std::fs::read_dir(d.path()) else {
            continue;
        };
        for f in files.flatten() {
            let path = f.path();
            if path.extension().is_some_and(|e| e == "part") {
                continue;
            }
            let Ok(m) = f.metadata() else { continue };
            if !m.is_file() {
                continue;
            }
            let used_ns = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos() as i128);
            out.push(StoredCopy {
                path,
                bytes: m.len(),
                used_ns,
            });
        }
    }
    out
}

/// Bytes of all finished copies.
pub fn used_bytes(cache: &Path) -> u64 {
    stored_copies(cache).iter().map(|c| c.bytes).sum()
}

/// Which copies to remove so that `incoming` more bytes fit under `cap` next to `other_used`
/// bytes (the video ladders), least recently served first. `None` when nothing would help.
pub fn plan_eviction(
    copies: &[StoredCopy],
    other_used: u64,
    cap: u64,
    incoming: u64,
) -> Option<Vec<PathBuf>> {
    if other_used.saturating_add(incoming) > cap {
        return None;
    }
    let mut used: u64 = other_used.saturating_add(copies.iter().map(|c| c.bytes).sum());
    let mut order: Vec<&StoredCopy> = copies.iter().collect();
    order.sort_by(|a, b| a.used_ns.cmp(&b.used_ns).then_with(|| a.path.cmp(&b.path)));
    let mut out = Vec::new();
    for c in order {
        if used.saturating_add(incoming) <= cap {
            break;
        }
        used = used.saturating_sub(c.bytes);
        out.push(c.path.clone());
    }
    Some(out)
}

/// Removes a copy and its folder when that became empty. Only paths below the copies dir go.
pub fn remove_copy(cache: &Path, p: &Path) {
    let root = copies_dir(cache);
    if !p.starts_with(&root) || p == root {
        return;
    }
    let _ = std::fs::remove_file(p);
    if let Some(dir) = p.parent()
        && dir != root
    {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Expected size of a copy: rate × duration (FLAC: the original's size, lossless is about as big).
pub fn estimate_bytes(kbps: u32, duration_ms: Option<i64>, original: u64, lossless: bool) -> u64 {
    if lossless {
        return original;
    }
    let secs = duration_ms.unwrap_or(600_000).max(0) as u64 / 1000;
    u64::from(kbps) * 1000 / 8 * secs.max(1)
}

/// [`estimate_bytes`] of the copy of a file of `size` bytes, or of a slice of it.
fn copy_bytes(
    t: &CopyTarget,
    q: Quality,
    cut: Option<&audio::Cut>,
    file_ms: Option<i64>,
    size: u64,
) -> u64 {
    let slice_ms = cut.and_then(|c| c.duration_ms);
    // A slice is a part of the file: so is its share of the original's size.
    let original = match (slice_ms, file_ms) {
        (Some(d), Some(f)) if f > 0 => (u128::from(size) * d.max(0) as u128 / f as u128) as u64,
        _ => size,
    };
    estimate_bytes(q.kbps, slice_ms.or(file_ms), original, t.codec == "flac")
}

impl Core {
    /// The cut of a cue sheet track (`None` for any other item): the slice of the album file this
    /// track is, with the tags its copy gets. Errors with `CUE_NO_RIGHT_TEXT` for a person who may
    /// not convert. The first value is the id that names its cache copy
    /// (a slice is not the file: every track of the sheet has its own copy).
    pub fn cue_cut(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
    ) -> Result<Option<(Id, audio::Cut)>> {
        let (item, _) = self.media_path_id(item, media_source)?;
        let row = self.visible_row(s, item)?;
        if row.kind != engine_domain::ItemKind::Track {
            return Ok(None);
        }
        let Some(c) = self.r().items.cue_track(item)? else {
            return Ok(None);
        };
        // Cutting the slice runs ffmpeg: it needs the same right as every conversion of sound.
        if !self.audio_conversion_allowed(s) {
            return Err(EngineError::invalid(
                "transcoding",
                crate::tcswitch::CUE_NO_RIGHT_TEXT,
            ));
        }
        let file_ms = self
            .r()
            .files
            .durations(&[c.file_id])?
            .get(&c.file_id)
            .copied();
        let mut tags = vec![("title".to_owned(), row.title.clone())];
        if let Some(n) = row.numbers.as_ref().and_then(|n| n.episode) {
            tags.push(("track".to_owned(), n.to_string()));
        }
        Ok(Some((
            item,
            audio::Cut {
                offset_ms: c.offset_ms,
                duration_ms: crate::library::cue_length(&c, file_ms),
                tags,
            },
        )))
    }

    /// The cache dir of the copies: the trickplay/optimized cache, else the transcoder's.
    fn copies_cache(&self) -> Option<PathBuf> {
        self.inner.trickplay_cache.clone().or_else(|| {
            self.inner
                .transcoder
                .as_ref()
                .map(|t| t.cache().to_path_buf())
        })
    }

    /// Makes (or finds) the offline copy of a track. Blocking: a copy that is not there yet is
    /// written now (ffmpeg, many times faster than real time). The caller must have checked the
    /// transcode right and hold a [`CopyClient`] of the copy for as long as it wants it: without
    /// one the build ends. `Uncached` when there is no cache or the copy would not fit the cap.
    pub fn audio_copy(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        t: &'static CopyTarget,
        q: Quality,
    ) -> Result<AudioCopy> {
        let ffmpeg = self
            .ffmpeg_path()
            .ok_or_else(|| EngineError::invalid("transcoding", "transcoding is not available"))?;
        let (file, library) = self.resolve_file(s, item, media_source)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let lib = self.r().libraries.get(library)?;
        let opened = crate::safefile::open_inside(&dir.path.join(&file.name), &lib.roots, None)?;
        let Some(cache) = self.copies_cache() else {
            return Ok(AudioCopy::Uncached);
        };
        let cue = self.cue_cut(s, item, media_source)?;
        let key = cue.as_ref().map_or(file.id, |(id, _)| *id);
        let out = copy_path(&cache, key, t, q);
        if std::fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
            // A stale copy (the track was replaced) is remade.
            let fresh = std::fs::metadata(&out)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .is_some_and(|d| d.as_nanos() >= opened.mtime_ns);
            if fresh {
                return Ok(AudioCopy::Ready(out));
            }
            let _ = std::fs::remove_file(&out);
        }
        if self.inner.audio_builds.joined(&out) {
            return Ok(AudioCopy::Building {
                part: audio::part_path(&out, t),
                done: out,
            });
        }
        let Some(slot) = self.sound_slot(s) else {
            return Ok(AudioCopy::Busy);
        };
        // Room under the storage cap of the optimized versions (OPT-1), video ladders included.
        let info = self.r().files.media_info(file.id)?;
        let file_ms = info.as_ref().and_then(|i| i.duration_ms);
        let est = copy_bytes(t, q, cue.as_ref().map(|(_, c)| c), file_ms, opened.size);
        let ladders: u64 = self
            .inner
            .optimized
            .as_ref()
            .and_then(|r| r.list().ok())
            .map(|v| {
                v.iter()
                    .filter(|v| v.state == OptimizedState::Ready)
                    .map(|v| v.bytes)
                    .sum()
            })
            .unwrap_or(0);
        let copies = stored_copies(&cache);
        let used = ladders.saturating_add(copies.iter().map(|c| c.bytes).sum());
        let pct = self
            .settings()
            .get_u32(Key::OptimizeCapPercent)
            .unwrap_or(crate::optimized::DEFAULT_CAP_PERCENT);
        let free = engine_ffmpeg::proc::free_bytes(&cache).unwrap_or(0);
        let cap = cap_bytes(pct, free, used);
        let Some(evict) = plan_eviction(&copies, ladders, cap, est) else {
            tracing::info!(file = %file.id, need = est, cap, "audio copy does not fit the storage cap, streamed instead");
            return Ok(AudioCopy::Uncached);
        };
        for p in &evict {
            tracing::info!(path = %p.display(), "storage cap: removing the least used audio copy");
            remove_copy(&cache, p);
        }
        let stop = match self.inner.audio_builds.start(&out) {
            Start::Go(stop) => stop,
            Start::Joined => {
                return Ok(AudioCopy::Building {
                    part: audio::part_path(&out, t),
                    done: out,
                });
            }
            Start::Later => return Ok(AudioCopy::Busy),
        };
        // Who converts a song mostly takes it along.
        let in_use = engine_domain::in_use::InUse::new(&opened.path);
        in_use.to_keep();
        let made = audio::transcode_copy_stop(
            &ffmpeg,
            &opened.path,
            &out,
            t,
            q,
            cue.as_ref().map(|(_, c)| c),
            Some(&stop),
        );
        drop((slot, in_use));
        self.inner.audio_builds.finish(&out, made.is_some());
        match made {
            Some(p) => Ok(AudioCopy::Ready(p)),
            None => Err(EngineError::Io("the audio copy could not be made".into())),
        }
    }

    /// Tests set how long every build has run ([`send_growing`]). Call right after construction.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_copy_clock(mut self, ran: Box<dyn Fn(Instant) -> Duration + Send + Sync>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.audio_builds = Arc::new(Builds {
                ran,
                ..Builds::default()
            });
        }
        self
    }

    /// Says that a client waits for the copy at `done` ([`Self::audio_copy_plan`]).
    pub fn copy_client(&self, done: &Path) -> CopyClient {
        self.inner.audio_builds.client(done)
    }

    /// Where a copy is written and what it will weigh (for a client that reads it while it is
    /// written); `None` without a cache dir.
    pub fn audio_copy_plan(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        t: &'static CopyTarget,
        q: Quality,
    ) -> Result<Option<CopyPlan>> {
        let (file, _) = self.resolve_file(s, item, media_source)?;
        let cue = self.cue_cut(s, item, media_source)?;
        let Some(cache) = self.copies_cache() else {
            return Ok(None);
        };
        let file_ms = self
            .r()
            .files
            .media_info(file.id)?
            .and_then(|i| i.duration_ms);
        let expect = copy_bytes(t, q, cue.as_ref().map(|(_, c)| c), file_ms, file.size);
        let done = copy_path(&cache, cue.map_or(file.id, |(id, _)| id), t, q);
        Ok(Some(CopyPlan {
            part: audio::part_path(&done, t),
            done,
            expect,
        }))
    }

    /// Plans the file answer of a finished copy (Range, `ETag`, `Content-Length`) and marks it
    /// used for the eviction. `name` is the download name (`<track stem>.<ext>`). The caller knows
    /// the person and fills `slot`.
    pub fn stream_copy(
        &self,
        path: &Path,
        name: String,
        content_type: &'static str,
        range: Option<&str>,
        if_none_match: Option<&str>,
    ) -> Result<StreamPlan> {
        let file = std::fs::File::open(path).map_err(|_| EngineError::NotFound)?;
        let meta = file.metadata().map_err(|_| EngineError::NotFound)?;
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let etag = format!("\"{size:x}-{mtime:x}\"");
        let _ = file.set_modified(std::time::SystemTime::now());
        let outcome = if if_none_match
            .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
        {
            StreamOutcome::NotModified
        } else {
            match parse_range(range, size) {
                RangeResult::Full => StreamOutcome::Full,
                RangeResult::Partial { start, end } => StreamOutcome::Partial { start, end },
                RangeResult::Unsatisfiable => StreamOutcome::Unsatisfiable,
            }
        };
        Ok(StreamPlan {
            file,
            size,
            content_type,
            etag,
            name,
            mtime_ns: i64::try_from(mtime).unwrap_or(0),
            outcome,
            slot: None,
            in_use: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(p: &str, bytes: u64, used_ns: i128) -> StoredCopy {
        StoredCopy {
            path: PathBuf::from(p),
            bytes,
            used_ns,
        }
    }

    #[test]
    fn eviction_takes_the_least_used_copies_first_and_counts_the_ladders() {
        let s = [c("/c/a", 50, 30), c("/c/b", 40, 10), c("/c/c", 30, 20)];
        assert_eq!(plan_eviction(&s, 0, 150, 20), Some(vec![]), "120 + 20 fits");
        assert_eq!(
            plan_eviction(&s, 0, 150, 50),
            Some(vec![PathBuf::from("/c/b")])
        );
        assert_eq!(
            plan_eviction(&s, 0, 150, 80),
            Some(vec![PathBuf::from("/c/b"), PathBuf::from("/c/c")])
        );
        // Video ladders use room too but are never removed for an audio copy.
        assert_eq!(
            plan_eviction(&s, 140, 150, 20),
            None,
            "ladders + copy already over the cap"
        );
        assert_eq!(
            plan_eviction(&s, 100, 150, 20),
            Some(vec![
                PathBuf::from("/c/b"),
                PathBuf::from("/c/c"),
                PathBuf::from("/c/a")
            ]),
            "every copy goes, the ladders stay"
        );
        assert_eq!(
            plan_eviction(&s, 20, 150, 20),
            Some(vec![PathBuf::from("/c/b")]),
            "20 + 120 + 20 = 160 > 150: the oldest goes"
        );
        assert_eq!(plan_eviction(&[], 0, 100, 101), None);
    }

    #[test]
    fn a_long_conversion_is_sent_at_once_and_a_short_one_whole() {
        let ms = Duration::from_millis;
        let (four_min, three_h) = (240 * 32_000, 10_800 * 32_000);
        // Two seconds for the song: worth the wait.
        assert!(!send_growing(ms(500), 1_920_000, four_min));
        assert!(!send_growing(ms(1_900), 7_300_000, four_min));
        // At the same speed three hours take 90 s.
        assert!(send_growing(ms(500), 1_920_000, three_h));
        // Nothing to play yet, or too early to tell.
        assert!(!send_growing(ms(9_000), 1_000, three_h));
        assert!(!send_growing(ms(100), 400_000, three_h));
        // A slow machine: the short song is not waited for either.
        assert!(send_growing(ms(600), 100_000, four_min));
        // It looked nearly done and is not.
        assert!(send_growing(ms(5_000), 7_600_000, four_min));
        assert!(send_growing(ms(5_000), 9_000_000, four_min));
    }

    #[test]
    fn a_client_sees_how_its_build_went() {
        let b = Arc::new(Builds::default());
        let p = Path::new("/c/y.mp3");
        let c = b.client(p);
        assert_eq!(c.build(), Build::None);
        assert!(matches!(b.start(p), Start::Go(_)));
        assert!(matches!(c.build(), Build::Running(_)));
        b.finish(p, false);
        assert_eq!(c.build(), Build::Failed);
        assert!(matches!(b.start(p), Start::Go(_)));
        b.finish(p, true);
        assert_eq!(c.build(), Build::Done);
    }

    #[test]
    fn a_build_ends_only_when_its_last_client_stays_away() {
        let b = Arc::new(Builds {
            wanted: Mutex::default(),
            grace: Duration::from_millis(100),
            ..Builds::default()
        });
        let p = Path::new("/c/x.mp3");
        assert!(matches!(b.start(p), Start::Later), "nobody waits");
        let (one, two) = (b.client(p), b.client(p));
        let Start::Go(stop) = b.start(p) else {
            panic!("the first request builds");
        };
        assert!(matches!(b.start(p), Start::Joined));
        let after = || std::thread::sleep(Duration::from_millis(400));
        drop(one);
        after();
        assert!(!stop.load(Ordering::SeqCst), "one client is left");
        // A seeking player closes one connection and opens the next.
        drop(two);
        let three = b.client(p);
        after();
        assert!(!stop.load(Ordering::SeqCst), "it came back");
        drop(three);
        after();
        assert!(stop.load(Ordering::SeqCst), "everybody is gone");
        assert!(!b.joined(p), "nobody joins a build that is being ended");
        b.finish(p, false);
        assert!(b.map().is_empty());
    }

    #[test]
    fn copy_path_is_built_from_id_codec_and_rate_only() {
        let t = audio::copy_target("aac").unwrap();
        let id = Id::from_bytes([7; 16]);
        let p = copy_path(Path::new("/cache"), id, t, 256);
        assert_eq!(
            p,
            PathBuf::from("/cache/optimized/audio")
                .join(id.to_string())
                .join("aac-256.m4a")
        );
    }

    #[test]
    fn stored_copies_skip_part_files_and_remove_stays_inside() {
        let root = std::env::temp_dir().join(format!("engine-audio-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = copies_dir(&root).join("f1");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("mp3-192.mp3"), [1u8; 10]).unwrap();
        std::fs::write(d.join("aac-256.m4a.part"), [1u8; 99]).unwrap();
        let outside = root.join("outside.txt");
        std::fs::write(&outside, b"x").unwrap();
        let s = stored_copies(&root);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].bytes, 10);
        assert_eq!(used_bytes(&root), 10);
        remove_copy(&root, &outside);
        assert!(outside.exists(), "never deletes outside the copies dir");
        remove_copy(&root, &s[0].path);
        assert!(!s[0].path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn estimate_is_rate_times_duration() {
        assert_eq!(
            estimate_bytes(256, Some(60_000), 0, false),
            256 * 1000 / 8 * 60
        );
        assert_eq!(estimate_bytes(0, Some(60_000), 4321, true), 4321);
    }
}
