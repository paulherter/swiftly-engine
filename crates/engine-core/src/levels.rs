//! The qualities of a film a player may move between while it plays, as one list: the file, other files of the same film, prepared
//! copies, and conversion on the fly last. What lies there costs the server next to nothing, so it always wins over converting.
//!
//! A file is a level only when it is the same cut with the same sound; anything else is a version, and in doubt it is one.

use engine_domain::{EngineError, FileKind, Id, ItemRow, Result, SameCut, StreamKind, StreamRow};

use crate::library::{SourceView, are_parts};
use crate::optimized::TranscodeParams;
use crate::tracks::{is_main_audio, undefined};
use crate::transcode::{Aud, TranscodeReq, Vid, is_hdr_stream};
use crate::{Core, Session};

/// Two encodes of one cut differ by a few pictures at the end.
const SAME_LENGTH_MS: i64 = 2_000;
/// A chapter of the same cut starts at the same place.
const SAME_CHAPTER_MS: i64 = 1_000;
/// Two shapes of picture further apart than this (cropped, open matte, IMAX) would jump on the screen.
const SAME_SHAPE: f64 = 0.03;
/// Converting goes no higher by itself: above it is work nobody sees.
const LIVE_TOP_KBPS: u32 = 20_000;
/// A level is played when it needs at most this share of the line, in percent.
const LINE_SHARE: u32 = 80;
/// From this line on (kbit/s), and four times what the file needs, the file itself is played as it is.
const FAST_LINE_KBPS: u32 = 100_000;
/// The mark of a file in `OpenRequest::level`; a conversion carries its rate there.
const FILE_LEVEL: u32 = 1 << 31;

/// Words of a file name for another picture of the same cut: the sound alone would not tell.
const OTHER_PICTURE: [&str; 14] = [
    "3d",
    "sbs",
    "hsbs",
    "hou",
    "htab",
    "noir",
    "chrome",
    "bw",
    "b&w",
    "colorized",
    "colourised",
    "matte",
    "imax",
    "fanedit",
];

/// The number of a file's level: no conversion has it.
pub fn file_level(file: Id) -> u32 {
    let h = blake3::hash(file.as_bytes());
    let b = h.as_bytes();
    FILE_LEVEL | u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
/// Whether a level is a file as it is, and no conversion.
pub fn is_file_level(level: u32) -> bool {
    level & FILE_LEVEL != 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelKind {
    /// The file the session was opened for.
    Original,
    /// Another file of the same film.
    File,
    /// A copy the server made before.
    Prepared,
    /// Converted while it plays.
    Live,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Level {
    pub kind: LevelKind,
    pub file: Id,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub kbps: u32,
    pub hdr: bool,
    /// The sound in that file (stream index).
    audio: Option<u32>,
    attrs: String,
}

impl Level {
    /// Stays the same for as long as the level exists.
    pub fn id(&self) -> String {
        match self.kind {
            LevelKind::Original | LevelKind::File => format!("file:{}", self.file),
            LevelKind::Prepared => format!("prepared:{}", self.height.unwrap_or(0)),
            LevelKind::Live => format!("live:{}", self.kbps),
        }
    }
    /// "4K", "1080p": by the width first, a film in wide format has fewer lines.
    pub fn name(&self) -> String {
        match (self.width.unwrap_or(0), self.height.unwrap_or(0)) {
            (w, h) if w >= 3200 || h >= 2000 => "4K".into(),
            (w, h) if w >= 2400 || h >= 1400 => "1440p".into(),
            (w, h) if w >= 1800 || h >= 1000 => "1080p".into(),
            (w, h) if w >= 1200 || h >= 700 => "720p".into(),
            (_, 0) => String::new(),
            (_, h) => format!("{h}p"),
        }
    }
}

/// What the player takes and what it may get. Travels in the address of the list, so it is numbers only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelAsk {
    /// The player shows HEVC.
    pub hevc: bool,
    /// The HDR files of the film; else the SDR ones. Never both: the screen would flicker at every change.
    pub hdr: bool,
    pub max_height: Option<u32>,
    /// The most this person may get, in kbit/s. Not the speed of the line.
    pub max_kbps: Option<u32>,
    /// The sound that plays (stream index in the session's file).
    pub audio: Option<u32>,
    pub start_ms: Option<u32>,
    /// The rate of the level to begin with: it stands first in the list, where the players of Apple start.
    pub first_kbps: Option<u32>,
    /// Only what lies there, nothing that would be converted: for players that do not say what they are doing.
    pub stored: bool,
}

impl LevelAsk {
    pub fn suffix(&self, sig: &str) -> String {
        let mut tail = format!("?sig={sig}");
        for (k, v) in [
            ("hevc", self.hevc.then_some(1)),
            ("hdr", self.hdr.then_some(1)),
            ("maxHeight", self.max_height),
            ("maxKbps", self.max_kbps),
            ("audio", self.audio),
            ("startMs", self.start_ms),
            ("first", self.first_kbps),
            ("stored", self.stored.then_some(1)),
        ] {
            if let Some(v) = v {
                tail.push_str(&format!("&{k}={v}"));
            }
        }
        tail
    }
}

fn video(src: &SourceView) -> Option<&StreamRow> {
    src.info
        .as_ref()?
        .streams
        .iter()
        .find(|s| s.kind == Some(StreamKind::Video))
}
fn audios(src: &SourceView) -> Vec<&StreamRow> {
    src.info
        .iter()
        .flat_map(|i| &i.streams)
        .filter(|s| s.kind == Some(StreamKind::Audio))
        .collect()
}
fn kbps(src: &SourceView) -> Option<u32> {
    crate::conditions::rate_of(src)
        .and_then(crate::conditions::Rate::bps)
        .and_then(|b| u32::try_from(b / 1000).ok())
        .filter(|k| *k > 0)
}
fn is_hdr(src: &SourceView) -> bool {
    video(src).is_some_and(|v| is_hdr_stream(v) || v.dv_profile.is_some())
}

/// Whether the picture can go out as it is, to a player that takes HEVC or not.
fn copies(src: &SourceView, hevc: bool) -> bool {
    let Some(v) = video(src) else { return false };
    src.disc_parts.is_empty()
        && src.cue.is_none()
        && v.dv_profile != Some(5)
        && match v.codec.as_deref() {
            Some("h264") => v.bit_depth.unwrap_or(8) <= 8 && !v.is_interlaced(),
            Some("hevc") => hevc,
            _ => false,
        }
}

/// The same language, or both say none: then the comparison of what is heard decides alone.
fn same_language(a: &StreamRow, b: &StreamRow) -> bool {
    let (x, y) = (a.language.as_deref(), b.language.as_deref());
    match (undefined(x), undefined(y)) {
        (true, true) => true,
        (false, false) => x
            .zip(y)
            .is_some_and(|(x, y)| swiftly_naming::same_language(x, y)),
        _ => false,
    }
}

/// The sound of `other` that is the one of `want`: same language, and both the film or both a commentary.
fn same_sound<'a>(want: &StreamRow, other: &'a SourceView) -> Option<&'a StreamRow> {
    let fits: Vec<_> = audios(other)
        .into_iter()
        .filter(|a| same_language(a, want) && is_main_audio(a) == is_main_audio(want))
        .collect();
    // Two commentaries are two different ones.
    if !is_main_audio(want) {
        return fits.into_iter().find(|a| a.title == want.title);
    }
    fits.iter()
        .find(|a| a.channels == want.channels)
        .or(fits.first())
        .copied()
}

fn edition(name: &str) -> Option<String> {
    swiftly_naming::parse_video(
        &swiftly_naming::RelPath::new(name),
        &swiftly_naming::NamingContext::new(swiftly_naming::LibraryKind::Movies),
    )
    .edition
}
fn other_picture(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '&'))
        .filter(|w| OTHER_PICTURE.contains(w))
        .map(str::to_owned)
        .collect()
}

/// What the stored facts say: may `b` be the same cut as `a`? The sound decides in the end.
fn may_be_same(a: &SourceView, b: &SourceView) -> bool {
    let length = |s: &SourceView| {
        s.info
            .as_ref()
            .and_then(|i| i.duration_ms)
            .filter(|d| *d > 0)
    };
    let shape = |s: &SourceView| {
        let (w, h) = video(s)?.upright();
        let (w, h) = (f64::from(w?), f64::from(h?));
        (h > 0.0).then_some(w / h)
    };
    a.file.kind == FileKind::Video
        && b.file.kind == FileKind::Video
        && a.file.part_no.is_none()
        && b.file.part_no.is_none()
        && a.file.missing_since.is_none()
        && b.file.missing_since.is_none()
        && length(a)
            .zip(length(b))
            .is_some_and(|(x, y)| (x - y).abs() <= SAME_LENGTH_MS)
        && shape(a)
            .zip(shape(b))
            .is_some_and(|(x, y)| (x - y).abs() <= x * SAME_SHAPE)
        && edition(&a.file.name) == edition(&b.file.name)
        && other_picture(&a.file.name) == other_picture(&b.file.name)
}

/// Chapters speak against the same cut when there are as many of them at other places.
fn chapters_fit(a: &[(i64, Option<String>)], b: &[(i64, Option<String>)]) -> bool {
    a.len() != b.len()
        || a.iter()
            .zip(b)
            .all(|(x, y)| (x.0 - y.0).abs() <= SAME_CHAPTER_MS)
}

fn stamp(a: &SourceView, b: &SourceView) -> String {
    let (a, b) = if a.file.id <= b.file.id {
        (a, b)
    } else {
        (b, a)
    };
    format!(
        "{}:{}:{}:{}",
        a.file.size, a.file.mtime_ns, b.file.size, b.file.mtime_ns
    )
}

/// The steps worth converting to, in kbit/s, best first: below the smallest file there is.
fn live_below(lowest: Option<u32>, most: Option<u32>) -> Vec<u32> {
    const STEPS: [u32; 5] = [20_000, 8_000, 4_000, 2_000, 1_000];
    let most = most.unwrap_or(u32::MAX).min(LIVE_TOP_KBPS);
    STEPS
        .into_iter()
        .filter(|s| *s <= most && lowest.is_none_or(|l| s * 5 <= l * 4))
        .collect()
}

/// Best first, without what has more bytes for no bigger picture: going up there would cost the line and show nothing.
fn tidy(mut v: Vec<Level>) -> Vec<Level> {
    v.sort_by_key(|l| (l.kbps, l.height));
    let mut out: Vec<Level> = Vec::new();
    for l in v {
        match out.last() {
            Some(below) if l.height < below.height => {}
            Some(below)
                if l.height == below.height
                    && u64::from(l.kbps) * 4 < u64::from(below.kbps) * 5 =>
            {
                // Nearly the same as a copy of it: the file itself is the better one.
                if l.kind == LevelKind::Original {
                    out.pop();
                    out.push(l);
                }
            }
            _ => out.push(l),
        }
    }
    out.reverse();
    out
}

/// What a plan says about the levels of its film.
#[derive(Debug, Clone, Default)]
pub struct LevelPlan {
    pub levels: Vec<Level>,
    pub ask: LevelAsk,
    /// The list should be played now; else the file as it is (a line far above it) until somebody chooses.
    pub follow: bool,
}

impl LevelPlan {
    /// The level a player with this line begins on: the best it carries, else the smallest.
    pub fn start(&self, line: Option<u32>) -> Option<&Level> {
        let most = u64::from(line.unwrap_or(5_000)) * u64::from(LINE_SHARE);
        self.levels
            .iter()
            .find(|l| u64::from(l.kbps) * 100 <= most)
            .or(self.levels.last())
    }
}

impl Core {
    /// The levels of a session for a player that can move between them. `line`: what its line carries, if anybody knows.
    /// `plays`: the file plays as it is, without converting its picture.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_levels(
        &self,
        s: &Session,
        main: &SourceView,
        item: Id,
        caps: &swiftly_proto::v1::play::Capabilities,
        mut ask: LevelAsk,
        line: Option<u32>,
        plays: bool,
    ) -> Result<LevelPlan> {
        self.inner
            .levels_asked
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let has = |c: &str| caps.video_codecs.iter().any(|v| v == c);
        ask.hevc = has("hevc") || has("h265");
        ask.hdr = false;
        let row = self.visible_film(s, item)?;
        let mut levels = self.levels_of(s, &row, main, &ask)?;
        if caps.hdr {
            let bright = LevelAsk {
                hdr: true,
                ..ask.clone()
            };
            let other = self.levels_of(s, &row, main, &bright)?;
            // The side of the file that was chosen, unless the line cannot carry the smallest of it.
            let carries = |v: &[Level]| {
                v.last().is_some_and(|l| {
                    line.is_none_or(|k| {
                        u64::from(l.kbps) * 100 <= u64::from(k) * u64::from(LINE_SHARE)
                    })
                })
            };
            let first_bright = is_hdr(main);
            if (first_bright && carries(&other))
                || (!first_bright && levels.is_empty())
                || (!first_bright && !carries(&levels) && carries(&other))
            {
                levels = other;
                ask = bright;
            }
        }
        let own = kbps(main);
        let fast = line.is_some_and(|k| k >= FAST_LINE_KBPS && own.is_some_and(|o| k / 4 >= o));
        let as_it_is = levels.iter().any(|l| l.kind == LevelKind::Original);
        let follow = if as_it_is {
            levels.len() > 1 && !fast
        } else if plays {
            // It cannot be one of the levels (AV1, VP9): left only for a line that does not carry it.
            !levels.is_empty()
                && line
                    .zip(own)
                    .is_some_and(|(k, o)| u64::from(k) * u64::from(LINE_SHARE) < u64::from(o) * 100)
        } else {
            !levels.is_empty()
        };
        Ok(LevelPlan {
            follow,
            levels,
            ask,
        })
    }

    /// Every level `ask` allows, best first.
    fn levels_of(
        &self,
        s: &Session,
        row: &ItemRow,
        main: &SourceView,
        ask: &LevelAsk,
    ) -> Result<Vec<Level>> {
        if !self.transcoding_available() || video(main).is_none() || !main.disc_parts.is_empty() {
            return Ok(Vec::new());
        }
        let want = ask.audio.or_else(|| main.native_audio());
        let sound = audios(main).into_iter().find(|a| Some(a.idx) == want);
        let fits = |kbps: u32, height: Option<u32>| {
            ask.max_kbps.is_none_or(|m| kbps <= m)
                && ask.max_height.zip(height).is_none_or(|(m, h)| h <= m)
        };
        let aac = engine_ffmpeg::argv::AudioMode::Aac {
            channels: 2,
            bitrate: 192_000,
            max_rate: None,
        };
        let attrs =
            |src: &SourceView, video: engine_ffmpeg::argv::VideoMode, audio: Option<u32>| {
                crate::transcode::plan_attrs(
                    src.info.as_ref(),
                    &video,
                    &aac,
                    audio.and_then(|a| i32::try_from(a).ok()),
                    false,
                )
                .suffix()
            };
        let mut out = Vec::new();
        let mut add = |src: &SourceView, kind: LevelKind, audio: Option<u32>| {
            let (Some(v), Some(k)) = (video(src), kbps(src)) else {
                return;
            };
            let (width, height) = v.upright();
            if !copies(src, ask.hevc) || is_hdr(src) != ask.hdr || !fits(k, height) {
                return;
            }
            let hevc = v.codec.as_deref() == Some("hevc");
            out.push(Level {
                kind,
                file: src.file.id,
                width,
                height,
                kbps: k,
                hdr: ask.hdr,
                audio,
                attrs: attrs(src, engine_ffmpeg::argv::VideoMode::Copy { hevc }, audio),
            });
        };
        add(main, LevelKind::Original, want);
        for other in self.same_film(row, main)? {
            match sound {
                Some(a) => {
                    if let Some(b) = same_sound(a, &other) {
                        add(&other, LevelKind::File, Some(b.idx));
                    }
                }
                None => add(&other, LevelKind::File, None),
            }
        }
        if ask.hdr {
            return Ok(tidy(out));
        }
        let scaled = |h: u32| {
            let (w, full) = video(main).map_or((None, None), StreamRow::upright);
            w.zip(full)
                .filter(|(_, f)| *f > 0)
                .map(|(w, f)| (u64::from(w) * u64::from(h) / u64::from(f)) as u32 & !1)
        };
        // A prepared copy holds the sound the file starts with.
        if self.optimize_on() && want == main.native_audio() {
            for h in self.optimized_levels(main.file.id) {
                let k = crate::optimized::level_kbps(h);
                if fits(k, Some(h)) {
                    let mode = engine_ffmpeg::argv::VideoMode::H264 {
                        max_bitrate: k * 1000,
                        max_height: Some(h),
                    };
                    out.push(Level {
                        kind: LevelKind::Prepared,
                        file: main.file.id,
                        width: scaled(h),
                        height: Some(h),
                        kbps: k,
                        hdr: false,
                        audio: None,
                        attrs: attrs(main, mode, want),
                    });
                }
            }
        }
        let mut out = tidy(out);
        let may_convert = !ask.stored
            && self.transcoding_enabled()
            && s.user.policy.enable_transcoding
            && !crate::transcode::is_dv5(main);
        if may_convert {
            let lowest = out
                .last()
                .map(|l| l.kbps)
                .or_else(|| kbps(main).map(|k| k + k / 2));
            let (w, h) = video(main).map_or((None, None), StreamRow::upright);
            for k in live_below(lowest, ask.max_kbps) {
                let height = crate::fit::height_for(k * 1000, w, h, ask.max_height);
                let mode = engine_ffmpeg::argv::VideoMode::H264 {
                    max_bitrate: k * 1000,
                    max_height: height.or(ask.max_height),
                };
                out.push(Level {
                    kind: LevelKind::Live,
                    file: main.file.id,
                    width: height.and_then(scaled).or(w),
                    height: height.or(h),
                    kbps: k,
                    hdr: false,
                    audio: want,
                    attrs: attrs(main, mode, want),
                });
            }
        }
        Ok(out)
    }

    /// The other files of `row` that were found to be the same cut as `main`. What was not compared yet is compared now, in the
    /// background: until then it is a version.
    fn same_film(&self, row: &ItemRow, main: &SourceView) -> Result<Vec<SourceView>> {
        if row.files.len() < 2 {
            return Ok(Vec::new());
        }
        let Some(repo) = self.inner.optimized.as_ref() else {
            return Ok(Vec::new());
        };
        let sources = self.sources_of(row)?;
        if are_parts(&sources) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for other in sources {
            if other.file.id == main.file.id || !may_be_same(main, &other) {
                continue;
            }
            match repo.same_cut(main.file.id, other.file.id)? {
                Some(c) if c.stamp == stamp(main, &other) => {
                    if c.same {
                        out.push(other);
                    }
                }
                _ => self.compare_later(main.clone(), other),
            }
        }
        Ok(out)
    }

    /// Looks whether the files of a title are the same cut, before somebody plays it. Costs nothing once it is known.
    pub fn compare_files(&self, row: &ItemRow) {
        let asked = self
            .inner
            .levels_asked
            .load(std::sync::atomic::Ordering::Relaxed);
        if !asked || row.files.len() < 2 || self.inner.transcoder.is_none() {
            return;
        }
        if let Ok(Some(first)) = self.sources_of(row).map(|v| v.into_iter().next()) {
            let _ = self.same_film(row, &first);
        }
    }

    fn compare_later(&self, a: SourceView, b: SourceView) {
        let pair = if a.file.id <= b.file.id {
            (a.file.id, b.file.id)
        } else {
            (b.file.id, a.file.id)
        };
        let busy = |c: &Core| {
            c.inner
                .cut_checks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&pair)
        };
        if busy(self) {
            return;
        }
        {
            let mut m = self
                .inner
                .cut_checks
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            // A title with very many files is no reason for very many threads.
            if m.len() >= 8 || !m.insert(pair) {
                return;
            }
        }
        let core = self.clone();
        let started = std::thread::Builder::new()
            .name("same-cut".into())
            .spawn(move || {
                // One after the other: it reads the same disk a film may play from.
                static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
                let one = ONE.lock().unwrap_or_else(|p| p.into_inner());
                if let Err(e) = core.compare_now(&a, &b) {
                    tracing::warn!(error = %e, "two files of a title could not be compared");
                }
                drop(one);
                core.inner
                    .cut_checks
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&pair);
            });
        if started.is_err() {
            self.inner
                .cut_checks
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&pair);
        }
    }

    fn compare_now(&self, a: &SourceView, b: &SourceView) -> Result<()> {
        let (Some(repo), Some(ffmpeg)) = (self.inner.optimized.as_ref(), self.ffmpeg_path()) else {
            return Ok(());
        };
        let length = a.info.as_ref().and_then(|i| i.duration_ms).unwrap_or(0);
        // The language both have, the film's own sound first.
        let (tracks, others) = (audios(a), audios(b));
        let pair = tracks
            .iter()
            .filter(|t| is_main_audio(t))
            .find_map(|t| Some((*t, same_sound(t, b)?)));
        let found = match pair {
            // Without a common sound no person could change between them; without any, nothing proves the cut.
            None => Some(engine_ffmpeg::samecut::Cut {
                same: false,
                shift_ms: 0,
            }),
            Some(_)
                if !chapters_fit(
                    &self.r().files.chapters(a.file.id)?,
                    &self.r().files.chapters(b.file.id)?,
                ) =>
            {
                Some(engine_ffmpeg::samecut::Cut {
                    same: false,
                    shift_ms: 0,
                })
            }
            Some((x, y)) => {
                let pos = |v: &[&StreamRow], s: &StreamRow| {
                    v.iter().position(|t| t.idx == s.idx).unwrap_or(0) as u32
                };
                let (pa, pb) = (self.inside(a)?, self.inside(b)?);
                engine_ffmpeg::samecut::compare(
                    &ffmpeg,
                    engine_ffmpeg::samecut::Side {
                        input: &pa,
                        audio_pos: pos(&tracks, x),
                    },
                    engine_ffmpeg::samecut::Side {
                        input: &pb,
                        audio_pos: pos(&others, y),
                    },
                    length,
                )
            }
        };
        let Some(cut) = found else { return Ok(()) };
        repo.set_same_cut(
            a.file.id,
            b.file.id,
            SameCut {
                stamp: stamp(a, b),
                same: cut.same,
                shift_ms: cut.shift_ms,
                checked_at: self.now(),
            },
        )
    }

    /// The path of a file, opened inside its library once.
    fn inside(&self, src: &SourceView) -> Result<std::path::PathBuf> {
        let dir = self
            .r()
            .dirs
            .get(src.file.dir_id)?
            .ok_or(EngineError::NotFound)?;
        let lib = self.r().libraries.get(dir.library)?;
        Ok(crate::safefile::open_inside(&dir.path.join(&src.file.name), &lib.roots, None)?.path)
    }

    /// `master.m3u8` of all levels.
    pub fn levels_master_signed(&self, play: &str, sig: &str, ask: &LevelAsk) -> Result<String> {
        let (session, s) = self.verify_signed(play, sig)?;
        let row = self.visible_film(&s, session.item)?;
        let main = self.pick_source(&row, Some(session.file))?;
        let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        let mut levels = self.levels_of(&s, &row, &main, ask)?;
        if let Some(n) = levels.iter().position(|l| Some(l.kbps) == ask.first_kbps) {
            levels[..=n].rotate_right(1);
        }
        for l in levels {
            let at = format!("/swiftly/v1/play/{}", session.id);
            let url = match l.kind {
                LevelKind::Original | LevelKind::File => {
                    let audio = l.audio.map(|a| format!("&audio={a}")).unwrap_or_default();
                    format!("{at}/levels/{}/main.m3u8?sig={sig}{audio}", l.file)
                }
                LevelKind::Prepared => format!(
                    "{at}/optimized/{}p/index.m3u8?sig={sig}",
                    l.height.unwrap_or(0)
                ),
                LevelKind::Live => {
                    let p = TranscodeParams {
                        max_kbps: Some(l.kbps),
                        max_height: ask.max_height,
                        audio_index: l.audio.and_then(|a| i32::try_from(a).ok()),
                        start_ms: ask.start_ms,
                        ..TranscodeParams::default()
                    };
                    format!("{at}/transcode/main.m3u8{}", p.suffix(sig))
                }
            };
            let bps = u64::from(l.kbps) * 1000;
            out.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={bps},AVERAGE-BANDWIDTH={bps}{}\n{url}\n",
                l.attrs
            ));
        }
        if let Some(repo) = self.inner.optimized.as_ref().filter(|_| self.optimize_on()) {
            let _ = repo.mark_used(session.file, self.now());
        }
        Ok(out)
    }

    /// The signed session behind a file that plays as a level: its picture as it is, its sound as AAC like every other level.
    pub fn file_level_signed(
        &self,
        play: &str,
        sig: &str,
        file: Id,
        audio: Option<i32>,
    ) -> Result<(Session, Id, TranscodeReq)> {
        let (session, s) = self.verify_signed(play, sig)?;
        Ok((
            s,
            session.item,
            TranscodeReq {
                media_source: Some(file),
                play_session: session.id,
                video: Some(Vid::Copy),
                audio: Some(Aud::Aac),
                audio_index: audio,
                level: Some(file_level(file)),
                ..TranscodeReq::default()
            },
        ))
    }

    pub fn file_level_playlist_signed(
        &self,
        play: &str,
        sig: &str,
        file: Id,
        audio: Option<i32>,
    ) -> Result<String> {
        let (s, item, req) = self.file_level_signed(play, sig, file, audio)?;
        let info = self.transcode_open(&s, item, &req)?;
        let audio = audio.map(|a| format!("&audio={a}")).unwrap_or_default();
        Ok(engine_ffmpeg::playlist(
            &info.plan,
            "hls1/main/",
            &format!("?sig={sig}{audio}"),
        ))
    }

    /// Finds the cut points of the files a player may change to, so that a change does not wait for them.
    pub fn warm_levels(&self, s: &Session, item: Id, levels: &[Level]) {
        for l in levels.iter().filter(|l| l.kind == LevelKind::File) {
            if let Ok((file, _)) = self.resolve_file(s, item, Some(l.file)) {
                self.warm_index(&file);
            }
        }
    }

    /// The network a request came from, without its address: the same person from the same place gives the same word.
    fn network_word(user: Id, from: &str) -> String {
        let mut h = blake3::Hasher::new();
        h.update(user.as_bytes());
        h.update(from.as_bytes());
        h.finalize().to_hex()[..16].to_owned()
    }

    /// Keeps what the line of a person carried, measured by the player from the pieces of a film. Written only when it is news.
    pub fn line_record(&self, user: Id, from: &str, kbps: u32) {
        let Some(repo) = self.inner.optimized.as_ref().filter(|_| kbps > 0) else {
            return;
        };
        let (net, now) = (Self::network_word(user, from), self.now());
        let old = repo.line_speed(user, &net).ok().flatten();
        let news = old.is_none_or(|(at, k)| now - at > 600_000 || k.abs_diff(kbps) > k / 5);
        if news {
            let _ = repo.set_line_speed(user, &net, kbps, now);
            self.bandwidth_record(user, u64::from(kbps) * 1250, 10_000_000);
        }
    }

    /// What the line of this person carried from this network the last time, if that is not long ago.
    pub fn line_of(&self, user: Id, from: &str) -> Option<u32> {
        let (at, kbps) = self
            .inner
            .optimized
            .as_ref()?
            .line_speed(user, &Self::network_word(user, from))
            .ok()??;
        (self.now() - at <= crate::optimized::SEEN_SLOW_MS).then_some(kbps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(kind: LevelKind, kbps: u32, height: u32) -> Level {
        Level {
            kind,
            file: Id::from_bytes([1; 16]),
            width: Some(height * 16 / 9),
            height: Some(height),
            kbps,
            hdr: false,
            audio: None,
            attrs: String::new(),
        }
    }

    #[test]
    fn what_has_more_bytes_for_no_bigger_picture_is_no_level() {
        let v = tidy(vec![
            level(LevelKind::Original, 40_000, 2160),
            level(LevelKind::File, 1_800, 720),
            level(LevelKind::Prepared, 2_128, 720),
            level(LevelKind::File, 9_000, 1080),
        ]);
        let got: Vec<_> = v.iter().map(|l| (l.kind, l.kbps)).collect();
        assert_eq!(
            got,
            [
                (LevelKind::Original, 40_000),
                (LevelKind::File, 9_000),
                (LevelKind::File, 1_800)
            ]
        );
    }

    #[test]
    fn converting_begins_below_what_lies_there() {
        assert_eq!(live_below(Some(1_770), None), [1_000]);
        assert_eq!(live_below(Some(10_169), None), [8_000, 4_000, 2_000, 1_000]);
        assert_eq!(live_below(Some(10_169), Some(4_000)), [4_000, 2_000, 1_000]);
        assert!(live_below(Some(900), None).is_empty());
    }

    #[test]
    fn chapters_at_other_places_are_another_cut() {
        let at = |v: &[i64]| v.iter().map(|ms| (*ms, None)).collect::<Vec<_>>();
        assert!(chapters_fit(&at(&[0, 60_000]), &at(&[0, 60_040])));
        assert!(!chapters_fit(&at(&[0, 60_000]), &at(&[0, 75_000])));
        // One file has none, or others: they say nothing.
        assert!(chapters_fit(&at(&[0, 60_000]), &[]));
    }

    #[test]
    fn a_line_begins_on_what_it_carries() {
        let plan = LevelPlan {
            levels: vec![
                level(LevelKind::Original, 10_000, 1080),
                level(LevelKind::File, 1_800, 720),
                level(LevelKind::Live, 1_000, 480),
            ],
            ask: LevelAsk::default(),
            follow: true,
        };
        let kbps = |line| plan.start(line).map(|l| l.kbps);
        assert_eq!(kbps(Some(50_000)), Some(10_000));
        assert_eq!(kbps(Some(4_000)), Some(1_800));
        assert_eq!(kbps(Some(500)), Some(1_000));
    }

    #[test]
    fn the_address_of_a_list_says_only_what_differs() {
        let ask = LevelAsk {
            hevc: true,
            stored: true,
            max_kbps: Some(4_000),
            ..LevelAsk::default()
        };
        assert_eq!(ask.suffix("s"), "?sig=s&hevc=1&maxKbps=4000&stored=1");
    }
}
