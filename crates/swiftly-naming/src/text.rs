//! Character-level helpers shared by all rules. Everything works on
//! `Vec<char>` so umlauts and CJK never hit a byte boundary.

/// Delimiters between words in release names.
pub(crate) fn is_delim(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '.' | '_'
                | ','
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '-'
                | '\u{2013}'
                | '\u{2014}'
                | '~'
        )
}

#[derive(Debug, Clone)]
pub(crate) struct Tok {
    /// Char index of the first char.
    pub start: usize,
    /// Char index after the last char.
    pub end: usize,
    /// Lower case text without apostrophes.
    pub lower: String,
}

pub(crate) fn tokenize(chars: &[char]) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if is_delim(chars[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && !is_delim(chars[i]) {
            i += 1;
        }
        let lower: String = chars[start..i]
            .iter()
            .filter(|c| !matches!(c, '\'' | '\u{2019}'))
            .flat_map(|c| c.to_lowercase())
            .collect();
        out.push(Tok {
            start,
            end: i,
            lower,
        });
    }
    out
}

/// Per-char lower case, same length as the input (so indices line up).
pub(crate) fn lower_chars(chars: &[char]) -> Vec<char> {
    chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect()
}

pub(crate) fn slice(chars: &[char], a: usize, b: usize) -> String {
    let b = b.min(chars.len());
    if a >= b {
        String::new()
    } else {
        chars[a..b].iter().collect()
    }
}

/// All ASCII digits, 1..=9 of them.
pub(crate) fn parse_num(s: &str) -> Option<u32> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

pub(crate) fn is_digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn has_alnum(chars: &[char]) -> bool {
    chars.iter().any(|c| c.is_alphanumeric())
}

/// Reads 1..=`max` ASCII digits at `i`; `None` if there are more digits.
pub(crate) fn read_digits(c: &[char], i: usize, max: usize) -> Option<(u32, usize)> {
    let mut j = i;
    while j < c.len() && c[j].is_ascii_digit() {
        j += 1;
    }
    let n = j - i;
    if n == 0 || n > max {
        return None;
    }
    let s: String = c[i..j].iter().collect();
    parse_num(&s).map(|v| (v, j))
}

pub(crate) fn boundary_before(c: &[char], i: usize) -> bool {
    i == 0 || !c[i - 1].is_alphanumeric()
}

pub(crate) fn boundary_after(c: &[char], i: usize) -> bool {
    i >= c.len() || !c[i].is_alphanumeric()
}

const TRIM_START: &[char] = &[' ', '-', '\u{2013}', '.', ',', ')', ']', '}'];
const TRIM_END: &[char] = &[' ', '-', '\u{2013}', '.', ',', '(', '[', '{'];

fn norm_step(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if c == '_' || c.is_whitespace() {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            out.push(c);
            prev_space = false;
        }
    }
    let t = out
        .trim_start_matches(TRIM_START)
        .trim_end_matches(TRIM_END);
    // Dots separate words only when the name has no spaces ("The.Matrix").
    if t.contains(' ') {
        t.to_string()
    } else {
        t.replace('.', " ")
    }
}

/// Display form of a title: `_` and (in space-less names) `.` become spaces,
/// runs of whitespace collapse, dangling separators and open brackets at the
/// edges go. Idempotent.
pub fn normalize_title(s: &str) -> String {
    let mut cur = norm_step(cap(s));
    for _ in 0..64 {
        let next = norm_step(&cur);
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

/// Latest year accepted as a release year. A constant so parsing stays pure.
pub(crate) const MAX_YEAR: u32 = 2040;

/// Longest path component (in chars) that is parsed; the rest is dropped.
pub(crate) const MAX_COMPONENT_CHARS: usize = 1024;

/// Truncates `s` to `MAX_COMPONENT_CHARS` chars on a char boundary.
pub(crate) fn cap(s: &str) -> &str {
    match s.char_indices().nth(MAX_COMPONENT_CHARS) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// An episode title that says nothing: `TBA`/`TBD` (a release written before the episode was
/// titled), `To be announced`, `Episode 3`, `Folge 3`, `Épisode 3` (one word and a number). Such a
/// title never beats a real one and is never shown when anything better exists.
pub fn is_generic_episode_title(title: &str) -> bool {
    let t = title.trim().trim_matches(['-', '.', '_', ' ']);
    if t.is_empty() {
        return true;
    }
    let l = t.to_lowercase();
    if matches!(
        l.as_str(),
        "tba"
            | "tbd"
            | "tbc"
            | "n/a"
            | "to be announced"
            | "to be determined"
            | "noch offen"
            | "unbekannt"
            | "unknown"
            | "episode"
    ) {
        return true;
    }
    let Some((word, n)) = t.rsplit_once(char::is_whitespace) else {
        return false;
    };
    let word = word.trim().trim_end_matches(['.', ':']);
    n.trim().parse::<u32>().is_ok()
        && !word.is_empty()
        && word.chars().count() <= 14
        && word.chars().all(char::is_alphabetic)
}

#[cfg(test)]
mod generic_title_tests {
    use super::is_generic_episode_title as g;

    #[test]
    fn placeholders_are_generic_real_titles_are_not() {
        for t in [
            "TBA",
            " tba ",
            "TBD",
            "Episode 3",
            "Folge 12",
            "Épisode 3",
            "Episode",
            "",
        ] {
            assert!(g(t), "{t}");
        }
        for t in [
            "C Alert",
            "Spider-Man",
            "5 Jahre TV total!",
            "Folge mir",
            "Tba Tomorrow",
        ] {
            assert!(!g(t), "{t}");
        }
    }
}
