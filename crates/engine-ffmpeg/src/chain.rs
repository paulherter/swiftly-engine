//! The video part of one encode: filter chain and encoder arguments for H.264 and HEVC, on the
//! CPU, QSV, VAAPI or NVENC, with optional tone mapping and burned-in subtitles. Only fixed
//! strings and clamped numbers go in; a subtitle source is reached through the fixed names
//! [`ASS_SRC`] and [`ASS_FONTS`] inside the job's working directory (the manager links them),
//! so no path is ever spliced into a filter graph.

use std::ffi::OsString;

use crate::ENCODE_SEGMENT_SECS;
use crate::argv::{Hw, MAX_DIM, MIN_DIM, clamp_bitrate, s};
use crate::tonemap::{self, ToneMap};

/// The job's own link to the MKV a styled subtitle is read from (inside the working dir).
pub const ASS_SRC: &str = "src.mkv";
/// The folder with the MKV's attached fonts (inside the working dir).
pub const ASS_FONTS: &str = "fonts";

/// Styled text subtitle (ASS/SSA) to burn in: position among the subtitle streams (`si=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssBurn {
    pub sub_pos: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    H264,
    Hevc { ten_bit: bool },
}

pub(crate) struct Enc {
    pub hw: Hw,
    pub out: Out,
    pub bitrate: u32,
    pub height: Option<u32>,
    /// Image subtitle (`0:s:N`) to overlay.
    pub burn: Option<u32>,
    pub burn_size: Option<(u32, u32)>,
    pub ass: Option<AssBurn>,
    /// Where the job starts in the film (seconds): the frames count from 0 after the seek.
    pub start: f64,
    /// Frames come from the GPU decoder and stay in video memory.
    pub decode: bool,
    pub tone: Option<ToneMap>,
    pub low_power: bool,
    /// Interlaced source: `bwdif` is the first filter, on the CPU.
    pub deinterlace: bool,
}

impl Enc {
    pub fn plain(hw: Hw, bitrate: u32) -> Self {
        Enc {
            hw,
            out: Out::H264,
            bitrate,
            height: None,
            burn: None,
            burn_size: None,
            ass: None,
            start: 0.0,
            decode: false,
            tone: None,
            low_power: false,
            deinterlace: false,
        }
    }
}

fn ten_of(o: Out) -> bool {
    matches!(o, Out::Hevc { ten_bit: true })
}

/// The deinterlacer of an encode: `bwdif` one frame per frame, only on frames flagged interlaced.
/// (Not `mode=send_field`: it doubles the frame rate and the encode cost, too much for a small
/// server.)
pub(crate) const DEINTERLACE: &str = "bwdif=mode=send_frame:parity=auto:deint=interlaced";

/// The GPU-side chain without tone mapping: scale (never up past `height`) and convert to the
/// surface the encoder takes.
pub(crate) fn plain_gpu_chain(hw: Hw, height: Option<u32>, ten: bool) -> String {
    let f = if ten { "p010" } else { "nv12" };
    match (hw, height) {
        // vpp_qsv takes -1 (not -2) for "keep the aspect"; it rounds to an even width itself.
        (Hw::Qsv, Some(h)) => format!("vpp_qsv=w=-1:h={h}:format={f}"),
        (Hw::Qsv, None) => format!("vpp_qsv=format={f}"),
        (Hw::Vaapi, Some(h)) => format!("scale_vaapi=w=-2:h={h}:format={f}"),
        (Hw::Vaapi, None) => format!("scale_vaapi=format={f}"),
        (Hw::Nvenc, Some(h)) => format!(
            "scale_cuda=w=-2:h={h}:format={}",
            if ten { "p010le" } else { "nv12" }
        ),
        (Hw::Nvenc, None) => format!("scale_cuda=format={}", if ten { "p010le" } else { "nv12" }),
        (Hw::None, Some(h)) => format!("scale=-2:{h},format=yuv420p"),
        (Hw::None, None) => "format=yuv420p".into(),
    }
}

/// `format=..,hwupload` for frames that come down from the CPU.
pub(crate) fn upload(hw: Hw, ten: bool) -> String {
    match hw {
        Hw::None => format!("format={}", if ten { "yuv420p10le" } else { "yuv420p" }),
        Hw::Qsv => format!(
            "format={},hwupload=extra_hw_frames=64",
            if ten { "p010" } else { "nv12" }
        ),
        Hw::Vaapi => format!("format={},hwupload", if ten { "p010" } else { "nv12" }),
        Hw::Nvenc => format!(
            "format={},hwupload_cuda",
            if ten { "p010le" } else { "nv12" }
        ),
    }
}

/// The tone-mapping filter that really runs: a GPU one needs frames on the GPU (or an upload)
/// and the right encoder; burning on the CPU and a mismatch hand over to the CPU filter.
pub(crate) fn effective_tone(hw: Hw, burning: bool, tone: Option<ToneMap>) -> Option<ToneMap> {
    tone.map(|t| {
        if t.on_gpu() && (burning || !t.fits(hw)) {
            ToneMap::Zscale
        } else {
            t
        }
    })
}

/// Does the card decode? Used for `-hwaccel` and for the chain alike. With a CPU tone map the CPU reads
/// the film too: a card that reads and shrinks for it ran on no AMD card yet.
pub(crate) fn effective_decode(hw: Hw, want: bool, burning: bool, tone: Option<ToneMap>) -> bool {
    want && !burning
        && hw != Hw::None
        && effective_tone(hw, burning, tone).is_none_or(ToneMap::on_gpu)
}

/// The chain behind a GPU decode; a tone map runs on the card there.
pub(crate) fn decoded_chain(
    hw: Hw,
    tone: Option<ToneMap>,
    height: Option<u32>,
    ten: bool,
) -> String {
    tone.and_then(|t| tonemap::gpu_chain(hw, t, height, ten))
        .unwrap_or_else(|| plain_gpu_chain(hw, height, ten))
}

/// Makes every forced keyframe one a piece may begin with. Without it Quick Sync (and NVENC) answer `-force_key_frames` with
/// plain I frames, the muxer does not cut there, and the first piece was ten seconds long whatever the playlist said. VAAPI
/// and the CPU encoders do it by themselves.
pub(crate) fn forced_idr(hw: Hw) -> impl Iterator<Item = &'static str> {
    let flag = match hw {
        Hw::Qsv => Some("-forced_idr"),
        Hw::Nvenc => Some("-forced-idr"),
        Hw::Vaapi | Hw::None => None,
    };
    flag.into_iter().flat_map(|f| [f, "1"])
}

/// Filter chain, encoder and rate arguments of one video encode.
pub(crate) fn encode_args(e: &Enc, a: &mut Vec<OsString>) {
    let ten = ten_of(e.out);
    let br = clamp_bitrate(e.bitrate);
    let height = e.height.map(|h| h.clamp(MIN_DIM, MAX_DIM));
    // Burning (image or styled text) happens on the CPU: the frames come down, and a GPU
    // tone-mapping filter would come before the burn, so a CPU one takes over.
    let burning = e.burn.is_some() || e.ass.is_some();
    let tone = effective_tone(e.hw, burning, e.tone);
    let decode = effective_decode(e.hw, e.decode, burning, e.tone) && !e.deinterlace;

    let (graph_pre, chain) = if decode {
        (Vec::new(), decoded_chain(e.hw, tone, height, ten))
    } else {
        let scale = height.map(|h| format!("scale=-2:{h}"));
        let cpu_tone = tone
            .filter(|t| !t.on_gpu())
            .map(|t| tonemap::cpu_chain(t, ten));
        let ass = e.ass.map(|b| {
            let draw = format!(
                "subtitles=filename={ASS_SRC}:si={}:fontsdir={ASS_FONTS}",
                b.sub_pos.min(127)
            );
            // The filter picks its lines by the frame time, which the seek reset to 0.
            if e.start > 0.0 {
                let t = format!("{:.3}", e.start);
                format!("setpts=PTS+{t}/TB,{draw},setpts=PTS-{t}/TB")
            } else {
                draw
            }
        });
        let mut pre = Vec::new();
        let mut post = Vec::new();
        // One picture per frame (`send_frame`, the frame rate stays), only the frames the
        // detector marks as interlaced. First, before scaling and burning.
        if e.deinterlace {
            pre.push(DEINTERLACE.to_owned());
        }
        if burning {
            // Tone map first, burn on SDR frames, then scale.
            pre.extend(cpu_tone);
            pre.extend(ass);
            post.extend(scale);
        } else {
            post.extend(scale);
            post.extend(cpu_tone);
        }
        post.push(upload(e.hw, ten));
        if let Some(t) = tone.filter(|t| t.on_gpu()) {
            // Software decode, upload 10-bit, tone map on the GPU.
            post.pop();
            post.push(upload(e.hw, true));
            post.extend(tonemap::gpu_chain(e.hw, t, None, ten));
        }
        (pre, post.join(","))
    };
    match e.burn {
        Some(n) => {
            let n = n.min(127);
            // The track is drawn on its own canvas (a disc's 720 x 480, whatever the picture is):
            // it is scaled to the picture before it is laid over it.
            let sub = match e.burn_size {
                Some((w, h)) => format!(
                    "[0:s:{n}]scale={}:{}[sub];",
                    w.clamp(MIN_DIM, MAX_DIM),
                    h.clamp(MIN_DIM, MAX_DIM)
                ),
                None => format!("[0:s:{n}]null[sub];"),
            };
            let head = if graph_pre.is_empty() {
                "[0:v:0]".to_owned()
            } else {
                format!("[0:v:0]{}[t];[t]", graph_pre.join(","))
            };
            a.extend([
                s("-filter_complex"),
                s(format!(
                    "{sub}{head}[sub]overlay=eof_action=pass[o];[o]{chain}[v]"
                )),
            ]);
        }
        None => {
            let full = if graph_pre.is_empty() {
                chain
            } else {
                format!("{},{chain}", graph_pre.join(","))
            };
            a.extend([s("-vf"), s(full)]);
        }
    }

    let lp = |a: &mut Vec<OsString>| {
        if e.low_power {
            a.extend([s("-low_power"), s("1")]);
        }
    };
    match (e.hw, e.out) {
        (Hw::Qsv, Out::H264) => {
            a.extend([s("-c:v"), s("h264_qsv"), s("-preset"), s("veryfast")]);
            lp(a);
        }
        (Hw::Qsv, Out::Hevc { .. }) => {
            a.extend([s("-c:v"), s("hevc_qsv"), s("-preset"), s("veryfast")]);
            lp(a);
        }
        (Hw::Vaapi, Out::H264) => {
            a.extend([s("-c:v"), s("h264_vaapi")]);
            lp(a);
        }
        (Hw::Vaapi, Out::Hevc { .. }) => {
            a.extend([s("-c:v"), s("hevc_vaapi")]);
            lp(a);
        }
        (Hw::Nvenc, Out::H264) => a.extend([s("-c:v"), s("h264_nvenc"), s("-preset"), s("p4")]),
        (Hw::Nvenc, Out::Hevc { .. }) => {
            a.extend([s("-c:v"), s("hevc_nvenc"), s("-preset"), s("p4")]);
        }
        (Hw::None, Out::H264) => a.extend([
            s("-c:v"),
            s("libx264"),
            s("-preset"),
            s("veryfast"),
            s("-crf"),
            s("23"),
            s("-sc_threshold"),
            s("0"),
        ]),
        (Hw::None, Out::Hevc { .. }) => a.extend([
            s("-c:v"),
            s("libx265"),
            s("-preset"),
            s("veryfast"),
            s("-crf"),
            s("26"),
        ]),
    }
    // `vpp_qsv` tags its output itself (see `tonemap::gpu_chain`).
    if tone.is_some_and(|t| t != ToneMap::QsvVpp) {
        // The picture is SDR now: say so in the stream, whatever the encoder copies over.
        a.extend([
            s("-color_primaries"),
            s("bt709"),
            s("-color_trc"),
            s("bt709"),
            s("-colorspace"),
            s("bt709"),
        ]);
    }
    if let Out::Hevc { ten_bit } = e.out {
        if ten_bit {
            a.extend([s("-profile:v"), s("main10")]);
        }
        a.extend([s("-tag:v"), s("hvc1")]);
    }
    a.extend(forced_idr(e.hw).map(s));
    // A graphics chip drops `-maxrate` when no `-b:v` stands beside it and writes with one quality,
    // whatever limit was asked for. The average stays a tenth below the limit. The CPU encoders keep
    // their quality (`-crf`) and hold `-maxrate` by themselves.
    if e.hw != Hw::None {
        if e.hw == Hw::Vaapi {
            a.extend([s("-rc_mode"), s("VBR")]);
        }
        a.extend([s("-b:v"), s((u64::from(br) * 9 / 10).to_string())]);
    }
    a.extend([
        s("-maxrate"),
        s(br.to_string()),
        s("-bufsize"),
        s((u64::from(br) * 2).to_string()),
        s("-force_key_frames"),
        s(format!("expr:gte(t,n_forced*{ENCODE_SEGMENT_SECS})")),
    ]);
}
