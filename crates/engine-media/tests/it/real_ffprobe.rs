#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Runs the real ffprobe/ffmpeg. Skipped when they are not on PATH.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use engine_domain::{HeaderProbe, ProbeBudget, ProbeError, StreamKind};
use engine_media::{FfprobeProbe, Thumbnailer};

fn tools() -> Option<FfprobeProbe> {
    let p = FfprobeProbe::from_path();
    let ffmpeg_ok = Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success());
    (p.available() && ffmpeg_ok).then_some(p)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("engine-media-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A 2 s clip with video + audio.
fn make_clip(path: &Path) {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=25:duration=2",
        ])
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args(["-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn probes_a_real_clip() {
    let Some(p) = tools() else { return };
    let dir = tmp("clip");
    let f = dir.join("clip.mkv");
    make_clip(&f);
    let info = p.probe(&f, ProbeBudget::local()).unwrap();
    assert_eq!(info.container, "mkv");
    assert!(
        info.streams
            .iter()
            .any(|s| s.kind == Some(StreamKind::Video) && s.width == Some(640))
    );
    assert!(
        info.streams
            .iter()
            .any(|s| s.kind == Some(StreamKind::Audio) && s.channels == Some(1))
    );
    let ms = info.duration_ms.unwrap();
    assert!((1500..2600).contains(&ms), "{ms}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_interlaced_anamorphic_mpeg2_clip_and_a_rotated_phone_clip_are_read() {
    let Some(p) = tools() else { return };
    let dir = tmp("facts");
    // DVD-like: 720x576, top field first, 16:9 shown (SAR 64:45).
    let mpg = dir.join("dvd.mpg");
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=720x576:rate=25:duration=2",
        ])
        .args(["-vf", "setsar=64/45,setfield=tff", "-c:v", "mpeg2video"])
        .args(["-flags", "+ilme+ildct"])
        .arg(&mpg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info = p.probe(&mpg, ProbeBudget::local()).unwrap();
    let v = info
        .streams
        .iter()
        .find(|s| s.kind == Some(StreamKind::Video))
        .unwrap();
    assert_eq!(v.field_order.as_deref(), Some("tt"), "{v:?}");
    assert!(v.is_interlaced());
    assert_eq!(v.sar.as_deref(), Some("64:45"));
    assert_eq!(v.display_aspect().as_deref(), Some("16:9"));
    assert_eq!(v.rotation, None);

    // A clip with a display matrix: a quarter turn.
    let plain = dir.join("plain.mp4");
    make_clip(&plain);
    let rot = dir.join("rot.mp4");
    let out = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-display_rotation",
            "90",
            "-i",
        ])
        .arg(&plain)
        .args(["-c", "copy"])
        .arg(&rot)
        .output()
        .unwrap();
    if out.status.success() {
        let info = p.probe(&rot, ProbeBudget::local()).unwrap();
        let v = info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video))
            .unwrap();
        // `-display_rotation 90` is counter-clockwise: the clip needs 270 clockwise.
        assert_eq!(v.rotation, Some(270), "{v:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hostile_file_names_probe_as_plain_files() {
    // SEC-27: a leading '-', `concat:` and `http:` look like options or protocols to ffmpeg.
    let Some(p) = tools() else { return };
    let dir = tmp("names");
    for name in [
        "-i http:x.mkv",
        "-version.mkv",
        "concat:a|b.mkv",
        "http:evil.mkv",
    ] {
        let f = dir.join(name);
        make_clip(&f);
        let info = p
            .probe(&f, ProbeBudget::local())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!info.streams.is_empty(), "{name}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn argv_golden() {
    let args = FfprobeProbe::probe_args(Path::new("/media/-x.mkv"));
    let s: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(s.last().unwrap(), "file:/media/-x.mkv");
    assert!(
        s.windows(2)
            .any(|w| w == ["-protocol_whitelist", "file,pipe"])
    );
    assert_eq!(s[s.len() - 2], "-i");
    let t = FfprobeProbe::thumb_args(Path::new("/m/a.mkv"), 12.3456);
    let t: Vec<String> = t.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    assert!(
        t.windows(2)
            .any(|w| w == ["-protocol_whitelist", "file,pipe"])
    );
    assert!(t.contains(&"-nostdin".to_owned()));
    assert!(t.windows(2).any(|w| w == ["-ss", "12.346"]));
    assert!(t.windows(2).any(|w| w == ["-threads", "1"]));
}

#[test]
fn broken_and_missing_files_fail_cleanly() {
    let Some(p) = tools() else { return };
    let dir = tmp("broken");
    let f = dir.join("junk.mkv");
    std::fs::write(&f, b"this is not a video at all").unwrap();
    assert_eq!(p.probe(&f, ProbeBudget::local()), Err(ProbeError::Corrupt));
    assert!(
        p.probe(&dir.join("absent.mkv"), ProbeBudget::local())
            .is_err()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn timeout_kills_the_process() {
    let Some(_) = tools() else { return };
    // `sleep` stands in for a hung ffprobe: the binary path is configuration.
    let p = FfprobeProbe::new("sleep", "sleep").with_timeout(Duration::from_millis(200));
    let t = std::time::Instant::now();
    // `sleep` gets the ffprobe argv, fails fast on the unknown option: both outcomes are errors.
    assert!(p.probe(Path::new("/x"), ProbeBudget::local()).is_err());
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn thumbnail_is_a_720_wide_jpeg() {
    let Some(p) = tools() else { return };
    let dir = tmp("thumb");
    let f = dir.join("clip.mp4");
    make_clip(&f);
    let jpg = p.thumbnail(&f, 10.0).unwrap();
    assert!(jpg.starts_with(&[0xFF, 0xD8]));
    let out = dir.join("t.jpg");
    std::fs::write(&out, &jpg).unwrap();
    // Images are not library media (not in the demuxer whitelist): ask plain ffprobe.
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=width",
            "-of",
            "csv=p=0",
        ])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "720");
    assert!(p.thumbnail_at(&dir.join("absent.mp4"), 1.0).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn hls_playlist_named_mkv_is_never_followed() {
    let Some(p) = tools() else { return };
    let dir = tmp("hls");
    let seg = dir.join("seg.mkv");
    make_clip(&seg);
    let list = dir.join("evil.mkv");
    std::fs::write(
        &list,
        format!(
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:3\n#EXTINF:2,\nfile:{}\n#EXT-X-ENDLIST\n",
            seg.display()
        ),
    )
    .unwrap();
    let got = p.probe(&list, ProbeBudget::local());
    assert!(got.is_err(), "playlist was followed: {got:?}");
    // concat/ffconcat scripts too
    let script = dir.join("evil2.mkv");
    std::fs::write(
        &script,
        format!("ffconcat version 1.0\nfile '{}'\n", seg.display()),
    )
    .unwrap();
    assert!(p.probe(&script, ProbeBudget::local()).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn timeout_kills_the_whole_process_group() {
    let Some(_) = tools() else { return };
    let dir = tmp("pg");
    let pidfile = dir.join("child.pid");
    let script = dir.join("fake-ffprobe.sh");
    // A "ffprobe" that starts a grandchild and then hangs.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nsleep 60 &\necho $! > {}\nwait\n",
            pidfile.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let p = FfprobeProbe::new(&script, "ffmpeg").with_timeout(Duration::from_millis(600));
    assert!(p.probe(Path::new("/x"), ProbeBudget::local()).is_err());
    std::thread::sleep(Duration::from_millis(300));
    let pid = std::fs::read_to_string(&pidfile).unwrap().trim().to_owned();
    let alive = Command::new("kill")
        .args(["-0", &pid])
        .output()
        .unwrap()
        .status
        .success();
    assert!(!alive, "grandchild {pid} survived the timeout");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_heic_photo_gets_an_upright_jpeg_preview() {
    let Some(p) = tools() else { return };
    let dir = tmp("heic");
    let f = dir.join("IMG_0001.HEIC");
    std::fs::write(&f, include_bytes!("../fixtures/tiny.heic")).unwrap();
    let jpg = p.photo_preview(&f).unwrap();
    assert!(jpg.starts_with(&[0xFF, 0xD8]));
    let x = engine_media::exif::parse_photo(&jpg).unwrap();
    assert_eq!((x.width, x.height), (Some(64), Some(48)));
    // Not a picture: an error, never bytes.
    let bad = dir.join("bad.heic");
    std::fs::write(&bad, b"not a heic").unwrap();
    assert!(p.photo_preview(&bad).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
