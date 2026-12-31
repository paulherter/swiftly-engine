//! Subtitles (ARCHITECTURE.md 2.6, SECURITY.md 2.5/2.6/2.18): sidecar files next to a video, the
//! SRT to WebVTT converter, and the one-run extraction of every text track of a file.
//!
//! Names of cache files come from integers only (`<stream index>.vtt`), never from file or
//! attachment names. Every subtitle file and every output is capped at [`MAX_SUB_BYTES`].

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::argv::{file_arg, s};

/// Largest subtitle file we read, and largest WebVTT we write.
pub const MAX_SUB_BYTES: u64 = 10 * 1024 * 1024;
/// Picture subtitles are larger: one track of a Blu-ray has 20 to 60 MB.
pub const MAX_SUP_BYTES: u64 = 128 * 1024 * 1024;
/// Most sidecar files taken from one folder per video.
pub const MAX_SIDECARS: usize = 64;
/// Size limit of the text tracks in `<cache>/subs`, and once more of what was made for a player that
/// asked (picture subtitles, sound, fonts); the oldest go first.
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

/// What the parts of a subtitle's name after the name of the video say.
#[derive(Debug, Default)]
struct Tags {
    language: Option<String>,
    title: Vec<String>,
    forced: bool,
    default: bool,
    hearing_impaired: bool,
    /// `hi`: for the deaf beside a language, else Hindi.
    hi: bool,
}

impl Tags {
    /// Takes a flag or the name of a language.
    fn known(&mut self, t: &str) -> bool {
        match t.to_lowercase().as_str() {
            "forced" | "foreign" => self.forced = true,
            "default" => self.default = true,
            "sdh" | "cc" => self.hearing_impaired = true,
            "hi" => self.hi = true,
            _ if self.language.is_none() => {
                self.language = swiftly_naming::language_tag(t);
                return self.language.is_some();
            }
            _ => return false,
        }
        true
    }

    /// `.en.forced`, `.English (SDH)`, `.fr.Director Cut`.
    fn dotted(rest: &str) -> Self {
        let mut tags = Tags::default();
        for t in rest.split('.').filter(|t| !t.is_empty()) {
            let low = t.to_lowercase();
            // A code stays as it is written, also one nobody knows.
            if tags.language.is_none()
                && lang_token(&low)
                && !matches!(low.as_str(), "hi" | "sdh" | "cc")
            {
                tags.language = Some(low);
            } else if !tags.known(t) && !tags.words(t) {
                tags.title.push(t.to_owned());
            }
        }
        tags
    }

    /// Takes several words at once, when every one of them is known; else none.
    fn words(&mut self, t: &str) -> bool {
        let mut all = Tags::default();
        let mut parts = t
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .peekable();
        if parts.peek().is_none() || !parts.all(|w| all.known(w)) {
            return false;
        }
        if self.language.is_some() && all.language.is_some() {
            return false;
        }
        self.language = self.language.take().or(all.language);
        self.forced |= all.forced;
        self.default |= all.default;
        self.hearing_impaired |= all.hearing_impaired;
        self.hi |= all.hi;
        true
    }
}

/// The rest of `name` after `stem`, whatever the capitals.
fn after_stem<'a>(name: &'a str, stem: &str) -> Option<&'a str> {
    let at = name
        .char_indices()
        .nth(stem.chars().count())
        .map_or(name.len(), |(i, _)| i);
    let (head, rest) = name.split_at(at);
    (head.to_lowercase() == stem.to_lowercase()).then_some(rest)
}

/// Subtitle files named like the video (`Movie.srt`, `Movie.en.forced.srt`, `Movie.German.sdh.ass`,
/// `Movie_en.srt`) in the same folder. Symlinks, other folders, oversized files and unknown extensions
/// are not listed, nor is what belongs to a video with a longer name (`Movie.Extended.mkv`). Sorted by
/// file name, so the stream indices stay stable.
pub fn find_sidecars(video: &Path) -> Vec<Sidecar> {
    let (Some(dir), Some(stem)) = (video.parent(), video.file_stem().and_then(|s| s.to_str()))
    else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let near: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(n, _)| after_stem(n, stem).is_some())
        .collect();
    let longer: Vec<&str> = near
        .iter()
        .filter_map(|(n, _)| n.rsplit_once('.'))
        .filter(|(s, ext)| {
            s.chars().count() > stem.chars().count()
                && swiftly_naming::extension_kind(ext) == swiftly_naming::FileKind::Video
        })
        .map(|(s, _)| s)
        .collect();
    let mut out = Vec::new();
    for (name, path) in &near {
        let Some((body, ext)) = name.rsplit_once('.') else {
            continue;
        };
        let (Some(format), Some(rest)) = (SubFormat::from_ext(ext), after_stem(body, stem)) else {
            continue;
        };
        let tags = if rest.is_empty() {
            Tags::default()
        } else if rest.starts_with('.') {
            Tags::dotted(rest)
        } else {
            // `Movie_en.srt`: only what says nothing but a language and flags, else it is another title.
            let mut tags = Tags::default();
            if !rest.starts_with(['_', '-']) || !tags.words(rest) {
                continue;
            }
            tags
        };
        if longer
            .iter()
            .any(|l| after_stem(body, l).is_some_and(|r| r.is_empty() || r.starts_with('.')))
        {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_SUB_BYTES {
            continue;
        }
        let hindi = tags.hi && tags.language.is_none();
        out.push((
            name.clone(),
            Sidecar {
                path: path.clone(),
                format,
                language: tags.language.or(hindi.then(|| "hi".to_owned())),
                title: (!tags.title.is_empty()).then(|| tags.title.join(" ")),
                forced: tags.forced,
                default: tags.default,
                hearing_impaired: tags.hearing_impaired || (tags.hi && !hindi),
            },
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.into_iter().map(|(_, s)| s).take(MAX_SIDECARS).collect()
}

/// The country files in a language come from, as the detector wants to know it, and their usual old encoding.
type Home = (&'static [u8], &'static encoding_rs::Encoding);

fn home_of(language: &str) -> Option<Home> {
    use encoding_rs::*;
    const HOMES: [(&str, &[u8], &encoding_rs::Encoding); 24] = [
        ("de", b"de", WINDOWS_1252),
        ("fr", b"fr", WINDOWS_1252),
        ("es", b"es", WINDOWS_1252),
        ("it", b"it", WINDOWS_1252),
        ("pt", b"pt", WINDOWS_1252),
        ("ru", b"ru", WINDOWS_1251),
        ("uk", b"ua", WINDOWS_1251),
        ("bg", b"bg", WINDOWS_1251),
        ("sr", b"rs", WINDOWS_1250),
        ("pl", b"pl", WINDOWS_1250),
        ("cs", b"cz", WINDOWS_1250),
        ("sk", b"sk", WINDOWS_1250),
        ("hu", b"hu", WINDOWS_1250),
        ("hr", b"hr", WINDOWS_1250),
        ("sl", b"si", WINDOWS_1250),
        ("ro", b"ro", WINDOWS_1250),
        ("el", b"gr", WINDOWS_1253),
        ("tr", b"tr", WINDOWS_1254),
        ("he", b"il", WINDOWS_1255),
        ("ar", b"sa", WINDOWS_1256),
        ("th", b"th", WINDOWS_874),
        ("ja", b"jp", SHIFT_JIS),
        ("ko", b"kr", EUC_KR),
        ("vi", b"vn", WINDOWS_1258),
    ];
    if swiftly_naming::same_language(language, "zh") {
        let l = language.to_ascii_lowercase();
        let old_script = ["tw", "hk", "hant"].iter().any(|r| l.ends_with(r));
        return Some(if old_script {
            (b"tw", BIG5)
        } else {
            (b"cn", GBK)
        });
    }
    HOMES
        .iter()
        .find(|(l, ..)| swiftly_naming::same_language(language, l))
        .map(|(_, country, encoding)| (*country, *encoding))
}

/// Text of a subtitle file: UTF-8 or UTF-16 (the byte order mark is removed), else the old encoding its
/// bytes and its `language` speak for.
pub fn decode(bytes: &[u8], language: Option<&str>) -> String {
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
    if let Ok(t) = std::str::from_utf8(b) {
        return t.to_owned();
    }
    // A few broken bytes in a UTF-8 file do not make it another encoding.
    let (mut good, mut broken) = (0usize, 0usize);
    for part in b.utf8_chunks() {
        good += part.valid().chars().filter(|c| !c.is_ascii()).count();
        broken += part.invalid().len();
    }
    if good > broken * 4 {
        return String::from_utf8_lossy(b).into_owned();
    }
    let home = language.and_then(home_of);
    let encoding = match home {
        // Too little to go by for the detector.
        Some((_, usual)) if b.iter().filter(|c| !c.is_ascii()).count() < 20 => usual,
        _ => {
            let mut detector = chardetng::EncodingDetector::new();
            detector.feed(b, true);
            detector.guess(home.map(|(country, _)| country), false)
        }
    };
    encoding.decode_without_bom_handling(b).0.into_owned()
}

/// SRT (or WebVTT) to WebVTT. Output is at most [`MAX_SUB_BYTES`]: later cues are dropped.
/// Never panics; unknown lines are kept as cue text. `language`: see [`decode`].
pub fn srt_to_vtt_in(input: &[u8], language: Option<&str>) -> String {
    let take = usize::try_from(MAX_SUB_BYTES)
        .unwrap_or(usize::MAX)
        .min(input.len());
    let text = decode(&input[..take], language)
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

/// [`srt_to_vtt_in`] for text of ffmpeg or of an unknown language.
pub fn srt_to_vtt(input: &[u8]) -> String {
    srt_to_vtt_in(input, None)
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
/// `H:MM:SS.mmm`: WebVTT wants two digits for the hour and three behind the point, or drops the line.
fn fix_time(t: &str) -> String {
    let t = t.trim().replace(',', ".");
    let (clock, ms) = t.split_once('.').unwrap_or((&t, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = clock.split(':').collect();
    if !(2..=3).contains(&parts.len())
        || parts.iter().any(|p| p.is_empty() || !digits(p))
        || !digits(ms)
    {
        return t;
    }
    let mut out = if parts.len() == 2 { "00:" } else { "" }.to_owned();
    for (i, p) in parts.iter().enumerate() {
        out.push_str(if i > 0 { ":" } else { "" });
        out.push_str(&format!("{p:0>2}"));
    }
    let ms: String = ms.chars().take(3).collect();
    out.push_str(&format!(".{ms:0<3}"));
    out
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

    /// Largest track of this kind that is taken out of a film.
    pub fn max_bytes(self) -> u64 {
        match self {
            Self::Ass => MAX_SUB_BYTES,
            Self::Sup => MAX_SUP_BYTES,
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
        s(f.max_bytes().to_string()),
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

/// One cache file that is being made: `Some(true)` = it is there now, `Some(false)` = it did not work.
type Making = Arc<(Mutex<Option<bool>>, Condvar)>;

fn making() -> &'static Mutex<HashMap<PathBuf, Making>> {
    static M: OnceLock<Mutex<HashMap<PathBuf, Making>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Longest wait for somebody else's run. Behind any proxy the answer is lost long before.
const MAKING_WAIT: Duration = Duration::from_secs(300);

/// Tells everybody who waits how it went, also when the run panicked.
struct Maker<'a> {
    out: &'a Path,
    run: Making,
    ok: bool,
}

impl Drop for Maker<'_> {
    fn drop(&mut self) {
        let mut all = making().lock().unwrap_or_else(|p| p.into_inner());
        all.remove(self.out);
        drop(all);
        *self.run.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(self.ok);
        self.run.1.notify_all();
    }
}

/// The cache file `out`, made by `make` when it is not there. Who asks while it is made waits for that
/// one run and shares its result, also a failure: nobody starts it again right after.
pub(crate) fn made_once(out: PathBuf, make: impl FnOnce(&Path) -> bool) -> Option<PathBuf> {
    let mut all = making().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(run) = all.get(&out).cloned() {
        drop(all);
        let done = run.0.lock().unwrap_or_else(|p| p.into_inner());
        let (done, _) = run
            .1
            .wait_timeout_while(done, MAKING_WAIT, |d| d.is_none())
            .unwrap_or_else(|p| p.into_inner());
        return (*done == Some(true)).then_some(out);
    }
    let run = Making::default();
    all.insert(out.clone(), Arc::clone(&run));
    drop(all);
    let mut me = Maker {
        out: &out,
        run,
        ok: false,
    };
    me.ok = cached(&out);
    if !me.ok {
        me.ok = make(&out);
        if me.ok
            && let Some(dir) = out.parent()
        {
            prune_made(dir);
        }
    }
    let ok = me.ok;
    drop(me);
    ok.then_some(out)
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
    made_once(raw_path(dir, index, f), |out| {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
        // Written under a temporary name, then renamed: a half file is never served.
        let tmp = dir.join(format!("{index}.{}.part", f.ext()));
        let _ = std::fs::remove_file(&tmp);
        let ok = run(ffmpeg, dir, build_raw_argv(input, index, f, &tmp));
        let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
        if ok && size > 0 && size <= f.max_bytes() && std::fs::rename(&tmp, out).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
        false
    })
}

/// Largest font file served.
pub const MAX_FONT_BYTES: u64 = 16 * 1024 * 1024;

/// Writes attachment `index` of `input` to its cache file in `dir`.
pub fn extract_font(ffmpeg: &Path, input: &Path, dir: &Path, index: u32) -> Option<PathBuf> {
    made_once(font_path(dir, index), |out| {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
        let tmp = dir.join(format!("font-{index}.part"));
        let _ = std::fs::remove_file(&tmp);
        let _ = run(ffmpeg, dir, build_dump_argv(input, index, &tmp));
        let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
        if size > 0 && size <= MAX_FONT_BYTES && std::fs::rename(&tmp, out).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
        false
    })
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

/// Converts the text of one standalone ASS/SSA file to WebVTT through ffmpeg (`None` on failure). ffmpeg reads
/// UTF-8 only, so it gets the decoded text.
pub fn convert_ass(ffmpeg: &Path, text: &str, work: &Path) -> Option<String> {
    std::fs::create_dir_all(work).ok()?;
    let input = work.join("conv.ass");
    std::fs::write(&input, text).ok()?;
    let out = work.join("conv.vtt");
    let ok = run(ffmpeg, work, build_convert_argv(&input, &out));
    let _ = std::fs::remove_file(&input);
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

/// Was this file made because a player asked for it? The text tracks are prepared ahead instead.
fn made_for_player(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    match name.rsplit_once('.') {
        Some((_, ext)) => ["sup", "mka", "ass"].contains(&ext),
        None => name.starts_with("font-"),
    }
}

/// How long nobody asked for a made file before it may go. A running burn-in keeps the paths of its
/// fonts and its text for the whole film.
fn made_min_age(p: &Path) -> Duration {
    match p.extension().and_then(|e| e.to_str()) {
        Some("sup" | "mka") => PRUNE_MIN_AGE,
        _ => Duration::from_secs(24 * 3600),
    }
}

/// The last time a made file was written or asked for (see [`cached`]).
fn last_used(m: &std::fs::Metadata) -> std::time::SystemTime {
    let written = m.modified().unwrap_or(std::time::UNIX_EPOCH);
    m.accessed().map_or(written, |a| a.max(written))
}

/// Between "it is there" and "it is in use" nothing is pruned.
fn use_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|p| p.into_inner())
}

/// Is this cache file there? Then it is in use from now on: [`prune_made`] leaves it alone. Only the
/// access time says so, the ETag comes from the other one.
pub(crate) fn cached(out: &Path) -> bool {
    let _one = use_lock();
    if !std::fs::metadata(out).is_ok_and(|m| m.len() > 0) {
        return false;
    }
    let now = std::fs::FileTimes::new().set_accessed(std::time::SystemTime::now());
    let _ = std::fs::File::open(out).and_then(|f| f.set_times(now));
    true
}

/// The files in the folders below `subs_root`.
fn cache_files(subs_root: &Path) -> impl Iterator<Item = (PathBuf, std::fs::Metadata)> {
    std::fs::read_dir(subs_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
        .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
        .filter(|(_, m)| m.is_file())
}

/// Bytes of the text tracks below `subs_root`.
pub fn text_bytes(subs_root: &Path) -> u64 {
    cache_files(subs_root)
        .filter(|(p, _)| !made_for_player(p))
        .map(|(_, m)| m.len())
        .sum()
}

/// A file was made in the cache folder `dir`: what nobody asked for longest goes until all of them
/// together fit into [`CACHE_LIMIT_BYTES`]. The text tracks stay.
pub(crate) fn prune_made(dir: &Path) {
    let Some(root) = dir.parent() else {
        return;
    };
    let mut made: Vec<_> = cache_files(root)
        .filter(|(p, _)| made_for_player(p))
        .map(|(p, m)| (last_used(&m), p, m.len()))
        .collect();
    let mut total: u64 = made.iter().map(|f| f.2).sum();
    made.sort();
    for (_, p, size) in made {
        if total <= CACHE_LIMIT_BYTES {
            break;
        }
        let _one = use_lock();
        // Asked again: somebody may have opened it a moment ago.
        let idle = std::fs::metadata(&p).is_ok_and(|m| !recent(last_used(&m), made_min_age(&p)));
        if idle && std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(size);
        }
    }
}

/// Keeps the text in `<cache>/subs` under `limit` bytes: whole extraction folders, oldest first; the folder
/// `keep` is never removed.
pub fn prune(subs_root: &Path, limit: u64, keep: &Path) {
    prune_older_than(subs_root, limit, keep, PRUNE_MIN_AGE);
}

/// Folders touched more recently than this are never pruned (an extraction may be running).
const PRUNE_MIN_AGE: Duration = Duration::from_secs(600);

fn prune_older_than(subs_root: &Path, limit: u64, keep: &Path, min_age: Duration) {
    let mut dirs: Vec<(std::time::SystemTime, PathBuf, u64)> = std::fs::read_dir(subs_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let (mut at, mut size) = (e.metadata().ok()?.modified().ok()?, 0);
            for f in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                let Ok(m) = f.metadata() else { continue };
                if made_for_player(&f.path()) {
                    at = at.max(last_used(&m));
                } else {
                    size += m.len();
                }
            }
            Some((at, e.path(), size))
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

    /// An ffmpeg that notes its call and writes `size` bytes to its last argument in two halves.
    #[cfg(unix)]
    fn slow_ffmpeg(dir: &Path, size: usize) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("ffmpeg");
        let half = size / 2;
        let log = dir.join("calls");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nfor a; do o=$a; done\no=${{o#file:}}\necho x >> '{}'\n\
                 /usr/bin/head -c {half} /dev/zero > \"$o\"\n/bin/sleep 0.4\n\
                 /usr/bin/head -c {half} /dev/zero >> \"$o\"\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    /// The picture subtitles of a Blu-ray are 20 to 60 MB.
    #[cfg(unix)]
    #[test]
    fn picture_subtitles_of_a_blu_ray_are_not_too_large() {
        let d = tempfile::tempdir().unwrap();
        let mb = 1024 * 1024;
        let bin = slow_ffmpeg(d.path(), 40 * mb);
        let film = d.path().join("film.mkv");
        let out = extract_raw(&bin, &film, &d.path().join("c"), 3, RawFormat::Sup).unwrap();
        assert_eq!(std::fs::metadata(out).unwrap().len(), 40 * mb as u64);
        // Text stays small.
        assert!(extract_raw(&bin, &film, &d.path().join("c"), 3, RawFormat::Ass).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn two_viewers_who_ask_for_one_track_read_the_film_once_and_get_all_of_it() {
        let d = tempfile::tempdir().unwrap();
        let bin = slow_ffmpeg(d.path(), 2000);
        let cache = d.path().join("c");
        let sizes: Vec<Option<u64>> = std::thread::scope(|s| {
            let ask = || {
                let out = extract_raw(&bin, Path::new("/f.mkv"), &cache, 3, RawFormat::Sup)?;
                Some(std::fs::metadata(out).ok()?.len())
            };
            let all: Vec<_> = (0..3)
                .map(|i| {
                    std::thread::sleep(Duration::from_millis(100 * i));
                    s.spawn(ask)
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(sizes, [Some(2000); 3]);
        let calls = std::fs::read_to_string(d.path().join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 1);
    }

    /// A file of `size` bytes nobody touched for an hour.
    #[cfg(unix)]
    fn old_file(p: &Path, size: u64) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = std::fs::File::create(p).unwrap();
        f.set_len(size).unwrap();
        let at = std::time::SystemTime::now() - Duration::from_secs(3600);
        let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
        f.set_times(times).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn picture_subtitles_make_room_for_new_ones_and_leave_the_text_alone() {
        let d = tempfile::tempdir().unwrap();
        let bin = slow_ffmpeg(d.path(), 2000);
        let root = d.path().join("subs");
        let (a, b) = (root.join("a"), root.join("b"));
        for f in [&a, &b] {
            old_file(&f.join("1.vtt"), 100);
            old_file(&f.join("done"), 1);
            old_file(&f.join("3.sup"), CACHE_LIMIT_BYTES * 2 / 3);
        }
        // Somebody opens the one of "b" again: it is in use, the one of "a" is not.
        let film = Path::new("/f.mkv");
        assert!(extract_raw(&bin, film, &b, 3, RawFormat::Sup).is_some());
        assert!(extract_raw(&bin, film, &root.join("c"), 3, RawFormat::Sup).is_some());
        assert!(!a.join("3.sup").exists(), "the oldest went");
        assert!(b.join("3.sup").exists(), "in use");
        assert!(root.join("c/3.sup").exists());
        for f in [&a, &b] {
            assert!(f.join("1.vtt").exists() && f.join("done").exists());
        }
        // The large files do not count for the text: it is still prepared ahead.
        assert_eq!(text_bytes(&root), 2 * 101);
    }

    #[cfg(unix)]
    #[test]
    fn a_track_that_cannot_be_read_fails_for_everybody_who_waits_at_once() {
        let d = tempfile::tempdir().unwrap();
        let bin = slow_ffmpeg(d.path(), 0);
        let cache = d.path().join("c");
        let got: Vec<bool> = std::thread::scope(|s| {
            let ask =
                || extract_raw(&bin, Path::new("/f.mkv"), &cache, 3, RawFormat::Sup).is_some();
            let all: Vec<_> = (0..3)
                .map(|i| {
                    std::thread::sleep(Duration::from_millis(50 * i));
                    s.spawn(ask)
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(got, [false; 3]);
        let calls = std::fs::read_to_string(d.path().join("calls")).unwrap();
        assert_eq!(
            calls.lines().count(),
            1,
            "the film is read once, not once each"
        );
    }

    /// `(language, title, forced, for the deaf)` of the file with this name beside `Heat.mkv`.
    fn named(name: &str) -> Option<(Option<String>, Option<String>, bool, bool)> {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(name), b"1").unwrap();
        let s = find_sidecars(&d.path().join("Heat.mkv")).pop()?;
        Some((s.language, s.title, s.forced, s.hearing_impaired))
    }

    #[test]
    fn the_usual_names_of_subtitle_files_are_understood() {
        for (name, language, title, forced, hi) in [
            ("Heat.English.srt", "en", None, false, false),
            ("Heat.German.forced.srt", "de", None, true, false),
            ("Heat.pt-BR.srt", "pt-br", None, false, false),
            ("Heat.zh-Hans.srt", "zh-hans", None, false, false),
            ("Heat.en.foreign.srt", "en", None, true, false),
            ("Heat.hi.srt", "hi", None, false, false),
            ("Heat.en.hi.srt", "en", None, false, true),
            ("Heat.hi.en.srt", "en", None, false, true),
            ("Heat.English (SDH).srt", "en", None, false, true),
            ("Heat_en.srt", "en", None, false, false),
            ("Heat-de-forced.srt", "de", None, true, false),
            ("Heat.eng.srt", "eng", None, false, false),
            (
                "Heat.fr.Director Cut.srt",
                "fr",
                Some("Director Cut"),
                false,
                false,
            ),
        ] {
            assert_eq!(
                named(name),
                Some((Some(language.into()), title.map(str::to_owned), forced, hi)),
                "{name}"
            );
        }
        for other in ["Heat_2.srt", "Heat-cut.srt", "Heat 2.en.srt", "Heating.srt"] {
            assert_eq!(named(other), None, "{other}");
        }
    }

    #[test]
    fn a_subtitle_of_the_longer_named_film_beside_it_is_not_listed() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            "Heat.mkv",
            "Heat.Extended.mkv",
            "Heat.en.srt",
            "Heat.Extended.en.srt",
        ] {
            std::fs::write(d.path().join(n), b"1").unwrap();
        }
        let names = |film: &str| -> Vec<String> {
            find_sidecars(&d.path().join(film))
                .iter()
                .map(|s| s.path.file_name().unwrap().to_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(names("Heat.mkv"), ["Heat.en.srt"]);
        assert_eq!(names("Heat.Extended.mkv"), ["Heat.Extended.en.srt"]);
    }

    #[test]
    fn old_files_in_other_scripts_are_read() {
        // "Привет, как дела? Всё хорошо, спасибо." in Windows-1251.
        let ru = b"1\n00:00:01,000 --> 00:00:02,000\n\xcf\xf0\xe8\xe2\xe5\xf2, \xea\xe0\xea \xe4\xe5\xeb\xe0? \xc2\xf1\xb8 \xf5\xee\xf0\xee\xf8\xee, \xf1\xef\xe0\xf1\xe8\xe1\xee.\n";
        let v = srt_to_vtt(ru);
        assert!(v.contains("Привет, как дела? Всё хорошо, спасибо."), "{v}");
        // UTF-8 with one broken byte stays UTF-8.
        let mut mixed = "1\n00:00:01,000 --> 00:00:02,000\nGrüße öfter für Käthe, schön\n"
            .as_bytes()
            .to_vec();
        mixed.push(0xff);
        assert!(srt_to_vtt(&mixed).contains("öfter für Käthe, schön"));
    }

    #[test]
    fn the_language_of_a_file_helps_where_its_text_is_short() {
        // One word: "Да" (Windows-1251), "Łódź" (Windows-1250), "Ναι" (Windows-1253).
        for (bytes, language, want) in [
            (&b"\xc4\xe0"[..], "ru", "Да"),
            (b"\xa3\xf3d\x9f", "pol", "Łódź"),
            (b"\xcd\xe1\xe9", "ell", "Ναι"),
            (b"Gr\xfc\xdfe \x84", "de", "Grüße „"),
        ] {
            assert_eq!(decode(bytes, Some(language)), want, "{language}");
        }
        assert_eq!(decode(b"caf\xe9", None), "café");
    }

    #[test]
    fn short_milliseconds_become_valid_times() {
        let v = srt_to_vtt(b"1\n00:00:01,5 --> 0:00:03,25\nHello\n");
        assert!(v.contains("00:00:01.500 --> 00:00:03.250\n"), "{v}");
        let v = srt_to_vtt(b"1\n00:00:01 --> 00:00:03\nHello\n");
        assert!(v.contains("00:00:01.000 --> 00:00:03.000\n"), "{v}");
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
