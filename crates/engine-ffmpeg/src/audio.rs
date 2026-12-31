//! Audio copies written to the cache. Two kinds:
//!
//! 1. One audio track of a file copied into a Matroska audio file (`.mka`), for the browser's
//!    experimental side-audio path: the page decodes AC-3, E-AC-3, DTS or TrueHD itself
//!    (WebAssembly) while the picture plays on. Nothing is re-encoded.
//! 2. A whole track re-encoded to mp3, AAC (m4a), Opus or FLAC for an offline copy
//!    (`Audio/{id}/universal` without `static`): tags and the embedded cover are carried over,
//!    so the saved file looks like the original in a music app. Jellyfin writes the same kind of
//!    file (`-id3v2_version 3 -write_id3v1 1`) but with `-vn`, which drops the cover.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::argv::{file_arg, s};
use crate::subs::{have_tool, low_priority_command};

/// Largest track copy kept (a lossless TrueHD track of a long film is a few GB).
pub const MAX_AUDIO_BYTES: u64 = 6 * 1024 * 1024 * 1024;
/// One copy may read the whole file over a slow disk.
const RUN_LIMIT: Duration = Duration::from_secs(1800);

/// Cache file of one copied track: `<dir>/audio-<index>.mka`. The name comes from the index only.
pub fn audio_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("audio-{index}.mka"))
}

/// ffmpeg arguments that copy stream `index` (no re-encode, no video) into `out` as Matroska.
pub fn build_copy_argv(input: &Path, index: u32, out: &Path) -> Vec<OsString> {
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
        s("-i"),
        file_arg(input),
        s("-map"),
        s(format!("0:{index}")),
        s("-vn"),
        s("-sn"),
        s("-dn"),
        s("-c:a"),
        s("copy"),
        s("-f"),
        s("matroska"),
        s("-y"),
        s("-fs"),
        s(MAX_AUDIO_BYTES.to_string()),
        file_arg(out),
    ]
}

/// Writes track `index` of `input` to its cache file in `dir` (once; later calls find it).
/// `None` when ffmpeg failed, the copy is empty or hit the size cap.
pub fn extract_audio(ffmpeg: &Path, input: &Path, dir: &Path, index: u32) -> Option<PathBuf> {
    crate::subs::made_once(audio_path(dir, index), |out| {
        if std::fs::create_dir_all(dir).is_err() {
            return false;
        }
        // Written under a temporary name, then renamed: a half file is never served.
        let tmp = dir.join(format!("audio-{index}.mka.part"));
        let _ = std::fs::remove_file(&tmp);
        let mut cmd = low_priority_command(ffmpeg, have_tool);
        crate::proc::clean_env(&mut cmd);
        cmd.current_dir(dir);
        cmd.args(build_copy_argv(input, index, &tmp));
        let ok = crate::keyframes::run_capped(&mut cmd, RUN_LIMIT, 1 << 16).is_some();
        let size = std::fs::metadata(&tmp).map_or(0, |m| m.len());
        if ok && size > 0 && size < MAX_AUDIO_BYTES && std::fs::rename(&tmp, out).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
        false
    })
}

/// Largest re-encoded copy kept (a lossless FLAC copy of a long audiobook).
pub const MAX_COPY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A re-encode runs many times faster than real time; an hour is a stuck ffmpeg.
const COPY_RUN_LIMIT: Duration = Duration::from_secs(3600);

/// A slice of an audio file (a cue sheet track): where it starts and how long it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cut {
    pub offset_ms: i64,
    /// `None`: to the end of the file.
    pub duration_ms: Option<i64>,
    /// Tags written over the album file's (title, track number ...): the copy of a slice is not
    /// titled like the whole album.
    pub tags: Vec<(String, String)>,
}

fn secs(ms: i64) -> String {
    format!("{:.3}", ms.max(0) as f64 / 1000.0)
}

/// The input option that starts a slice (`-ss`, the slice's start plus `skip_ms` into it) and the
/// output option that ends it (`-t`, what is left of the slice after `skip_ms`). Without a cut
/// only a `skip_ms` start is given. The first goes before `-i`, the second after the inputs.
pub fn cut_args(cut: Option<&Cut>, skip_ms: i64) -> (Vec<OsString>, Vec<OsString>) {
    let start = cut.map_or(0, |c| c.offset_ms) + skip_ms.max(0);
    let mut before = Vec::new();
    if start > 0 {
        before.extend([s("-ss"), s(secs(start))]);
    }
    let mut after = Vec::new();
    if let Some(d) = cut.and_then(|c| c.duration_ms) {
        after.extend([s("-t"), s(secs((d - skip_ms.max(0)).max(0)))]);
    }
    (before, after)
}

/// A re-encode target of an offline copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyTarget {
    /// Codec name as clients spell it (`mp3`, `aac`, `opus`, `flac`).
    pub codec: &'static str,
    /// ffmpeg muxer.
    pub format: &'static str,
    /// File extension of the copy.
    pub ext: &'static str,
    pub mime: &'static str,
    /// ffmpeg encoder.
    pub lib: &'static str,
}

/// The copy targets. AAC goes into an m4a (`ipod`) file: raw ADTS has no place for tags or a
/// cover; `aac_adts` is for clients that name that container on purpose.
pub const COPY_TARGETS: [CopyTarget; 5] = [
    CopyTarget {
        codec: "mp3",
        format: "mp3",
        ext: "mp3",
        mime: "audio/mpeg",
        lib: "libmp3lame",
    },
    CopyTarget {
        codec: "aac",
        format: "ipod",
        ext: "m4a",
        mime: "audio/mp4",
        lib: "aac",
    },
    CopyTarget {
        codec: "aac_adts",
        format: "adts",
        ext: "aac",
        mime: "audio/aac",
        lib: "aac",
    },
    CopyTarget {
        codec: "opus",
        format: "ogg",
        ext: "opus",
        mime: "audio/ogg",
        lib: "libopus",
    },
    CopyTarget {
        codec: "flac",
        format: "flac",
        ext: "flac",
        mime: "audio/flac",
        lib: "flac",
    },
];

pub fn copy_target(codec: &str) -> Option<&'static CopyTarget> {
    COPY_TARGETS.iter().find(|t| t.codec == codec)
}

/// How good a copy is: its bitrate, and fewer channels or a lower sample rate than the song has when
/// the client needs that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quality {
    pub kbps: u32,
    /// `None`: the channels of the song.
    pub channels: Option<u8>,
    /// The highest sample rate, one of [`RATES`] ([`rate_cap`]). `None`: the rate of the song.
    pub max_rate: Option<u32>,
}

/// The sample rates a song is brought down to.
const RATES: [u32; 13] = [
    192_000, 176_400, 96_000, 88_200, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000,
    11_025, 8_000,
];

/// What a client's `limit` in Hz means for a copy in this codec: the highest usual rate below it
/// (never under 8 kHz), so near limits share a copy. `None` when it changes nothing: mp3 and AAC stop
/// at 48 kHz anyway, and Opus always leaves at 48 kHz, whatever it was made from.
pub fn rate_cap(codec: &str, limit: Option<u32>) -> Option<u32> {
    let limit = limit?;
    let same = match codec {
        "opus" => true,
        "flac" => limit >= RATES[0],
        _ => limit >= 48_000,
    };
    (!same).then(|| RATES.into_iter().find(|r| *r <= limit).unwrap_or(8_000))
}

/// The `-af` value that keeps sound for the encoder `lib` at or below `max` Hz (`None`: none needed).
pub fn rate_filter(lib: &str, max: Option<u32>) -> Option<String> {
    match max {
        Some(max) if lib != "aac" => {
            let fits = RATES.iter().filter(|r| **r <= max.max(8_000));
            let rates: Vec<String> = fits.map(u32::to_string).collect();
            Some(format!("aformat=sample_rates={}", rates.join("|")))
        }
        _ => (lib == "aac").then(|| crate::argv::aac_rates(max)),
    }
}

impl From<u32> for Quality {
    fn from(kbps: u32) -> Self {
        Quality {
            kbps,
            channels: None,
            max_rate: None,
        }
    }
}

/// Cache name of one copy: `<codec>-<kbps>.<ext>` (lossless FLAC has no rate: `flac.flac`), with
/// `-<n>ch` when it is mixed down and `-<n>hz` when its sample rate has a limit.
pub fn copy_name(t: &CopyTarget, q: impl Into<Quality>) -> String {
    let q = q.into();
    let ch = q.channels.map_or(String::new(), |n| format!("-{n}ch"));
    let hz = q.max_rate.map_or(String::new(), |n| format!("-{n}hz"));
    if t.codec == "flac" {
        format!("flac{ch}{hz}.{}", t.ext)
    } else {
        format!("{}-{}{ch}{hz}.{}", t.codec, q.kbps, t.ext)
    }
}

/// ffmpeg arguments that re-encode the first audio stream of `input` into `out`. With `cover`
/// the picture stream rides along as an attached picture (`-c:v copy`), else `-vn`; the global
/// tags are kept (`-map_metadata 0` is ffmpeg's default, named here so nobody "optimizes" it away).
pub fn build_transcode_argv(
    input: &Path,
    t: &CopyTarget,
    q: impl Into<Quality>,
    cover: bool,
    cut: Option<&Cut>,
    out: &Path,
) -> Vec<OsString> {
    let mut a = encode_args(input, t, q.into(), cover, cut);
    match t.format {
        "mp3" => a.extend([s("-id3v2_version"), s("3"), s("-write_id3v1"), s("1")]),
        "ipod" => a.extend([s("-movflags"), s("+faststart")]),
        _ => {}
    }
    if t.format != "ipod" {
        // Clients read the file while it grows: ffmpeg would hold back up to 256 KB of it.
        a.extend([s("-flush_packets"), s("1")]);
    }
    a.extend([
        s("-f"),
        s(t.format),
        s("-y"),
        s("-fs"),
        s(MAX_COPY_BYTES.to_string()),
        file_arg(out),
    ]);
    a
}

/// Everything of a copy but the file it goes into.
fn encode_args(
    input: &Path,
    t: &CopyTarget,
    q: Quality,
    cover: bool,
    cut: Option<&Cut>,
) -> Vec<OsString> {
    let (before, after) = cut_args(cut, 0);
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
    ];
    a.extend(before);
    a.extend([s("-i"), file_arg(input), s("-map"), s("0:a:0")]);
    if cover && t.format != "adts" {
        a.extend([
            s("-map"),
            s("0:v?"),
            s("-c:v"),
            s("copy"),
            s("-disposition:v"),
            s("attached_pic"),
        ]);
    } else {
        a.push(s("-vn"));
    }
    a.extend([
        s("-sn"),
        s("-dn"),
        s("-map_metadata"),
        s("0"),
        s("-c:a"),
        s(t.lib),
    ]);
    a.extend(after);
    for (k, v) in cut.into_iter().flat_map(|c| &c.tags) {
        a.extend([s("-metadata"), s(format!("{k}={v}"))]);
    }
    if t.codec != "flac" {
        a.extend([s("-b:a"), s(format!("{}k", q.kbps))]);
    }
    if let Some(n) = q.channels {
        a.extend([s("-ac"), s(n.clamp(1, 8).to_string())]);
    }
    if let Some(f) = rate_filter(t.lib, q.max_rate) {
        a.extend([s("-af"), s(f)]);
    }
    a
}

/// ffmpeg arguments for an m4a copy: one encode, two files side by side in the working folder. `part`
/// comes in fragments, so a client may read it while it grows (an m4a in one piece has no index
/// before its end, and `+faststart` then moves its bytes), each written out at once
/// (`flush_packets`; ffmpeg holds back up to 256 KB otherwise); `plain` is the file that stays, with the
/// cover, its exact length and the index first. Both names are the server's own ([`copy_name`]).
fn build_m4a_argv(
    input: &Path,
    t: &CopyTarget,
    q: Quality,
    cover: bool,
    cut: Option<&Cut>,
    part: &str,
    plain: &str,
) -> Vec<OsString> {
    let mut a = encode_args(input, t, q, cover, cut);
    a.extend([
        // `tee` does not tell the encoder that mp4 wants its header apart.
        s("-flags:a"),
        s("+global_header"),
        s("-f"),
        s("tee"),
        s("-y"),
        s(format!(
            "[f=ipod:select=a:movflags=+empty_moov+delay_moov+default_base_moof:frag_duration=2000000:flush_packets=1]{part}|[f=ipod:movflags=+faststart]{plain}"
        )),
    ]);
    a
}

/// Writes the re-encoded copy of `input` to `out` (once; a finished copy is found, not redone).
/// The first run carries the cover over; when ffmpeg refuses (a muxer without picture support,
/// a real video stream in the file), the copy is made without it rather than failing.
/// `None` when ffmpeg failed both ways, the copy is empty or hit the size cap.
pub fn transcode_copy(
    ffmpeg: &Path,
    input: &Path,
    out: &Path,
    t: &CopyTarget,
    q: impl Into<Quality>,
    cut: Option<&Cut>,
) -> Option<PathBuf> {
    transcode_copy_stop(ffmpeg, input, out, t, q, cut, None)
}

/// [`transcode_copy`]; ffmpeg is killed and the half copy removed when `stop` is set (nobody
/// waits for the copy any more).
pub fn transcode_copy_stop(
    ffmpeg: &Path,
    input: &Path,
    out: &Path,
    t: &CopyTarget,
    q: impl Into<Quality>,
    cut: Option<&Cut>,
    stop: Option<&AtomicBool>,
) -> Option<PathBuf> {
    let q = q.into();
    let stopped = || stop.is_some_and(|s| s.load(Ordering::SeqCst));
    if std::fs::metadata(out).is_ok_and(|m| m.len() > 0) {
        return Some(out.to_path_buf());
    }
    let dir = out.parent()?;
    std::fs::create_dir_all(dir).ok()?;
    // Written under a temporary name, then renamed: a half file is never served as finished.
    let tmp = out.with_extension(format!("{}.part", t.ext));
    // An m4a is written twice, see `build_m4a_argv`.
    let plain = out.with_extension(format!("{}.plain.part", t.ext));
    let names = (t.format == "ipod")
        .then(|| Some((tmp.file_name()?.to_str()?, plain.file_name()?.to_str()?)))
        .flatten();
    let made = if names.is_some() { &plain } else { &tmp };
    for cover in [true, false] {
        if stopped() {
            break;
        }
        let _ = std::fs::remove_file(&tmp);
        let mut cmd = low_priority_command(ffmpeg, have_tool);
        crate::proc::clean_env(&mut cmd);
        cmd.current_dir(dir);
        cmd.args(match names {
            Some((part, plain)) => build_m4a_argv(input, t, q, cover, cut, part, plain),
            None => build_transcode_argv(input, t, q, cover, cut, &tmp),
        });
        let ok = crate::keyframes::run_capped_stop(&mut cmd, COPY_RUN_LIMIT, 1 << 16, stop, None)
            .is_some();
        let size = std::fs::metadata(made).map_or(0, |m| m.len());
        if ok && size > 0 && size < MAX_COPY_BYTES && std::fs::rename(made, out).is_ok() {
            let _ = std::fs::remove_file(&tmp);
            return Some(out.to_path_buf());
        }
        if !cover {
            break;
        }
    }
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&plain);
    None
}

/// The `.part` file a running copy writes to (what a client reads while the copy is made).
pub fn part_path(out: &Path, t: &CopyTarget) -> PathBuf {
    out.with_extension(format!("{}.part", t.ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcode_argv_keeps_tags_and_cover_and_names_the_muxer() {
        let t = copy_target("aac").unwrap();
        let a = build_transcode_argv(
            Path::new("/m/a.flac"),
            t,
            256,
            true,
            None,
            Path::new("/c/x.m4a.part"),
        );
        let v: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(v.windows(2).any(|w| w[0] == "-map" && w[1] == "0:v?"));
        assert!(v.windows(2).any(|w| w[0] == "-c:v" && w[1] == "copy"));
        assert!(
            v.windows(2)
                .any(|w| w[0] == "-disposition:v" && w[1] == "attached_pic")
        );
        assert!(v.windows(2).any(|w| w[0] == "-map_metadata" && w[1] == "0"));
        assert!(v.windows(2).any(|w| w[0] == "-b:a" && w[1] == "256k"));
        assert!(v.windows(2).any(|w| w[0] == "-f" && w[1] == "ipod"));
        assert!(!v.contains(&"-vn".to_owned()));
        // Without the cover: `-vn`, no picture mapping.
        let a = build_transcode_argv(
            Path::new("/m/a.flac"),
            t,
            256,
            false,
            None,
            Path::new("/c/x.m4a.part"),
        );
        let v: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(v.contains(&"-vn".to_owned()));
        assert!(!v.iter().any(|x| x == "0:v?"));
        // ADTS can hold no picture: never mapped, even when asked.
        let adts = copy_target("aac_adts").unwrap();
        let a = build_transcode_argv(
            Path::new("/m/a.flac"),
            adts,
            128,
            true,
            None,
            Path::new("/c/x.aac.part"),
        );
        assert!(a.iter().any(|x| x == "-vn"));
        // FLAC has no bitrate; mp3 writes ID3v2.3 like Jellyfin.
        let f = build_transcode_argv(
            Path::new("/m/a.wav"),
            copy_target("flac").unwrap(),
            0,
            true,
            None,
            Path::new("/c/f.flac.part"),
        );
        assert!(!f.iter().any(|x| x == "-b:a"));
        let m = build_transcode_argv(
            Path::new("/m/a.wav"),
            copy_target("mp3").unwrap(),
            192,
            true,
            None,
            Path::new("/c/f.mp3.part"),
        );
        let v: Vec<String> = m.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(
            v.windows(2)
                .any(|w| w[0] == "-id3v2_version" && w[1] == "3")
        );
    }

    #[test]
    fn a_cut_seeks_before_the_input_and_stops_after_it() {
        let cut = Cut {
            offset_ms: 240_493,
            duration_ms: Some(300_000),
            tags: vec![("title".into(), "Two".into())],
        };
        let t = copy_target("flac").unwrap();
        let a = build_transcode_argv(
            Path::new("/m/a.flac"),
            t,
            0,
            true,
            Some(&cut),
            Path::new("/c/x.flac.part"),
        );
        let v: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        let ss = v.iter().position(|x| x == "-ss").unwrap();
        let i = v.iter().position(|x| x == "-i").unwrap();
        let tt = v.iter().position(|x| x == "-t").unwrap();
        assert!(ss < i && i < tt);
        assert_eq!(v[ss + 1], "240.493");
        assert_eq!(v[tt + 1], "300.000");
        assert!(v.contains(&"title=Two".to_owned()));
        // Seeking 10 s into the slice: starts later, ends the same moment.
        let (b, e) = cut_args(Some(&cut), 10_000);
        assert_eq!(b[1].to_string_lossy(), "250.493");
        assert_eq!(e[1].to_string_lossy(), "290.000");
        // No cut, no skip: no options.
        let (b, e) = cut_args(None, 0);
        assert!(b.is_empty() && e.is_empty());
    }

    #[test]
    fn copy_names_come_from_codec_and_rate_only() {
        assert_eq!(copy_name(copy_target("aac").unwrap(), 256), "aac-256.m4a");
        assert_eq!(
            copy_name(copy_target("opus").unwrap(), 128),
            "opus-128.opus"
        );
        assert_eq!(copy_name(copy_target("flac").unwrap(), 999), "flac.flac");
        assert_eq!(
            part_path(Path::new("/c/aac-256.m4a"), copy_target("aac").unwrap()),
            PathBuf::from("/c/aac-256.m4a.part")
        );
    }

    #[test]
    fn copy_argv_maps_one_stream_and_never_encodes() {
        let a = build_copy_argv(
            Path::new("/m/-evil.mkv"),
            3,
            Path::new("/c/audio-3.mka.part"),
        );
        let t: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(t.contains(&"file:/m/-evil.mkv".to_owned()));
        assert!(t.windows(2).any(|w| w[0] == "-map" && w[1] == "0:3"));
        assert!(t.windows(2).any(|w| w[0] == "-c:a" && w[1] == "copy"));
        assert!(t.contains(&"-vn".to_owned()));
        assert!(!t.iter().any(|x| x.starts_with("-c:v") || x == "-c"));
        assert!(t.windows(2).any(|w| w[0] == "-f" && w[1] == "matroska"));
    }

    #[test]
    fn cache_name_comes_from_the_index_only() {
        assert_eq!(
            audio_path(Path::new("/c/f"), 7),
            PathBuf::from("/c/f/audio-7.mka")
        );
    }

    /// A real cut: seconds 2 to 5 of a 10 s file make a 3 s FLAC. Skipped without ffmpeg.
    #[test]
    fn a_cut_copy_has_the_length_of_the_slice() {
        let have = |t: &str| {
            std::process::Command::new(t)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !have("ffmpeg") || !have("ffprobe") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("engine-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("album.flac");
        assert!(
            std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=10"])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );
        let cut = Cut {
            offset_ms: 2000,
            duration_ms: Some(3000),
            tags: vec![("title".into(), "Slice".into())],
        };
        let out = dir.join("slice.flac");
        let made = transcode_copy(
            Path::new("ffmpeg"),
            &src,
            &out,
            copy_target("flac").unwrap(),
            0,
            Some(&cut),
        );
        assert_eq!(made.as_deref(), Some(out.as_path()));
        let o = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:format_tags=title",
            ])
            .args(["-of", "default=nw=1"])
            .arg(&out)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&o.stdout).into_owned();
        let secs: f64 = text
            .lines()
            .find_map(|l| l.strip_prefix("duration="))
            .and_then(|v| v.parse().ok())
            .unwrap();
        assert!((secs - 3.0).abs() < 0.1, "{text}");
        assert!(text.contains("Slice"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
