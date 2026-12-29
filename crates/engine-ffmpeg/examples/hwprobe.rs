//! Runs the hardware test matrix once and prints the report as JSON.
//! `hwprobe probe <ffmpeg> <dri-dir>` runs it for real; `hwprobe argv <node> <qsv|vaapi>` prints
//! the ffmpeg arguments of each step (to replay them by hand where this binary cannot run).
use std::path::{Path, PathBuf};

use engine_ffmpeg::report::{
    Codec, Method, ProbeEnv, clip_argv, decode_argv, encode_argv, pipeline_argv, probe,
    tonemap_argv,
};

fn show(label: &str, a: Vec<std::ffi::OsString>) {
    let l: Vec<String> = a
        .iter()
        .map(|x| format!("'{}'", x.to_string_lossy()))
        .collect();
    println!("{label}\t{}", l.join(" "));
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("probe") if a.len() >= 4 => {
            let tmp = std::env::temp_dir().join(format!("hwprobe-{}", std::process::id()));
            let mut env = ProbeEnv::system(Path::new(&a[2]), &tmp);
            env.dri = PathBuf::from(&a[3]);
            if let Some(v) = a.get(4) {
                env.vainfo = Some(PathBuf::from(v));
            }
            let r = probe(&env);
            println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            let _ = std::fs::remove_dir_all(&tmp);
        }
        Some("argv") if a.len() >= 4 => {
            let node = Path::new(&a[2]);
            let m = if a[3] == "qsv" {
                Method::Qsv
            } else {
                Method::Vaapi
            };
            for c in [Codec::H264, Codec::Hevc8, Codec::Hevc10, Codec::Av1] {
                if let Some(x) = encode_argv(m, node, c, None) {
                    show(&format!("encode-{c:?}"), x);
                }
            }
            let clip = Path::new("/tmp/hwprobe-clip.mp4");
            show("clip-h264", clip_argv(Codec::H264, clip));
            if let Some(x) = decode_argv(m, node, clip) {
                show("decode-h264", x);
            }
            if let Some(x) = pipeline_argv(m, node, clip) {
                show("pipeline-h264", x);
            }
            for c in [Codec::Hevc8, Codec::Hevc10, Codec::Av1, Codec::Vp9] {
                let p = std::path::PathBuf::from(format!("/tmp/hwprobe-{c:?}.mkv"));
                show(&format!("clip-{c:?}"), clip_argv(c, &p));
                if let Some(x) = decode_argv(m, node, &p) {
                    show(&format!("decode-{c:?}"), x);
                }
            }
            for f in ["tonemap_vaapi", "vpp_qsv", "tonemap_opencl"] {
                show(&format!("tonemap-{f}"), tonemap_argv(m, node, f));
            }
        }
        _ => eprintln!(
            "usage: hwprobe probe <ffmpeg> <dri-dir> [vainfo] | hwprobe argv <node> <qsv|vaapi>"
        ),
    }
}
