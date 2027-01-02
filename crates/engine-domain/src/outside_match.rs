//! How close something the outside catalogues found is to what somebody typed, and which songs are
//! only another version of a song. Pure functions; whoever shows a list sorts by them.

use crate::music_requests::song_key;
use crate::search_text::{edits, plain, slips, umlauts};

fn words(text: &str) -> Vec<String> {
    umlauts(&plain(text))
        .split(' ')
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// How well `word` stands for the typed one, 0 to 100.
fn like(typed: &str, word: &str) -> u32 {
    if typed == word {
        return 100;
    }
    if typed.chars().count() >= 2 && word.starts_with(typed) {
        return 90;
    }
    match edits(typed, word, slips(typed)) {
        Some(0) => 90,
        Some(1) => 80,
        Some(_) => 70,
        None => 0,
    }
}

/// How close a hit is to the typed text, 0 to 10. Every typed word may stand in the title or in a name of `by`, in any
/// order and with a slip or two; what the title has beside the typed words makes it a bit less close. Equal numbers
/// are equally close: what is heard more goes first then.
pub fn closeness(typed: &str, title: &str, by: &[&str]) -> u8 {
    u8::try_from(hundredths(typed, title, by) / 10).unwrap_or(10)
}

/// The same from 0 to 1 for a song. A note in brackets nobody typed ("völlig losgelöst") hardly makes it another
/// one, and a text that goes on after the title is likely a line of the song.
pub fn nearness(typed: &str, title: &str, by: &[&str]) -> f64 {
    let whole = hundredths(typed, title, by);
    let mut best = f64::from(whole) / 100.0;
    let bare = without_notes(title);
    if !bare.is_empty() && bare != title.trim() && version_of(title).is_none() {
        best = best.max(f64::from(hundredths(typed, &bare, by)) / 100.0 * 0.98);
    }
    let (t, n) = (words(typed), words(&bare));
    if n.len() >= 2 && t.len() > n.len() && t.starts_with(&n) {
        best = best.max(0.88);
    }
    best
}

/// A title without what stands in brackets.
fn without_notes(title: &str) -> String {
    let mut depth = 0_u32;
    let mut out = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// [`closeness`] from 0 to 100.
fn hundredths(typed: &str, title: &str, by: &[&str]) -> u32 {
    let (typed, title) = (words(typed), words(title));
    let names: Vec<String> = by.iter().flat_map(|n| words(n)).collect();
    if typed.is_empty() || title.is_empty() {
        return 0;
    }
    let tight = typed.concat();
    if tight == title.concat() || tight == names.concat() {
        return 100;
    }
    let long = |w: &String| u32::try_from(w.chars().count()).unwrap_or(u32::MAX).min(20);
    let all: u32 = typed.iter().map(long).sum();
    let mut met = vec![false; title.len()];
    let mut found = 0;
    for t in &typed {
        let in_title = title.iter().map(|w| like(t, w)).enumerate();
        let in_title = in_title.max_by_key(|(at, n)| (*n, std::cmp::Reverse(*at)));
        let in_names = names.iter().map(|w| like(t, w)).max().unwrap_or(0);
        let (at, best) = in_title.unwrap_or((0, 0));
        if best > 0 {
            met[at] = true;
        }
        found += long(t) * best.max(in_names);
    }
    // Of a hundred: eighty for the typed words, twenty for a title without more in it.
    let typed_part = found * 80 / (all * 100);
    let more: u32 = title.iter().map(long).sum();
    let hit: u32 = title
        .iter()
        .zip(&met)
        .filter(|(_, m)| **m)
        .map(|(w, _)| long(w))
        .sum();
    typed_part + hit * 20 / more
}

/// Whether a typed word stands in none of the hits while others do: it is misspelled, or the catalogue
/// does not know it. Hits without any of the words were found by another name of theirs.
pub fn misses_a_word<'a>(typed: &str, hits: impl Iterator<Item = &'a str>) -> bool {
    let typed = words(typed);
    let hits: Vec<String> = hits.flat_map(words).collect();
    let there = |t: &String| hits.iter().any(|w| w.starts_with(t.as_str()));
    let known = typed.iter().filter(|t| there(t)).count();
    hits.is_empty() || (known > 0 && known < typed.len())
}

/// Notes that make another version of a song, in the languages titles come in.
const VERSIONS: [&str; 26] = [
    "instrumental",
    "instrumentals",
    "instrumentalversion",
    "acapella",
    "acappella",
    "a cappella",
    "a capella",
    "karaoke",
    "sped up",
    "spedup",
    "speed up",
    "nightcore",
    "slowed",
    "slowed down",
    "reverb",
    "remix",
    "remixed",
    "rmx",
    "mix",
    "bootleg",
    "mashup",
    "live",
    "unplugged",
    "backing track",
    "in concert",
    "concert",
];

/// Whether a note ("Live at Kiel", "Jo Remix") names another version. "Original Mix" is the song itself.
pub fn names_a_version(note: &str) -> bool {
    let note = format!(" {} ", plain(note));
    if [" original mix ", " album mix ", " single mix "].contains(&note.as_str()) {
        return false;
    }
    VERSIONS.iter().any(|v| note.contains(&format!(" {v} ")))
}

/// The song another version is made of, by [`song_key`]; `None` for the song itself. Only a note says so, in brackets or
/// behind a dash: "Live Forever" and "Remix to Ignition" are songs.
pub fn version_of(title: &str) -> Option<String> {
    let mut kept = String::new();
    let mut note = String::new();
    let (mut depth, mut found) = (0_u32, false);
    for c in title.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                if depth == 1 {
                    continue;
                }
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if names_a_version(&note) {
                        found = true;
                    } else {
                        kept.push_str(&format!("({note})"));
                    }
                    note.clear();
                    continue;
                }
            }
            _ => {}
        }
        if depth > 0 {
            note.push(c)
        } else {
            kept.push(c)
        }
    }
    if !note.is_empty() {
        if names_a_version(&note) {
            found = true;
        } else {
            kept.push_str(&format!("({note})"));
        }
    }
    let mut parts = kept.split(" - ");
    let mut base = parts.next().unwrap_or_default().to_owned();
    for p in parts {
        if names_a_version(p) {
            found = true;
        } else {
            base.push_str(" - ");
            base.push_str(p);
        }
    }
    (found && !base.trim().is_empty()).then(|| song_key(base.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_words_count_wherever_they_stand_and_whatever_was_mistyped() {
        let close = |q, t, by: &str| closeness(q, t, &[by]);
        assert_eq!(close("Glut", "Glut", "Pola"), 10);
        assert_eq!(close("pola glut", "Glut", "Pola"), 10);
        assert_eq!(close("acdc", "AC/DC", ""), 10);
        // A slip in both words still comes before another song of theirs and a song of another.
        let meant = close("bohemien rapsody queen", "Bohemian Rhapsody", "Queen");
        assert!(meant > close("bohemien rapsody queen", "Bohemien", "Joseph"));
        assert!(meant > close("bohemien rapsody queen", "We Will Rock You", "Queen"));
        // A word that is missing, a word that is too much.
        let short = close("smells teen spirit", "Smells Like Teen Spirit", "Nirvana");
        assert!(short >= 9, "{short}");
        assert!(close("glut", "Glut (Pola x Jo)", "DJ") < 10);
        assert!(close("glut", "Fjord", "Pola") < 3);
        assert_eq!(close("", "Fjord", ""), 0);
        assert_eq!(close("x", "", ""), 0);
    }

    #[test]
    fn a_note_in_brackets_and_the_rest_of_a_line_are_near_the_song() {
        let near = |q, t| nearness(q, t, &["Pola"]);
        assert!(near("glut", "Glut (völlig verbrannt)") > 0.95);
        assert!(near("völlig verbrannt", "Glut (völlig verbrannt)") > 0.85);
        assert!(near("glut", "Glut (Jo Remix)") < 0.9, "a remix is no note");
        assert!(near("glut", "Glut am Meer") < near("glut", "Glut (am Meer)"));
        let line = near("kalte glut du lässt mich nicht los", "Kalte Glut");
        assert!(line > 0.85 && line < near("kalte glut", "Kalte Glut"));
        assert!(
            near("glut du lässt mich nicht los", "Glut") < 0.6,
            "one word is no line"
        );
    }

    #[test]
    fn a_word_nobody_knows_is_looked_for_again() {
        let misses = |q, hits: &[&str]| misses_a_word(q, hits.iter().copied());
        assert!(misses("radiohaed", &[]));
        assert!(misses("taylor swfit", &["Taylor Davis", "James Taylor"]));
        assert!(!misses("taylor swift", &["Taylor Swift"]));
        assert!(!misses("taylor sw", &["Taylor Swift"]), "still typing");
        assert!(!misses("puff daddy", &["Diddy"]), "found by another name");
    }

    #[test]
    fn a_note_makes_a_version_and_a_word_in_a_title_does_not() {
        for v in [
            "Lied (Instrumental)",
            "Lied (A Cappella)",
            "Lied - Karaoke Version",
            "Lied (sped up)",
            "Lied [Slowed + Reverb]",
            "Lied (Jo Remix)",
            "Lied (Live at Kiel)",
            "Lied - Live",
            "Lied (feat. Jo) [Live]",
        ] {
            assert_eq!(version_of(v), Some(song_key("Lied")), "{v}");
        }
        for s in [
            "Lied",
            "Live Forever",
            "Lied (feat. Jo)",
            "Lied (Original Mix)",
            "Lied - 2011 Remaster",
            "(Live)",
            "Remix to Ignition",
            "Lied (Teil 2)",
            "Lied (Alive)",
        ] {
            assert_eq!(version_of(s), None, "{s}");
        }
    }
}
