//! The last log lines, kept in memory for the support bundle (OPS-1). The server's log writer
//! feeds it; secrets that a line might carry are masked before it is stored.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

/// Lines kept.
pub const KEEP: usize = 500;
/// A longer line is cut (a stray huge value must not fill the memory).
const MAX_LINE: usize = 2000;

fn ring() -> &'static Mutex<VecDeque<String>> {
    static RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(VecDeque::with_capacity(KEEP)))
}

/// Masks the value after `api_key=`, `token=`, `password=`, `secret=` and similar names, and
/// the value of an `Authorization`/`X-Emby-Token`-style header, and removes terminal colours.
pub fn scrub(line: &str) -> String {
    let mut clean = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // ANSI escape: skip to the final letter.
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            clean.push(c);
        }
    }
    let lower = clean.to_ascii_lowercase();
    let mut out = String::with_capacity(clean.len());
    let mut i = 0;
    let bytes = clean.as_bytes();
    while i < clean.len() {
        let hit = [
            "api_key",
            "apikey",
            "token",
            "password",
            "passwd",
            "secret",
            "authorization",
        ]
        .iter()
        .find(|k| lower[i..].starts_with(**k));
        if let Some(k) = hit {
            let mut j = i + k.len();
            // the rest of a name like `x_token`, then the separator
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let name_end = j;
            while j < bytes.len() && matches!(bytes[j], b'=' | b':' | b' ' | b'"') {
                j += 1;
            }
            if j > name_end && matches!(bytes[name_end], b'=' | b':' | b'"') && j < bytes.len() {
                let end = clean[j..]
                    .find(|ch: char| {
                        ch.is_whitespace() || matches!(ch, '&' | '"' | ',' | '}' | ';')
                    })
                    .map_or(clean.len(), |p| j + p);
                if end > j {
                    out.push_str(&clean[i..j]);
                    out.push_str("***");
                    i = end;
                    continue;
                }
            }
        }
        let ch = clean[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    if out.len() > MAX_LINE {
        let mut cut = MAX_LINE;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
    }
    out
}

/// Stores one line (scrubbed); the oldest falls out beyond [`KEEP`].
pub fn push(line: &str) {
    let line = line.trim_end_matches(['\n', '\r']);
    if line.is_empty() {
        return;
    }
    let line = scrub(line);
    let mut r = ring().lock().unwrap_or_else(|p| p.into_inner());
    if r.len() >= KEEP {
        r.pop_front();
    }
    r.push_back(line);
}

/// The newest `n` lines, oldest first.
pub fn last(n: usize) -> Vec<String> {
    let r = ring().lock().unwrap_or_else(|p| p.into_inner());
    r.iter().skip(r.len().saturating_sub(n)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        let s = scrub("GET /Items?api_key=abc123&x=1 token=zzz\u{1b}[0m done");
        assert!(!s.contains("abc123") && !s.contains("zzz"), "{s}");
        assert!(s.contains("x=1") && s.contains("done"), "{s}");
        assert_eq!(scrub("password: hunter2 ok"), "password: *** ok");
        assert_eq!(scrub("plain line"), "plain line");
    }

    #[test]
    fn keeps_only_the_newest_lines() {
        for i in 0..KEEP + 20 {
            push(&format!("ring-test line {i}"));
        }
        let l = last(KEEP);
        assert_eq!(l.len(), KEEP);
        assert!(l.last().unwrap().ends_with(&format!("{}", KEEP + 19)));
    }
}
