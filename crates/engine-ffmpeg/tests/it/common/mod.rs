#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::process::Command;

use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};

/// Without ffmpeg the real tests are skipped, unless the check scripts say it has to be there
/// (`ENGINE_TEST_FFMPEG=required`): then they fail instead of passing without a look.
pub fn have_ffmpeg() -> bool {
    let missing: Vec<&str> = ["ffmpeg", "ffprobe"]
        .into_iter()
        .filter(|p| {
            !Command::new(p)
                .arg("-version")
                .output()
                .is_ok_and(|o| o.status.success())
        })
        .collect();
    assert!(
        missing.is_empty() || std::env::var("ENGINE_TEST_FFMPEG").as_deref() != Ok("required"),
        "ENGINE_TEST_FFMPEG=required, but this machine has no working {}",
        missing.join(" and ")
    );
    missing.is_empty()
}

/// A synthetic H.264 + AAC clip, keyframe every 2 s.
pub fn clip(dir: &Path, name: &str, secs: u32, audio: &str) -> PathBuf {
    clip_gop(dir, name, secs, audio, 50)
}

/// Like [`clip`] with a keyframe every `keyint` frames (25 fps).
pub fn clip_gop(dir: &Path, name: &str, secs: u32, audio: &str, keyint: u32) -> PathBuf {
    let out = dir.join(name);
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size=320x180:rate=25"))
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
        .args([
            "-x264-params",
            &format!("keyint={keyint}:min-keyint={keyint}:scenecut=0"),
            "-c:a",
            audio,
        ])
        .arg(&out)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "clip generation failed");
    out
}

pub fn fake_ffmpeg(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("fake-ffmpeg.sh");
    script(&p, body);
    p
}

pub fn limits() -> Limits {
    let mut l = Limits::auto(false);
    l.heavy_global = 1;
    l.light_global = 2;
    l.heavy_per_user = 1;
    l.min_free_bytes = 0;
    l.user_starts_per_min = 1000; // the start limits have their own tests
    l.session_starts_per_min = 1000;
    l.wait_timeout = std::time::Duration::from_millis(400);
    l
}

pub fn manager(dir: &Path, ffmpeg: &Path, l: Limits) -> TranscodeManager {
    TranscodeManager::new(
        ffmpeg.to_path_buf(),
        PathBuf::from("ffprobe"),
        dir.join("cache"),
        HwInfo::none("test"),
        l,
    )
}

/// Writes an executable script. A process of its own writes it: a file this process has open for
/// writing is inherited by whatever another test starts at that moment, and then it can not be
/// executed ("Text file busy").
pub fn script(path: &Path, body: &str) {
    let ok = Command::new("sh")
        .args([
            "-c",
            "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
            "sh",
        ])
        .arg(format!("#!/bin/sh\n{body}\n"))
        .arg(path)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "can not write {}", path.display());
}
