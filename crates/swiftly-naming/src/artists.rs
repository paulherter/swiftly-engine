//! Artist tags into people: one tag holds "A feat. B", "A & B", "A; B" and so on.

use unicode_normalization::UnicodeNormalization;

/// Words that start a guest clause in a tag (matched as whole words, any case).
const FEAT: [&str; 5] = ["feat.", "feat", "ft.", "ft", "featuring"];

/// Splits an artist tag into the people it names, in tag order, without empty parts.
/// `;` separates people everywhere. A guest clause (feat./ft./featuring, also in brackets) splits
/// off the guests, and inside that clause `,` and `&` separate them too. The main part is never
/// split at `,`, `&`, `x` or "with": band names use them ("Earth, Wind & Fire", "Mumford & Sons",
/// "Bob Marley & The Wailers") (reason: a wrong split invents people, a missed
/// one only keeps a duet as one name). The first name is the primary artist.
pub fn split_artist_names(tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in tag.split(';') {
        let words: Vec<&str> = seg.split_whitespace().collect();
        let at = words.iter().position(|w| {
            let w = w.trim_start_matches(['(', '[']).to_lowercase();
            FEAT.contains(&w.as_str())
        });
        let (main, guests) = match at {
            Some(i) => (&words[..i], &words[i + 1..]),
            None => (&words[..], &[][..]),
        };
        push(&main.join(" "), &mut out);
        for g in guests.join(" ").split([',', '&']) {
            push(g, &mut out);
        }
    }
    out
}

fn push(name: &str, out: &mut Vec<String>) {
    let n = name
        .trim()
        .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']'))
        .trim();
    if !n.is_empty() {
        out.push(n.to_string());
    }
}

/// The first person of an artist tag.
pub fn primary_artist(tag: &str) -> Option<String> {
    split_artist_names(tag).into_iter().next()
}

/// The key two spellings of one name share: Unicode NFC, lower case, trimmed.
pub fn artist_key(name: &str) -> String {
    name.trim().nfc().collect::<String>().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_usual_joiners() {
        assert_eq!(split_artist_names("A feat. B"), ["A", "B"]);
        assert_eq!(split_artist_names("A FT B"), ["A", "B"]);
        assert_eq!(split_artist_names("A (feat. B & C)"), ["A", "B", "C"]);
        assert_eq!(split_artist_names("A [ft. B, C]"), ["A", "B", "C"]);
        assert_eq!(split_artist_names("A; B"), ["A", "B"]);
        assert_eq!(split_artist_names("A Featuring B"), ["A", "B"]);
    }

    #[test]
    fn band_names_stay_whole() {
        assert_eq!(
            split_artist_names("Earth, Wind & Fire"),
            ["Earth, Wind & Fire"]
        );
        assert_eq!(split_artist_names("Mumford & Sons"), ["Mumford & Sons"]);
        assert_eq!(
            split_artist_names("Tyler, the Creator"),
            ["Tyler, the Creator"]
        );
        assert_eq!(
            split_artist_names("Bob Marley & The Wailers feat. B"),
            ["Bob Marley & The Wailers", "B"]
        );
        assert_eq!(
            split_artist_names("Nick Cave with Kylie"),
            ["Nick Cave with Kylie"]
        );
    }

    #[test]
    fn whole_words_only() {
        assert_eq!(split_artist_names("Withers"), ["Withers"]);
        assert_eq!(split_artist_names("Daft Punk"), ["Daft Punk"]);
        assert_eq!(split_artist_names("Xzibit"), ["Xzibit"]);
        assert_eq!(split_artist_names("Malcolm X"), ["Malcolm X"]);
        assert_eq!(split_artist_names("  "), Vec::<String>::new());
    }

    #[test]
    fn key_ignores_case_and_composition() {
        assert_eq!(artist_key("Caf\u{e9}"), artist_key("CAFE\u{301}"));
        assert_eq!(primary_artist("A feat. B").as_deref(), Some("A"));
    }
}
