//! TC-3 with a real ffmpeg on the lab HDR stand-ins (`TC3_MEDIA` = the lab `Movies` folder,
//! `TC3_VAAPI` = render node). Ignored by default; run on a lab host:
//! `TC3_MEDIA=<lab>/media/Movies cargo test -p engine-ffmpeg --test tc3_real -- --ignored --nocapture`
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use engine_ffmpeg::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv};
use engine_ffmpeg::{AssBurn, ToneMap};

fn media(name: &str) -> PathBuf {
    let root = PathBuf::from(std::env::var("TC3_MEDIA").expect("TC3_MEDIA"));
    let dir = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with(name))
        .unwrap()
        .path();
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "mkv"))
        .unwrap()
}

fn probe(path: &Path, entry: &str) -> String {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            entry,
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

/// Mean luma (0-255) of the middle frame of the first segment.
fn luma(seg: &Path) -> f64 {
    let o = Command::new("ffmpeg")
        .args(["-v", "error", "-ss", "2", "-i"])
        .arg(seg)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "signalstats,metadata=print:key=lavfi.signalstats.YAVG:file=-",
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .find_map(|l| l.split("YAVG=").nth(1).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(-1.0)
}

struct Case {
    name: &'static str,
    file: &'static str,
    hw: Hw,
    dec: bool,
    tone: Option<ToneMap>,
    video: VideoMode,
    ass: Option<u32>,
    height: Option<u32>,
}

#[test]
#[ignore = "needs the lab media, ffmpeg and a render node"]
fn real_encodes() {
    let dev = PathBuf::from(std::env::var("TC3_VAAPI").unwrap_or("/dev/dri/renderD128".into()));
    let out_root = PathBuf::from(std::env::var("TC3_OUT").unwrap_or("/tmp/tc3-out".into()));
    let h264 = |h| VideoMode::H264 {
        max_bitrate: 8_000_000,
        max_height: h,
    };
    let cases = [
        Case {
            name: "amd-unsupported-vaapi-decode-tonemap_vaapi",
            file: "R9 05",
            hw: Hw::Vaapi,
            dec: true,
            tone: Some(ToneMap::Vaapi),
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "amd-unsupported-vaapi-upload-tonemap_vaapi",
            file: "R9 05",
            hw: Hw::Vaapi,
            dec: false,
            tone: Some(ToneMap::Vaapi),
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "amd-unsupported-vaapi-decode-tonemap_opencl",
            file: "R9 05",
            hw: Hw::Vaapi,
            dec: true,
            tone: Some(ToneMap::OpenCl),
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "cpu-zscale-vaapi-encode",
            file: "R9 05",
            hw: Hw::Vaapi,
            dec: false,
            tone: Some(ToneMap::Zscale),
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "cpu-zscale-x264",
            file: "R9 05",
            hw: Hw::None,
            dec: false,
            tone: Some(ToneMap::Zscale),
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "no-tonemap-baseline",
            file: "R9 05",
            hw: Hw::None,
            dec: false,
            tone: None,
            video: h264(Some(720)),
            ass: None,
            height: Some(720),
        },
        Case {
            name: "hevc10-vaapi-cpu-tonemap",
            file: "R9 05",
            hw: Hw::Vaapi,
            dec: true,
            tone: Some(ToneMap::Zscale),
            video: VideoMode::Hevc {
                max_bitrate: 8_000_000,
                max_height: Some(720),
                ten_bit: true,
            },
            ass: None,
            height: Some(720),
        },
        Case {
            name: "4k-vaapi-cpu-tonemap",
            file: "R9 14",
            hw: Hw::Vaapi,
            dec: true,
            tone: Some(ToneMap::Zscale),
            video: h264(Some(1080)),
            ass: None,
            height: Some(1080),
        },
        Case {
            name: "ass-burn-x264",
            file: "R9 03",
            hw: Hw::None,
            dec: true,
            tone: None,
            video: h264(Some(720)),
            ass: Some(0),
            height: Some(720),
        },
        Case {
            name: "ass-burn-vaapi",
            file: "R9 03",
            hw: Hw::Vaapi,
            dec: true,
            tone: None,
            video: h264(Some(720)),
            ass: Some(0),
            height: Some(720),
        },
    ];
    let only = std::env::var("TC3_ONLY").ok();
    for c in cases {
        if only.as_deref().is_some_and(|o| !c.name.contains(o)) {
            continue;
        }
        let input = media(c.file);
        let out = out_root.join(c.name);
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        if c.ass.is_some() {
            let _ = std::os::unix::fs::symlink(&input, out.join("src.mkv"));
            std::fs::create_dir_all(out.join("fonts")).unwrap();
            if let Ok(f) = std::env::var("TC3_FONT") {
                let _ = std::os::unix::fs::symlink(f, out.join("fonts/font-0"));
            }
        }
        let spec = JobSpec {
            input: input.clone(),
            video: c.video,
            audio: AudioMode::Copy,
            audio_pos: 0,
            start_segment: 0,
            start_time: 0.0,
            cuts: vec![6.0, 12.0, 18.0, 24.0],
            hw: c.hw,
            hw_device: dev.clone(),
            out_dir: out.clone(),
            burn_sub: None,
            burn_size: None,
            hw_decode: c.dec,
            hw_overlay: false,
            hw_deinterlace: false,
            tone: c.tone,
            low_power: false,
            ass: c.ass.map(|n| AssBurn { sub_pos: n }),
            deinterlace: false,
            cpu: Default::default(),
        };
        let _ = c.height;
        let t0 = std::time::Instant::now();
        let o = Command::new("ffmpeg")
            .args(build_argv(&spec))
            .current_dir(&out)
            .env_remove("LD_PRELOAD")
            .output()
            .unwrap();
        let secs = t0.elapsed().as_secs_f64();
        let seg = out.join("0.m4s");
        let ok = o.status.success() && seg.exists();
        println!(
            "CASE {} ok={} wall={:.1}s trc={} prim={} pix={} codec={} yavg={:.1}{}",
            c.name,
            ok,
            secs,
            probe(&seg, "stream=color_transfer"),
            probe(&seg, "stream=color_primaries"),
            probe(&seg, "stream=pix_fmt"),
            probe(&seg, "stream=codec_name"),
            if ok { luma(&seg) } else { -1.0 },
            if ok {
                String::new()
            } else {
                format!(
                    "\n{}",
                    String::from_utf8_lossy(&o.stderr)
                        .lines()
                        .rev()
                        .take(4)
                        .collect::<Vec<_>>()
                        .join("\n")
                )
            },
        );
    }
}
