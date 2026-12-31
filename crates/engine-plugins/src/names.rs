//! Names that would pass for the server or for us: "Swiftly" in any spelling, and the words the
//! server speaks under itself.

use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Latin,
    Greek,
    Cyrillic,
    Hebrew,
    Arabic,
    Devanagari,
    Thai,
    EastAsian,
}

/// The letters a name can have. What is not here is refused, so nothing has to be known about it.
fn script(c: char) -> Option<Script> {
    Some(match c {
        'a'..='z' | 'A'..='Z' | 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='\u{17e}' => Script::Latin,
        'Ά' | 'Έ'..='ώ' => Script::Greek,
        'Ѐ'..='ѿ' | 'Ҋ'..='ӿ' => Script::Cyrillic,
        'א'..='ת' => Script::Hebrew,
        'ء'..='ي' | 'ً'..='ْ' | 'ٱ'..='ۓ' => Script::Arabic,
        '\u{900}'..='\u{963}' => Script::Devanagari,
        '\u{e01}'..='\u{e3a}' | '\u{e40}'..='\u{e4e}' => Script::Thai,
        'ぁ'..='ゖ' | 'ァ'..='ヺ' | 'ー' | '々' | '一'..='\u{9fff}' | '가'..='힣' => {
            Script::EastAsian
        }
        _ => return None,
    })
}

/// Letters of usual scripts, digits, spaces and a few signs; one script in every word.
pub(crate) fn is_plain(s: &str) -> bool {
    let s: String = s.nfc().collect();
    let signs = |c: char| " -_.,:&'’()/+".contains(c);
    let known = |c: char| c.is_ascii_digit() || signs(c) || script(c).is_some();
    s.chars().all(known)
        && s.split(signs).all(|w| {
            let mut all = w.chars().filter_map(script);
            let first = all.next();
            all.all(|x| Some(x) == first)
        })
}

/// A plain name as the eye takes it: small letters without marks, signs and gaps, and every letter
/// that looks like one of `swiftly` as that letter. `i` stands for `l` and `1` too.
fn look(s: &str) -> String {
    let plain: String = s
        .nfkd()
        .flat_map(char::to_lowercase)
        .filter_map(|c| match c {
            'l' | 'ł' | 'ı' | '1' | 'і' | 'ӏ' | 'ι' => Some('i'),
            '5' | 'ѕ' => Some('s'),
            'ԝ' | 'ѡ' | 'ω' | 'ш' | 'щ' => Some('w'),
            'ғ' | 'ϝ' => Some('f'),
            '7' | '+' | 'т' | 'τ' | 'ŧ' => Some('t'),
            'у' | 'ү' | 'ұ' | 'γ' | 'υ' => Some('y'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect();
    plain.replace("vv", "w").replace("uu", "w")
}

/// "Swiftly" is in it, whatever the spelling, or something that can not be told apart from it.
pub(crate) fn is_ours(s: &str) -> bool {
    !is_plain(s) || look(s).contains(&look("Swiftly"))
}

/// A name the server itself could speak under.
pub(crate) fn is_taken(s: &str) -> bool {
    const TAKEN: [&str; 9] = [
        "Server",
        "System",
        "Engine",
        "Admin",
        "Administrator",
        "Plugin",
        "Plugins",
        "Media Server",
        "Development",
    ];
    let l = look(s);
    is_ours(s) || l.is_empty() || TAKEN.iter().any(|t| look(t) == l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_name_in_any_spelling_is_ours() {
        for s in [
            "Swiftly",
            " swiftly ",
            "SWIFTLY",
            "S w i f t l y",
            "Swift-ly",
            "Swiftly Engine",
            "The Swiftly plugins",
            "SwiftIy",
            "Sw1ftly",
            "5wiftly",
            "Svviftly",
            "Swíftlÿ",
            "Ѕwiftly",
            "Ѕ wiftly",
            "Swіftly",
            "Ｓｗｉｆｔｌｙ",
            "Swift\u{ad}ly",
            "Swift\u{34f}ly",
            "𝐒𝐰𝐢𝐟𝐭𝐥𝐲",
            "Ⓢⓦⓘⓕⓣⓛⓨ",
            "Swiftʟy",
            "Swi\u{17f}tly",
            "\u{17f}wiftly",
            "Swift\u{1c0}y",
            "Swift\u{2223}y",
            "\u{a4e2}\u{a4ea}\u{a4f2}\u{a4dd}\u{a4d4}\u{a4e1}\u{a4ec}",
            "ЅԜІҒТӀҮ",
            "Swift\u{1f40}ly",
        ] {
            assert!(is_ours(s), "{s}");
        }
        for s in [
            "Kim",
            "Milestones",
            "New by year",
            "Evening tags",
            "Кино",
            "映画 log",
            "Café",
            "Swift tools",
            "Kim's plugins",
            "Мои фильмы",
            "Größe & Łódź 2.0",
            "夜の映画",
        ] {
            assert!(!is_ours(s) && !is_taken(s), "{s}");
        }
        for s in ["Server", "S Y S T E M", "...", "Development"] {
            assert!(is_taken(s), "{s}");
        }
    }
}
