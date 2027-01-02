//! Is another file the same cut of a film? Compared by what is heard: the loudness of a few short pieces over time. Two encodes of
//! one cut rise and fall together at the same places; another cut is shifted somewhere, another language differs where people speak.
//! Only sound is decoded, about a minute and a half per file, so this costs little and is done once per pair.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::argv::{FORMAT_WHITELIST, file_arg, s};

/// Where in the film it listens, in percent of its length. The last one is before the end of the credits.
const PLACES: [i64; 5] = [6, 27, 50, 73, 93];
const PIECE_SECS: i64 = 20;
const RATE: usize = 8000;
/// One loudness value per 10 ms.
const STEP: usize = RATE / 100;
/// The quarter of a second a value is compared with.
const AROUND: usize = 25;
/// How far two files are moved against each other, in steps.
const REACH: i32 = 150;
/// From here on two pieces count as the same sound.
const ALIKE: f32 = 0.9;
/// A player changes between files without a jump up to this shift: less than two pictures.
pub const MAX_SHIFT_MS: i32 = 60;
/// Fewer pieces with something to hear say nothing.
const ENOUGH: usize = 3;

/// What the comparison found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    pub same: bool,
    /// How much later the second file says the same, in ms (only with `same`).
    pub shift_ms: i32,
}
const OTHER: Cut = Cut {
    same: false,
    shift_ms: 0,
};

/// One file and the track to listen to (`0:a:N`).
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub input: &'a Path,
    pub audio_pos: u32,
}

/// The places to listen at, in s. A short film is heard where it is long enough.
fn places(duration_ms: i64) -> Vec<i64> {
    let secs = duration_ms / 1000;
    let mut v: Vec<i64> = PLACES
        .iter()
        .map(|p| (secs * p / 100).min(secs - PIECE_SECS - 1).max(0))
        .collect();
    v.dedup();
    v
}

pub fn build_argv(side: Side<'_>, from_secs: i64) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-nostdin", "-hide_banner", "-loglevel", "error"]
        .map(s)
        .into();
    a.extend(
        [
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            FORMAT_WHITELIST,
            "-vn",
            "-sn",
            "-dn",
            "-ss",
        ]
        .map(s),
    );
    a.extend([s(from_secs.max(0).to_string()), s("-t")]);
    a.extend([s(PIECE_SECS.to_string()), s("-i"), file_arg(side.input)]);
    a.extend([s("-map"), s(format!("0:a:{}", side.audio_pos.min(127)))]);
    // A file may begin a little behind the place it was asked for: then it waits, or the two would seem shifted.
    let even = "aresample=8000:async=1:first_pts=0";
    a.extend(["-ac", "1", "-af", even, "-f", "s16le", "-"].map(s));
    a
}

/// How much louder or quieter every 10 ms are than the quarter of a second around them, as a logarithm. Syllables show in it; that
/// two languages speak in the same scenes does not.
fn envelope(pcm: &[u8]) -> Vec<f32> {
    let loud: Vec<f32> = pcm
        .as_chunks::<{ STEP * 2 }>()
        .0
        .iter()
        .map(|c| {
            let e: f32 = c
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])).powi(2))
                .sum();
            // Below this it is the noise of the encoder.
            (e / STEP as f32 + 900.0).ln()
        })
        .collect();
    loud.windows(AROUND)
        .map(|w| w[AROUND / 2] - w.iter().sum::<f32>() / AROUND as f32)
        .collect()
}

fn correlation(a: &[f32], b: &[f32]) -> Option<f32> {
    let n = a.len().min(b.len());
    if n < 500 {
        return None;
    }
    let (a, b) = (&a[..n], &b[..n]);
    let mean = |v: &[f32]| v.iter().sum::<f32>() / n as f32;
    let (ma, mb) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (x - ma, y - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    // Silence, or one unchanging noise: it fits everywhere and says nothing.
    let quiet = n as f32 * 0.05;
    (aa > quiet && bb > quiet).then(|| ab / (aa * bb).sqrt())
}

/// The best fit of two pieces: how alike, and by how many steps the second one is later.
fn best(a: &[f32], b: &[f32]) -> Option<(f32, i32)> {
    (-REACH..=REACH)
        .filter_map(|d| {
            let k = d.unsigned_abs() as usize;
            let r = if d >= 0 {
                correlation(a, b.get(k..)?)
            } else {
                correlation(a.get(k..)?, b)
            };
            Some((r?, d))
        })
        .max_by(|x, y| x.0.total_cmp(&y.0))
}

/// The verdict over all pieces: every one that says something must fit, at the same small shift.
fn verdict(pieces: &[(Vec<f32>, Vec<f32>)]) -> Cut {
    let found: Vec<(f32, i32)> = pieces.iter().filter_map(|(a, b)| best(a, b)).collect();
    let need = ENOUGH.min(pieces.len());
    if need == 0 || found.len() < need || found.iter().any(|(r, _)| *r < ALIKE) {
        return OTHER;
    }
    let mut shifts: Vec<i32> = found.iter().map(|(_, d)| d * 10).collect();
    shifts.sort_unstable();
    let (low, high) = (shifts[0], shifts[shifts.len() - 1]);
    Cut {
        same: low >= -MAX_SHIFT_MS && high <= MAX_SHIFT_MS && high - low <= MAX_SHIFT_MS,
        shift_ms: shifts[shifts.len() / 2],
    }
}

/// Compares two files of about the same length. `None`: a file could not be read, so nothing is known.
pub fn compare(ffmpeg: &Path, a: Side<'_>, b: Side<'_>, duration_ms: i64) -> Option<Cut> {
    let hear = |side: Side<'_>, at: i64| {
        let mut cmd = Command::new(ffmpeg);
        crate::proc::clean_env(&mut cmd);
        cmd.args(build_argv(side, at));
        let most = RATE * 2 * (PIECE_SECS as usize + 2);
        match crate::keyframes::run_to_end(&mut cmd, Duration::from_secs(60), most, None, None) {
            crate::keyframes::Run::Done(out) => Some(envelope(&out)),
            _ => None,
        }
    };
    let mut pieces = Vec::new();
    for at in places(duration_ms) {
        let pair = (hear(a, at)?, hear(b, at)?);
        // Another cut shows at the first place behind the difference: no need to hear the rest.
        if best(&pair.0, &pair.1).is_some_and(|(r, _)| r < ALIKE) {
            return Some(OTHER);
        }
        pieces.push(pair);
    }
    Some(verdict(&pieces))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invented loudness: changes every 50 ms, different for every `seed`.
    fn sound(seed: u64, steps: usize) -> Vec<f32> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut v = Vec::new();
        while v.len() < steps {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let loud = (x % 1000) as f32 / 100.0;
            v.extend(std::iter::repeat_n(loud, 5));
        }
        v.truncate(steps);
        v
    }
    fn pairs(f: impl Fn(u64) -> (Vec<f32>, Vec<f32>)) -> Vec<(Vec<f32>, Vec<f32>)> {
        (1..=5).map(f).collect()
    }

    #[test]
    fn the_same_sound_is_the_same_cut() {
        let p = pairs(|n| {
            (
                sound(n, 2000),
                sound(n, 2000).iter().map(|x| x * 0.9 + 0.3).collect(),
            )
        });
        let c = verdict(&p);
        assert!(c.same);
        assert_eq!(c.shift_ms, 0);
    }

    #[test]
    fn a_later_start_is_measured_and_too_much_of_it_is_another_cut() {
        let later = |ms: usize| {
            pairs(move |n| {
                let s = sound(n, 2200);
                (s[ms / 10..2000 + ms / 10].to_vec(), s[..2000].to_vec())
            })
        };
        assert_eq!(
            verdict(&later(40)),
            Cut {
                same: true,
                shift_ms: 40
            }
        );
        assert!(!verdict(&later(500)).same);
    }

    #[test]
    fn another_language_or_a_scene_more_is_no_level() {
        // One place with other speech is enough.
        let p = pairs(|n| (sound(n, 2000), sound(if n == 3 { 99 } else { n }, 2000)));
        assert!(!verdict(&p).same);
        // From the middle on everything is half a second later.
        let p = pairs(|n| {
            let s = sound(n, 2200);
            let by = if n > 2 { 50 } else { 0 };
            (s[by..2000 + by].to_vec(), s[..2000].to_vec())
        });
        assert!(!verdict(&p).same);
    }

    #[test]
    fn silence_proves_nothing() {
        assert!(!verdict(&pairs(|_| (vec![4.0; 2000], vec![4.0; 2000]))).same);
        assert!(!verdict(&[]).same);
    }

    #[test]
    fn a_short_film_is_heard_inside_its_length() {
        assert_eq!(places(100_000), [6, 27, 50, 73, 79]);
        assert_eq!(places(10_000), [0]);
    }
}
