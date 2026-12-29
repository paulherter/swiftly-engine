//! What the server's GPU can really do: per render node a `vainfo`
//! parse plus a matrix of 1 s synthetic ffmpeg runs (encode and decode for H.264, HEVC 8/10-bit,
//! AV1, VP9, the full GPU pipeline the transcoder uses, tone mapping), and NVENC when an NVIDIA
//! driver is present. Every failure is mapped to a fixed [`Hint`]; ffmpeg's stderr never leaves
//! this module. Device paths come only from the scan of the `dri` directory.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::argv::{Hw, gpu_chain, hw_input_args, s};

const STEP_LIMIT: Duration = Duration::from_secs(20);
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
            Hint::Other => "The test failed for an unknown reason.".into(),
        }
    }
}

/// Maps ffmpeg's or vainfo's error text to a hint. A table, tested; the first match wins and
/// permission problems come before the generic "failed to initialize" messages they cause.
pub fn classify_stderr(text: &str) -> Hint {
    const TABLE: &[(&str, Hint)] = &[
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
    /// First tone-mapping method that worked: `tonemap_vaapi`, `vpp_qsv`, `tonemap_opencl`.
    pub tonemap: Option<String>,
    pub low_power: bool,
    /// The complete pipeline the transcoder runs (GPU decode, GPU scale, GPU H.264 encode) worked.
    pub pipeline: bool,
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
        Codec::Av1,
        Codec::Vp9,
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
    stderr: String,
}

/// Runs one ffmpeg with a wall-clock limit; the whole process group dies at the limit.
fn run_step(ffmpeg: &Path, args: &[OsString], limit: Duration) -> Step {
    use std::io::Read;
    let mut c = Command::new(ffmpeg);
    crate::proc::clean_env(&mut c);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    let Ok(mut child) = c.spawn() else {
        return Step {
            ok: false,
            stderr: "cannot start ffmpeg".into(),
        };
    };
    let Some(mut err) = child.stderr.take() else {
        let _ = crate::proc::kill_group(&mut child);
        return Step {
            ok: false,
            stderr: String::new(),
        };
    };
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut err).take(1 << 16).read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = crate::proc::kill_group(&mut child);
                break false;
            }
        }
    };
    let stderr = reader.join().unwrap_or_default();
    Step { ok, stderr }
}

fn run_text(cmd: &mut Command, limit: Duration) -> Option<(bool, String)> {
    use std::io::Read;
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
    let mut o = child.stdout.take()?;
    let mut e = child.stderr.take()?;
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut o).take(1 << 17).read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut e).take(1 << 17).read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = crate::proc::kill_group(&mut child);
                break false;
            }
        }
    };
    let mut text = String::from_utf8_lossy(&t1.join().ok()?).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&t2.join().ok()?));
    Some((ok, text))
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
    /// Scratch dir for generated clips; created and removed by the probe.
    pub scratch: PathBuf,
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
            scratch: cache.join("hwprobe"),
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
    run_text(&mut c, Duration::from_secs(10))
        .and_then(|(_, t)| t.lines().next().map(str::to_owned))
        .unwrap_or_default()
}

/// Kernel `major.minor` from an osrelease string.
pub fn kernel_major_minor(rel: &str) -> Option<(u32, u32)> {
    let mut it = rel.split(['.', '-']);
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn record(
    errors: &mut Vec<StepError>,
    step: &str,
    stderr: &str,
    node: Option<&str>,
    gid: Option<u32>,
) {
    let hint = classify_stderr(stderr);
    errors.push(StepError {
        step: step.into(),
        hint,
        code: hint.code().into(),
        text: hint.text(node, gid),
    });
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

/// Probes one render node.
fn probe_node(env: &ProbeEnv, node: &Path, kernel: &str) -> DeviceReport {
    let name = node.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let sys = env.sys_drm.join(name).join("device");
    let vendor = read_trim(&sys.join("vendor")).map_or("unknown", |v| vendor_of(&v));
    let nodes = node.display().to_string();
    let gid = gid_of(node);
    let mut r = DeviceReport {
        node: Some(nodes.clone()),
        name: read_trim(&sys.join("product_name")).or_else(|| read_trim(&sys.join("label"))),
        vendor: vendor.into(),
        driver: None,
        method: None,
        caps: Caps::default(),
        tonemap: None,
        low_power: false,
        pipeline: false,
        device_gid: gid,
        errors: Vec::new(),
    };
    if !can_open(node) {
        let hint = if kernel_major_minor(kernel).is_some_and(|k| k < (5, 17)) && vendor == "intel" {
            Hint::KernelTooOld
        } else {
            Hint::DeviceNotOpenable
        };
        r.errors.push(StepError {
            step: "open".into(),
            hint,
            code: hint.code().into(),
            text: hint.text(Some(&nodes), gid),
        });
        return r;
    }
    // vainfo: the driver's own list of profiles.
    let mut va = VaInfo::default();
    if let Some(v) = &env.vainfo {
        let mut c = Command::new(v);
        c.args(["--display", "drm", "--device"]).arg(node);
        match run_text(&mut c, Duration::from_secs(10)) {
            Some((true, t)) => {
                va = parse_vainfo(&t);
                r.driver = va.driver.clone();
            }
            Some((false, t)) => record(&mut r.errors, "vainfo", &t, Some(&nodes), gid),
            None => {}
        }
    }
    r.low_power = va.low_power();
    let methods: &[Method] = match vendor {
        "intel" => &[Method::Qsv, Method::Vaapi],
        _ => &[Method::Vaapi],
    };
    let mut first_fail = None;
    for &m in methods {
        // A method counts when it can encode H.264 for real.
        let Some(h264) = encode_argv(m, node, Codec::H264, None) else {
            continue;
        };
        let st = run_step(&env.ffmpeg, &h264, STEP_LIMIT);
        if st.ok {
            r.method = Some(m);
            r.caps.h264.enc = Support::Yes;
            break;
        }
        first_fail.get_or_insert(st.stderr);
    }
    let Some(m) = r.method else {
        let text = first_fail.unwrap_or_default();
        let mut hint = classify_stderr(&text);
        if vendor == "amd" && !va.entries.is_empty() && !va.encode(H264_P) && !va.decode(H264_P) {
            hint = Hint::CodecStrippedByMesa;
        }
        r.errors.push(StepError {
            step: "encode_h264".into(),
            hint,
            code: hint.code().into(),
            text: hint.text(Some(&nodes), gid),
        });
        return r;
    };
    probe_codecs(env, node, m, &va, &mut r);
    r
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

fn probe_codecs(env: &ProbeEnv, node: &Path, m: Method, va: &VaInfo, r: &mut DeviceReport) {
    let nodes = node.display().to_string();
    let gid = r.device_gid;
    let have_va = !va.entries.is_empty();
    let _ = std::fs::create_dir_all(&env.scratch);
    let tmp = |c: Codec| {
        env.scratch
            .join(format!("{}-{}.{}", c.name(), std::process::id(), c.ext()))
    };
    for c in Codec::ALL {
        std::thread::sleep(IDLE_BETWEEN);
        let mut generated = false;
        let clip = tmp(c);
        // Encode (VP9 has no GPU encoder in our set).
        if c != Codec::H264 {
            if let Some(args) = encode_argv(m, node, c, Some(&clip)) {
                // Skip tests the driver says cannot work, unless vainfo gave us nothing.
                if !have_va || listed_enc(va, c) {
                    let st = run_step(&env.ffmpeg, &args, STEP_LIMIT);
                    if st.ok {
                        set_caps(&mut r.caps, c).enc = Support::Yes;
                        generated = true;
                    } else {
                        record(
                            &mut r.errors,
                            &format!("encode_{}", c.name()),
                            &st.stderr,
                            Some(&nodes),
                            gid,
                        );
                    }
                } else {
                    r.errors.push(StepError {
                        step: format!("encode_{}", c.name()),
                        hint: Hint::NotSupported,
                        code: Hint::NotSupported.code().into(),
                        text: Hint::NotSupported.text(Some(&nodes), gid),
                    });
                }
            }
        } else if let Some(args) = encode_argv(m, node, c, Some(&clip)) {
            generated = run_step(&env.ffmpeg, &args, STEP_LIMIT).ok;
        }
        if !generated {
            // A software encoder makes the clip, when this ffmpeg has one.
            generated = run_step(&env.ffmpeg, &clip_argv(c, &clip), STEP_LIMIT).ok;
        }
        if !generated {
            if listed_dec(va, c) {
                set_caps(&mut r.caps, c).dec = Support::Listed;
            }
            let _ = std::fs::remove_file(&clip);
            continue;
        }
        if let Some(args) = decode_argv(m, node, &clip) {
            let st = run_step(&env.ffmpeg, &args, STEP_LIMIT);
            if st.ok {
                set_caps(&mut r.caps, c).dec = Support::Yes;
                if c == Codec::H264
                    && let Some(p) = pipeline_argv(m, node, &clip)
                {
                    r.pipeline = run_step(&env.ffmpeg, &p, STEP_LIMIT).ok;
                    if !r.pipeline {
                        record(
                            &mut r.errors,
                            "pipeline_h264",
                            "unsupported",
                            Some(&nodes),
                            gid,
                        );
                    }
                }
            } else if !have_va || listed_dec(va, c) {
                record(
                    &mut r.errors,
                    &format!("decode_{}", c.name()),
                    &st.stderr,
                    Some(&nodes),
                    gid,
                );
            }
        }
        let _ = std::fs::remove_file(&clip);
    }
    // Tone mapping: first filter that works.
    let filters: &[&str] = match m {
        Method::Qsv => &["vpp_qsv", "tonemap_opencl"],
        _ => &["tonemap_vaapi", "tonemap_opencl"],
    };
    for f in filters {
        let st = run_step(&env.ffmpeg, &tonemap_argv(m, node, f), STEP_LIMIT);
        if st.ok {
            r.tonemap = Some((*f).to_owned());
            break;
        }
        if *f == "tonemap_opencl" {
            // OpenCL is the last resort; why it failed is what the page shows. A plain "this
            // chip has no such filter" is not an error.
            record(&mut r.errors, "tonemap", &st.stderr, Some(&nodes), gid);
            if let Some(e) = r.errors.last_mut() {
                let h = tonemap_hint(e.hint, r.method.is_some());
                if h != e.hint {
                    e.hint = h;
                    e.code = h.code().into();
                    e.text = h.text(None, None);
                }
            }
        }
    }
    let _ = std::fs::remove_dir(&env.scratch);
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

/// NVENC: an NVIDIA driver is there when `nvidiactl` exists; then real encodes decide.
fn probe_nvenc(env: &ProbeEnv) -> Option<DeviceReport> {
    if !env.nvidia_ctl.exists() {
        return None;
    }
    let mut r = DeviceReport {
        node: None,
        name: None,
        vendor: "nvidia".into(),
        driver: None,
        method: None,
        caps: Caps::default(),
        tonemap: None,
        low_power: false,
        pipeline: false,
        device_gid: None,
        errors: Vec::new(),
    };
    for c in [Codec::H264, Codec::Hevc8, Codec::Hevc10, Codec::Av1] {
        let Some(args) = encode_argv(Method::Nvenc, Path::new(""), c, None) else {
            continue;
        };
        let st = run_step(&env.ffmpeg, &args, STEP_LIMIT);
        if st.ok {
            set_caps(&mut r.caps, c).enc = Support::Yes;
            r.method = Some(Method::Nvenc);
        } else if c == Codec::H264 {
            record(&mut r.errors, "encode_h264", &st.stderr, None, None);
            break;
        } else {
            let h = classify_stderr(&st.stderr);
            let h = if h == Hint::Other {
                Hint::NotSupported
            } else {
                h
            };
            r.errors.push(StepError {
                step: format!("encode_{}", c.name()),
                hint: h,
                code: h.code().into(),
                text: h.text(None, None),
            });
        }
    }
    Some(r)
}

/// Runs the whole matrix. Slow (up to about 30 s per GPU): run it once, cache the result, repeat
/// on "Test again" or when the ffmpeg build, the kernel or the device list changes.
pub fn probe(env: &ProbeEnv) -> HwReport {
    let kernel = kernel_release();
    let version = ffmpeg_version(&env.ffmpeg);
    let mut nodes: Vec<PathBuf> = std::fs::read_dir(&env.dri)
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
    nodes.sort();
    let mut devices: Vec<DeviceReport> =
        nodes.iter().map(|n| probe_node(env, n, &kernel)).collect();
    devices.extend(probe_nvenc(env));
    let hint = devices.is_empty().then_some(Hint::NoRenderNode);
    HwReport {
        devices,
        ffmpeg_version: version,
        kernel,
        probed_at: now_secs(),
        hint,
    }
}

/// The key a cached report is valid for: ffmpeg build, kernel, the scanned nodes.
pub fn cache_key(env: &ProbeEnv) -> String {
    let mut nodes: Vec<String> = std::fs::read_dir(&env.dri)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("renderD"))
        .collect();
    nodes.sort();
    format!(
        "{}|{}|{}|{}",
        ffmpeg_version(&env.ffmpeg),
        kernel_release(),
        nodes.join(","),
        env.nvidia_ctl.exists()
    )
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
