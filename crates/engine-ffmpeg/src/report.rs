//! What the server's GPU can really do: per render node a `vainfo`
//! parse plus a matrix of 1 s synthetic ffmpeg runs (encode and decode for H.264, HEVC 8/10-bit,
//! AV1, VP9, the full GPU pipeline the transcoder uses, tone mapping), and NVENC when an NVIDIA
//! driver is present. Every failure is mapped to a fixed [`Hint`]; ffmpeg's stderr never leaves
//! this module. Device paths come only from the scan of the `dri` directory.
//!
//! A run can hang a card, and a driver that resets it can take the screen or the whole machine with
//! it. So H.264 comes first and AV1 last, every run has a short limit, and after a hang nothing more
//! is tried on that card. [`crate::hw`] writes down what is about to run and remembers the result.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::argv::{Hw, gpu_chain, hw_input_args, s};

/// A step is one second of 720p and takes well under two seconds on a slow chip. A card that hangs
/// is reset by its kernel driver after up to ten seconds, so waiting longer tells nothing new.
const STEP_LIMIT: Duration = Duration::from_secs(8);
/// The first runs on a card (`vainfo`, then H.264) also wake it and read the driver from a disk
/// that may be asleep.
const FIRST_LIMIT: Duration = Duration::from_secs(12);
/// Making a clip on the processor: slow on a small chip, but it can not hang a card.
const CLIP_LIMIT: Duration = Duration::from_secs(20);
/// How long to wait for the output of a process that is already gone, or that nothing can end.
const READ_LIMIT: Duration = Duration::from_secs(1);
const IDLE_BETWEEN: Duration = Duration::from_millis(500);

/// How a GPU is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Qsv,
    Vaapi,
    Nvenc,
}

/// Fixed reasons with fixed texts. The browser gets the code and the text, never ffmpeg's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hint {
    /// The render node exists but this process may not open it (missing group).
    DeviceNotOpenable,
    NoRenderNode,
    KernelTooOld,
    #[serde(rename = "opencl_missing")]
    OpenClMissing,
    /// The distribution's Mesa build has the patent-encumbered codecs removed.
    CodecStrippedByMesa,
    NvencSessionLimit,
    ToolkitMissing,
    /// The driver did not start (wrong or missing VA driver).
    DriverFailed,
    /// The chip simply cannot do it. Not an error.
    NotSupported,
    /// The card stopped answering in this test, or the driver lost it.
    GpuHung,
    /// Not tried, because the card hung in an earlier test.
    NotTested,
    /// Not tried, because it could not be written down first.
    CacheNotWritable,
    Other,
}

impl Hint {
    pub fn code(self) -> &'static str {
        match self {
            Hint::DeviceNotOpenable => "device_not_openable",
            Hint::NoRenderNode => "no_render_node",
            Hint::KernelTooOld => "kernel_too_old",
            Hint::OpenClMissing => "opencl_missing",
            Hint::CodecStrippedByMesa => "codec_stripped_by_mesa",
            Hint::NvencSessionLimit => "nvenc_session_limit",
            Hint::ToolkitMissing => "toolkit_missing",
            Hint::DriverFailed => "driver_failed",
            Hint::NotSupported => "not_supported",
            Hint::GpuHung => "gpu_hung",
            Hint::NotTested => "not_tested",
            Hint::CacheNotWritable => "cache_not_writable",
            Hint::Other => "other",
        }
    }

    /// The fixed text. `gid` is the group that owns the device, `node` its path.
    pub fn text(self, node: Option<&str>, gid: Option<u32>) -> String {
        let n = node.unwrap_or("the render device");
        match self {
            Hint::DeviceNotOpenable => match gid {
                Some(g) => format!("Cannot open {n}. Add group {g} to the container (group_add: [\"{g}\"])."),
                None => format!("Cannot open {n}. Give the container access to it."),
            },
            Hint::NoRenderNode => "No graphics device found. Map /dev/dri into the container.".into(),
            Hint::KernelTooOld => "The kernel is too old for this GPU. Update the host kernel.".into(),
            Hint::OpenClMissing => "The OpenCL runtime is missing, so HDR tone mapping runs on the CPU.".into(),
            Hint::CodecStrippedByMesa => {
                "This system's graphics driver has video codecs removed. Use a driver build with codec support.".into()
            }
            Hint::NvencSessionLimit => "The NVIDIA card has reached its limit of parallel encodes.".into(),
            Hint::ToolkitMissing => "The NVIDIA driver libraries are not available inside the container.".into(),
            Hint::DriverFailed => format!("The graphics driver for {n} did not start."),
            Hint::NotSupported => "This graphics chip does not support it.".into(),
            Hint::GpuHung => "The graphics card stopped responding in this test. The processor does this part.".into(),
            Hint::NotTested => {
                "Not tested, because the graphics card stopped responding before. The processor does this part.".into()
            }
            Hint::CacheNotWritable => {
                "Not tested, because the server can not save anything in its cache folder. Check its space and its permissions.".into()
            }
            Hint::Other => "The test failed for an unknown reason.".into(),
        }
    }
}

/// Maps ffmpeg's or vainfo's error text to a hint. A table, tested; the first match wins and
/// permission problems come before the generic "failed to initialize" messages they cause.
pub fn classify_stderr(text: &str) -> Hint {
    const TABLE: &[(&str, Hint)] = &[
        // A lost card also makes everything after it fail, so these come first.
        ("device lost", Hint::GpuHung),
        ("device_lost", Hint::GpuHung),
        ("context is lost", Hint::GpuHung),
        ("context lost", Hint::GpuHung),
        ("gpu hang", Hint::GpuHung),
        ("gpu reset", Hint::GpuHung),
        ("operation canceled", Hint::GpuHung),
        ("permission denied", Hint::DeviceNotOpenable),
        ("operation not permitted", Hint::DeviceNotOpenable),
        ("failed to open the given device", Hint::DeviceNotOpenable),
        ("cannot load libcuda", Hint::ToolkitMissing),
        ("libnvidia-encode", Hint::ToolkitMissing),
        ("cannot load libnvcuvid", Hint::ToolkitMissing),
        (
            "openencodesessionex failed: out of memory",
            Hint::NvencSessionLimit,
        ),
        ("incompatible client key", Hint::NvencSessionLimit),
        ("no opencl platforms", Hint::OpenClMissing),
        (
            "failed to get number of opencl platforms",
            Hint::OpenClMissing,
        ),
        ("opencl", Hint::OpenClMissing),
        ("no va display found", Hint::DriverFailed),
        ("failed to initialize display", Hint::DriverFailed),
        ("vainitialize failed", Hint::DriverFailed),
        ("failed to initialise vaapi connection", Hint::DriverFailed),
        ("va_open_display", Hint::DriverFailed),
        ("error creating a mfx session", Hint::DriverFailed),
        ("no usable encoding profile found", Hint::NotSupported),
        ("no usable decoding profile found", Hint::NotSupported),
        ("function not implemented", Hint::NotSupported),
        ("not supported", Hint::NotSupported),
        ("unsupported", Hint::NotSupported),
        ("hwaccel initialisation returned error", Hint::NotSupported),
    ];
    let t = text.to_ascii_lowercase();
    TABLE
        .iter()
        .find(|(p, _)| t.contains(p))
        .map_or(Hint::Other, |(_, h)| *h)
}

/// Whether a codec step works, and how sure we are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Support {
    /// A real ffmpeg run on this machine worked.
    Yes,
    /// The driver lists it but no test ran (no generator for that codec).
    Listed,
    #[default]
    No,
}

impl Support {
    pub fn proven(self) -> bool {
        self == Support::Yes
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodecCaps {
    pub dec: Support,
    pub enc: Support,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caps {
    pub h264: CodecCaps,
    pub hevc8: CodecCaps,
    pub hevc10: CodecCaps,
    pub av1: CodecCaps,
    pub vp9: CodecCaps,
    /// DVDs and television. Asked on Intel only.
    #[serde(default)]
    pub mpeg2: CodecCaps,
}

impl Caps {
    /// Decode key as the planner names a source: codec name and 10-bit flag.
    pub fn decodes(&self, codec: &str, ten_bit: bool) -> bool {
        match (codec, ten_bit) {
            ("h264", false) => self.h264.dec.proven(),
            ("hevc", false) => self.hevc8.dec.proven(),
            ("hevc", true) => self.hevc10.dec.proven(),
            ("av1", _) => self.av1.dec.proven(),
            ("vp9", _) => self.vp9.dec.proven(),
            ("mpeg2video", false) => self.mpeg2.dec.proven(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepError {
    /// Which test, e.g. `encode_hevc10`.
    pub step: String,
    pub hint: Hint,
    pub code: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceReport {
    /// `/dev/dri/renderD128`; none for NVENC.
    pub node: Option<String>,
    pub name: Option<String>,
    /// `intel`, `amd`, `nvidia` or `unknown`.
    pub vendor: String,
    pub driver: Option<String>,
    pub method: Option<Method>,
    pub caps: Caps,
    /// First tone-mapping method that worked: `tonemap_vaapi`, `vpp_qsv`, `libplacebo`, `tonemap_opencl`.
    pub tonemap: Option<String>,
    pub low_power: bool,
    /// The complete pipeline the transcoder runs (GPU decode, GPU scale, GPU H.264 encode) worked.
    pub pipeline: bool,
    /// A subtitle was laid over the picture without the frames leaving the card.
    #[serde(default)]
    pub overlay: bool,
    /// The card deinterlaced.
    #[serde(default)]
    pub deinterlace: bool,
    pub device_gid: Option<u32>,
    pub errors: Vec<StepError>,
}

impl DeviceReport {
    /// Usable as the transcoder's device: H.264 encode and the full pipeline proven.
    pub fn usable(&self) -> bool {
        self.method.is_some() && self.caps.h264.enc.proven()
    }

    /// Red row for the UI: a failure that is not simply "this chip cannot".
    pub fn has_red(&self) -> bool {
        self.errors.iter().any(|e| e.hint != Hint::NotSupported)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HwReport {
    pub devices: Vec<DeviceReport>,
    pub ffmpeg_version: String,
    pub kernel: String,
    /// Seconds since the Unix epoch.
    pub probed_at: u64,
    /// Report-level problem with no device attached (no render node at all).
    pub hint: Option<Hint>,
}

impl HwReport {
    pub fn empty(ffmpeg_version: String, kernel: String) -> Self {
        HwReport {
            devices: Vec::new(),
            ffmpeg_version,
            kernel,
            probed_at: now_secs(),
            hint: Some(Hint::NoRenderNode),
        }
    }

    /// The device the transcoder should use: the first usable one.
    pub fn best(&self) -> Option<&DeviceReport> {
        self.devices.iter().find(|d| d.usable())
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------- vainfo

/// What `vainfo` printed: the driver and every `profile : entrypoint` pair.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaInfo {
    pub driver: Option<String>,
    pub entries: Vec<(String, String)>,
}

impl VaInfo {
    pub fn has(&self, profile: &str, entry: &str) -> bool {
        self.entries.iter().any(|(p, e)| p == profile && e == entry)
    }

    fn any(&self, profiles: &[&str], entries: &[&str]) -> bool {
        profiles
            .iter()
            .any(|p| entries.iter().any(|e| self.has(p, e)))
    }

    pub fn decode(&self, profiles: &[&str]) -> bool {
        self.any(profiles, &["VAEntrypointVLD"])
    }

    pub fn encode(&self, profiles: &[&str]) -> bool {
        self.any(
            profiles,
            &["VAEntrypointEncSlice", "VAEntrypointEncSliceLP"],
        )
    }

    pub fn low_power(&self) -> bool {
        self.entries
            .iter()
            .any(|(_, e)| e == "VAEntrypointEncSliceLP")
    }
}

/// Parses `vainfo` output (text only; the process is run elsewhere).
pub fn parse_vainfo(text: &str) -> VaInfo {
    let mut v = VaInfo::default();
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("vainfo: Driver version:") {
            v.driver = Some(rest.trim().to_owned());
        } else if let Some((p, e)) = l.split_once(':')
            && p.trim_start().starts_with("VAProfile")
            && e.trim_start().starts_with("VAEntrypoint")
        {
            v.entries.push((p.trim().to_owned(), e.trim().to_owned()));
        }
    }
    v
}

const H264_P: &[&str] = &[
    "VAProfileH264Main",
    "VAProfileH264High",
    "VAProfileH264ConstrainedBaseline",
];
const HEVC8_P: &[&str] = &["VAProfileHEVCMain"];
const HEVC10_P: &[&str] = &["VAProfileHEVCMain10"];
const AV1_P: &[&str] = &["VAProfileAV1Profile0"];
const VP9_P: &[&str] = &["VAProfileVP9Profile0", "VAProfileVP9Profile2"];

// ---------------------------------------------------------------- argv for the test matrix

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc8,
    Hevc10,
    Av1,
    Vp9,
}

impl Codec {
    const ALL: [Codec; 5] = [
        Codec::H264,
        Codec::Hevc8,
        Codec::Hevc10,
        Codec::Vp9,
        Codec::Av1,
    ];

    fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc8 => "hevc8",
            Codec::Hevc10 => "hevc10",
            Codec::Av1 => "av1",
            Codec::Vp9 => "vp9",
        }
    }

    fn ten_bit(self) -> bool {
        self == Codec::Hevc10
    }

    fn hw_encoder(self, m: Method) -> Option<&'static str> {
        Some(match (m, self) {
            (Method::Qsv, Codec::H264) => "h264_qsv",
            (Method::Qsv, Codec::Hevc8 | Codec::Hevc10) => "hevc_qsv",
            (Method::Qsv, Codec::Av1) => "av1_qsv",
            (Method::Vaapi, Codec::H264) => "h264_vaapi",
            (Method::Vaapi, Codec::Hevc8 | Codec::Hevc10) => "hevc_vaapi",
            (Method::Vaapi, Codec::Av1) => "av1_vaapi",
            (Method::Nvenc, Codec::H264) => "h264_nvenc",
            (Method::Nvenc, Codec::Hevc8 | Codec::Hevc10) => "hevc_nvenc",
            (Method::Nvenc, Codec::Av1) => "av1_nvenc",
            _ => return None,
        })
    }

    /// A software encoder that makes a decode test clip when the GPU cannot encode the codec.
    fn sw_encoder(self) -> &'static [&'static str] {
        match self {
            Codec::H264 => &["-c:v", "libx264", "-preset", "ultrafast"],
            Codec::Hevc8 => &[
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-x265-params",
                "log-level=none",
            ],
            Codec::Hevc10 => &[
                "-c:v",
                "libx265",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p10le",
                "-x265-params",
                "log-level=none",
            ],
            Codec::Av1 => &["-c:v", "libsvtav1", "-preset", "12"],
            Codec::Vp9 => &[
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
            ],
        }
    }

    fn ext(self) -> &'static str {
        if self == Codec::Vp9 { "mkv" } else { "mp4" }
    }
}

fn base() -> Vec<OsString> {
    ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(s)
        .collect()
}

/// Encode `codec` on the GPU from a synthetic source into `out` (or to the null muxer).
pub fn encode_argv(m: Method, dev: &Path, c: Codec, out: Option<&Path>) -> Option<Vec<OsString>> {
    let enc = c.hw_encoder(m)?;
    let mut a = base();
    let hw = match m {
        Method::Qsv => Hw::Qsv,
        Method::Vaapi => Hw::Vaapi,
        Method::Nvenc => Hw::None,
    };
    hw_input_args(hw, dev, false, &mut a);
    a.extend([s("-f"), s("lavfi"), s("-i")]);
    a.push(s(format!(
        "testsrc2=size=1280x720:rate=25:duration=1{}",
        if c.ten_bit() {
            ",format=yuv420p10le"
        } else {
            ""
        }
    )));
    let fmt = if c.ten_bit() { "p010" } else { "nv12" };
    match m {
        Method::Qsv => a.extend([
            s("-vf"),
            s(format!("format={fmt},hwupload=extra_hw_frames=64")),
        ]),
        Method::Vaapi => a.extend([s("-vf"), s(format!("format={fmt},hwupload"))]),
        Method::Nvenc => a.extend([s("-vf"), s(format!("format={fmt}"))]),
    }
    a.extend([s("-c:v"), s(enc)]);
    if c.ten_bit() {
        a.extend([s("-profile:v"), s("main10")]);
    }
    a.extend([s("-frames:v"), s("25")]);
    match out {
        Some(p) => a.extend([s("-y"), p.as_os_str().to_owned()]),
        None => a.extend([s("-f"), s("null"), s("-")]),
    }
    Some(a)
}

/// The MPEG-2 clip, made on the CPU.
fn mpeg2_clip_argv(out: &Path) -> Vec<OsString> {
    let mut a = base();
    a.extend([s("-f"), s("lavfi"), s("-i")]);
    a.push(s("testsrc2=size=720x576:rate=25:duration=1,format=yuv420p"));
    a.extend([s("-c:v"), s("mpeg2video"), s("-b:v"), s("4M")]);
    a.extend([s("-y"), out.as_os_str().to_owned()]);
    a
}

/// Software-encoded clip for the decode test of `c`.
pub fn clip_argv(c: Codec, out: &Path) -> Vec<OsString> {
    let mut a = base();
    a.extend([s("-f"), s("lavfi"), s("-i")]);
    a.push(s("testsrc2=size=1280x720:rate=25:duration=1"));
    a.extend(c.sw_encoder().iter().map(|x| s(*x)));
    a.extend([s("-frames:v"), s("25"), s("-y"), out.as_os_str().to_owned()]);
    a
}

/// Decode `clip` on the GPU, frames kept in video memory, to the null muxer.
pub fn decode_argv(m: Method, dev: &Path, clip: &Path) -> Option<Vec<OsString>> {
    let hw = match m {
        Method::Qsv => Hw::Qsv,
        Method::Vaapi => Hw::Vaapi,
        Method::Nvenc => return None,
    };
    let mut a = base();
    hw_input_args(hw, dev, true, &mut a);
    a.extend([s("-i"), crate::argv::file_arg(clip)]);
    a.extend([s("-f"), s("null"), s("-")]);
    Some(a)
}

/// The production pipeline: GPU decode, GPU scale to 360p, GPU H.264 encode.
pub fn pipeline_argv(m: Method, dev: &Path, clip: &Path) -> Option<Vec<OsString>> {
    let hw = match m {
        Method::Qsv => Hw::Qsv,
        Method::Vaapi => Hw::Vaapi,
        Method::Nvenc => return None,
    };
    let mut a = base();
    hw_input_args(hw, dev, true, &mut a);
    a.extend([s("-i"), crate::argv::file_arg(clip)]);
    a.extend([s("-vf"), s(gpu_chain(hw, Some(360)))]);
    a.extend([
        s("-c:v"),
        s(if hw == Hw::Qsv {
            "h264_qsv"
        } else {
            "h264_vaapi"
        }),
        s("-f"),
        s("null"),
        s("-"),
    ]);
    Some(a)
}

/// One more filter inside the production pipeline: `overlay` (a half transparent picture over the
/// film) or `deinterlace`, with nothing coming back from the card in between.
pub fn extra_argv(m: Method, dev: &Path, clip: &Path, step: &str) -> Option<Vec<OsString>> {
    let (hw, enc) = match m {
        Method::Qsv => (Hw::Qsv, "h264_qsv"),
        Method::Vaapi => (Hw::Vaapi, "h264_vaapi"),
        Method::Nvenc => return None,
    };
    let chain = gpu_chain(hw, Some(360));
    let graph = if step == "overlay" {
        format!(
            "color=c=red@0.5:s=640x360:r=10:d=1,{}[sub];[0:v:0]{chain}[t];[t][sub]{}[v]",
            crate::chain::upload_overlay(hw),
            crate::chain::card_overlay(hw)?
        )
    } else {
        let weave = crate::chain::card_deinterlace(hw)?;
        format!("[0:v:0]{weave},{chain}[v]")
    };
    let mut a = base();
    hw_input_args(hw, dev, true, &mut a);
    a.extend([s("-i"), crate::argv::file_arg(clip)]);
    a.extend([s("-filter_complex"), s(graph), s("-map"), s("[v]")]);
    a.extend([s("-c:v"), s(enc), s("-f"), s("null"), s("-")]);
    Some(a)
}

/// HDR10-tagged 10-bit source through one tone-mapping filter, on the GPU, to the null muxer.
pub fn tonemap_argv(m: Method, dev: &Path, filter: &str) -> Vec<OsString> {
    let mut a = base();
    let hw = if m == Method::Qsv { Hw::Qsv } else { Hw::Vaapi };
    hw_input_args(hw, dev, false, &mut a);
    if filter == "tonemap_opencl" {
        a.extend([
            s("-init_hw_device"),
            s("opencl=ocl@va"),
            s("-filter_hw_device"),
            s("ocl"),
        ]);
    }
    a.extend([s("-f"), s("lavfi"), s("-i")]);
    a.push(s(
        "testsrc2=size=1280x720:rate=25:duration=1,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
    ));
    let chain = match filter {
        "tonemap_vaapi" => "format=p010,hwupload,tonemap_vaapi=format=nv12".to_owned(),
        "libplacebo" => format!(
            "format=p010,hwupload,{}",
            crate::tonemap::placebo_chain("w=-2:h=360:", "nv12")
        ),
        "vpp_qsv" => {
            format!(
                "format=p010,hwupload=extra_hw_frames=64,vpp_qsv=tonemap=1:format=nv12:{}",
                crate::tonemap::QSV_SDR
            )
        }
        _ => "format=p010,hwupload,tonemap_opencl=tonemap=hable:format=nv12,hwdownload,format=nv12"
            .to_owned(),
    };
    let chain = if filter == "tonemap_opencl" {
        // The frames go VA -> OpenCL and back; the filter graph needs the OpenCL device.
        chain.replace("hwupload,", "hwupload,hwmap=derive_device=opencl,")
    } else {
        chain
    };
    a.extend([
        s("-vf"),
        s(chain),
        s("-frames:v"),
        s("10"),
        s("-f"),
        s("null"),
        s("-"),
    ]);
    a
}

// ---------------------------------------------------------------- running a step

struct Step {
    ok: bool,
    /// The card did not answer in time, or the driver said that it lost it.
    hung: bool,
    stderr: String,
}

pub(crate) struct Ran {
    ok: bool,
    timed_out: bool,
    pub out: String,
    err: String,
}

impl Ran {
    fn text(&self) -> String {
        format!("{}\n{}", self.out, self.err)
    }
}

/// Reads a pipe to its end on a thread of its own.
fn drain(
    pipe: Option<impl std::io::Read + Send + 'static>,
    max: u64,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    if let Some(p) = pipe {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = std::io::Read::read_to_end(&mut p.take(max), &mut b);
            let _ = tx.send(b);
        });
    }
    rx
}

/// Runs one tool with a wall-clock limit; the whole process group dies at the limit. A process
/// stuck in the driver can not be ended, not even by SIGKILL, and keeps its pipes open: neither
/// its exit nor its output is waited for longer than a moment. `None` when it does not start.
pub(crate) fn run(cmd: &mut Command, limit: Duration) -> Option<Ran> {
    crate::proc::clean_env(cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().ok()?;
    let out = drain(child.stdout.take(), 1 << 17);
    let err = drain(child.stderr.take(), 1 << 17);
    let start = Instant::now();
    let (ok, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(st)) => break (st.success(), false),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = crate::proc::kill_group(&mut child);
                break (false, true);
            }
            Err(_) => {
                let _ = crate::proc::kill_group(&mut child);
                break (false, false);
            }
        }
    };
    let text = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
        let b = rx.recv_timeout(READ_LIMIT).unwrap_or_default();
        String::from_utf8_lossy(&b).into_owned()
    };
    Some(Ran {
        ok,
        timed_out,
        out: text(out),
        err: text(err),
    })
}

fn run_step(ffmpeg: &Path, args: &[OsString], limit: Duration) -> Step {
    let Some(r) = run(Command::new(ffmpeg).args(args), limit) else {
        return Step {
            ok: false,
            hung: false,
            stderr: "cannot start ffmpeg".into(),
        };
    };
    // Some drivers only print that the card was lost, and ffmpeg still ends well.
    let hung = r.timed_out || classify_stderr(&r.err) == Hint::GpuHung;
    Step {
        ok: r.ok && !hung,
        hung,
        stderr: r.err,
    }
}

// ---------------------------------------------------------------- the probe

/// Where the probe reads things; a parameter so tests can point it at temp dirs.
#[derive(Debug, Clone)]
pub struct ProbeEnv {
    pub ffmpeg: PathBuf,
    /// `vainfo` to run, or none.
    pub vainfo: Option<PathBuf>,
    /// `/dev/dri`.
    pub dri: PathBuf,
    /// `/sys/class/drm`.
    pub sys_drm: PathBuf,
    /// `/dev/nvidiactl`.
    pub nvidia_ctl: PathBuf,
    /// `/sys/module/nvidia/version`.
    pub nvidia_version: PathBuf,
    /// Scratch dir for generated clips; created and removed by the probe.
    pub scratch: PathBuf,
    /// Version of this server: another one tests again.
    pub engine: String,
    /// Limit of the runs that wake a card (`vainfo`, the first encode), and of every other one.
    pub first_limit: Duration,
    pub step_limit: Duration,
}

impl ProbeEnv {
    pub fn system(ffmpeg: &Path, cache: &Path) -> Self {
        let sibling = ffmpeg
            .parent()
            .map(|p| p.join("vainfo"))
            .filter(|p| p.exists());
        ProbeEnv {
            ffmpeg: ffmpeg.to_path_buf(),
            vainfo: Some(sibling.unwrap_or_else(|| PathBuf::from("vainfo"))),
            dri: PathBuf::from("/dev/dri"),
            sys_drm: PathBuf::from("/sys/class/drm"),
            nvidia_ctl: PathBuf::from("/dev/nvidiactl"),
            nvidia_version: PathBuf::from("/sys/module/nvidia/version"),
            scratch: cache.join("hwprobe"),
            engine: env!("CARGO_PKG_VERSION").to_owned(),
            first_limit: FIRST_LIMIT,
            step_limit: STEP_LIMIT,
        }
    }
}

fn vendor_of(id: &str) -> &'static str {
    match id.trim().to_ascii_lowercase().as_str() {
        "0x8086" => "intel",
        "0x1002" => "amd",
        "0x10de" => "nvidia",
        _ => "unknown",
    }
}

fn read_trim(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|t| t.trim().to_owned())
}

pub fn kernel_release() -> String {
    read_trim(Path::new("/proc/sys/kernel/osrelease")).unwrap_or_default()
}

pub fn ffmpeg_version(ffmpeg: &Path) -> String {
    let mut c = Command::new(ffmpeg);
    c.arg("-version");
    run(&mut c, Duration::from_secs(10))
        .and_then(|r| r.out.lines().next().map(str::to_owned))
        .unwrap_or_default()
}

/// Kernel `major.minor` from an osrelease string.
pub fn kernel_major_minor(rel: &str) -> Option<(u32, u32)> {
    let mut it = rel.split(['.', '-']);
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn step_error(step: &str, hint: Hint, node: Option<&str>, gid: Option<u32>) -> StepError {
    StepError {
        step: step.into(),
        hint,
        code: hint.code().into(),
        text: hint.text(node, gid),
    }
}

fn gid_of(p: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| m.gid())
    }
    #[cfg(not(unix))]
    {
        let _ = p;
        None
    }
}

fn can_open(p: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(p)
        .is_ok()
}

/// Every test in the order it runs. H.264 first, so the everyday case is known before anything
/// newer is tried; AV1, which hung a card for real, last.
const STEPS: [&str; 15] = [
    "vainfo",
    "encode_h264",
    "decode_h264",
    "pipeline_h264",
    "encode_hevc8",
    "decode_hevc8",
    "encode_hevc10",
    "decode_hevc10",
    "decode_vp9",
    "tonemap",
    "encode_av1",
    "decode_av1",
    "overlay",
    "deinterlace",
    "decode_mpeg2",
];
const NVENC: [Codec; 4] = [Codec::H264, Codec::Hevc8, Codec::Hevc10, Codec::Av1];

/// Notes the tests from position `from` on as not tried. Nothing not tried counts as working.
fn mark_untested(d: &mut DeviceReport, from: usize, why: Hint) {
    let nvenc = d.node.is_none();
    let mut left = Vec::new();
    for s in STEPS.iter().skip(from.max(1)) {
        let has = match *s {
            "overlay" | "deinterlace" | "decode_mpeg2" => d.vendor == "intel",
            s => !nvenc || NVENC.iter().any(|c| s == format!("encode_{}", c.name())),
        };
        if has {
            left.push(step_error(s, why, d.node.as_deref(), d.device_gid));
        }
    }
    // The page shows the first reason: a hang already stands there.
    let at = if why == Hint::NotTested {
        d.errors.len()
    } else {
        0
    };
    d.errors.splice(at..at, left);
}

fn position(step: &str) -> usize {
    STEPS.iter().position(|s| *s == step).unwrap_or(STEPS.len())
}

/// The card hung in `step`: exactly that is off, and what comes after it was not tried. What
/// worked before stays. The reason goes to the front, because the page shows the first one.
pub(crate) fn mark_hung(d: &mut DeviceReport, step: &str) {
    match step {
        "pipeline_h264" => d.pipeline = false,
        "tonemap" => d.tonemap = None,
        "overlay" => d.overlay = false,
        "deinterlace" => d.deinterlace = false,
        "decode_mpeg2" => d.caps.mpeg2.dec = Support::No,
        _ => {
            for c in Codec::ALL {
                if step == format!("encode_{}", c.name()) {
                    set_caps(&mut d.caps, c).enc = Support::No;
                } else if step == format!("decode_{}", c.name()) {
                    set_caps(&mut d.caps, c).dec = Support::No;
                }
            }
        }
    }
    if step == "encode_h264" {
        d.method = None;
    }
    d.errors.retain(|e| e.step != step);
    let e = step_error(step, Hint::GpuHung, d.node.as_deref(), d.device_gid);
    d.errors.insert(0, e);
    mark_untested(d, position(step) + 1, Hint::NotTested);
}

/// The driver gave no answer at a start: that is a hang like any other, what was proven stays.
pub(crate) fn note_silent(d: &mut DeviceReport) {
    let e = step_error("vainfo", Hint::GpuHung, d.node.as_deref(), d.device_gid);
    d.errors.retain(|o| o.step != e.step);
    d.errors.insert(0, e);
}

/// What is known about a render node without asking its driver anything.
fn blank(env: &ProbeEnv, node: Option<&Path>) -> DeviceReport {
    let sys = node.and_then(Path::file_name).map(|n| sys_device(env, n));
    let read = |f: &str| read_trim(&sys.as_ref()?.join(f));
    DeviceReport {
        node: node.map(|n| n.display().to_string()),
        name: read("product_name").or_else(|| read("label")),
        vendor: match node {
            Some(_) => read("vendor").map_or("unknown", |v| vendor_of(&v)),
            None => "nvidia",
        }
        .into(),
        driver: None,
        method: None,
        caps: Caps::default(),
        tonemap: None,
        low_power: false,
        pipeline: false,
        overlay: false,
        deinterlace: false,
        device_gid: node.and_then(gid_of),
        errors: Vec::new(),
    }
}

fn sys_device(env: &ProbeEnv, name: &std::ffi::OsStr) -> PathBuf {
    env.sys_drm.join(name).join("device")
}

/// A node this process may not open.
pub(crate) fn closed(env: &ProbeEnv, node: &Path, kernel: &str) -> DeviceReport {
    let mut d = blank(env, Some(node));
    let old = kernel_major_minor(kernel).is_some_and(|k| k < (5, 17)) && d.vendor == "intel";
    let hint = if old {
        Hint::KernelTooOld
    } else {
        Hint::DeviceNotOpenable
    };
    let e = step_error("open", hint, d.node.as_deref(), d.device_gid);
    d.errors.push(e);
    d
}

/// A remembered report for the node its card has now: the numbers can change places at a restart.
pub(crate) fn moved_to(mut d: DeviceReport, node: &Path) -> DeviceReport {
    let now = node.display().to_string();
    if d.node.as_ref() != Some(&now) {
        d.device_gid = gid_of(node);
        for e in &mut d.errors {
            e.text = e.hint.text(Some(&now), d.device_gid);
        }
        d.node = Some(now);
    }
    d
}

/// Which card a render node is: chip and slot, read from files. The number in the node's name is
/// left out, it can change at a restart.
fn card_id(env: &ProbeEnv, node: &Path) -> String {
    let name = node.file_name().unwrap_or_default();
    let sys = sys_device(env, name);
    match (
        read_trim(&sys.join("vendor")),
        read_trim(&sys.join("device")),
    ) {
        (Some(v), Some(d)) => format!("{v}:{d} {}", target_name(&sys)),
        _ => name.to_string_lossy().into_owned(),
    }
}

/// The name of what a link in `/sys` points to.
fn target_name(p: &Path) -> String {
    std::fs::canonicalize(p)
        .ok()
        .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

/// The NVIDIA cards together, as a card of its own: NVENC does not go through a render node.
fn nvenc_id(env: &ProbeEnv) -> Option<String> {
    env.nvidia_ctl.exists().then(|| {
        let chips = nodes(&env.sys_drm).into_iter().filter(|n| {
            read_trim(&n.join("device/vendor")).is_some_and(|v| vendor_of(&v) == "nvidia")
        });
        let ids: Vec<String> = chips.map(|n| card_id(env, &n)).collect();
        format!("nvenc {}", ids.join(" ")).trim_end().to_owned()
    })
}

/// The kernel's part of a card's driver, read from files: its name, for NVENC its version.
pub(crate) fn module(env: &ProbeEnv, node: Option<&Path>) -> String {
    match node.and_then(Path::file_name) {
        Some(name) => target_name(&sys_device(env, name).join("driver")),
        None => read_trim(&env.nvidia_version).unwrap_or_default(),
    }
}

fn vainfo(env: &ProbeEnv, node: &Path) -> Option<Ran> {
    let mut c = Command::new(env.vainfo.as_ref()?);
    c.args(["--display", "drm", "--device"]).arg(node);
    run(&mut c, env.first_limit)
}

/// The driver did not answer in time.
pub(crate) struct NoAnswer;

/// The driver a card has now. It only says its name, nothing is encoded or decoded.
pub(crate) fn driver(env: &ProbeEnv, node: &Path) -> Result<Option<String>, NoAnswer> {
    match vainfo(env, node) {
        Some(r) if r.timed_out => Err(NoAnswer),
        Some(r) if r.ok => Ok(parse_vainfo(&r.text()).driver),
        _ => Ok(None),
    }
}

/// No more tests on this card in this run.
struct Stop;

/// Told before every run on a card (with the name of the step) and after it. False before a run:
/// it can not be written down, so it must not happen.
pub(crate) type Note<'a> = &'a mut dyn FnMut(&DeviceReport, Option<&str>) -> bool;

struct Probe<'a> {
    env: &'a ProbeEnv,
    note: Note<'a>,
    r: DeviceReport,
    first: bool,
}

impl Probe<'_> {
    fn begins(&mut self, step: &str) -> Result<(), Stop> {
        if (self.note)(&self.r, Some(step)) {
            return Ok(());
        }
        tracing::warn!(node = ?self.r.node, step, "the hardware test stops here: what is about to run can not be written down");
        mark_untested(&mut self.r, position(step), Hint::CacheNotWritable);
        Err(Stop)
    }

    fn ended(&mut self, step: &str, hung: bool) -> Result<(), Stop> {
        if hung {
            tracing::warn!(node = ?self.r.node, step, "the graphics card hung in its test: this is off, nothing more is tried on it");
            mark_hung(&mut self.r, step);
        }
        (self.note)(&self.r, None);
        if hung { Err(Stop) } else { Ok(()) }
    }

    /// One ffmpeg run on the card.
    fn gpu(&mut self, step: &str, args: &[OsString]) -> Result<Step, Stop> {
        let limit = if std::mem::take(&mut self.first) {
            self.env.first_limit
        } else {
            self.env.step_limit
        };
        self.begins(step)?;
        let st = run_step(&self.env.ffmpeg, args, limit);
        self.ended(step, st.hung)?;
        Ok(st)
    }

    fn fail(&mut self, step: &str, hint: Hint) {
        let hint = proven_hint(hint, self.r.method.is_some());
        let e = step_error(step, hint, self.r.node.as_deref(), self.r.device_gid);
        self.r.errors.push(e);
    }

    fn node(&mut self, node: &Path) -> Result<(), Stop> {
        // vainfo: the driver's own list of profiles.
        let mut va = VaInfo::default();
        self.begins("vainfo")?;
        let ran = vainfo(self.env, node);
        self.ended("vainfo", false)?;
        match ran {
            // No answer says nothing about the card: a real run decides.
            Some(r) if r.timed_out => tracing::warn!(?node, "vainfo does not answer"),
            Some(r) if r.ok => {
                va = parse_vainfo(&r.text());
                self.r.driver = va.driver.clone();
            }
            Some(r) => self.fail("vainfo", classify_stderr(&r.text())),
            None => {}
        }
        self.r.low_power = va.low_power();
        let methods: &[Method] = match self.r.vendor.as_str() {
            "intel" => &[Method::Qsv, Method::Vaapi],
            _ => &[Method::Vaapi],
        };
        let mut first_fail = None;
        for &m in methods {
            // A method counts when it can encode H.264 for real.
            let Some(h264) = encode_argv(m, node, Codec::H264, None) else {
                continue;
            };
            let st = self.gpu("encode_h264", &h264)?;
            if st.ok {
                self.r.method = Some(m);
                self.r.caps.h264.enc = Support::Yes;
                break;
            }
            first_fail.get_or_insert(st.stderr);
        }
        let Some(m) = self.r.method else {
            let mut hint = classify_stderr(&first_fail.unwrap_or_default());
            if self.r.vendor == "amd"
                && !va.entries.is_empty()
                && !va.encode(H264_P)
                && !va.decode(H264_P)
            {
                hint = Hint::CodecStrippedByMesa;
            }
            self.fail("encode_h264", hint);
            return Ok(());
        };
        let _ = std::fs::create_dir_all(&self.env.scratch);
        let end = self.codecs(node, m, &va);
        for c in Codec::ALL {
            let _ = std::fs::remove_file(self.clip(c));
        }
        let _ = std::fs::remove_dir(&self.env.scratch);
        end
    }

    fn clip(&self, c: Codec) -> PathBuf {
        let name = format!("{}-{}.{}", c.name(), std::process::id(), c.ext());
        self.env.scratch.join(name)
    }

    fn codecs(&mut self, node: &Path, m: Method, va: &VaInfo) -> Result<(), Stop> {
        for c in Codec::ALL {
            if c == Codec::Av1 {
                self.tonemap(node, m)?;
            }
            std::thread::sleep(IDLE_BETWEEN);
            self.codec(node, m, va, c)?;
        }
        self.extras(node, m)
    }

    /// What keeps burned-in subtitles and interlaced films on the card. Last, so that a card that
    /// hangs here keeps everything else. Only Intel: no other card was ever seen doing it.
    fn extras(&mut self, node: &Path, m: Method) -> Result<(), Stop> {
        if self.r.vendor != "intel" || !self.r.pipeline {
            return Ok(());
        }
        let clip = self.clip(Codec::H264);
        for step in ["overlay", "deinterlace"] {
            let Some(args) = extra_argv(m, node, &clip, step) else {
                continue;
            };
            std::thread::sleep(IDLE_BETWEEN);
            let st = self.gpu(step, &args)?;
            match step {
                "overlay" => self.r.overlay = st.ok,
                _ => self.r.deinterlace = st.ok,
            }
            if !st.ok {
                self.fail(step, Hint::NotSupported);
            }
        }
        // No card writes MPEG-2, so the clip comes from the CPU.
        let clip = self.clip(Codec::H264).with_extension("ts");
        if !run_step(&self.env.ffmpeg, &mpeg2_clip_argv(&clip), CLIP_LIMIT).ok {
            return Ok(());
        }
        let step = match decode_argv(m, node, &clip) {
            Some(args) => self.gpu("decode_mpeg2", &args).map(|st| st.ok),
            None => Ok(false),
        };
        let _ = std::fs::remove_file(&clip);
        if step? {
            self.r.caps.mpeg2.dec = Support::Yes;
        } else {
            self.fail("decode_mpeg2", Hint::NotSupported);
        }
        Ok(())
    }

    fn codec(&mut self, node: &Path, m: Method, va: &VaInfo, c: Codec) -> Result<(), Stop> {
        let have_va = !va.entries.is_empty();
        let clip = self.clip(c);
        let mut generated = false;
        // Encode (VP9 has no GPU encoder in our set).
        if let Some(args) = encode_argv(m, node, c, Some(&clip)) {
            let step = format!("encode_{}", c.name());
            // Skip tests the driver says cannot work, unless vainfo gave us nothing.
            if c == Codec::H264 {
                generated = self.gpu(&step, &args)?.ok;
            } else if !have_va || listed_enc(va, c) {
                let st = self.gpu(&step, &args)?;
                if st.ok {
                    set_caps(&mut self.r.caps, c).enc = Support::Yes;
                    generated = true;
                } else {
                    self.fail(&step, classify_stderr(&st.stderr));
                }
            } else {
                self.fail(&step, Hint::NotSupported);
            }
        }
        if !generated {
            // A software encoder makes the clip, when this ffmpeg has one.
            generated = run_step(&self.env.ffmpeg, &clip_argv(c, &clip), CLIP_LIMIT).ok;
        }
        if !generated {
            if listed_dec(va, c) {
                set_caps(&mut self.r.caps, c).dec = Support::Listed;
            }
            return Ok(());
        }
        let Some(args) = decode_argv(m, node, &clip) else {
            return Ok(());
        };
        let step = format!("decode_{}", c.name());
        let st = self.gpu(&step, &args)?;
        if st.ok {
            set_caps(&mut self.r.caps, c).dec = Support::Yes;
            if c == Codec::H264
                && let Some(p) = pipeline_argv(m, node, &clip)
            {
                self.r.pipeline = self.gpu("pipeline_h264", &p)?.ok;
                if !self.r.pipeline {
                    self.fail("pipeline_h264", Hint::NotSupported);
                }
            }
        } else if !have_va || listed_dec(va, c) {
            self.fail(&step, classify_stderr(&st.stderr));
        }
        Ok(())
    }

    /// Tone mapping: first filter that works.
    fn tonemap(&mut self, node: &Path, m: Method) -> Result<(), Stop> {
        let filters: &[&str] = match m {
            Method::Qsv => &["vpp_qsv", "tonemap_opencl"],
            _ if self.r.vendor == "amd" => &["tonemap_vaapi", "libplacebo", "tonemap_opencl"],
            _ => &["tonemap_vaapi", "tonemap_opencl"],
        };
        for f in filters {
            let st = self.gpu("tonemap", &tonemap_argv(m, node, f))?;
            if st.ok {
                self.r.tonemap = Some((*f).to_owned());
                break;
            }
            if *f == "tonemap_opencl" {
                // OpenCL is the last resort; why it failed is what the page shows. A plain "this
                // chip has no such filter" is not an error.
                let h = tonemap_hint(classify_stderr(&st.stderr), self.r.method.is_some());
                self.fail("tonemap", h);
            }
        }
        Ok(())
    }

    /// NVENC: real encodes decide.
    fn nvenc(&mut self) -> Result<(), Stop> {
        for c in NVENC {
            let Some(args) = encode_argv(Method::Nvenc, Path::new(""), c, None) else {
                continue;
            };
            let step = format!("encode_{}", c.name());
            let st = self.gpu(&step, &args)?;
            if st.ok {
                set_caps(&mut self.r.caps, c).enc = Support::Yes;
                self.r.method = Some(Method::Nvenc);
                continue;
            }
            let h = classify_stderr(&st.stderr);
            if c == Codec::H264 {
                self.fail(&step, h);
                break;
            }
            self.fail(
                &step,
                if h == Hint::Other {
                    Hint::NotSupported
                } else {
                    h
                },
            );
        }
        Ok(())
    }
}

/// What a failed step means on a device that already encoded in this probe: "cannot open" and
/// "driver did not start" can not be true then, and must not send the admin to fix its access.
fn proven_hint(h: Hint, device_proven: bool) -> Hint {
    match h {
        Hint::DeviceNotOpenable | Hint::DriverFailed if device_proven => Hint::Other,
        h => h,
    }
}

fn listed_enc(va: &VaInfo, c: Codec) -> bool {
    va.encode(match c {
        Codec::H264 => H264_P,
        Codec::Hevc8 => HEVC8_P,
        Codec::Hevc10 => HEVC10_P,
        Codec::Av1 => AV1_P,
        Codec::Vp9 => VP9_P,
    })
}

fn listed_dec(va: &VaInfo, c: Codec) -> bool {
    va.decode(match c {
        Codec::H264 => H264_P,
        Codec::Hevc8 => HEVC8_P,
        Codec::Hevc10 => HEVC10_P,
        Codec::Av1 => AV1_P,
        Codec::Vp9 => VP9_P,
    })
}

fn set_caps(caps: &mut Caps, c: Codec) -> &mut CodecCaps {
    match c {
        Codec::H264 => &mut caps.h264,
        Codec::Hevc8 => &mut caps.hevc8,
        Codec::Hevc10 => &mut caps.hevc10,
        Codec::Av1 => &mut caps.av1,
        Codec::Vp9 => &mut caps.vp9,
    }
}

/// What a failed tone-mapping step means. A plain "this chip has no such filter" is not an
/// error. On a device that already encoded and decoded in this probe, "cannot open" or "driver
/// did not start" can only come from the OpenCL side (an unwritable shader cache, no ICD for
/// this card): the device itself works, so the page must not tell the admin to fix its access.
fn tonemap_hint(h: Hint, device_proven: bool) -> Hint {
    match h {
        Hint::Other => Hint::NotSupported,
        Hint::DeviceNotOpenable | Hint::DriverFailed if device_proven => Hint::OpenClMissing,
        h => h,
    }
}

/// The render nodes, sorted.
fn nodes(dri: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dri)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("renderD"))
        })
        .collect();
    v.sort();
    v
}

/// The cards of this machine: every render node, and NVENC (no node). The id is none when the
/// node can not be opened.
pub(crate) fn cards(env: &ProbeEnv) -> Vec<(Option<PathBuf>, Option<String>)> {
    let mut v: Vec<_> = nodes(&env.dri)
        .into_iter()
        .map(|n| {
            let id = can_open(&n).then(|| card_id(env, &n));
            (Some(n), id)
        })
        .collect();
    v.extend(nvenc_id(env).map(|id| (None, Some(id))));
    v
}

/// Runs the whole matrix. Slow (up to about 30 s per GPU): [`crate::hw`] runs it once per card,
/// driver and version, and on "Test again".
pub fn probe(env: &ProbeEnv) -> HwReport {
    let kernel = kernel_release();
    let devices = cards(env)
        .into_iter()
        .map(|(node, id)| match (&node, id) {
            (Some(n), None) => closed(env, n, &kernel),
            _ => probe_card(env, node.as_deref(), &mut |_, _| true),
        })
        .collect();
    report_of(devices, ffmpeg_version(&env.ffmpeg), kernel)
}

/// Tests one card (NVENC without a node) and tells `note` what is about to run.
pub(crate) fn probe_card(env: &ProbeEnv, node: Option<&Path>, note: Note) -> DeviceReport {
    let mut p = Probe {
        env,
        note,
        r: blank(env, node),
        first: true,
    };
    let _ = match node {
        Some(n) => p.node(n),
        None => p.nvenc(),
    };
    p.r
}

pub(crate) fn report_of(devices: Vec<DeviceReport>, version: String, kernel: String) -> HwReport {
    let hint = devices.is_empty().then_some(Hint::NoRenderNode);
    HwReport {
        devices,
        ffmpeg_version: version,
        kernel,
        probed_at: now_secs(),
        hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VAINFO: &str = "libva info: VA-API version 1.22.0\nvainfo: VA-API version: 1.22 (libva 2.22.0)\nvainfo: Driver version: Intel iHD driver for Intel(R) Gen Graphics - 24.1.0 ()\nvainfo: Supported profile and entrypoints\n      VAProfileH264Main               : VAEntrypointVLD\n      VAProfileH264Main               : VAEntrypointEncSliceLP\n      VAProfileHEVCMain10             : VAEntrypointVLD\n      VAProfileHEVCMain10             : VAEntrypointEncSliceLP\n      VAProfileAV1Profile0            : VAEntrypointVLD\n";

    #[test]
    fn vainfo_parses_driver_and_entries() {
        let v = parse_vainfo(VAINFO);
        assert!(v.driver.as_deref().unwrap().starts_with("Intel iHD"));
        assert!(v.decode(HEVC10_P) && v.encode(HEVC10_P) && v.decode(AV1_P));
        assert!(!v.encode(AV1_P), "AV1 encode is not listed on this chip");
        assert!(v.low_power());
        assert_eq!(v.entries.len(), 5);
    }

    #[test]
    fn vainfo_garbage_and_empty_parse_to_nothing() {
        assert_eq!(parse_vainfo(""), VaInfo::default());
        let v = parse_vainfo("error: failed to initialize display\nVAProfile : nonsense\n: :\n");
        assert!(v.entries.is_empty() && v.driver.is_none());
    }

    #[test]
    fn stderr_table_maps_to_fixed_hints() {
        let cases = [
            (
                "[AVHWDeviceContext] Failed to initialise VAAPI connection: -1 (unknown libva error).\nvaInitialize failed",
                Hint::DriverFailed,
            ),
            (
                "Could not open /dev/dri/renderD128: Permission denied\nfailed to initialize display",
                Hint::DeviceNotOpenable,
            ),
            ("Cannot load libcuda.so.1", Hint::ToolkitMissing),
            (
                "OpenEncodeSessionEx failed: out of memory (10)",
                Hint::NvencSessionLimit,
            ),
            (
                "Failed to get number of OpenCL platforms: -1001.",
                Hint::OpenClMissing,
            ),
            ("No usable encoding profile found.", Hint::NotSupported),
            (
                "amdgpu: The CS has been cancelled because the context is lost.\nPermission denied",
                Hint::GpuHung,
            ),
            ("something new", Hint::Other),
            ("", Hint::Other),
        ];
        for (t, h) in cases {
            assert_eq!(classify_stderr(t), h, "{t}");
        }
    }

    #[test]
    fn hint_texts_are_fixed_and_name_the_group() {
        let t = Hint::DeviceNotOpenable.text(Some("/dev/dri/renderD128"), Some(105));
        assert!(t.contains("group 105") && t.contains("renderD128"));
        for h in [
            Hint::DeviceNotOpenable,
            Hint::NoRenderNode,
            Hint::KernelTooOld,
            Hint::OpenClMissing,
            Hint::CodecStrippedByMesa,
            Hint::NvencSessionLimit,
            Hint::ToolkitMissing,
            Hint::DriverFailed,
            Hint::NotSupported,
            Hint::GpuHung,
            Hint::NotTested,
            Hint::CacheNotWritable,
            Hint::Other,
        ] {
            assert!(!h.code().is_empty() && !h.text(None, None).is_empty());
            assert!(
                !h.text(None, None).contains("ffmpeg"),
                "no tool output in texts"
            );
        }
    }

    #[test]
    fn a_failed_tonemap_on_a_working_device_never_blames_device_access() {
        // Shader-cache "Permission denied" from the OpenCL runtime while the node encoded fine.
        let h =
            classify_stderr("Failed to create /root/.cache for shader cache (Permission denied)");
        assert_eq!(h, Hint::DeviceNotOpenable);
        assert_eq!(tonemap_hint(h, true), Hint::OpenClMissing);
        assert_eq!(tonemap_hint(Hint::DriverFailed, true), Hint::OpenClMissing);
        // A device that never worked keeps its real hint, and "other" stays "not supported".
        assert_eq!(tonemap_hint(h, false), Hint::DeviceNotOpenable);
        assert_eq!(tonemap_hint(Hint::Other, true), Hint::NotSupported);
        assert_eq!(tonemap_hint(Hint::NotSupported, true), Hint::NotSupported);
    }

    #[test]
    fn a_failed_codec_on_a_working_device_never_blames_device_access() {
        for h in [Hint::DeviceNotOpenable, Hint::DriverFailed] {
            assert_eq!(proven_hint(h, true), Hint::Other);
            assert_eq!(proven_hint(h, false), h);
        }
        assert_eq!(proven_hint(Hint::NotSupported, true), Hint::NotSupported);
    }

    #[test]
    fn kernel_versions_parse() {
        assert_eq!(kernel_major_minor("6.12.4-1-cachyos"), Some((6, 12)));
        assert_eq!(kernel_major_minor("5.10.0"), Some((5, 10)));
        assert_eq!(kernel_major_minor("x"), None);
    }

    #[test]
    fn caps_gate_decode_by_codec_and_depth() {
        let mut c = Caps::default();
        c.hevc8.dec = Support::Yes;
        c.hevc10.dec = Support::Listed;
        assert!(c.decodes("hevc", false));
        assert!(!c.decodes("hevc", true), "listed is not proven");
        assert!(!c.decodes("h264", false) && !c.decodes("mpeg2", false));
    }

    #[test]
    fn test_argv_uses_the_scanned_device_only_and_never_a_shell() {
        let dev = Path::new("/dev/dri/renderD129");
        for m in [Method::Qsv, Method::Vaapi] {
            let a = pipeline_argv(m, dev, Path::new("/tmp/x.mp4")).expect("argv");
            let line: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
            let j = line.join(" ");
            assert!(
                j.contains("-hwaccel_output_format") && j.contains("renderD129"),
                "{j}"
            );
            assert!(j.contains("file:/tmp/x.mp4"));
        }
        assert!(decode_argv(Method::Nvenc, dev, Path::new("/x")).is_none());
        assert!(encode_argv(Method::Qsv, dev, Codec::Vp9, None).is_none());
    }

    #[test]
    fn report_round_trips_through_json_without_stderr() {
        let r = HwReport::empty("ffmpeg 7".into(), "6.1".into());
        let j = serde_json::to_string(&r).expect("json");
        let back: HwReport = serde_json::from_str(&j).expect("back");
        assert_eq!(back.hint, Some(Hint::NoRenderNode));
        assert!(back.best().is_none());
    }

    #[test]
    fn a_missing_dri_dir_reports_no_render_node() {
        let d = tempfile::tempdir().expect("tmp");
        let env = ProbeEnv {
            ffmpeg: PathBuf::from("/nonexistent/ffmpeg"),
            vainfo: None,
            dri: d.path().join("none"),
            sys_drm: d.path().join("sys"),
            nvidia_ctl: d.path().join("nvidiactl"),
            scratch: d.path().join("scratch"),
            ..ProbeEnv::system(Path::new("ffmpeg"), d.path())
        };
        let r = probe(&env);
        assert!(r.devices.is_empty());
        assert_eq!(r.hint, Some(Hint::NoRenderNode));
    }

    #[cfg(unix)]
    #[test]
    fn a_node_the_process_cannot_open_names_the_group_and_runs_no_ffmpeg() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().expect("tmp");
        let dri = d.path().join("dri");
        std::fs::create_dir_all(&dri).expect("mkdir");
        let node = dri.join("renderD128");
        std::fs::write(&node, b"").expect("node");
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        if can_open(&node) {
            return; // running as root: permissions do not apply
        }
        let env = ProbeEnv {
            // A missing ffmpeg proves no test ran: the open check stops the probe first.
            ffmpeg: PathBuf::from("/nonexistent/ffmpeg"),
            vainfo: None,
            dri,
            sys_drm: d.path().join("sys"),
            nvidia_ctl: d.path().join("nvidiactl"),
            scratch: d.path().join("scratch"),
            ..ProbeEnv::system(Path::new("ffmpeg"), d.path())
        };
        let r = probe(&env);
        let dev = &r.devices[0];
        assert!(dev.method.is_none() && !dev.usable());
        assert_eq!(dev.errors.len(), 1);
        assert_eq!(dev.errors[0].hint, Hint::DeviceNotOpenable);
        assert!(
            dev.errors[0].text.contains("group"),
            "{}",
            dev.errors[0].text
        );
        assert!(dev.has_red());
    }
}
