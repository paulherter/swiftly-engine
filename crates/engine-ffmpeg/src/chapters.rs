//! One still frame per chapter mark (Jellyfin's chapter images): the frame at the chapter start,
//! scaled to at most 640 px wide, written as a JPEG. Only the chapter times and the media path
//! (a path the scanner stored, never a client path) reach the command line.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use engine_domain::EngineError;

/// Widest chapter picture.
pub const MAX_WIDTH: u32 = 640;

/// The ffmpeg arguments for the frame at `start_ms` of `input`, written to `out` (a `.jpg`).
/// `-ss` before `-i` seeks by keyframe, which is fast and exact enough for a chapter still.
pub fn build_argv(input: &Path, start_ms: i64, out: &Path) -> Vec<OsString> {
    let secs = format!("{:.3}", start_ms.max(0) as f64 / 1000.0);
    let mut a: Vec<OsString> = Vec::new();
    for s in [
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "error",
        // One decoder and one filter thread: a background still never takes more than one core.
        "-threads",
        "1",
        "-filter_threads",
        "1",
        "-protocol_whitelist",
        "file,pipe",
        "-format_whitelist",
        crate::argv::FORMAT_WHITELIST,
        "-ss",
        secs.as_str(),
        "-i",
    ] {
        a.push(s.into());
    }
    a.push(input.as_os_str().to_owned());
    let scale = format!("scale='min({MAX_WIDTH},iw)':-2");
    for s in [
        "-an",
        "-sn",
        "-frames:v",
        "1",
        "-vf",
        scale.as_str(),
        "-q:v",
        "4",
        "-y",
    ] {
        a.push(s.into());
    }
    a.push(out.as_os_str().to_owned());
    a
}

/// Runs one extraction. The frame lands in `out` only when ffmpeg finished with a non-empty file.
/// `stop` ends the run at once; `pause` freezes the process (playback has priority).
#[allow(clippy::too_many_arguments)]
pub fn extract(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    start_ms: i64,
    out: &Path,
    limit: Duration,
    stop: &AtomicBool,
    pause: &AtomicBool,
) -> Result<(), EngineError> {
    let io = |e: std::io::Error| EngineError::Io(e.to_string());
    let tmp = out.with_extension("part.jpg");
    let _ = std::fs::remove_file(&tmp);
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_argv(input, start_ms, &tmp));
    let mut child = crate::proc::spawn_group(&mut cmd).map_err(io)?;
    let start = Instant::now();
    let mut pauser = crate::proc::Pauser::background();
    let status = loop {
        let paused = pauser.poll(
            &child,
            pause.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst),
        );
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {}
            Err(_) => {
                crate::proc::kill_group(&mut child);
                let _ = std::fs::remove_file(&tmp);
                return Err(EngineError::Io("chapter ffmpeg wait failed".into()));
            }
        }
        let why = if stop.load(Ordering::SeqCst) {
            Some("chapter image stopped")
        } else if !paused && start.elapsed().saturating_sub(pauser.paused_for()) >= limit {
            Some("chapter ffmpeg timed out")
        } else {
            None
        };
        if let Some(why) = why {
            crate::proc::kill_group(&mut child);
            let _ = std::fs::remove_file(&tmp);
            return Err(EngineError::Io(why.into()));
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let wrote = std::fs::metadata(&tmp).is_ok_and(|m| m.len() > 0);
    if !status.success() || !wrote {
        let _ = std::fs::remove_file(&tmp);
        return Err(EngineError::Io("chapter ffmpeg produced no frame".into()));
    }
    std::fs::rename(&tmp, out).map_err(io)
}
