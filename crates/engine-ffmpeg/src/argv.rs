//! The only place that builds ffmpeg/ffprobe argument vectors (SECURITY.md 2.6). Inputs are
//! enums and clamped integers; the media path is a server-resolved absolute path passed as
//! `file:<abs>`; nothing from a request is spliced in as text.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::chain::{AssBurn, Enc, Out, encode_args};
use crate::tonemap::ToneMap;

/// Seconds past a keyframe time where a copy-mode seek aims.
pub const SEEK_PAST_KEYFRAME: f64 = 0.1;

/// A copy restart drops everything before `start_time - COPY_TRIM_MARGIN`. A sparse index
/// (MKV Cues) lands the demuxer on an earlier keyframe than the playlist's segment start; the
/// margin keeps the wanted keyframe whose DTS runs a few frames before its PTS (B-frames).
pub const COPY_TRIM_MARGIN: f64 = 0.15;
pub const MIN_BITRATE: u32 = 64_000;
pub const MAX_BITRATE: u32 = 200_000_000;
pub const MIN_DIM: u32 = 16;
pub const MAX_DIM: u32 = 7_680;

/// The sample rates AAC sound may leave with: the file's own, or the nearest of these. Players do not
/// know more than 48 kHz (a 96 kHz concert track is brought down).
pub const AAC_RATES: &str =
    "aformat=sample_rates=48000|44100|32000|24000|22050|16000|12000|11025|8000";

/// An AAC encoder writes a run-in before the first sample, with times below zero. From the start of the film the
/// muxer then moved everything later, and by more than a picture with `libfdk_aac`: the first cut was missed and the
/// first piece was twice as long.
const NO_RUN_IN: &str = "noise=drop=lt(pts\\,0)";

/// [`AAC_RATES`] without those above `limit` Hz (the lowest stays).
pub fn aac_rates(limit: Option<u32>) -> String {
    let Some(limit) = limit else {
        return AAC_RATES.to_owned();
    };
    let (name, rates) = AAC_RATES.rsplit_once('=').unwrap_or_default();
    let fits = |r: &&str| r.parse::<u32>().is_ok_and(|r| r <= limit.max(8_000));
    let rates: Vec<&str> = rates.split('|').filter(fits).collect();
    format!("{name}={}", rates.join("|"))
}

/// Demuxers a media file may use. Everything else (concat, hls, rtsp, lavfi ...) is refused.
pub const FORMAT_WHITELIST: &str = "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,mpeg,ogg,flac,mp3,wav,aac,ac3,eac3,dts,asf,flv,h264,hevc";

/// The same for a song: music comes in more containers than films.
pub const AUDIO_FORMAT_WHITELIST: &str = "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,avi,mpegts,mpeg,ogg,flac,mp3,wav,w64,aac,ac3,eac3,dts,asf,ape,wv,mpc,mpc8,amr,aiff,caf,truehd,mlp,dsf,iff,tta,tak,aa";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hw {
    None,
    Qsv,
    Vaapi,
    /// NVIDIA NVENC (argv only; no NVIDIA hardware in the lab).
    Nvenc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoMode {
    /// Audio only (a music file, cover art ignored): no video stream is mapped.
    None,
    /// `-c copy`; `hevc` adds the `hvc1` tag Safari needs.
    Copy { hevc: bool },
    /// Re-encode to H.264. `max_bitrate` in bit/s (clamped), `max_height` clamped.
    H264 {
        max_bitrate: u32,
        max_height: Option<u32>,
    },
    /// Re-encode to HEVC (`hvc1`), 10-bit with `ten_bit`.
    Hevc {
        max_bitrate: u32,
        max_height: Option<u32>,
        ten_bit: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    Copy,
    /// AAC with 1..=8 channels at `bitrate` bit/s, with at most `max_rate` Hz.
    Aac {
        channels: u8,
        bitrate: u32,
        max_rate: Option<u32>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobSpec {
    /// Absolute path resolved by the server from a file row.
    pub input: PathBuf,
    pub video: VideoMode,
    pub audio: AudioMode,
    /// Index among the audio streams (`0:a:N`), not the global stream index.
    pub audio_pos: u32,
    pub start_segment: u32,
    /// Start time in seconds of `start_segment` (a keyframe for copy, a multiple of `ENCODE_SEGMENT_SECS` for encodes).
    pub start_time: f64,
    /// Cut times in seconds relative to `start_time`: the starts of the following segments.
    pub cuts: Vec<f64>,
    pub hw: Hw,
    pub hw_device: PathBuf,
    pub out_dir: PathBuf,
    /// Burn this image subtitle in (`0:s:N`, N among the subtitle streams). Only with an H.264 encode.
    pub burn_sub: Option<u32>,
    /// Size of the picture the bitmap track is laid over (the source video's); the track is
    /// scaled to it first, because it is drawn on its own canvas. `None`: laid over as it is.
    pub burn_size: Option<(u32, u32)>,
    /// Decode on the GPU and scale there (frames stay in video memory). Only honoured with
    /// `hw != None` and an encode; a burned-in subtitle or an interlaced source also needs
    /// `hw_overlay` or `hw_deinterlace`. The caller sets each only for what the hardware report
    /// proved.
    pub hw_decode: bool,
    /// The card lays a burned-in subtitle over the picture itself.
    pub hw_overlay: bool,
    /// The card deinterlaces.
    pub hw_deinterlace: bool,
    /// HDR to SDR filter for an HDR source (None: the source is SDR or the output is HDR).
    pub tone: Option<ToneMap>,
    /// Intel fixed-function encoder (`-low_power 1`), from the hardware report.
    pub low_power: bool,
    /// Styled subtitle burn-in; the manager links `src.mkv` and `fonts/` in the working dir.
    pub ass: Option<AssBurn>,
    /// The source is interlaced (ffprobe field order): an encode deinterlaces first, on
    /// the card with `hw_deinterlace`, else with `bwdif` on the CPU (which then decodes too). Copy jobs never deinterlace.
    pub deinterlace: bool,
    /// Changes to an encode on the CPU.
    pub cpu: crate::chain::CpuEnc,
}

impl JobSpec {
    /// The `-ss` value: re-encodes seek exactly; copy aims just past the keyframe, because the
    /// demuxer lands on the last index entry at or before the target.
    pub fn seek_time(&self) -> f64 {
        if self.start_time <= 0.0 {
            0.0
        } else if self.is_heavy() || self.video == VideoMode::None {
            self.start_time
        } else {
            self.start_time + SEEK_PAST_KEYFRAME
        }
    }

    /// Copy restart after a seek: the output timeline start, below which packets are dropped.
    pub fn copy_trim(&self) -> Option<f64> {
        let copy = !self.is_heavy() && self.video != VideoMode::None;
        (copy && self.start_time > 0.0).then(|| (self.start_time - COPY_TRIM_MARGIN).max(0.0))
    }

    pub fn is_heavy(&self) -> bool {
        matches!(self.video, VideoMode::H264 { .. } | VideoMode::Hevc { .. })
    }
}

pub(crate) fn s(v: impl Into<OsString>) -> OsString {
    v.into()
}

fn secs(t: f64) -> String {
    format!("{:.3}", t.max(0.0))
}

/// A segment cut for `-segment_times`. The muxer cuts at the first keyframe at or after the time,
/// so a time rounded UP past the keyframe (10.416667 printed as 10.417) skips that keyframe and the
/// segment never ends. Truncating to a millisecond is at most 1 ms early, which only matters if two
/// keyframes lie within 1 ms.
fn cut_secs(t: f64) -> String {
    format!("{:.3}", (t.max(0.0) * 1000.0 + 1e-6).floor() / 1000.0)
}

/// `file:` + absolute path: a name starting with `-`, `concat:` or `http:` is just a file name.
pub fn file_arg(p: &Path) -> OsString {
    let mut o = OsString::from("file:");
    o.push(p.as_os_str());
    o
}

pub(crate) fn clamp_bitrate(b: u32) -> u32 {
    b.clamp(MIN_BITRATE, MAX_BITRATE)
}

/// The GPU-side filter chain for a hardware decode (8-bit, no tone mapping).
pub(crate) fn gpu_chain(hw: Hw, height: Option<u32>) -> String {
    crate::chain::plain_gpu_chain(hw, height, false)
}

/// Device setup that comes before `-i`; with `decode` the input is decoded on the GPU too and
/// its frames stay in video memory.
pub(crate) fn hw_input_args(hw: Hw, dev: &Path, decode: bool, a: &mut Vec<OsString>) {
    let mut d = OsString::from("vaapi=va:");
    d.push(dev.as_os_str());
    match hw {
        Hw::None => {}
        Hw::Qsv => {
            a.extend([s("-init_hw_device"), d]);
            a.extend([
                s("-init_hw_device"),
                s("qsv=qs@va"),
                s("-filter_hw_device"),
                s("qs"),
            ]);
            if decode {
                a.extend([
                    s("-hwaccel"),
                    s("qsv"),
                    s("-hwaccel_device"),
                    s("qs"),
                    s("-hwaccel_output_format"),
                    s("qsv"),
                ]);
            }
        }
        Hw::Nvenc => {
            a.extend([
                s("-init_hw_device"),
                s("cuda=cu"),
                s("-filter_hw_device"),
                s("cu"),
            ]);
            if decode {
                a.extend([
                    s("-hwaccel"),
                    s("cuda"),
                    s("-hwaccel_device"),
                    s("cu"),
                    s("-hwaccel_output_format"),
                    s("cuda"),
                ]);
            }
        }
        Hw::Vaapi => {
            a.extend([s("-init_hw_device"), d]);
            a.extend([s("-filter_hw_device"), s("va")]);
            if decode {
                a.extend([
                    s("-hwaccel"),
                    s("vaapi"),
                    s("-hwaccel_device"),
                    s("va"),
                    s("-hwaccel_output_format"),
                    s("vaapi"),
                ]);
            }
        }
    }
}

/// The full ffmpeg argument vector (without the program name) for one HLS fMP4 job.
pub fn build_argv(j: &JobSpec) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        // Machine-readable progress on stdout (`speed=1.7x`); the manager drains it.
        s("-progress"),
        s("pipe:1"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::FORMAT_WHITELIST),
    ];
    let h264 = j.is_heavy();
    let burning = j.burn_sub.is_some() || j.ass.is_some();
    let card_burn = burning
        && j.hw_overlay
        && j.burn_size.is_some()
        && crate::chain::card_overlay(j.hw).is_some();
    let weaves = j.hw_deinterlace && crate::chain::card_deinterlace(j.hw).is_some();
    // What the card can not do itself happens on the CPU, so the CPU decodes too.
    let decode = h264
        && (!j.deinterlace || weaves)
        && crate::chain::effective_decode(j.hw, j.hw_decode, burning && !card_burn, j.tone);
    let card_burn = card_burn && decode;
    // Input `-ss` shifts every timestamp by the target; `-output_ts_offset` with the same value
    // restores the source timeline.
    let seek = j.seek_time();
    if h264 {
        let other = decode && crate::chain::reads_by_vaapi(j.hw, seek);
        hw_input_args(j.hw, &j.hw_device, decode && !other, &mut a);
        if other {
            a.extend(
                [
                    "-hwaccel",
                    "vaapi",
                    "-hwaccel_device",
                    "va",
                    "-hwaccel_output_format",
                    "vaapi",
                ]
                .map(s),
            );
        }
    }
    if seek > 0.0 {
        a.extend([s("-ss"), s(secs(seek))]);
        if !h264 && j.video != VideoMode::None {
            // `-copyts` keeps the source timeline, so the output `-ss` below cuts in source time.
            a.extend([s("-noaccurate_seek"), s("-copyts")]);
        }
    }
    a.extend([s("-i"), file_arg(&j.input)]);
    let burn = if h264 { j.burn_sub } else { None };
    let burn_size = if h264 { j.burn_size } else { None };
    let ass = if h264 { j.ass } else { None };
    let filtered = burn.is_some() || (ass.is_some() && card_burn);
    if j.video != VideoMode::None {
        a.extend([s("-map"), s(if filtered { "[v]" } else { "0:v:0" })]);
    }
    a.extend([
        s("-map"),
        s(format!("0:a:{}?", j.audio_pos.min(127))),
        s("-sn"),
        s("-dn"),
        s("-map_metadata"),
        s("-1"),
        s("-map_chapters"),
        s("-1"),
    ]);
    match j.video {
        VideoMode::None => {}
        VideoMode::Copy { hevc } => {
            a.extend([s("-c:v"), s("copy")]);
            if hevc {
                // Some files keep VPS/SPS/PPS only in the stream and ship an empty hvcC (Dark WEBDL): the mp4 then
                // has no parameter sets in its init and Safari fails to decode. Through Annex B the mp4 muxer
                // builds hvcC from the first keyframe; files with a full hvcC come out byte-identical.
                a.extend([s("-bsf:v"), s("hevc_mp4toannexb"), s("-tag:v"), s("hvc1")]);
            }
        }
        VideoMode::H264 {
            max_bitrate,
            max_height,
        } => encode_args(
            &Enc {
                hw: j.hw,
                out: Out::H264,
                bitrate: max_bitrate,
                height: max_height,
                burn,
                burn_size,
                ass,
                start: seek,
                decode,
                tone: j.tone,
                low_power: j.low_power,
                deinterlace: j.deinterlace,
                card_burn,
                cpu: j.cpu,
            },
            &mut a,
        ),
        VideoMode::Hevc {
            max_bitrate,
            max_height,
            ten_bit,
        } => encode_args(
            &Enc {
                hw: j.hw,
                out: Out::Hevc { ten_bit },
                bitrate: max_bitrate,
                height: max_height,
                burn,
                burn_size,
                ass,
                start: seek,
                decode,
                tone: j.tone,
                low_power: j.low_power,
                deinterlace: j.deinterlace,
                card_burn,
                cpu: j.cpu,
            },
            &mut a,
        ),
    }
    match j.audio {
        AudioMode::Copy => {
            a.extend([s("-c:a"), s("copy")]);
            if h264 && seek > 0.0 {
                // The picture is decoded from the keyframe before the target and begins at the target. Copied
                // sound began at that keyframe, seconds early, and a player set its clock by it.
                a.extend([s("-copypriorss:a"), s("0")]);
            }
        }
        AudioMode::Aac {
            channels,
            bitrate,
            max_rate,
        } => {
            let fdk = j.cpu.fdk_aac && channels <= 2;
            let rates = aac_rates(max_rate);
            a.extend([
                s("-c:a"),
                s(if fdk { "libfdk_aac" } else { "aac" }),
                s("-ac"),
                s(channels.clamp(1, 8).to_string()),
                s("-b:a"),
                s(bitrate.clamp(32_000, 1_024_000).to_string()),
                s("-af"),
                s(rates),
            ]);
            if seek <= 0.0 {
                a.extend([s("-bsf:a"), s(NO_RUN_IN)]);
            }
            if channels > 2 {
                // The thorough coder takes five times as long for 5.1, which a start would wait for.
                a.extend([s("-aac_coder"), s("fast")]);
            }
        }
    }
    if let Some(trim) = j.copy_trim() {
        a.extend([
            s("-ss"),
            s(secs(trim)),
            s("-output_ts_offset"),
            s(secs(trim)),
        ]);
    } else if seek > 0.0 {
        a.extend([s("-output_ts_offset"), s(secs(seek))]);
    }
    let seg = j.out_dir.join("%d.m4s");
    let cuts = j
        .cuts
        .iter()
        .map(|c| match j.is_heavy() && c.fract() == 0.0 {
            // Whole seconds, thousands of them: Linux takes 128 KiB in one argument, and a film of
            // ten hours has to fit.
            true => format!("{c:.0}"),
            false => cut_secs(*c),
        })
        .collect::<Vec<_>>()
        .join(",");
    a.extend([s("-f"), s("segment")]);
    // No cut left: the last piece goes to the end. Without a word ffmpeg cuts every two seconds.
    a.extend(match cuts.is_empty() {
        true => [s("-segment_time"), s("1000000")],
        false => [s("-segment_times"), s(cuts)],
    });
    a.extend([
        s("-segment_start_number"),
        s(j.start_segment.to_string()),
        s("-segment_format"),
        s("mp4"),
        s("-segment_format_options"),
        // frag_discont: each segment is its own mp4 file; without it every one starts at tfdt 0 and Safari (native HLS) cannot seek.
        // One init serves every run of a session, also when a later one encodes with something else: the
        // same unit of time in all of them.
        s(match h264 {
            true => {
                "movflags=+frag_keyframe+empty_moov+delay_moov+default_base_moof+cmaf+frag_discont:video_track_timescale=90000"
            }
            false => {
                "movflags=+frag_keyframe+empty_moov+delay_moov+default_base_moof+cmaf+frag_discont"
            }
        }),
        s("-reset_timestamps"),
        s("0"),
        seg.into_os_string(),
    ]);
    a
}

/// ffprobe argument vector for the keyframe scan (`packet` flags, whole file).
pub fn build_probe_argv(input: &Path) -> Vec<OsString> {
    vec![
        s("-v"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
        s("-select_streams"),
        s("v:0"),
        s("-show_entries"),
        s("packet=pts_time,flags:stream=duration:format=duration"),
        s("-of"),
        s("csv"),
        s("-i"),
        file_arg(input),
    ]
}

/// Container duration only (a header read, no packet scan).
pub fn build_duration_argv(input: &Path) -> Vec<OsString> {
    vec![
        s("-v"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
        s("-show_entries"),
        s("format=duration"),
        s("-of"),
        s("csv"),
        s("-i"),
        file_arg(input),
    ]
}

/// A 1 s synthetic encode used by the hardware detection (no media file involved).
pub fn build_hw_test_argv(hw: Hw, dev: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![s("-nostdin"), s("-hide_banner"), s("-loglevel"), s("error")];
    hw_input_args(hw, dev, false, &mut a);
    a.extend([
        s("-f"),
        s("lavfi"),
        s("-i"),
        s("testsrc=size=640x360:rate=25:duration=1"),
    ]);
    let _ = dev;
    encode_args(&Enc::plain(hw, 2_000_000), &mut a);
    a.extend([s("-frames:v"), s("25"), s("-f"), s("null"), s("-")]);
    a
}

/// Reads the first video packet after the same seek (`framecrc`), to learn where a copy-mode
/// seek really lands (index entries can be sparser than the keyframes).
pub fn build_landing_argv(input: &Path, seek: f64) -> Vec<OsString> {
    vec![
        s("-nostdin"),
        s("-v"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
        s("-ss"),
        s(secs(seek)),
        s("-noaccurate_seek"),
        s("-copyts"),
        s("-i"),
        file_arg(input),
        s("-map"),
        s("0:v:0"),
        s("-c"),
        s("copy"),
        s("-frames:v"),
        s("1"),
        s("-f"),
        s("framecrc"),
        s("-"),
    ]
}
