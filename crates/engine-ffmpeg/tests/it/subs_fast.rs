//! Quick subtitle slices and the whole-file extraction on a generated MKV with several text
//! tracks whose cues are spread over ten minutes (needs ffmpeg; skipped without it).
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use common::have_ffmpeg;
use engine_ffmpeg::subs;

const TRACKS: u32 = 6;
const SECS: u32 = 600;

/// Cues at 2, 6, 10 ... s of `SECS`; every line names its track and second.
fn srt(track: u32) -> String {
    let t = |s: u32| format!("{:02}:{:02}:{:02},000", s / 3600, s % 3600 / 60, s % 60);
    let mut out = String::new();
    for (n, s) in (2..SECS - 4).step_by(4).enumerate() {
        out += &format!(
            "{}\n{} --> {}\ntrack {track} line at {s} s\n\n",
            n + 1,
            t(s),
            t(s + 2)
        );
    }
    out
}

fn movie(dir: &Path) -> PathBuf {
    let out = dir.join("m.mkv");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={SECS}:size=160x90:rate=2"));
    for t in 0..TRACKS {
        let p = dir.join(format!("s{t}.srt"));
        std::fs::write(&p, srt(t)).unwrap();
        cmd.arg("-i").arg(p);
    }
    cmd.args(["-map", "0:v"]);
    for t in 0..TRACKS {
        cmd.arg("-map").arg(format!("{}:0", t + 1));
    }
    cmd.args([
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-g",
        "20",
        "-c:s",
        "srt",
    ])
    .arg(&out);
    assert!(cmd.status().unwrap().success(), "movie generation failed");
    out
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("subs-fast-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The cue blocks of a document, header dropped.
fn cues(doc: &str) -> Vec<String> {
    doc.replace("\r\n", "\n")
        .split("\n\n")
        .filter(|b| b.contains("-->"))
        .map(|b| b.trim().to_owned())
        .collect()
}

#[test]
fn a_slice_mid_file_has_absolute_times_and_answers_fast() {
    if !have_ffmpeg() {
        return;
    }
    let d = tmp("slice");
    let m = movie(&d);
    let t0 = Instant::now();
    // Resume at 5:00: the app starts the slice 20 s before the playhead.
    let doc = subs::extract_window(Path::new("ffmpeg"), &m, 2, 280, 340).expect("slice");
    let took = t0.elapsed();
    assert!(took < Duration::from_secs(1), "first answer took {took:?}");
    let c = cues(&doc);
    assert!(!c.is_empty());
    // Absolute: the cue at 282 s says 04:42, not 00:02 as a pass counted from the slice start.
    assert!(c[0].starts_with("04:42.000 --> 04:44.000"), "{}", c[0]);
    assert!(c[0].contains("track 1 line at 282 s"), "{}", c[0]);
    assert!(c.iter().all(|x| !x.starts_with("00:0")), "{c:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn slices_end_to_end_equal_the_whole_file_extraction() {
    if !have_ffmpeg() {
        return;
    }
    let d = tmp("diff");
    let m = movie(&d);
    let folder = d.join("cache");
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    let texts: Vec<u32> = (1..=TRACKS).collect();
    subs::extract_file(Path::new("ffmpeg"), &m, &folder, &texts, &stop, &pause).unwrap();
    for i in &texts {
        assert!(subs::track_path(&folder, *i).is_file());
    }
    assert!(subs::done_marker(&folder).is_file());
    let whole = cues(&std::fs::read_to_string(subs::track_path(&folder, 3)).unwrap());
    let parts: Vec<String> = [(0, 100), (100, 333), (333, u64::from(SECS) + 1)]
        .iter()
        .map(|(a, b)| subs::extract_window(Path::new("ffmpeg"), &m, 3, *a, *b).unwrap())
        .collect();
    let merged = cues(&subs::merge_vtt(&parts));
    assert_eq!(merged.len(), whole.len(), "cue count");
    assert!(
        merged == whole,
        "slices must add up to the whole track, no cue lost or doubled"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_stopped_run_leaves_no_marker() {
    if !have_ffmpeg() {
        return;
    }
    let d = tmp("stop");
    let m = movie(&d);
    let folder = d.join("cache");
    let (stop, pause) = (AtomicBool::new(true), AtomicBool::new(false));
    let r = subs::extract_file(Path::new("ffmpeg"), &m, &folder, &[1, 2], &stop, &pause);
    assert!(r.is_err());
    assert!(!subs::done_marker(&folder).exists());
    // A file without text tracks is done at once.
    let none = d.join("none");
    subs::extract_file(Path::new("ffmpeg"), &m, &none, &[], &stop, &pause).unwrap();
    assert!(subs::done_marker(&none).exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_run_that_was_cut_off_does_not_pass_for_the_whole_track() {
    let d = tempfile::tempdir().unwrap();
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    let cue = "printf 'WEBVTT\\n\\n00:01.000 --> 00:02.000\\nfirst line\\n' > 1.vtt";
    let input = d.path().join("a.mkv");
    // Killed in mid-file (out of memory, the time limit).
    let killed = common::fake_ffmpeg(d.path(), &format!("{cue}; kill -9 $$"));
    let folder = d.path().join("killed");
    let r = subs::extract_file(&killed, &input, &folder, &[1], &stop, &pause);
    assert!(r.is_err());
    assert!(!subs::done_marker(&folder).exists());
    assert!(!subs::track_path(&folder, 1).exists());
    // ffmpeg ends a stop signal with 255 and a disk that went away with 251.
    for code in [255, 251] {
        let cut = common::fake_ffmpeg(d.path(), &format!("{cue}; exit {code}"));
        let folder = d.path().join(format!("cut{code}"));
        assert!(subs::extract_file(&cut, &input, &folder, &[1], &stop, &pause).is_err());
        assert!(!subs::done_marker(&folder).exists());
    }
    // An error at the end of a run that read the file keeps what there is, as before.
    let error = common::fake_ffmpeg(d.path(), &format!("{cue}; exit 1"));
    let folder = d.path().join("error");
    subs::extract_file(&error, &input, &folder, &[1], &stop, &pause).unwrap();
    assert!(subs::done_marker(&folder).exists());
}

#[test]
fn an_on_demand_run_ignores_a_set_pause_flag_and_is_shared_with_the_job() {
    if !have_ffmpeg() {
        return;
    }
    let d = tmp("ondemand");
    let m = movie(&d);
    let folder = d.join("cache");
    let texts: Vec<u32> = (1..=TRACKS).collect();
    assert!(subs::start_on_demand(
        PathBuf::from("ffmpeg"),
        m.clone(),
        folder.clone(),
        texts.clone()
    ));
    // One run per file: a second start and a claim are refused while it goes.
    assert!(subs::is_running(&folder));
    assert!(!subs::start_on_demand(
        PathBuf::from("ffmpeg"),
        m.clone(),
        folder.clone(),
        texts.clone()
    ));
    assert!(subs::claim(&folder).is_none());
    // The background job (its pause flag is set: somebody plays) waits for that run and reuses it.
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(true));
    subs::extract_file(Path::new("ffmpeg"), &m, &folder, &texts, &stop, &pause).unwrap();
    assert!(subs::done_marker(&folder).is_file());
    for i in &texts {
        assert!(subs::track_path(&folder, *i).is_file());
    }
    // Done: nothing starts again.
    assert!(!subs::start_on_demand(
        PathBuf::from("ffmpeg"),
        m,
        folder,
        texts
    ));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_failed_on_demand_run_is_not_retried_at_once() {
    if !have_ffmpeg() {
        return;
    }
    let d = tmp("ondemand-fail");
    let folder = d.join("cache");
    let missing = d.join("nope.mkv");
    assert!(subs::start_on_demand(
        PathBuf::from("ffmpeg"),
        missing.clone(),
        folder.clone(),
        vec![1]
    ));
    let t0 = Instant::now();
    while subs::is_running(&folder) && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!subs::done_marker(&folder).exists());
    assert!(!subs::start_on_demand(
        PathBuf::from("ffmpeg"),
        missing,
        folder,
        vec![1]
    ));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_full_disk_does_not_leave_half_a_track_that_passes_for_the_whole_one() {
    let d = tempfile::tempdir().unwrap();
    let (stop, pause) = (AtomicBool::new(false), AtomicBool::new(false));
    let cue = "printf 'WEBVTT\\n\\n00:01.000 --> 00:02.000\\nfirst line\\n' > 1.vtt";
    let input = d.path().join("a.mkv");
    // The low byte of ffmpeg's error: no space left (-28), over the quota (-122), stale NFS
    // handle (-116), connection timed out (-110).
    for code in [228, 134, 140, 146] {
        let cut = common::fake_ffmpeg(d.path(), &format!("{cue}; exit {code}"));
        let folder = d.path().join(format!("cut{code}"));
        let r = subs::extract_file(&cut, &input, &folder, &[1], &stop, &pause);
        assert!(r.is_err(), "exit {code} passed for a whole run");
        assert!(!subs::done_marker(&folder).exists());
        assert!(!subs::track_path(&folder, 1).exists());
    }
}
