//! Title extraction from a file stem: year, junk words, editions, 3D, parts.

use crate::text::{
    Tok, boundary_after, boundary_before, has_alnum, is_digits, lower_chars, parse_num, slice,
    tokenize,
};

pub(crate) struct CleanOpts {
    /// Look for a year token (off for episode titles).
    pub find_year: bool,
    /// The first token never counts as junk (a movie called "Multi").
    pub exempt_first: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Cleaned {
    pub title: String,
    pub year: Option<u16>,
    pub edition: Option<String>,
    pub is_3d: bool,
    pub part: Option<u32>,
    /// Char index where the part keyword starts.
    pub part_start: Option<usize>,
    pub extra_suffix: bool,
}

const JUNK: &[&str] = &[
    "3d",
    "sbs",
    "tab",
    "hsbs",
    "htab",
    "fsbs",
    "ftab",
    "mvc",
    "sbs3d",
    "hdr",
    "hdr10",
    "hdr10plus",
    "hlg",
    "dv",
    "dovi",
    "hdc",
    "uhd",
    "ultrahd",
    "4k",
    "8k",
    "ac3",
    "eac3",
    "dd",
    "ddp",
    "dd5",
    "ddp5",
    "dd2",
    "aac",
    "aac2",
    "dts",
    "dtshd",
    "dtsx",
    "truehd",
    "atmos",
    "flac",
    "opus",
    "divx",
    "divx5",
    "xvid",
    "xvidvd",
    "dvdrip",
    "dvdscr",
    "dvdscreener",
    "screener",
    "dvdivx",
    "dvdr",
    "dvd",
    "hddvd",
    "cam",
    "hdcam",
    "hdts",
    "telesync",
    "telecine",
    "hdtv",
    "hdrip",
    "hdtvrip",
    "tvrip",
    "pdtv",
    "dsr",
    "dsrip",
    "bdrip",
    "brrip",
    "bluray",
    "bdr",
    "bd25",
    "bd50",
    "remux",
    "webrip",
    "webdl",
    "hevc",
    "avc",
    "av1",
    "x264",
    "x265",
    "h264",
    "h265",
    "vhs",
    "10bit",
    "8bit",
    "12bit",
    "multi",
    "proper",
    "repack",
    "rerip",
    "internal",
    "stv",
    "nfofix",
    "ntsc",
    "pal",
    "hrhd",
    "hrhdtv",
    "german",
    "dutch",
    "swedish",
    "french",
    "truefrench",
    "vostfr",
    "english",
    "dubbed",
    "subbed",
    "multisubs",
    "subs",
    "ger",
    "eng",
    "nf",
    "amzn",
    "dsnp",
    "atvp",
    "hmax",
    "ws",
    "dl",
    "limited",
];

/// Junk words that can be part of a real title when they come before the year.
const SOFT_JUNK: &[&str] = &[
    "german", "dutch", "swedish", "french", "english", "ger", "eng", "limited",
];

const THREE_D: &[&str] = &[
    "3d", "sbs", "tab", "hsbs", "htab", "fsbs", "ftab", "mvc", "sbs3d",
];

/// (token phrase, canonical name). Longest phrase first at a position.
const EDITIONS: &[(&[&str], &str)] = &[
    (&["directors", "cut"], "Director's Cut"),
    (&["directors", "edition"], "Director's Cut"),
    (&["extended", "cut"], "Extended"),
    (&["extended", "edition"], "Extended"),
    (&["extended", "version"], "Extended"),
    (&["extended"], "Extended"),
    (&["erweiterte", "fassung"], "Extended"),
    (&["theatrical", "cut"], "Theatrical"),
    (&["theatrical", "edition"], "Theatrical"),
    (&["theatrical"], "Theatrical"),
    (&["kinofassung"], "Theatrical"),
    (&["unrated"], "Unrated"),
    (&["uncut"], "Uncut"),
    (&["remastered"], "Remastered"),
    (&["final", "cut"], "Final Cut"),
    (&["imax"], "IMAX"),
    (&["special", "edition"], "Special Edition"),
    (&["ultimate", "edition"], "Ultimate Edition"),
    (&["ultimate", "cut"], "Ultimate Cut"),
    (&["collectors", "edition"], "Collector's Edition"),
    (&["anniversary", "edition"], "Anniversary Edition"),
    (&["international", "cut"], "International Cut"),
    (&["open", "matte"], "Open Matte"),
    (&["redux"], "Redux"),
    (&["restored"], "Restored"),
    (&["criterion"], "Criterion"),
];

const EXTRA_WORDS: &[&str] = &[
    "trailer",
    "sample",
    "scene",
    "clip",
    "interview",
    "behindthescenes",
    "deleted",
    "deletedscene",
    "featurette",
    "short",
    "extra",
    "other",
];

const PART_WORDS: &[&str] = &["cd", "dvd", "part", "pt", "disc", "disk"];

fn is_year_tok(t: &Tok) -> Option<u16> {
    if is_digits(&t.lower, 4, 4) {
        let v = parse_num(&t.lower)?;
        if (1900..=crate::text::MAX_YEAR).contains(&v) {
            return u16::try_from(v).ok();
        }
    }
    None
}

fn is_resolution(w: &str) -> bool {
    let b = w.as_bytes();
    if b.len() >= 4
        && b.len() <= 5
        && matches!(b[b.len() - 1], b'p' | b'i')
        && w[..w.len() - 1].bytes().all(|x| x.is_ascii_digit())
    {
        return matches!(
            &w[..w.len() - 1],
            "240" | "360" | "480" | "540" | "576" | "720" | "1080" | "1440" | "2160" | "4320"
        );
    }
    if let Some((a, c)) = w.split_once('x') {
        return is_digits(a, 3, 4) && is_digits(c, 3, 4);
    }
    false
}

/// Number of tokens a junk marker at `i` spans (0 = not junk).
fn junk_len(toks: &[Tok], i: usize) -> usize {
    let w = toks[i].lower.as_str();
    let next = toks.get(i + 1).map(|t| t.lower.as_str());
    match (w, next) {
        ("web", Some("dl" | "rip")) | ("blu", Some("ray")) | ("dts", Some("hd")) => return 2,
        ("h" | "x", Some("264" | "265")) => return 2,
        _ => {}
    }
    if JUNK.contains(&w) || is_resolution(w) {
        1
    } else {
        0
    }
}

/// `cd1`, `part2`, `disc 2`, `parta`: (number, tokens used).
fn part_at(toks: &[Tok], chars: &[char], i: usize) -> Option<(u32, usize)> {
    let w = toks[i].lower.as_str();
    for kw in PART_WORDS {
        if let Some(rest) = w.strip_prefix(kw) {
            if rest.is_empty() {
                let n = toks.get(i + 1)?;
                // only blanks, dots, underscores or a dash between keyword and number
                let gap = slice(chars, toks[i].end, n.start);
                if !gap.chars().all(|c| matches!(c, ' ' | '.' | '_' | '-')) {
                    return None;
                }
                if is_digits(&n.lower, 1, 2) {
                    let v = parse_num(&n.lower)?;
                    return (v >= 1).then_some((v, 2));
                }
                let b = n.lower.as_bytes();
                if b.len() == 1 && (b'a'..=b'd').contains(&b[0]) {
                    return Some((u32::from(b[0] - b'a') + 1, 2));
                }
                return None;
            }
            if is_digits(rest, 1, 2) {
                let v = parse_num(rest)?;
                return (v >= 1).then_some((v, 1));
            }
            let b = rest.as_bytes();
            if b.len() == 1 && (b'a'..=b'd').contains(&b[0]) {
                return Some((u32::from(b[0] - b'a') + 1, 1));
            }
        }
    }
    None
}

fn edition_at(toks: &[Tok], i: usize) -> Option<(&'static str, usize)> {
    let mut best: Option<(&'static str, usize)> = None;
    for (phrase, name) in EDITIONS {
        if i + phrase.len() <= toks.len()
            && phrase
                .iter()
                .enumerate()
                .all(|(k, w)| toks[i + k].lower == *w)
            && best.is_none_or(|(_, l)| phrase.len() > l)
        {
            best = Some((name, phrase.len()));
        }
    }
    best
}

/// Does a date like `2023-07-14` or `14.11.1996` contain token `i`?
fn in_date(toks: &[Tok], chars: &[char], i: usize) -> bool {
    let num2 = |t: &Tok| is_digits(&t.lower, 1, 2);
    let sep_ok = |a: &Tok, b: &Tok| {
        let g = slice(chars, a.end, b.start);
        g.chars().count() == 1 && g.chars().all(|c| matches!(c, '-' | '.' | '_'))
    };
    if i + 2 < toks.len()
        && num2(&toks[i + 1])
        && num2(&toks[i + 2])
        && sep_ok(&toks[i], &toks[i + 1])
        && sep_ok(&toks[i + 1], &toks[i + 2])
    {
        return true;
    }
    i >= 2
        && num2(&toks[i - 1])
        && num2(&toks[i - 2])
        && sep_ok(&toks[i - 2], &toks[i - 1])
        && sep_ok(&toks[i - 1], &toks[i])
}

/// End of leading `[group]` blocks, only when real text follows.
fn leading_groups_end(chars: &[char]) -> usize {
    let mut i = 0;
    loop {
        while i < chars.len() && chars[i] == ' ' {
            i += 1;
        }
        if i < chars.len()
            && chars[i] == '['
            && let Some(off) = chars[i..].iter().position(|&c| c == ']')
        {
            let after = i + off + 1;
            if has_alnum(&chars[after..]) {
                i = after;
                continue;
            }
        }
        return i;
    }
}

fn strip_trailing_digit_group(mut title: String) -> String {
    loop {
        let t = title.trim_end();
        let cs: Vec<char> = t.chars().collect();
        let Some(&last) = cs.last() else { return title };
        let open = match last {
            ']' => '[',
            ')' => '(',
            _ => return title,
        };
        let Some(pos) = cs.iter().rposition(|&c| c == open) else {
            return title;
        };
        let inner: String = cs[pos + 1..cs.len() - 1].iter().collect();
        if !is_digits(&inner, 1, 6) || pos == 0 {
            return title;
        }
        title = cs[..pos].iter().collect();
    }
}

pub(crate) fn clean_title(input: &str, opts: &CleanOpts) -> Cleaned {
    let chars: Vec<char> = input.chars().collect();
    let lead = leading_groups_end(&chars);
    let toks: Vec<Tok> = tokenize(&chars)
        .into_iter()
        .filter(|t| t.start >= lead)
        .collect();
    let first_ok = usize::from(opts.exempt_first);
    let mut out = Cleaned::default();
    if toks.is_empty() {
        return out;
    }
    let is_part_tok = |i: usize| part_at(&toks, &chars, i).is_some();
    // The first token is exempt from junk unless it is itself a part marker ("CD1").
    let junk_from = if opts.exempt_first && is_part_tok(0) {
        0
    } else {
        first_ok
    };

    // First junk marker (part markers are handled separately below).
    let mut junk_idx: Option<usize> = None;
    let mut i = junk_from;
    while i < toks.len() {
        let n = junk_len(&toks, i);
        if n > 0 {
            junk_idx = Some(i);
            break;
        }
        i += 1;
    }
    let mut junk_start = junk_idx.map_or(chars.len(), |k| toks[k].start);

    // Trailing extra suffix: "-trailer", ".sample", " - featurette2".
    let mut extra_start: Option<usize> = None;
    if let Some(last) = toks.last() {
        let w = last.lower.trim_end_matches(|c: char| c.is_ascii_digit());
        let idx = toks.len() - 1;
        if idx >= 1 && EXTRA_WORDS.contains(&w) {
            let mut k = last.start;
            while k > 0 && chars[k - 1] == ' ' {
                k -= 1;
            }
            if k > 0 && matches!(chars[k - 1], '-' | '.' | '_') {
                extra_start = Some(last.start);
                out.extra_suffix = true;
            }
        }
    }

    // Year.
    let mut year_tok: Option<usize> = None;
    if opts.find_year {
        let cands: Vec<(usize, bool)> = (0..toks.len())
            .filter(|&k| is_year_tok(&toks[k]).is_some() && !in_date(&toks, &chars, k))
            .map(|k| {
                let t = &toks[k];
                let br = t.start > 0
                    && matches!(chars[t.start - 1], '(' | '[')
                    && t.end < chars.len()
                    && matches!(chars[t.end], ')' | ']');
                (k, br)
            })
            .filter(|&(k, br)| {
                let cut = if br { toks[k].start - 1 } else { toks[k].start };
                has_alnum(&chars[lead..cut])
            })
            .collect();
        year_tok = cands
            .iter()
            .rev()
            .find(|c| c.1)
            .or_else(|| cands.iter().rev().find(|c| toks[c.0].start < junk_start))
            .or_else(|| cands.iter().find(|c| toks[c.0].start >= junk_start))
            .map(|c| c.0);
    }
    if let Some(k) = year_tok {
        out.year = is_year_tok(&toks[k]);
    }
    let year_start = year_tok.map(|k| {
        let t = &toks[k];
        if t.start > 0 && matches!(chars[t.start - 1], '(' | '[') {
            t.start - 1
        } else {
            t.start
        }
    });
    let year_end = year_tok.map(|k| toks[k].end);

    // Language and "limited" words before the year belong to the title
    // ("The English Patient (1996)"); only junk after the year cuts there.
    if let Some(ys) = year_start {
        let mut i = junk_from;
        let mut found = None;
        while i < toks.len() {
            let n = junk_len(&toks, i);
            if n > 0 {
                let soft = SOFT_JUNK.contains(&toks[i].lower.as_str());
                if !(soft && toks[i].start < ys) {
                    found = Some(toks[i].start);
                    break;
                }
                i += n;
            } else {
                i += 1;
            }
        }
        junk_start = found.unwrap_or(chars.len());
    }

    // 3D marker anywhere after the first token.
    out.is_3d = toks
        .iter()
        .enumerate()
        .any(|(k, t)| k >= 1 && THREE_D.contains(&t.lower.as_str()));

    // Edition: after the year, inside brackets, or after a scene delimiter.
    let mut edition_start: Option<usize> = None;
    let mut k = 1;
    while k < toks.len() {
        if let Some((name, len)) = edition_at(&toks, k) {
            let t = &toks[k];
            let prev = chars[..t.start].iter().rev().find(|c| **c != ' ').copied();
            let in_brackets = prev.is_some_and(|c| matches!(c, '(' | '[' | '{'));
            let after_year = year_end.is_some_and(|y| t.start >= y);
            let scene_delim =
                year_end.is_none() && prev.is_some_and(|c| matches!(c, '.' | '_' | '-'));
            if in_brackets || after_year || scene_delim {
                out.edition = Some(name.to_string());
                edition_start = Some(if in_brackets && t.start > 0 {
                    chars[..t.start]
                        .iter()
                        .rposition(|c| matches!(c, '(' | '[' | '{'))
                        .unwrap_or(t.start)
                } else {
                    t.start
                });
                break;
            }
            k += len;
        } else {
            k += 1;
        }
    }

    // Part marker: after the year, followed only by year tokens until the next junk.
    let mut part_cut: Option<usize> = None;
    for k in 0..toks.len() {
        if let Some((n, used)) = part_at(&toks, &chars, k) {
            let t = &toks[k];
            if year_end.is_some_and(|y| t.start < y) {
                continue;
            }
            let rest_start = k + used;
            let mut ok = true;
            for j in rest_start..toks.len() {
                if junk_len(&toks, j) > 0 {
                    break;
                }
                if is_year_tok(&toks[j]).is_none() {
                    ok = false;
                    break;
                }
            }
            if ok {
                out.part = Some(n);
                out.part_start = Some(t.start);
                part_cut = Some(t.start);
                break;
            }
        }
    }

    let mut end = chars.len();
    for c in [
        Some(junk_start),
        year_start,
        edition_start,
        part_cut,
        extra_start,
    ]
    .into_iter()
    .flatten()
    {
        end = end.min(c);
    }
    let region = slice(&chars, lead, end.max(lead));
    let region = strip_trailing_digit_group(crate::normalize_title(&region));
    out.title = crate::normalize_title(&region);
    // Season-less lower-case clean-up is left to the caller; keep the source casing.
    let _ = (
        boundary_before as fn(&[char], usize) -> bool,
        boundary_after as fn(&[char], usize) -> bool,
        lower_chars as fn(&[char]) -> Vec<char>,
    );
    out
}
