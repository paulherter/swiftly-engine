//! Title + year to a TMDB id. Provider ids from names or NFO never reach this: they win before a search.

use crate::tmdb::{SearchHit, TvmazeShow};

/// Words that are file formats, not titles. A search for them finds people and bands (jellyfin 9406).
const FORMAT_WORDS: &[&str] = &[
    "ogg", "mkv", "mp4", "mp3", "flac", "avi", "m4a", "m4v", "wav", "opus", "aac", "mov", "wmv",
    "ts", "iso", "srt", "nfo", "jpg", "png",
];

/// Whether a title may be sent to a provider at all.
pub fn usable_query(title: &str) -> bool {
    let t = title.trim();
    t.chars().filter(|c| c.is_alphanumeric()).count() >= 2
        && !FORMAT_WORDS.contains(&t.to_lowercase().as_str())
}

/// Comparison form: case and punctuation do not matter (`Spider-Man` = `spider man`).
fn key(s: &str) -> String {
    swiftly_naming::normalize_title(s)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether two titles are the same once case and punctuation are ignored.
pub fn same_title(a: &str, b: &str) -> bool {
    let (a, b) = (key(a), key(b));
    !a.is_empty() && a == b
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub id: i64,
    pub confidence: f64,
}

/// Minimum confidence to accept a hit.
pub const MIN_CONFIDENCE: f64 = 0.6;

/// The best hit. Title must match after normalising; the year decides between equals; a year that
/// is off by more than 1 lowers the confidence under the threshold when a year was asked for.
pub fn pick(hits: &[SearchHit], title: &str, year: Option<i32>) -> Option<Pick> {
    let want = key(title);
    let mut best: Option<(f64, f64, i64)> = None; // (confidence, popularity, id)
    for h in hits {
        let t_ok =
            key(&h.title) == want || h.original_title.as_deref().is_some_and(|o| key(o) == want);
        if !t_ok {
            continue;
        }
        let conf = match (year, h.year) {
            (Some(a), Some(b)) if a == b => 1.0,
            (Some(a), Some(b)) if (a - b).abs() == 1 => 0.8,
            (Some(_), Some(_)) => 0.4,
            (Some(_), None) => 0.5,
            (None, _) => 0.7,
        };
        let cand = (conf, h.popularity, h.id);
        if best.is_none_or(|b| (cand.0, cand.1) > (b.0, b.1)) {
            best = Some(cand);
        }
    }
    best.filter(|b| b.0 >= MIN_CONFIDENCE).map(|b| Pick {
        id: b.2,
        confidence: b.0,
    })
}

/// Search texts for a folder name, best first: the whole name, then the part before " - "
/// (`Game of Thrones - Das Lied von Eis und Feuer` is `Game of Thrones` on TMDB).
pub fn query_variants(title: &str) -> Vec<String> {
    let mut out = vec![title.trim().to_owned()];
    for sep in [" - ", " \u{2013} ", " \u{2014} "] {
        if let Some((head, _)) = title.split_once(sep) {
            let head = head.trim();
            if usable_query(head) && !out.iter().any(|o| o == head) {
                out.push(head.to_owned());
            }
        }
    }
    out
}

/// A TVmaze show whose name or alias is the folder's title (case and punctuation ignored) and whose
/// premiere year is the asked year or one off. Only an exact name counts: a loose score would put
/// an unrelated show under the folder.
pub fn pick_tvmaze<'a>(
    shows: &'a [TvmazeShow],
    title: &str,
    year: Option<i32>,
) -> Option<&'a TvmazeShow> {
    shows.iter().find(|s| {
        s.names.iter().any(|n| same_title(n, title))
            && match (year, s.year) {
                (Some(a), Some(b)) => (a - b).abs() <= 1,
                _ => true,
            }
    })
}
