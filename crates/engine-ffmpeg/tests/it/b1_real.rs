//! Real ffmpeg on tiny generated media: trickplay sheets and chromaprint fingerprints.
//! Skipped when ffmpeg is missing (or has no chromaprint muxer for the fingerprint test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use engine_ffmpeg::segments;
use engine_ffmpeg::trickplay::{self, Layout};

use crate::common::have_ffmpeg;

fn run(args: &[&str]) {
    let st = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y"])
        .args(args)
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg {args:?}");
}

fn size_of(p: &Path) -> (u32, u32) {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
        ])
        .arg(p)
        .output()
        .unwrap();
    let s = String::from_utf8(o.stdout).unwrap();
    let (w, h) = s.trim().split_once(',').unwrap();
    (w.parse().unwrap(), h.parse().unwrap())
}

#[test]
fn a_generated_film_gets_one_sheet_per_hundred_keyframe_thumbnails() {
    if !have_ffmpeg() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let film = t.path().join("film.mkv");
    run(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=65:size=640x360:rate=25",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-x264-params",
        "keyint=100:min-keyint=100:scenecut=0",
        film.to_str().unwrap(),
    ]);
    let l = Layout::new(65_000, 640, 360, 320).unwrap();
    assert_eq!((l.count, l.sheets(), l.height), (7, 1, 180));
    let dir = trickplay::set_dir(t.path(), "f1", 320);
    let info = trickplay::generate(
        Path::new("ffmpeg"),
        false,
        None,
        &film,
        &l,
        1,
        2,
        &dir,
        Duration::from_secs(120),
        &AtomicBool::new(false),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(
        (info.width, info.height, info.thumbnail_count),
        (320, 180, 7)
    );
    assert!(info.bandwidth > 0);
    assert!(trickplay::is_current(&dir, 1, 2));
    assert!(
        !trickplay::is_current(&dir, 1, 3),
        "a changed file is generated again"
    );
    assert_eq!(size_of(&dir.join("0.jpg")), (3200, 1800));
    assert!(
        !dir.with_extension("tmp").exists(),
        "the work folder is gone"
    );
    // a broken source leaves the old set alone
    let bad = t.path().join("bad.mkv");
    std::fs::write(&bad, b"not a video").unwrap();
    assert!(
        trickplay::generate(
            Path::new("ffmpeg"),
            false,
            None,
            &bad,
            &l,
            9,
            9,
            &dir,
            Duration::from_secs(60),
            &AtomicBool::new(false),
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(trickplay::is_current(&dir, 1, 2));
}

#[test]
fn two_generated_episodes_share_a_found_intro() {
    if !have_ffmpeg() || !segments::has_chromaprint(Path::new("ffmpeg")) {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    // episode = 12 s / 25 s of own noise, the same 30 s "theme", then own noise.
    let mk = |name: &str, lead: u32, seed: u32| {
        let p = t.path().join(name);
        let f = format!(
            "anoisesrc=d={lead}:seed={seed}:c=pink:a=0.3[a];anoisesrc=d=30:seed=4242:c=pink:a=0.3[b];anoisesrc=d=60:seed={}:c=pink:a=0.3[c];[a][b][c]concat=n=3:v=0:a=1",
            seed + 1
        );
        run(&["-filter_complex", &f, "-ar", "44100", p.to_str().unwrap()]);
        p
    };
    let (a, b) = (mk("a.wav", 12, 1), mk("b.wav", 25, 7));
    let fa = segments::fingerprint(
        Path::new("ffmpeg"),
        false,
        &a,
        0,
        100,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
    )
    .unwrap();
    let fb = segments::fingerprint(
        Path::new("ffmpeg"),
        false,
        &b,
        0,
        100,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
    )
    .unwrap();
    let got = segments::detect_season(&vec![(0_u8, fa), (1, fb)]);
    let (st, en, _) = got[&0];
    assert!(
        (st - 12.0).abs() <= 2.0 && (en - 42.0).abs() <= 2.0,
        "episode a: {st}..{en}"
    );
    let (st, en, _) = got[&1];
    assert!(
        (st - 25.0).abs() <= 2.0 && (en - 55.0).abs() <= 2.0,
        "episode b: {st}..{en}"
    );
}

#[test]
fn acoustid_fingerprint_of_a_generated_track_is_base64_text() {
    if !have_ffmpeg() || !segments::has_chromaprint(Path::new("ffmpeg")) {
        eprintln!("skipped: no ffmpeg with the chromaprint muxer");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("tone.wav");
    run(&[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=8",
        "-ar",
        "44100",
        p.to_str().unwrap(),
    ]);
    let stop = AtomicBool::new(false);
    let fp = segments::acoustid_fingerprint(Path::new("ffmpeg"), false, &p, &stop, &stop).unwrap();
    assert!(fp.len() > 16 && fp.starts_with("AQ"), "{fp}");
    // The same audio gives the same text.
    let again = segments::acoustid_fingerprint(Path::new("ffmpeg"), false, &p, &stop, &stop);
    assert_eq!(again.as_deref(), Some(fp.as_str()));
}
