//! Ranking of Swiftly Wish title search. TMDB's `search/multi` orders by its own mix of text match and
//! popularity and has no typo tolerance and no year filter; Seerr passes that order through. Here the
//! results of a few TMDB calls are merged and ordered by how well a title matches what was typed
//! (exact, same start, typo) weighted by popularity, so "Dune 2021", "Gladiater" or "Dark" find the
//! title a person means. Pure functions only; the calls are made by `TmdbClient::search_ranked`.

use serde_json::Value;

/// A search text split into what was typed and the year found in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// Everything typed, folded for comparison (`wonder woman 1984`).
    pub full: String,
    /// The text without the year, folded (`wonder woman`); equals `full` without a year.
    pub text: String,
    /// The text without the year as typed, for the TMDB call.
    pub text_raw: String,
    pub year: Option<i32>,
}

const ARTICLES: [&str; 18] = [
    "the", "a", "an", "der", "die", "das", "ein", "eine", "le", "la", "les", "el", "los", "las",
    "il", "un", "une", "het",
];

fn fold_char(c: char, out: &mut String) {
    match c {
        '\'' | '\u{2019}' | '\u{2018}' | '`' => {}
        '&' => out.push_str(" and "),
        'ß' => out.push_str("ss"),
        'æ' => out.push_str("ae"),
        'œ' => out.push_str("oe"),
        'à'..='å' | 'ā' | 'ă' | 'ą' => out.push('a'),
        'ç' | 'ć' | 'č' | 'ĉ' | 'ċ' => out.push('c'),
        'ď' | 'đ' => out.push('d'),
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => out.push('e'),
        'ğ' | 'ģ' => out.push('g'),
        'ì'..='ï' | 'ī' | 'ĭ' | 'į' | 'ı' => out.push('i'),
        'ł' => out.push('l'),
        'ñ' | 'ń' | 'ň' | 'ņ' => out.push('n'),
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => out.push('o'),
        'ř' => out.push('r'),
        'ś' | 'š' | 'ş' => out.push('s'),
        'ť' | 'ţ' => out.push('t'),
        'ù'..='ü' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => out.push('u'),
        'ý' | 'ÿ' => out.push('y'),
        'ź' | 'ż' | 'ž' => out.push('z'),
        c if c.is_alphanumeric() => out.push(c),
        _ => out.push(' '),
    }
}

/// Lowercase, accents and punctuation gone, one space between words, a leading article dropped
/// ("The Matrix" = "Matrix" = "Matrix, The").
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        fold_char(c, &mut out);
    }
    let mut words: Vec<&str> = out.split_whitespace().collect();
    if words.len() > 1 && ARTICLES.contains(&words[0]) {
        words.remove(0);
    }
    words.join(" ")
}

fn strip(w: &str) -> &str {
    w.trim_matches(['(', ')', '[', ']'])
}

fn plausible_year(w: &str) -> Option<i32> {
    if w.len() != 4 || !w.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i32 = w.parse().ok()?;
    // Not "Blade Runner 2049": a year in the future is part of the title.
    (1888..=2035).contains(&y).then_some(y)
}

/// Splits a trailing or leading year (`Dune 2021`, `Joker (2019)`) from the text. A year alone is a
/// title (`1917`, `2012`).
pub fn parse(raw: &str) -> Parsed {
    let cleaned: Vec<&str> = raw.split_whitespace().collect();
    let mut year = None;
    let mut words = cleaned.clone();
    if words.len() > 1 {
        if let Some(y) = words.last().and_then(|w| plausible_year(strip(w))) {
            year = Some(y);
            words.pop();
        } else if let Some(y) = words.first().and_then(|w| plausible_year(strip(w))) {
            year = Some(y);
            words.remove(0);
        }
    }
    let text_raw = words.join(" ");
    Parsed {
        full: fold(raw),
        text: fold(&text_raw),
        text_raw,
        year,
    }
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur.push((prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// How well folded title `t` matches folded query `q`, 0 to 1: 1 exact, about 0.8 when the title
/// starts with the query as whole words, 0.6 to 0.7 when it holds every word, below 1 for a typo.
pub fn similarity(q: &str, t: &str) -> f64 {
    if q.is_empty() || t.is_empty() {
        return 0.0;
    }
    if q == t {
        return 1.0;
    }
    let ratio = q.chars().count() as f64 / t.chars().count() as f64;
    if t.starts_with(q) && t[q.len()..].starts_with(' ') {
        return 0.78 + 0.1 * ratio;
    }
    let qw: Vec<&str> = q.split(' ').collect();
    let tw: Vec<&str> = t.split(' ').collect();
    if qw.len() > 1 && qw.iter().all(|w| tw.contains(w)) {
        return 0.6 + 0.1 * (qw.len() as f64 / tw.len() as f64);
    }
    let (qc, tc): (Vec<char>, Vec<char>) = (q.chars().collect(), t.chars().collect());
    let longest = qc.len().max(tc.len());
    if qc.len().min(tc.len()) < 4 || qc.len().abs_diff(tc.len()) * 4 > longest {
        return 0.0;
    }
    // A typo or two, not a different title: one edit per six letters, at most four.
    let edits = levenshtein(&qc, &tc);
    let s = 1.0 - edits as f64 / longest as f64;
    if s >= 0.75 && edits <= (1 + longest / 6).min(4) {
        s * 0.98
    } else {
        0.0
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn year_of(v: &Value) -> Option<i32> {
    ["release_date", "first_air_date"]
        .iter()
        .find_map(|k| str_of(v, k))
        .and_then(|d| d.get(..4))
        .and_then(|y| y.parse().ok())
}

/// Best match of an entry's names against the query.
fn match_of(v: &Value, q: &Parsed) -> f64 {
    let names = ["title", "original_title", "name", "original_name"];
    let mut best = 0.0f64;
    for n in names.iter().filter_map(|k| str_of(v, k)) {
        let t = fold(n);
        let mut s = similarity(&q.full, &t);
        if q.year.is_some() {
            let factor = if year_of(v) == q.year { 1.0 } else { 0.8 };
            s = s.max(similarity(&q.text, &t) * factor);
        }
        best = best.max(s);
    }
    best
}

/// How much a title's popularity counts: an unknown exact match (0.4) must not beat the well-known
/// title a typo points at, and among well-known titles the bigger one leads a little.
fn weight(pop: f64) -> f64 {
    let l = pop.ln_1p();
    0.4 + 0.6 * (l / 3.4).min(1.0) + 0.03 * l
}

/// Order score of an entry: the match weighted by popularity, and TMDB's own order as the last tie-break.
/// TMDB also finds titles by names this code does not see (a translation, the Japanese title): its
/// first answer, when it is a known title, counts as a middling match.
fn score(v: &Value, q: &Parsed, idx: usize, n: usize) -> f64 {
    let pop = v
        .get("popularity")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let mut m = match_of(v, q);
    if m == 0.0 && idx == 0 && pop >= 5.0 {
        m = 0.7;
    }
    let mut s = m * weight(pop);
    if v.get("media_type").and_then(Value::as_str) == Some("person") {
        s *= 0.9;
    }
    s + 0.2 * (1.0 - idx as f64 / n.max(1) as f64)
}

fn key_of(v: &Value) -> Option<(String, i64)> {
    Some((
        str_of(v, "media_type")?.to_owned(),
        v.get("id").and_then(Value::as_i64)?,
    ))
}

/// Adds `more` after `into` without doubles (same type and id).
pub fn merge(into: &mut Vec<Value>, more: Vec<Value>) {
    for v in more {
        let Some(k) = key_of(&v) else { continue };
        if !into.iter().any(|e| key_of(e).as_ref() == Some(&k)) {
            into.push(v);
        }
    }
}

/// Sorts best first; entries that match nothing keep TMDB's order, after those that do.
pub fn rank(items: Vec<Value>, q: &Parsed) -> Vec<Value> {
    let n = items.len();
    let mut scored: Vec<(f64, Value)> = items
        .into_iter()
        .enumerate()
        .map(|(i, v)| (score(&v, q, i, n), v))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, v)| v).collect()
}

/// Whether the merged results hold a convincing hit: a good match that is not an unknown oddity.
pub fn convincing(items: &[Value], q: &Parsed) -> bool {
    items.iter().any(|v| {
        let pop = v.get("popularity").and_then(Value::as_f64).unwrap_or(0.0);
        match_of(v, q) >= 0.75 && pop >= 3.0
    })
}

/// Extra searches for a text TMDB found nothing good for. TMDB matches the last word as a start
/// ("Interstel" finds Interstellar) but no wrong letters, so each long word is tried alone and
/// shortened, and each word alone: the best match is picked by `similarity` afterwards.
pub fn fallback_queries(q: &Parsed) -> Vec<String> {
    let words: Vec<&str> = q.text_raw.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String, min: usize| {
        if s.chars().count() >= min && !out.contains(&s) {
            out.push(s);
        }
    };
    let mut by_len: Vec<&str> = words.clone();
    by_len.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    if words.len() > 1 {
        for w in by_len.iter().filter(|w| w.chars().count() >= 3).take(2) {
            add((*w).to_owned(), 3);
        }
    }
    for w in by_len.iter().take(2) {
        let chars: Vec<char> = w.chars().collect();
        for cut in 1..=3 {
            if chars.len() >= 4 + cut {
                add(chars[..chars.len() - cut].iter().collect(), 4);
            }
        }
    }
    out.truncate(7);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_year_is_split_off_unless_it_is_the_title() {
        let p = parse("Dune 2021");
        assert_eq!((p.text.as_str(), p.year), ("dune", Some(2021)));
        assert_eq!(parse("Joker (2019)").year, Some(2019));
        assert_eq!(parse("1984 Brazil").year, Some(1984));
        assert_eq!(parse("1917").year, None);
        assert_eq!(
            parse("Blade Runner 2049").year,
            None,
            "a future year is part of the title"
        );
        assert_eq!(parse("Wonder Woman 1984").full, "wonder woman 1984");
    }

    #[test]
    fn folding_ignores_case_accents_punctuation_and_a_leading_article() {
        assert_eq!(fold("The Matrix"), fold("matrix"));
        assert_eq!(fold("Shōgun"), "shogun");
        assert_eq!(fold("Amélie"), "amelie");
        assert_eq!(
            fold("Harry Potter and the Philosopher's Stone"),
            "harry potter and the philosophers stone"
        );
        assert_eq!(fold("Fast & Furious"), "fast and furious");
        assert_eq!(fold("The"), "the", "an article alone stays");
    }

    #[test]
    fn similarity_orders_exact_start_words_and_typos() {
        let exact = similarity("dune", "dune");
        let start = similarity("dune", "dune part two");
        let words = similarity("part two", "dune part two");
        let typo = similarity("gladiater", "gladiator");
        assert!(exact > typo && typo > start && start > words && words > 0.0);
        assert_eq!(
            similarity("dune", "dunes of mars"),
            0.0,
            "a word start inside a word is no match"
        );
        assert_eq!(
            similarity("abc", "abd"),
            0.0,
            "short texts get no typo credit"
        );
    }

    #[test]
    fn the_known_title_beats_an_obscure_exact_one_a_typo_points_at() {
        let q = parse("Interstelar");
        let junk =
            json!({"id": 1, "media_type": "movie", "title": "Interstelar", "popularity": 0.3});
        let real =
            json!({"id": 2, "media_type": "movie", "title": "Interstellar", "popularity": 76.0});
        let r = rank(vec![junk, real], &q);
        assert_eq!(r[0]["id"], 2);
    }

    #[test]
    fn fallbacks_try_words_alone_and_shortened() {
        let f = fallback_queries(&parse("Brekaing Bad"));
        assert!(
            f.contains(&"Bad".to_owned()) || f.contains(&"Brekaing".to_owned()),
            "{f:?}"
        );
        assert!(f.contains(&"Brekain".to_owned()), "{f:?}");
        assert!(fallback_queries(&parse("ab")).is_empty());
        assert!(fallback_queries(&parse("Gladiater")).contains(&"Gladiat".to_owned()));
    }
}
