//! The pre-made HLS ladder of OPT-1: fMP4 HLS, a fixed 2 s GOP, 1080p ~8 Mbit and 720p ~2 Mbit
//! (480p ~1.2 Mbit optional), the winner of the PLAY-AB slow-line test (bench/ab-play/RESULTS.md).
//! One ffmpeg run per level, one after the other, so a paused or stopped job holds one process
//! only. Argument vectors are built here and nowhere else; the media path is `file:<abs>`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::argv::{FORMAT_WHITELIST, Hw, file_arg, hw_input_args, s};
use crate::chain::{decoded_chain, effective_decode, effective_tone, upload};
use crate::tonemap::{self, ToneMap};

/// Fixed GOP and segment length in seconds: every level cuts at the same times, so a player can
/// switch level at any segment edge.
pub const GOP_SECS: u32 = 2;
pub const AUDIO_BPS: u32 = 128_000;
/// A level never gets less than this much room above its video rate for the audio.
const MASTER_HEADROOM: f64 = 1.1;

/// Revision of what the ladder is made of (levels, rates). A stored version with a lower revision
/// is outdated and made again by the night job. Revision 2: 720p at 2 Mbit instead of 3 (G9).
pub const LADDER_REV: u32 = 2;

/// One rung of the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    pub height: u32,
    pub video_bps: u32,
}

impl Level {
    pub const P1080: Level = Level {
        height: 1080,
        video_bps: 8_000_000,
    };
    pub const P720: Level = Level {
        height: 720,
        // 2 Mbit like the 720p rung of Plex: with 128 kbit audio this fits a 3 Mbit line (G9: at
        // 3 Mbit video the rung could never be carried by it, 43 stalls in 30 min).
        video_bps: 2_000_000,
    };
    pub const P480: Level = Level {
        height: 480,
        video_bps: 1_200_000,
    };

    /// Directory name of this level inside the ladder: `720p`.
    pub fn dir_name(self) -> String {
        format!("{}p", self.height)
    }

    /// Declared peak rate of the level in the master playlist.
    pub fn bandwidth(self) -> u32 {
        ((f64::from(self.video_bps) * MASTER_HEADROOM) as u32).saturating_add(AUDIO_BPS)
    }

    fn codecs(self) -> &'static str {
        if self.height > 720 {
            "avc1.640028,mp4a.40.2"
        } else {
            "avc1.64001f,mp4a.40.2"
        }
    }
}

/// Declared rate in kbit/s of the level with this height (video plus audio); 0 for an unknown height.
pub fn level_kbps(height: u32) -> u32 {
    [Level::P1080, Level::P720, Level::P480]
        .into_iter()
        .find(|l| l.height == height)
        .map_or(0, |l| (l.video_bps + AUDIO_BPS) / 1000)
}

/// The levels worth making for a source of this height: never a level the source can not fill
/// (a 576p file gets no 720p). Best first. Empty when the source is too small to gain anything.
///
/// Without a GPU the 1080p rung (8 Mbit, most of the software night) is left out when the
/// original file can serve as the top rung itself: that is an 8-bit H.264 picture, which the
/// master adds as a copy-remux level (`original_level_lines`). A HEVC or 10-bit source has no
/// such rung, so it still gets its own 1080p (reason: a software-only
/// NAS makes about one film a night, the 1080p rung would take most of it).
pub fn levels_for(src_height: u32, with_480: bool, hw: Hw, src_is_h264_8bit: bool) -> Vec<Level> {
    let mut v = Vec::new();
    if src_height >= 1000 && (hw != Hw::None || !src_is_h264_8bit) {
        v.push(Level::P1080);
    }
    if src_height >= 700 {
        v.push(Level::P720);
    }
    if with_480 && src_height >= 470 {
        v.push(Level::P480);
    }
    v
}

/// Rough size of the finished ladder, for the storage cap check before the job starts.
pub fn estimate_bytes(levels: &[Level], duration_secs: f64) -> u64 {
    let bps: u64 = levels
        .iter()
        .map(|l| u64::from(l.video_bps) + u64::from(AUDIO_BPS))
        .sum();
    (duration_secs.max(0.0) * bps as f64 / 8.0 * 1.05) as u64
}

#[derive(Debug, Clone, PartialEq)]
pub struct LadderSpec {
    /// Absolute path resolved by the server from a file row.
    pub input: PathBuf,
    /// Where the ladder is written (`master.m3u8` and one folder per level).
    pub out_dir: PathBuf,
    pub levels: Vec<Level>,
    /// Source picture size, for the widths in the master playlist.
    pub src_width: u32,
    pub src_height: u32,
    /// Index among the audio streams (`0:a:N`).
    pub audio_pos: u32,
    pub hw: Hw,
    pub hw_device: PathBuf,
    /// Decode on the GPU too (only when the hardware report proved this source).
    pub hw_decode: bool,
    /// HDR to SDR filter for an HDR source (`None`: the source is SDR). The copy is SDR.
    pub tonemap: Option<ToneMap>,
}

impl LadderSpec {
    fn width_of(&self, l: Level) -> u32 {
        if self.src_width == 0 || self.src_height == 0 {
            return l.height * 16 / 9 / 2 * 2;
        }
        let w = f64::from(l.height) * f64::from(self.src_width) / f64::from(self.src_height);
        ((w / 2.0).round() as u32).max(1) * 2
    }
}

/// The ffmpeg argument vector (without the program name) for one level.
pub fn level_argv(j: &LadderSpec, l: Level, hw: Hw) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-nostats"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
    ];
    // A GPU tone map needs the matching encoder and GPU frames; else the CPU filter takes over.
    let tone = effective_tone(hw, false, j.tonemap);
    let decode = hw != Hw::None && j.hw_decode && effective_decode(hw, true, false, j.tonemap);
    hw_input_args(hw, &j.hw_device, decode, &mut a);
    a.extend([s("-i"), file_arg(&j.input)]);
    a.extend([
        s("-map"),
        s("0:v:0"),
        s("-map"),
        s(format!("0:a:{}?", j.audio_pos.min(127))),
        s("-sn"),
        s("-dn"),
        s("-map_metadata"),
        s("-1"),
        s("-map_chapters"),
        s("-1"),
    ]);
    let h = l.height;
    let chain = match (decode, tone) {
        (true, t) => decoded_chain(hw, t, Some(h), false),
        (false, Some(t)) => {
            // Software decode: scale, tone map on the CPU, upload; or upload 10-bit and map on the GPU.
            let mut parts = vec![format!("scale=-2:{h}")];
            if t.on_gpu() {
                parts.push(upload(hw, true));
                parts.extend(tonemap::gpu_chain(hw, t, None, false));
            } else {
                parts.push(tonemap::cpu_chain(t, false));
                parts.push(upload(hw, false));
            }
            parts.join(",")
        }
        (false, None) => match hw {
            Hw::Qsv => format!("scale=-2:{h},format=nv12,hwupload=extra_hw_frames=64"),
            Hw::Vaapi => format!("scale=-2:{h},format=nv12,hwupload"),
            Hw::Nvenc => format!("scale=-2:{h},format=nv12,hwupload_cuda"),
            Hw::None => format!("scale=-2:{h},format=yuv420p"),
        },
    };
    a.extend([s("-vf"), s(chain)]);
    let b = l.video_bps.to_string();
    match hw {
        Hw::Qsv => a.extend([s("-c:v"), s("h264_qsv"), s("-preset"), s("medium")]),
        Hw::Vaapi => a.extend([s("-c:v"), s("h264_vaapi")]),
        Hw::Nvenc => a.extend([s("-c:v"), s("h264_nvenc"), s("-preset"), s("p4")]),
        Hw::None => a.extend([
            s("-c:v"),
            s("libx264"),
            s("-preset"),
            s("veryfast"),
            s("-profile:v"),
            s("high"),
            s("-sc_threshold"),
            s("0"),
        ]),
    }
    if hw == Hw::None {
        a.extend(crate::chain::OWN_TIMES.map(s));
    }
    a.extend(crate::chain::forced_idr(hw).map(s));
    a.extend([
        s("-b:v"),
        s(b.clone()),
        s("-maxrate"),
        s(b),
        s("-bufsize"),
        s((u64::from(l.video_bps) * 2).to_string()),
        // The same cut times on every level (also with an encoder that ignores `-g`).
        s("-force_key_frames"),
        s(format!("expr:gte(t,n_forced*{GOP_SECS})")),
        s("-c:a"),
        s("aac"),
        s("-ac"),
        s("2"),
        s("-b:a"),
        s(AUDIO_BPS.to_string()),
    ]);
    let dir = j.out_dir.join(l.dir_name());
    a.extend([
        s("-f"),
        s("hls"),
        s("-hls_time"),
        s(GOP_SECS.to_string()),
        s("-hls_playlist_type"),
        s("vod"),
        s("-hls_segment_type"),
        s("fmp4"),
        // Chrome does not read edit lists: with one, the sound ran some 55 ms ahead of the picture there.
        s("-hls_segment_options"),
        s("use_editlist=0"),
        s("-hls_flags"),
        s("independent_segments"),
        s("-hls_fmp4_init_filename"),
        s("init.mp4"),
        s("-hls_segment_filename"),
        dir.join("%05d.m4s").into_os_string(),
        dir.join("index.m3u8").into_os_string(),
    ]);
    a
}

/// `master.m3u8`: one variant per level, best first, URIs relative to the master.
pub fn master_playlist(j: &LadderSpec) -> String {
    let mut t = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
    for l in &j.levels {
        t.push_str(&format!(
            "#EXT-X-STREAM-INF:BANDWIDTH={},AVERAGE-BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\"\n{}/index.m3u8\n",
            l.bandwidth(),
            u64::from(l.video_bps) + u64::from(AUDIO_BPS),
            j.width_of(*l),
            l.height,
            l.codecs(),
            l.dir_name(),
        ));
    }
    t
}

/// What a finished run reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LadderOutput {
    pub bytes: u64,
    /// At least one level was made in software because the hardware encode failed.
    pub software_fallback: bool,
}

pub fn dir_bytes(dir: &Path) -> u64 {
    let mut n = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        match e.metadata() {
            Ok(m) if m.is_dir() => n += dir_bytes(&e.path()),
            Ok(m) => n += m.len(),
            Err(_) => {}
        }
    }
    n
}

/// Runs one level to the end. `Ok(true)` = finished, `Ok(false)` = ffmpeg failed (the caller may
/// try software), `Err` = stopped or timed out.
fn run_level(
    ffmpeg: &Path,
    args: Vec<OsString>,
    low_io: bool,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<bool, String> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(args);
    let mut child = crate::proc::spawn_group(&mut cmd).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut pauser = crate::proc::Pauser::background();
    loop {
        let paused = pauser.poll(
            &child,
            pause.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst),
        );
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st.success()),
            Ok(None) => {}
            Err(e) => {
                crate::proc::kill_group(&mut child);
                return Err(format!("ffmpeg wait failed: {e}"));
            }
        }
        let why = if stop.load(Ordering::SeqCst) {
            Some("optimize stopped")
        } else if !paused && start.elapsed().saturating_sub(pauser.paused_for()) >= limit {
            Some("optimize ffmpeg timed out")
        } else {
            None
        };
        if let Some(why) = why {
            crate::proc::kill_group(&mut child);
            return Err(why.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Makes the whole ladder in `spec.out_dir` (the caller gives a temporary folder and renames it
/// when this returns). A level whose hardware encode fails is made again in software; `pause`
/// stops the running ffmpeg (SIGSTOP) while anyone plays.
pub fn run(
    ffmpeg: &Path,
    spec: &LadderSpec,
    low_io: bool,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<LadderOutput, String> {
    if spec.levels.is_empty() {
        return Err("no level to make".into());
    }
    let mut fallback = false;
    for l in &spec.levels {
        let dir = spec.out_dir.join(l.dir_name());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut ok = run_level(
            ffmpeg,
            level_argv(spec, *l, spec.hw),
            low_io,
            limit,
            stop,
            pause,
        )?;
        if !ok && spec.hw != Hw::None {
            fallback = true;
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            ok = run_level(
                ffmpeg,
                level_argv(spec, *l, Hw::None),
                low_io,
                limit,
                stop,
                pause,
            )?;
        }
        if !ok || !dir.join("index.m3u8").is_file() {
            return Err(format!("ffmpeg could not make the {} level", l.dir_name()));
        }
    }
    std::fs::write(spec.out_dir.join("master.m3u8"), master_playlist(spec))
        .map_err(|e| e.to_string())?;
    Ok(LadderOutput {
        bytes: dir_bytes(&spec.out_dir),
        software_fallback: fallback,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_the_source_height() {
        let (g, n) = (Hw::Qsv, Hw::None);
        assert_eq!(
            levels_for(2160, false, g, true),
            [Level::P1080, Level::P720]
        );
        assert_eq!(
            levels_for(1080, false, g, true),
            [Level::P1080, Level::P720]
        );
        assert_eq!(levels_for(720, false, g, true), [Level::P720]);
        assert_eq!(levels_for(720, true, g, true), [Level::P720, Level::P480]);
        assert!(levels_for(576, false, g, true).is_empty());
        assert_eq!(levels_for(576, true, g, true), [Level::P480]);
        assert!(levels_for(576, false, n, false).is_empty());
    }

    #[test]
    fn software_only_skips_1080p_when_the_original_is_the_top_rung() {
        let n = Hw::None;
        // 4K HEVC (no original rung): both levels, also on software.
        assert_eq!(
            levels_for(2160, false, n, false),
            [Level::P1080, Level::P720]
        );
        // 1080p H.264 8-bit on software: the original serves as the top rung.
        assert_eq!(levels_for(1080, false, n, true), [Level::P720]);
        // Any GPU keeps both.
        for g in [Hw::Qsv, Hw::Vaapi, Hw::Nvenc] {
            assert_eq!(
                levels_for(1080, false, g, true),
                [Level::P1080, Level::P720]
            );
        }
    }

    #[test]
    fn a_720p_rung_fits_a_3_mbit_line() {
        // Video peak plus audio stays under 3 Mbit, with room for the container.
        const { assert!(Level::P720.video_bps + AUDIO_BPS < 2_500_000) };
        assert_eq!(LADDER_REV, 2);
    }

    #[test]
    fn estimate_covers_every_level() {
        let one = estimate_bytes(&[Level::P720], 3600.0);
        let two = estimate_bytes(&[Level::P1080, Level::P720], 3600.0);
        assert!(two > one * 2);
        // 1 h of 720p at 2.128 Mbit/s plus 5 % container room is about 1.01 GB.
        assert!((950_000_000..1_050_000_000).contains(&one));
    }
}
