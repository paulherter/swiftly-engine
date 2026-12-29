//! OPT-1 with a real ffmpeg: a tiny lavfi clip becomes a ladder that decodes, the segments cut
//! at the same 2 s on every level, and a pause freezes the encode (no progress) until it ends.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine_ffmpeg::Hw;
use engine_ffmpeg::ladder::{self, LadderSpec, Level};

use crate::common::have_ffmpeg;

fn clip(path: &Path, size: &str, secs: u32) {
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size={size}:rate=25"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=440:sample_rate=48000:duration={secs}"
        ))
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .args(["-c:a", "ac3", "-b:a", "192k"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

fn spec(input: &Path, out: &Path, levels: Vec<Level>, w: u32, h: u32) -> LadderSpec {
    LadderSpec {
        input: input.to_path_buf(),
        out_dir: out.to_path_buf(),
        levels,
        src_width: w,
        src_height: h,
        audio_pos: 0,
        hw: Hw::None,
        hw_device: Default::default(),
        hw_decode: false,
        tonemap: None,
    }
}

fn run(spec: &LadderSpec, stop: &AtomicBool, pause: &AtomicBool) -> ladder::LadderOutput {
    ladder::run(
        Path::new("ffmpeg"),
        spec,
        false,
        Duration::from_secs(300),
        stop,
        pause,
    )
    .unwrap()
}

#[test]
fn a_six_second_clip_becomes_a_playable_two_second_ladder() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("in.mkv");
    clip(&src, "1280x720", 6);
    let out = d.path().join("ladder");
    let s = spec(
        &src,
        &out,
        ladder::levels_for(720, false, Hw::None, true),
        1280,
        720,
    );
    assert_eq!(s.levels, [Level::P720]);
    let r = run(&s, &AtomicBool::new(false), &AtomicBool::new(false));
    assert!(r.bytes > 10_000 && !r.software_fallback);
    let master = std::fs::read_to_string(out.join("master.m3u8")).unwrap();
    assert!(master.contains("RESOLUTION=1280x720") && master.contains("720p/index.m3u8"));
    let pl = std::fs::read_to_string(out.join("720p/index.m3u8")).unwrap();
    assert!(pl.contains("#EXT-X-MAP:URI=\"init.mp4\""), "{pl}");
    let durs: Vec<f64> = pl
        .lines()
        .filter_map(|l| l.strip_prefix("#EXTINF:"))
        .filter_map(|l| l.trim_end_matches(',').split(',').next()?.parse().ok())
        .collect();
    assert_eq!(durs.len(), 3, "6 s at 2 s per segment: {pl}");
    assert!(durs.iter().all(|d| (d - 2.0).abs() < 0.1), "{durs:?}");
    // Every segment starts on a keyframe (the GOP is the segment): the whole thing decodes.
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-xerror", "-i"])
        .arg(out.join("720p/index.m3u8"))
        .args(["-f", "null", "-"])
        .status()
        .unwrap()
        .success();
    assert!(ok, "the ladder does not decode");
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,height",
            "-of",
            "csv=p=0",
        ])
        .arg(out.join("720p/index.m3u8"))
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&probe.stdout);
    assert!(t.contains("h264,720") && t.contains("aac"), "{t}");
}

#[test]
fn a_pause_freezes_the_encode_until_it_ends() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("big.mkv");
    clip(&src, "1920x1080", 40);
    let out = d.path().join("ladder");
    let s = spec(
        &src,
        &out,
        ladder::levels_for(1080, false, Hw::None, false),
        1920,
        1080,
    );
    let pause = Arc::new(AtomicBool::new(true));
    let stop = Arc::new(AtomicBool::new(false));
    let (s2, p2, st2) = (s.clone(), Arc::clone(&pause), Arc::clone(&stop));
    let job = std::thread::spawn(move || run(&s2, &st2, &p2));
    std::thread::sleep(Duration::from_millis(1500));
    let a = ladder::dir_bytes(&out);
    std::thread::sleep(Duration::from_millis(2000));
    let b = ladder::dir_bytes(&out);
    assert_eq!(a, b, "the encode moved while playback held it");
    assert!(!job.is_finished(), "the job must wait, not end");
    pause.store(false, Ordering::SeqCst);
    let r = job.join().unwrap();
    assert!(
        ladder::dir_bytes(&out) > b && r.bytes > b,
        "it carries on after the pause"
    );
    assert!(out.join("master.m3u8").is_file());
}

#[test]
fn a_stop_kills_the_encode_and_reports_it() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("big.mkv");
    clip(&src, "1920x1080", 40);
    let s = spec(
        &src,
        &d.path().join("l"),
        ladder::levels_for(1080, false, Hw::None, false),
        1920,
        1080,
    );
    let stop = Arc::new(AtomicBool::new(false));
    let st2 = Arc::clone(&stop);
    let job = std::thread::spawn(move || {
        ladder::run(
            Path::new("ffmpeg"),
            &s,
            false,
            Duration::from_secs(300),
            &st2,
            &AtomicBool::new(false),
        )
    });
    std::thread::sleep(Duration::from_millis(800));
    stop.store(true, Ordering::SeqCst);
    assert_eq!(job.join().unwrap().unwrap_err(), "optimize stopped");
}
