//! `FfprobeProbe`: the `HeaderProbe` port over the ffprobe binary, plus ffmpeg thumbnails.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use engine_domain::{HeaderProbe, ProbeBudget, ProbeError, Tier1Info};

use crate::exec::run_capped;
use crate::parse::parse_ffprobe_json;

/// ffprobe stdout cap (SECURITY.md 2.20).
pub const MAX_PROBE_JSON: usize = 16 * 1024 * 1024;
/// One thumbnail JPEG at 720 px wide stays far below this.
pub const MAX_THUMB_BYTES: usize = 4 * 1024 * 1024;
/// The demuxers a library file may be read with. Playlists and scripts (hls, concat, ffconcat,
/// image2 patterns ...) are not in it, so a file named `.mkv` that is really a playlist is never
/// followed (SECURITY.md 2.6).
const DEMUXERS: &str = "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,mpeg,mpegvideo,asf,flv,ogg,ogv,mp3,flac,wav,aac,ac3,eac3,dts,ape,wv,mpc,amr,aiff,ac4,caf,rm,nsv,mxf,dv,m4v,vc1,h264,hevc,truehd,mlp,dsf,iff,tta,tak,ivf,w64,wv";
/// Longest side of the JPEG preview made from a HEIC photo; every size the web asks is smaller.
pub const PHOTO_PREVIEW_EDGE: u32 = 2560;
/// Output cap of a photo preview.
pub const MAX_PREVIEW_BYTES: usize = 12 * 1024 * 1024;
/// Width of a thumbnail.
pub const THUMB_WIDTH: u32 = 720;

/// Makes a still image from a video file.
pub trait Thumbnailer: Send + Sync {
    /// JPEG bytes of the frame at `seconds`.
    fn thumbnail_at(&self, file: &Path, seconds: f64) -> Result<Vec<u8>, ProbeError>;

    /// JPEG bytes of the picture embedded in an audio file (ID3 APIC, FLAC PICTURE, MP4 `covr`,
    /// Vorbis picture). `Corrupt` when the file carries none.
    fn embedded_cover(&self, _file: &Path) -> Result<Vec<u8>, ProbeError> {
        Err(ProbeError::Unsupported)
    }

    /// JPEG bytes of a photo the image service cannot decode itself (HEIC, HEIF), upright, at
    /// most [`PHOTO_PREVIEW_EDGE`] px on the long side.
    fn photo_preview(&self, _file: &Path) -> Result<Vec<u8>, ProbeError> {
        Err(ProbeError::Unsupported)
    }
}

#[derive(Debug, Clone)]
pub struct FfprobeProbe {
    ffprobe: PathBuf,
    ffmpeg: PathBuf,
    timeout: Duration,
    thumb_timeout: Duration,
}

impl FfprobeProbe {
    /// Binary paths come from the configuration at start, never from a request.
    pub fn new(ffprobe: impl Into<PathBuf>, ffmpeg: impl Into<PathBuf>) -> Self {
        FfprobeProbe {
            ffprobe: ffprobe.into(),
            ffmpeg: ffmpeg.into(),
            timeout: Duration::from_secs(15),
            thumb_timeout: Duration::from_secs(30),
        }
    }

    /// `ffprobe` and `ffmpeg` from `PATH`.
    pub fn from_path() -> Self {
        Self::new("ffprobe", "ffmpeg")
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.min(Duration::from_secs(30));
        self
    }

    /// True when the ffprobe binary starts (`-version`).
    pub fn available(&self) -> bool {
        Command::new(&self.ffprobe)
            .arg("-version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// The argument vector of a probe call (public for the argv golden test).
    pub fn probe_args(path: &Path) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = [
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            DEMUXERS,
            "-probesize",
            "20000000",
            "-analyzeduration",
            "10000000",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
            "-show_chapters",
            "-i",
        ]
        .iter()
        .map(Into::into)
        .collect();
        args.push(input_arg(path));
        args
    }

    /// The argument vector of a thumbnail call.
    pub fn thumb_args(path: &Path, seconds: f64) -> Vec<std::ffi::OsString> {
        let secs = if seconds.is_finite() && seconds > 0.0 {
            seconds.min(86_400.0 * 30.0)
        } else {
            0.0
        };
        let mut args: Vec<std::ffi::OsString> = [
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            DEMUXERS,
            // One decoder thread: a 4K remux with default threading takes ~350 MB and every core.
            "-threads",
            "1",
            "-ss",
        ]
        .iter()
        .map(Into::into)
        .collect();
        args.push(format!("{secs:.3}").into());
        args.push("-i".into());
        args.push(input_arg(path));
        for a in [
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-vf",
            "scale=720:-2",
            "-c:v",
            "mjpeg",
            "-q:v",
            "4",
            "-f",
            "image2pipe",
            "pipe:1",
        ] {
            args.push(a.into());
        }
        args
    }

    /// The argument vector of a photo preview call: the primary image (a HEIF grid is joined by
    /// ffmpeg, the rotation of the file is applied), long side capped, as JPEG.
    pub fn photo_args(path: &Path) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = [
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            DEMUXERS,
            "-threads",
            "1",
            "-i",
        ]
        .iter()
        .map(Into::into)
        .collect();
        args.push(input_arg(path));
        let scale = format!(
            "scale='if(gt(iw,ih),min({e},iw),-2)':'if(gt(iw,ih),-2,min({e},ih))',format=yuvj420p",
            e = PHOTO_PREVIEW_EDGE
        );
        for a in [
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-vf",
            scale.as_str(),
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-f",
            "image2pipe",
            "pipe:1",
        ] {
            args.push(a.into());
        }
        args
    }

    /// The argument vector of an embedded cover call: the first attached picture, at most 1200 px
    /// wide, as JPEG (the tag may hold a PNG).
    pub fn cover_args(path: &Path) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = [
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            DEMUXERS,
            "-threads",
            "1",
            "-i",
        ]
        .iter()
        .map(Into::into)
        .collect();
        args.push(input_arg(path));
        for a in [
            "-map",
            "0:v:0",
            "-frames:v",
            "1",
            "-an",
            "-sn",
            "-vf",
            "scale='min(1200,iw)':-2,format=yuvj420p",
            "-c:v",
            "mjpeg",
            "-q:v",
            "3",
            "-f",
            "image2pipe",
            "pipe:1",
        ] {
            args.push(a.into());
        }
        args
    }

    /// One frame at `at_percent` (0..=100) of the file's duration, 720 px wide, JPEG. Reads the
    /// duration with ffprobe first; the scanner already knows it and calls `thumbnail_at`.
    pub fn thumbnail(&self, file: &Path, at_percent: f64) -> Result<Vec<u8>, ProbeError> {
        let info = self.probe(file, ProbeBudget::local())?;
        let ms = info.duration_ms.unwrap_or(0).max(0) as f64;
        let pct = if at_percent.is_finite() {
            at_percent.clamp(0.0, 100.0)
        } else {
            10.0
        };
        self.thumbnail_at(file, ms / 1000.0 * pct / 100.0)
    }
}

/// `file:` + absolute path: a name that starts with `-`, `concat:` or `http:` is plain data.
fn input_arg(path: &Path) -> std::ffi::OsString {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = std::ffi::OsString::from("file:");
    s.push(abs);
    s
}

impl HeaderProbe for FfprobeProbe {
    fn probe(&self, path: &Path, budget: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        let timeout = if budget.max_time_ms > 0 {
            self.timeout.max(Duration::from_millis(budget.max_time_ms))
        } else {
            self.timeout
        }
        .min(Duration::from_secs(30)); // SECURITY.md 2.6: never longer than 30 s
        let out = run_capped(
            Command::new(&self.ffprobe).args(Self::probe_args(path)),
            timeout,
            MAX_PROBE_JSON,
        )?;
        let mut info = parse_ffprobe_json(&out)?;
        add_synced_lyrics(&mut info, path);
        Ok(info)
    }

    fn probe_with_chapters(
        &self,
        path: &Path,
        budget: ProbeBudget,
    ) -> Result<(Tier1Info, Vec<(i64, Option<String>)>), ProbeError> {
        let timeout = if budget.max_time_ms > 0 {
            self.timeout.max(Duration::from_millis(budget.max_time_ms))
        } else {
            self.timeout
        }
        .min(Duration::from_secs(30));
        let out = run_capped(
            Command::new(&self.ffprobe).args(Self::probe_args(path)),
            timeout,
            MAX_PROBE_JSON,
        )?;
        let mut info = parse_ffprobe_json(&out)?;
        add_synced_lyrics(&mut info, path);
        let marks = crate::parse::parse_chapters(&out)
            .into_iter()
            .map(|c| (c.start_ms, c.title))
            .collect();
        Ok((info, marks))
    }
}

/// An mp3 with synced lyrics (ID3 `SYLT`, which ffprobe does not show) gets them as LRC text,
/// unless its tags already hold time-stamped lyrics.
fn add_synced_lyrics(info: &mut Tier1Info, path: &Path) {
    let Some(tags) = info.tags.as_mut() else {
        // An mp3 whose only tag is SYLT has no other music tags: still worth a look below.
        if !info.container.contains("mp3") {
            return;
        }
        if let Some(l) = read_sylt(path) {
            info.tags = Some(engine_domain::MusicTags {
                lyrics: Some(l),
                ..engine_domain::MusicTags::default()
            });
        }
        return;
    };
    if !info.container.contains("mp3")
        || tags
            .lyrics
            .as_deref()
            .is_some_and(crate::parse::looks_synced)
    {
        return;
    }
    if let Some(l) = read_sylt(path) {
        tags.lyrics = Some(l);
    }
}

fn read_sylt(path: &Path) -> Option<String> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    let mut head = Vec::new();
    f.take(crate::id3::MAX_ID3_BYTES as u64)
        .read_to_end(&mut head)
        .ok()?;
    crate::id3::sylt_lrc(&head)
}

impl Thumbnailer for FfprobeProbe {
    fn embedded_cover(&self, file: &Path) -> Result<Vec<u8>, ProbeError> {
        let out = run_capped(
            Command::new(&self.ffmpeg).args(Self::cover_args(file)),
            self.thumb_timeout,
            MAX_THUMB_BYTES,
        )?;
        if out.starts_with(&[0xFF, 0xD8]) {
            Ok(out)
        } else {
            Err(ProbeError::Corrupt)
        }
    }

    fn photo_preview(&self, file: &Path) -> Result<Vec<u8>, ProbeError> {
        let out = run_capped(
            Command::new(&self.ffmpeg).args(Self::photo_args(file)),
            self.thumb_timeout,
            MAX_PREVIEW_BYTES,
        )?;
        if out.starts_with(&[0xFF, 0xD8]) {
            Ok(out)
        } else {
            Err(ProbeError::Corrupt)
        }
    }

    fn thumbnail_at(&self, file: &Path, seconds: f64) -> Result<Vec<u8>, ProbeError> {
        let out = run_capped(
            Command::new(&self.ffmpeg).args(Self::thumb_args(file, seconds)),
            self.thumb_timeout,
            MAX_THUMB_BYTES,
        )?;
        if out.starts_with(&[0xFF, 0xD8]) {
            Ok(out)
        } else {
            Err(ProbeError::Corrupt)
        }
    }
}
