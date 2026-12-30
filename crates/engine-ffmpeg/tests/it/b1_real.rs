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

/// Not every distribution builds its ffmpeg with it, the image's has it: a machine that tests with
/// that one says `ENGINE_TEST_CHROMAPRINT=required`, so these tests cannot be left out unseen.
fn have_chromaprint() -> bool {
    let have = have_ffmpeg() && segments::has_chromaprint(Path::new("ffmpeg"));
    assert!(
        have || std::env::var("ENGINE_TEST_CHROMAPRINT").as_deref() != Ok("required"),
        "ENGINE_TEST_CHROMAPRINT=required, but this ffmpeg has no chromaprint muxer"
    );
    if !have {
        eprintln!("skipped: no ffmpeg with the chromaprint muxer");
    }
    have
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
    if !have_chromaprint() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    // episode = 12 s / 25 s of its own tune, the same 30 s "theme", then its own tune again. Tunes and
    // not noise: two stretches of noise sound alike to chromaprint, whatever their seeds are.
    let tune = |secs: u32, seed: u32| {
        let voice = |k: u32| {
            let step = format!("floor(t/0.{})", 2 + k);
            let dice = format!("mod(abs(sin({step}*12.9898+{seed}*{k}.17)*43758.5453),1)");
            format!("0.3*sin(2*PI*t*110*pow(2,floor(36*{dice})/12))")
        };
        format!("aevalsrc='{}+{}':s=44100:d={secs}", voice(1), voice(3))
    };
    let mk = |name: &str, lead: u32, seed: u32| {
        let p = t.path().join(name);
        let f = format!(
            "{}[a];{}[b];{}[c];[a][b][c]concat=n=3:v=0:a=1",
            tune(lead, seed),
            tune(30, 4242),
            tune(60, seed + 1)
        );
        run(&["-filter_complex", &f, p.to_str().unwrap()]);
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
    // Nothing in common: no button is better than a wrong one.
    let c = t.path().join("c.wav");
    let f = format!(
        "{}[a];{}[b];[a][b]concat=n=2:v=0:a=1",
        tune(20, 77),
        tune(80, 99)
    );
    run(&["-filter_complex", &f, c.to_str().unwrap()]);
    let print = |p: &Path| {
        let stop = AtomicBool::new(false);
        segments::fingerprint(Path::new("ffmpeg"), false, p, 0, 100, &stop, &stop).unwrap()
    };
    let got = segments::detect_season(&vec![(0_u8, print(&a)), (1, print(&c))]);
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn acoustid_fingerprint_of_a_generated_track_is_base64_text() {
    if !have_chromaprint() {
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
