//! Hardware detection at start: a real 1 s test encode per candidate (ARCH 2.6), cached in
//! `<cache>/hwaccel.json` keyed by the ffmpeg version and the render node list.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::argv::Hw;
use crate::report::{Caps, HwReport, Method, ProbeEnv};
use crate::tonemap::ToneMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HwInfo {
    pub key: String,
    /// `none`, `qsv` or `vaapi`.
    pub kind: String,
    pub device: Option<PathBuf>,
    /// What the chosen device decodes (proven by real runs). Empty in old cache files.
    #[serde(default)]
    pub caps: Caps,
    /// GPU decode + GPU scale + GPU H.264 encode ran as one pipeline on the chosen device.
    #[serde(default)]
    pub pipeline: bool,
    /// The full test matrix of every device, for the admin page.
    #[serde(default)]
    pub report: Option<HwReport>,
}

impl HwInfo {
    pub fn none(key: &str) -> Self {
        HwInfo {
            key: key.into(),
            kind: "none".into(),
            device: None,
            caps: Caps::default(),
            pipeline: false,
            report: None,
        }
    }

    /// May the GPU decode a source of this codec and bit depth? Only what a real run proved.
    pub fn can_hw_decode(&self, codec: &str, ten_bit: bool) -> bool {
        self.hw() != Hw::None && self.pipeline && self.caps.decodes(codec, ten_bit)
    }

    /// Takes the transcoder's choice out of a probe result: the first device that encodes H.264
    /// through QSV, VAAPI or NVENC (NVENC is argv-tested only: no NVIDIA card in the lab).
    pub fn from_report(key: &str, r: HwReport) -> Self {
        let pick = r.devices.iter().find(|d| {
            d.usable() && matches!(d.method, Some(Method::Qsv | Method::Vaapi | Method::Nvenc))
        });
        let mut i = HwInfo::none(key);
        if let Some(d) = pick {
            i.kind = match d.method {
                Some(Method::Qsv) => "qsv",
                Some(Method::Nvenc) => "nvenc",
                _ => "vaapi",
            }
            .into();
            i.device = d.node.as_deref().map(PathBuf::from);
            i.caps = d.caps.clone();
            i.pipeline = d.pipeline;
        }
        i.report = Some(r);
        i
    }

    /// The chosen device's row of the report.
    fn device_report(&self) -> Option<&crate::report::DeviceReport> {
        let r = self.report.as_ref()?;
        r.devices
            .iter()
            .find(|d| d.usable() && d.node.as_deref().map(PathBuf::from) == self.device)
    }

    /// The tone-mapping method the report proved for the chosen device.
    pub fn tonemap(&self) -> Option<ToneMap> {
        self.device_report()?
            .tonemap
            .as_deref()
            .and_then(ToneMap::from_report)
    }

    /// Intel fixed-function encoder (`EncSliceLP`) on an Intel device: `-low_power 1`.
    pub fn low_power(&self) -> bool {
        self.device_report()
            .is_some_and(|d| d.low_power && d.vendor == "intel")
    }

    /// May the chosen device encode HEVC (10-bit with `ten_bit`)? Only what a run proved.
    pub fn can_hevc_encode(&self, ten_bit: bool) -> bool {
        self.hw() != Hw::None
            && if ten_bit {
                self.caps.hevc10.enc.proven()
            } else {
                self.caps.hevc8.enc.proven()
            }
    }

    pub fn hw(&self) -> Hw {
        match self.kind.as_str() {
            "nvenc" => Hw::Nvenc,
            "qsv" => Hw::Qsv,
            "vaapi" => Hw::Vaapi,
            _ => Hw::None,
        }
    }
}

/// Writes the cache file (atomic rename). Failures are ignored: the cache is an optimisation.
pub fn store(cache: &Path, info: &HwInfo) {
    if std::fs::create_dir_all(cache).is_ok()
        && let Ok(b) = serde_json::to_vec_pretty(info)
    {
        let tmp = cache.join("hwaccel.json.tmp");
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, cache.join("hwaccel.json"));
        }
    }
}

/// Probes again (the "Test again" button) and stores the result. The running transcoder keeps
/// its choice until the next start.
pub fn retest(env: &ProbeEnv, cache: &Path) -> HwInfo {
    let key = crate::report::cache_key(env);
    let info = HwInfo::from_report(&key, crate::report::probe(env));
    store(cache, &info);
    info
}

/// Detects the best working encoder. `dri` is `/dev/dri` (a parameter for tests). The result is
/// cached in `<cache>/hwaccel.json`; a changed ffmpeg version, kernel or device list probes again.
pub fn detect(ffmpeg: &Path, dri: &Path, cache: &Path) -> HwInfo {
    match cached(ffmpeg, dri, cache) {
        Ok(i) => i,
        Err(env) => retest(&env, cache),
    }
}

/// The cached result when it still fits this machine; otherwise the probe environment, so the
/// caller can run the probe where it does not block (the server starts with `none` and runs it
/// in the background).
pub fn cached(ffmpeg: &Path, dri: &Path, cache: &Path) -> Result<HwInfo, Box<ProbeEnv>> {
    let mut env = ProbeEnv::system(ffmpeg, cache);
    env.dri = dri.to_path_buf();
    let key = crate::report::cache_key(&env);
    let nodes = scan_nodes(dri);
    let file = cache.join("hwaccel.json");
    if let Ok(b) = std::fs::read(&file)
        && let Ok(i) = serde_json::from_slice::<HwInfo>(&b)
        && i.key == key
        // The device only ever comes from the scan of `dri`, never from what a file says.
        && i.device.as_ref().is_none_or(|d| nodes.contains(d))
        // A file from before the report existed has none: probe once more.
        && i.report.is_some()
    {
        return Ok(i);
    }
    Err(Box::new(env))
}

fn scan_nodes(dri: &Path) -> Vec<PathBuf> {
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
