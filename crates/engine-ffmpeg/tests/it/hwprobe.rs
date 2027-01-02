//! The hardware test against a made-up driver: scripts in place of ffmpeg and vainfo that hang,
//! crash or lose the card in a chosen step, and count every run. No real card is touched.
#![cfg(unix)]
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_ffmpeg::hw::{ending, remembered, retest, test_new};
use engine_ffmpeg::report::{DeviceReport, Hint, ProbeEnv, Support};
use engine_ffmpeg::{HwInfo, detect};

use crate::common::script;

/// Names the step from the arguments, writes it to `calls`, then does what `<step>.does` says.
const FFMPEG: &str = r#"
D=$(dirname "$0")
case "$*" in
  -version) cat "$D/version"; exit 0;;
  *mpeg2video*) exit 0;;
  *libx26*|*libsvtav1*|*libvpx*) exit 0;;
  *tonemap*) S=tonemap;;
  *overlay_*) S=overlay;;
  *deinterlace_*) S=deinterlace;;
  *-hwaccel*h264_vaapi*) S=pipeline_h264;;
  *-hwaccel*) S=decode_$(echo "$*" | sed 's/.*hwprobe\/\([a-z0-9]*\)-.*/\1/');;
  *h264_vaapi*) S=encode_h264;;
  *hevc_vaapi*main10*) S=encode_hevc10;;
  *hevc_vaapi*) S=encode_hevc8;;
  *av1_vaapi*) S=encode_av1;;
  *h264_nvenc*) S=nvenc_h264;;
  *hevc_nvenc*main10*) S=nvenc_hevc10;;
  *hevc_nvenc*) S=nvenc_hevc8;;
  *av1_nvenc*) S=nvenc_av1;;
  *) S=unknown;;
esac
N=$(echo "$*" | sed 's/.*\(renderD[0-9]*\).*/\1/')
echo "$N $S" >> "$D/calls"
if [ -e "$D/$S.does" ] && { [ ! -e "$D/only" ] || [ "$(cat "$D/only")" = "$N" ]; }; then . "$D/$S.does"; fi
exit 0
"#;
const VAINFO: &str = r#"
D=$(dirname "$0")
[ -e "$D/vainfo.does" ] && . "$D/vainfo.does"
echo "vainfo: Driver version: $(cat "$D/driver")"
"#;
/// Ignores SIGTERM and does not answer; ends by itself long after every limit of these tests.
const HANGS: &str = "trap '' TERM; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do sleep 2; done";

const ALL: [&str; 11] = [
    "encode_h264",
    "encode_h264",
    "decode_h264",
    "pipeline_h264",
    "encode_hevc8",
    "decode_hevc8",
    "encode_hevc10",
    "decode_hevc10",
    "decode_vp9",
    "tonemap",
    "encode_av1",
];

struct Rig {
    dir: tempfile::TempDir,
    env: ProbeEnv,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tmp");
        let env = env_in(dir.path());
        let r = Rig { dir, env };
        script(&r.at("ffmpeg"), FFMPEG);
        script(&r.at("vainfo"), VAINFO);
        r.put("version", "ffmpeg version 7");
        r.put("driver", "Mesa 26.0");
        r.card("renderD128", "0x7550");
        r
    }

    fn at(&self, f: &str) -> PathBuf {
        self.dir.path().join(f)
    }

    fn put(&self, f: &str, text: &str) {
        std::fs::write(self.at(f), text).expect("write");
    }

    fn does(&self, step: &str, what: &str) {
        self.put(&format!("{step}.does"), what);
    }

    fn heal(&self, step: &str) {
        std::fs::remove_file(self.at(&format!("{step}.does"))).expect("remove");
    }

    fn card(&self, node: &str, chip: &str) {
        let sys = self.at("sys").join(node).join("device");
        std::fs::create_dir_all(&sys).expect("mkdir");
        std::fs::create_dir_all(self.at("dri")).expect("mkdir");
        std::fs::write(sys.join("vendor"), "0x1002\n").expect("write");
        std::fs::write(sys.join("device"), chip).expect("write");
        std::fs::write(self.at("dri").join(node), "").expect("write");
    }

    fn cache(&self) -> PathBuf {
        self.at("cache")
    }

    /// What a start of the server does.
    fn start(&self) -> HwInfo {
        start(&self.env, &self.cache())
    }

    /// A start of the server as a process of its own that dies in the middle of `step`.
    fn server_dies_in(&self, step: &str) {
        let mut server = std::process::Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "hwprobe::server_that_dies", "--ignored"])
            .env("HWPROBE_RIG", self.dir.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn");
        let end = Instant::now() + Duration::from_secs(30);
        let log = self.at("calls");
        while !std::fs::read_to_string(&log).is_ok_and(|t| t.contains(step)) {
            assert!(Instant::now() < end, "the first server never got there");
            std::thread::sleep(Duration::from_millis(20));
        }
        server.kill().expect("kill");
        server.wait().expect("wait");
        self.calls();
    }

    /// "Test again" on a server, a process of its own, that ends in good order in the middle of
    /// `step`.
    fn restarted_in(&self, step: &str) {
        let ok = std::process::Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "hwprobe::server_that_ends", "--ignored"])
            .env("HWPROBE_RIG", self.dir.path())
            .env("HWPROBE_STEP", step)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("spawn");
        assert!(ok.success(), "the first server never got there");
        self.calls();
    }

    /// The runs since the last look on one node.
    fn calls_on(&self, node: &str) -> Vec<String> {
        let t = std::fs::read_to_string(self.at("calls")).unwrap_or_default();
        t.lines()
            .filter_map(|l| Some(l.strip_prefix(node)?.trim().to_owned()))
            .collect()
    }

    /// The runs on a card since the last look, as `step`.
    fn calls(&self) -> Vec<String> {
        let t = std::fs::read_to_string(self.at("calls")).unwrap_or_default();
        let _ = std::fs::remove_file(self.at("calls"));
        t.lines()
            .filter_map(|l| Some(l.split_once(' ')?.1.to_owned()))
            .collect()
    }
}

fn start(env: &ProbeEnv, cache: &Path) -> HwInfo {
    remembered(env, cache).unwrap_or_else(|| test_new(env, cache))
}

fn env_in(d: &Path) -> ProbeEnv {
    let mut env = ProbeEnv::system(&d.join("ffmpeg"), &d.join("cache"));
    env.vainfo = Some(d.join("vainfo"));
    env.dri = d.join("dri");
    env.sys_drm = d.join("sys");
    env.nvidia_ctl = d.join("nvidiactl");
    env.nvidia_version = d.join("nvidia-version");
    env.first_limit = Duration::from_secs(4);
    env.step_limit = Duration::from_secs(4);
    env
}

fn dev(i: &HwInfo) -> &DeviceReport {
    &i.report.as_ref().expect("report").devices[0]
}

fn hints(d: &DeviceReport, h: Hint) -> Vec<&str> {
    let of = d.errors.iter().filter(|e| e.hint == h);
    of.map(|e| e.step.as_str()).collect()
}

fn all_steps() -> Vec<String> {
    let mut v: Vec<String> = ALL.iter().map(|s| (*s).to_owned()).collect();
    v.push("decode_av1".into());
    v
}

#[test]
fn a_card_is_tested_once_h264_first_and_av1_last() {
    let r = Rig::new();
    let first = r.start();
    assert_eq!(r.calls(), all_steps());
    assert!(first.can_hw_decode("av1", false) && first.can_hevc_encode(true));
    assert_eq!(dev(&first).errors, []);
    for _ in 0..3 {
        assert_eq!(r.start(), first);
    }
    assert_eq!(r.calls(), [""; 0], "a later start leaves the card alone");
}

#[test]
fn a_new_driver_ffmpeg_engine_or_card_is_tested_again() {
    let mut r = Rig::new();
    r.start();
    r.calls();
    r.put("driver", "Mesa 26.1");
    r.start();
    assert_eq!(r.calls(), all_steps(), "driver");
    r.put("version", "ffmpeg version 8");
    r.start();
    assert_eq!(r.calls(), all_steps(), "ffmpeg");
    r.env.engine = "9.9.9".into();
    r.start();
    assert_eq!(r.calls(), all_steps(), "engine");
    r.card("renderD128", "0x7551");
    r.start();
    assert_eq!(r.calls(), all_steps(), "card");
    r.start();
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn a_silent_vainfo_or_a_new_node_number_is_no_reason_to_test() {
    let r = Rig::new();
    r.does("decode_av1", HANGS);
    r.start();
    r.calls();
    r.does("vainfo", "exit 3");
    let i = r.start();
    assert_eq!(i.kind, "vaapi");
    r.heal("vainfo");
    std::fs::rename(r.at("dri/renderD128"), r.at("dri/renderD129")).expect("rename");
    std::fs::rename(r.at("sys/renderD128"), r.at("sys/renderD129")).expect("rename");
    let i = r.start();
    assert_eq!(i.device, Some(r.at("dri/renderD129")), "the card moved");
    assert_eq!(hints(dev(&i), Hint::GpuHung), ["decode_av1"]);
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn a_hang_turns_off_that_format_only_and_is_remembered() {
    let r = Rig::new();
    r.does("decode_av1", HANGS);
    let t = Instant::now();
    let i = r.start();
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    let d = dev(&i);
    assert_eq!(d.errors[0].step, "decode_av1");
    assert_eq!(d.errors[0].code, "gpu_hung");
    assert_eq!(d.errors.len(), 1);
    assert_eq!(
        (d.caps.av1.dec, d.caps.av1.enc),
        (Support::No, Support::Yes)
    );
    // What the transcoder asks before it uses the card.
    assert!(!i.can_hw_decode("av1", false) && !i.can_hw_decode("av1", true));
    assert!(i.can_hw_decode("h264", false) && i.can_hw_decode("hevc", true));
    assert!(i.tonemap().is_some());
    r.calls();
    assert_eq!(r.start(), i);
    assert_eq!(
        r.calls(),
        [""; 0],
        "the next start does not hang the card again"
    );
    // "Test again" is for people: it tries everything, also what hung.
    r.heal("decode_av1");
    let i = retest(&r.env, &r.cache());
    assert_eq!(r.calls(), all_steps());
    assert!(i.can_hw_decode("av1", false));
}

#[test]
fn nothing_more_is_tried_on_a_card_that_hung_and_the_other_card_is_tested() {
    let r = Rig::new();
    r.card("renderD129", "0x1638");
    r.put("only", "renderD128");
    r.does("decode_hevc8", HANGS);
    let i = r.start();
    let log = std::fs::read_to_string(r.at("calls")).expect("calls");
    let on = |n: &str| log.lines().filter(|l| l.starts_with(n)).count();
    assert_eq!((on("renderD128"), on("renderD129")), (6, 12), "{log}");
    let d = dev(&i);
    assert_eq!(d.caps.hevc8.enc, Support::Yes, "it had passed before");
    assert!(i.can_hw_decode("h264", false));
    for (c, ten) in [
        ("hevc", false),
        ("hevc", true),
        ("vp9", false),
        ("av1", false),
    ] {
        assert!(!i.can_hw_decode(c, ten), "{c}: not tested is not a yes");
    }
    assert!(!i.can_hevc_encode(true) && i.tonemap().is_none());
    assert_eq!(
        hints(d, Hint::NotTested),
        [
            "encode_hevc10",
            "decode_hevc10",
            "decode_vp9",
            "tonemap",
            "encode_av1",
            "decode_av1"
        ]
    );
    let other = &i.report.as_ref().expect("report").devices[1];
    assert!(other.caps.av1.dec.proven() && other.errors.is_empty());
}

#[test]
fn a_card_that_hangs_in_h264_is_not_used_at_all() {
    let r = Rig::new();
    r.does("encode_h264", HANGS);
    let i = r.start();
    assert_eq!((i.kind.as_str(), &i.device), ("none", &None));
    assert_eq!(r.calls(), ["encode_h264"]);
    assert_eq!(dev(&i).errors[0].hint, Hint::GpuHung);
    r.start();
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn a_lost_card_counts_as_a_hang_even_when_ffmpeg_ends_well() {
    for code in [0, 1] {
        let r = Rig::new();
        let say = "echo 'amdgpu: The CS has been cancelled because the context is lost.' >&2";
        r.does("decode_hevc10", &format!("{say}; exit {code}"));
        let i = r.start();
        assert_eq!(dev(&i).errors[0].step, "decode_hevc10");
        assert_eq!(dev(&i).errors[0].hint, Hint::GpuHung);
        assert!(!i.can_hw_decode("hevc", true) && i.can_hw_decode("hevc", false));
        assert!(!r.calls().contains(&"decode_vp9".to_owned()));
    }
}

#[test]
fn a_crash_of_ffmpeg_or_a_misleading_message_costs_only_that_format() {
    let r = Rig::new();
    r.does("decode_hevc10", "kill -SEGV $$");
    r.does(
        "decode_av1",
        "echo 'Failed to open the given device!' >&2; exit 1",
    );
    let i = r.start();
    assert_eq!(r.calls(), all_steps(), "the other tests go on");
    assert!(!i.can_hw_decode("hevc", true) && i.can_hw_decode("vp9", false));
    let d = dev(&i);
    assert_eq!(hints(d, Hint::Other), ["decode_hevc10", "decode_av1"]);
    assert!(
        d.errors.iter().all(|e| !e.text.contains("Cannot open")),
        "the device was opened many times by then"
    );
}

#[test]
fn a_process_nothing_can_end_does_not_hold_the_test() {
    // A process stuck in the driver survives SIGKILL and keeps the pipes open. One that left the
    // group does the same.
    let r = Rig::new();
    r.does("decode_av1", "setsid sleep 25 & sleep 25");
    let t = Instant::now();
    let i = r.start();
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
    assert_eq!(hints(dev(&i), Hint::GpuHung), ["decode_av1"]);
}

#[test]
fn a_test_cut_off_by_a_crash_is_not_repeated() {
    let r = Rig::new();
    r.does("encode_hevc10", HANGS);
    r.server_dies_in("encode_hevc10");

    let i = r.start();
    assert_eq!(r.calls(), [""; 0], "the next start tests nothing");
    let d = dev(&i);
    assert_eq!(hints(d, Hint::GpuHung), ["encode_hevc10"]);
    assert_eq!(hints(d, Hint::NotTested).first(), Some(&"decode_hevc10"));
    assert!(i.can_hw_decode("hevc", false) && !i.can_hevc_encode(true));
    assert_eq!(r.start(), i);

    r.heal("encode_hevc10");
    let i = retest(&r.env, &r.cache());
    assert_eq!(r.calls(), all_steps());
    assert!(i.can_hevc_encode(true) && i.can_hw_decode("av1", false));
}

#[test]
fn a_test_cut_off_by_an_ordinary_restart_starts_again() {
    let r = Rig::new();
    r.does("encode_hevc10", HANGS);
    r.restarted_in("encode_hevc10");

    r.heal("encode_hevc10");
    let i = r.start();
    assert_eq!(r.calls(), all_steps(), "nothing is held against the card");
    assert!(i.can_hevc_encode(true));
}

#[test]
fn a_known_hang_outlives_a_new_test_that_a_restart_cut_off() {
    let r = Rig::new();
    r.does("decode_av1", HANGS);
    r.start();
    r.calls();
    r.does("encode_hevc10", HANGS);
    r.restarted_in("encode_hevc10");
    let i = r.start();
    assert_eq!(r.calls(), [""; 0], "only a person tries the hang again");
    assert_eq!(hints(dev(&i), Hint::GpuHung), ["decode_av1"]);
    assert!(i.can_hevc_encode(true));
}

/// A `vainfo` that shows up in `calls`.
const ASKED: &str = r#"echo "renderD128 vainfo" >> "$D/calls""#;

fn with_vainfo() -> Vec<String> {
    let mut v = all_steps();
    v.insert(0, "vainfo".into());
    v
}

#[test]
fn a_crash_while_vainfo_runs_is_not_repeated() {
    let r = Rig::new();
    r.does("vainfo", &format!("{ASKED}; {HANGS}"));
    r.server_dies_in("vainfo");
    r.does("vainfo", ASKED);
    for _ in 0..2 {
        let i = r.start();
        assert_eq!(r.calls(), [""; 0], "the driver is not asked again");
        assert_eq!(i.kind, "none");
        assert_eq!(hints(dev(&i), Hint::GpuHung), ["vainfo"]);
    }
    assert!(retest(&r.env, &r.cache()).can_hw_decode("av1", false));
    assert_eq!(r.calls(), with_vainfo());
}

#[test]
fn a_crash_while_a_start_compares_the_driver_is_not_repeated() {
    let r = Rig::new();
    let first = r.start();
    r.calls();
    r.does("vainfo", &format!("{ASKED}; {HANGS}"));
    r.server_dies_in("vainfo");
    r.does("vainfo", ASKED);
    for _ in 0..2 {
        let i = r.start();
        assert_eq!(r.calls(), [""; 0], "the driver is not asked again");
        assert_eq!(dev(&i).errors[0].step, "vainfo");
        assert_eq!(dev(&i).errors[0].code, "gpu_hung", "the page says it");
        assert_eq!((&i.kind, &i.caps), (&first.kind, &first.caps));
        assert!(i.can_hw_decode("av1", false), "what is known stays");
    }
    assert_eq!(retest(&r.env, &r.cache()).caps, first.caps);
    assert_eq!(r.calls(), with_vainfo());
    assert_eq!(dev(&r.start()).errors, []);
    assert_eq!(r.calls(), ["vainfo"], "from now on it is asked again");
}

#[test]
fn a_driver_that_does_not_answer_a_start_is_not_asked_at_the_next() {
    let r = Rig::new();
    let first = r.start();
    r.calls();
    r.does("vainfo", &format!("{ASKED}; {HANGS}"));
    let i = r.start();
    assert_eq!(r.calls(), ["vainfo"]);
    assert_eq!(hints(dev(&i), Hint::GpuHung), ["vainfo"]);
    assert_eq!(i.caps, first.caps);
    assert_eq!(r.start(), i);
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn without_a_place_for_the_note_the_driver_is_not_asked() {
    let r = Rig::new();
    let first = r.start();
    r.calls();
    r.does("vainfo", ASKED);
    std::fs::create_dir(r.cache().join("hwaccel.json.tmp")).expect("mkdir");
    assert_eq!(r.start(), first);
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn a_server_that_ends_begins_nothing_new_on_a_card() {
    let r = Rig::new();
    ending(&r.cache());
    r.does("vainfo", ASKED);
    test_new(&r.env, &r.cache());
    retest(&r.env, &r.cache());
    assert_eq!(r.calls(), [""; 0], "it could not be written down any more");
}

#[test]
fn a_known_hang_outlives_every_update_and_only_the_other_card_is_tested() {
    let mut r = Rig::new();
    r.card("renderD129", "0x1638");
    r.put("only", "renderD128");
    r.does("decode_av1", HANGS);
    let first = r.start();
    r.heal("decode_av1");
    r.calls();
    let same = |i: &HwInfo| {
        assert_eq!(dev(i).errors, dev(&first).errors);
        assert_eq!(i.caps, first.caps, "what was proven stays");
        assert!(i.can_hw_decode("h264", false) && !i.can_hw_decode("av1", false));
    };
    for update in ["driver", "ffmpeg", "engine", "engine and driver"] {
        match update {
            "driver" => r.put("driver", "Mesa 26.1"),
            "ffmpeg" => r.put("version", "ffmpeg version 8"),
            "engine" => r.env.engine = "9.9.8".into(),
            _ => {
                r.env.engine = "9.9.9".into();
                r.put("driver", "Mesa 26.2");
            }
        }
        same(&r.start());
        assert_eq!(r.calls_on("renderD128"), [""; 0], "{update}");
        assert_eq!(r.calls_on("renderD129"), all_steps(), "{update}");
        r.calls();
        same(&r.start());
        assert_eq!(r.calls(), [""; 0], "{update}");
    }
    // Another card in its place is a new one.
    r.card("renderD128", "0x7551");
    assert!(r.start().can_hw_decode("av1", false));
    assert_eq!(r.calls_on("renderD128"), all_steps());
}

#[test]
fn a_person_tests_a_card_that_hung_again_after_an_update() {
    let mut r = Rig::new();
    r.does("decode_av1", HANGS);
    r.start();
    r.heal("decode_av1");
    r.env.engine = "9.9.9".into();
    r.start();
    r.calls();
    assert!(retest(&r.env, &r.cache()).can_hw_decode("av1", false));
    assert_eq!(r.calls(), all_steps());
}

#[test]
fn a_crash_right_before_an_update_is_not_repeated() {
    for step in ["encode_hevc10", "vainfo"] {
        let mut r = Rig::new();
        let shows = if step == "vainfo" { ASKED } else { ":" };
        r.does(step, &format!("{shows}; {HANGS}"));
        r.server_dies_in(step);
        r.does(step, shows);
        r.env.engine = "9.9.9".into();
        for _ in 0..2 {
            let i = r.start();
            assert_eq!(r.calls(), [""; 0], "{step}");
            assert_eq!(hints(dev(&i), Hint::GpuHung), [step]);
        }
    }
}

#[test]
fn a_driver_that_did_not_answer_is_not_tested_after_an_update() {
    let mut r = Rig::new();
    let first = r.start();
    r.does("vainfo", HANGS);
    r.start();
    r.calls();
    r.does("vainfo", ASKED);
    r.env.engine = "9.9.9".into();
    let i = r.start();
    assert_eq!(r.calls(), [""; 0]);
    assert_eq!(i.caps, first.caps);
    assert_eq!(hints(dev(&i), Hint::GpuHung), ["vainfo"]);
}

#[test]
fn another_kernel_driver_is_a_reason_to_test_only_without_a_hang() {
    for hangs in [false, true] {
        let r = Rig::new();
        let link = r.at("sys/renderD128/device/driver");
        let module = |m: &str| {
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(r.at(m), &link).expect("symlink");
        };
        for m in ["i915", "xe"] {
            std::fs::create_dir(r.at(m)).expect("mkdir");
        }
        module("i915");
        if hangs {
            r.does("decode_av1", HANGS);
        }
        r.start();
        r.calls();
        module("xe");
        r.start();
        let want = if hangs { Vec::new() } else { all_steps() };
        assert_eq!(r.calls(), want);
    }
}

#[test]
fn nvenc_follows_the_same_rule() {
    for hangs in [false, true] {
        let r = Rig::new();
        std::fs::remove_file(r.at("dri/renderD128")).expect("remove");
        r.put("nvidiactl", "");
        r.put("nvidia-version", "570.1");
        if hangs {
            r.does("nvenc_av1", HANGS);
        }
        let i = r.start();
        assert_eq!(i.kind, "nvenc");
        assert_eq!(dev(&i).caps.av1.enc.proven(), !hangs);
        assert_eq!(
            hints(dev(&i), Hint::GpuHung).first(),
            hangs.then_some(&"encode_av1")
        );
        let all = r.calls();
        assert_eq!(all.len(), 4);
        r.start();
        assert_eq!(r.calls(), [""; 0]);
        r.put("nvidia-version", "575.2");
        assert_eq!(r.start().kind, "nvenc");
        assert_eq!(r.calls(), if hangs { Vec::new() } else { all.clone() });
        // Another NVIDIA card is a new one.
        r.card("renderD130", "0x2684");
        std::fs::remove_file(r.at("dri/renderD130")).expect("remove");
        r.put("sys/renderD130/device/vendor", "0x10de");
        r.start();
        assert_eq!(r.calls(), all);
    }
}

/// The disk is full from here on: nothing new can be written, but files can be removed.
const FILLS_UP: &str = r#"mkdir "$D/cache/hwaccel.json.tmp""#;

#[test]
fn a_disk_that_fills_up_holds_nothing_against_a_healthy_card() {
    let r = Rig::new();
    r.does("decode_h264", FILLS_UP);
    let i = r.start();
    assert_eq!(r.calls(), ["encode_h264", "encode_h264", "decode_h264"]);
    assert_eq!(dev(&i).errors[0].code, "cache_not_writable");
    r.heal("decode_h264");
    std::fs::remove_dir(r.cache().join("hwaccel.json.tmp")).expect("room again");
    let i = r.start();
    assert_eq!(r.calls(), all_steps());
    assert_eq!(dev(&i).errors, []);
}

#[test]
fn a_disk_that_fills_up_does_not_lose_a_known_hang() {
    let r = Rig::new();
    r.does("decode_av1", HANGS);
    r.start();
    r.does("decode_h264", FILLS_UP);
    retest(&r.env, &r.cache());
    r.calls();
    std::fs::remove_dir(r.cache().join("hwaccel.json.tmp")).expect("room again");
    let i = r.start();
    assert_eq!(r.calls(), [""; 0], "the card that hung is not tried again");
    assert!(!i.can_hw_decode("av1", false));
}

/// Not a test of its own: the first server of the crash test above.
#[test]
#[ignore = "started by a_test_cut_off_by_a_crash_is_not_repeated"]
fn server_that_dies() {
    if let Some(d) = std::env::var_os("HWPROBE_RIG").map(PathBuf::from) {
        let mut env = env_in(&d);
        env.first_limit = Duration::from_secs(60);
        env.step_limit = Duration::from_secs(60);
        start(&env, &d.join("cache"));
    }
}

#[test]
fn a_new_card_is_tested_alone_and_the_hang_of_the_other_stays_known() {
    let r = Rig::new();
    r.put("only", "renderD128");
    r.does("decode_av1", HANGS);
    r.start();
    r.calls();
    for chip in ["0x1638", "0x1639"] {
        r.card("renderD129", chip);
        let i = r.start();
        assert_eq!(r.calls_on("renderD128"), [""; 0], "{chip}");
        assert_eq!(r.calls_on("renderD129"), all_steps(), "{chip}");
        r.calls();
        let devices = &i.report.as_ref().expect("report").devices;
        assert_eq!(devices.len(), 2);
        assert_eq!(hints(&devices[0], Hint::GpuHung), ["decode_av1"]);
        assert!(devices[1].caps.av1.dec.proven());
        assert_eq!(r.start(), i);
        assert_eq!(r.calls(), [""; 0]);
    }
    // A card that is out for a while is known when it comes back.
    std::fs::rename(r.at("dri/renderD128"), r.at("away")).expect("rename");
    r.card("renderD129", "0x1640");
    r.start();
    assert_eq!(r.calls(), all_steps());
    std::fs::rename(r.at("away"), r.at("dri/renderD128")).expect("rename");
    assert_eq!(hints(dev(&r.start()), Hint::GpuHung), ["decode_av1"]);
    assert_eq!(r.calls(), [""; 0]);
}

#[test]
fn a_card_that_can_be_opened_only_now_is_tested_alone() {
    use std::os::unix::fs::PermissionsExt;
    let r = Rig::new();
    r.card("renderD129", "0x1638");
    let node = r.at("dri/renderD129");
    let mode = |m| std::fs::set_permissions(&node, std::fs::Permissions::from_mode(m));
    mode(0o000).expect("chmod");
    if std::fs::File::open(&node).is_ok() {
        return; // running as root: permissions do not apply
    }
    let i = r.start();
    let shut = &i.report.as_ref().expect("report").devices[1];
    assert_eq!(shut.errors[0].hint, Hint::DeviceNotOpenable);
    r.calls();
    mode(0o600).expect("chmod");
    r.start();
    assert_eq!(r.calls_on("renderD128"), [""; 0]);
    assert_eq!(r.calls_on("renderD129"), all_steps());
}

#[test]
fn a_crash_on_one_card_keeps_what_is_known_of_the_other() {
    let r = Rig::new();
    r.put("only", "renderD128");
    r.does("decode_av1", HANGS);
    r.start();
    r.calls();
    r.card("renderD129", "0x1638");
    r.put("only", "renderD129");
    r.does("encode_hevc10", HANGS);
    r.server_dies_in("encode_hevc10");
    let i = r.start();
    assert_eq!(r.calls(), [""; 0]);
    let devices = &i.report.as_ref().expect("report").devices;
    assert_eq!(hints(&devices[0], Hint::GpuHung), ["decode_av1"]);
    assert_eq!(hints(&devices[1], Hint::GpuHung), ["encode_hevc10"]);
}

#[test]
fn without_a_place_for_the_note_only_a_person_starts_the_test() {
    let r = Rig::new();
    r.put("cache", "a file where the folder should be");
    for _ in 0..2 {
        let i = r.start();
        assert_eq!(r.calls(), [""; 0], "nothing risky runs without a note");
        assert_eq!(i.kind, "none");
        assert_eq!(dev(&i).errors[0].code, "cache_not_writable");
    }
    assert!(retest(&r.env, &r.cache()).can_hw_decode("av1", false));
    assert_eq!(r.calls(), all_steps(), "\"Test again\" tests");
    // Once there is room, the next start tests on its own.
    std::fs::remove_file(r.cache()).expect("remove");
    r.start();
    assert_eq!(r.calls(), all_steps());
}

#[test]
fn a_disk_that_fills_up_during_the_test_ends_it() {
    let r = Rig::new();
    r.does("decode_h264", r#"mv "$D/cache" "$D/gone"; : > "$D/cache""#);
    let i = r.start();
    assert_eq!(r.calls(), ["encode_h264", "encode_h264", "decode_h264"]);
    assert_eq!(dev(&i).errors[0].code, "cache_not_writable");
    assert!(
        !i.can_hw_decode("h264", false),
        "the pipeline was not tested"
    );
}

#[test]
fn a_vainfo_that_does_not_answer_is_no_reason_to_give_up_the_card() {
    let r = Rig::new();
    r.does("vainfo", HANGS);
    let i = r.start();
    assert_eq!(r.calls(), all_steps());
    assert_eq!(dev(&i).errors, []);
    assert!(i.can_hw_decode("av1", false));
    // Its answer later is no new driver, but from then on a new driver is seen.
    r.heal("vainfo");
    let i = r.start();
    assert_eq!(r.calls(), [""; 0]);
    assert_eq!(dev(&i).driver.as_deref(), Some("Mesa 26.0"));
    r.put("driver", "Mesa 26.1");
    r.start();
    assert_eq!(r.calls(), all_steps());
}

#[test]
fn a_cache_file_can_not_name_a_device() {
    let r = Rig::new();
    r.start();
    let f = r.cache().join("hwaccel.json");
    let t = std::fs::read_to_string(&f).expect("cache");
    let node = r.at("dri/renderD128").display().to_string();
    std::fs::write(&f, t.replace(&node, "/etc/passwd")).expect("write");
    let i = r.start();
    assert_eq!(i.device, Some(r.at("dri/renderD128")));
    // The everyday entry point reads the same file.
    let none = r.at("no-dri");
    assert_eq!(detect(&r.at("ffmpeg"), &none, &r.cache()).device, None);
}

/// Not a test of its own: a server that is told to end during "Test again".
#[test]
#[ignore = "started by the tests of an ordinary restart"]
fn server_that_ends() {
    let var = |k| std::env::var(k).ok();
    let (Some(d), Some(step)) = (var("HWPROBE_RIG").map(PathBuf::from), var("HWPROBE_STEP")) else {
        return;
    };
    let (env, cache) = (env_in(&d), d.join("cache"));
    std::thread::spawn(move || retest(&env, &cache));
    let end = Instant::now() + Duration::from_secs(30);
    while !std::fs::read_to_string(d.join("calls")).is_ok_and(|t| t.contains(&step)) {
        assert!(Instant::now() < end, "it never got there");
        std::thread::sleep(Duration::from_millis(5));
    }
    ending(&d.join("cache"));
}

/// An Intel card also shows whether it lays subtitles over the picture and deinterlaces itself. A
/// hang there costs only that, everything proven before stays.
#[test]
fn an_intel_card_proves_subtitles_and_deinterlacing_last() {
    let intel = |r: &Rig| {
        std::fs::write(r.at("sys/renderD128/device/vendor"), "0x8086\n").expect("write");
    };
    let r = Rig::new();
    intel(&r);
    let i = test_new(&r.env, &r.cache());
    assert!(i.overlays() && i.deinterlaces() && i.can_hw_decode("h264", false));
    assert!(i.can_hw_decode("mpeg2video", false) && !i.can_hw_decode("vc1", false));

    let r = Rig::new();
    intel(&r);
    r.put("overlay.does", "exit 1");
    let i = test_new(&r.env, &r.cache());
    assert!(!i.overlays() && i.deinterlaces());

    let r = Rig::new();
    intel(&r);
    r.put("overlay.does", HANGS);
    let i = test_new(&r.env, &r.cache());
    assert!(!i.overlays() && !i.deinterlaces());
    assert!(i.can_hw_decode("h264", false) && i.tonemap().is_some());
    assert_eq!(dev(&i).errors[0].step, "overlay");

    // No other maker's card was ever seen doing it: it is not even tried.
    let i = test_new(&Rig::new().env, &r.at("other"));
    assert!(!i.overlays() && !i.deinterlaces());
}

/// The video unit of an AMD card maps no HDR colours: Vulkan does it, and without that the CPU.
#[test]
fn an_amd_card_maps_hdr_through_vulkan() {
    let r = Rig::new();
    r.put(
        "tonemap.does",
        "case \"$*\" in *tonemap_vaapi*) exit 1;; esac",
    );
    let i = test_new(&r.env, &r.cache());
    assert_eq!(i.tonemap(), Some(engine_ffmpeg::ToneMap::Placebo));
    assert!(i.tonemap().is_some_and(engine_ffmpeg::ToneMap::reads_dovi));

    let r = Rig::new();
    r.put("tonemap.does", "exit 1");
    let i = test_new(&r.env, &r.cache());
    assert!(i.tonemap().is_none() && i.can_hw_decode("h264", false));
}

/// What an administrator takes away is not used, the report stays whole, and nothing unproven comes on.
#[test]
fn an_administrator_can_take_parts_of_the_card_away() {
    use engine_ffmpeg::argv::Hw;
    use engine_ffmpeg::hw::Tuning;
    let r = Rig::new();
    std::fs::write(r.at("sys/renderD128/device/vendor"), "0x8086\n").expect("write");
    r.card("renderD129", "0x1111");
    let i = test_new(&r.env, &r.cache());
    let other = r.at("dri/renderD129");
    assert_eq!(i.tuned(&Tuning::default()), i);

    let of = |t: serde_json::Value| i.tuned(&serde_json::from_value(t).expect("tuning"));
    let none = of(serde_json::json!({"card": "none"}));
    assert!(none.hw() == Hw::None && none.device.is_none() && !none.can_hw_decode("h264", false));
    let second = of(serde_json::json!({"card": other}));
    assert!(second.device.as_deref() == Some(other.as_path()) && second.hw() == Hw::Vaapi);
    assert!(!second.overlays(), "not proven on that card");
    let less = of(
        serde_json::json!({"decodeOff": ["h264", "mpeg2"], "toneMapOnCpu": true, "filtersOnCpu": true}),
    );
    assert!(less.hw() == i.hw() && less.can_hw_decode("hevc", false));
    assert!(!less.can_hw_decode("h264", false) && !less.can_hw_decode("mpeg2video", false));
    assert!(less.tonemap().is_none() && !less.overlays() && !less.deinterlaces());
    assert!(serde_json::from_value::<Tuning>(serde_json::json!({"cardd": "x"})).is_err());
}
