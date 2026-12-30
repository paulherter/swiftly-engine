//! Intro / recap / outro detection (ZIELE 2a). Stage 0: chapter names. Stage 1: audio
//! fingerprints (ffmpeg's `chromaprint` muxer in its own process) compared across the episodes of
//! one season. The comparison is plain Rust over `u32` sub-fingerprints; a segment is reported
//! only when at least two episodes agree on it (better no button than a wrong one).

use std::collections::HashMap;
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
/// Agreement between episodes, seconds.
const AGREE_SECS: f64 = 1.0;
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
    } else if has(&["outro", "abspann", "ending"]) || word(&["credit", "credits"]) || is(&["ed"]) {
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

/// Runs the fingerprint of one window. `None` when ffmpeg fails, times out or prints too much.
pub fn fingerprint(
    ffmpeg: &Path,
    low_io: bool,
    input: &Path,
    from_secs: u32,
    len_secs: u32,
    stop: &std::sync::atomic::AtomicBool,
    pause: &std::sync::atomic::AtomicBool,
) -> Option<Vec<u32>> {
    let mut cmd = if low_io {
        let mut c = Command::new("ionice");
        c.args(["-c", "3"]).arg(ffmpeg);
        c
    } else {
        Command::new(ffmpeg)
    };
    crate::proc::clean_env(&mut cmd);
    cmd.args(build_fp_argv(input, from_secs, len_secs));
    let out = crate::keyframes::run_capped_stop(
        &mut cmd,
        Duration::from_secs(300),
        MAX_FP_BYTES,
        Some(stop),
        Some(pause),
    )?;
    let fp = parse_raw(&out);
    (!fp.is_empty()).then_some(fp)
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

/// The longest shared stretch (Hamming <= 6, gaps up to 3.5 s) between two fingerprints that is
/// 15..=120 s long. Runs of near-identical values (silence) do not count.
pub fn best_common(a: &[u32], b: &[u32]) -> Option<Common> {
    let gap = (MAX_GAP_SECS / HOP_SECS) as usize;
    let min = (MIN_SECS / HOP_SECS).ceil() as usize;
    let max = (MAX_SECS / HOP_SECS) as usize;
    let mut best: Option<Common> = None;
    let (la, lb) = (a.len() as isize, b.len() as isize);
    for shift in -(la - 1)..lb {
        // a[i] pairs with b[i + shift]
        let i0 = (-shift).max(0) as usize;
        let i1 = (lb - shift).min(la) as usize;
        let mut run: Option<(usize, usize)> = None; // first and last matching index
        let close = |run: Option<(usize, usize)>, best: &mut Option<Common>| {
            if let Some((st, en)) = run {
                let len = en - st + 1;
                let b_start = (st as isize + shift) as usize;
                if (min..=max).contains(&len)
                    && best.is_none_or(|x| len > x.len)
                    && distinct_enough(&a[st..=en])
                {
                    *best = Some(Common {
                        a_start: st,
                        b_start,
                        len,
                    });
                }
            }
        };
        for (i, &av) in a.iter().enumerate().take(i1).skip(i0) {
            let j = (i as isize + shift) as usize;
            if (av ^ b[j]).count_ones() <= MAX_HAMMING {
                run = match run {
                    Some((st, en)) if i - en <= gap => Some((st, i)),
                    other => {
                        close(other, &mut best);
                        Some((i, i))
                    }
                };
            }
        }
        close(run, &mut best);
    }
    best
}

/// One window's fingerprints of a season: `(episode key, fingerprint)`.
pub type SeasonFps<K> = Vec<(K, Vec<u32>)>;

/// Per episode, the stretch (start_secs, end_secs, support) at least two episodes agree on.
/// `support` counts the partners that agree. Episodes without agreement are absent.
pub fn detect_season<K: Clone + Eq + std::hash::Hash>(
    eps: &SeasonFps<K>,
) -> HashMap<K, (f64, f64, usize)> {
    let mut out = HashMap::new();
    if eps.len() < 2 {
        return out;
    }
    for (i, (key, fa)) in eps.iter().enumerate() {
        let mut found: Vec<(f64, f64)> = Vec::new();
        let partners: Vec<usize> = (0..eps.len()).filter(|j| *j != i).take(4).collect();
        for &j in &partners {
            if let Some(c) = best_common(fa, &eps[j].1) {
                found.push(c.a_secs());
            }
        }
        // A group of stretches within +-1 s on both ends; the biggest group wins.
        let best = found
            .iter()
            .map(|f| {
                let g: Vec<&(f64, f64)> = found
                    .iter()
                    .filter(|o| (o.0 - f.0).abs() <= AGREE_SECS && (o.1 - f.1).abs() <= AGREE_SECS)
                    .collect();
                (g.len(), *f)
            })
            .max_by_key(|g| g.0);
        let required = if partners.len() >= 3 { 2 } else { 1 };
        if let Some((n, (st, en))) = best
            && n >= required
        {
            out.insert(key.clone(), (st, en, n));
        }
    }
    out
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
        let c = best_common(&a, &b).expect("common");
        let (st, en) = c.a_secs();
        assert!((st - 60.0).abs() <= 1.0, "start {st}");
        assert!((en - 105.0).abs() <= 1.0, "end {en}");
        assert!((c.b_start as f64 * HOP_SECS - 20.0).abs() <= 1.0);
    }

    #[test]
    fn unrelated_episodes_share_nothing() {
        assert!(best_common(&noise(1, secs(240.0)), &noise(2, secs(240.0))).is_none());
    }

    #[test]
    fn silence_is_not_an_intro() {
        let a = vec![0_u32; secs(120.0)];
        assert!(best_common(&a, &a).is_none());
    }

    #[test]
    fn too_short_and_too_long_stretches_are_ignored() {
        let short = noise(5, secs(8.0));
        let a = episode(1, secs(200.0), &short, 100);
        let b = episode(2, secs(200.0), &short, 300);
        assert!(best_common(&a, &b).is_none());
        let long = noise(6, secs(150.0));
        let a = episode(1, secs(400.0), &long, 100);
        let b = episode(2, secs(400.0), &long, 200);
        assert!(best_common(&a, &b).is_none());
    }

    #[test]
    fn a_season_agrees_on_the_intro_and_a_control_season_on_nothing() {
        let intro = noise(77, secs(40.0));
        let eps: SeasonFps<u32> = (0..4)
            .map(|i| {
                (
                    i,
                    episode(
                        10 + u64::from(i),
                        secs(200.0),
                        &intro,
                        secs(10.0 + 15.0 * f64::from(i)),
                    ),
                )
            })
            .collect();
        let got = detect_season(&eps);
        assert_eq!(got.len(), 4);
        for (i, (st, en, n)) in got {
            let want = 10.0 + 15.0 * f64::from(i);
            assert!(
                (st - want).abs() <= 1.0 && (en - want - 40.0).abs() <= 1.0,
                "{i}: {st} {en}"
            );
            assert!(n >= 2);
        }
        let control: SeasonFps<u32> = (0..4)
            .map(|i| (i, noise(500 + u64::from(i), secs(200.0))))
            .collect();
        assert!(detect_season(&control).is_empty());
    }

    #[test]
    fn one_episode_alone_gets_nothing() {
        assert!(detect_season(&vec![(1_u32, noise(1, 500))]).is_empty());
    }

    #[test]
    fn two_episodes_are_enough_when_they_agree() {
        let intro = noise(8, secs(30.0));
        let eps: SeasonFps<u32> = vec![
            (1, episode(1, secs(150.0), &intro, secs(5.0))),
            (2, episode(2, secs(150.0), &intro, secs(25.0))),
        ];
        assert_eq!(detect_season(&eps).len(), 2);
    }
}
