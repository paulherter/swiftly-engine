//! Music: `Artist/Album (Year)/[Disc N/]NN - Title.ext`.

use crate::ext::split_ext;
use crate::text::{is_digits, parse_num};
use crate::{MusicName, RelPath, normalize_title};

const DISC_WORDS: &[&str] = &["disc", "disk", "cd", "volume", "vol", "part"];
const FORMAT_WORDS: &[&str] = &[
    "flac", "mp3", "aac", "ogg", "alac", "wav", "opus", "320", "v0", "24bit", "16bit", "lossless",
    "cbr", "vbr",
];

fn year_of(s: &str) -> Option<u16> {
    if is_digits(s, 4, 4) {
        let v = parse_num(s)?;
        if (1900..=crate::text::MAX_YEAR).contains(&v) {
            return u16::try_from(v).ok();
        }
    }
    None
}

/// A folder that holds one disc of an album (`CD1`, `Disc 2`): the folder above is the album's.
pub fn is_disc_dir(name: &str) -> bool {
    disc_dir(name).is_some()
}

/// `Disc 2`, `CD1`, `disk 01 (Title)` -> disc number.
fn disc_dir(name: &str) -> Option<u32> {
    let l = name.trim().to_lowercase();
    for w in DISC_WORDS {
        if let Some(rest) = l.strip_prefix(w) {
            let rest = rest.trim_start_matches([' ', '.', '_', '-']);
            let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let after: String = rest.chars().skip(n.len()).collect();
            if is_digits(&n, 1, 3) && (after.is_empty() || after.starts_with([' ', '(', '[', '-']))
            {
                return parse_num(&n).filter(|v| *v >= 1);
            }
        }
    }
    None
}

fn album_parts(dir: &str) -> (String, Option<u16>) {
    let mut s = dir.trim().to_string();
    let mut year = None;
    // `[1987] Name`
    if let Some(rest) = s.strip_prefix('[')
        && let Some((y, tail)) = rest.split_once(']')
        && let Some(v) = year_of(y.trim())
    {
        year = Some(v);
        s = tail.trim().to_string();
    }
    // `1987 - Name`
    if year.is_none()
        && let Some((y, tail)) = s.split_once(" - ")
        && let Some(v) = year_of(y.trim())
    {
        year = Some(v);
        s = tail.trim().to_string();
    }
    // format tags like `[FLAC]`, `[MP3 320]`
    loop {
        let t = s.trim_end();
        if let (true, Some(p)) = (t.ends_with(']'), t.rfind('[')) {
            let inner = t[p + 1..t.len() - 1].to_lowercase();
            if inner.split_whitespace().any(|w| FORMAT_WORDS.contains(&w)) {
                s = t[..p].trim_end().to_string();
                continue;
            }
        }
        break;
    }
    // trailing `(1979)`
    let t = s.trim_end();
    if let (true, Some(p)) = (t.ends_with(')'), t.rfind('('))
        && let Some(v) = year_of(t[p + 1..t.len() - 1].trim())
    {
        if year.is_none() {
            year = Some(v);
        }
        s = t[..p].trim_end().to_string();
    }
    (normalize_title(&s), year)
}

fn track_parts(stem: &str, disc_dir: Option<u32>) -> (Option<u32>, Option<u32>, String) {
    let c: Vec<char> = stem.chars().collect();
    let mut i = 0;
    while i < c.len() && c[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i == c.len() {
        return (None, None, normalize_title(stem));
    }
    let num: String = c[..i].iter().collect();
    let sep_end = |mut k: usize| {
        let s = k;
        while k < c.len() && matches!(c[k], ' ' | '.' | '_' | '-') {
            k += 1;
        }
        (k, k > s)
    };
    // `D-TT rest`
    if i <= 2 && c[i] == '-' {
        let mut j = i + 1;
        while j < c.len() && c[j].is_ascii_digit() {
            j += 1;
        }
        let t: String = c[i + 1..j].iter().collect();
        if is_digits(&t, 2, 3) && j < c.len() {
            let (k, ok) = sep_end(j);
            if ok && k < c.len() {
                let title: String = c[k..].iter().collect();
                return (parse_num(&num), parse_num(&t), normalize_title(&title));
            }
        }
    }
    let (k, ok) = sep_end(i);
    if !ok || k >= c.len() || !is_digits(&num, 1, 3) {
        return (None, None, normalize_title(stem));
    }
    let title: String = c[k..].iter().collect();
    if num.len() == 3 {
        let v = parse_num(&num).unwrap_or(0);
        if v.is_multiple_of(100) {
            // `100 Years`: the number is part of the title, not a track.
            return (None, None, normalize_title(stem));
        }
        return match disc_dir {
            // A disc folder wins; `105` in `Disc 2` is not disc 1 track 5.
            Some(d) if v / 100 == d => (None, Some(v % 100), normalize_title(&title)),
            Some(_) => (None, Some(v), normalize_title(&title)),
            None if v / 100 == 0 => (None, Some(v), normalize_title(&title)),
            None => (Some(v / 100), Some(v % 100), normalize_title(&title)),
        };
    }
    (None, parse_num(&num), normalize_title(&title))
}

pub fn parse_music(path: &RelPath) -> MusicName {
    let comps = path.components();
    let Some((file, dirs)) = comps.split_last() else {
        return MusicName::default();
    };
    let (stem, _) = split_ext(file);
    let mut dirs: Vec<&str> = dirs.to_vec();
    let mut disc = None;
    if let Some(last) = dirs.last()
        && let Some(n) = disc_dir(last)
    {
        disc = Some(n);
        dirs.pop();
    }
    let (disc_f, track, title) = track_parts(stem, disc);
    if disc.is_none() {
        disc = disc_f;
    }
    let mut out = MusicName {
        disc,
        track,
        title,
        ..MusicName::default()
    };
    if let Some(album) = dirs.last() {
        let (a, y) = album_parts(album);
        out.album = Some(a).filter(|s| !s.is_empty());
        out.album_year = y;
        if dirs.len() >= 2 {
            out.artist = Some(normalize_title(dirs[dirs.len() - 2])).filter(|s| !s.is_empty());
        }
    }
    out
}
