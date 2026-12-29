//! Lyrics of a track: one parser for every API (Jellyfin, Swiftly, OpenSubsonic). The text
//! comes from a sidecar (`.lrc`, `.elrc`, `.txt`) or from the tags the scan stored (ID3
//! USLT/SYLT, Vorbis/FLAC `LYRICS`, MP4 `©lyr`); the routes only map the result to their shape.
//!
//! Rules follow what Jellyfin 10.10 does with an LRC file (`LrcLyricParser`: lines sorted by
//! start, text trimmed, only timed lines when any line is timed) and with a plain text
//! (`TxtLyricParser`: one line per line). Metadata tags (`[ti:]`, `[ar:]`, `[al:]`, `[au:]`,
//! `[length:]`, `[by:]`, `[offset:]`, `[re:]`, `[ve:]`) are kept apart from the lines. Word
//! stamps of an enhanced LRC (`<00:12.34>`) are folded into their line. The offset is reported,
//! never applied, as Jellyfin reports it.

use engine_domain::{Id, Result};

use crate::{Core, Session};

/// One line of lyrics; `start_ms` only in a synced text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricLine {
    pub start_ms: Option<i64>,
    pub text: String,
}

/// The header tags of an LRC file that were present.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricMeta {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// `[au:]`, the author of the lyrics.
    pub author: Option<String>,
    /// `[by:]`, who made the LRC file.
    pub by: Option<String>,
    /// `[length:mm:ss]` of the song.
    pub length_ms: Option<i64>,
    /// `[offset:+/-ms]`: positive = the stamps run early. Not applied to the lines.
    pub offset_ms: Option<i64>,
    /// `[re:]`, the program that wrote the file.
    pub creator: Option<String>,
    /// `[ve:]`, its version.
    pub version: Option<String>,
}

/// Parsed lyrics. `synced` is true when any line carries a time; the untimed lines of such a
/// text are dropped (Jellyfin does the same), and the lines are in time order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lyrics {
    pub synced: bool,
    pub lines: Vec<LyricLine>,
    pub meta: LyricMeta,
}

impl Lyrics {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// Parses an LRC, enhanced LRC or plain text. Never fails: a text that is no LRC is plain lines.
pub fn parse(text: &str) -> Lyrics {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut meta = LyricMeta::default();
    let mut timed: Vec<(i64, String)> = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps: Vec<i64> = Vec::new();
        let mut only_meta = false;
        while let Some(r) = rest.strip_prefix('[') {
            let Some((tag, after)) = r.split_once(']') else {
                break;
            };
            if let Some(ms) = parse_stamp(tag) {
                stamps.push(ms);
                rest = after.trim_start();
            } else if let Some((key, value)) = tag.split_once(':') {
                meta.set(key.trim(), value.trim());
                only_meta = true;
                rest = after.trim_start();
            } else {
                break;
            }
        }
        let line = fold_word_stamps(rest);
        if stamps.is_empty() {
            if !only_meta && !line.is_empty() {
                plain.push(line);
            }
            continue;
        }
        if line.is_empty() {
            continue;
        }
        for st in stamps {
            timed.push((st, line.clone()));
        }
    }
    let synced = !timed.is_empty();
    let lines = if synced {
        timed.sort_by_key(|l| l.0);
        timed
            .into_iter()
            .map(|(start, text)| LyricLine {
                start_ms: Some(start),
                text,
            })
            .collect()
    } else {
        plain
            .into_iter()
            .map(|text| LyricLine {
                start_ms: None,
                text,
            })
            .collect()
    };
    Lyrics {
        synced,
        lines,
        meta,
    }
}

impl LyricMeta {
    fn set(&mut self, key: &str, value: &str) {
        if value.is_empty() {
            return;
        }
        let v = || Some(value.to_owned());
        match key.to_ascii_lowercase().as_str() {
            "ti" => self.title = v(),
            "ar" => self.artist = v(),
            "al" => self.album = v(),
            "au" => self.author = v(),
            "by" => self.by = v(),
            "re" => self.creator = v(),
            "ve" => self.version = v(),
            "length" => self.length_ms = parse_stamp(value),
            "offset" => {
                self.offset_ms = value
                    .trim_start_matches('+')
                    .parse::<i64>()
                    .ok()
                    .filter(|_| !value.contains(':'));
            }
            _ => {}
        }
    }
}

/// `mm:ss`, `mm:ss.xx`, `mm:ss.xxx`, `mm:ss:xx` (centiseconds, an older LRC form) or
/// `hh:mm:ss.xx` to milliseconds; `None` for anything else (a metadata tag).
fn parse_stamp(tag: &str) -> Option<i64> {
    let tag = tag.trim();
    if tag.is_empty()
        || !tag
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b':' || b == b'.')
    {
        return None;
    }
    let parts: Vec<&str> = tag.split(':').collect();
    let (hours, minutes, secs) = match parts.as_slice() {
        [m, s] => (0u64, m.parse::<u64>().ok()?, (*s).to_owned()),
        // `mm:ss:xx` (centiseconds) when the last part has no dot and two digits; else `hh:mm:ss`.
        [a, b, c] if !c.contains('.') && c.len() == 2 && !b.contains('.') && a.len() <= 2 => {
            (0u64, a.parse::<u64>().ok()?, format!("{b}.{c}"))
        }
        [h, m, s] => (
            h.parse::<u64>().ok()?,
            m.parse::<u64>().ok()?,
            (*s).to_owned(),
        ),
        _ => return None,
    };
    let secs: f64 = secs.parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let ms = ((hours * 3600 + minutes * 60) as f64 * 1000.0 + secs * 1000.0).round();
    i64::try_from(ms as u128).ok()
}

/// Removes `<mm:ss.xx>` word stamps of an enhanced LRC and squeezes the spaces they leave.
fn fold_word_stamps(line: &str) -> String {
    if !line.contains('<') {
        return line.trim().to_owned();
    }
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('<') {
        let (before, after) = rest.split_at(open);
        out.push_str(before);
        match after[1..].split_once('>') {
            Some((tag, tail)) if parse_stamp(tag).is_some() => rest = tail,
            _ => {
                out.push('<');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Core {
    /// The lyrics of a track: a sidecar next to the file first, else the lyrics in its tags;
    /// `None` without any (also when the text parses to no line).
    pub fn lyrics(&self, s: &Session, item: Id) -> Result<Option<Lyrics>> {
        let Some(text) = self.lyrics_text(s, item)? else {
            return Ok(None);
        };
        let parsed = parse(&text);
        Ok((!parsed.is_empty()).then_some(parsed))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn flat(l: &Lyrics) -> Vec<(Option<i64>, &str)> {
        l.lines
            .iter()
            .map(|x| (x.start_ms, x.text.as_str()))
            .collect()
    }

    #[test]
    fn synced_lines_are_sorted_and_tags_become_meta() {
        let l = parse(
            "\u{feff}[ti:Song]\r\n[ar:Band]\r\n[al:Album]\r\n[length:03:45]\r\n[offset:+250]\r\n\
             [00:12.50]Second\r\n[00:01.00]First\r\n[00:20.00][00:30.00]Chorus\r\n",
        );
        assert!(l.synced);
        assert_eq!(
            flat(&l),
            [
                (Some(1000), "First"),
                (Some(12500), "Second"),
                (Some(20000), "Chorus"),
                (Some(30000), "Chorus")
            ]
        );
        assert_eq!(l.meta.title.as_deref(), Some("Song"));
        assert_eq!(l.meta.artist.as_deref(), Some("Band"));
        assert_eq!(l.meta.album.as_deref(), Some("Album"));
        assert_eq!(l.meta.length_ms, Some(225_000));
        assert_eq!(l.meta.offset_ms, Some(250));
    }

    #[test]
    fn untimed_lines_of_a_synced_text_are_dropped_as_jellyfin_does() {
        let l = parse("Just words\n\n[00:05.00]one timed\n[00:07]two");
        assert!(l.synced);
        assert_eq!(flat(&l), [(Some(5000), "one timed"), (Some(7000), "two")]);
    }

    #[test]
    fn plain_text_is_one_line_per_line_without_times() {
        let l = parse("Plain one\n\n  Plain two  \n[ti:x]\n");
        assert!(!l.synced);
        assert_eq!(flat(&l), [(None, "Plain one"), (None, "Plain two")]);
        assert_eq!(l.meta.title.as_deref(), Some("x"));
        let empty = parse("  \n[ti:x]");
        assert!(!empty.synced && empty.is_empty());
    }

    #[test]
    fn stamp_forms_and_word_stamps() {
        assert_eq!(parse_stamp("01:02"), Some(62_000));
        assert_eq!(parse_stamp("01:02.5"), Some(62_500));
        assert_eq!(parse_stamp("01:02.345"), Some(62_345));
        assert_eq!(parse_stamp("01:02:34"), Some(62_340));
        assert_eq!(parse_stamp("1:00:02.5"), Some(3_602_500));
        assert_eq!(parse_stamp("ar"), None);
        assert_eq!(parse_stamp("-1:00"), None);
        let l =
            parse("[00:10.00]<00:10.00>Hello <00:10.50>there  <00:11.00>world\n[00:12.00]a < b");
        assert_eq!(
            flat(&l),
            [(Some(10_000), "Hello there world"), (Some(12_000), "a < b")]
        );
    }

    #[test]
    fn a_line_with_a_broken_tag_is_kept_as_text() {
        let l = parse("[00:01.00]ok\n[not closed\n[00:02.00]");
        assert_eq!(flat(&l), [(Some(1000), "ok")]);
        let p = parse("[not closed\nmore");
        assert_eq!(flat(&p), [(None, "[not closed"), (None, "more")]);
    }
}
