//! Real ffmpeg on tiny generated media: trickplay sheets and chromaprint fingerprints.
//! Skipped when ffmpeg is missing (or has no chromaprint muxer for the fingerprint test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use engine_domain::SegmentKind;
use engine_ffmpeg::segments::{self, Window};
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

/// `secs` of a tune of its own. Tunes and not noise: two stretches of noise sound alike to
/// chromaprint, whatever their seeds are.
fn tune(secs: u32, seed: u32) -> String {
    let voice = |k: u32| {
        let step = format!("floor(t/0.{})", 2 + k);
        let dice = format!("mod(abs(sin({step}*12.9898+{seed}*{k}.17)*43758.5453),1)");
        format!("0.3*sin(2*PI*t*110*pow(2,floor(36*{dice})/12))")
    };
    format!("aevalsrc='{}+{}':s=22050:d={secs}", voice(1), voice(3))
}

/// An episode of these tunes `(seconds, seed)`, one after the other.
fn episode(dir: &Path, name: &str, parts: &[(u32, u32)]) -> (PathBuf, u32) {
    let p = dir.join(name);
    let names: String = (0..parts.len()).map(|i| format!("[p{i}]")).collect();
    let tunes: String = parts
        .iter()
        .enumerate()
        .map(|(i, (secs, seed))| format!("{}[p{i}];", tune(*secs, *seed)))
        .collect();
    let f = format!("{tunes}{names}concat=n={}:v=0:a=1", parts.len());
    run(&["-filter_complex", &f, p.to_str().unwrap()]);
    (p, parts.iter().map(|x| x.0).sum())
}

/// Start and end in seconds of what each episode shares with its nearest four.
fn found(kind: SegmentKind, eps: &[(PathBuf, u32)]) -> Vec<Option<(f64, f64)>> {
    let stop = AtomicBool::new(false);
    let print = |(p, secs): &(PathBuf, u32), n: usize| {
        let windows = Window::of(kind, *secs);
        let w = windows[n.min(windows.len() - 1)];
        let fp = w.print(|from, len| {
            segments::fingerprint(Path::new("ffmpeg"), false, p, from, len, &stop, &stop)
        });
        (w, fp.unwrap())
    };
    let prints: Vec<Vec<(Window, Vec<u32>)>> = (0..2)
        .map(|n| eps.iter().map(|e| print(e, n)).collect())
        .collect();
    (0..eps.len())
        .map(|i| {
            prints.iter().find_map(|all| {
                let (w, me) = &all[i];
                let mut near: Vec<usize> = (0..all.len()).filter(|j| *j != i).collect();
                near.sort_by_key(|j| j.abs_diff(i));
                near.truncate(segments::PARTNERS);
                let others: Vec<_> = near.into_iter().map(|j| all[j].clone()).collect();
                let (a, b, _) = segments::detect(kind, (w, me), &others)?;
                let (a, b) = segments::to_file_ms(w, (a, b), i64::from(eps[i].1) * 1000);
                Some((a as f64 / 1000.0, b as f64 / 1000.0))
            })
        })
        .collect()
}

/// Within a second and a half, and never later than the shared part ends: a jump that lands in the
/// story is worse than one that lands a moment too early.
fn near(got: Option<(f64, f64)>, want: (u32, u32), what: &str) {
    let (a, b) = got.unwrap_or_else(|| panic!("{what}: nothing found"));
    let (from, to) = (f64::from(want.0), f64::from(want.1));
    assert!(
        (a - from).abs() <= 1.5 && b <= to + 0.3 && b >= to - 1.5,
        "{what}: {a}..{b} instead of {from}..{to}"
    );
}

#[test]
fn two_generated_episodes_share_a_found_intro() {
    if !have_chromaprint() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let mk = |name, parts: &[(u32, u32)]| episode(t.path(), name, parts);
    let a = mk("a.wav", &[(12, 1), (30, 4242), (90, 2)]);
    let b = mk("b.wav", &[(25, 7), (30, 4242), (90, 8)]);
    let got = found(SegmentKind::Intro, &[a.clone(), b]);
    near(got[0], (12, 42), "episode a");
    near(got[1], (25, 55), "episode b");
    // Nothing in common: no button is better than a wrong one.
    let c = mk("c.wav", &[(20, 77), (110, 99)]);
    assert_eq!(found(SegmentKind::Intro, &[a, c]), [None, None]);
}

/// Ten episodes: the first one opens differently, the opening changes with the sixth, cold opens of
/// different lengths, one intro behind the first four minutes, credits to the end or with a scene
/// after them, and one episode without either.
#[test]
fn a_generated_season_with_everything_that_makes_it_hard() {
    if !have_chromaprint() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let (first, second, credits) = ((40, 9001), (35, 9002), (50, 9003));
    let mut eps = Vec::new();
    let mut want = Vec::new();
    for n in 1..=10_u32 {
        let own = |k: u32| n * 100 + k;
        let cold = if n == 4 { 260 } else { n * 11 };
        let scene = if n % 3 == 0 { 12 } else { 0 };
        let open = match n {
            1 | 9 => (30, own(1)),
            2..=5 => first,
            _ => second,
        };
        let end = if n == 9 { (50, own(2)) } else { credits };
        let mut parts = vec![(cold, own(3)), open, (330, own(4)), end];
        if scene > 0 {
            parts.push((scene, own(5)));
        }
        let e = episode(t.path(), &format!("{n}.wav"), &parts);
        let to = e.1 - scene;
        want.push((
            (n != 1 && n != 9).then_some((cold, cold + open.0)),
            (n != 9).then_some((to - 50, to)),
        ));
        eps.push(e);
    }
    let (intros, outros) = (
        found(SegmentKind::Intro, &eps),
        found(SegmentKind::Outro, &eps),
    );
    for (i, (intro, outro)) in want.into_iter().enumerate() {
        for (kind, got, want) in [("intro", intros[i], intro), ("credits", outros[i], outro)] {
            let what = format!("{kind} of episode {}", i + 1);
            match want {
                Some(w) => near(got, w, &what),
                None => assert_eq!(got, None, "{what}"),
            }
        }
    }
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
