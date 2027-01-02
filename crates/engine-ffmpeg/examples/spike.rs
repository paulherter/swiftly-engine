//! M6 measurement spike (ARCHITECTURE.md 2.6, H5). Generates test clips with ffmpeg testsrc and
//! measures, per clip: (1) keyframe-index segment boundaries vs the cuts ffmpeg really made,
//! (2) every segment decoded alone with `-xerror`, (3) audio gap/overlap at the seams, for
//! one long-lived job and for a seek restart in the middle.
//!
//! Run: `cargo run -p engine-ffmpeg --example spike -- <workdir>`

use std::path::{Path, PathBuf};
use std::process::Command;

use engine_ffmpeg::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv};
use engine_ffmpeg::keyframes::{SegmentPlan, keyframe_index};

fn run(prog: &str, args: &[&str]) -> bool {
    Command::new(prog)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn make_clip(dir: &Path, name: &str, vcodec: &[&str], acodec: &[&str]) -> PathBuf {
    let out = dir.join(name);
    let mut a = vec![
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=62:size=640x360:rate=25",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=62",
    ];
    a.extend_from_slice(vcodec);
    a.extend_from_slice(acodec);
    a.push(out.to_str().unwrap_or(""));
    if !run("ffmpeg", &a) {
        eprintln!("could not generate {name}");
    }
    out
}

/// (first pts, end pts, packet duration) of a stream in a file, seconds.
fn span(file: &Path, sel: &str) -> Option<(f64, f64, f64)> {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            sel,
            "-show_entries",
            "packet=pts_time,duration_time",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output()
        .ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let mut first = f64::MAX;
    let mut end = f64::MIN;
    let mut dur = 0.0;
    for l in t.lines() {
        let mut p = l.split(',');
        let (Some(a), Some(b)) = (p.next(), p.next()) else {
            continue;
        };
        let (Ok(pts), Ok(d)) = (a.parse::<f64>(), b.parse::<f64>()) else {
            continue;
        };
        first = first.min(pts);
        end = end.max(pts + d);
        dur = d;
    }
    (first < f64::MAX).then_some((first, end, dur))
}

struct Seg {
    v_start: f64,
    v_dur: f64,
    a_start: f64,
    a_end: f64,
    a_frame: f64,
    decode_ok: bool,
}

fn measure(dir: &Path, first: u32) -> Vec<(u32, Seg)> {
    let init = dir.join("init.mp4");
    let mut out = Vec::new();
    let mut n = first;
    while dir.join(format!("{n}.m4s")).is_file() {
        let tmp = dir.join(format!("probe_{n}.mp4"));
        let seg = dir.join(format!("{n}.m4s"));
        let Some(sp) = engine_ffmpeg::fmp4::split(&seg) else {
            break;
        };
        let raw = std::fs::read(&seg).unwrap_or_default();
        let mut b = sp.init.clone();
        b.extend(&raw[sp.body_start as usize..(sp.body_start + sp.body_len) as usize]);
        let _ = std::fs::write(&tmp, b);
        let _ = &init;
        let v = span(&tmp, "v:0").unwrap_or((0.0, 0.0, 0.0));
        let a = span(&tmp, "a:0").unwrap_or((0.0, 0.0, 0.0));
        let ok = run(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-xerror",
                "-i",
                tmp.to_str().unwrap_or(""),
                "-f",
                "null",
                "-",
            ],
        );
        let _ = std::fs::remove_file(&tmp);
        out.push((
            n,
            Seg {
                v_start: v.0,
                v_dur: v.1 - v.0,
                a_start: a.0,
                a_end: a.1,
                a_frame: a.2,
                decode_ok: ok,
            },
        ));
        n += 1;
    }
    out
}

fn job(
    file: &Path,
    out: &Path,
    plan: &SegmentPlan,
    video: VideoMode,
    audio: AudioMode,
    start: u32,
) {
    let start_time = plan.segments.get(start as usize).map_or(0.0, |s| s.start);
    let mut base = start_time;
    if start > 0 && matches!(video, VideoMode::Copy { .. }) {
        base = engine_ffmpeg::keyframes::landing(
            Path::new("ffmpeg"),
            &std::env::temp_dir(),
            file,
            start_time + engine_ffmpeg::argv::SEEK_PAST_KEYFRAME,
        )
        .unwrap_or(base);
        println!("    restart: planned start {start_time:.3}, seek lands at {base:.3}");
    }
    let cuts: Vec<f64> = plan
        .segments
        .iter()
        .skip(start as usize + 1)
        .map(|s| s.start - base)
        .collect();
    let _ = std::fs::remove_dir_all(out);
    let _ = std::fs::create_dir_all(out);
    let spec = JobSpec {
        input: file.to_path_buf(),
        video,
        audio,
        audio_pos: 0,
        start_segment: start,
        start_time,
        cuts,
        hw: Hw::None,
        hw_device: PathBuf::new(),
        out_dir: out.to_path_buf(),
        burn_sub: None,
        burn_size: None,
        hw_decode: false,
        hw_overlay: false,
        hw_deinterlace: false,
        tone: None,
        low_power: false,
        ass: None,
        deinterlace: false,
        cpu: Default::default(),
    };
    let ok = Command::new("ffmpeg")
        .args(build_argv(&spec))
        .current_dir(out)
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("ffmpeg job failed for {}", file.display());
    }
}

fn report(label: &str, plan: &SegmentPlan, segs: &[(u32, Seg)], gap_limit: f64) {
    let mut max_b = 0.0_f64;
    let mut max_d = 0.0_f64;
    let mut dec_fail = 0;
    let mut max_gap = 0.0_f64;
    let mut prev_end: Option<f64> = None;
    for (n, s) in segs {
        if let Some(p) = plan.segments.get(*n as usize) {
            max_b = max_b.max((s.v_start - p.start).abs());
            max_d = max_d.max((s.v_dur - p.dur).abs());
        }
        if !s.decode_ok {
            dec_fail += 1;
        }
        if let Some(pe) = prev_end {
            max_gap = max_gap.max((s.a_start - pe).abs());
        }
        prev_end = Some(s.a_end);
        let _ = s.a_frame;
    }
    println!(
        "  {label:<22} segs={:>3}  boundary_dev_max={:>6.1} ms  dur_dev_max={:>6.1} ms  decode_fail={}  audio_seam_max={:>6.1} ms (limit {:.1})",
        segs.len(),
        max_b * 1000.0,
        max_d * 1000.0,
        dec_fail,
        max_gap * 1000.0,
        gap_limit * 1000.0
    );
}

fn main() {
    let work = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "/tmp/spike".into()),
    );
    let _ = std::fs::create_dir_all(&work);
    let h264 = [
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-x264-params",
        "keyint=100:min-keyint=25:scenecut=0",
    ];
    let hevc = [
        "-c:v",
        "libx265",
        "-pix_fmt",
        "yuv420p",
        "-x265-params",
        "open-gop=1:keyint=100:min-keyint=50:log-level=error",
    ];
    let clips = [
        (
            "h264_aac.mp4",
            make_clip(
                &work,
                "h264_aac.mp4",
                &h264,
                &["-c:a", "aac", "-b:a", "96k"],
            ),
            1024.0 / 48000.0,
        ),
        (
            "h264_aac.mkv",
            make_clip(
                &work,
                "h264_aac.mkv",
                &h264,
                &["-c:a", "aac", "-b:a", "96k"],
            ),
            1024.0 / 48000.0,
        ),
        (
            "h264_ac3.mkv",
            make_clip(
                &work,
                "h264_ac3.mkv",
                &h264,
                &["-c:a", "ac3", "-b:a", "192k"],
            ),
            1536.0 / 48000.0,
        ),
        (
            "h264_eac3.mkv",
            make_clip(
                &work,
                "h264_eac3.mkv",
                &h264,
                &["-c:a", "eac3", "-b:a", "192k"],
            ),
            1536.0 / 48000.0,
        ),
        (
            "hevc_opengop.mkv",
            make_clip(
                &work,
                "hevc_opengop.mkv",
                &hevc,
                &["-c:a", "aac", "-b:a", "96k"],
            ),
            1024.0 / 48000.0,
        ),
    ];
    let cache = work.join("cache");
    for (name, file, frame) in &clips {
        let meta = std::fs::metadata(file).ok();
        let Some(meta) = meta else { continue };
        let idx = match keyframe_index(Path::new("ffprobe"), file, meta.len(), 0, &cache) {
            Ok(i) => i,
            Err(e) => {
                println!("{name}: index failed: {e}");
                continue;
            }
        };
        let plan = SegmentPlan::from_keyframes(&idx, 6.0);
        let hevc_clip = name.starts_with("hevc");
        println!(
            "{name}: {} keyframes, duration {:.2}s, {} planned segments",
            idx.keyframes.len(),
            idx.duration,
            plan.len()
        );
        let out = work.join(format!("out_{name}"));
        let copy_a = AudioMode::Copy;
        // 1. one long-lived job, video copy + audio copy
        job(
            file,
            &out,
            &plan,
            VideoMode::Copy { hevc: hevc_clip },
            copy_a,
            0,
        );
        report("long job copy/copy", &plan, &measure(&out, 0), *frame);
        // 2. audio to AAC (video copy)
        if !name.contains("aac") {
            job(
                file,
                &out,
                &plan,
                VideoMode::Copy { hevc: hevc_clip },
                AudioMode::Aac {
                    channels: 2,
                    bitrate: 128_000,
                    max_rate: None,
                },
                0,
            );
            report(
                "long job copy/aac",
                &plan,
                &measure(&out, 0),
                1024.0 / 48000.0,
            );
        }
        // 3. seek restart at the segment nearest the middle, compare with the plan
        let k = (plan.len() / 2) as u32;
        let st = plan.segments.get(k as usize).map_or(0.0, |s| s.start);
        let _ = st;
        job(
            file,
            &out,
            &plan,
            VideoMode::Copy { hevc: hevc_clip },
            copy_a,
            k,
        );
        report("restart at mid", &plan, &measure(&out, k), *frame);
        // 4. restart seam: audio end of segment k-1 (long job) vs start of k (restart)
        let restart_first = measure(&out, k).into_iter().next();
        job(
            file,
            &out,
            &plan,
            VideoMode::Copy { hevc: hevc_clip },
            copy_a,
            0,
        );
        let long = measure(&out, 0);
        if let (Some((_, r)), Some((_, prev))) =
            (restart_first, long.get((k as usize).saturating_sub(1)))
        {
            println!(
                "  restart seam audio    {:>6.1} ms (restart start {:.3} vs long job previous end {:.3})",
                (r.a_start - prev.a_end).abs() * 1000.0,
                r.a_start,
                prev.a_end
            );
        }
    }
}
