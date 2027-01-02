use crate::common;

use std::time::{Duration, Instant};

use common::*;
use engine_domain::EngineError;
use engine_ffmpeg::argv::{AudioMode, VideoMode};
use engine_ffmpeg::manager::cleanup_behind;
use engine_ffmpeg::proc::pid_alive;
use engine_ffmpeg::{Limits, OpenRequest, TranscodeManager};

fn req(id: &str, user: &str, input: &std::path::Path, heavy: bool) -> OpenRequest {
    OpenRequest {
        disc: None,
        session_id: id.into(),
        user: user.into(),
        device: "d1".into(),
        input: input.to_path_buf(),
        size: 1,
        mtime_ns: 1,
        duration: None,
        video: if heavy {
            VideoMode::H264 {
                max_bitrate: 2_000_000,
                max_height: None,
            }
        } else {
            VideoMode::Copy { hevc: false }
        },
        audio: AudioMode::Copy,
        audio_pos: 0,
        burn_sub: None,
        burn_size: None,
        src_codec: None,
        src_ten_bit: false,
        src_hdr: false,
        src_dv5: false,
        ass: None,
        deinterlace: false,
        level: None,
        form: engine_ffmpeg::fmp4::Form::Plain,
    }
}

fn req_on(id: &str, user: &str, device: &str, input: &std::path::Path, heavy: bool) -> OpenRequest {
    OpenRequest {
        disc: None,
        device: device.into(),
        ..req(id, user, input, heavy)
    }
}

fn setup(secs: u32) -> Option<(tempfile::TempDir, std::path::PathBuf)> {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed, test skipped");
        return None;
    }
    let d = tempfile::tempdir().ok()?;
    let c = clip(d.path(), "a.mp4", secs, "aac");
    Some((d, c))
}

const SLEEPER: &str = "case \"$*\" in *framecrc*) echo '#tb 0: 1/1000'; echo '0, 1, 2, 3, 4, 5'; exit 0;; esac; echo \"$@\" > args.txt; sleep 300 & echo $! > child.pid; wait";

#[test]
fn session_ids_are_validated() {
    let Some((d, c)) = setup(4) else { return };
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    for bad in ["", "../x", "a/b", "a b", "a\nb", &"x".repeat(65)] {
        assert!(
            matches!(
                m.open(req(bad, "u", &c, false)),
                Err(EngineError::Invalid { .. })
            ),
            "{bad:?}"
        );
    }
    assert!(m.open(req("ok-Id_1", "u", &c, false)).is_ok());
}

#[test]
fn copy_segments_match_the_playlist() {
    let Some((d, c)) = setup(30) else { return };
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), limits());
    let info = m.open(req("s1", "u", &c, false)).expect("open");
    // keyframes every 2 s: boundaries 0, 6, 12, ...
    assert_eq!(info.plan.len(), 5);
    let mut lm = limits();
    lm.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), lm);
    m.open(req("s1", "u", &c, false)).expect("open");
    let init = m.segment("s1", "u", -1).expect("init");
    assert!(init.len > 100);
    for i in 0..5i64 {
        let f = m.segment("s1", "u", i).expect("segment");
        assert!(f.len > 0 && f.offset > 0, "segment {i}");
    }
    assert!(matches!(
        m.segment("s1", "u", 5),
        Err(EngineError::NotFound)
    ));
    assert_eq!(m.job_starts(), 1, "one long-lived job, no restart");
}

#[test]
fn far_seek_restarts_and_near_seek_does_not() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::ZERO; // the rate limit has its own tests
    let m = manager(d.path(), &ff, l);
    m.open(req("s2", "u", &c, false)).expect("open");
    // The fake never writes a segment, so every call times out and only the restart rule shows.
    let _ = m.segment("s2", "u", 0);
    assert_eq!(m.job_starts(), 1);
    let _ = m.segment("s2", "u", 3); // within 4 of the produced end: same job
    assert_eq!(m.job_starts(), 1);
    let _ = m.segment("s2", "u", 12); // far forward: restart
    assert_eq!(m.job_starts(), 2);
    let mut args = String::new();
    for _ in 0..100 {
        args =
            std::fs::read_to_string(m.session_path("s2", "u").join("args.txt")).unwrap_or_default();
        if args.contains("-segment_start_number 12") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(args.contains("-segment_start_number 12"), "{args}");
    assert!(args.contains("-ss "), "{args}");
    let _ = m.segment("s2", "u", 2); // backwards: restart
    assert_eq!(m.job_starts(), 3);
}

#[test]
fn limits_global_and_per_user_then_free() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open(req("a", "u1", &c, true)).expect("first heavy");
    let busy = |e: Result<_, EngineError>| matches!(e, Err(EngineError::Busy { .. }));
    assert!(
        busy(m.open(req("b", "u2", &c, true)).map(|_| ())),
        "global heavy limit"
    );
    assert!(
        busy(m.open(req_on("c", "u1", "d2", &c, true)).map(|_| ())),
        "per-user heavy limit (another device)"
    );
    // light sessions have their own pool of 2
    m.open(req_on("l1", "u3", "dl1", &c, false))
        .expect("light 1");
    m.open(req_on("l2", "u3", "dl2", &c, false))
        .expect("light 2");
    assert!(
        busy(m.open(req_on("l3", "u3", "dl3", &c, false)).map(|_| ())),
        "light limit"
    );
    assert!(m.kill_session("a", "u1"));
    m.open(req("b", "u2", &c, true))
        .expect("slot is free again");
    assert!(!m.kill_session("b", "someone-else"), "only the owner kills");
}

#[test]
fn segments_of_another_users_session_are_refused() {
    let Some((d, c)) = setup(10) else { return };
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    m.open(req("x", "u1", &c, false)).expect("open");
    assert!(matches!(
        m.segment("x", "u2", 0),
        Err(EngineError::NotFound)
    ));
}

#[test]
fn cleanup_keeps_the_window_and_the_sweep_removes_orphans() {
    let d = tempfile::tempdir().expect("tmp");
    let dir = d.path().join("s");
    std::fs::create_dir_all(&dir).expect("mkdir");
    for i in 0..30 {
        std::fs::write(dir.join(format!("{i}.m4s")), b"x").expect("write");
    }
    std::fs::write(dir.join("init.mp4"), b"x").expect("write");
    cleanup_behind(&dir, 20, 5);
    let left: Vec<u32> = (0..30)
        .filter(|i| dir.join(format!("{i}.m4s")).exists())
        .collect();
    assert_eq!(
        left.first(),
        Some(&15),
        "everything older than index-keep is gone: {left:?}"
    );
    assert_eq!(left.last(), Some(&29), "segments ahead stay");
    assert!(
        dir.join("init.mp4").exists(),
        "the init segment is never cleaned"
    );

    // startup sweep
    let cache = d.path().join("cache");
    std::fs::create_dir_all(cache.join("transcodes/ghost")).expect("mkdir");
    std::fs::write(cache.join("transcodes/ghost/1.m4s"), b"x").expect("write");
    let keep = d.path().join("outside.txt");
    std::fs::write(&keep, b"x").expect("write");
    let _m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    assert!(!cache.join("transcodes/ghost").exists());
    assert!(keep.exists());
}

#[test]
fn kill_session_removes_the_dir_and_the_process() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open(req("k", "u", &c, false)).expect("open");
    let _ = m.segment("k", "u", 0);
    let pid = m.job_pid("k", "u").expect("job");
    assert!(m.session_path("k", "u").exists());
    assert!(m.kill_session("k", "u"));
    assert!(!m.session_path("k", "u").exists());
    wait_dead(pid);
}

fn wait_dead(pid: u32) {
    let t = Instant::now();
    while pid_alive(pid) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(pid), "pid {pid} still alive");
}

#[test]
fn dropping_the_manager_kills_the_whole_process_group() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let (pid, child) = {
        let m = manager(d.path(), &ff, limits());
        m.open(OpenRequest {
            disc: None,
            video: VideoMode::None,
            ..req("g", "u", &c, false)
        })
        .expect("open");
        let _ = m.segment("g", "u", 0);
        let pid = m.job_pid("g", "u").expect("job");
        let child: u32 = std::fs::read_to_string(m.session_path("g", "u").join("child.pid"))
            .unwrap_or_default()
            .trim()
            .parse()
            .expect("child pid written");
        assert!(pid_alive(child));
        (pid, child)
    };
    wait_dead(pid);
    wait_dead(child);
}

#[test]
fn idle_job_is_killed_and_the_budget_guards_work() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.idle_kill = Duration::from_millis(50);
    let m = manager(d.path(), &ff, l);
    m.open(req("i", "u", &c, false)).expect("open");
    let _ = m.segment("i", "u", 0);
    assert_eq!(m.running_jobs(), 1);
    std::thread::sleep(Duration::from_millis(120));
    m.tick();
    assert_eq!(
        m.running_jobs(),
        0,
        "no request for the idle time kills the job"
    );

    // per-job disk budget
    let mut l = limits();
    l.max_job_bytes = 10;
    let m = manager(d.path(), &ff, l);
    m.open(req("big", "u", &c, false)).expect("open");
    let _ = m.segment("big", "u", 0);
    std::fs::write(m.session_path("big", "u").join("9.m4s"), vec![0u8; 100]).expect("write");
    m.tick();
    assert_eq!(m.running_jobs(), 0, "a job over its budget is killed");

    // global watermark: new sessions are busy
    let mut l = limits();
    l.min_free_bytes = u64::MAX;
    let m = manager(d.path(), &ff, l);
    assert!(matches!(
        m.open(req("w", "u", &c, false)),
        Err(EngineError::Busy { .. })
    ));
}

#[test]
fn failing_hw_job_falls_back_to_software_once() {
    let Some((d, c)) = setup(10) else { return };
    // exits at once when asked for the QSV encoder, otherwise runs
    let ff = fake_ffmpeg(
        d.path(),
        "echo \"$@\" > args.txt; case \"$*\" in *h264_qsv*) exit 1;; esac; sleep 300",
    );
    let hw = engine_ffmpeg::HwInfo {
        key: "k".into(),
        kind: "qsv".into(),
        device: Some("/dev/dri/renderD128".into()),
        ..engine_ffmpeg::HwInfo::none("k")
    };
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1500);
    let m = TranscodeManager::new(ff, "ffprobe".into(), d.path().join("cache"), hw, l);
    m.open(req("h", "u", &c, true)).expect("open");
    let _ = m.segment("h", "u", 0);
    let args =
        std::fs::read_to_string(m.session_path("h", "u").join("args.txt")).unwrap_or_default();
    assert!(args.contains("libx264"), "second start is software: {args}");
    assert_eq!(
        m.job_starts(),
        2,
        "one failed hardware start, one software start, no loop"
    );
}

#[test]
fn failing_gpu_decode_steps_down_to_software_decode_with_gpu_encode() {
    let Some((d, c)) = setup(10) else { return };
    // dies at once when asked to decode on the GPU, runs otherwise
    let ff = fake_ffmpeg(
        d.path(),
        "echo \"$@\" > args.txt; case \"$*\" in *-hwaccel*) exit 1;; esac; exec tail -f /dev/null",
    );
    let mut caps = engine_ffmpeg::report::Caps::default();
    caps.h264.dec = engine_ffmpeg::report::Support::Yes;
    let hw = engine_ffmpeg::HwInfo {
        key: "k".into(),
        kind: "vaapi".into(),
        device: Some("/dev/dri/renderD128".into()),
        caps,
        pipeline: true,
        report: None,
    };
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1500);
    let m = TranscodeManager::new(
        ff.clone(),
        "ffprobe".into(),
        d.path().join("cache"),
        hw.clone(),
        l.clone(),
    );
    let mut r = req("g", "u", &c, true);
    r.src_codec = Some("h264".into());
    m.open(r).expect("open");
    let _ = m.segment("g", "u", 0);
    let args =
        std::fs::read_to_string(m.session_path("g", "u").join("args.txt")).unwrap_or_default();
    assert!(
        args.contains("h264_vaapi") && !args.contains("-hwaccel"),
        "second start keeps the GPU encode, decodes in software: {args}"
    );
    assert_eq!(
        m.job_starts(),
        2,
        "one failed GPU decode start, one working start"
    );
    // A codec the report did not prove never asks the GPU to decode.
    let m2 = TranscodeManager::new(ff, "ffprobe".into(), d.path().join("cache2"), hw, l);
    let mut r2 = req("g2", "u2", &c, true);
    r2.src_codec = Some("av1".into());
    m2.open(r2).expect("open");
    let _ = m2.segment("g2", "u2", 0);
    let a2 =
        std::fs::read_to_string(m2.session_path("g2", "u2").join("args.txt")).unwrap_or_default();
    assert!(!a2.contains("-hwaccel"), "{a2}");
}

#[test]
fn hardware_detection_without_devices_finds_none_and_caches() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().expect("tmp");
    let dri = d.path().join("dri");
    std::fs::create_dir_all(&dri).expect("mkdir");
    let r = engine_ffmpeg::detect(
        std::path::Path::new("ffmpeg"),
        &dri,
        &d.path().join("cache"),
    );
    assert_eq!(r.kind, "none");
    let text = std::fs::read_to_string(d.path().join("cache/hwaccel.json")).expect("cached");
    assert!(text.contains("\"none\""));
}

#[test]
fn hostile_file_names_probe_as_plain_files() {
    let Some((d, c)) = setup(4) else { return };
    for name in ["-i http:..x.mkv", "concat:a|b.mkv"] {
        let p = d.path().join(name);
        std::fs::copy(&c, &p).expect("copy");
        let idx = engine_ffmpeg::keyframes::keyframe_index(
            std::path::Path::new("ffprobe"),
            &p,
            1,
            1,
            &d.path().join("kc"),
        )
        .expect("probe as a plain file");
        assert!(idx.duration > 3.0 && !idx.keyframes.is_empty(), "{name}");
    }
}

#[test]
fn parallel_opens_never_exceed_the_heavy_limit() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.heavy_global = 2;
    let m = manager(d.path(), &ff, l);
    let gate = std::sync::Arc::new(std::sync::Barrier::new(50));
    let handles: Vec<_> = (0..50)
        .map(|i| {
            let (m, c, gate) = (m.clone(), c.clone(), std::sync::Arc::clone(&gate));
            std::thread::spawn(move || {
                gate.wait();
                m.open(req(&format!("p{i}"), &format!("user{i}"), &c, true))
                    .map(|_| ())
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let ok = results.iter().filter(|r| r.is_ok()).count();
    let busy = results
        .iter()
        .filter(|r| matches!(r, Err(EngineError::Busy { retry_after }) if !retry_after.is_zero()))
        .count();
    assert_eq!(ok, 2, "{results:?}");
    assert_eq!(busy, 48, "{results:?}");
    assert_eq!(m.session_count(), 2);
}

fn is_busy(e: &EngineError) -> bool {
    matches!(e, EngineError::Busy { .. })
}

#[test]
fn quick_seek_restarts_wait_and_only_the_newest_gets_the_job() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::from_millis(400);
    let m = manager(d.path(), &ff, l);
    m.open(req("r1", "u", &c, false)).expect("open");
    let mut first = m.begin("r1", "u", 0).unwrap();
    assert!(m.poll(&mut first).unwrap().is_none());
    let mut jump = m.begin("r1", "u", 12).unwrap();
    assert!(m.poll(&mut jump).unwrap().is_none());
    assert_eq!(m.job_starts(), 2, "the first jump restarts at once");
    // Two more jumps right away: neither is refused, none starts anything yet.
    let mut older = m.begin("r1", "u", 2).unwrap();
    assert!(m.poll(&mut older).expect("not Busy").is_none());
    let mut newest = m.begin("r1", "u", 18).unwrap();
    assert!(m.poll(&mut newest).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 2, "still inside the gap");
    std::thread::sleep(Duration::from_millis(450));
    // The place the player left again must not take the job away from where it is now.
    assert!(is_busy(&m.poll(&mut older).expect_err("given up")));
    assert!(m.poll(&mut newest).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 3, "one restart, for the newest jump");
}

/// A player that jumped asks for two parts at once, and the later one may come first.
#[test]
fn after_quick_seeks_the_neighbour_before_the_newest_is_not_refused() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::from_millis(400);
    let m = manager(d.path(), &ff, l);
    m.open(req("n1", "u", &c, false)).expect("open");
    let mut first = m.begin("n1", "u", 0).unwrap();
    assert!(m.poll(&mut first).unwrap().is_none());
    let mut jump = m.begin("n1", "u", 18).unwrap();
    assert!(m.poll(&mut jump).unwrap().is_none());
    let mut later = m.begin("n1", "u", 13).unwrap();
    assert!(m.poll(&mut later).expect("not Busy").is_none());
    let mut newest = m.begin("n1", "u", 12).unwrap();
    assert!(m.poll(&mut newest).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 2, "still inside the gap");
    std::thread::sleep(Duration::from_millis(450));
    assert!(m.poll(&mut later).expect("13 is next to 12").is_none());
    assert!(m.poll(&mut newest).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 3, "one start for both");
}

#[test]
fn init_request_waits_for_a_resumed_job_instead_of_restarting_at_zero() {
    // Safari resuming mid-film asks for segment N and the init part at once; the init used to
    // restart the job at 0, the two restarted each other and the guard answered 429.
    let Some((d, c)) = setup(30) else { return };
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    m.open(req("i1", "u", &c, false)).expect("open");
    let (seg, init) = std::thread::scope(|sc| {
        let seg = sc.spawn(|| m.segment("i1", "u", 3));
        std::thread::sleep(Duration::from_millis(50));
        let init = sc.spawn(|| m.segment("i1", "u", -1));
        (seg.join().unwrap(), init.join().unwrap())
    });
    assert!(seg.expect("segment 3").len > 0);
    assert!(init.expect("init from the running job").len > 100);
    assert_eq!(m.job_starts(), 1, "the init part never restarts the job");
}

/// A resume used to start ffmpeg twice: hls.js asks for the init part alone first, which began at 0.
#[test]
fn a_player_that_says_where_it_begins_starts_ffmpeg_once_and_there() {
    let Some((d, c)) = setup(60) else { return };
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    let info = m.open_at(req("b1", "u", &c, false), 31.0).expect("open");
    let at = info.plan.index_at(31.0);
    assert!(info.plan.segments[at as usize].start <= 31.0);
    // Before anything is asked for.
    let from = Instant::now();
    while m.job_starts() == 0 && from.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(m.job_starts(), 1, "starts by itself");
    assert!(m.segment("b1", "u", -1).expect("init").len > 100);
    assert!(m.segment("b1", "u", i64::from(at)).expect("first").len > 0);
    assert_eq!(m.job_starts(), 1, "once");
    // Opened again (master, then main): the running one stays.
    m.open_at(req("b1", "u", &c, false), 31.0).expect("again");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(m.job_starts(), 1);
}

/// The same with a disk so slow that no part is there yet, and what happens without the place.
#[test]
fn without_a_place_the_init_part_starts_ffmpeg_at_zero_for_nothing() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open(req("n1", "u", &c, false)).expect("open");
    let _ = m.segment("n1", "u", -1);
    let _ = m.segment("n1", "u", 12);
    assert_eq!(m.job_starts(), 2);
    let m = manager(d.path(), &ff, limits());
    let info = m.open_at(req("n2", "u", &c, false), 72.5).expect("open");
    let _ = m.segment("n2", "u", -1);
    let _ = m.segment("n2", "u", i64::from(info.plan.index_at(72.5)));
    assert_eq!(m.job_starts(), 1);
}

/// A film from its beginning, on a disk so slow that nothing is written when part 0 is asked for.
#[test]
fn part_zero_does_not_restart_the_job_that_is_about_to_write_it() {
    let Some((d, c)) = setup(60) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open_at(req("z1", "u", &c, false), 0.0).expect("open");
    let from = Instant::now();
    while m.job_starts() == 0 && from.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = m.segment("z1", "u", 0);
    assert_eq!(m.job_starts(), 1);
}

/// Every start in mid-film ran a second ffmpeg first, only to ask where the seek lands.
#[test]
fn a_seek_looks_where_it_lands_only_in_files_without_an_index() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let looks = d.path().join("looks");
    let ff = fake_ffmpeg(
        d.path(),
        &format!(
            "case \"$*\" in *framecrc*) echo x >> '{}'; exit 0;; esac; sleep 300",
            looks.display()
        ),
    );
    for (name, times) in [("a.mp4", 0), ("a.mkv", 0), ("a.ts", 1)] {
        let c = clip(d.path(), name, 60, "aac");
        let _ = std::fs::remove_file(&looks);
        let m = manager(d.path(), &ff, limits());
        m.open(req("l1", "u", &c, false)).expect("open");
        let _ = m.segment("l1", "u", 5);
        assert_eq!(m.job_starts(), 1);
        let n = std::fs::read_to_string(&looks).map_or(0, |t| t.lines().count());
        assert_eq!(n, times, "{name}");
    }
}

/// The parts after a seek begin where the playlist says, without the look before.
#[test]
fn parts_after_a_seek_begin_where_the_playlist_says() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (name, gop) in [("a.mp4", 50), ("a.mkv", 50), ("b.mp4", 130), ("b.mkv", 24)] {
        let c = common::clip_gop(d.path(), name, 90, "aac", gop);
        let mut l = limits();
        l.wait_timeout = Duration::from_secs(20);
        l.restart_gap = Duration::ZERO;
        let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
        let info = m.open_at(req("p1", "u", &c, false), 40.0).expect("open");
        let at = info.plan.index_at(40.0);
        for i in [at, at + 1, 1, 2] {
            let f = m.segment("p1", "u", i64::from(i)).expect("segment");
            let out = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
                .args(["packet=pts_time", "-of", "csv=p=0"])
                .arg(&f.path)
                .output()
                .expect("ffprobe");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let first: f64 = text
                .lines()
                .next()
                .and_then(|l| l.trim_end_matches(',').parse().ok())
                .unwrap_or(-1.0);
            let want = info.plan.segments[i as usize].start;
            assert!(
                (first - want).abs() < 0.05,
                "{name} {i}: {first} for {want}"
            );
        }
        m.kill_session("p1", "u");
    }
}

/// The last piece may be nearly three seconds long. Nothing is cut in it any more, neither when it is
/// the only one nor after a jump into it: before, ffmpeg fell back to a cut every two seconds and
/// wrote the end of the film into a file no playlist names.
///
/// Measured in pictures, not on the clock: ffmpeg writes a converted picture later than the film has it
/// (B-frames; 7.1.4 of the image by up to 0.16 s, 9.1 by 0.08 s), the whole piece alike. The sound is FLAC:
/// AAC in the file begins before the picture, for which 7.1.4 shows the first picture twice, and that one
/// more would hide one missing at the end.
#[test]
fn the_last_piece_holds_the_film_to_its_end() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (pictures, heavy) in [(73_u32, true), (273, true), (273, false)] {
        let secs = f64::from(pictures) / 25.0;
        let c = d.path().join(format!("{pictures}-{heavy}.mkv"));
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg(format!("testsrc2=s=320x180:r=25:d={secs}"))
            .args(["-f", "lavfi", "-i"])
            .arg(format!("sine=d={secs}"))
            .args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ])
            .args(["-g", "50", "-c:a", "flac"])
            .arg(&c)
            .status()
            .expect("ffmpeg");
        assert!(made.success());
        assert_eq!(picture_times(&c).len(), pictures as usize, "the clip");
        // The real ffmpeg on a busy machine: the 0.4 s of `limits` are for the fake ones.
        let mut l = limits();
        l.wait_timeout = Duration::from_secs(20);
        let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
        let info = m
            .open_at(req("p1", "u", &c, heavy), secs - 0.2)
            .expect("open");
        let last = info.plan.segments.len() - 1;
        let start = info.plan.segments[last].start;
        let f = m.segment("p1", "u", last as i64).expect("last segment");
        let t = picture_times(&f.path);
        let (first, end) = (t[0], t[t.len() - 1]);
        let want = f64::from(pictures) - start * 25.0;
        let what = format!("{pictures} {heavy}: {} from {first} to {end}", t.len());
        assert!((t.len() as f64 - want).abs() < 0.01, "{what}, not {want}");
        assert!((end - first - (want - 1.0) / 25.0).abs() < 0.01, "{what}");
        // How late the picture may be at most: what was measured, and nothing on top.
        assert!((-0.01..0.17).contains(&(first - start)), "{what}");
        m.kill_session("p1", "u");
    }
}

/// A film converted from its middle on, with its sound as it is: the sound began at the keyframe before the
/// place, up to ten seconds early, and the player was ahead of the film by that much until its end.
#[test]
fn copied_sound_begins_with_the_converted_picture() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    for (name, gop) in [("a.mkv", 50), ("b.mkv", 250), ("b.mp4", 250)] {
        let c = common::clip_gop(d.path(), name, 70, "aac", gop);
        let mut l = limits();
        l.wait_timeout = Duration::from_secs(20);
        let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
        let mut r = req("p1", "u", &c, true);
        r.audio = AudioMode::Copy;
        let info = m.open_at(r, 58.5).expect("open");
        let at = info.plan.index_at(58.5);
        let start = info.plan.segments[at as usize].start;
        let f = m.segment("p1", "u", i64::from(at)).expect("segment");
        let (sound, picture) = (times(&f.path, "a:0"), times(&f.path, "v:0"));
        for (what, t) in [("sound", &sound), ("picture", &picture)] {
            assert!(
                (t[0] - start).abs() < 0.1,
                "{name} {what}: {} for {start}",
                t[0]
            );
        }
        m.kill_session("p1", "u");
    }
}

fn picture_times(f: &std::path::Path) -> Vec<f64> {
    times(f, "v:0")
}

/// When each packet of the stream is shown, in order.
fn times(f: &std::path::Path, stream: &str) -> Vec<f64> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", stream, "-show_entries"])
        .args(["packet=pts_time", "-of", "csv=p=0"])
        .arg(f)
        .output()
        .map(|o| o.stdout)
        .unwrap_or_default();
    let mut t: Vec<f64> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| l.trim_end_matches(',').parse().ok())
        .collect();
    t.sort_by(f64::total_cmp);
    assert!(!t.is_empty(), "no {stream} in {}", f.display());
    t
}

#[test]
fn a_place_is_found_in_the_plan() {
    let p = engine_ffmpeg::SegmentPlan::uniform(20.0, 6.0);
    let at: Vec<u32> = [-1.0, 0.0, 5.9, 6.0, 19.0, 99.0]
        .map(|t| p.index_at(t))
        .to_vec();
    assert_eq!(at, [0, 0, 0, 1, 3, 3]);
}

#[test]
fn restart_burst_is_capped_per_minute() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1);
    l.restart_gap = Duration::ZERO;
    let m = manager(d.path(), &ff, l);
    m.open(req("r2", "u", &c, false)).expect("open");
    let _ = m.segment("r2", "u", 0);
    let mut refused = 0;
    for i in 0..40 {
        let idx = if i % 2 == 0 { 12 } else { 2 };
        if let Err(e) = m.segment("r2", "u", idx)
            && is_busy(&e)
        {
            refused += 1;
        }
    }
    assert_eq!(m.job_starts(), 1 + 30, "30 restarts per minute, no more");
    // After the cap every second request wants the position the job already sits at.
    assert_eq!(refused, 5);
}

#[test]
fn a_second_jump_inside_the_restart_gap_waits_and_is_not_refused() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::from_millis(400);
    let m = manager(d.path(), &ff, l);
    m.open(OpenRequest {
        disc: None,
        video: VideoMode::None,
        ..req("g", "u", &c, false)
    })
    .expect("open");
    let mut w = m.begin("g", "u", 0).unwrap();
    assert!(m.poll(&mut w).unwrap().is_none());
    let mut w = m.begin("g", "u", 12).unwrap();
    assert!(m.poll(&mut w).unwrap().is_none());
    assert_eq!(m.job_starts(), 2, "the first jump restarts at once");
    // The player jumps again right away: no refusal, the job restarts when the gap is over.
    let mut w = m.begin("g", "u", 2).unwrap();
    assert!(m.poll(&mut w).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 2, "still inside the gap");
    std::thread::sleep(Duration::from_millis(450));
    assert!(m.poll(&mut w).expect("not Busy").is_none());
    assert_eq!(m.job_starts(), 3, "restarted once the gap was over");
}

#[test]
fn waiting_segment_requests_are_capped_per_session() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open(req("w", "u", &c, false)).expect("open");
    let (mut held, mut busy) = (Vec::new(), 0);
    for _ in 0..100 {
        match m.begin("w", "u", 0) {
            Ok(w) => held.push(w),
            Err(e) if is_busy(&e) => busy += 1,
            Err(e) => panic!("{e:?}"),
        }
    }
    assert_eq!((held.len(), busy), (8, 92));
    held.pop();
    assert!(
        m.begin("w", "u", 0).is_ok(),
        "a finished waiter frees its place"
    );
    assert!(matches!(
        m.begin("w", "other", 0),
        Err(EngineError::NotFound)
    ));
}

#[test]
fn waiting_segment_requests_are_capped_globally() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.light_global = 20;
    l.light_per_user = 20;
    let m = manager(d.path(), &ff, l);
    let mut held = Vec::new();
    for s in 0..10 {
        m.open(req(&format!("g{s}"), "u", &c, false)).expect("open");
        for _ in 0..8 {
            if let Ok(w) = m.begin(&format!("g{s}"), "u", 0) {
                held.push(w);
            }
        }
    }
    assert_eq!(held.len(), 64);
}

#[test]
fn poll_never_blocks() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), &ff, l);
    m.open(req("n", "u", &c, false)).expect("open");
    let mut w = m.begin("n", "u", 0).expect("begin");
    let t = Instant::now();
    for _ in 0..5 {
        assert!(matches!(m.poll(&mut w), Ok(None)));
    }
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
}

#[test]
fn a_tampered_hardware_cache_cannot_name_a_device() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().expect("tmp");
    let dri = d.path().join("dri");
    std::fs::create_dir_all(&dri).expect("mkdir");
    let cache = d.path().join("cache");
    let ff = std::path::Path::new("ffmpeg");
    let first = engine_ffmpeg::detect(ff, &dri, &cache);
    let evil = format!(
        "{{\"key\":{:?},\"kind\":\"vaapi\",\"device\":\"/etc/passwd\"}}",
        first.key
    );
    std::fs::write(cache.join("hwaccel.json"), evil).expect("write");
    let again = engine_ffmpeg::detect(ff, &dri, &cache);
    assert_eq!(again.device, None);
    assert_eq!(again.kind, "none");
}

#[test]
fn every_start_is_rate_limited_per_user_and_per_session() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1);
    l.light_global = 50;
    l.light_per_user = 50;
    l.session_starts_per_min = 3;
    l.user_starts_per_min = 5;
    let m = manager(d.path(), &ff, l);
    // stop/open cycles of one id: the 4th start of the session is refused
    let mut last = None;
    for _ in 0..4 {
        m.open(req("c", "u", &c, false)).expect("open");
        last = Some(m.segment("c", "u", 0));
        m.kill_session("c", "u");
    }
    assert!(is_busy(&last.unwrap().expect_err("session cap")));
    assert_eq!(m.job_starts(), 3);
    // other sessions of the same user share the user bucket (2 left)
    for id in ["d", "e", "f"] {
        m.open(req(id, "u", &c, false)).expect("open");
        let _ = m.segment(id, "u", 0);
    }
    assert_eq!(m.job_starts(), 5, "the user bucket holds 5 per minute");
    // another user is unaffected
    m.open(req("g", "v", &c, false)).expect("open");
    let _ = m.segment("g", "v", 0);
    assert_eq!(m.job_starts(), 6);
}

/// The start limits as shipped stop a loop, not a person: 25 jumps through one film and going
/// through 45 titles within a minute (a family on one account) all play.
#[test]
fn the_shipped_start_limits_leave_room_for_jumps_and_zapping() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let shipped = Limits::auto(false);
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1);
    l.restart_gap = Duration::ZERO;
    l.user_starts_per_min = shipped.user_starts_per_min;
    l.session_starts_per_min = shipped.session_starts_per_min;
    let m = manager(d.path(), &ff, l);
    m.open(req("jumps", "u", &c, false)).expect("open");
    for i in 0..25 {
        let r = m.segment("jumps", "u", if i % 2 == 0 { 12 } else { 2 });
        assert!(!r.is_err_and(|e| is_busy(&e)), "jump {i} refused");
    }
    m.kill_session("jumps", "u");
    for i in 0..45 {
        let id = format!("title{i}");
        m.open(req(&id, "v", &c, false)).expect("open");
        let r = m.segment(&id, "v", 0);
        assert!(!r.is_err_and(|e| is_busy(&e)), "title {i} refused");
        m.kill_session(&id, "v");
    }
}

#[test]
fn light_sessions_are_capped_per_user() {
    let Some((d, c)) = setup(10) else { return };
    let mut l = limits();
    l.light_global = 50;
    l.light_per_user = 2;
    let m = manager(d.path(), std::path::Path::new("/bin/true"), l);
    m.open(req_on("l1", "u", "d1", &c, false)).expect("1");
    m.open(req_on("l2", "u", "d2", &c, false)).expect("2");
    assert!(is_busy(
        &m.open(req_on("l3", "u", "d3", &c, false)).expect_err("3")
    ));
    m.open(req("l1", "w", &c, false)).expect("another user");
    assert_eq!(Limits::auto(false).light_per_user, 4);
}

/// Music over HLS counts for itself: it takes no place of a video, and videos take none of its.
#[test]
fn sound_sessions_have_their_own_limit() {
    let Some((d, c)) = setup(10) else { return };
    let mut l = limits();
    (l.light_global, l.light_per_user) = (1, 1);
    (l.sound_global, l.sound_per_user) = (3, 2);
    let m = manager(d.path(), std::path::Path::new("/bin/true"), l);
    let sound = |id: &str, user: &str| OpenRequest {
        video: VideoMode::None,
        ..req_on(id, user, id, &c, false)
    };
    m.open(sound("s1", "u")).expect("sound 1");
    m.open(sound("s2", "u")).expect("sound 2");
    assert!(is_busy(&m.open(sound("s3", "u")).expect_err("the person")));
    m.open(sound("s1", "w")).expect("another person");
    assert!(is_busy(&m.open(sound("s1", "x")).expect_err("the server")));
    m.open(req_on("v1", "u", "v1", &c, false)).expect("a copy");
    m.open(req_on("v2", "u", "v2", &c, true))
        .expect("a picture");
}

#[test]
fn session_ids_are_private_to_the_user() {
    let Some((d, c)) = setup(10) else { return };
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    m.open(req("same", "u1", &c, false)).expect("u1");
    // u2 can take the same id: it is their own session, not u1's
    m.open(req("same", "u2", &c, false)).expect("u2");
    assert_eq!(m.session_count(), 2);
    let (a, b) = (m.session_path("same", "u1"), m.session_path("same", "u2"));
    assert_ne!(a, b);
    assert!(a.is_dir() && b.is_dir());
    assert_eq!(
        a.parent().and_then(|p| p.file_name()).map(|n| n.len()),
        Some(16)
    );
    assert!(m.kill_session("same", "u1"));
    assert!(!a.exists() && b.exists(), "u1 cannot touch u2's session");
    assert!(matches!(
        m.segment("same", "u1", 0),
        Err(EngineError::NotFound)
    ));
}

#[test]
fn kill_user_ends_every_session_of_that_user_only() {
    let Some((d, c)) = setup(10) else { return };
    let mut l = limits();
    l.light_global = 10;
    let m = manager(d.path(), std::path::Path::new("/bin/true"), l);
    m.open(req("a", "u1", &c, false)).expect("a");
    m.open(req_on("b", "u1", "d2", &c, false)).expect("b");
    m.open(req("a", "u2", &c, false)).expect("a2");
    assert_eq!(m.kill_user("u1"), 2);
    assert_eq!(m.session_count(), 1);
}

#[test]
fn the_disk_budget_also_holds_on_the_segment_path() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.max_job_bytes = 10;
    let m = manager(d.path(), &ff, l);
    m.open(req("b", "u", &c, false)).expect("open");
    std::fs::write(m.session_path("b", "u").join("junk.bin"), vec![0u8; 100]).expect("write");
    let e = m.begin("b", "u", 0).err().expect("over budget");
    assert!(is_busy(&e), "{e:?}");
    assert_eq!(Limits::auto(false).max_job_bytes, 4 << 30);
}

#[cfg(target_os = "linux")]
#[test]
fn orphans_of_a_crash_are_killed_by_pidfile_but_strangers_are_not() {
    use std::process::Command;
    let d = tempfile::tempdir().expect("tmp");
    let ff = fake_ffmpeg(d.path(), "sleep 300");
    let root = d.path().join("cache/transcodes");
    let mk = |user: &str, id: &str| {
        let dir = engine_ffmpeg::manager::session_dir(&root, user, id);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    };
    // an orphan of ours: ffmpeg path and the session dir on its command line
    let dir = mk("u", "o");
    // A script written a moment ago can hit ETXTBSY while parallel tests fork: retry.
    let mut ours = (0..50)
        .find_map(|_| {
            let r = engine_ffmpeg::proc::spawn_group(Command::new(&ff).arg(&dir));
            if r.is_err() {
                std::thread::sleep(Duration::from_millis(20));
            }
            r.ok()
        })
        .expect("spawn");
    std::fs::write(dir.join("job.pid"), ours.id().to_string()).expect("pid");
    // an unrelated process whose pid is in a pidfile (pid reuse): must survive
    let dir2 = mk("u", "p");
    let mut other =
        engine_ffmpeg::proc::spawn_group(Command::new("sleep").arg("300")).expect("spawn");
    std::fs::write(dir2.join("job.pid"), other.id().to_string()).expect("pid");
    let _m = manager(d.path(), &ff, limits());
    let t = Instant::now();
    while ours.try_wait().ok().flatten().is_none() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ours.try_wait().ok().flatten().is_some(), "orphan killed");
    assert!(other.try_wait().ok().flatten().is_none(), "stranger alive");
    assert!(!dir.exists() && !dir2.exists(), "swept afterwards");
    let _ = other.kill();
    let _ = other.wait();
}

#[test]
fn kill_device_ends_only_that_devices_sessions() {
    let Some((d, c)) = setup(10) else { return };
    let mut l = limits();
    l.light_global = 10;
    let m = manager(d.path(), std::path::Path::new("/bin/true"), l);
    m.open(req("phone", "u", &c, false)).expect("phone");
    let mut tv = req("tv", "u", &c, false);
    tv.device = "d2".into();
    m.open(tv).expect("tv");
    assert_eq!(m.kill_device("u", "d1"), 1);
    assert!(!m.session_path("phone", "u").exists());
    assert!(m.session_path("tv", "u").is_dir(), "the TV keeps playing");
    assert_eq!(m.session_count(), 1);
}

#[test]
fn a_failed_session_keeps_ffmpeg_stderr_and_releases_its_heavy_slot() {
    let Some((d, c)) = setup(10) else { return };
    // fails at once with a message, whatever it is asked
    let ff = fake_ffmpeg(
        d.path(),
        "case \"$*\" in *framecrc*) echo '#tb 0: 1/1000'; echo '0, 1, 2, 3, 4, 5'; exit 0;; esac; echo 'device busy' >&2; exit 1",
    );
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1500);
    let m = manager(d.path(), &ff, l);
    m.open(req("f", "u1", &c, true)).expect("open");
    let busy = |e: Result<_, EngineError>| matches!(e, Err(EngineError::Busy { .. }));
    assert!(
        busy(m.open(req("g", "u2", &c, true)).map(|_| ())),
        "the slot is held while the session lives"
    );
    let mut failed = false;
    for _ in 0..20 {
        if m.segment("f", "u1", 0).is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed, "the segment request ends in an error");
    let err =
        std::fs::read_to_string(m.session_path("f", "u1").join("ffmpeg.err")).unwrap_or_default();
    assert!(err.contains("device busy"), "stderr kept: {err:?}");
    m.open(req("g", "u2", &c, true))
        .expect("a failed session no longer holds the heavy slot");
}

#[test]
fn same_device_restart_replaces_the_old_job_without_busy() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    m.open(req("old", "u1", &c, true)).expect("first");
    let _ = m.segment("old", "u1", 0);
    assert_eq!(m.running_jobs(), 1);
    // The tab was closed; the same device starts again under a new play session id.
    m.advance_clock(Duration::from_secs(6));
    m.open(req("new", "u1", &c, true))
        .expect("same device replaces, no Busy");
    assert_eq!(m.running_jobs(), 0, "the old encode is gone");
    assert!(!m.kill_session("old", "u1"), "old session removed");
    assert!(m.kill_session("new", "u1"));
}

/// 4 Mbit/s chosen, then 8: the player opens a new session and never signs the old one off, which was
/// fetched from a moment ago.
#[test]
fn another_quality_of_the_same_film_takes_the_place_at_once() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.heavy_global = 4;
    let m = manager(d.path(), &ff, l);
    m.open(req_on("four", "u1", "d1", &c, true)).expect("first");
    let _ = m.segment("four", "u1", 0);
    m.open(req_on("eight", "u1", "d1", &c, true))
        .expect("the second choice starts");
    assert!(!m.kill_session("four", "u1"), "the first one is gone");
    // A late request of the first one opens nothing and ends nothing.
    assert!(matches!(
        m.reopen(req_on("four", "u1", "d1", &c, true), None),
        Err(EngineError::Busy { .. })
    ));
    // Another device of the person, and another film on this device, do not take it either.
    let other = clip(d.path(), "b.mp4", 10, "aac");
    for r in [
        req_on("tv", "u1", "d2", &c, true),
        req_on("next", "u1", "d1", &other, true),
    ] {
        assert!(matches!(m.open(r), Err(EngineError::Busy { .. })));
    }
    assert!(m.kill_session("eight", "u1"), "it kept its place");
}

/// One master with several qualities: looking at the playlist of another one ends nothing, its first part switches, and
/// the part before it is not served from the wrong quality.
#[test]
fn another_level_of_the_same_play_switches_with_its_first_part() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    let at = |kbps: u32| OpenRequest {
        level: Some(kbps),
        form: engine_ffmpeg::fmp4::Form::Plain,
        video: VideoMode::H264 {
            max_bitrate: kbps * 1000,
            max_height: None,
        },
        ..req("abr", "u", &c, true)
    };
    let plan = m.open(at(8000)).expect("open").plan;
    let mut w = m.begin_level("abr", "u", 2, Some(8000)).expect("begin");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    let pid = m.job_pid("abr", "u").expect("job");
    let other = m.open(at(4000)).expect("the other playlist").plan;
    assert_eq!(plan.len(), other.len(), "the same cuts");
    assert_eq!(m.job_pid("abr", "u"), Some(pid), "nothing changed yet");
    // The same film as it is: another kind of session, looked at the same way.
    let copy = OpenRequest {
        level: Some(0),
        form: engine_ffmpeg::fmp4::Form::Plain,
        ..req("abr", "u", &c, false)
    };
    m.open(copy).expect("the playlist of the original");
    assert_eq!(m.job_pid("abr", "u"), Some(pid), "nothing changed yet");
    drop(w);
    assert!(matches!(
        m.begin_level("abr", "u", 4, Some(4000)),
        Err(EngineError::NotFound)
    ));
    m.reopen(at(4000), None).expect("switch");
    wait_dead(pid);
    let mut w = m.begin_level("abr", "u", 4, Some(4000)).expect("begin");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    assert!(m.job_pid("abr", "u").is_some_and(|p| p != pid));
}

/// The init part and the first part of the new quality are asked for at the same moment: both find the old one, both open the
/// new one, and neither may take the other's folder or place away.
#[test]
fn two_requests_for_another_level_at_once_share_one_session() {
    let Some((d, c)) = setup(60) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    let at = |kbps: u32| OpenRequest {
        level: Some(kbps),
        form: engine_ffmpeg::fmp4::Form::Plain,
        video: VideoMode::H264 {
            max_bitrate: kbps * 1000,
            max_height: None,
        },
        ..req("abr", "u", &c, true)
    };
    m.open(at(8000)).expect("open");
    for round in 0..6u32 {
        let kbps = if round % 2 == 0 { 4000 } else { 8000 };
        let mut last = m.begin("abr", "u", 6).expect("the old quality runs");
        assert!(matches!(m.poll(&mut last), Ok(None)));
        drop(last);
        let gate = std::sync::Barrier::new(4);
        std::thread::scope(|t| {
            for n in [-1i64, 6, -1, 7] {
                let (m, gate) = (&m, &gate);
                t.spawn(move || {
                    gate.wait();
                    m.reopen(at(kbps), Some(0.0)).expect("opens or joins");
                    let mut w = m
                        .begin_level("abr", "u", n, Some(kbps))
                        .expect("the new quality is there");
                    assert!(matches!(m.poll(&mut w), Ok(None)));
                });
            }
        });
        assert!(
            m.session_path("abr", "u").is_dir(),
            "the folder is still there in round {round}"
        );
        assert_eq!(m.running_jobs(), 1);
    }
}

/// The init part of the new quality is asked for first and names no place: ffmpeg starts where the player is, not where the
/// film began.
#[test]
fn the_init_part_of_another_level_starts_where_the_player_is() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    let at = |kbps: u32| OpenRequest {
        level: Some(kbps),
        form: engine_ffmpeg::fmp4::Form::Plain,
        video: VideoMode::H264 {
            max_bitrate: kbps * 1000,
            max_height: None,
        },
        ..req("abr", "u", &c, true)
    };
    m.open_at(at(8000), 0.0).expect("open");
    let mut w = m.begin("abr", "u", 30).expect("later in the film");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    drop(w);
    m.reopen(at(4000), Some(0.0)).expect("switch");
    let mut w = m.begin_level("abr", "u", -1, Some(4000)).expect("init");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    let first = m.job_pid("abr", "u").expect("job");
    let mut w = m.begin_level("abr", "u", 31, Some(4000)).expect("part");
    let _ = m.poll(&mut w);
    assert_eq!(m.job_pid("abr", "u"), Some(first), "one start is enough");
}

/// Two places a person, two in all, one taken by somebody else: another quality of the own film still gets in.
#[test]
fn another_quality_gets_in_when_the_whole_server_is_full() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    (l.heavy_global, l.heavy_per_user) = (2, 2);
    let m = manager(d.path(), &ff, l);
    m.open(req_on("other", "u2", "d9", &c, true)).expect("else");
    m.open(req_on("four", "u1", "d1", &c, true)).expect("first");
    let _ = m.segment("four", "u1", 0);
    m.open(req_on("eight", "u1", "d1", &c, true))
        .expect("the second choice starts");
    assert!(!m.kill_session("four", "u1"));
    assert!(m.kill_session("other", "u2"), "somebody else keeps theirs");
}

/// Far ahead of the player ffmpeg rests, well ahead it works in short turns, and it goes on at once for a player that
/// catches up.
#[cfg(target_os = "linux")]
#[test]
fn an_encode_that_is_ahead_is_slowed_down() {
    let Some((d, c)) = setup(120) else { return };
    // Writes 14 parts, more once `more` is there.
    let ff = fake_ffmpeg(
        d.path(),
        &format!(
            "case \"$*\" in *framecrc*) exit 0;; esac; n=0; while [ $n -lt 14 ]; do echo x > $n.m4s; n=$((n+1)); done; while ! [ -f '{0}/more' ]; do sleep 0.05; done; while [ $n -lt 30 ]; do echo x > $n.m4s; n=$((n+1)); done; sleep 300",
            d.path().display()
        ),
    );
    let mut l = limits();
    l.encode_ahead = 15;
    let m = manager(d.path(), &ff, l);
    m.open(req("pace", "u", &c, true)).expect("open");
    let mut w = m.begin("pace", "u", 0).expect("begin");
    assert!(m.poll(&mut w).is_ok());
    let pid = m.job_pid("pace", "u").expect("job");
    let halted = || {
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        s.rsplit(')')
            .next()
            .is_some_and(|r| r.trim_start().starts_with('T'))
    };
    let wait = |name: &str| {
        let t = Instant::now();
        while !m.session_path("pace", "u").join(name).is_file() {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "{name} was not written"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let bar = || {
        (0..10)
            .filter(|b| {
                m.pace(*b);
                std::thread::sleep(Duration::from_millis(30));
                halted()
            })
            .count()
    };
    wait("13.m4s");
    let some = bar();
    assert!(
        (3..=8).contains(&some),
        "13 parts ahead: short turns, rested {some} of 10"
    );
    std::fs::write(d.path().join("more"), "").expect("more");
    let t = Instant::now();
    while !m.session_path("pace", "u").join("29.m4s").is_file() {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "it still gets its turns"
        );
        bar();
    }
    assert_eq!(bar(), 10, "far ahead: it rests");
    drop(w);
    let _w = m.begin("pace", "u", 25).expect("the player catches up");
    assert_eq!(bar(), 0, "close behind it: it works all the time");
    assert!(m.kill_session("pace", "u"));
    wait_dead(pid);
}

/// Paused, a conversion makes two more parts and then rests, and goes on with the film or with the next part asked for.
#[cfg(target_os = "linux")]
#[test]
fn a_paused_film_lets_the_card_rest() {
    let Some((d, c)) = setup(60) else { return };
    let ff = fake_ffmpeg(
        d.path(),
        "case \"$*\" in *framecrc*) exit 0;; esac; for n in 0 1 2 3; do echo x > $n.m4s; done; sleep 300",
    );
    let m = manager(d.path(), &ff, limits());
    m.open(req("p", "u", &c, true)).expect("open");
    let mut w = m.begin("p", "u", 0).expect("begin");
    assert!(m.poll(&mut w).is_ok());
    let pid = m.job_pid("p", "u").expect("job");
    let t = Instant::now();
    while !m.session_path("p", "u").join("3.m4s").is_file() {
        assert!(t.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(20));
    }
    let halted = || {
        m.pace(0);
        m.tick();
        std::thread::sleep(Duration::from_millis(50));
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        s.rsplit(')')
            .next()
            .is_some_and(|r| r.trim_start().starts_with('T'))
    };
    assert!(!halted());
    m.set_paused("p", "somebody else", true);
    assert!(!halted(), "only its own player says so");
    m.set_paused("p", "u", true);
    assert!(halted());
    m.set_paused("p", "u", false);
    assert!(!halted());
    m.set_paused("p", "u", true);
    let _near = m.begin("p", "u", 2).expect("begin");
    assert!(!halted(), "a jump while it stands needs new parts");
}

/// A film that begins beside one that fills its store gets the card for its first part; the other one rests only
/// when it has enough, and goes on as soon as that part is there.
#[cfg(target_os = "linux")]
#[test]
fn a_film_that_begins_goes_first() {
    let Some((d, c)) = setup(120) else { return };
    // `one` writes 9 parts, `two` its first two once `go` is there.
    let ff = fake_ffmpeg(
        d.path(),
        &format!(
            "case \"$*\" in *framecrc*) exit 0;; esac; case \"$PWD\" in *two*) while ! [ -f '{0}/go' ]; do sleep 0.02; done; echo x > 0.m4s; echo x > 1.m4s;; *) n=0; while [ $n -lt 9 ]; do echo x > $n.m4s; n=$((n+1)); done;; esac; sleep 300",
            d.path().display()
        ),
    );
    let mut l = limits();
    (l.heavy_global, l.heavy_per_user, l.encode_ahead) = (2, 2, 24);
    let m = manager(d.path(), &ff, l);
    let begin = |id: &str, at: i64| {
        let mut w = m.begin(id, "u", at).expect("begin");
        assert!(m.poll(&mut w).is_ok());
        w
    };
    let halted = |id: &str| {
        let pid = m.job_pid(id, "u").expect("job");
        std::thread::sleep(Duration::from_millis(50));
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        s.rsplit(')')
            .next()
            .is_some_and(|r| r.trim_start().starts_with('T'))
    };
    let wait = |id: &str, name: &str| {
        let t = Instant::now();
        while !m.session_path(id, "u").join(name).is_file() {
            assert!(t.elapsed() < Duration::from_secs(10), "{id}: no {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    m.open(req_on("one", "u", "d1", &c, true)).expect("open");
    let _one = begin("one", 0);
    wait("one", "8.m4s");
    m.pace(0);
    assert!(!halted("one"), "alone it works all the time");
    m.open(req_on("two", "u", "d2", &c, true)).expect("open");
    let _two = begin("two", 0);
    m.pace(1);
    assert!(halted("one"), "it has enough and lets the new one go first");
    assert!(!halted("two"));
    // Its player is close behind it: now it needs the card itself.
    let _near = m.begin("one", "u", 5).expect("begin");
    m.pace(2);
    assert!(!halted("one"), "without enough it goes on");
    let _back = m.begin("one", "u", 1).expect("begin");
    m.pace(3);
    assert!(halted("one"));
    std::fs::write(d.path().join("go"), "").expect("go");
    wait("two", "1.m4s");
    m.pace(4);
    assert!(!halted("one"), "the first part is there, both work");
}

#[test]
fn a_second_device_does_not_replace_and_hits_the_limit() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.heavy_global = 4;
    let m = manager(d.path(), &ff, l);
    m.open(req_on("a", "u1", "d1", &c, true)).expect("d1");
    assert!(matches!(
        m.open(req_on("b", "u1", "d2", &c, true)),
        Err(EngineError::Busy { .. })
    ));
    assert!(m.kill_session("a", "u1"), "d1 kept its session");
    m.open(req_on("b", "u2", "d1", &c, true))
        .expect("another user's same device id is not touched");
}

#[test]
fn idle_job_stops_after_the_window_and_a_ping_keeps_it() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.idle_kill = Duration::from_secs(30);
    let m = manager(d.path(), &ff, l);
    m.open(req_on("p", "u1", "d1", &c, true)).expect("open");
    let _ = m.segment("p", "u1", 0);
    assert_eq!(m.running_jobs(), 1);
    m.advance_clock(Duration::from_secs(20));
    assert!(m.ping("p", "u1"));
    assert!(!m.ping("p", "u2"), "only the owner pings");
    m.advance_clock(Duration::from_secs(20));
    m.tick();
    assert_eq!(m.running_jobs(), 1, "the ping moved the window");
    // Abandoned: a user on another device is not blocked once the window is over.
    m.advance_clock(Duration::from_secs(31));
    m.open(req_on("q", "u1", "d2", &c, true))
        .expect("idle session no longer holds the slot");
    m.tick();
    assert_eq!(m.running_jobs(), 0, "the idle job was stopped");
}

#[test]
fn a_copy_on_a_cold_index_plans_from_the_real_keyframes() {
    if !have_ffmpeg() {
        return;
    }
    // A copy cuts at the file's own keyframes, so its playlist must list those durations even on
    // the very first open: equal 6 s entries over 4-8 s segments left Safari's clock standing
    // still at 0 with a full buffer.
    let d = tempfile::tempdir().unwrap();
    let c = clip(d.path(), "long.mp4", 200, "aac");
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    let cache = d.path().join("cache");
    assert!(engine_ffmpeg::keyframes::cached_index(&c, 1, 1, &cache).is_none());
    let a = m.open(req("s1", "u1", &c, false)).unwrap();
    let idx =
        engine_ffmpeg::keyframes::cached_index(&c, 1, 1, &cache).expect("index built on open");
    let exact = engine_ffmpeg::SegmentPlan::from_keyframes(&idx, 6.0);
    assert_eq!(a.plan.len(), exact.len());
    for (x, y) in a.plan.segments.iter().zip(&exact.segments) {
        assert!((x.start - y.start).abs() < 1e-6);
        // keyframes sit on multiples of 2 s in this clip
        assert!((x.start / 2.0 - (x.start / 2.0).round()).abs() < 0.05);
    }
}

#[test]
fn a_sparse_keyframe_file_still_waits_for_its_exact_index() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    // A keyframe every 10 s: equal 6 s segments would skip cuts, so the plan must be exact.
    let c = common::clip_gop(d.path(), "sparse.mp4", 200, "aac", 250);
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    let a = m.open(req("s1", "u1", &c, false)).unwrap();
    assert!(engine_ffmpeg::keyframes::cached_index(&c, 1, 1, &d.path().join("cache")).is_some());
    for s in &a.plan.segments {
        assert!(
            (s.start / 10.0 - (s.start / 10.0).round()).abs() < 0.05,
            "{}",
            s.start
        );
    }
}

#[test]
fn an_encode_plans_from_the_header_duration_without_any_scan() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = clip(d.path(), "enc.mp4", 200, "aac");
    let m = manager(d.path(), std::path::Path::new("/bin/true"), limits());
    let a = m.open(req("s1", "u1", &c, true)).unwrap();
    // 200 s in pieces of `ENCODE_SEGMENT_SECS` (2 s).
    assert_eq!(a.plan.len(), 100);
    assert!(engine_ffmpeg::keyframes::cached_index(&c, 1, 1, &d.path().join("cache")).is_none());
}

/// G8 numbers on real media: `G8_FILES=/a.mkv:/b.mkv cargo test -p engine-ffmpeg --test manager
/// g8_lab_numbers -- --ignored --nocapture`. Cold page cache for every run.
#[test]
#[ignore = "lab media only"]
fn g8_lab_numbers() {
    let Ok(files) = std::env::var("G8_FILES") else {
        return;
    };
    let evict = |f: &str| {
        let _ = std::process::Command::new("python3")
            .args(["-c", "import os,sys\nfd=os.open(sys.argv[1],os.O_RDONLY)\nos.posix_fadvise(fd,0,0,os.POSIX_FADV_DONTNEED)", f])
            .status();
    };
    for f in files.split(':') {
        let path = std::path::Path::new(f);
        for run in 0..3 {
            // before: the playlist waited for the whole scan (the old open)
            let d = tempfile::tempdir().unwrap();
            evict(f);
            let t = Instant::now();
            let idx = engine_ffmpeg::keyframes::keyframe_index(
                std::path::Path::new("ffprobe"),
                path,
                1,
                1,
                &d.path().join("cache"),
            )
            .unwrap();
            let before = t.elapsed();
            // after: open answers from the header duration, the scan runs behind it
            let d = tempfile::tempdir().unwrap();
            evict(f);
            let m = manager(d.path(), std::path::Path::new("ffmpeg"), limits());
            let t = Instant::now();
            let a = m.open(req("g8", "u1", path, false)).unwrap();
            let open = t.elapsed();
            let seg = m.segment("g8", "u1", 0).map(|_| t.elapsed());
            println!(
                "G8 {f} run{run}: before playlist {:.0} ms ({} keyframes) | after playlist {:.0} ms, first remux segment {:?} ms, segments {} vs {}",
                before.as_secs_f64() * 1e3,
                idx.keyframes.len(),
                open.as_secs_f64() * 1e3,
                seg.map(|d| (d.as_secs_f64() * 1e3).round()),
                a.plan.len(),
                engine_ffmpeg::SegmentPlan::from_keyframes(&idx, 6.0).len(),
            );
        }
    }
}

fn report_hw(tonemap: Option<&str>, low_power: bool, vendor: &str) -> engine_ffmpeg::HwInfo {
    use engine_ffmpeg::report::{Caps, DeviceReport, HwReport, Method, Support};
    let mut caps = Caps::default();
    caps.h264.enc = Support::Yes;
    let d = DeviceReport {
        node: Some("/dev/dri/renderD128".into()),
        name: None,
        vendor: vendor.into(),
        driver: None,
        method: Some(Method::Vaapi),
        caps,
        tonemap: tonemap.map(str::to_owned),
        low_power,
        pipeline: false,
        overlay: false,
        deinterlace: false,
        device_gid: None,
        errors: Vec::new(),
    };
    engine_ffmpeg::HwInfo::from_report(
        "k",
        HwReport {
            devices: vec![d],
            ffmpeg_version: "t".into(),
            kernel: "t".into(),
            probed_at: 0,
            hint: None,
        },
    )
}

const FILTERS: &str = "case \"$*\" in *-filters*) echo ' .. tonemapx V->V x'; exit 0;; esac;";

#[test]
fn failing_gpu_tone_mapping_steps_down_to_the_cpu_filter_once() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(
        d.path(),
        &format!(
            "{FILTERS} echo \"$@\" > args.txt; case \"$*\" in *tonemap_vaapi*) exit 1;; esac; exec tail -f /dev/null"
        ),
    );
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1500);
    let m = TranscodeManager::new(
        ff,
        "ffprobe".into(),
        d.path().join("cache"),
        report_hw(Some("tonemap_vaapi"), false, "intel"),
        l,
    );
    let mut r = req("t", "u", &c, true);
    r.src_hdr = true;
    m.open(r).expect("open");
    let _ = m.segment("t", "u", 0);
    let args =
        std::fs::read_to_string(m.session_path("t", "u").join("args.txt")).unwrap_or_default();
    assert!(
        args.contains("tonemapx=")
            && args.contains("h264_vaapi")
            && !args.contains("tonemap_vaapi"),
        "{args}"
    );
    assert_eq!(
        m.job_starts(),
        2,
        "one failed GPU tone-mapping start, one CPU tone-mapping start"
    );
}

#[test]
fn failing_low_power_encode_steps_down_to_the_normal_encoder_once() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(
        d.path(),
        &format!(
            "{FILTERS} echo \"$@\" > args.txt; case \"$*\" in *-low_power*) exit 1;; esac; exec tail -f /dev/null"
        ),
    );
    let mut l = limits();
    l.wait_timeout = Duration::from_millis(1500);
    let m = TranscodeManager::new(
        ff,
        "ffprobe".into(),
        d.path().join("cache"),
        report_hw(None, true, "intel"),
        l,
    );
    m.open(req("p", "u", &c, true)).expect("open");
    let _ = m.segment("p", "u", 0);
    let args =
        std::fs::read_to_string(m.session_path("p", "u").join("args.txt")).unwrap_or_default();
    assert!(
        args.contains("h264_vaapi") && !args.contains("low_power"),
        "{args}"
    );
    assert_eq!(m.job_starts(), 2);
    // An AMD device never gets the flag.
    let m2 = TranscodeManager::new(
        d.path().join("fake-ffmpeg.sh"),
        "ffprobe".into(),
        d.path().join("cache2"),
        report_hw(None, true, "amd"),
        limits(),
    );
    m2.open(req("q", "u2", &c, true)).expect("open");
    let _ = m2.segment("q", "u2", 0);
    let a2 =
        std::fs::read_to_string(m2.session_path("q", "u2").join("args.txt")).unwrap_or_default();
    assert!(!a2.contains("low_power"), "{a2}");
}

#[test]
fn a_third_start_gets_busy_and_the_running_streams_keep_going() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.heavy_global = 2;
    l.heavy_per_user = 3;
    let m = manager(d.path(), &ff, l);
    // Same user AND same device id, like the NAS run that lost both streams.
    m.open(req("a", "u1", &c, true)).expect("first");
    let _ = m.segment("a", "u1", 0);
    m.open(req("b", "u1", &c, true)).expect("second");
    let _ = m.segment("b", "u1", 0);
    assert_eq!(m.running_jobs(), 2);
    // Another quality: the very same one would live on the parts of the first.
    let other = || OpenRequest {
        video: VideoMode::H264 {
            max_bitrate: 1_000_000,
            max_height: None,
        },
        ..req("c", "u1", &c, true)
    };
    let third = m.open(other());
    assert!(
        matches!(third, Err(EngineError::Busy { .. })),
        "third is busy"
    );
    assert_eq!(m.running_jobs(), 2, "both running jobs survive");
    assert!(m.session_path("a", "u1").exists());
    assert!(m.session_path("b", "u1").exists());
    // Once the streams went quiet, a new start replaces them again.
    m.advance_clock(Duration::from_secs(6));
    m.open(other()).expect("quiet sessions are replaced");
}

/// Keyframes at 10.416667 s (250 frames at 24 fps) are listed in the plan with six decimals; the
/// cut handed to ffmpeg used to be rounded UP to 10.417, past the keyframe, so segment 0 never
/// ended ("ffmpeg stopped before the segment", soak A5).
#[test]
fn a_cut_between_two_milliseconds_still_ends_the_segment() {
    if !have_ffmpeg() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = d.path().join("k.mp4");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=20:size=160x90:rate=24")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=20",
        ])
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
            "keyint=250:min-keyint=250:scenecut=0",
            "-c:a",
            "aac",
        ])
        .arg(&c)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "clip generation failed");
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    let info = m.open(req("k1", "u", &c, false)).expect("open");
    assert_eq!(info.plan.len(), 2, "{:?}", info.plan);
    m.segment("k1", "u", 0).expect("segment 0");
    m.segment("k1", "u", 1).expect("segment 1");
}

/// `heavy_active` (polled by the keyframes-pause thread) and a seek restart (job lock, then the
/// sessions lock for the limit check) used to take the two locks in opposite order.
#[test]
fn polling_heavy_active_while_seeking_does_not_deadlock() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.far_seek = 1;
    l.restart_gap = Duration::ZERO;
    l.restart_burst = usize::MAX;
    l.wait_timeout = Duration::from_millis(30);
    let m = std::sync::Arc::new(manager(d.path(), &ff, l));
    m.open(req("dl", "u", &c, true)).expect("open");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let poller = {
        let (m, stop) = (std::sync::Arc::clone(&m), std::sync::Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = m.heavy_active();
                let _ = m.running_jobs();
                let _ = m.active_jobs();
            }
        })
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let seeker = {
        let m = std::sync::Arc::clone(&m);
        std::thread::spawn(move || {
            for i in 0..60 {
                let _ = m.segment("dl", "u", if i % 2 == 0 { 0 } else { 15 });
            }
            let _ = tx.send(());
        })
    };
    let done = rx.recv_timeout(Duration::from_secs(30)).is_ok();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(done, "seek restarts and heavy_active deadlocked");
    let _ = seeker.join();
    let _ = poller.join();
}

/// A scan that is paused (somebody plays) must not keep its probe slot: a play start of a copy
/// session needs one, and used to wait for the encodes to end (Open hung).
#[test]
fn a_paused_scan_gives_its_probe_slot_back_to_a_play_start() {
    let Some((d, c)) = setup(10) else { return };
    let c2 = clip(d.path(), "b.mp4", 10, "aac");
    let probe = d.path().join("fake-ffprobe.sh");
    std::fs::write(
        &probe,
        "#!/bin/sh\ncase \"$*\" in *b.mp4*) exit 1;; esac\nsleep 120\n",
    )
    .expect("write");
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755));
    }
    let mut l = limits();
    l.probe_slots = 1;
    l.index_wait = Duration::from_millis(200);
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        probe,
        d.path().join("cache"),
        engine_ffmpeg::HwInfo::none("test"),
        l,
    );
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pause = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    m.warm_index(&c, 1, 1, Some(std::sync::Arc::clone(&stop)), Some(pause));
    // Before the fix every attempt answers Busy: the paused scan keeps the only slot.
    let t = Instant::now();
    let mut got = None;
    while t.elapsed() < Duration::from_secs(10) {
        match m.open(req("w", "u", &c2, false)) {
            Err(EngineError::Busy { .. }) => {}
            other => {
                got = Some(other.map(|_| ()));
                break;
            }
        }
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(got.is_some(), "the open never got a probe slot");
}

const FAKE_INDEX: &str =
    "printf 'packet,0.000000,K__\\npacket,2.000000,K__\\nformat,10.0\\n'; exit 0";

fn fake_probe(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let p = dir.join("fake-ffprobe.sh");
    script(&p, body);
    p
}

fn manager_with_probe(
    dir: &std::path::Path,
    probe: &std::path::Path,
    l: Limits,
) -> TranscodeManager {
    TranscodeManager::new(
        "ffmpeg".into(),
        probe.to_path_buf(),
        dir.join("cache"),
        engine_ffmpeg::HwInfo::none("test"),
        l,
    )
}

/// The night job scans the very file a person then starts, and that scan stands still (paused
/// while somebody plays, or slow under night IO). The play start must not wait on it: the
/// background scan yields and the start scans itself. Before the fix the open waited
/// `index_wait` on the paused scan and answered Busy (HTTP 429 at master.m3u8).
#[test]
fn a_play_start_preempts_a_paused_background_scan_of_the_same_file() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let Some((d, c)) = setup(10) else { return };
    let marker = d.path().join("first-scan-ran");
    // The first scan (the background one) hangs; every later one answers at once.
    let probe = fake_probe(
        d.path(),
        &format!(
            "if [ -e '{m}' ]; then {FAKE_INDEX}; fi\ntouch '{m}'\nsleep 120",
            m = marker.display()
        ),
    );
    let mut l = limits();
    l.index_wait = Duration::from_secs(2);
    let m = manager_with_probe(d.path(), &probe, l);
    static PAUSE: AtomicBool = AtomicBool::new(false);
    let (bg_probe, cache, file) = (probe.clone(), d.path().join("cache"), c.clone());
    let bg = std::thread::spawn(move || {
        engine_ffmpeg::keyframes::keyframe_index_with(
            &bg_probe,
            &file,
            1,
            1,
            &cache,
            engine_ffmpeg::keyframes::ScanCtl {
                pause: Some(&PAUSE),
                background: true,
                ..Default::default()
            },
        )
    });
    let t = Instant::now();
    while !marker.exists() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(marker.exists(), "the background scan never started");
    assert!(engine_ffmpeg::keyframes::index_building(&c, 1, 1));
    // Somebody plays: the night job is paused (SIGSTOP) and would hold the file for good.
    PAUSE.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    let r = m.open(req("p", "u", &c, false));
    assert!(r.is_ok(), "play start refused: {:?}", r.map(|_| ()));
    let bg = bg.join().expect("thread");
    assert!(
        matches!(bg, Err(EngineError::Busy { .. })),
        "the background scan should report that it yielded, got {:?}",
        bg.map(|_| ())
    );
}

/// Two play-warm scans of other files are running; a person's start of a third file must still
/// get a probe slot: background scans leave one slot to play starts. Before the fix both slots
/// were taken and the open answered Busy after `index_wait`.
#[test]
fn background_scans_leave_a_probe_slot_to_a_play_start() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let Some((d, c)) = setup(10) else { return };
    let probe = fake_probe(
        d.path(),
        &format!("case \"$*\" in *a.mp4*) {FAKE_INDEX};; esac\nsleep 120"),
    );
    let mut l = limits();
    l.probe_slots = 2;
    l.index_wait = Duration::from_secs(2);
    let m = manager_with_probe(d.path(), &probe, l);
    let stop = Arc::new(AtomicBool::new(false));
    let x = d.path().join("x.mp4");
    for f in [&x, &d.path().join("y.mp4")] {
        m.warm_index(
            f,
            1,
            1,
            Some(Arc::clone(&stop)),
            Some(Arc::new(AtomicBool::new(false))),
        );
    }
    let t = Instant::now();
    while !engine_ffmpeg::keyframes::index_building(&x, 1, 1)
        && t.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    let r = m.open(req("p", "u", &c, false));
    stop.store(true, Ordering::SeqCst);
    assert!(r.is_ok(), "play start refused: {:?}", r.map(|_| ()));
}

/// Two requests of one session for neighbouring segments (100 and 101) arrive together while the
/// landing probe of the first still runs: the second must join the first one's job. Without the
/// per-session start gate it saw no job, restarted, and killed the fresh one (ping-pong to Busy).
#[test]
fn parallel_requests_of_one_session_start_ffmpeg_once() {
    let Some((d, c)) = setup(1000) else { return };
    let slow = "case \"$*\" in *framecrc*) sleep 0.4; echo '#tb 0: 1/1000'; echo '0, 1, 2, 3, 4, 5'; exit 0;; esac; echo \"$@\" > args.txt; sleep 300 & echo $! > child.pid; wait";
    let ff = fake_ffmpeg(d.path(), slow);
    let mut l = limits();
    l.restart_gap = Duration::ZERO;
    l.wait_timeout = Duration::from_millis(1500);
    let m = std::sync::Arc::new(manager(d.path(), &ff, l));
    let info = m.open(req("pg", "u", &c, false)).expect("open");
    assert!(info.plan.len() > 101, "plan too short: {}", info.plan.len());
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = [100i64, 101]
        .into_iter()
        .map(|i| {
            let (m, b) = (std::sync::Arc::clone(&m), std::sync::Arc::clone(&barrier));
            std::thread::spawn(move || {
                b.wait();
                // 100 goes first and is inside its landing probe when 101 arrives (a request
                // below the running job's start would be a legitimate backwards restart).
                if i == 101 {
                    std::thread::sleep(Duration::from_millis(100));
                }
                m.segment("pg", "u", i).err()
            })
        })
        .collect();
    for h in handles {
        let e = h.join().expect("thread");
        // The fake writes no segment, so a timeout is expected; Busy is the ping-pong.
        assert!(!e.as_ref().is_some_and(is_busy), "busy: {e:?}");
    }
    assert_eq!(m.job_starts(), 1, "one ffmpeg start for both requests");
}

/// A scan that fails for real after the wait deadline is a real error, not Busy (a Busy answer
/// makes the client retry the same failing open forever).
#[test]
fn a_scan_failing_after_the_deadline_is_not_reported_as_busy() {
    let Some((d, c)) = setup(10) else { return };
    let probe = d.path().join("fake-ffprobe.sh");
    std::fs::write(&probe, "#!/bin/sh\nsleep 0.6\nexit 1\n").expect("write");
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755));
    }
    let mut l = limits();
    l.index_wait = Duration::from_millis(200);
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        probe,
        d.path().join("cache"),
        engine_ffmpeg::HwInfo::none("test"),
        l,
    );
    let r = m.open(req("sf", "u", &c, false));
    assert!(
        matches!(r, Err(ref e) if !is_busy(e)),
        "expected a real error, got {:?}",
        r.map(|_| ())
    );
}

/// The viewer left while the first segment was still being made. The waiting
/// request started ffmpeg again in the folder that was gone and logged an ERROR.
#[test]
fn leaving_while_a_segment_is_awaited_ends_the_wait_without_a_new_start() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(
        d.path(),
        "d=$(pwd); while [ -d \"$d\" ]; do sleep 0.05; done; exit 254",
    );
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), &ff, l);
    m.open(req("left", "u", &c, false)).expect("open");
    let mut w = m.begin("left", "u", 0).expect("begin");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    let pid = m.job_pid("left", "u").expect("job");
    assert!(m.kill_session("left", "u"));
    let t = Instant::now();
    let end = loop {
        match m.poll(&mut w) {
            Ok(None) if t.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => break other,
        }
    };
    assert!(matches!(end, Err(EngineError::NotFound)), "{:?}", end.err());
    assert_eq!(
        m.job_starts(),
        1,
        "nothing starts for a session that is gone"
    );
    wait_dead(pid);
}

#[test]
fn a_jump_back_drops_what_an_earlier_job_left_ahead() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::ZERO;
    let m = manager(d.path(), &ff, l);
    m.open(req("back", "u", &c, false)).expect("open");
    let _ = m.segment("back", "u", 14);
    assert_eq!(m.job_starts(), 1);
    let dir = m.session_path("back", "u");
    for i in 14..19 {
        std::fs::write(dir.join(format!("{i}.m4s")), b"x").expect("write");
    }
    let _ = m.segment("back", "u", 2);
    assert_eq!(m.job_starts(), 2);
    let left: Vec<u32> = (0..20)
        .filter(|i| dir.join(format!("{i}.m4s")).exists())
        .collect();
    assert!(
        left.is_empty(),
        "they would count as produced by the new job: {left:?}"
    );
    // Nothing between 2 and 10 is written: waiting for the running job would take minutes.
    let _ = m.segment("back", "u", 10);
    assert_eq!(m.job_starts(), 3, "a jump to a place nobody wrote restarts");
}

/// Ten minutes of a converted film are kept. A jump further back asked for a part that was deleted, and
/// the running ffmpeg, long past it, was waited for until the request timed out.
#[test]
fn a_jump_back_to_a_deleted_part_makes_it_again() {
    let Some((d, c)) = setup(120) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.restart_gap = Duration::ZERO;
    let m = manager(d.path(), &ff, l);
    m.open(req("gone", "u", &c, false)).expect("open");
    let _ = m.segment("gone", "u", 0);
    assert_eq!(m.job_starts(), 1);
    let dir = m.session_path("gone", "u");
    for i in 0..15 {
        std::fs::write(dir.join(format!("{i}.m4s")), b"x").expect("write");
    }
    cleanup_behind(&dir, 14, 6);
    assert!(!dir.join("2.m4s").exists() && dir.join("9.m4s").exists());
    let _ = m.segment("gone", "u", 9);
    assert_eq!(m.job_starts(), 1, "what is still there needs no new start");
    let _ = m.segment("gone", "u", 2);
    assert_eq!(m.job_starts(), 2, "nobody else would write part 2 again");
}

#[test]
fn another_stream_under_the_same_id_ends_the_old_ffmpeg() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), &ff, l);
    m.open(req("swap", "u", &c, false)).expect("open");
    let mut w = m.begin("swap", "u", 0).expect("begin");
    assert!(matches!(m.poll(&mut w), Ok(None)));
    let pid = m.job_pid("swap", "u").expect("job");
    // The other sound track, while a request for the old stream still waits.
    m.open(OpenRequest {
        audio_pos: 1,
        ..req("swap", "u", &c, false)
    })
    .expect("open again");
    wait_dead(pid);
    assert!(matches!(m.poll(&mut w), Err(EngineError::NotFound)));
    assert_eq!(m.job_starts(), 1, "the old request starts nothing");
    assert!(m.session_path("swap", "u").exists(), "the new stream stays");
}

#[test]
fn another_burned_in_subtitle_under_the_same_id_starts_over() {
    let Some((d, c)) = setup(30) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let m = manager(d.path(), &ff, limits());
    let with = |n: u32| OpenRequest {
        burn_sub: Some(n),
        ..req("burn", "u", &c, true)
    };
    m.open(with(0)).expect("open");
    let _ = m.segment("burn", "u", 0);
    let pid = m.job_pid("burn", "u").expect("job");
    m.open(with(0)).expect("same stream");
    assert_eq!(m.job_pid("burn", "u"), Some(pid), "nothing changed");
    m.open(with(1)).expect("other subtitle");
    wait_dead(pid);
}

/// Two starts hang on a share that does not answer. A film on another disk has nothing to do with
/// that: it must get its own keyframe scan. `/dev/shm` stands in for the share.
#[cfg(target_os = "linux")]
#[test]
fn hanging_scans_on_one_share_do_not_stop_a_film_on_another_disk() {
    use std::os::unix::fs::MetadataExt;
    let Some((d, c)) = setup(10) else { return };
    let dev = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    let share = std::path::Path::new("/dev/shm");
    if dev(share).is_none() || dev(share) == dev(d.path()) {
        eprintln!("no second file system here, test skipped");
        return;
    }
    let probe = fake_probe(
        d.path(),
        &format!(
            "case \"$*\" in */dev/shm/*) : > '{}'/hangs.$$; sleep 8; exit 1;; esac\n{FAKE_INDEX}",
            d.path().display()
        ),
    );
    let mut l = limits();
    l.probe_slots = 2;
    // Room for all three plays: only the places for the scans are scarce.
    l.light_global = 4;
    l.index_wait = Duration::from_secs(2);
    let m = std::sync::Arc::new(manager_with_probe(d.path(), &probe, l));
    let hanging: Vec<_> = ["x", "y"]
        .map(|n| {
            let (m, f) = (std::sync::Arc::clone(&m), share.join(format!("{n}.mp4")));
            std::thread::spawn(move || {
                let _ = m.open(req(n, n, &f, false));
            })
        })
        .into();
    let hangs = || {
        std::fs::read_dir(d.path())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("hangs."))
            .count()
    };
    let since = Instant::now();
    while hangs() < 2 {
        assert!(since.elapsed() < Duration::from_secs(5), "no scan began");
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = m.open(req("p", "u", &c, false));
    assert!(r.is_ok(), "play start refused: {:?}", r.map(|_| ()));
    for h in hanging {
        h.join().expect("thread");
    }
}

/// The one place for a converted picture is held by an ffmpeg that hangs on a dead share, and its
/// player asks again and again. Somebody else's film on another disk must start.
#[cfg(target_os = "linux")]
#[test]
fn an_ffmpeg_that_hangs_on_a_dead_share_does_not_keep_its_place() {
    let Some((d, c)) = setup(10) else { return };
    let ff = fake_ffmpeg(d.path(), SLEEPER);
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(5);
    l.hang_after = Duration::from_secs(2);
    let m = manager(d.path(), &ff, l);
    m.open(req("h", "u1", &c, true)).expect("open");
    assert!(m.segment("h", "u1", 0).is_err());
    m.ping("h", "u1");
    let r = m.open(req("p", "u2", &c, true));
    assert!(r.is_ok(), "play start refused: {:?}", r.map(|_| ()));
}

/// The sound goes on after the picture: ffmpeg cuts at pictures only, so the last piece of the plan is never written and the one
/// before it is the last. The film stood still a whole piece before its end ("ffmpeg stopped before the segment").
#[test]
fn a_picture_shorter_than_its_sound_is_served_to_its_last_piece() {
    if !have_ffmpeg() {
        eprintln!("ffmpeg not installed, test skipped");
        return;
    }
    let d = tempfile::tempdir().expect("dir");
    let c = d.path().join("short.mp4");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=duration=11.5:size=160x90:rate=25")
        .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=13"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
        .args(["yuv420p", "-c:a", "aac"])
        .arg(&c)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "clip generation failed");
    let mut l = limits();
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    let info = m.open(req("tail", "u", &c, true)).expect("open");
    // The seventh piece (12 to 13 s) has sound only.
    assert_eq!(info.plan.len(), 7, "{:?}", info.plan);
    for i in 0..7 {
        let f = m.segment("tail", "u", i);
        assert!(f.is_ok_and(|f| f.len > 0), "segment {i}");
    }
}

/// The highest piece on the disk is whole only when ffmpeg ended well: after a crash it is a torn one.
#[test]
fn the_highest_piece_of_a_crashed_ffmpeg_is_not_served() {
    let Some((d, c)) = setup(20) else { return };
    let ff = |code: u8| {
        fake_ffmpeg(
            d.path(),
            &format!(
                "cp \"{0}/whole.m4s\" 0.m4s; cp \"{0}/whole.m4s\" 1.m4s; sleep 0.2; exit {code}",
                d.path().display()
            ),
        )
    };
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-i"])
        .arg(&c)
        .args(["-t", "2", "-c", "copy", "-f", "mp4", "-movflags"])
        .arg("+frag_keyframe+empty_moov+delay_moov+default_base_moof")
        .arg(d.path().join("whole.m4s"))
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "piece generation failed");
    for (code, whole) in [(1, false), (0, true)] {
        let mut l = limits();
        l.wait_timeout = Duration::from_secs(5);
        l.restart_gap = Duration::ZERO;
        let m = manager(&d.path().join(code.to_string()), &ff(code), l);
        let info = m.open(req("torn", "u", &c, true)).expect("open");
        assert_eq!(info.plan.len(), 10, "{:?}", info.plan);
        assert_eq!(m.segment("torn", "u", 1).is_ok(), whole, "exit {code}");
    }
}

/// Two people watch the same film in the same quality: one ffmpeg works for both, and only its maker holds a place. When
/// that one leaves, the other goes on with an ffmpeg of its own.
#[test]
fn the_same_conversion_for_two_people_runs_once() {
    let Some((d, c)) = setup(40) else { return };
    let mut l = limits();
    l.heavy_global = 1;
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    m.open(req("a", "anna", &c, true)).expect("open");
    let first = m.segment("a", "anna", 0).expect("segment");
    assert_eq!(m.job_starts(), 1);

    m.open(req("b", "ben", &c, true))
        .expect("no place is needed");
    let init = m.segment("b", "ben", -1).expect("init");
    let same = m.segment("b", "ben", 0).expect("segment");
    assert!(init.len > 100 && same.path != first.path && same.len == first.len);
    for i in 1..4 {
        m.segment("b", "ben", i).expect("segment");
    }
    assert_eq!(m.job_starts(), 1, "one ffmpeg for both");

    // Another quality is other work, and the only place is taken.
    let mut other = req("c", "cara", &c, true);
    other.video = VideoMode::H264 {
        max_bitrate: 1_000_000,
        max_height: None,
    };
    assert!(matches!(m.open(other), Err(EngineError::Busy { .. })));

    assert!(m.kill_session("a", "anna"));
    m.segment("b", "ben", 15).expect("goes on alone");
    assert_eq!(m.job_starts(), 2);
    // What was taken over is still there.
    assert_eq!(m.segment("b", "ben", 2).map(|f| f.len > 0), Ok(true));
}

/// Watching along needs no place, but only where the other one is: elsewhere in the film it is work of its own, and the player
/// hears that at once instead of at its first part. And when the other one jumps away, the film goes on.
#[test]
fn who_watches_along_goes_on_when_the_other_one_jumps() {
    let Some((d, c)) = setup(120) else { return };
    let mut l = limits();
    l.heavy_global = 1;
    l.far_seek = 2;
    l.restart_gap = Duration::ZERO;
    l.wait_timeout = Duration::from_secs(20);
    let m = manager(d.path(), std::path::Path::new("ffmpeg"), l);
    m.open(req("a", "anna", &c, true)).expect("open");
    m.segment("a", "anna", 50).expect("segment");
    assert!(
        matches!(
            m.open(req("c", "cara", &c, true)),
            Err(EngineError::Busy { .. })
        ),
        "the beginning is not being made"
    );

    m.segment("a", "anna", 0).expect("segment");
    m.open(req("b", "ben", &c, true)).expect("open");
    m.segment("b", "ben", 0).expect("segment");
    let starts = m.job_starts();
    m.segment("a", "anna", 55).expect("jumps");
    assert_eq!(m.job_starts(), starts + 1);
    for i in 1..20 {
        m.segment("b", "ben", i).expect("goes on");
    }
    assert!(m.job_starts() <= starts + 2);
}

/// The library knows how long a film is, so the first start of an encode asks nobody: one process less to wait for.
#[test]
fn a_known_length_saves_the_question_before_the_first_start() {
    let Some((d, c)) = setup(20) else { return };
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        d.path().join("no-ffprobe"),
        d.path().join("t"),
        engine_ffmpeg::HwInfo::none("test"),
        limits(),
    );
    assert!(m.open(req("a", "anna", &c, true)).is_err());
    let mut r = req("b", "ben", &c, true);
    r.duration = Some(20.0);
    assert_eq!(m.open(r).map(|i| i.plan.len()), Ok(10));
    assert!(m.segment("b", "ben", 0).is_ok());
}
