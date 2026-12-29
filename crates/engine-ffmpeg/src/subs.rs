//! Subtitles (ARCHITECTURE.md 2.6, SECURITY.md 2.5/2.6/2.18): sidecar files next to a video, the
//! SRT to WebVTT converter, and the one-run extraction of every text track of a file.
//!
//! Names of cache files come from integers only (`<stream index>.vtt`), never from file or
//! attachment names. Every subtitle file and every output is capped at [`MAX_SUB_BYTES`].

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::argv::{file_arg, s};

/// Largest subtitle file we read, and largest WebVTT we write.
pub const MAX_SUB_BYTES: u64 = 10 * 1024 * 1024;
/// Most sidecar files taken from one folder per video.
pub const MAX_SIDECARS: usize = 64;
/// Size limit of the whole `<cache>/subs` folder; the oldest extractions go first.
pub const CACHE_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
/// Demuxers allowed for a subtitle file given to ffmpeg.
const SUB_FORMATS: &str = "ass,srt,webvtt";

/// What a subtitle file or track is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubFormat {
    Srt,
    Vtt,
    Ass,
}

impl SubFormat {
    pub fn from_ext(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "srt" => Some(Self::Srt),
            "vtt" => Some(Self::Vtt),
            "ass" | "ssa" => Some(Self::Ass),
            _ => None,
        }
    }

    /// The codec word a Jellyfin client expects for an external file.
    pub fn codec(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "webvtt",
            Self::Ass => "ass",
        }
    }
}

/// Text codecs ffmpeg can turn into WebVTT. Everything else is an image or unknown codec.
pub fn is_text_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "subrip" | "srt" | "ass" | "ssa" | "webvtt" | "vtt" | "mov_text" | "text" | "microdvd"
    )
}

/// Bitmap codecs: PGS, VobSub, DVB. They can only be played as they are or burned in.
pub fn is_image_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "hdmv_pgs_subtitle"
            | "pgssub"
            | "dvd_subtitle"
            | "dvdsub"
            | "dvb_subtitle"
            | "dvbsub"
            | "xsub"
    )
}

/// One subtitle file found next to a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidecar {
    pub path: PathBuf,
    pub format: SubFormat,
    pub language: Option<String>,
    pub title: Option<String>,
    pub forced: bool,
    pub default: bool,
    pub hearing_impaired: bool,
}

fn lang_token(t: &str) -> bool {
    (2..=3).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Subtitle files named like the video (`Movie.srt`, `Movie.en.forced.srt`, `Movie.de.sdh.ass`)
/// in the same folder. Symlinks, other folders, oversized files and unknown extensions are not
/// listed. Sorted by file name, so the stream indices stay stable.
pub fn find_sidecars(video: &Path) -> Vec<Sidecar> {
    let (Some(dir), Some(stem)) = (
        video.parent(),
        video
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_lowercase),
    ) else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Ok(name) = e.file_name().into_string() else {
            continue;
        };
        let lower = name.to_lowercase();
        let Some(rest) = lower.strip_prefix(&stem).filter(|r| r.starts_with('.')) else {
            continue;
        };
        let Some((tags, ext)) = rest[1..].rsplit_once('.').or(Some(("", &rest[1..]))) else {
            continue;
        };
        let Some(format) = SubFormat::from_ext(ext) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SUB_BYTES {
            continue;
        }
        let (mut language, mut forced, mut default, mut hi) = (None, false, false, false);
        let mut title = Vec::new();
        for t in tags.split('.').filter(|t| !t.is_empty()) {
            match t {
                "forced" => forced = true,
                "default" => default = true,
                "sdh" | "hi" | "cc" => hi = true,
                t if language.is_none() && lang_token(t) => language = Some(t.to_owned()),
                t => title.push(t.to_owned()),
            }
        }
        out.push((
            name,
            Sidecar {
                path: e.path(),
                format,
                language,
                title: (!title.is_empty()).then(|| title.join(" ")),
                forced,
                default,
                hearing_impaired: hi,
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, s)| s).take(MAX_SIDECARS).collect()
}

/// Windows-1252 0x80..=0x9F, where it differs from Latin-1 (quotes, dashes, the euro sign).
#[rustfmt::skip]
const CP1252_HIGH: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// Text of a subtitle file: UTF-8 or UTF-16 with a byte order mark (removed), UTF-8 without one,
/// else Windows-1252.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], unit: fn([u8; 2]) -> u16| -> String {
        char::decode_utf16(b.as_chunks::<2>().0.iter().map(|p| unit(*p)))
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    if let Some(b) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(b, u16::from_le_bytes);
    }
    if let Some(b) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(b, u16::from_be_bytes);
    }
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(b) {
        Ok(t) => t.to_owned(),
        Err(_) => b
            .iter()
            .map(|&c| match c {
                0x80..=0x9F => CP1252_HIGH[usize::from(c - 0x80)],
                _ => char::from(c),
            })
            .collect(),
    }
}

/// SRT (or WebVTT) to WebVTT. Output is at most [`MAX_SUB_BYTES`]: later cues are dropped.
/// Never panics; unknown lines are kept as cue text.
pub fn srt_to_vtt(input: &[u8]) -> String {
    let take = usize::try_from(MAX_SUB_BYTES)
        .unwrap_or(usize::MAX)
        .min(input.len());
    let text = decode(&input[..take])
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let cap = usize::try_from(MAX_SUB_BYTES).unwrap_or(usize::MAX);
    let mut out = String::with_capacity(text.len() + 16);
    out.push_str("WEBVTT\n\n");
    let mut lines = text.lines().peekable();
    if lines
        .peek()
        .is_some_and(|l| l.trim_start().starts_with("WEBVTT"))
    {
        lines.next();
    }
    for line in lines {
        if out.len() + line.len() + 1 > cap {
            break;
        }
        if line.contains("-->") {
            let (a, b) = line.split_once("-->").unwrap_or((line, ""));
            out.push_str(&format!("{} --> {}\n", fix_time(a), fix_time_with_rest(b)));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// WebVTT to SRT for clients that ask for `Stream.srt`: header and cue settings dropped, timing
/// commas, cues numbered. Capped like the rest.
pub fn vtt_to_srt(vtt: &str) -> String {
    let cap = usize::try_from(MAX_SUB_BYTES).unwrap_or(usize::MAX);
    let mut out = String::new();
    let mut n = 0u32;
    for block in vtt.replace("\r\n", "\n").split("\n\n") {
        let Some(pos) = block.lines().position(|l| l.contains("-->")) else {
            continue;
        };
        let all: Vec<&str> = block.lines().collect();
        let (a, b) = all[pos].split_once("-->").unwrap_or(("", ""));
        let end = b.split_whitespace().next().unwrap_or("");
        let text = all[pos + 1..].join("\n");
        n += 1;
        let cue = format!(
            "{n}\n{} --> {}\n{text}\n\n",
            fix_time(a).replace('.', ","),
            fix_time(end).replace('.', ",")
        );
        if out.len() + cue.len() > cap {
            break;
        }
        out.push_str(&cue);
    }
    out
}

/// `00:01:02,500` to `00:01:02.500`; a missing hour part is added (`01:02,500`).
fn fix_time(t: &str) -> String {
    let t = t.trim().replace(',', ".");
    let colons = t.matches(':').count();
    if colons == 1 { format!("00:{t}") } else { t }
}

/// The end time may be followed by cue settings (`align:start`); only the time is touched.
fn fix_time_with_rest(b: &str) -> String {
    let b = b.trim();
    match b.split_once(char::is_whitespace) {
        Some((t, rest)) => format!("{} {}", fix_time(t), rest.trim()),
        None => fix_time(b),
    }
}

/// ffmpeg arguments that write each `(stream index, output)` as WebVTT in one run.
pub fn build_extract_argv(input: &Path, tracks: &[(u32, PathBuf)]) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::FORMAT_WHITELIST),
        s("-i"),
        file_arg(input),
    ];
    for (idx, out) in tracks {
        a.extend([
            s("-map"),
            s(format!("0:{idx}")),
            s("-c:s"),
            s("webvtt"),
            s("-f"),
            s("webvtt"),
            s("-y"),
            s("-fs"),
            s(MAX_SUB_BYTES.to_string()),
            file_arg(out),
        ]);
    }
    a
}

/// ffmpeg arguments that turn a standalone subtitle file (ASS) into WebVTT.
pub fn build_convert_argv(input: &Path, out: &Path) -> Vec<OsString> {
    vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(SUB_FORMATS),
        s("-i"),
        file_arg(input),
        s("-map"),
        s("0:0"),
        s("-c:s"),
        s("webvtt"),
        s("-f"),
        s("webvtt"),
        s("-y"),
        s("-fs"),
        s(MAX_SUB_BYTES.to_string()),
        file_arg(out),
    ]
}

/// A track as it is in the file, for a player that draws it itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFormat {
    /// Advanced SubStation Alpha text (every text track is turned into it).
    Ass,
    /// Presentation Graphic Stream (`.sup`), copied as it is.
    Sup,
}

impl RawFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Ass => "ass",
            Self::Sup => "sup",
        }
    }
}

/// Cache file of one raw track: `<dir>/<index>.ass` or `<index>.sup`.
pub fn raw_path(dir: &Path, index: u32, f: RawFormat) -> PathBuf {
    dir.join(format!("{index}.{}", f.ext()))
}

/// Cache file of one attachment (a font): `<dir>/font-<index>`. The name comes from the index
/// only, never from the file name inside the MKV.
pub fn font_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("font-{index}"))
}

/// ffmpeg arguments that write track `index` as ASS text or as a copied PGS `.sup` file.
pub fn build_raw_argv(input: &Path, index: u32, f: RawFormat, out: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::FORMAT_WHITELIST),
        s("-i"),
        file_arg(input),
        s("-map"),
        s(format!("0:{index}")),
    ];
    match f {
        RawFormat::Ass => a.extend([s("-c:s"), s("ass"), s("-f"), s("ass")]),
        RawFormat::Sup => a.extend([s("-c:s"), s("copy"), s("-f"), s("sup")]),
    }
    a.extend([
        s("-y"),
        s("-fs"),
        s(MAX_SUB_BYTES.to_string()),
        file_arg(out),
    ]);
    a
}

/// ffmpeg arguments that dump attachment stream `index` to `out`. ffmpeg then stops because no
/// output is left to write: the dump is checked by the file, not by the exit code.
pub fn build_dump_argv(input: &Path, index: u32, out: &Path) -> Vec<OsString> {
    vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::FORMAT_WHITELIST),
        s("-y"),
        s(format!("-dump_attachment:{index}")),
        file_arg(out),
        s("-i"),
        file_arg(input),
    ]
}

/// Writes track `index` of `input` to its cache file in `dir` (once; later calls find it).
/// `None` when ffmpeg failed or the result is empty.
pub fn extract_raw(
    ffmpeg: &Path,
    input: &Path,
    dir: &Path,
    index: u32,
    f: RawFormat,
) -> Option<PathBuf> {
    let out = raw_path(dir, index, f);
    if std::fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
        return Some(out);
    }
    std::fs::create_dir_all(dir).ok()?;
    // Written under a temporary name, then renamed: a half file is never served.
    let tmp = dir.join(format!("{index}.{}.part", f.ext()));
    let _ = std::fs::remove_file(&tmp);
    let ok = run(ffmpeg, dir, build_raw_argv(input, index, f, &tmp));
    let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
    if ok && size > 0 && size <= MAX_SUB_BYTES && std::fs::rename(&tmp, &out).is_ok() {
        return Some(out);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

/// Largest font file served.
pub const MAX_FONT_BYTES: u64 = 16 * 1024 * 1024;

/// Writes attachment `index` of `input` to its cache file in `dir`.
pub fn extract_font(ffmpeg: &Path, input: &Path, dir: &Path, index: u32) -> Option<PathBuf> {
    let out = font_path(dir, index);
    if std::fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
        return Some(out);
    }
    std::fs::create_dir_all(dir).ok()?;
    let tmp = dir.join(format!("font-{index}.part"));
    let _ = std::fs::remove_file(&tmp);
    let _ = run(ffmpeg, dir, build_dump_argv(input, index, &tmp));
    let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
    if size > 0 && size <= MAX_FONT_BYTES && std::fs::rename(&tmp, &out).is_ok() {
        return Some(out);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

/// Cache file of one extracted track: `<dir>/<index>.vtt`.
pub fn track_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("{index}.vtt"))
}

/// Wall-clock limit of one ffmpeg run over a subtitle file. A whole-file demux pass of a very big
/// MKV (80 GB) at idle IO priority can take half an hour on a busy NAS disk.
const RUN_LIMIT: Duration = Duration::from_secs(3600);

pub(crate) fn have_tool(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
}

/// The command that runs `ffmpeg` at the lowest CPU and disk priority: `ionice -c3 nice -n19
/// ffmpeg`, each wrapper only when `has` finds that tool. A subtitle extraction reads the whole
/// file (an MKV interleaves its tracks), so it must never compete with a stream that is playing.
pub(crate) fn low_priority_command(
    ffmpeg: &Path,
    has: impl Fn(&str) -> bool,
) -> std::process::Command {
    let mut wrappers: Vec<(&str, &[&str])> = Vec::new();
    if has("ionice") {
        wrappers.push(("ionice", &["-c", "3"]));
    }
    if has("nice") {
        wrappers.push(("nice", &["-n", "19"]));
    }
    let mut it = wrappers.into_iter();
    let Some((first, args)) = it.next() else {
        return std::process::Command::new(ffmpeg);
    };
    let mut cmd = std::process::Command::new(first);
    cmd.args(args);
    for (w, a) in it {
        cmd.arg(w).args(a);
    }
    cmd.arg(ffmpeg);
    cmd
}

fn run(ffmpeg: &Path, cwd: &Path, argv: Vec<OsString>) -> bool {
    let mut cmd = low_priority_command(ffmpeg, have_tool);
    crate::proc::clean_env(&mut cmd);
    cmd.current_dir(cwd);
    cmd.args(argv);
    crate::keyframes::run_capped(&mut cmd, RUN_LIMIT, 1 << 16).is_some()
}

/// Extracts every `(index, _)` track of `input` into `dir` in ONE ffmpeg run (one read pass over
/// the file, however many tracks). Outputs over the size cap are deleted. Returns the indices
/// that exist afterwards.
pub fn extract_tracks(ffmpeg: &Path, input: &Path, dir: &Path, indices: &[u32]) -> Vec<u32> {
    extract_tracks_ctl(ffmpeg, input, dir, indices, None, None)
}

/// [`extract_tracks`] for the background job: the run is killed when `stop` is set and paused
/// (SIGSTOP) while `pause` is set (somebody plays); paused time does not count against the limit.
/// A run that was cut off leaves no track.
pub fn extract_tracks_ctl(
    ffmpeg: &Path,
    input: &Path,
    dir: &Path,
    indices: &[u32],
    stop: Option<&AtomicBool>,
    pause: Option<&AtomicBool>,
) -> Vec<u32> {
    if indices.is_empty() || std::fs::create_dir_all(dir).is_err() {
        return Vec::new();
    }
    let tracks: Vec<(u32, PathBuf)> = indices.iter().map(|i| (*i, track_path(dir, *i))).collect();
    let mut cmd = low_priority_command(ffmpeg, have_tool);
    crate::proc::clean_env(&mut cmd);
    cmd.current_dir(dir);
    cmd.args(build_extract_argv(input, &tracks));
    let run = crate::keyframes::run_to_end(&mut cmd, RUN_LIMIT, 1 << 16, stop, pause);
    if matches!(run, crate::keyframes::Run::Cut) {
        // Half a track must not pass for the whole one: its lines would end in mid-film.
        for (_, p) in &tracks {
            let _ = std::fs::remove_file(p);
        }
        return Vec::new();
    }
    let mut ok = Vec::new();
    for (i, p) in tracks {
        match std::fs::metadata(&p) {
            Ok(m) if m.len() > MAX_SUB_BYTES => {
                let _ = std::fs::remove_file(&p);
            }
            Ok(m) if m.is_file() => ok.push(i),
            _ => {}
        }
    }
    ok
}

/// Folders whose whole-file extraction runs right now (background job or on-demand): one run per
/// file, whoever starts it.
fn running() -> &'static Mutex<HashSet<PathBuf>> {
    static R: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Folders whose on-demand run failed lately, so a broken file is not retried on every request.
fn failed() -> &'static Mutex<HashMap<PathBuf, Instant>> {
    static F: OnceLock<Mutex<HashMap<PathBuf, Instant>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How long a failed on-demand extraction is not tried again.
const RETRY_AFTER_FAIL: Duration = Duration::from_secs(600);
/// At most this many on-demand extractions at once (each reads a whole file at idle priority).
const MAX_ON_DEMAND: usize = 2;
static ON_DEMAND: AtomicUsize = AtomicUsize::new(0);

/// The right to extract one folder; released on drop.
pub struct Claim(PathBuf);

impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut r) = running().lock() {
            r.remove(&self.0);
        }
    }
}

/// Takes the folder's extraction slot; `None` when a run for it is already going.
pub fn claim(folder: &Path) -> Option<Claim> {
    let mut r = running().lock().ok()?;
    r.insert(folder.to_path_buf())
        .then(|| Claim(folder.to_path_buf()))
}

/// Whether the whole-file extraction of `folder` runs right now.
pub fn is_running(folder: &Path) -> bool {
    running().lock().is_ok_and(|r| r.contains(folder))
}

fn extract_claimed(
    ffmpeg: &Path,
    input: &Path,
    folder: &Path,
    texts: &[u32],
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), &'static str> {
    std::fs::create_dir_all(folder).map_err(|_| "cache folder")?;
    if !texts.is_empty() {
        let done = extract_tracks_ctl(ffmpeg, input, folder, texts, Some(stop), Some(pause));
        if stop.load(Ordering::SeqCst) {
            return Err("interrupted");
        }
        if done.is_empty() {
            return Err("no track could be extracted");
        }
    }
    std::fs::write(done_marker(folder), b"1").map_err(|_| "marker")
}

/// The whole-file extraction of one file into `folder`, then the `done` marker. Without text
/// tracks the marker comes at once. A run that `stop` ended, or that wrote no track at all,
/// leaves no marker (`Err`), so the job is tried again and requests keep using quick slices.
/// When an on-demand run of the same folder is going, this waits for it instead of reading the
/// file a second time.
pub fn extract_file(
    ffmpeg: &Path,
    input: &Path,
    folder: &Path,
    texts: &[u32],
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), &'static str> {
    loop {
        if let Some(_c) = claim(folder) {
            if done_marker(folder).exists() {
                return Ok(());
            }
            return extract_claimed(ffmpeg, input, folder, texts, stop, pause);
        }
        if stop.load(Ordering::SeqCst) {
            return Err("interrupted");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Starts the whole-file extraction for a user who is playing right now: at once, not held by the
/// night window or the play pause (it serves that user), but at the lowest CPU and disk priority
/// like the job. One run per folder (the background job and other requests share it), at most
/// [`MAX_ON_DEMAND`] at a time, and a file that failed lately is left alone for ten minutes.
/// Returns true when a run was started by this call.
pub fn start_on_demand(ffmpeg: PathBuf, input: PathBuf, folder: PathBuf, texts: Vec<u32>) -> bool {
    if done_marker(&folder).exists() {
        return false;
    }
    if let Ok(mut f) = failed().lock() {
        f.retain(|_, t| t.elapsed() < RETRY_AFTER_FAIL);
        if f.contains_key(&folder) {
            return false;
        }
    }
    if ON_DEMAND
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < MAX_ON_DEMAND).then_some(n + 1)
        })
        .is_err()
    {
        return false;
    }
    let Some(claim) = claim(&folder) else {
        ON_DEMAND.fetch_sub(1, Ordering::SeqCst);
        return false;
    };
    let spawned = std::thread::Builder::new()
        .name("subs-on-demand".into())
        .spawn(move || {
            let never = AtomicBool::new(false);
            let r = extract_claimed(&ffmpeg, &input, &folder, &texts, &never, &never);
            if r.is_err()
                && let Ok(mut f) = failed().lock()
            {
                f.insert(folder.clone(), Instant::now());
            }
            if r.is_ok()
                && let Some(root) = folder.parent()
            {
                prune(root, CACHE_LIMIT_BYTES, &folder);
            }
            drop(claim);
            ON_DEMAND.fetch_sub(1, Ordering::SeqCst);
        })
        .is_ok();
    if !spawned {
        ON_DEMAND.fetch_sub(1, Ordering::SeqCst);
    }
    spawned
}

/// `<cache>/subs/<file id>-<size>-<mtime>`: where the tracks of one file version live. The name
/// comes from the row id and two integers only, never from a file name.
pub fn cache_folder(cache: &Path, file_id: &str, size: u64, mtime_ns: u128) -> PathBuf {
    cache
        .join("subs")
        .join(format!("{file_id}-{size:x}-{mtime_ns:x}"))
}

/// The marker that says the whole-file extraction of the folder's file ran to its end.
pub fn done_marker(folder: &Path) -> PathBuf {
    folder.join("done")
}

/// Largest slice of the timeline one quick pass may take.
const WINDOW_MAX_S: u64 = 3600;
/// How far before the playhead a quick pass starts, so a cue that is still on screen is in it.
pub const WINDOW_LOOKBACK_S: u64 = 20;
/// Wall-clock limit of one quick pass.
const WINDOW_LIMIT: Duration = Duration::from_secs(20);

/// ffmpeg arguments for ONE track over the timeline `[from_s, to_s)` as WebVTT on stdout. The
/// seek goes through the container index, so only that slice of the file is read; `-copyts` keeps
/// the cue times absolute (they match the whole-file extraction), `-to` is then absolute too.
pub fn build_window_argv(
    input: &Path,
    index: u32,
    from_s: u64,
    to_s: u64,
    fast_probe: bool,
) -> Vec<OsString> {
    let mut a = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::FORMAT_WHITELIST),
        s("-ss"),
        s(from_s.to_string()),
        s("-copyts"),
        s("-i"),
        file_arg(input),
        s("-map"),
        s(format!("0:{index}")),
        s("-to"),
        s(to_s.to_string()),
        s("-c:s"),
        s("webvtt"),
        s("-f"),
        s("webvtt"),
        s("-fs"),
        s(MAX_SUB_BYTES.to_string()),
        s("pipe:1"),
    ];
    if fast_probe {
        // The track list of MKV/MP4 is in the header; reading 5 s of the file to guess it again
        // is most of the wait on a slow disk (1.4 s -> 0.6 s at 110 MB/s).
        a.splice(
            0..0,
            [s("-probesize"), s("65536"), s("-analyzeduration"), s("0")],
        );
    }
    a
}

/// The cues of one track that start in `[from_s, to_s)`, as a WebVTT document; `None` when the
/// run failed. Normal priority: this answers a request that waits, and it reads only a slice.
pub fn extract_window(
    ffmpeg: &Path,
    input: &Path,
    index: u32,
    from_s: u64,
    to_s: u64,
) -> Option<String> {
    // Short probing first; a container that needs the longer probe (MPEG-TS) gets a second run.
    [true, false].into_iter().find_map(|fast| {
        let mut cmd = std::process::Command::new(ffmpeg);
        crate::proc::clean_env(&mut cmd);
        cmd.args(build_window_argv(input, index, from_s, to_s, fast));
        crate::keyframes::run_capped(&mut cmd, WINDOW_LIMIT, MAX_SUB_BYTES as usize)
            .filter(|o| o.starts_with(b"WEBVTT"))
            .map(|o| String::from_utf8_lossy(&o).into_owned())
    })
}

/// Longest slice (seconds) that fits in `left` when a slice of `done_s` seconds took `took`
/// (which includes the fixed start-up cost, so this errs short). Zero when nothing fits.
pub fn next_window_secs(took: Duration, done_s: u64, left: Duration) -> u64 {
    if left < Duration::from_millis(250) {
        return 0;
    }
    let per_s = took.as_secs_f64() / done_s.max(1) as f64;
    if per_s <= 0.0 {
        return WINDOW_MAX_S;
    }
    ((left.as_secs_f64() * 0.5 / per_s) as u64).min(WINDOW_MAX_S)
}

/// Joins WebVTT documents of consecutive slices into one: one header, every cue block once. A
/// slice starts at the container index entry before its time, so a cue near the border can come
/// out of both neighbours; identical blocks are dropped.
pub fn merge_vtt(parts: &[String]) -> String {
    let mut out = String::from("WEBVTT\n\n");
    let mut seen = std::collections::HashSet::new();
    for p in parts {
        let text = p.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        let text = text.strip_prefix("WEBVTT").unwrap_or(&text);
        // The header block ends at the first blank line.
        let body = text.split_once("\n\n").map_or("", |(_, rest)| rest);
        for block in body.split("\n\n").map(|b| b.trim_matches('\n')) {
            if !block.is_empty() && seen.insert(block.to_owned()) {
                out.push_str(block);
                out.push_str("\n\n");
            }
        }
    }
    out
}

/// Converts one standalone ASS/SSA file to WebVTT text through ffmpeg (`None` on failure).
pub fn convert_ass(ffmpeg: &Path, input: &Path, work: &Path) -> Option<String> {
    std::fs::create_dir_all(work).ok()?;
    let out = work.join("conv.vtt");
    let ok = run(ffmpeg, work, build_convert_argv(input, &out));
    let meta = std::fs::metadata(&out).ok()?;
    let text = (ok && meta.len() <= MAX_SUB_BYTES)
        .then(|| std::fs::read(&out).ok())
        .flatten()
        .map(|b| srt_to_vtt(&b));
    let _ = std::fs::remove_file(&out);
    text
}

fn recent(modified: std::time::SystemTime, min_age: Duration) -> bool {
    modified.elapsed().map_or(true, |age| age < min_age)
}

/// Keeps `<cache>/subs` under `limit` bytes: whole extraction folders, oldest first; the folder
/// `keep` is never removed.
pub fn prune(subs_root: &Path, limit: u64, keep: &Path) {
    prune_older_than(subs_root, limit, keep, PRUNE_MIN_AGE);
}

/// Folders touched more recently than this are never pruned (an extraction may be running).
const PRUNE_MIN_AGE: Duration = Duration::from_secs(600);

fn prune_older_than(subs_root: &Path, limit: u64, keep: &Path, min_age: Duration) {
    fn size(dir: &Path) -> u64 {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum()
    }
    let mut dirs: Vec<(std::time::SystemTime, PathBuf, u64)> = std::fs::read_dir(subs_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, e.path(), size(&e.path())))
        })
        .collect();
    let mut total: u64 = dirs.iter().map(|d| d.2).sum();
    dirs.sort();
    for (modified, p, sz) in dirs {
        if total <= limit {
            break;
        }
        if p == keep || recent(modified, min_age) {
            continue;
        }
        if std::fs::remove_dir_all(&p).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_becomes_vtt() {
        let v = srt_to_vtt(b"\xEF\xBB\xBF1\r\n00:00:01,500 --> 00:00:03,000\r\nHello\r\n\r\n2\r\n01:02,000 --> 01:03,250 X:1\r\nBye\r\n");
        assert!(v.starts_with("WEBVTT\n\n1\n00:00:01.500 --> 00:00:03.000\nHello\n"));
        assert!(v.contains("00:01:02.000 --> 00:01:03.250 X:1\nBye"));
        assert!(!v.contains(','));
    }

    #[test]
    fn vtt_goes_back_to_srt() {
        let srt = vtt_to_srt(&srt_to_vtt(b"1\n00:00:01,500 --> 00:00:03,000\nHello\nWorld\n\n2\n00:00:04,000 --> 00:00:05,000\nBye\n"));
        assert_eq!(
            srt,
            "1\n00:00:01,500 --> 00:00:03,000\nHello\nWorld\n\n2\n00:00:04,000 --> 00:00:05,000\nBye\n\n"
        );
    }

    #[test]
    fn vtt_passes_and_latin1_decodes() {
        let v = srt_to_vtt(b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\ncaf\xe9\n");
        assert_eq!(v.matches("WEBVTT").count(), 1);
        assert!(v.contains("caf\u{e9}"));
    }

    #[test]
    fn windows_quotes_and_utf16_files_are_read() {
        let v = srt_to_vtt(
            b"1\r\n00:00:01,000 --> 00:00:02,000\r\n\x84Gr\xfc\xdfe\x93 \x96 5 \x80\x85\r\n",
        );
        assert!(
            v.contains("\u{201e}Gr\u{fc}\u{df}e\u{201c} \u{2013} 5 \u{20ac}\u{2026}"),
            "{v:?}"
        );
        let text = "1\r\n00:00:01,000 --> 00:00:02,000\r\nGr\u{fc}\u{df}e \u{1f600}\r\n";
        let le = [0xFEFFu16]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>();
        let be = [0xFEFFu16]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<u8>>();
        for b in [le, be] {
            let v = srt_to_vtt(&b);
            assert!(
                v.contains("00:00:01.000 --> 00:00:02.000\nGr\u{fc}\u{df}e \u{1f600}\n"),
                "{v:?}"
            );
        }
    }

    #[test]
    fn output_is_capped_and_never_panics() {
        let big = "00:00:01,000 --> 00:00:02,000\nline\n\n".repeat(600_000);
        assert!(big.len() as u64 > MAX_SUB_BYTES);
        let v = srt_to_vtt(big.as_bytes());
        assert!(v.len() as u64 <= MAX_SUB_BYTES);
        for junk in [&b""[..], b"-->", b"a --> ", b"\xff\xfe\x00", b"::: --> ,,,"] {
            let _ = srt_to_vtt(junk);
        }
    }

    #[test]
    fn extraction_runs_at_idle_priority() {
        let argv = |c: &std::process::Command| -> Vec<String> {
            std::iter::once(c.get_program())
                .chain(c.get_args())
                .map(|x| x.to_string_lossy().into_owned())
                .collect()
        };
        let c = low_priority_command(Path::new("/usr/bin/ffmpeg"), |_| true);
        assert_eq!(
            argv(&c),
            ["ionice", "-c", "3", "nice", "-n", "19", "/usr/bin/ffmpeg"]
        );
        let c = low_priority_command(Path::new("/f"), |t| t == "nice");
        assert_eq!(argv(&c), ["nice", "-n", "19", "/f"]);
        let c = low_priority_command(Path::new("/f"), |_| false);
        assert_eq!(argv(&c), ["/f"]);
    }

    #[test]
    fn extract_argv_is_typed_and_one_run() {
        let a = build_extract_argv(
            Path::new("/m/-evil.mkv"),
            &[
                (2, PathBuf::from("/c/2.vtt")),
                (5, PathBuf::from("/c/5.vtt")),
            ],
        );
        let t: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(t.iter().filter(|x| *x == "-i").count(), 1);
        assert!(t.contains(&"file:/m/-evil.mkv".to_owned()));
        assert!(t.windows(2).any(|w| w[0] == "-map" && w[1] == "0:5"));
        assert!(t.contains(&"-nostdin".to_owned()));
    }

    #[test]
    fn window_argv_seeks_before_the_input_and_keeps_absolute_times() {
        let a = build_window_argv(Path::new("/m/-evil.mkv"), 7, 3570, 3690, true);
        assert!(a.windows(2).any(|w| w[0] == "-probesize"));
        assert!(
            !build_window_argv(Path::new("/m/x.mkv"), 7, 0, 60, false)
                .iter()
                .any(|x| x == "-probesize")
        );
        let t: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let pos = |w: &str| t.iter().position(|x| x == w).unwrap();
        assert!(pos("-ss") < pos("-i") && pos("-copyts") < pos("-i"));
        assert_eq!(t[pos("-ss") + 1], "3570");
        assert_eq!(t[pos("-to") + 1], "3690");
        assert!(pos("-to") > pos("-i"), "-to must be an output option");
        assert!(t.windows(2).any(|w| w[0] == "-map" && w[1] == "0:7"));
        assert!(t.contains(&"file:/m/-evil.mkv".to_owned()));
        assert_eq!(t.last().unwrap(), "pipe:1");
        assert!(t.windows(2).any(|w| w[0] == "-fs"));
    }

    #[test]
    fn slices_merge_into_one_document() {
        let a = "WEBVTT\n\n00:10.000 --> 00:12.000\none\n\n".to_owned();
        let b = "WEBVTT\n\n01:00.000 --> 01:02.000\ntwo\nlines\n\n".to_owned();
        let empty = "WEBVTT\n\n".to_owned();
        let m = merge_vtt(&[a, empty, b]);
        assert_eq!(m.matches("WEBVTT").count(), 1);
        assert_eq!(
            m,
            "WEBVTT\n\n00:10.000 --> 00:12.000\none\n\n01:00.000 --> 01:02.000\ntwo\nlines\n\n"
        );
        assert_eq!(merge_vtt(&[]), "WEBVTT\n\n");
        // A cue the border put into both neighbours is kept once.
        let c = "WEBVTT\n\n00:10.000 --> 00:12.000\none\n\n".to_owned();
        assert_eq!(merge_vtt(&[c.clone(), c.clone()]), c);
    }

    #[test]
    fn next_slice_fits_the_time_left() {
        let ms = Duration::from_millis;
        // 60 s took 300 ms (5 ms per second): half of 600 ms left is 60 slice seconds.
        assert_eq!(next_window_secs(ms(300), 60, ms(600)), 60);
        assert_eq!(next_window_secs(ms(300), 60, ms(100)), 0);
        // Capped at an hour however fast the disk is.
        assert_eq!(next_window_secs(ms(1), 60, ms(900)), WINDOW_MAX_S);
    }

    #[test]
    fn cache_folder_name_is_integers_only() {
        let p = cache_folder(Path::new("/c"), "abc", 255, 16);
        assert_eq!(p, PathBuf::from("/c/subs/abc-ff-10"));
    }

    #[test]
    fn codecs_are_sorted_into_text_and_image() {
        for c in ["subrip", "ASS", "mov_text", "webvtt"] {
            assert!(is_text_codec(c) && !is_image_codec(c), "{c}");
        }
        for c in ["hdmv_pgs_subtitle", "dvd_subtitle", "dvb_subtitle"] {
            assert!(is_image_codec(c) && !is_text_codec(c), "{c}");
        }
        assert!(!is_text_codec("nonsense") && !is_image_codec("nonsense"));
    }

    #[test]
    fn sidecars_follow_the_video_name_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let video = p.join("Heat (1995).mkv");
        for n in [
            "Heat (1995).srt",
            "Heat (1995).en.forced.srt",
            "Heat (1995).de.sdh.ass",
            "Heat (1995).fr.Director Cut.vtt",
            "Heat (1995).nfo",
            "Other.srt",
            "Heat (1995)x.srt",
        ] {
            std::fs::write(p.join(n), b"1").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", p.join("Heat (1995).es.srt")).unwrap();
        let list = find_sidecars(&video);
        assert_eq!(list.len(), 4);
        let en = list
            .iter()
            .find(|s| s.language.as_deref() == Some("en"))
            .unwrap();
        assert!(en.forced && en.format == SubFormat::Srt);
        let de = list
            .iter()
            .find(|s| s.language.as_deref() == Some("de"))
            .unwrap();
        assert!(de.hearing_impaired && de.format == SubFormat::Ass);
        assert!(list.iter().all(|s| s.path.parent() == Some(p)));
    }

    #[test]
    fn oversized_sidecars_are_not_listed() {
        let d = tempfile::tempdir().unwrap();
        let f = std::fs::File::create(d.path().join("a.srt")).unwrap();
        f.set_len(MAX_SUB_BYTES + 1).unwrap();
        assert!(find_sidecars(&d.path().join("a.mkv")).is_empty());
    }

    #[test]
    fn prune_keeps_the_protected_folder_and_the_limit() {
        let d = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c"] {
            std::fs::create_dir(d.path().join(n)).unwrap();
            std::fs::write(d.path().join(n).join("1.vtt"), vec![0u8; 100]).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        prune_older_than(d.path(), 150, &d.path().join("a"), Duration::ZERO);
        assert!(d.path().join("a").exists());
        assert!(!d.path().join("b").exists());
    }

    #[test]
    fn prune_skips_folders_modified_in_the_last_ten_minutes() {
        let d = tempfile::tempdir().unwrap();
        for n in ["a", "b"] {
            std::fs::create_dir(d.path().join(n)).unwrap();
            std::fs::write(d.path().join(n).join("1.vtt"), vec![0u8; 100]).unwrap();
        }
        prune(d.path(), 10, &d.path().join("a"));
        assert!(d.path().join("a").exists() && d.path().join("b").exists());
    }

    #[test]
    fn every_output_is_size_capped_in_the_argv() {
        let cap = MAX_SUB_BYTES.to_string();
        let tracks = vec![
            (2, PathBuf::from("/c/2.vtt")),
            (4, PathBuf::from("/c/4.vtt")),
        ];
        let a = build_extract_argv(Path::new("/m/a.mkv"), &tracks);
        for out in ["2.vtt", "4.vtt"] {
            let i = a
                .iter()
                .position(|x| x.to_string_lossy().ends_with(out))
                .unwrap();
            assert_eq!(a[i - 1], OsString::from(&cap));
            assert_eq!(a[i - 2], OsString::from("-fs"));
        }
        let a = build_convert_argv(Path::new("/m/a.ass"), Path::new("/c/conv.vtt"));
        let n = a.len();
        assert_eq!(a[n - 3], OsString::from("-fs"));
        assert_eq!(a[n - 2], OsString::from(&cap));
    }
}
