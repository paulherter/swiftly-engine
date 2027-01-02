//! Subtitles of a file as WebVTT (ARCHITECTURE.md 2.6). Stream indices: the probed streams keep
//! their own index, subtitle files next to the video follow after the highest one (Jellyfin does
//! the same). Text tracks inside the file are extracted all at once into `<cache>/subs/` by the
//! background job (`engine-server` `mediajobs`); a request before that gets a quick slice around the
//! playhead instead of waiting for the whole file.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use engine_domain::{EngineError, FileRow, Id, Result, StreamKind, StreamRow, Tier1Info};
pub use engine_ffmpeg::subs::RawFormat;
use engine_ffmpeg::subs::{self, Sidecar, SubFormat};

use crate::library::SourceView;
use crate::safefile::open_inside;
use crate::{Core, Session};

/// Index of the first external subtitle: one past the highest probed stream.
pub fn external_base(info: Option<&Tier1Info>) -> u32 {
    info.and_then(|i| i.streams.iter().map(|s| s.idx).max())
        .map_or(0, |m| m + 1)
}

/// How a client gets a subtitle stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubKind {
    /// Text: served as WebVTT by the subtitle route.
    Text,
    /// Bitmap (PGS, VobSub): direct play as is, or burned in on request.
    Image,
    /// Codec unknown to us: nothing can be done with it.
    Unknown,
}

pub fn sub_kind(s: &StreamRow) -> SubKind {
    match s.codec.as_deref() {
        Some(c) if subs::is_text_codec(c) => SubKind::Text,
        Some(c) if subs::is_image_codec(c) => SubKind::Image,
        _ => SubKind::Unknown,
    }
}

/// Position of stream `idx` among the subtitle streams (`0:s:N` of ffmpeg).
pub fn subtitle_position(info: &Tier1Info, idx: u32) -> Option<u32> {
    let mut subs: Vec<u32> = info
        .streams
        .iter()
        .filter(|s| s.kind == Some(StreamKind::Subtitle))
        .map(|s| s.idx)
        .collect();
    subs.sort_unstable();
    subs.iter()
        .position(|i| *i == idx)
        .and_then(|p| u32::try_from(p).ok())
}

type DirCache = HashMap<PathBuf, (u128, Vec<Sidecar>)>;

fn dir_cache() -> &'static Mutex<DirCache> {
    static C: OnceLock<Mutex<DirCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// At most this many quick ffmpeg slices run at once, across all files.
const MAX_EXTRACTIONS: usize = 4;
/// How long a request waits for a free slot before it gets `Busy`.
const EXTRACT_WAIT: Duration = Duration::from_secs(1);
/// What a request that finds no cache may spend on its quick slices, start to answer.
const QUICK_BUDGET: Duration = Duration::from_millis(900);
/// Length of the first quick slice; later slices grow to what the budget allows.
const FIRST_SLICE_S: u64 = 40;
/// A repeat request (the client re-fetches, or seeks) may spend more: it already got an answer.
const REPEAT_BUDGET: Duration = Duration::from_millis(3000);
/// How long one request waits, start to answer, for the whole-file extraction that its own slice
/// started: if it is done by then the answer is the full track (cacheable), else the slice. A
/// client that loads a subtitle once (most Jellyfin clients) thus gets everything whenever the
/// file is small or cached; on a slow disk it gets the slice and the later requests get more.
const FULL_WAIT: Duration = Duration::from_millis(1500);
/// Slice length by number of earlier slices of the same track: 40 s, 3 min, 10 min.
const GROWN_SLICE_S: [u64; 3] = [FIRST_SLICE_S, 180, 600];

/// Start-up cost of one ffmpeg slice (open, index, probe) that does not grow with its length:
/// 1.3 s of the 1.7 s of a 40 s slice at 110 MB/s (measured).
const SLICE_FIXED_S: f64 = 1.2;

type SliceKey = (PathBuf, u32);
type SliceState = (u32, f64);

/// Per track: how many slices were served and how many seconds of reading one second of the
/// timeline cost (so a growing slice stays inside the budget on a slow disk).
fn slice_state() -> &'static Mutex<HashMap<SliceKey, SliceState>> {
    static C: OnceLock<Mutex<HashMap<SliceKey, SliceState>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// First slice length for a request that follows `served` earlier slices; `cost_per_s` is the
/// measured read cost per timeline second. Never below 40 s, never beyond what `budget` allows.
fn first_slice_len(served: u32, cost_per_s: Option<f64>, budget: Duration) -> u64 {
    let tier = GROWN_SLICE_S[(served as usize).min(GROWN_SLICE_S.len() - 1)];
    match cost_per_s {
        Some(c) if c > 0.0 => (((budget.as_secs_f64() - SLICE_FIXED_S).max(0.0) / c) as u64)
            .clamp(FIRST_SLICE_S, tier),
        _ => tier,
    }
}

static EXTRACTIONS: Slots = Slots::new(MAX_EXTRACTIONS);

/// A small counting semaphore for blocking code.
struct Slots {
    free: Mutex<usize>,
    cv: Condvar,
}

struct SlotGuard(&'static Slots);

impl Slots {
    const fn new(n: usize) -> Self {
        Self {
            free: Mutex::new(n),
            cv: Condvar::new(),
        }
    }

    fn acquire(&'static self, wait: Duration) -> Result<SlotGuard> {
        let deadline = Instant::now() + wait;
        let mut free = self
            .free
            .lock()
            .map_err(|_| EngineError::Io("slots".into()))?;
        while *free == 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(5),
                });
            }
            free = self
                .cv
                .wait_timeout(free, left)
                .map_err(|_| EngineError::Io("slots".into()))?
                .0;
        }
        *free -= 1;
        Ok(SlotGuard(self))
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut f) = self.0.free.lock() {
            *f += 1;
            self.0.cv.notify_one();
        }
    }
}

fn mtime_ns(p: &std::path::Path) -> u128 {
    std::fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos())
}

/// A subtitle answer. `partial` is the covered range in seconds when the track is not cached yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubText {
    pub text: String,
    pub partial: Option<(u64, u64)>,
}

impl SubText {
    fn whole(text: String) -> Self {
        Self {
            text,
            partial: None,
        }
    }
}

fn read_capped(p: &std::path::Path) -> Result<String> {
    let f = std::fs::File::open(p).map_err(|_| EngineError::NotFound)?;
    let mut b = Vec::new();
    f.take(subs::MAX_SUB_BYTES + 1)
        .read_to_end(&mut b)
        .map_err(|e| EngineError::Io(e.to_string()))?;
    if b.len() as u64 > subs::MAX_SUB_BYTES {
        return Err(EngineError::NotFound);
    }
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// A quick slice: the WebVTT, the covered range (`None` = whole track), the read cost per second.
type Sliced = (String, Option<(u64, u64)>, f64);

/// Cues of one track from `playhead_s` (minus a lookback) on, read in slices that grow while the
/// time budget lasts: a first short slice answers fast, a fast disk adds more. Returns the merged
/// WebVTT and the covered range (`None` when it spans the whole track).
fn quick_slice(
    ffmpeg: &std::path::Path,
    input: &std::path::Path,
    index: u32,
    playhead_s: u64,
    duration_s: Option<u64>,
    first_len: u64,
    budget: Duration,
) -> Result<Sliced> {
    let begin = Instant::now();
    let first = playhead_s.saturating_sub(subs::WINDOW_LOOKBACK_S);
    // A playhead beyond the probed length (a stale or wrong duration) must not end the slice.
    let duration_s = duration_s.filter(|d| *d > first);
    let (mut from, mut len) = (first, first_len);
    let mut parts = Vec::new();
    let mut cost = 0.0;
    let end = loop {
        let to = from + len;
        let t0 = Instant::now();
        let part = subs::extract_window(ffmpeg, input, index, from, to)
            .ok_or_else(|| EngineError::Io("subtitle extraction failed".into()))?;
        if parts.is_empty() {
            let took = t0.elapsed().as_secs_f64();
            cost = (took - SLICE_FIXED_S).max(took * 0.05) / len.max(1) as f64;
        }
        parts.push(part);
        if duration_s.is_some_and(|d| to >= d) {
            break duration_s.unwrap_or(to);
        }
        len = subs::next_window_secs(t0.elapsed(), len, budget.saturating_sub(begin.elapsed()));
        if len == 0 {
            break to;
        }
        from = to;
    };
    let whole = first == 0 && duration_s.is_some_and(|d| end >= d);
    Ok((
        subs::merge_vtt(&parts),
        (!whole).then_some((first, end)),
        cost,
    ))
}

impl Core {
    /// Subtitle files next to `f` in its folder `dir` (cached until the folder changes).
    pub(crate) fn sidecars_in(
        &self,
        dir: &engine_domain::DirRow,
        library: Id,
        f: &FileRow,
    ) -> Vec<Sidecar> {
        if dir.library != library {
            return Vec::new();
        }
        let video = dir.path.join(&f.name);
        let extra = self.extra_sub_video(f);
        // The folder of the downloaded files counts too: a new file changes its mtime.
        let stamp = mtime_ns(&dir.path)
            .wrapping_add(extra.as_ref().map_or(0, |e| e.parent().map_or(0, mtime_ns)));
        let key = video.clone();
        if let Ok(c) = dir_cache().lock()
            && let Some((t, v)) = c.get(&key)
            && *t == stamp
        {
            return v.clone();
        }
        let mut found = subs::find_sidecars(&video);
        if let Some(e) = &extra {
            found.extend(subs::find_sidecars(e));
        }
        if let Ok(mut c) = dir_cache().lock() {
            if c.len() > 4000 {
                c.clear();
            }
            c.insert(key, (stamp, found.clone()));
        }
        found
    }

    /// The WebVTT of subtitle stream `index` of an item's file (see [`Core::subtitle_at`]).
    pub fn subtitle_vtt(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        index: u32,
    ) -> Result<String> {
        Ok(self.subtitle_at(s, item, media_source, index, None)?.text)
    }

    /// Subtitle stream `index` of an item's file as WebVTT. A track inside the file is served from
    /// the cache the background job fills. Until that exists, the answer is a quick slice around
    /// `start_ms` (default: the user's resume position, else the start): cue times are absolute,
    /// `partial` tells the range and the answer is not cached, so a later request gets more.
    pub fn subtitle_at(
        &self,
        s: &Session,
        item: Id,
        media_source: Option<Id>,
        index: u32,
        start_ms: Option<u64>,
    ) -> Result<SubText> {
        let (file, library) = self.resolve_file(s, item, media_source)?;
        let row = self.visible_film(s, item)?;
        let src: SourceView = self
            .sources_of(&row)?
            .into_iter()
            .find(|v| v.file.id == file.id)
            .ok_or(EngineError::NotFound)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let roots = self.r().libraries.get(library)?.roots;
        let base = external_base(src.info.as_ref());
        if index >= base {
            let sc = src
                .external
                .get((index - base) as usize)
                .ok_or(EngineError::NotFound)?;
            return self
                .external_vtt(sc, &self.with_sub_root(&roots))
                .map(SubText::whole);
        }
        let info = src.info.as_ref().ok_or(EngineError::NotFound)?;
        let st = info
            .streams
            .iter()
            .find(|x| x.idx == index && x.kind == Some(StreamKind::Subtitle))
            .ok_or(EngineError::NotFound)?;
        if sub_kind(st) != SubKind::Text {
            return Err(EngineError::invalid(
                "index",
                "image subtitles cannot be sent as text",
            ));
        }
        let t = self
            .inner
            .transcoder
            .as_ref()
            .ok_or_else(|| EngineError::invalid("subtitles", "not available without ffmpeg"))?;
        let opened = open_inside(&dir.path.join(&file.name), &roots, None)?;
        let folder = subs::cache_folder(
            t.cache(),
            &file.id.to_string(),
            opened.size,
            opened.mtime_ns,
        );
        let want = folder.join(format!("{index}.vtt"));
        if subs::done_marker(&folder).exists() {
            return read_capped(&want).map(SubText::whole);
        }
        // Not extracted yet: a quick slice around the playhead, never the whole-file pass.
        let hint_ms = start_ms.or_else(|| {
            self.r()
                .data
                .get(s.user.id, &row.content_key)
                .ok()
                .flatten()
                .and_then(|d| u64::try_from(d.position_ms).ok())
        });
        let begin = Instant::now();
        // The user is playing: read the whole file now (idle priority, no night window, no play
        // pause), so later requests and clients that fetch once get the full track.
        let texts: Vec<u32> = info
            .streams
            .iter()
            .filter(|x| x.kind == Some(StreamKind::Subtitle) && sub_kind(x) == SubKind::Text)
            .map(|x| x.idx)
            .collect();
        subs::start_on_demand(
            t.ffmpeg().to_path_buf(),
            opened.path.clone(),
            folder.clone(),
            texts,
        );
        let key = (folder.clone(), index);
        let (served, cost) = slice_state()
            .lock()
            .ok()
            .and_then(|m| m.get(&key).copied())
            .map_or((0, None), |(n, c)| (n, Some(c)));
        let budget = if served == 0 {
            QUICK_BUDGET
        } else {
            REPEAT_BUDGET
        };
        let _slot = EXTRACTIONS.acquire(EXTRACT_WAIT)?;
        let duration_s = info
            .duration_ms
            .and_then(|d| u64::try_from(d / 1000).ok())
            .filter(|d| *d > 0);
        let (text, range, cost_now) = quick_slice(
            t.ffmpeg(),
            &opened.path,
            index,
            hint_ms.unwrap_or(0) / 1000,
            duration_s,
            first_slice_len(served, cost, budget),
            budget,
        )?;
        if let Ok(mut m) = slice_state().lock() {
            if m.len() > 2000 {
                m.clear();
            }
            m.insert(key, (served.saturating_add(1), cost_now));
        }
        // Give the extraction a short moment to finish: then this answer is the full track.
        while begin.elapsed() < FULL_WAIT
            && !subs::done_marker(&folder).exists()
            && subs::is_running(&folder)
        {
            std::thread::sleep(Duration::from_millis(40));
        }
        if subs::done_marker(&folder).exists() {
            return read_capped(&want).map(SubText::whole);
        }
        Ok(SubText {
            text,
            partial: range,
        })
    }

    fn external_vtt(&self, sc: &Sidecar, roots: &[PathBuf]) -> Result<String> {
        let opened = open_inside(&sc.path, roots, Some(subs::MAX_SUB_BYTES))?;
        let mut b = Vec::new();
        opened
            .file
            .take(subs::MAX_SUB_BYTES)
            .read_to_end(&mut b)
            .map_err(|e| EngineError::Io(e.to_string()))?;
        let language = sc.language.as_deref();
        match sc.format {
            SubFormat::Srt | SubFormat::Vtt => Ok(subs::srt_to_vtt_in(&b, language)),
            SubFormat::Ass => {
                let t = self.inner.transcoder.as_ref().ok_or_else(|| {
                    EngineError::invalid("subtitles", "not available without ffmpeg")
                })?;
                let work = t
                    .cache()
                    .join("subs")
                    .join(format!("conv-{}", engine_auth::fresh_id()));
                let r = subs::convert_ass(t.ffmpeg(), &subs::decode(&b, language), &work);
                let _ = std::fs::remove_dir_all(&work);
                r.ok_or(EngineError::NotFound)
            }
        }
    }
}

/// A subtitle track or font as bytes for a player that draws it itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFile {
    pub bytes: Vec<u8>,
    /// Content type to send.
    pub mime: &'static str,
}

fn read_bytes_capped(p: &std::path::Path, cap: u64) -> Result<Vec<u8>> {
    let f = std::fs::File::open(p).map_err(|_| EngineError::NotFound)?;
    let mut b = Vec::new();
    f.take(cap + 1)
        .read_to_end(&mut b)
        .map_err(|e| EngineError::Io(e.to_string()))?;
    if b.len() as u64 > cap {
        return Err(EngineError::NotFound);
    }
    Ok(b)
}

/// How the file `out` of a cache folder goes out: from the disk, whole or the part `range` names.
fn cached_plan(
    out: &std::path::Path,
    folder: &PathBuf,
    content_type: &'static str,
    name: String,
    range: Option<&str>,
    slot: engine_hub::StreamSlot,
) -> Result<crate::StreamPlan> {
    use crate::range::{RangeResult, parse_range};
    let cached = open_inside(out, std::slice::from_ref(folder), None)?;
    let outcome = match parse_range(range, cached.size) {
        RangeResult::Full => crate::StreamOutcome::Full,
        RangeResult::Partial { start, end } => crate::StreamOutcome::Partial { start, end },
        RangeResult::Unsatisfiable => crate::StreamOutcome::Unsatisfiable,
    };
    Ok(crate::StreamPlan {
        content_type,
        size: cached.size,
        etag: format!("\"{:x}-{:x}\"", cached.size, cached.mtime_ns),
        name,
        mtime_ns: i64::try_from(cached.mtime_ns).unwrap_or(0),
        file: cached.file,
        in_use: None,
        outcome,
        slot: Some(slot),
    })
}

fn font_mime(codec: Option<&str>) -> &'static str {
    match codec.map(str::to_ascii_lowercase).as_deref() {
        Some("otf") => "font/otf",
        Some("ttf") => "font/ttf",
        _ => "application/octet-stream",
    }
}

impl Core {
    /// `GET /play/{id}/subs/{index}.ass?sig=`: the track of the session's own file for a player that
    /// draws it (JASSUB). Serves any text track as ASS (an ASS track keeps its styles). Same signature
    /// rule as the file.
    pub fn subtitle_ass_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        index: u32,
    ) -> Result<RawFile> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let (src, dir_path, roots, file) = self.signed_file(&s, &session)?;
        let mime = "text/x-ssa; charset=utf-8";
        let base = external_base(src.info.as_ref());
        if index >= base {
            // A subtitle file next to the video: only a real ASS file goes out as `.ass`.
            let sc = src
                .external
                .get((index - base) as usize)
                .ok_or(EngineError::NotFound)?;
            if sc.format != SubFormat::Ass {
                return Err(EngineError::NotFound);
            }
            let opened = open_inside(
                &sc.path,
                &self.with_sub_root(&roots),
                Some(subs::MAX_SUB_BYTES),
            )?;
            let mut b = Vec::new();
            opened
                .file
                .take(subs::MAX_SUB_BYTES)
                .read_to_end(&mut b)
                .map_err(|e| EngineError::Io(e.to_string()))?;
            // The player reads UTF-8 only.
            let text = subs::decode(&b, sc.language.as_deref());
            return Ok(RawFile {
                bytes: text.into_bytes(),
                mime,
            });
        }
        let fmt = subs::RawFormat::Ass;
        let (out, _) = self.raw_track(&src, &dir_path, &roots, &file, index, fmt)?;
        Ok(RawFile {
            bytes: read_bytes_capped(&out, fmt.max_bytes())?,
            mime,
        })
    }

    /// `GET /play/{id}/subs/{index}.sup?sig=`: a PGS track as it is (libpgs draws it). It has up to
    /// 128 MB, so it goes out from the cache file. Same signature rule as the file.
    pub fn subtitle_sup_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        index: u32,
        range: Option<&str>,
    ) -> Result<crate::StreamPlan> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let (src, dir_path, roots, file) = self.signed_file(&s, &session)?;
        let fmt = subs::RawFormat::Sup;
        let (out, folder) = self.raw_track(&src, &dir_path, &roots, &file, index, fmt)?;
        cached_plan(
            &out,
            &folder,
            "application/octet-stream",
            format!("subtitle-{index}.sup"),
            range,
            self.running_item(&s, session.item),
        )
    }

    /// The cache file of track `index` in `fmt`, made when it is not there, and its folder.
    fn raw_track(
        &self,
        src: &SourceView,
        dir_path: &std::path::Path,
        roots: &[PathBuf],
        file: &FileRow,
        index: u32,
        fmt: subs::RawFormat,
    ) -> Result<(PathBuf, PathBuf)> {
        let info = src.info.as_ref().ok_or(EngineError::NotFound)?;
        let st = info
            .streams
            .iter()
            .find(|x| x.idx == index && x.kind == Some(StreamKind::Subtitle))
            .ok_or(EngineError::NotFound)?;
        let kind_ok = match fmt {
            subs::RawFormat::Ass => sub_kind(st) == SubKind::Text,
            subs::RawFormat::Sup => st
                .codec
                .as_deref()
                .is_some_and(|c| c.to_ascii_lowercase().contains("pgs")),
        };
        if !kind_ok {
            return Err(EngineError::NotFound);
        }
        let t = self
            .inner
            .transcoder
            .as_ref()
            .ok_or_else(|| EngineError::invalid("subtitles", "not available without ffmpeg"))?;
        let opened = open_inside(&dir_path.join(&file.name), roots, None)?;
        let folder = subs::cache_folder(
            t.cache(),
            &file.id.to_string(),
            opened.size,
            opened.mtime_ns,
        );
        let _slot = EXTRACTIONS.acquire(EXTRACT_WAIT)?;
        let out = subs::extract_raw(t.ffmpeg(), &opened.path, &folder, index, fmt)
            .ok_or_else(|| EngineError::Io("subtitle extraction failed".into()))?;
        Ok((out, folder))
    }

    /// `GET /play/{id}/audio/{index}?sig=`: audio track `index` of the session's own file copied
    /// into a cached `.mka` (no re-encode) for the browser's experimental side-audio path. Same
    /// signature rule as the file; the index must be an audio stream of that file. The first
    /// request waits for the copy; later ones (and Range requests) read the cache.
    pub fn audio_signed(
        &self,
        play_session_id: &str,
        sig: &str,
        index: u32,
        range: Option<&str>,
    ) -> Result<crate::StreamPlan> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let (src, dir_path, roots, file) = self.signed_file(&s, &session)?;
        let info = src.info.as_ref().ok_or(EngineError::NotFound)?;
        info.streams
            .iter()
            .find(|x| x.idx == index && x.kind == Some(StreamKind::Audio))
            .ok_or(EngineError::NotFound)?;
        let t = self
            .inner
            .transcoder
            .as_ref()
            .ok_or_else(|| EngineError::invalid("audio", "not available without ffmpeg"))?;
        let opened = open_inside(&dir_path.join(&file.name), &roots, None)?;
        let folder = subs::cache_folder(
            t.cache(),
            &file.id.to_string(),
            opened.size,
            opened.mtime_ns,
        );
        let out = {
            let _slot = EXTRACTIONS.acquire(EXTRACT_WAIT)?;
            engine_ffmpeg::audio::extract_audio(t.ffmpeg(), &opened.path, &folder, index)
                .ok_or_else(|| EngineError::Io("audio extraction failed".into()))?
        };
        cached_plan(
            &out,
            &folder,
            "audio/x-matroska",
            format!("audio-{index}.mka"),
            range,
            self.running_item(&s, session.item),
        )
    }

    /// `GET /play/{id}/fonts/{index}?sig=`: a font attached to the session's own MKV.
    pub fn font_signed(&self, play_session_id: &str, sig: &str, index: u32) -> Result<RawFile> {
        let (session, s) = self.verify_signed(play_session_id, sig)?;
        let (src, dir_path, roots, file) = self.signed_file(&s, &session)?;
        let info = src.info.as_ref().ok_or(EngineError::NotFound)?;
        let st = info
            .streams
            .iter()
            .find(|x| x.idx == index && x.kind == Some(StreamKind::Attachment) && x.width.is_none())
            .ok_or(EngineError::NotFound)?;
        let t = self
            .inner
            .transcoder
            .as_ref()
            .ok_or_else(|| EngineError::invalid("fonts", "not available without ffmpeg"))?;
        let opened = open_inside(&dir_path.join(&file.name), &roots, None)?;
        let folder = subs::cache_folder(
            t.cache(),
            &file.id.to_string(),
            opened.size,
            opened.mtime_ns,
        );
        let _slot = EXTRACTIONS.acquire(EXTRACT_WAIT)?;
        let out = subs::extract_font(t.ffmpeg(), &opened.path, &folder, index)
            .ok_or(EngineError::NotFound)?;
        Ok(RawFile {
            bytes: read_bytes_capped(&out, subs::MAX_FONT_BYTES)?,
            mime: font_mime(st.codec.as_deref()),
        })
    }

    /// The MKV's attached fonts as files for a styled subtitle burn-in (extracted once into the
    /// shared cache folder; a font that fails to extract is left out, the filter then falls back
    /// to system fonts).
    pub(crate) fn burn_fonts(
        &self,
        t: &engine_ffmpeg::TranscodeManager,
        file: &FileRow,
        path: &std::path::Path,
        size: u64,
        mtime_ns: u128,
        info: &Tier1Info,
    ) -> Vec<PathBuf> {
        let folder = subs::cache_folder(t.cache(), &file.id.to_string(), size, mtime_ns);
        let Ok(_slot) = EXTRACTIONS.acquire(EXTRACT_WAIT) else {
            return Vec::new();
        };
        info.streams
            .iter()
            .filter(|x| x.kind == Some(StreamKind::Attachment) && x.width.is_none())
            .take(64)
            .filter_map(|x| subs::extract_font(t.ffmpeg(), path, &folder, x.idx))
            .collect()
    }

    /// The source, its folder, the library roots and the file row of a verified play session.
    #[allow(clippy::type_complexity)]
    fn signed_file(
        &self,
        s: &Session,
        session: &crate::plan::PlaySession,
    ) -> Result<(SourceView, PathBuf, Vec<PathBuf>, FileRow)> {
        let (file, library) = self.resolve_file(s, session.item, Some(session.file))?;
        let row = self.visible_row(s, session.item)?;
        let src: SourceView = self
            .sources_of(&row)?
            .into_iter()
            .find(|v| v.file.id == file.id)
            .ok_or(EngineError::NotFound)?;
        let dir = self
            .r()
            .dirs
            .get(file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        if dir.library != library {
            return Err(EngineError::NotFound);
        }
        let roots = self.r().libraries.get(library)?.roots;
        Ok((src, dir.path, roots, file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_grow_with_each_request_but_stay_inside_the_budget() {
        let b = REPEAT_BUDGET;
        assert_eq!(first_slice_len(0, None, QUICK_BUDGET), 40);
        assert_eq!(first_slice_len(1, None, b), 180);
        assert_eq!(first_slice_len(2, None, b), 600);
        assert_eq!(first_slice_len(9, None, b), 600);
        // a fast disk (5 ms per second) takes most of the tier, a slow one (50 ms) is cut by budget
        assert!((358..=360).contains(&first_slice_len(2, Some(0.005), b)));
        assert_eq!(first_slice_len(2, Some(0.05), b), 40);
        assert_eq!(first_slice_len(2, Some(1.0), b), 40);
    }

    #[test]
    fn extraction_slots_are_limited_and_busy_when_full() {
        static S: Slots = Slots::new(2);
        let a = S.acquire(Duration::from_millis(10)).unwrap();
        let _b = S.acquire(Duration::from_millis(10)).unwrap();
        assert!(matches!(
            S.acquire(Duration::from_millis(20)),
            Err(EngineError::Busy { .. })
        ));
        drop(a);
        assert!(S.acquire(Duration::from_millis(10)).is_ok());
    }
}
