//! Intro / recap / outro detection (ZIELE 2a). Stage 0: chapter names. Stage 1: audio
//! fingerprints (ffmpeg's `chromaprint` muxer in its own process) compared across the episodes of
//! one season. The comparison is plain Rust over `u32` sub-fingerprints; a segment is reported
//! only when at least two episodes agree on it (better no button than a wrong one).

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use engine_domain::SegmentKind;

use crate::argv::{FORMAT_WHITELIST, file_arg, s};

/// Chapter names are untrusted: cut before any use.
pub const MAX_NAME: usize = 256;
/// ffmpeg output read at most (SEC-79).
pub const MAX_FP_BYTES: usize = 1 << 20;
/// ffmpeg counts chromaprint's algorithms from 0: 1 is "TEST2", chromaprint's default and the one
/// AcoustID indexes. 2 is "TEST3", which prints about a third as often, so every time measured in
/// [`HOP_SECS`] was wrong.
const FP_ALGORITHM: &str = "1";
/// Seconds one chromaprint ([`FP_ALGORITHM`], 11025 Hz) sub-fingerprint covers: 1365 / 11025.
pub const HOP_SECS: f64 = 1365.0 / 11025.0;
const MAX_HAMMING: u32 = 6;
const MAX_GAP_SECS: f64 = 3.5;
pub const MIN_SECS: f64 = 15.0;
pub const MAX_SECS: f64 = 120.0;
/// Credits run longer than an intro does.
pub const MAX_OUTRO_SECS: f64 = 420.0;
/// Agreement between episodes, seconds.
const AGREE_SECS: f64 = 2.0;
/// Episodes one episode is compared with.
pub const PARTNERS: usize = 4;
/// The windows searched at the start and at the end of an episode, seconds: the second one only
/// when the first shows nothing.
const START_WINDOWS: [u32; 2] = [240, 600];
const END_WINDOWS: [u32; 2] = [180, 450];
/// The two prints of a long window overlap by this much: the last values of a print need the
/// sound behind them.
const OVERLAP_SECS: u32 = 4;
/// A sub-fingerprint looks this far ahead, so the last one that matches lies before the end of the
/// shared sound. Half of it is added: a jump rather lands a moment early than in the story.
const LOOK_AHEAD_SECS: f64 = 1.3;
/// This close to the start or the end of the file a segment reaches it: the last seconds have no
/// print of their own, and players offer "next episode" only for credits that run to the end.
const EDGE_MS: i64 = 5_000;
/// A chapter longer than this is not an intro/recap/outro marker.
const MAX_CHAPTER_MS: i64 = 15 * 60 * 1000;

/// Lower-case words of a chapter title: split at non-alphanumerics and at camelCase humps, so
/// `openCreditStart` is `open credit start` (a plain substring test saw "credits" in
/// "creditStart" and called the opening credits an outro).
fn title_words(t: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for ch in t.chars() {
        if !ch.is_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = ch.is_lowercase();
        cur.extend(ch.to_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// "Ending", "Ending 2", "Ending Theme": the song at the end. "The Ending" or "Happy Ending" is the
/// last scene, and "Defending" is no ending at all.
fn names_the_ending(words: &[String]) -> bool {
    let song = ["theme", "song", "sequence", "animation", "start"];
    words.split_first().is_some_and(|(first, rest)| {
        first
            .strip_prefix("ending")
            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
            && rest
                .iter()
                .all(|w| song.contains(&w.as_str()) || w.chars().all(|c| c.is_ascii_digit()))
    })
}

/// Kind of a chapter by its title, `None` for ordinary chapters.
pub fn classify_chapter(title: &str) -> Option<SegmentKind> {
    let cut: String = title.chars().take(MAX_NAME).collect();
    let t = cut.trim().to_lowercase();
    let words = title_words(cut.trim());
    let word = |w: &[&str]| words.iter().any(|x| w.contains(&x.as_str()));
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let is = |words: &[&str]| words.contains(&t.as_str());
    // "Preview End", "openCreditEnd": the closing marker of a pair, not a segment of its own.
    if words.len() > 1 && words.last().is_some_and(|w| w == "end") {
        return None;
    }
    if has(&[
        "recap",
        "previously",
        "rückblick",
        "rueckblick",
        "zuvor",
        "what happened",
    ]) {
        Some(SegmentKind::Recap)
    } else if has(&[
        "preview",
        "vorschau",
        "next time",
        "coming up",
        "nächste folge",
    ]) {
        Some(SegmentKind::Preview)
    } else if word(&["credit", "credits"]) && word(&["open", "opening", "intro", "vorspann"]) {
        // The credits at the START of an episode are the intro.
        Some(SegmentKind::Intro)
    } else if word(&["outro", "credit", "credits"])
        || has(&["abspann"])
        || is(&["ed"])
        || names_the_ending(&words)
    {
        Some(SegmentKind::Outro)
    } else if has(&["intro", "opening", "vorspann", "title sequence", "theme"])
        || word(&["open"])
        || is(&["op"])
    {
        Some(SegmentKind::Intro)
    } else {
        None
    }
}

/// Whether a chapter-derived segment sits where its kind can be: an intro starts in the first
/// half of the file, an outro in the second. Unknown duration (0) accepts everything.
pub fn plausible_position(kind: SegmentKind, start_ms: i64, duration_ms: i64) -> bool {
    if duration_ms <= 0 {
        return true;
    }
    match kind {
        SegmentKind::Outro => start_ms.saturating_mul(2) >= duration_ms,
        SegmentKind::Intro => start_ms.saturating_mul(2) <= duration_ms,
        _ => true,
    }
}

/// A segment from chapters: `(kind, start_ms, end_ms)`. Chapters of absurd length are skipped.
pub fn from_chapters(chapters: &[(Option<String>, i64, i64)]) -> Vec<(SegmentKind, i64, i64)> {
    chapters
        .iter()
        .filter_map(|(title, start, end)| {
            let kind = classify_chapter(title.as_deref()?)?;
            let (start, end) = (*start.max(&0), *end);
            (end > start && end - start <= MAX_CHAPTER_MS).then_some((kind, start, end))
        })
        .collect()
}

/// ffmpeg argv for the fingerprint of `[from, from+len)` seconds of the first audio stream.
/// Integers only; the input is `file:<abs>`.
pub fn build_fp_argv(input: &Path, from_secs: u32, len_secs: u32) -> Vec<OsString> {
    vec![
        s("-nostdin"),
        s("-hide_banner"),
        s("-loglevel"),
        s("error"),
        s("-protocol_whitelist"),
        s("file,pipe"),
        s("-format_whitelist"),
        s(FORMAT_WHITELIST),
        s("-ss"),
        s(from_secs.to_string()),
        s("-t"),
        s(len_secs.to_string()),
        s("-i"),
        file_arg(input),
        s("-vn"),
        s("-sn"),
        s("-dn"),
        s("-map"),
        s("0:a:0"),
        s("-ac"),
        s("1"),
        s("-ar"),
        s("11025"),
        s("-f"),
        s("chromaprint"),
        s("-algorithm"),
        s(FP_ALGORITHM),
        s("-fp_format"),
        s("raw"),
        s("-"),
    ]
}

/// Seconds of a track the AcoustID fingerprint covers (AcoustID uses at most the first 120 s).
pub const ACOUST_SECS: u32 = 120;
/// Longest text a base64 fingerprint of [`ACOUST_SECS`] can be.
const MAX_B64_BYTES: usize = 64 * 1024;

/// ffmpeg argv for the AcoustID fingerprint: the first [`ACOUST_SECS`] seconds as a compressed
/// base64 text ([`FP_ALGORITHM`], the one AcoustID indexes).
pub fn build_acoustid_argv(input: &Path) -> Vec<OsString> {
    let mut a = build_fp_argv(input, 0, ACOUST_SECS);
    if let Some(i) = a.iter().position(|x| x == "raw") {
        a[i] = s("base64");
    }
    a
}

/// The base64 fingerprint text of the start of one track. `None` when ffmpeg fails, times out or
/// prints something that is not a fingerprint.
pub fn acoustid_fingerprint(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    stop: &std::sync::atomic::AtomicBool,
    pause: &std::sync::atomic::AtomicBool,
) -> Option<String> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_acoustid_argv(input));
    let out = crate::keyframes::run_capped_stop(
        &mut cmd,
        Duration::from_secs(120),
        MAX_B64_BYTES,
        Some(stop),
        Some(pause),
    )?;
    clean_b64(&out)
}

/// The fingerprint text without the line end; `None` unless it is plain base64url.
pub fn clean_b64(out: &[u8]) -> Option<String> {
    let t = std::str::from_utf8(out).ok()?.trim();
    (t.len() >= 16
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'='))
    .then(|| t.to_owned())
}

/// Raw chromaprint output: little-endian `u32` per sub-fingerprint. Trailing bytes are dropped.
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn parse_raw(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks_exact(4)
        .take(MAX_FP_BYTES / 4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// Why there is no fingerprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoPrint {
    /// ffmpeg can not read a sound track here: asking again changes nothing.
    Unreadable,
    /// The run was stopped, took too long or lost its disk: a later one may work.
    CutOff,
}

/// Runs the fingerprint of one window.
pub fn fingerprint(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    from_secs: u32,
    len_secs: u32,
    stop: &std::sync::atomic::AtomicBool,
    pause: &std::sync::atomic::AtomicBool,
) -> Result<Vec<u32>, NoPrint> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_fp_argv(input, from_secs, len_secs));
    let run = crate::keyframes::run_to_end(
        &mut cmd,
        Duration::from_secs(300),
        MAX_FP_BYTES,
        Some(stop),
        Some(pause),
    );
    match run {
        crate::keyframes::Run::Done(out) if out.len() >= 4 => Ok(parse_raw(&out)),
        crate::keyframes::Run::Cut => Err(NoPrint::CutOff),
        _ => Err(NoPrint::Unreadable),
    }
}

/// The part of an episode in which its intro or its credits are searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Second of the file it starts at.
    pub from: u32,
    pub len: u32,
    /// The window that was searched before and is a part of this one.
    done: Option<u32>,
    at_end: bool,
}

impl Window {
    /// The windows of a file of `duration` seconds, the short one first. None goes past the middle:
    /// the theme at the end of a short episode is no intro.
    pub fn of(kind: SegmentKind, duration: u32) -> Vec<Window> {
        let at_end = kind == SegmentKind::Outro;
        let [short, long] =
            if at_end { END_WINDOWS } else { START_WINDOWS }.map(|w| w.min(duration / 2));
        let make = |len: u32, done| Window {
            from: if at_end { duration - len } else { 0 },
            len,
            done,
            at_end,
        };
        let mut v = vec![make(short, None)];
        if long > short + OVERLAP_SECS {
            v.push(make(long, Some(short)));
        }
        v
    }

    /// The print of this window, from `print(from, len)`. What the shorter window has read is asked
    /// for with the same numbers again, so that it comes from the cache and not from the disk.
    pub fn print<E>(
        &self,
        mut print: impl FnMut(u32, u32) -> Result<Vec<u32>, E>,
    ) -> Result<Vec<u32>, E> {
        let Some(done) = self.done else {
            return print(self.from, self.len);
        };
        let new = self.len - done;
        let (mut first, second, at) = if self.at_end {
            let first = print(self.from, new + OVERLAP_SECS)?;
            (first, print(self.from + new, done)?, new)
        } else {
            let at = done - OVERLAP_SECS;
            (print(0, done)?, print(at, new + OVERLAP_SECS)?, at)
        };
        first.resize((f64::from(at) / HOP_SECS).round() as usize, 0);
        first.extend(second);
        Ok(first)
    }

    /// A stretch that begins or ends where the window is cut off goes on behind the cut: its true
    /// length is not known. The start and the end of the file are no cut.
    fn cuts(&self, start: usize, end: usize, len: usize) -> bool {
        let edge = (1.0 / HOP_SECS) as usize;
        if self.at_end {
            self.from > 0 && start <= edge
        } else {
            end + edge >= len
        }
    }
}

/// Start and end in milliseconds of a stretch `(start, end)` seconds into window `w` of a file.
pub fn to_file_ms(w: &Window, (start, end): (f64, f64), duration_ms: i64) -> (i64, i64) {
    let ms = |s: f64| ((f64::from(w.from) + s) * 1000.0) as i64;
    let (start, end) = (ms(start), ms(end + LOOK_AHEAD_SECS));
    (
        if start <= EDGE_MS { 0 } else { start },
        if end >= duration_ms - EDGE_MS {
            duration_ms
        } else {
            end
        },
    )
}

/// True when this ffmpeg lists the `chromaprint` muxer (`ffmpeg -muxers`).
pub fn has_chromaprint(ffmpeg: &Path) -> bool {
    let mut cmd = Command::new(ffmpeg);
    crate::proc::clean_env(&mut cmd);
    cmd.args(["-hide_banner", "-muxers"]);
    crate::keyframes::run_capped(&mut cmd, Duration::from_secs(20), 1 << 20)
        .is_some_and(|o| muxers_list_chromaprint(&String::from_utf8_lossy(&o)))
}

pub fn muxers_list_chromaprint(out: &str) -> bool {
    out.lines()
        .any(|l| l.split_whitespace().nth(1) == Some("chromaprint"))
}

/// A stretch both fingerprints share, in sub-fingerprint indexes of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Common {
    pub a_start: usize,
    pub b_start: usize,
    pub len: usize,
}

impl Common {
    pub fn a_secs(&self) -> (f64, f64) {
        (
            self.a_start as f64 * HOP_SECS,
            (self.a_start + self.len) as f64 * HOP_SECS,
        )
    }
}

fn distinct_enough(v: &[u32]) -> bool {
    let mut d: Vec<u32> = v.to_vec();
    d.sort_unstable();
    d.dedup();
    d.len() * 5 >= v.len()
}

/// A run of matches between two prints: its first and last place, and all of them.
struct Run {
    first: usize,
    last: usize,
    hits: Vec<usize>,
}

impl Run {
    /// Without the ends that match by chance: a few values in a thousand are alike in unrelated
    /// sound, and one of them within the gap would draw the stretch out. At each end half of a
    /// second has to match.
    fn trimmed(&self) -> Option<(usize, usize, usize)> {
        let near = (1.0 / HOP_SECS) as usize;
        let h = &self.hits;
        let half = near / 2;
        let from = (0..h.len()).find(|i| h.get(i + half).is_some_and(|n| n - h[*i] < near))?;
        let to = (half..h.len()).rev().find(|i| h[*i] - h[i - half] < near)?;
        (from < to).then(|| (h[from], h[to], to - from + 1))
    }
}

/// The shared stretch (Hamming <= 6, gaps up to 3.5 s) between two fingerprints that has the most
/// matches and is 15..=`max_secs` long. Runs of near-identical values (silence) do not count, and
/// neither do those where less than half matches.
pub fn best_common(a: &[u32], b: &[u32], max_secs: f64) -> Option<Common> {
    let gap = (MAX_GAP_SECS / HOP_SECS) as usize;
    let min = (MIN_SECS / HOP_SECS).ceil() as usize;
    let max = (max_secs / HOP_SECS) as usize;
    let mut best: Option<(usize, Common)> = None;
    let (la, lb) = (a.len() as isize, b.len() as isize);
    for shift in -(la - 1)..lb {
        // a[i] pairs with b[i + shift]
        let i0 = (-shift).max(0) as usize;
        let i1 = (lb - shift).min(la) as usize;
        let mut run: Option<Run> = None;
        let close = |run: Option<Run>, best: &mut Option<(usize, Common)>| {
            // Most runs are one chance match.
            let Some(run) = run.filter(|r| r.last - r.first + 1 >= min) else {
                return;
            };
            let Some((st, en, hits)) = run.trimmed() else {
                return;
            };
            let len = en - st + 1;
            if (min..=max).contains(&len)
                && hits * 2 >= len
                && best.is_none_or(|(n, _)| hits > n)
                && distinct_enough(&a[st..=en])
            {
                let b_start = (st as isize + shift) as usize;
                *best = Some((
                    hits,
                    Common {
                        a_start: st,
                        b_start,
                        len,
                    },
                ));
            }
        };
        for (i, &av) in a.iter().enumerate().take(i1).skip(i0) {
            let j = (i as isize + shift) as usize;
            if (av ^ b[j]).count_ones() <= MAX_HAMMING {
                match &mut run {
                    Some(r) if i - r.last <= gap => {
                        r.last = i;
                        r.hits.push(i);
                    }
                    _ => {
                        let next = Run {
                            first: i,
                            last: i,
                            hits: vec![i],
                        };
                        close(run.replace(next), &mut best);
                    }
                }
            }
        }
        close(run, &mut best);
    }
    best.map(|(_, c)| c)
}

/// The `(start_secs, end_secs, support)` within its window that an episode shares with the others:
/// `me` and `others` are its print and theirs, each with its window. `support` counts the others
/// that agree. With three others or more two have to agree, with fewer one is enough.
pub fn detect(
    kind: SegmentKind,
    me: (&Window, &[u32]),
    others: &[(Window, Vec<u32>)],
) -> Option<(f64, f64, usize)> {
    let max = if kind == SegmentKind::Outro {
        MAX_OUTRO_SECS
    } else {
        MAX_SECS
    };
    let found: Vec<(f64, f64)> = others
        .iter()
        .filter_map(|(w, fp)| {
            let c = best_common(me.1, fp, max)?;
            let cut = me.0.cuts(c.a_start, c.a_start + c.len, me.1.len())
                || w.cuts(c.b_start, c.b_start + c.len, fp.len());
            (!cut).then(|| c.a_secs())
        })
        .collect();
    // The biggest group of stretches that start and end together wins; its middle is the answer.
    let group = found
        .iter()
        .map(|f| {
            found
                .iter()
                .filter(|o| (o.0 - f.0).abs() <= AGREE_SECS && (o.1 - f.1).abs() <= AGREE_SECS)
                .copied()
                .collect::<Vec<_>>()
        })
        .max_by_key(Vec::len)?;
    let required = if others.len() >= 3 { 2 } else { 1 };
    if group.len() < required {
        return None;
    }
    let middle = |mut v: Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    Some((
        middle(group.iter().map(|g| g.0).collect()),
        middle(group.iter().map(|g| g.1).collect()),
        group.len(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_acoustid_argv_asks_for_base64_of_the_first_two_minutes() {
        let a = build_acoustid_argv(Path::new("/m/a.mp3"));
        assert!(a.windows(2).any(|w| w == ["-fp_format", "base64"]));
        assert!(a.windows(2).any(|w| w == ["-ss", "0"]));
        assert!(a.windows(2).any(|w| w == ["-t", "120"]));
        assert!(!a.iter().any(|x| x == "raw"));
    }

    #[test]
    fn only_plain_base64_counts_as_a_fingerprint() {
        assert_eq!(
            clean_b64(b"AQAAE0mkRFGSKFEi-Bw\n").as_deref(),
            Some("AQAAE0mkRFGSKFEi-Bw")
        );
        assert!(clean_b64(b"").is_none());
        assert!(clean_b64(b"Error: something went wrong").is_none());
    }

    /// Deterministic noise, one `u32` per step.
    fn noise(seed: u64, n: usize) -> Vec<u32> {
        let mut x = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 16) as u32
            })
            .collect()
    }

    /// An "episode": noise with `common` copied in at `at`; every 7th value gets 2 bits flipped.
    fn episode(seed: u64, n: usize, common: &[u32], at: usize) -> Vec<u32> {
        let mut v = noise(seed, n);
        for (k, c) in common.iter().enumerate() {
            v[at + k] = if k % 7 == 0 { c ^ 0b101 } else { *c };
        }
        v
    }

    fn secs(n: f64) -> usize {
        (n / HOP_SECS) as usize
    }

    #[test]
    fn segment_position_must_fit_its_kind() {
        let dur = 3_569_883;
        assert!(!plausible_position(SegmentKind::Outro, 93_010, dur));
        assert!(plausible_position(SegmentKind::Outro, 3_445_400, dur));
        assert!(plausible_position(SegmentKind::Intro, 93_010, dur));
        assert!(!plausible_position(SegmentKind::Intro, 3_445_400, dur));
        assert!(plausible_position(SegmentKind::Outro, 5, 0));
    }

    #[test]
    fn dexter_chapters_give_intro_and_final_outro() {
        // (title, start_ms, end_ms) as engine_media::parse_chapters yields them.
        let ch = [
            ("Preview Start", 5_210, 86_040),
            ("Preview End", 86_040, 93_010),
            ("openCreditStart", 93_010, 144_350),
            ("openCreditEnd", 144_350, 3_445_400),
            ("Credits", 3_445_400, 3_569_883),
        ]
        .map(|(t, s, e)| (Some(t.to_string()), s, e));
        let got = from_chapters(&ch);
        assert_eq!(
            got,
            vec![
                (SegmentKind::Preview, 5_210, 86_040),
                (SegmentKind::Intro, 93_010, 144_350),
                (SegmentKind::Outro, 3_445_400, 3_569_883),
            ]
        );
    }

    /// These took the viewer to the next episode in the middle of the last scene.
    #[test]
    fn a_scene_about_an_ending_is_not_the_credits() {
        for t in [
            "Defending",
            "Defending the Wall",
            "Spending Spree",
            "Attending",
            "The Ending",
            "Happy Ending",
            "Ending It All",
            "Routrobe",
        ] {
            assert_eq!(classify_chapter(t), None, "{t}");
        }
        for t in [
            "Ending",
            "ENDING",
            "Ending 2",
            "Ending2",
            "Ending Theme",
            "ED",
            "Outro",
        ] {
            assert_eq!(classify_chapter(t), Some(SegmentKind::Outro), "{t}");
        }
    }

    #[test]
    fn chapter_names_are_classified() {
        assert_eq!(classify_chapter("Intro"), Some(SegmentKind::Intro));
        assert_eq!(classify_chapter("Vorspann"), Some(SegmentKind::Intro));
        assert_eq!(
            classify_chapter("Opening Credits"),
            Some(SegmentKind::Intro)
        );
        assert_eq!(classify_chapter("End Credits"), Some(SegmentKind::Outro));
        assert_eq!(classify_chapter("Credits"), Some(SegmentKind::Outro));
        // Real Dexter: Resurrection chapter names (ffprobe).
        assert_eq!(
            classify_chapter("Preview Start"),
            Some(SegmentKind::Preview)
        );
        assert_eq!(classify_chapter("Preview End"), None);
        assert_eq!(
            classify_chapter("openCreditStart"),
            Some(SegmentKind::Intro)
        );
        assert_eq!(classify_chapter("openCreditEnd"), None);
        assert_eq!(classify_chapter("OP"), Some(SegmentKind::Intro));
        assert_eq!(classify_chapter("Abspann"), Some(SegmentKind::Outro));
        assert_eq!(classify_chapter("Recap"), Some(SegmentKind::Recap));
        // The teaser for the next episode is a preview, not an intro.
        for t in [
            "Next time on",
            "Next Time on Dexter",
            "Coming Up",
            "Vorschau",
            "Preview",
        ] {
            assert_eq!(classify_chapter(t), Some(SegmentKind::Preview), "{t}");
        }
        assert_eq!(classify_chapter("Previously on"), Some(SegmentKind::Recap));
        assert_eq!(classify_chapter("Chapter 3"), None);
        assert_eq!(classify_chapter("operation"), None);
        let long = format!("{}intro", "x".repeat(MAX_NAME));
        assert_eq!(classify_chapter(&long), None, "names are cut at 256 chars");
    }

    #[test]
    fn chapter_segments_skip_nonsense_lengths() {
        let c = vec![
            (Some("Intro".to_owned()), 10_000, 55_000),
            (Some("Credits".to_owned()), 0, 3 * 3600 * 1000),
            (Some("Intro".to_owned()), 9, 9),
            (None, 0, 10),
        ];
        assert_eq!(
            from_chapters(&c),
            vec![(SegmentKind::Intro, 10_000, 55_000)]
        );
    }

    #[test]
    fn argv_uses_integers_and_the_file_protocol_only() {
        let a: Vec<String> = build_fp_argv(Path::new("/m/x.mkv"), 5, 240)
            .iter()
            .map(|x| x.to_string_lossy().into_owned())
            .collect();
        assert!(a.contains(&"file:/m/x.mkv".to_owned()));
        assert!(a.windows(2).any(|w| w == ["-ss", "5"]));
        assert!(
            a.windows(2)
                .any(|w| w == ["-protocol_whitelist", "file,pipe"])
        );
        assert!(a.windows(2).any(|w| w == ["-f", "chromaprint"]));
        // Counted from 0: this is chromaprint's default, which the times and AcoustID rely on.
        assert!(a.windows(2).any(|w| w == ["-algorithm", "1"]));
    }

    #[test]
    fn raw_output_is_read_little_endian_and_capped() {
        assert_eq!(parse_raw(&[1, 0, 0, 0, 0, 1, 0, 0, 9]), vec![1, 256]);
        assert_eq!(
            parse_raw(&vec![0; MAX_FP_BYTES * 2]).len(),
            MAX_FP_BYTES / 4
        );
    }

    #[test]
    fn the_muxer_list_is_read() {
        assert!(muxers_list_chromaprint(
            " E chromaprint     Chromaprint\n E mp4 MP4\n"
        ));
        assert!(!muxers_list_chromaprint(" E mp4 MP4 chromaprint-like\n"));
    }

    #[test]
    fn a_shared_intro_is_found_at_different_offsets() {
        let intro = noise(99, secs(45.0));
        let a = episode(1, secs(240.0), &intro, secs(60.0));
        let b = episode(2, secs(240.0), &intro, secs(20.0));
        let c = best_common(&a, &b, MAX_SECS).expect("common");
        let (st, en) = c.a_secs();
        assert!((st - 60.0).abs() <= 1.0, "start {st}");
        assert!((en - 105.0).abs() <= 1.0, "end {en}");
        assert!((c.b_start as f64 * HOP_SECS - 20.0).abs() <= 1.0);
    }

    /// One value of the story that is alike by chance does not make the intro longer: the jump would
    /// land in the story.
    #[test]
    fn a_chance_match_behind_the_intro_does_not_draw_it_out() {
        let intro = noise(99, secs(45.0));
        let mut a = episode(1, secs(240.0), &intro, secs(60.0));
        let b = episode(2, secs(240.0), &intro, secs(20.0));
        a[secs(60.0) + intro.len() + 20] = b[secs(20.0) + intro.len() + 20];
        a[secs(60.0) - 20] = b[secs(20.0) - 20];
        let (st, en) = best_common(&a, &b, MAX_SECS).unwrap().a_secs();
        assert!(
            (st - 60.0).abs() <= 0.5 && (en - 105.0).abs() <= 0.5,
            "{st} {en}"
        );
    }

    #[test]
    fn unrelated_episodes_share_nothing() {
        assert!(best_common(&noise(1, secs(240.0)), &noise(2, secs(240.0)), MAX_SECS).is_none());
    }

    #[test]
    fn silence_is_not_an_intro() {
        let a = vec![0_u32; secs(120.0)];
        assert!(best_common(&a, &a, MAX_SECS).is_none());
    }

    #[test]
    fn too_short_and_too_long_stretches_are_ignored() {
        let short = noise(5, secs(8.0));
        let a = episode(1, secs(200.0), &short, 100);
        let b = episode(2, secs(200.0), &short, 300);
        assert!(best_common(&a, &b, MAX_SECS).is_none());
        let long = noise(6, secs(150.0));
        let a = episode(1, secs(400.0), &long, 100);
        let b = episode(2, secs(400.0), &long, 200);
        assert!(best_common(&a, &b, MAX_SECS).is_none());
    }

    /// The window at the start of an episode whose print is `len` values long.
    fn start(len: usize) -> Window {
        Window {
            from: 0,
            len: (len as f64 * HOP_SECS) as u32,
            done: None,
            at_end: false,
        }
    }

    /// What episode `i` shares with the other prints.
    fn search(
        kind: SegmentKind,
        eps: &[(Window, Vec<u32>)],
        i: usize,
    ) -> Option<(f64, f64, usize)> {
        let mut others = eps.to_vec();
        let me = others.remove(i);
        detect(kind, (&me.0, &me.1), &others)
    }

    fn intro_of(prints: Vec<Vec<u32>>, i: usize) -> Option<(f64, f64, usize)> {
        let eps: Vec<_> = prints.into_iter().map(|p| (start(p.len()), p)).collect();
        search(SegmentKind::Intro, &eps, i)
    }

    #[test]
    fn a_season_agrees_on_the_intro_and_a_control_season_on_nothing() {
        let intro = noise(77, secs(40.0));
        let at = |i: u32| 10.0 + 15.0 * f64::from(i);
        let eps: Vec<Vec<u32>> = (0..4)
            .map(|i| episode(10 + u64::from(i), secs(200.0), &intro, secs(at(i))))
            .collect();
        for i in 0..4 {
            let (st, en, n) = intro_of(eps.clone(), i as usize).unwrap();
            let want = at(i);
            assert!(
                (st - want).abs() <= 1.0 && (en - want - 40.0).abs() <= 1.0,
                "{i}: {st} {en}"
            );
            assert_eq!(n, 3);
        }
        let control: Vec<Vec<u32>> = (0..4).map(|i| noise(500 + i, secs(200.0))).collect();
        assert!((0..4).all(|i| intro_of(control.clone(), i).is_none()));
    }

    #[test]
    fn one_episode_alone_gets_nothing() {
        assert!(intro_of(vec![noise(1, 500)], 0).is_none());
    }

    #[test]
    fn two_episodes_are_enough_when_they_agree() {
        let intro = noise(8, secs(30.0));
        let eps = vec![
            episode(1, secs(150.0), &intro, secs(5.0)),
            episode(2, secs(150.0), &intro, secs(25.0)),
        ];
        assert!(intro_of(eps.clone(), 0).is_some() && intro_of(eps, 1).is_some());
    }

    #[test]
    fn a_first_episode_with_its_own_opening_gets_none_and_the_others_theirs() {
        let (own, intro) = (noise(5, secs(50.0)), noise(8, secs(30.0)));
        let mut eps = vec![episode(1, secs(200.0), &own, secs(20.0))];
        eps.extend((2..5).map(|i| episode(i, secs(200.0), &intro, secs(10.0 * i as f64))));
        assert!(intro_of(eps.clone(), 0).is_none());
        for i in 1..4 {
            let (st, ..) = intro_of(eps.clone(), i).unwrap();
            assert!((st - 10.0 * (i + 1) as f64).abs() <= 1.0, "{i}: {st}");
        }
    }

    /// One scene that two episodes share (a look back) is not the intro of four.
    #[test]
    fn what_only_one_of_four_others_shares_is_no_intro() {
        let scene = noise(8, secs(30.0));
        let mut eps: Vec<_> = (3..6).map(|i| noise(i, secs(200.0))).collect();
        eps.push(episode(1, secs(200.0), &scene, secs(20.0)));
        eps.push(episode(2, secs(200.0), &scene, secs(90.0)));
        assert!((0..5).all(|i| intro_of(eps.clone(), i).is_none()));
    }

    #[test]
    fn credits_of_three_minutes_are_found_in_the_long_window() {
        let credits = noise(8, secs(200.0));
        let dur = 2400;
        let windows = Window::of(SegmentKind::Outro, dur);
        assert_eq!(
            windows.iter().map(|w| (w.from, w.len)).collect::<Vec<_>>(),
            [(2220, 180), (1950, 450)]
        );
        // They fill the short window: how long they are can not be seen there.
        let short: Vec<_> = (0..3)
            .map(|_| (windows[0], credits[secs(20.0)..].to_vec()))
            .collect();
        assert!(search(SegmentKind::Outro, &short, 0).is_none());
        let long: Vec<_> = (0..3)
            .map(|i| (windows[1], episode(i, secs(450.0), &credits, secs(249.0))))
            .collect();
        let (st, en, _) = search(SegmentKind::Outro, &long, 0).unwrap();
        let (st, en) = to_file_ms(&windows[1], (st, en), i64::from(dur) * 1000);
        assert!((st - 2_199_000).abs() <= 1000, "{st}");
        assert_eq!(en, 2_400_000, "they run to the end of the file");
        // As an intro this would be far too long.
        assert!(search(SegmentKind::Intro, &long, 0).is_none());
    }

    #[test]
    fn a_scene_after_the_credits_stays() {
        let w = Window::of(SegmentKind::Outro, 2400)[0];
        assert_eq!(
            to_file_ms(&w, (30.0, 90.0), 2_400_000),
            (2_250_000, 2_311_300)
        );
        // An intro right at the start begins with the file.
        let w = Window::of(SegmentKind::Intro, 2400)[0];
        assert_eq!(to_file_ms(&w, (2.0, 40.0), 2_400_000), (0, 41_300));
    }

    #[test]
    fn the_windows_of_a_short_episode_do_not_overlap() {
        for dur in [60, 300, 500, 1300, 3000] {
            let intro = Window::of(SegmentKind::Intro, dur);
            let outro = Window::of(SegmentKind::Outro, dur);
            assert!(
                intro.iter().all(|w| w.from + w.len <= dur / 2),
                "{dur}: {intro:?}"
            );
            assert!(
                outro
                    .iter()
                    .all(|w| w.from >= dur / 2 && w.from + w.len == dur),
                "{dur}: {outro:?}"
            );
        }
        assert_eq!(Window::of(SegmentKind::Intro, 300).len(), 1);
    }

    #[test]
    fn a_long_window_reads_only_what_the_short_one_has_not() {
        // The print of a file is a stretch of one long row of values.
        let whole = noise(3, secs(3000.0) + 50);
        for kind in [SegmentKind::Intro, SegmentKind::Outro] {
            let w = Window::of(kind, 2400);
            let mut asked = Vec::new();
            let mut print = |from: u32, len: u32| -> Result<Vec<u32>, ()> {
                asked.push((from, len));
                let at = |s: u32| (f64::from(s) / HOP_SECS).round() as usize;
                // The end of a real print is missing: nothing lies behind it.
                Ok(whole[at(from)..at(from + len) - secs(2.7)].to_vec())
            };
            w[0].print(&mut print).unwrap();
            let long = w[1].print(&mut print).unwrap();
            let first = (f64::from(w[1].from) / HOP_SECS).round() as usize;
            assert_eq!(long, whole[first..first + long.len()], "{kind:?}");
            assert!((long.len() as f64 * HOP_SECS - f64::from(w[1].len)).abs() < 4.0);
            assert_eq!(
                asked.iter().filter(|a| **a == asked[0]).count(),
                2,
                "from the cache"
            );
            let read: u32 = asked[1..]
                .iter()
                .filter(|a| **a != asked[0])
                .map(|a| a.1)
                .sum();
            assert_eq!(read, w[1].len - w[0].len + OVERLAP_SECS);
        }
    }
}
