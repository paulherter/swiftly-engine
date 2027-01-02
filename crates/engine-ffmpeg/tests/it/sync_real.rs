//! A film that flashes and beeps at the same moment, once a second: after the server's own ffmpeg
//! line and its correction, flash and beep still belong together and sit where the film has them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use engine_ffmpeg::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv};
use engine_ffmpeg::chain::CpuEnc;
use engine_ffmpeg::fmp4;
use engine_ffmpeg::ladder::{self, LadderSpec, Level};
use engine_ffmpeg::live::{LivePicture, LiveSound, LiveSpec, live_command};

use crate::common::have_ffmpeg;

fn ff(args: &[&str]) -> String {
    let o = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-y"])
        .args(args)
        .output()
        .unwrap();
    let e = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "ffmpeg {args:?}: {e}");
    e
}

fn film(dir: &Path, rate: &str, b_frames: &str, sound: &str) -> PathBuf {
    let p = dir.join("film.mkv");
    ff(&[
        "-f",
        "lavfi",
        "-i",
        &format!(
            "color=black:s=320x180:r={rate}:d=20,drawbox=c=white:t=fill:enable='lt(mod(t+0.0001,1),0.12)'"
        ),
        "-f",
        "lavfi",
        "-i",
        "aevalsrc='if(lt(mod(t+0.0000001,1),0.12),0.6*cos(2*PI*1000*t),0)':s=48000:d=20",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-pix_fmt",
        "yuv420p",
        "-bf",
        b_frames,
        "-g",
        &(fps(rate).round() as u32 * 4).to_string(),
        "-sc_threshold",
        "0",
        "-c:a",
        sound,
        p.to_str().unwrap(),
    ]);
    p
}

fn fps(rate: &str) -> f64 {
    let (a, b) = rate.split_once('/').unwrap_or((rate, "1"));
    a.parse::<f64>().unwrap() / b.parse::<f64>().unwrap()
}

fn after(log: &str, key: &str) -> Vec<f64> {
    log.split(key)
        .skip(1)
        .map(|r| {
            r.trim_start()
                .split([' ', '\n', '\r'])
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect()
}

/// The starts of the flashes and of the beeps on the file's own clock, edit lists left aside as
/// Chrome does.
fn marks(f: &Path) -> (Vec<f64>, Vec<f64>) {
    let piece = f.extension().is_some_and(|e| e == "mp4");
    let mut args = vec!["-copyts"];
    if piece {
        args.extend(["-ignore_editlist", "1"]);
    }
    args.extend([
        "-i",
        f.to_str().unwrap(),
        "-map",
        "0:v:0",
        "-map",
        "0:a:0",
        "-vf",
        "blackdetect=d=0.3:pix_th=0.3",
        "-af",
        "silencedetect=n=-20dB:d=0.3",
        "-fps_mode",
        "passthrough",
        "-f",
        "null",
        "-",
    ]);
    let log = ff(&args);
    (after(&log, "black_end:"), after(&log, "silence_end:"))
}

fn check(rate: &str, b_frames: &str, sound: &str, video: VideoMode, start: f64) {
    check_with(rate, b_frames, sound, video, start, false);
}

fn check_with(rate: &str, b_frames: &str, sound: &str, video: VideoMode, start: f64, fdk: bool) {
    let t = tempfile::tempdir().unwrap();
    let input = film(t.path(), rate, b_frames, sound);
    // How the film itself has them: a picture can only flash at the next one after the second.
    let (own_flash, own_beep) = marks(&input);
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let job = JobSpec {
        input,
        video,
        audio: AudioMode::Aac {
            channels: 2,
            bitrate: 192_000,
            max_rate: None,
        },
        audio_pos: 0,
        start_segment: 0,
        start_time: start,
        cuts: vec![4.0, 8.0],
        hw: Hw::None,
        hw_device: PathBuf::new(),
        out_dir: out.clone(),
        burn_sub: None,
        burn_size: None,
        hw_decode: false,
        hw_overlay: false,
        hw_deinterlace: false,
        tone: None,
        low_power: false,
        ass: None,
        deinterlace: false,
        cpu: CpuEnc {
            fdk_aac: fdk,
            ..Default::default()
        },
    };
    let o = Command::new("ffmpeg")
        .args(build_argv(&job))
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let init = fmp4::split(&out.join("0.m4s")).unwrap().init;
    for n in 0..2 {
        let piece = out.join(format!("{n}.m4s"));
        fmp4::align_picture(&piece, fmp4::Form::Plain).unwrap();
        let whole = std::fs::read(&piece).unwrap();
        let s = fmp4::split(&piece).unwrap();
        let mut served = init.clone();
        served.extend(&whole[s.body_start as usize..(s.body_start + s.body_len) as usize]);
        let f = t.path().join(format!("served{n}.mp4"));
        std::fs::write(&f, served).unwrap();
        let (flash, beep) = marks(&f);
        let near = |of: &[f64], t: f64| of.iter().copied().find(|x| (x - t).abs() < 0.4);
        // The end of the piece also ends a dark stretch; only what lies inside counts.
        let end = start + 4.0 * f64::from(n + 1) - 0.1;
        let apart: Vec<(f64, f64)> = flash
            .iter()
            .filter(|f| **f < end)
            .filter_map(|&f| {
                let (b, of, ob) = (near(&beep, f)?, near(&own_flash, f)?, near(&own_beep, f)?);
                Some((((b - f) - (ob - of)) * 1000.0, (f - of) * 1000.0))
            })
            .collect();
        let what = format!(
            "{rate} fps, bf {b_frames}, {sound}, {video:?}, from {start}, piece {n}: (sound from picture, picture from film) in ms {apart:.0?}"
        );
        println!("{what}");
        assert!(apart.len() >= 2, "{what}");
        // Both tracks together may sit a little late against the film: by the start of AAC, which lies 21 ms
        // before zero, and from the beginning also by the delay of two pictures, as no time lies before zero.
        let pictures = if start == 0.0 { 2.0 } else { 0.0 };
        let late = pictures * 1000.0 / fps(rate) + 25.0;
        for (sound, picture) in apart {
            assert!(sound.abs() < 12.0, "sound and picture apart: {what}");
            assert!(
                picture > -12.0 && picture < late,
                "picture off its time: {what}"
            );
        }
    }
}

const H264: VideoMode = VideoMode::H264 {
    max_bitrate: 1_500_000,
    max_height: None,
};

const FILM: &str = "24000/1001";

#[test]
fn a_converted_picture_stays_with_its_sound() {
    if have_ffmpeg() {
        for (rate, sound, start) in [
            ("24", "ac3", 0.0),
            ("24", "ac3", 8.0),
            ("25", "aac", 0.0),
            ("25", "aac", 8.0),
            ("60", "ac3", 8.0),
            (FILM, "ac3", 0.0),
            (FILM, "ac3", 8.0),
            (FILM, "aac", 8.0),
        ] {
            check(rate, "3", sound, H264, start);
        }
    }
}

#[test]
fn a_copied_picture_stays_with_its_sound() {
    if have_ffmpeg() {
        for (rate, b, sound, start) in [
            ("24", "3", "ac3", 0.0),
            ("24", "3", "aac", 8.0),
            ("25", "1", "ac3", 8.0),
            ("60", "3", "aac", 0.0),
            ("25", "0", "ac3", 8.0),
        ] {
            check(rate, b, sound, VideoMode::Copy { hevc: false }, start);
        }
    }
}

/// The image's own ffmpeg has the light encoder, others mostly do not.
#[test]
fn the_light_sound_encoder_keeps_sound_picture_and_cuts() {
    let known = Command::new("ffmpeg").arg("-encoders").output();
    if !known.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("libfdk_aac")) {
        return;
    }
    for start in [0.0, 8.0] {
        check_with("25", "3", "ac3", H264, start, true);
        check_with(FILM, "3", "ac3", H264, start, true);
        check_with(
            "25",
            "0",
            "ac3",
            VideoMode::Copy { hevc: false },
            start,
            true,
        );
    }
}

/// `init` and one piece of an HLS folder, as a player puts them together.
fn check_hls(dir: &Path, piece: &str) {
    let mut served = std::fs::read(dir.join("init.mp4")).unwrap();
    served.extend(std::fs::read(dir.join(piece)).unwrap());
    let f = dir.join("served.mp4");
    std::fs::write(&f, served).unwrap();
    let (flash, beep) = marks(&f);
    println!("{piece}: flash {flash:?} beep {beep:?}");
    let first = flash[0];
    let b = beep.iter().find(|b| (*b - first).abs() < 0.4).unwrap();
    assert!(
        (b - first).abs() < 0.012,
        "sound and picture apart: flash {flash:?} beep {beep:?}"
    );
}

#[test]
fn a_prepared_version_keeps_picture_and_sound_together() {
    if !have_ffmpeg() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("out");
    let level = Level {
        height: 180,
        video_bps: 400_000,
    };
    let spec = LadderSpec {
        input: film(t.path(), "25", "3", "ac3"),
        out_dir: out.clone(),
        levels: vec![level],
        src_width: 320,
        src_height: 180,
        audio_pos: 0,
        hw: Hw::None,
        hw_device: PathBuf::new(),
        hw_decode: false,
        tonemap: None,
    };
    let no = AtomicBool::new(false);
    ladder::run(
        Path::new("ffmpeg"),
        &spec,
        false,
        Duration::from_secs(300),
        &no,
        &no,
    )
    .unwrap();
    for piece in ["00000.m4s", "00003.m4s"] {
        check_hls(&out.join("180p"), piece);
    }
}

#[test]
fn a_station_in_hevc_keeps_picture_and_sound_together() {
    if !have_ffmpeg() {
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let input = film(t.path(), "25", "3", "ac3");
    let ts = t.path().join("station.ts");
    ff(&[
        "-i",
        input.to_str().unwrap(),
        "-c:v",
        "libx265",
        "-preset",
        "ultrafast",
        "-x265-params",
        "bframes=3:keyint=50:min-keyint=50:scenecut=0:log-level=error",
        "-c:a",
        "copy",
        ts.to_str().unwrap(),
    ]);
    let spec = LiveSpec {
        picture: LivePicture::Copy { hevc: true },
        card: None,
        sound: LiveSound::Aac,
        video_pid: None,
        audio_pid: None,
        ts: true,
        first_segment: Some(0),
    };
    let mut c = live_command(Path::new("ffmpeg"), t.path(), &spec).unwrap();
    c.stdin(std::fs::File::open(&ts).unwrap());
    let ok = c.status().unwrap().success();
    let log = std::fs::read_to_string(t.path().join("ffmpeg.log")).unwrap();
    assert!(ok, "{log}");
    check_hls(t.path(), "s1.m4s");
}
