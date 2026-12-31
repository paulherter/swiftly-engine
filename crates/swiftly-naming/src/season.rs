//! Season folder names: `Season 1`, `Staffel 03`, `S02`, `2nd Season`, `Specials`.

use crate::text::{is_digits, parse_num};
use crate::title::{CleanOpts, clean_title};
use crate::{LibraryKind, NamingContext, SeasonInfo, SeasonKind};

const KEYWORDS: &[&str] = &[
    "season",
    "staffel",
    "saison",
    "temporada",
    "stagione",
    "säsong",
    "sæson",
    "seizoen",
    "series",
    "kausi",
    "sezon",
    "sezona",
    "sezóna",
    "sezonul",
    "시즌",
    "シーズン",
];
const SPECIALS: &[&str] = &[
    "specials",
    "special",
    "sonderfolgen",
    "especiales",
    "speciali",
    "spéciaux",
];

fn info(n: u32) -> SeasonInfo {
    SeasonInfo {
        number: n,
        kind: if n == 0 {
            SeasonKind::Specials
        } else {
            SeasonKind::Regular
        },
    }
}

/// Drops one trailing `(...)` group such as `(2019)`.
fn strip_paren(s: &str) -> &str {
    let t = s.trim_end();
    if t.ends_with(')')
        && let Some(p) = t.rfind('(')
        && p > 0
    {
        return t[..p].trim_end();
    }
    t
}

/// Keyword-based season folder (needs a keyword, so `1999/` is never a season). What a release
/// adds behind the number (`Season 1 Remux`, `S01 1080p`) does not count.
pub fn parse_season_dir(name: &str) -> Option<SeasonInfo> {
    plain_season_dir(name).or_else(|| {
        let opts = CleanOpts {
            find_year: false,
            exempt_first: true,
        };
        let title = clean_title(crate::text::cap(name), &opts).title;
        (title.len() < name.trim().len())
            .then(|| plain_season_dir(&title))
            .flatten()
    })
}

fn plain_season_dir(name: &str) -> Option<SeasonInfo> {
    let lower = crate::text::cap(name).trim().to_lowercase();
    let s = strip_paren(&lower);
    if SPECIALS.contains(&s) {
        return Some(info(0));
    }
    // `S01`, `s2`
    if let Some(rest) = s.strip_prefix('s')
        && is_digits(rest, 1, 4)
    {
        return parse_num(rest).map(info);
    }
    // `2nd Season`
    for suf in ["st", "nd", "rd", "th"] {
        if let Some((n, rest)) = s.split_once(suf)
            && is_digits(n, 1, 3)
            && rest.trim() == "season"
        {
            return parse_num(n).map(info);
        }
    }
    // `第2季`
    if let Some(mid) = s.strip_prefix('第').and_then(|r| r.strip_suffix('季'))
        && is_digits(mid, 1, 3)
    {
        return parse_num(mid).map(info);
    }
    for kw in KEYWORDS {
        if let Some(rest) = s.strip_prefix(kw) {
            let rest = rest.trim_start_matches([' ', '.', '_', '-']);
            if is_digits(rest, 1, 4) {
                return parse_num(rest).map(info);
            }
        }
    }
    None
}

/// Like [`parse_season_dir`]; in a TV library a plain number (1-2 digits) counts too.
pub fn parse_season_dir_in(name: &str, ctx: &NamingContext) -> Option<SeasonInfo> {
    if let Some(i) = parse_season_dir(name) {
        return Some(i);
    }
    let t = crate::text::cap(name).trim();
    if ctx.library == LibraryKind::Shows && is_digits(t, 1, 2) {
        return parse_num(t).map(info);
    }
    None
}
