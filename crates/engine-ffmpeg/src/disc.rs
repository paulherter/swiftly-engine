//! DVD folders (`VIDEO_TS`): the VOBs of one title set play as ONE stream through ffmpeg's
//! `concat:` protocol (a byte-wise join of MPEG program stream files, which is how a DVD is
//! laid out). No ISO is mounted. Only absolute server-side paths go in; the protocol is allowed
//! for these jobs only (SECURITY.md 2.6: every other job keeps `file,pipe`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::argv::{JobSpec, build_argv, file_arg};

/// MPEG-PS needs a long look to find every stream of a title (audio tracks and subtitles start
/// late): 100 MiB and 30 s.
pub const DISC_PROBESIZE: &str = "104857600";
pub const DISC_ANALYZEDURATION: &str = "30000000";

/// Most VOBs one title set can have (1 GiB each, up to 9 GB of title).
pub const MAX_PARTS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscError {
    /// No VOB given, or more than [`MAX_PARTS`].
    Parts(usize),
    /// A path that cannot be joined safely: relative, not a `.vob`, or it holds a `|` (the
    /// separator of the `concat:` protocol, which has no escape).
    Path(PathBuf),
}

impl std::fmt::Display for DiscError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiscError::Parts(n) => write!(f, "a title set has 1..={MAX_PARTS} VOBs, got {n}"),
            DiscError::Path(p) => write!(f, "{} cannot be played as part of a disc", p.display()),
        }
    }
}

impl std::error::Error for DiscError {}

fn part_ok(p: &Path) -> bool {
    p.is_absolute()
        && !p.as_os_str().to_string_lossy().contains('|')
        && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("vob"))
}

/// The `-i` value for the VOBs in play order: `concat:file:/a/VTS_01_1.VOB|file:/a/VTS_01_2.VOB`.
pub fn concat_input(parts: &[PathBuf]) -> Result<OsString, DiscError> {
    if parts.is_empty() || parts.len() > MAX_PARTS {
        return Err(DiscError::Parts(parts.len()));
    }
    if let Some(bad) = parts.iter().find(|p| !part_ok(p)) {
        return Err(DiscError::Path(bad.clone()));
    }
    let mut o = OsString::from("concat:");
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            o.push("|");
        }
        o.push(file_arg(p));
    }
    Ok(o)
}

/// The argument vector of an HLS job whose input is a DVD title set. `j.input` is replaced by
/// the joined VOBs; everything else (seek, copy or encode, segments) is [`build_argv`].
pub fn build_disc_argv(j: &JobSpec, parts: &[PathBuf]) -> Result<Vec<OsString>, DiscError> {
    let input = concat_input(parts)?;
    let mut spec = j.clone();
    spec.input = parts[0].clone();
    let mut a = build_argv(&spec);
    let pw = a
        .iter()
        .position(|x| x == "-protocol_whitelist")
        .map(|i| i + 1);
    if let Some(v) = pw.and_then(|i| a.get_mut(i)) {
        *v = OsString::from("file,pipe,concat");
    }
    if let Some(i) = a.iter().position(|x| x == "-i") {
        a[i + 1] = input;
        let opts = [
            "-probesize",
            DISC_PROBESIZE,
            "-analyzeduration",
            DISC_ANALYZEDURATION,
        ];
        for (k, o) in opts.iter().enumerate() {
            a.insert(i + k, OsString::from(o));
        }
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::argv::{AudioMode, Hw, VideoMode};

    fn spec() -> JobSpec {
        JobSpec {
            input: PathBuf::from("/x.vob"),
            video: VideoMode::H264 {
                max_bitrate: 4_000_000,
                max_height: Some(576),
            },
            audio: AudioMode::Aac {
                channels: 2,
                bitrate: 128_000,
                max_rate: None,
            },
            audio_pos: 0,
            start_segment: 0,
            start_time: 0.0,
            cuts: Vec::new(),
            hw: Hw::None,
            hw_device: PathBuf::new(),
            out_dir: PathBuf::from("/cache/t"),
            burn_sub: None,
            burn_size: None,
            hw_decode: false,
            hw_overlay: false,
            hw_deinterlace: false,
            tone: None,
            low_power: false,
            ass: None,
            deinterlace: false,
            cpu: Default::default(),
        }
    }

    fn line(a: &[OsString]) -> String {
        a.iter()
            .map(|x| x.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn two_vobs_join_in_order_and_open_the_concat_protocol() {
        let parts = vec![
            PathBuf::from("/m/Film/VIDEO_TS/VTS_01_1.VOB"),
            PathBuf::from("/m/Film/VIDEO_TS/VTS_01_2.VOB"),
        ];
        let l = line(&build_disc_argv(&spec(), &parts).unwrap());
        let want =
            "-i concat:file:/m/Film/VIDEO_TS/VTS_01_1.VOB|file:/m/Film/VIDEO_TS/VTS_01_2.VOB";
        assert!(l.contains(want), "{l}");
        assert!(l.contains("-protocol_whitelist file,pipe,concat "), "{l}");
        assert!(
            l.contains("-probesize 104857600 -analyzeduration 30000000 -i concat:"),
            "{l}"
        );
        assert!(!l.contains("file:/x.vob"), "{l}");
        // The normal builder keeps `file,pipe` and never mentions concat.
        let plain = line(&build_argv(&spec()));
        assert!(plain.contains("-protocol_whitelist file,pipe ") && !plain.contains("concat"));
    }

    #[test]
    fn unsafe_or_odd_inputs_are_refused() {
        let ok = PathBuf::from("/m/a/VTS_01_1.VOB");
        assert_eq!(concat_input(&[]).unwrap_err(), DiscError::Parts(0));
        assert_eq!(
            concat_input(&vec![ok.clone(); MAX_PARTS + 1]).unwrap_err(),
            DiscError::Parts(MAX_PARTS + 1)
        );
        for bad in ["/m/a|b/VTS_01_1.VOB", "rel/VTS_01_1.VOB", "/m/a/movie.mkv"] {
            let p = PathBuf::from(bad);
            assert_eq!(
                concat_input(&[ok.clone(), p.clone()]).unwrap_err(),
                DiscError::Path(p)
            );
        }
    }
}
