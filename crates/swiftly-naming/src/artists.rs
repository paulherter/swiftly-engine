//! Artist tags into people: one tag holds "A feat. B", "A & B", "A; B" and so on.

use unicode_normalization::UnicodeNormalization;

/// Words that start a guest clause in a tag (matched as whole words, any case).
const FEAT: [&str; 5] = ["feat.", "feat", "ft.", "ft", "featuring"];

/// Splits an artist tag into the people it names, in tag order, without empty parts.
/// `;` separates people everywhere. A guest clause (feat./ft./featuring, also in brackets) splits
/// off the guests, and inside that clause `,` and `&` separate them too, except where they belong to
/// a name ([`WHOLE`], "& The ...", "& Sons"). The main part is never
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
        for g in guests_of(&guests.join(" ")) {
            push(&g, &mut out);
        }
    }
    out
}

/// Names with a `,` or `&` in them that guests are often called by. A name that is not here comes
/// apart in a guest clause; as the main artist every name stays whole.
const WHOLE: [&str; 30] = [
    "tyler, the creator",
    "earth, wind & fire",
    "blood, sweat & tears",
    "crosby, stills & nash",
    "crosby, stills, nash & young",
    "emerson, lake & palmer",
    "peter, paul and mary",
    "peter, paul & mary",
    "simon & garfunkel",
    "hall & oates",
    "daryl hall & john oates",
    "ike & tina turner",
    "sonny & cher",
    "sam & dave",
    "peaches & herb",
    "captain & tennille",
    "salt & pepa",
    "chase & status",
    "above & beyond",
    "axwell & ingrosso",
    "axwell /\\ ingrosso",
    "dimitri vegas & like mike",
    "macklemore & ryan lewis",
    "brooks & dunn",
    "dan & shay",
    "angus & julia stone",
    "iron & wine",
    "belle & sebastian",
    "coheed & cambria",
    "zion & lennox",
];
/// What follows `&` in a name of one act: "Kool & The Gang", "Mumford & Sons".
const TAIL: [&str; 6] = ["the ", "sons", "his ", "her ", "friends", "co."];
/// Acts of their own whose name starts with "The" and who sing with others.
const THE: [&str; 3] = ["the weeknd", "the kid laroi", "the game"];

/// The guests of a clause: apart at `,` and `&`, names that carry those signs whole.
fn guests_of(clause: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut one = String::new();
    let mut rest = clause;
    let ends = |s: &str| {
        let s = s.trim_start_matches([')', ']']);
        s.trim_start().is_empty() || s.trim_start().starts_with([',', '&'])
    };
    while let Some(c) = rest.chars().next() {
        if one.trim().is_empty() {
            let from = rest.trim_start();
            if let Some(n) = WHOLE.iter().find_map(|w| {
                let head = from.get(..w.len())?;
                (head.to_lowercase() == **w && ends(&from[w.len()..])).then_some(w.len())
            }) {
                out.push(from[..n].to_owned());
                one.clear();
                rest = from[n..].trim_start_matches([' ', ')', ']']);
                rest = rest.strip_prefix([',', '&']).unwrap_or(rest);
                continue;
            }
        }
        let after = &rest[c.len_utf8()..];
        let next = after.trim_start().to_lowercase();
        let tail = c == '&'
            && !one.trim().is_empty()
            && TAIL.iter().any(|t| next.starts_with(t))
            && !THE.iter().any(|t| next.starts_with(t));
        if matches!(c, ',' | '&') && !tail {
            out.push(std::mem::take(&mut one));
        } else {
            one.push(c);
        }
        rest = after;
    }
    out.push(one);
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
    fn guests_with_a_comma_or_an_and_in_their_name_stay_whole() {
        for (tag, people) in [
            (
                "X feat. Tyler, The Creator",
                &["X", "Tyler, The Creator"][..],
            ),
            ("X feat. Simon & Garfunkel", &["X", "Simon & Garfunkel"]),
            (
                "X (feat. A, Tyler, The Creator & B)",
                &["X", "A", "Tyler, The Creator", "B"],
            ),
            ("X (feat. Simon & Garfunkel)", &["X", "Simon & Garfunkel"]),
            ("X ft. Kool & The Gang", &["X", "Kool & The Gang"]),
            ("X feat. A & The Weeknd", &["X", "A", "The Weeknd"]),
            ("X feat. A, The Weeknd", &["X", "A", "The Weeknd"]),
            ("X feat. Mumford & Sons, B", &["X", "Mumford & Sons", "B"]),
            ("X feat. Tyler & B", &["X", "Tyler", "B"]),
            ("X feat. Simon & Garfunkels", &["X", "Simon", "Garfunkels"]),
            ("X feat. Ä, Ö & Ü", &["X", "Ä", "Ö", "Ü"]),
        ] {
            assert_eq!(split_artist_names(tag), people, "{tag}");
        }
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
