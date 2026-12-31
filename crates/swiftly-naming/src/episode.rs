//! Episode rules, in order: strict first, optimistic last. First match wins.

use crate::text::{boundary_after, boundary_before, is_digits, parse_num, read_digits, slice};
use crate::{AirDate, Confidence};

#[derive(Debug, Clone, Default)]
pub(crate) struct EpMatch {
    pub start: usize,
    pub end: usize,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub ep_end: Option<u32>,
    pub abs: Option<u32>,
    pub date: Option<AirDate>,
    pub optimistic: bool,
    /// Optimistic number that sits in front of the name (`02 - Title`).
    pub leading: bool,
    /// Four glued digits (`0807`): kept so a season folder can reinterpret them.
    pub glued: Option<u32>,
}

impl EpMatch {
    pub fn confidence(&self) -> Confidence {
        if self.optimistic {
            Confidence::Optimistic
        } else {
            Confidence::Strict
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Allow {
    /// Rules that need a TV context: `ep05`, `Season 1 Episode 2`.
    pub tv: bool,
    pub optimistic: bool,
    pub has_season_dir: bool,
}

fn is_sep(c: char) -> bool {
    matches!(c, ' ' | '.' | '_' | '-')
}

fn skip_seps(l: &[char], mut i: usize) -> usize {
    while i < l.len() && is_sep(l[i]) {
        i += 1;
    }
    i
}

fn skip_spaces(l: &[char], mut i: usize) -> usize {
    while i < l.len() && l[i] == ' ' {
        i += 1;
    }
    i
}

/// Further episodes after the first: `E02`, `-E03`, `-04`, `x05`, `-S01E02`.
fn chain(l: &[char], pos: usize, xn: bool) -> (Option<u32>, usize) {
    let mut last: Option<u32> = None;
    let mut p = pos;
    loop {
        let mut k = skip_spaces(l, p);
        let spaces_before = k - p;
        let mut dash = false;
        if k < l.len() && (l[k] == '-' || (l[k] == '+' && l.get(k + 1) == Some(&'e'))) {
            dash = true;
            k += 1;
        }
        let k0 = k;
        k = skip_spaces(l, k);
        let spaces_after = k - k0;
        if !dash && spaces_before > 0 {
            break;
        }
        let got: Option<(u32, usize)> = if k < l.len() && l[k] == 's' && dash {
            read_digits(l, k + 1, 4).and_then(|(_, j)| {
                let j = skip_seps(l, j);
                if j < l.len() && l[j] == 'e' {
                    read_digits(l, j + 1, 4)
                } else {
                    None
                }
            })
        } else if k < l.len() && (l[k] == 'e' || (l[k] == 'x' && xn)) {
            read_digits(l, k + 1, 4)
        } else if dash && spaces_before + spaces_after == 0 || (dash && xn) {
            match read_digits(l, k, 3) {
                Some((v, j)) if j < l.len() && l[j] == 'x' => {
                    read_digits(l, j + 1, 4).or(Some((v, j)))
                }
                Some((v, j)) if boundary_after(l, j) => Some((v, j)),
                _ => None,
            }
        } else {
            None
        };
        match got {
            Some((v, j)) if last.is_none_or(|x| v > x) && j > p => {
                last = Some(v);
                p = j;
            }
            _ => break,
        }
    }
    (last, p)
}

fn sxe(l: &[char]) -> Option<EpMatch> {
    for i in 0..l.len() {
        if l[i] != 's' || !boundary_before(l, i) {
            continue;
        }
        let Some((season, j)) = read_digits(l, i + 1, 4) else {
            continue;
        };
        let mut k = skip_seps(l, j);
        let mut xmode = false;
        if k < l.len() && l[k] == 'x' {
            xmode = true;
            k += 1;
            if k < l.len() && l[k] == 'e' {
                k += 1;
            }
        } else if k < l.len() && l[k] == 'e' {
            k += 1;
        } else {
            continue;
        }
        let Some((ep, e1)) = read_digits(l, k, 4) else {
            continue;
        };
        // Jellyfin: 1920x1080 and 4-digit years are never a season.
        if bad_season(season) {
            continue;
        }
        let (end_ep, end) = chain(l, e1, xmode);
        let (abs, end) = abs_paren(l, end);
        return Some(EpMatch {
            start: i,
            end,
            season: Some(season),
            episode: Some(ep),
            ep_end: end_ep,
            abs,
            ..EpMatch::default()
        });
    }
    None
}

/// Jellyfin's guard: a "season" of 200-1927 or above 2500 is a resolution or a year.
fn bad_season(season: u32) -> bool {
    (200..=1927).contains(&season) || season > 2500
}

/// `Show - S02E05 (105)`: the absolute number in round brackets after S/E.
fn abs_paren(l: &[char], end: usize) -> (Option<u32>, usize) {
    let p = skip_spaces(l, end);
    if l.get(p) != Some(&'(') {
        return (None, end);
    }
    let Some((n, j)) = read_digits(l, p + 1, 4) else {
        return (None, end);
    };
    let year_like = (1900..=crate::text::MAX_YEAR).contains(&n);
    if l.get(j) != Some(&')') || n == 0 || year_like || matches!(n, 240 | 360 | 480 | 720 | 1080) {
        return (None, end);
    }
    (Some(n), j + 1)
}

fn ep_word(l: &[char]) -> Option<EpMatch> {
    for i in 0..l.len() {
        if l[i] != 'e' || !boundary_before(l, i) {
            continue;
        }
        let word: String = l[i..(i + 7).min(l.len())].iter().collect();
        let (num_at, loose) = if word == "episode" {
            (skip_seps(l, i + 7), true)
        } else if l.get(i + 1) == Some(&'p') {
            (skip_seps(l, i + 2), true)
        } else {
            (i + 1, false)
        };
        let Some((ep, j)) = read_digits(l, num_at, 4) else {
            continue;
        };
        if !loose && !boundary_after(l, j) {
            continue;
        }
        if loose && !boundary_after(l, j) && l.get(j) != Some(&'e') {
            continue;
        }
        let (end_ep, end) = chain(l, j, false);
        return Some(EpMatch {
            start: i,
            end,
            episode: Some(ep),
            ep_end: end_ep,
            ..EpMatch::default()
        });
    }
    None
}

fn valid_date(y: u32, m: u32, d: u32) -> Option<AirDate> {
    if !(1900..=crate::text::MAX_YEAR).contains(&y) || !(1..=12).contains(&m) || d == 0 {
        return None;
    }
    let leap = (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let dim = match m {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if d > dim {
        return None;
    }
    Some(AirDate {
        year: u16::try_from(y).ok()?,
        month: u8::try_from(m).ok()?,
        day: u8::try_from(d).ok()?,
    })
}

fn date(l: &[char]) -> Option<EpMatch> {
    let dsep = |c: char| matches!(c, '.' | '-' | '_' | ' ');
    for i in 0..l.len() {
        if !l[i].is_ascii_digit() || (i > 0 && l[i - 1].is_ascii_digit()) {
            continue;
        }
        let mut j = i;
        while j < l.len() && l[j].is_ascii_digit() {
            j += 1;
        }
        let first: String = l[i..j].iter().collect();
        if !(is_digits(&first, 1, 2) || is_digits(&first, 4, 4)) || j >= l.len() || !dsep(l[j]) {
            continue;
        }
        let sep = l[j];
        let Some((b, j2)) = read_digits(l, j + 1, 2) else {
            continue;
        };
        if j2 >= l.len() || l[j2] != sep {
            continue;
        }
        let k = j2 + 1;
        let mut k2 = k;
        while k2 < l.len() && l[k2].is_ascii_digit() {
            k2 += 1;
        }
        let third: String = l[k..k2].iter().collect();
        let a = parse_num(&first)?;
        let c = parse_num(&third);
        let d = if first.len() == 4 && is_digits(&third, 1, 2) {
            valid_date(a, b, c?)
        } else if first.len() <= 2 && is_digits(&third, 4, 4) {
            valid_date(c?, b, a)
        } else {
            None
        };
        if let Some(d) = d {
            return Some(EpMatch {
                start: i,
                end: k2,
                date: Some(d),
                ..EpMatch::default()
            });
        }
    }
    None
}

const SEASON_WORDS: &[&str] = &["season", "staffel", "saison", "temporada", "stagione"];
const EPISODE_WORDS: &[&str] = &["episode", "folge", "episodio", "épisode"];

fn season_episode_words(l: &[char]) -> Option<EpMatch> {
    for i in 0..l.len() {
        if !boundary_before(l, i) {
            continue;
        }
        for sw in SEASON_WORDS {
            let n = sw.chars().count();
            if slice(l, i, i + n) != *sw {
                continue;
            }
            let Some((season, j)) = read_digits(l, skip_seps(l, i + n), 4) else {
                continue;
            };
            let k = skip_seps(l, j);
            for ew in EPISODE_WORDS {
                let m = ew.chars().count();
                if slice(l, k, k + m) == *ew
                    && let Some((ep, e1)) = read_digits(l, skip_seps(l, k + m), 4)
                {
                    let (end_ep, end) = chain(l, e1, false);
                    return Some(EpMatch {
                        start: i,
                        end,
                        season: Some(season),
                        episode: Some(ep),
                        ep_end: end_ep,
                        ..EpMatch::default()
                    });
                }
            }
        }
    }
    None
}

fn nxm(l: &[char]) -> Option<EpMatch> {
    for i in 0..l.len() {
        if !l[i].is_ascii_digit() || !boundary_before(l, i) {
            continue;
        }
        let Some((season, j)) = read_digits(l, i, 4) else {
            continue;
        };
        if j >= l.len() || l[j] != 'x' {
            continue;
        }
        let Some((ep, e1)) = read_digits(l, j + 1, 3) else {
            continue;
        };
        if !(boundary_after(l, e1) || l.get(e1) == Some(&'x')) {
            continue;
        }
        // 1280x720 and friends are resolutions.
        if bad_season(season)
            || season >= 320 && matches!(ep, 240 | 360 | 480 | 540 | 576 | 720 | 1080)
        {
            continue;
        }
        let (end_ep, end) = chain(l, e1, true);
        return Some(EpMatch {
            start: i,
            end,
            season: Some(season),
            episode: Some(ep),
            ep_end: end_ep,
            ..EpMatch::default()
        });
    }
    None
}

/// `Show - OVA 02`, `Show SP03`, `Show - Special 3`, `NCOP1`: season 0.
/// OVA/OAD/NCOP/NCED may stand without a number; SP and Special need one.
fn anime_special(l: &[char]) -> Option<EpMatch> {
    const WORDS: &[(&str, bool)] = &[
        ("ova", false),
        ("oad", false),
        ("ncop", false),
        ("nced", false),
        ("special", true),
        ("sp", true),
    ];
    for i in 0..l.len() {
        if !boundary_before(l, i) {
            continue;
        }
        for (w, need_num) in WORDS {
            let n = w.chars().count();
            if slice(l, i, i + n) != *w {
                continue;
            }
            let after = i + n;
            let num = read_digits(l, skip_seps_no_dash(l, after), 3).filter(|(_, j)| {
                let j = *j;
                // `05v2`, then a boundary; `1080p` is not an episode.
                let mut k = j;
                if l.get(k) == Some(&'v')
                    && let Some((_, k2)) = read_digits(l, k + 1, 1)
                {
                    k = k2;
                }
                boundary_after(l, k)
            });
            // `Show - 05 - OVA Origins`: a bare word after a dash number is part of the title.
            if num.is_none() && !*need_num && dash_number(&l[..i], 1).is_some() {
                continue;
            }
            let (ep, end) = match num {
                Some((v, j)) => {
                    let mut e = j;
                    if l.get(e) == Some(&'v')
                        && let Some((_, e2)) = read_digits(l, e + 1, 1)
                    {
                        e = e2;
                    }
                    (Some(v), e)
                }
                None if !*need_num && boundary_after(l, after) => (None, after),
                None => continue,
            };
            let mut s = i;
            while s > 0 && matches!(l[s - 1], ' ' | '-' | '_' | '.') {
                s -= 1;
            }
            return Some(EpMatch {
                start: s,
                end,
                season: Some(0),
                episode: ep,
                ..EpMatch::default()
            });
        }
    }
    None
}

fn skip_seps_no_dash(l: &[char], mut i: usize) -> usize {
    while i < l.len() && matches!(l[i], ' ' | '.' | '_') {
        i += 1;
    }
    i
}

/// `... - 05`, `... - 136[720p]`, `... - 12 (1080p)`.
fn dash_number(l: &[char], min_name: usize) -> Option<EpMatch> {
    for i in 0..l.len() {
        if l[i] != '-' || i == 0 || l[i - 1] != ' ' || i < min_name {
            continue;
        }
        let k = skip_spaces(l, i + 1);
        if k == i + 1 {
            continue;
        }
        let Some((n, mut j)) = read_digits(l, k, 4) else {
            continue;
        };
        if l.get(j) == Some(&'v')
            && let Some((_, j2)) = read_digits(l, j + 1, 1)
        {
            j = j2;
        }
        // `Show - 01-02`: a second, higher number right behind the first is the end of a double.
        let mut last = None;
        if l.get(j) == Some(&'-')
            && let Some((m, j2)) = read_digits(l, j + 1, 4)
            && m > n
            && m - n < 10
            && l.get(j2).is_none_or(|c| matches!(c, ' ' | '[' | '('))
        {
            last = Some(m);
            j = j2;
        }
        let ok = j >= l.len() || matches!(l[j], ' ' | '[' | '(' | '.' | '_' | '-');
        if !ok || matches!(l.get(j), Some('p' | 'i')) {
            continue;
        }
        let mut s = i;
        while s > 0 && l[s - 1] == ' ' {
            s -= 1;
        }
        return Some(EpMatch {
            start: s,
            end: j,
            abs: Some(n),
            ep_end: last,
            ..EpMatch::default()
        });
    }
    None
}

/// `05v2 - Title`, `1015 - Title`: a release version or a 4-digit absolute number in front.
fn leading_versioned(l: &[char]) -> Option<EpMatch> {
    let (n, mut j) = read_digits(l, 0, 4)?;
    let four = j == 4;
    let mut versioned = false;
    if l.get(j) == Some(&'v')
        && let Some((_, j2)) = read_digits(l, j + 1, 1)
    {
        j = j2;
        versioned = true;
    }
    if !(versioned || four) || slice(l, j, j + 3) != " - " {
        return None;
    }
    if four && (n == 0 || (1900..=crate::text::MAX_YEAR).contains(&n) || n % 100 == 0) {
        return None;
    }
    Some(EpMatch {
        start: 0,
        end: j,
        episode: (!four).then_some(n),
        abs: four.then_some(n),
        optimistic: true,
        leading: true,
        ..EpMatch::default()
    })
}

fn leading_number(l: &[char], allow: Allow) -> Option<EpMatch> {
    if let Some(m) = leading_versioned(l) {
        return Some(m);
    }
    let (n, j) = read_digits(l, 0, 3)?;
    let after = l.get(j).copied();
    match after {
        None => {
            return Some(EpMatch {
                start: 0,
                end: j,
                episode: Some(n),
                optimistic: true,
                leading: true,
                ..EpMatch::default()
            });
        }
        Some(c) if is_sep(c) => {}
        _ => return None,
    }
    if l[j] == '-'
        && let Some((m, j2)) = read_digits(l, j + 1, 3)
        && (j2 >= l.len() || matches!(l[j2], ' ' | '.' | '-' | '_'))
    {
        return Some(if allow.has_season_dir {
            EpMatch {
                start: 0,
                end: j2,
                episode: Some(n),
                ep_end: (m > n).then_some(m),
                optimistic: true,
                leading: true,
                ..EpMatch::default()
            }
        } else {
            EpMatch {
                start: 0,
                end: j2,
                season: Some(n),
                episode: Some(m),
                optimistic: true,
                leading: true,
                ..EpMatch::default()
            }
        });
    }
    // Year-like or a title that starts with a number but has no separator pattern
    let rest = skip_seps(l, j);
    if rest >= l.len() && l[j] != ' ' {
        return Some(EpMatch {
            start: 0,
            end: j,
            episode: Some(n),
            optimistic: true,
            leading: true,
            ..EpMatch::default()
        });
    }
    Some(EpMatch {
        start: 0,
        end: j,
        episode: Some(n),
        optimistic: true,
        leading: true,
        ..EpMatch::default()
    })
}

/// `Show 102`, `Show.0807`, `Show 82`: the last token is the number.
fn trailing_number(l: &[char]) -> Option<EpMatch> {
    let mut j = l.len();
    while j > 0 && l[j - 1].is_ascii_digit() {
        j -= 1;
    }
    let digits = l.len() - j;
    if !(1..=4).contains(&digits)
        || j == 0
        || !matches!(l[j - 1], ' ' | '.' | '_')
        || !l[..j - 1].iter().any(|c| c.is_alphabetic())
    {
        return None;
    }
    let n = parse_num(&l[j..].iter().collect::<String>())?;
    let mut s = j;
    while s > 0 && matches!(l[s - 1], ' ' | '.' | '_') {
        s -= 1;
    }
    let mut m = EpMatch {
        start: s,
        end: l.len(),
        optimistic: true,
        ..EpMatch::default()
    };
    if digits == 4 {
        if (1900..=crate::text::MAX_YEAR).contains(&n) || matches!(n, 720 | 1080 | 2160 | 4320) {
            return None;
        }
        let (se, ep) = (n / 100, n % 100);
        if ep == 0 {
            return None;
        }
        m.season = Some(se);
        m.episode = Some(ep);
        m.glued = Some(n);
    } else if digits == 1 && n == 0 {
        return None;
    } else {
        m.abs = Some(n);
    }
    Some(m)
}

fn roman(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let mut prev = 0u32;
    for c in s.chars().rev() {
        let v = match c {
            'i' => 1,
            'v' => 5,
            'x' => 10,
            _ => return None,
        };
        if v < prev {
            total = total.checked_sub(v)?;
        } else {
            total += v;
            prev = v;
        }
    }
    (total > 0).then_some(total)
}

fn part_word(l: &[char]) -> Option<EpMatch> {
    for i in 0..l.len() {
        if !boundary_before(l, i) || slice(l, i, i + 4) != "part" {
            continue;
        }
        let k = skip_seps(l, i + 4);
        let mut j = k;
        while j < l.len() && l[j].is_alphanumeric() {
            j += 1;
        }
        let w: String = l[k..j].iter().collect();
        let n = parse_num(&w).or_else(|| roman(&w));
        if let Some(n) = n.filter(|n| *n >= 1 && w.len() <= 4) {
            return Some(EpMatch {
                start: i,
                end: j,
                episode: Some(n),
                optimistic: true,
                ..EpMatch::default()
            });
        }
    }
    None
}

/// `[Group] Title [21][1080p]`: a bare 1-3 digit bracket group after the title.
fn bracket_number(l: &[char]) -> Option<EpMatch> {
    let mut i = 0;
    while i < l.len() {
        if l[i] == '['
            && let Some(off) = l[i..].iter().position(|&c| c == ']')
        {
            let inner: String = l[i + 1..i + off].iter().collect();
            // The title must come first: a letter before the group, outside brackets.
            let before_ok = l[..i]
                .iter()
                .rev()
                .skip_while(|c| **c == ' ')
                .any(|c| c.is_alphabetic())
                && l[..i].iter().filter(|&&c| c == '[').count()
                    == l[..i].iter().filter(|&&c| c == ']').count();
            if before_ok
                && (1..=3).contains(&inner.len())
                && inner.bytes().all(|b| b.is_ascii_digit())
                && let Some(n) = parse_num(&inner)
                && n >= 1
            {
                return Some(EpMatch {
                    start: i,
                    end: i + off + 1,
                    abs: Some(n),
                    ..EpMatch::default()
                });
            }
            i += off + 1;
        } else {
            i += 1;
        }
    }
    None
}

/// Runs the rule table on a lower-cased stem.
pub(crate) fn find_episode(l: &[char], has_group: bool, allow: Allow) -> Option<EpMatch> {
    // Strict, always on in a TV or mixed library.
    if let Some(m) = sxe(l) {
        return Some(m);
    }
    if let Some(m) = nxm(l) {
        return Some(m);
    }
    if allow.tv {
        if let Some(m) = anime_special(l) {
            return Some(m);
        }
        if let Some(m) = season_episode_words(l) {
            return Some(m);
        }
        if let Some(m) = ep_word(l) {
            return Some(m);
        }
    }
    if let Some(m) = date(l) {
        return Some(m);
    }
    if has_group && let Some(m) = dash_number(l, 1) {
        return Some(m);
    }
    if has_group && let Some(m) = bracket_number(l) {
        return Some(m);
    }
    if !allow.optimistic {
        return None;
    }
    leading_number(l, allow)
        .or_else(|| {
            dash_number(l, 1).map(|m| EpMatch {
                optimistic: true,
                ..m
            })
        })
        .or_else(|| part_word(l))
        .or_else(|| trailing_number(l))
        .or_else(|| middle_number(l))
        .or_else(|| number_dash_title(l))
}

/// `Seinfeld 0807 The Checks`: four glued digits inside the name.
fn middle_number(l: &[char]) -> Option<EpMatch> {
    for i in 1..l.len() {
        if !l[i].is_ascii_digit() || !matches!(l[i - 1], ' ' | '.' | '_') {
            continue;
        }
        let Some((n, j)) = read_digits(l, i, 4) else {
            continue;
        };
        if j - i != 4
            || j >= l.len()
            || !matches!(l[j], ' ' | '.' | '_')
            || (1900..=crate::text::MAX_YEAR).contains(&n)
            || n % 100 == 0
        {
            continue;
        }
        if !l[..i].iter().any(|c| c.is_alphabetic()) {
            continue;
        }
        let mut s = i;
        while s > 0 && matches!(l[s - 1], ' ' | '.' | '_') {
            s -= 1;
        }
        return Some(EpMatch {
            start: s,
            end: j,
            season: Some(n / 100),
            episode: Some(n % 100),
            glued: Some(n),
            optimistic: true,
            ..EpMatch::default()
        });
    }
    None
}

/// `Oregairu Zoku 11 - Hayama Hayato`: a number between name and title.
fn number_dash_title(l: &[char]) -> Option<EpMatch> {
    for i in 1..l.len() {
        if !l[i].is_ascii_digit() || l[i - 1] != ' ' {
            continue;
        }
        let Some((n, j)) = read_digits(l, i, 3) else {
            continue;
        };
        if slice(l, j, j + 3) != " - " || !l[..i].iter().any(|c| c.is_alphabetic()) {
            continue;
        }
        let mut s = i;
        while s > 0 && l[s - 1] == ' ' {
            s -= 1;
        }
        return Some(EpMatch {
            start: s,
            end: j,
            abs: Some(n),
            optimistic: true,
            ..EpMatch::default()
        });
    }
    None
}
