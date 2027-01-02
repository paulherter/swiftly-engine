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

/// How the CPU encodes: what an administrator changed ([`crate::hw::Tuning`]) and what this ffmpeg can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuEnc {
    pub preset: Option<&'static str>,
    pub crf: Option<u32>,
    pub threads: Option<u32>,
    /// Stereo with `libfdk_aac`.
    pub fdk_aac: bool,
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
    /// Interlaced source: woven on the card when it decodes, else `bwdif` is the first filter.
    pub deinterlace: bool,
    /// With `decode`: the subtitle is laid over the picture on the card.
    pub card_burn: bool,
    pub cpu: CpuEnc,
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
            card_burn: false,
            cpu: CpuEnc::default(),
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

/// The same on the card, for frames that are there already. None: not built for this kind of card.
pub(crate) fn card_deinterlace(hw: Hw) -> Option<&'static str> {
    match hw {
        Hw::Qsv => Some("deinterlace_qsv=mode=advanced"),
        Hw::Vaapi => Some("deinterlace_vaapi=auto=1"),
        Hw::Nvenc | Hw::None => None,
    }
}

/// Lays the second picture over the first, both in video memory.
pub(crate) fn card_overlay(hw: Hw) -> Option<&'static str> {
    match hw {
        Hw::Qsv => Some("overlay_qsv=eof_action=pass:repeatlast=0"),
        Hw::Vaapi => Some("overlay_vaapi=eof_action=pass:repeatlast=0"),
        Hw::Nvenc | Hw::None => None,
    }
}

/// Takes a drawn subtitle with its transparency to the card.
pub(crate) fn upload_overlay(hw: Hw) -> &'static str {
    match hw {
        Hw::Qsv => "format=bgra,hwupload=extra_hw_frames=64",
        _ => "format=bgra,hwupload",
    }
}

/// How often a second a styled subtitle is drawn for the card. Each drawing is a full transparent
/// picture the CPU makes and copies over; a line of text only changes every few seconds.
const ASS_RATE: u32 = 10;

/// The size a subtitle is drawn in for the card: that of the finished picture.
fn canvas((w, h): (u32, u32), height: Option<u32>) -> (u32, u32) {
    let (w, h) = (w.clamp(MIN_DIM, MAX_DIM), h.clamp(MIN_DIM, MAX_DIM));
    let (w, h) = match height {
        Some(to) => ((u64::from(w) * u64::from(to) / u64::from(h)) as u32, to),
        None => (w, h),
    };
    ((w & !1).max(2), (h & !1).max(2))
}

/// The whole picture on the card, subtitle included; only the subtitle itself is drawn on the CPU.
fn card_burn_graph(e: &Enc, chain: &str, height: Option<u32>) -> Option<String> {
    let lay = card_overlay(e.hw)?;
    let (w, h) = canvas(e.burn_size?, height);
    let up = upload_overlay(e.hw);
    let sub = if let Some(n) = e.burn {
        format!("[0:s:{}]scale={w}:{h},{up}[sub]", n.min(127))
    } else {
        let t = format!("{:.3}", e.start.max(0.0));
        let back = match e.start > 0.0 {
            true => format!("setpts=PTS-{t}/TB,"),
            false => String::new(),
        };
        format!(
            "alphasrc=s={w}x{h}:r={ASS_RATE}:start={t},format=bgra,subtitles=filename={ASS_SRC}:si={}:fontsdir={ASS_FONTS}:alpha=1:sub2video=1,{back}{up}[sub]",
            e.ass?.sub_pos.min(127)
        )
    };
    Some(format!("{sub};[0:v:0]{chain}[t];[t][sub]{lay}[v]"))
}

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

/// After a jump the Quick Sync decoder of ffmpeg gives pictures the time of others: the same chip reads the film by
/// VAAPI there, and the pictures go on to Quick Sync without a copy.
pub(crate) fn reads_by_vaapi(hw: Hw, start: f64) -> bool {
    hw == Hw::Qsv && start > 0.0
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
/// Every picture keeps its own time. On the grid of the frame rate, ffmpeg 7 shows the first picture twice
/// when the sound of the film begins a little before it (AAC), and all that follow come one picture late.
pub(crate) const OWN_TIMES: [&str; 4] = ["-fps_mode:v", "vfr", "-enc_time_base:v", "1:90000"];

pub(crate) fn encode_args(e: &Enc, a: &mut Vec<OsString>) {
    let ten = ten_of(e.out);
    let br = clamp_bitrate(e.bitrate);
    let height = e.height.map(|h| h.clamp(MIN_DIM, MAX_DIM));
    // Burning (image or styled text) happens on the CPU: the frames come down, and a GPU
    // tone-mapping filter would come before the burn, so a CPU one takes over.
    // A card that lays subtitles over the picture itself keeps the frames.
    let burning = (e.burn.is_some() || e.ass.is_some()) && !e.card_burn;
    let tone = effective_tone(e.hw, burning, e.tone);
    let decode = effective_decode(e.hw, e.decode, burning, e.tone);

    let (graph_pre, chain) = if decode {
        let over = reads_by_vaapi(e.hw, e.start).then(|| "hwmap,format=qsv".to_owned());
        let weave = card_deinterlace(e.hw).filter(|_| e.deinterlace);
        let chain = decoded_chain(e.hw, tone, height, ten);
        let all: Vec<String> = over
            .into_iter()
            .chain(weave.map(str::to_owned))
            .chain([chain])
            .collect();
        (Vec::new(), all.join(","))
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
    let on_card = (decode && e.card_burn)
        .then(|| card_burn_graph(e, &chain, height))
        .flatten();
    match e.burn {
        _ if on_card.is_some() => {
            a.extend([s("-filter_complex"), s(on_card.unwrap_or_default())]);
        }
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
            s(e.cpu.preset.unwrap_or("veryfast")),
            s("-crf"),
            s(e.cpu.crf.unwrap_or(23).to_string()),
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
    if let Some(n) = e.cpu.threads.filter(|_| e.hw == Hw::None) {
        a.extend([s("-threads:v"), s(n.to_string())]);
    }
    if let Out::Hevc { ten_bit } = e.out {
        if ten_bit {
            a.extend([s("-profile:v"), s("main10")]);
        }
        a.extend([s("-tag:v"), s("hvc1")]);
    }
    // Not yet with a card: not measured there.
    if e.hw == Hw::None {
        a.extend(OWN_TIMES.map(s));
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
