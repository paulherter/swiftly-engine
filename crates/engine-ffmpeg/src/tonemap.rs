//! HDR to SDR tone mapping (TC-3). Which filter runs comes from the hardware report (only
//! methods a real run proved) with the CPU filters as the last step. Chains follow what
//! Jellyfin's `EncodingHelper` builds (logic only): `tonemap_vaapi`, `vpp_qsv` with
//! `tonemap=1`, `tonemap_opencl` through `hwmap`, `tonemap_cuda`, `tonemapx`, and
//! `zscale` + `tonemap` where the build has no `tonemapx`.

use std::path::Path;

use crate::argv::Hw;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneMap {
    /// `tonemap_vaapi` (Mesa/Intel VPP).
    Vaapi,
    /// `vpp_qsv=tonemap=1`.
    QsvVpp,
    /// `tonemap_opencl` between `hwmap` hops; needs an OpenCL runtime.
    OpenCl,
    /// `libplacebo` between two maps to Vulkan: the way for AMD, whose video unit maps no colours. It scales in the same
    /// step and knows Dolby Vision.
    Placebo,
    /// `tonemap_cuda` (jellyfin-ffmpeg).
    Cuda,
    /// jellyfin-ffmpeg's multi-threaded CPU filter.
    Tonemapx,
    /// Stock ffmpeg: `zscale` to linear, `tonemap`, `zscale` back.
    Zscale,
}

impl ToneMap {
    /// The name the hardware report stores for a proven method.
    pub fn from_report(name: &str) -> Option<Self> {
        match name {
            "tonemap_vaapi" => Some(ToneMap::Vaapi),
            "vpp_qsv" => Some(ToneMap::QsvVpp),
            "tonemap_opencl" => Some(ToneMap::OpenCl),
            "libplacebo" => Some(ToneMap::Placebo),
            "tonemap_cuda" => Some(ToneMap::Cuda),
            _ => None,
        }
    }

    pub fn on_gpu(self) -> bool {
        !matches!(self, ToneMap::Tonemapx | ToneMap::Zscale)
    }

    /// Does it turn Dolby Vision profile 5 into its real colours? The fixed-function ones of the chips do not know that
    /// format and paint it purple and green. `Zscale` neither.
    pub fn reads_dovi(self) -> bool {
        matches!(
            self,
            ToneMap::OpenCl | ToneMap::Placebo | ToneMap::Cuda | ToneMap::Tonemapx
        )
    }

    /// May this filter run next to that encoder?
    pub fn fits(self, hw: Hw) -> bool {
        match self {
            ToneMap::Vaapi | ToneMap::Placebo => hw == Hw::Vaapi,
            ToneMap::QsvVpp => hw == Hw::Qsv,
            ToneMap::OpenCl => matches!(hw, Hw::Vaapi | Hw::Qsv),
            ToneMap::Cuda => hw == Hw::Nvenc,
            ToneMap::Tonemapx | ToneMap::Zscale => true,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ToneMap::Vaapi => "tonemap_vaapi",
            ToneMap::QsvVpp => "vpp_qsv",
            ToneMap::OpenCl => "tonemap_opencl",
            ToneMap::Placebo => "libplacebo",
            ToneMap::Cuda => "tonemap_cuda",
            ToneMap::Tonemapx => "tonemapx",
            ToneMap::Zscale => "zscale",
        }
    }
}

/// The CPU tone-mapping filters this ffmpeg build has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuFilters {
    pub tonemapx: bool,
    pub zscale: bool,
    pub tonemap: bool,
    /// libass: `subtitles=` (styled ASS burn-in).
    pub subtitles: bool,
    /// A transparent picture to draw a styled subtitle on, for a card that lays it over itself.
    pub alphasrc: bool,
    /// This `tonemapx` reads the Dolby Vision data of a picture: profile 5 comes out in its real colours.
    pub dovi: bool,
    /// The encoder `libfdk_aac`: stereo for less than half the work of ffmpeg's own.
    pub fdk_aac: bool,
}

impl CpuFilters {
    pub fn from_filter_list(text: &str) -> Self {
        let has = |n: &str| text.lines().any(|l| l.split_whitespace().nth(1) == Some(n));
        CpuFilters {
            tonemapx: has("tonemapx"),
            zscale: has("zscale"),
            tonemap: has("tonemap"),
            subtitles: has("subtitles"),
            alphasrc: has("alphasrc"),
            dovi: false,
            fdk_aac: false,
        }
    }

    /// `tonemapx` first, else `zscale` + `tonemap`; none when the build has neither.
    pub fn pick(&self) -> Option<ToneMap> {
        if self.tonemapx {
            Some(ToneMap::Tonemapx)
        } else if self.zscale && self.tonemap {
            Some(ToneMap::Zscale)
        } else {
            None
        }
    }
}

/// Runs `ffmpeg -filters` once; an ffmpeg that does not start has no filters.
pub fn detect_cpu_filters(ffmpeg: &Path) -> CpuFilters {
    // Bounded: whoever asks is about to play something.
    let ask = |args: &[&str]| {
        let mut c = std::process::Command::new(ffmpeg);
        c.arg("-hide_banner").args(args);
        crate::report::run(&mut c, std::time::Duration::from_secs(10))
            .map(|r| r.out)
            .unwrap_or_default()
    };
    let mut f = CpuFilters::from_filter_list(&ask(&["-filters"]));
    f.dovi = f.tonemapx && ask(&["-h", "filter=tonemapx"]).contains("apply_dovi");
    f.fdk_aac = ask(&["-h", "encoder=libfdk_aac"]).contains("Encoder libfdk_aac");
    f
}

const SDR: &str = "p=bt709:t=bt709:m=bt709";
pub(crate) const QSV_SDR: &str =
    "out_color_matrix=bt709:out_color_primaries=bt709:out_color_transfer=bt709";
/// `hable` exists in every ffmpeg; `bt2390` only in jellyfin-ffmpeg's `tonemapx` and CUDA filter.
const MAP: &str = "tonemap=hable:desat=0:peak=100";
const MAP_X: &str = "tonemap=bt2390:desat=0:peak=100";

/// Software frames in, software frames out (`yuv420p`, or 10-bit with `ten`).
pub fn cpu_chain(t: ToneMap, ten: bool) -> String {
    let fmt = if ten { "yuv420p10le" } else { "yuv420p" };
    match t {
        ToneMap::Tonemapx => format!("tonemapx={MAP_X}:{SDR}:format={fmt}"),
        _ => format!(
            "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap={MAP},zscale=t=bt709:m=bt709:r=tv,format={fmt}"
        ),
    }
}

/// VAAPI frames in and out, one Vulkan step between them. The picture never leaves the card: both sides see the same
/// memory. `peak_detect` is off, it reads every picture twice.
pub(crate) fn placebo_chain(size: &str, out: &str) -> String {
    format!(
        "hwmap=derive_device=vulkan,format=vulkan,libplacebo={size}format={out}:tonemapping=bt.2390:peak_detect=0:upscaler=bilinear:downscaler=bilinear:colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv,hwmap=derive_device=drm,format=drm_prime,hwmap=derive_device=vaapi,format=vaapi"
    )
}

/// GPU frames in (10-bit surfaces), SDR GPU frames out; scales on the GPU first when `height`
/// is set. `None` for a method that is not a GPU one.
pub fn gpu_chain(hw: Hw, t: ToneMap, height: Option<u32>, ten: bool) -> Option<String> {
    let out = if ten { "p010" } else { "nv12" };
    Some(match (hw, t) {
        (Hw::Vaapi, ToneMap::Vaapi) => {
            let sc = height.map_or(String::new(), |h| format!("scale_vaapi=w=-2:h={h},"));
            format!("{sc}tonemap_vaapi=format={out}:{SDR}")
        }
        (Hw::Qsv, ToneMap::QsvVpp) => {
            // Smaller first, in a step of its own: in one step the chip maps the colours of the full 4K picture, which
            // takes four times as much of its picture unit (N100, 4K to 1080p: 22 % against 6 %, 3.7x against 5.9x).
            let sc = height.map_or(String::new(), |h| {
                format!("vpp_qsv=w=-1:h={h}:format=p010,")
            });
            // The filter tags the frames bt709 itself; the encoder-side `-color_*` flags cost
            // about a third of the speed on an Intel N100 (3.1x vs 2.1x, 4K HDR10 to 1080p).
            format!("{sc}vpp_qsv=format={out}:tonemap=1:{QSV_SDR}")
        }
        (Hw::Vaapi, ToneMap::Placebo) => {
            let sc = height.map_or(String::new(), |h| format!("w=-2:h={h}:"));
            placebo_chain(&sc, out)
        }
        (Hw::Vaapi, ToneMap::OpenCl) => {
            let sc = height.map_or(String::new(), |h| format!("scale_vaapi=w=-2:h={h},"));
            format!(
                "{sc}hwmap=derive_device=opencl,tonemap_opencl={MAP}:format={out}:{SDR},hwmap=derive_device=vaapi:reverse=1:extra_hw_frames=16,format=vaapi"
            )
        }
        (Hw::Qsv, ToneMap::OpenCl) => {
            let sc = height.map_or(String::new(), |h| format!("w=-1:h={h}:"));
            format!(
                "vpp_qsv={sc}format=p010,hwmap=derive_device=opencl,tonemap_opencl={MAP}:format={out}:{SDR},hwmap=derive_device=qsv:reverse=1:extra_hw_frames=16,format=qsv"
            )
        }
        (Hw::Nvenc, ToneMap::Cuda) => {
            let sc = height.map_or(String::new(), |h| format!("scale_cuda=w=-2:h={h},"));
            format!("{sc}tonemap_cuda=format={out}:{SDR}:tonemap=bt2390:peak=100:desat=0")
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_list_parse() {
        let t = " .S tonemap           V->V  x\n T. zscale V->V y\n .. subtitles V->V z\n";
        let f = CpuFilters::from_filter_list(t);
        assert!(f.zscale && f.tonemap && f.subtitles && !f.tonemapx);
        assert_eq!(f.pick(), Some(ToneMap::Zscale));
        let f = CpuFilters::from_filter_list(" .. tonemapx V->V x\n");
        assert_eq!(f.pick(), Some(ToneMap::Tonemapx));
        assert_eq!(CpuFilters::default().pick(), None);
    }

    #[test]
    fn methods_fit_their_encoder() {
        assert!(ToneMap::Vaapi.fits(Hw::Vaapi) && !ToneMap::Vaapi.fits(Hw::Qsv));
        assert!(ToneMap::OpenCl.fits(Hw::Qsv) && !ToneMap::OpenCl.fits(Hw::Nvenc));
        assert!(ToneMap::Cuda.fits(Hw::Nvenc));
        assert!(gpu_chain(Hw::Vaapi, ToneMap::QsvVpp, None, false).is_none());
    }
}
