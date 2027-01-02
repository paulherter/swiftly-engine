//! BURN-1 with a real ffmpeg: a generated VobSub track (ffmpeg cannot encode PGS, so a bitmap
//! stream is written by hand) is burned into a black clip by the argv the transcoder builds, in
//! software and, when a render node is there, through VAAPI. A burned-in picture is brighter
//! exactly where the subtitle sits and still black elsewhere.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

use engine_ffmpeg::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv};

use crate::common::{can_burn_text, have_ffmpeg};

/// One DVD subpicture: a box of 64 x 16 pixels, left half colour 1 (white), right half colour 2
/// (red), shown at (100, 80) of the track's own 320 x 180 canvas.
fn spu() -> Vec<u8> {
    // One line: a run of 32 pixels of code 1, a run of 32 pixels of code 2. A run of 16..63 is
    // three nibbles `(n << 2) | code`.
    let line = [0x08u8, 0x10, 0x82];
    let field: Vec<u8> = (0..8).flat_map(|_| line).collect();
    let top_at = 4u16;
    let bottom_at = top_at + field.len() as u16;
    let ctrl = bottom_at + field.len() as u16;
    let mut seq1 = vec![0x00, 0x00];
    let seq1_len = 2 + 2 + 1 + 3 + 3 + 7 + 5 + 1;
    seq1.extend((ctrl + seq1_len as u16).to_be_bytes());
    seq1.extend([0x01]); // start display
    seq1.extend([0x03, 0x32, 0x10]); // codes 3,2,1,0 -> palette entries 3,2,1,0
    seq1.extend([0x04, 0xff, 0xf0]); // codes 3,2,1 opaque, code 0 clear
    let (x1, x2, y1, y2) = (100u16, 163u16, 80u16, 95u16);
    seq1.extend([
        0x05,
        (x1 >> 4) as u8,
        (((x1 & 15) << 4) | (x2 >> 8)) as u8,
        (x2 & 255) as u8,
        (y1 >> 4) as u8,
        (((y1 & 15) << 4) | (y2 >> 8)) as u8,
        (y2 & 255) as u8,
    ]);
    seq1.push(0x06);
    seq1.extend(top_at.to_be_bytes());
    seq1.extend(bottom_at.to_be_bytes());
    seq1.push(0xff);
    assert_eq!(seq1.len(), seq1_len);
    let ctrl2 = ctrl + seq1_len as u16;
    let mut seq2 = vec![0x00, 0xc8]; // about 2.3 s later
    seq2.extend(ctrl2.to_be_bytes());
    seq2.extend([0x02, 0xff]); // stop display
    let mut spu = Vec::new();
    spu.extend([0, 0]);
    spu.extend(ctrl.to_be_bytes());
    spu.extend(&field);
    spu.extend(&field);
    spu.extend(seq1);
    spu.extend(seq2);
    let total = spu.len() as u16;
    spu[..2].copy_from_slice(&total.to_be_bytes());
    spu
}

/// `x.idx` and `x.sub` with one subtitle at 1 s.
fn vobsub(dir: &Path, canvas: &str) -> PathBuf {
    let idx = dir.join("burn.idx");
    let palette = (0..16)
        .map(|i| match i {
            1 => "ffffff",
            2 => "ff0000",
            _ => "000000",
        })
        .collect::<Vec<_>>()
        .join(", ");
    std::fs::write(
        &idx,
        format!(
            "# VobSub index file, v7 (do not modify this line!)\nsize: {canvas}\npalette: {palette}\nlangidx: 0\nid: en, index: 0\ntimestamp: 00:00:01:000, filepos: 000000000\n"
        ),
    )
    .unwrap();
    let data = spu();
    let mut sector = vec![0u8; 2048];
    let mut pack = vec![0, 0, 1, 0xba, 0x44, 0, 4, 0, 4, 1, 1, 0x89, 0xc3, 0xf8];
    // PES: private stream 1, PTS of 1 s, substream 0x20.
    let pts: u64 = 90_000;
    let pts_bytes = [
        0x21 | (((pts >> 30) & 7) as u8) << 1,
        ((pts >> 22) & 255) as u8,
        (((pts >> 15) & 127) as u8) << 1 | 1,
        ((pts >> 7) & 255) as u8,
        ((pts & 127) as u8) << 1 | 1,
    ];
    let pes_len = (3 + 5 + 1 + data.len()) as u16;
    pack.extend([0, 0, 1, 0xbd]);
    pack.extend(pes_len.to_be_bytes());
    pack.extend([0x81, 0x80, 0x05]);
    pack.extend(pts_bytes);
    pack.push(0x20);
    pack.extend(&data);
    // Fill the sector with a padding packet so the demuxer finds the next start code.
    let pad = 2048 - pack.len();
    assert!(pad >= 6);
    pack.extend([0, 0, 1, 0xbe]);
    pack.extend(((pad - 6) as u16).to_be_bytes());
    pack.resize(2048, 0xff);
    sector.copy_from_slice(&pack);
    std::fs::write(dir.join("burn.sub"), sector).unwrap();
    idx
}

/// A black clip of `size` with the VobSub track as a second input, muxed to MKV.
fn sample(dir: &Path, size: &str, canvas: &str) -> PathBuf {
    let idx = vobsub(dir, canvas);
    let out = dir.join("sample.mkv");
    let st = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("color=c=black:size={size}:rate=25:duration=4"))
        .arg("-i")
        .arg(&idx)
        .args([
            "-map", "0:v", "-map", "1:s", "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ])
        .args(["-c:s", "copy"])
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "s",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&probe.stdout).trim(),
        "dvd_subtitle"
    );
    out
}

fn spec(
    input: &Path,
    out: &Path,
    hw: Hw,
    burn: Option<u32>,
    burn_size: Option<(u32, u32)>,
) -> JobSpec {
    JobSpec {
        input: input.to_path_buf(),
        video: VideoMode::H264 {
            max_bitrate: 4_000_000,
            max_height: None,
        },
        audio: AudioMode::Copy,
        audio_pos: 0,
        start_segment: 0,
        start_time: 0.0,
        cuts: vec![4.0],
        hw,
        hw_device: PathBuf::from("/dev/dri/renderD128"),
        out_dir: out.to_path_buf(),
        burn_sub: burn,
        burn_size,
        hw_decode: true,
        hw_overlay: false,
        hw_deinterlace: false,
        tone: None,
        low_power: false,
        ass: None,
        deinterlace: false,
        cpu: Default::default(),
    }
}

/// Mean luma of a region (`w:h:x:y`) of the picture at 1.5 s.
fn region_luma(seg: &Path, crop: &str) -> f64 {
    let o = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-ss", "1.5", "-i"])
        .arg(seg)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!(
            "crop={crop},signalstats,metadata=print:key=lavfi.signalstats.YAVG:file=-"
        ))
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .find_map(|l| l.split("YAVG=").nth(1).and_then(|v| v.trim().parse().ok()))
        .unwrap_or(-1.0)
}

fn encode(input: &Path, out: &Path, hw: Hw, burn: Option<u32>, size: (u32, u32)) -> PathBuf {
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out).unwrap();
    let o = Command::new("ffmpeg")
        .args(build_argv(&spec(input, out, hw, burn, burn.map(|_| size))))
        .current_dir(out)
        .env_remove("LD_PRELOAD")
        .output()
        .unwrap();
    let seg = out.join("0.m4s");
    assert!(
        o.status.success() && seg.exists(),
        "{:?} {}",
        hw,
        String::from_utf8_lossy(&o.stderr)
    );
    seg
}

/// `scale` is how much bigger the video is than the track's canvas.
fn check(hw: Hw, size: &str, canvas: &str, scale: u32) {
    let dir = tempfile::tempdir().unwrap();
    let keep = std::env::var_os("BURNIN_KEEP").is_some();
    let input = sample(dir.path(), size, canvas);
    let px = (320 * scale, 180 * scale);
    let plain = encode(&input, &dir.path().join("plain"), hw, None, px);
    let burned = encode(&input, &dir.path().join("burned"), hw, Some(0), px);
    let (x, y, w, h) = (104 * scale, 82 * scale, 56 * scale, 12 * scale);
    let at_box = format!("{w}:{h}:{x}:{y}");
    let far = format!("{}:{}:0:0", 90 * scale, 60 * scale);
    assert!(region_luma(&plain, &at_box) < 20.0, "plain {hw:?} {size}");
    if keep {
        println!("kept {}", dir.path().display());
        std::mem::forget(dir);
    }
    let lit = region_luma(&burned, &at_box);
    assert!(
        lit > 40.0,
        "{hw:?} {size} {canvas}: the box is not in the picture (luma {lit})"
    );
    assert!(
        region_luma(&burned, &far) < 20.0,
        "{hw:?} {size} {canvas}: stray picture"
    );
}

#[test]
fn a_bitmap_track_is_burned_in_by_software() {
    if !have_ffmpeg() {
        return;
    }
    check(Hw::None, "320x180", "320x180", 1);
}

#[test]
fn a_bitmap_track_on_a_bigger_picture_is_scaled_to_it() {
    if !have_ffmpeg() {
        return;
    }
    // Discs carry 720 x 480 tracks for pictures of any size: the burn-in must scale the track.
    check(Hw::None, "640x360", "320x180", 2);
}

#[test]
fn a_bitmap_track_is_burned_in_through_vaapi() {
    if !have_ffmpeg() || !Path::new("/dev/dri/renderD128").exists() {
        return;
    }
    check(Hw::Vaapi, "320x180", "320x180", 1);
    check(Hw::Vaapi, "640x360", "320x180", 2);
}

/// Segment `n` (6 s each) of a black clip of `secs` with one text cue, burned in.
fn burned_text(secs: u32, cue: &str, n: u32) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let srt = dir.path().join("t.srt");
    std::fs::write(&srt, format!("1\n{cue}\nHELLO BURNED WORLD\n")).unwrap();
    let input = dir.path().join("text.mkv");
    let st = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!(
            "color=c=black:size=640x360:rate=25:duration={secs}"
        ))
        .arg("-i")
        .arg(&srt)
        .args([
            "-map", "0:v", "-map", "1:s", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:s", "srt",
        ])
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::os::unix::fs::symlink(&input, out.join("src.mkv")).unwrap();
    std::fs::create_dir_all(out.join("fonts")).unwrap();
    let mut j = spec(&input, &out, Hw::None, None, None);
    j.ass = Some(engine_ffmpeg::AssBurn { sub_pos: 0 });
    j.start_segment = n;
    j.start_time = f64::from(n * 6);
    j.cuts = vec![6.0];
    let o = Command::new("ffmpeg")
        .args(build_argv(&j))
        .current_dir(&out)
        .env_remove("LD_PRELOAD")
        .output()
        .unwrap();
    let seg = out.join(format!("{n}.m4s"));
    assert!(
        o.status.success() && seg.exists(),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    (dir, seg)
}

/// A text track of the file (SRT here, not only ASS) goes through the same `subtitles=` burn-in.
#[test]
fn a_text_track_inside_the_file_is_burned_in() {
    if !have_ffmpeg() || !can_burn_text() {
        return;
    }
    let (_dir, seg) = burned_text(4, "00:00:01,000 --> 00:00:03,000", 0);
    // Text sits in the lower third; the top stays black.
    assert!(
        region_luma(&seg, "640:120:0:240") > 17.0,
        "no text in the picture"
    );
    assert!(region_luma(&seg, "640:120:0:0") < 17.0, "stray picture");
}

/// A film continued in the middle shows the lines of that place, not those of its beginning.
#[test]
fn a_burned_in_text_track_keeps_its_time_after_a_seek() {
    if !have_ffmpeg() || !can_burn_text() {
        return;
    }
    let (_dir, seg) = burned_text(12, "00:00:07,000 --> 00:00:09,000", 1);
    assert!(
        region_luma(&seg, "640:120:0:240") > 17.0,
        "the line at 7 s is missing"
    );
    let (_dir, seg) = burned_text(12, "00:00:01,000 --> 00:00:03,000", 1);
    assert!(
        region_luma(&seg, "640:120:0:240") < 17.0,
        "a line of the beginning shows after the seek"
    );
}
