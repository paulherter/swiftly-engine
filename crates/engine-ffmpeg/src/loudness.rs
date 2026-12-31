//! Integrated loudness (EBU R128) of one audio file with ffmpeg's `ebur128` filter, for the
//! optional loudness night job. The filter writes its running value as frame metadata; the
//! last `lavfi.r128.I` line is the integrated loudness of the whole file. Only stdout is read.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Output cap: one short line per 100 ms, so a ten-hour file still fits.
const MAX_BYTES: usize = 32 * 1024 * 1024;
/// A file that needs longer than this is given up (a track decodes in seconds).
const LIMIT: Duration = Duration::from_secs(20 * 60);

fn s(x: &str) -> OsString {
    OsString::from(x)
}

pub fn build_argv(input: &Path) -> Vec<OsString> {
    vec![
        s("-nostdin"),
        s("-v"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(crate::argv::AUDIO_FORMAT_WHITELIST),
        s("-i"),
        input.as_os_str().to_owned(),
        s("-map"),
        s("0:a:0"),
        s("-vn"),
        s("-af"),
        s("ebur128=metadata=1,ametadata=mode=print:key=lavfi.r128.I:file=-"),
        s("-f"),
        s("null"),
        s("-"),
    ]
}

/// The last integrated loudness in the metadata output; `None` without one or for silence
/// (-70 LUFS and below, which ebur128 prints for a file without any signal).
pub fn parse_integrated(out: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(out).ok()?;
    let v: f64 = text
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("lavfi.r128.I="))?
        .trim()
        .parse()
        .ok()?;
    (v.is_finite() && v > -60.0).then_some(v)
}

/// Measures one file. Runs under `ionice -c 3` when `low_io`; stopped with `stop`, paused while
/// `pause` is set. `None` when ffmpeg fails, times out or the file has no signal.
pub fn measure(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    stop: &std::sync::atomic::AtomicBool,
    pause: &std::sync::atomic::AtomicBool,
) -> Option<f64> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_argv(input));
    let out =
        crate::keyframes::run_capped_stop(&mut cmd, LIMIT, MAX_BYTES, Some(stop), Some(pause))?;
    parse_integrated(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_integrated_value_counts() {
        let out = b"frame:0 pts:0 pts_time:0\nlavfi.r128.I=-70.0\nframe:1 pts:1\nlavfi.r128.I=-24.31\nframe:2\nlavfi.r128.I=-23.50\n";
        assert_eq!(parse_integrated(out), Some(-23.5));
    }

    #[test]
    fn silence_and_garbage_have_no_value() {
        assert_eq!(parse_integrated(b"lavfi.r128.I=-70.0\n"), None);
        assert_eq!(parse_integrated(b"lavfi.r128.I=-inf\n"), None);
        assert_eq!(parse_integrated(b"nothing\n"), None);
        assert_eq!(parse_integrated(&[0xff, 0xfe]), None);
    }

    #[test]
    fn the_argv_reads_only_the_first_audio_stream() {
        let a = build_argv(Path::new("/m/a.flac"));
        let t: Vec<String> = a.iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert!(t.windows(2).any(|w| w == ["-map", "0:a:0"]));
        assert!(t.contains(&"/m/a.flac".to_owned()));
        assert_eq!(t.last().map(String::as_str), Some("-"));
    }
}
