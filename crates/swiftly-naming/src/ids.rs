//! Provider ids and edition tags inside names: `[tmdbid-603]`, `{imdb-tt0133093}`,
//! `tmdbid=603`, `{edition-Final Cut}`.

use crate::Provider;

pub(crate) struct Tags {
    pub ids: Vec<(Provider, String)>,
    pub edition: Option<String>,
    /// The input with every recognised tag cut out.
    pub text: String,
}

fn provider_of(key: &str) -> Option<Provider> {
    match key {
        "tmdbid" | "tmdb" => Some(Provider::Tmdb),
        "imdbid" | "imdb" => Some(Provider::Imdb),
        "tvdbid" | "tvdb" => Some(Provider::Tvdb),
        "anidbid" | "anidb" => Some(Provider::Anidb),
        _ => None,
    }
}

fn valid_value(p: Provider, v: &str) -> Option<String> {
    let v = v.trim().to_lowercase();
    if p == Provider::Imdb {
        let digits = v.strip_prefix("tt")?;
        if (1..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(v);
        }
        return None;
    }
    if (1..=12).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()) {
        Some(v)
    } else {
        None
    }
}

enum Tag {
    Id(Provider, String),
    Edition(String),
}

/// `key-value`, `key=value` or `edition-Name` (the whole bracket content).
fn parse_tag(content: &str) -> Option<Tag> {
    let c = content.trim();
    if c.chars().count() > 80 {
        return None;
    }
    let lower = c.to_lowercase();
    if let Some(rest) = lower.strip_prefix("edition-") {
        if !rest.trim().is_empty() {
            let name: String = c.chars().skip("edition-".chars().count()).collect();
            return Some(Tag::Edition(name.replace('_', " ").trim().to_string()));
        }
        return None;
    }
    let key_len = c
        .chars()
        .take_while(|ch| !matches!(ch, '-' | '=' | ':'))
        .count();
    if key_len == c.chars().count() {
        return None;
    }
    let key: String = c.chars().take(key_len).collect::<String>().to_lowercase();
    let prov = provider_of(&key)?;
    let value_str: String = c.chars().skip(key_len + 1).collect();
    let value = valid_value(prov, &value_str)?;
    Some(Tag::Id(prov, value))
}

/// Bare `tmdbid=123` / `imdbid-tt1`: only the `...id` keys, never `tmdb-5`.
fn bare_tag(chars: &[char], i: usize) -> Option<(Provider, String, usize)> {
    if i > 0 && chars[i - 1].is_alphanumeric() {
        return None;
    }
    let mut j = i;
    while j < chars.len() && chars[j].is_ascii_alphabetic() {
        j += 1;
    }
    let key: String = chars[i..j].iter().collect::<String>().to_lowercase();
    if !key.ends_with("id") {
        return None;
    }
    let prov = provider_of(&key)?;
    if j >= chars.len() || !matches!(chars[j], '=' | '-' | ':') {
        return None;
    }
    let mut k = j + 1;
    while k < chars.len() && chars[k].is_ascii_alphanumeric() {
        k += 1;
    }
    let value = valid_value(prov, &chars[j + 1..k].iter().collect::<String>())?;
    Some((prov, value, k))
}

pub(crate) fn scan_tags(name: &str) -> Tags {
    let chars: Vec<char> = name.chars().collect();
    let mut ids: Vec<(Provider, String)> = Vec::new();
    let mut edition = None;
    let mut text = String::with_capacity(name.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let close = match c {
            '[' => Some(']'),
            '{' => Some('}'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(close) = close {
            let limit = (i + 90).min(chars.len());
            if let Some(off) = chars[i + 1..limit].iter().position(|&x| x == close) {
                let content: String = chars[i + 1..i + 1 + off].iter().collect();
                if let Some(tag) = parse_tag(&content) {
                    match tag {
                        Tag::Id(p, v) => ids.push((p, v)),
                        Tag::Edition(e) => {
                            edition.get_or_insert(e);
                        }
                    }
                    text.push(' ');
                    i += off + 2;
                    continue;
                }
            }
        } else if let Some((p, v, end)) = bare_tag(&chars, i) {
            ids.push((p, v));
            text.push(' ');
            i = end;
            continue;
        }
        text.push(c);
        i += 1;
    }
    ids.sort();
    ids.dedup();
    Tags { ids, edition, text }
}

/// Provider ids found in a file or folder name, sorted by provider.
pub fn provider_ids_in(name: &str) -> Vec<(Provider, String)> {
    scan_tags(crate::text::cap(name)).ids
}
