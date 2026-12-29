#![allow(clippy::unwrap_used)]

use engine_ffmpeg::chapters::build_argv;
use std::path::Path;

#[test]
fn seeks_before_the_input_and_takes_one_scaled_frame() {
    let a: Vec<String> = build_argv(Path::new("/m/film.mkv"), 61_500, Path::new("/c/3.jpg"))
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let ss = a.iter().position(|x| x == "-ss").unwrap();
    let i = a.iter().position(|x| x == "-i").unwrap();
    assert_eq!(a[ss + 1], "61.500");
    assert!(ss < i, "the seek must come before the input");
    assert_eq!(a[i + 1], "/m/film.mkv");
    assert!(a.windows(2).any(|w| w == ["-frames:v", "1"]));
    assert!(a.iter().any(|x| x.contains("min(640,iw)")));
    assert_eq!(a.last().unwrap(), "/c/3.jpg");
}

#[test]
fn a_negative_start_is_zero() {
    let a = build_argv(Path::new("/m/f.mkv"), -5, Path::new("/c/0.jpg"));
    assert!(a.iter().any(|s| s == "0.000"));
}

/// Real ffmpeg: a frame at a chapter start becomes a small JPEG. Skipped without ffmpeg.
#[test]
fn a_real_clip_gives_a_jpeg_frame() {
    use std::process::Command;
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("clip.mp4");
    let made = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=3:size=1280x720:rate=10",
        ])
        .args(["-pix_fmt", "yuv420p", "-y"])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|s| s.success()) {
        return;
    }
    let out = dir.path().join("1.jpg");
    engine_ffmpeg::chapters::extract(
        Path::new("ffmpeg"),
        false,
        &clip,
        1500,
        &out,
        std::time::Duration::from_secs(30),
        &AtomicBool::new(false),
        &AtomicBool::new(false),
    )
    .unwrap();
    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
    assert!(
        bytes.len() < 150_000,
        "a 640 px still is small, got {}",
        bytes.len()
    );
    assert!(!dir.path().join("1.part.jpg").exists());
}
