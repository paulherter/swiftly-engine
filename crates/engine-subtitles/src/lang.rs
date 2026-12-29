//! Language codes. Jellyfin clients speak ISO 639-2 (`eng`), OpenSubtitles and file names speak
//! ISO 639-1 (`en`). Both are accepted; a region tag (`pt-BR`) keeps its base language.

const TABLE: &[(&str, &str)] = &[
    ("ara", "ar"),
    ("bul", "bg"),
    ("cat", "ca"),
    ("ces", "cs"),
    ("cze", "cs"),
    ("dan", "da"),
    ("deu", "de"),
    ("ger", "de"),
    ("ell", "el"),
    ("gre", "el"),
    ("eng", "en"),
    ("spa", "es"),
    ("est", "et"),
    ("eus", "eu"),
    ("baq", "eu"),
    ("fas", "fa"),
    ("per", "fa"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("fre", "fr"),
    ("heb", "he"),
    ("hin", "hi"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("ind", "id"),
    ("isl", "is"),
    ("ice", "is"),
    ("ita", "it"),
    ("jpn", "ja"),
    ("kor", "ko"),
    ("lit", "lt"),
    ("lav", "lv"),
    ("mkd", "mk"),
    ("mac", "mk"),
    ("msa", "ms"),
    ("may", "ms"),
    ("nld", "nl"),
    ("dut", "nl"),
    ("nor", "no"),
    ("nob", "nb"),
    ("pol", "pl"),
    ("por", "pt"),
    ("ron", "ro"),
    ("rum", "ro"),
    ("rus", "ru"),
    ("slk", "sk"),
    ("slo", "sk"),
    ("slv", "sl"),
    ("srp", "sr"),
    ("swe", "sv"),
    ("tha", "th"),
    ("tur", "tr"),
    ("ukr", "uk"),
    ("vie", "vi"),
    ("zho", "zh"),
    ("chi", "zh"),
    ("sqi", "sq"),
    ("alb", "sq"),
    ("bos", "bs"),
    ("glg", "gl"),
    ("kat", "ka"),
    ("geo", "ka"),
    ("tam", "ta"),
    ("tel", "te"),
    ("ben", "bn"),
    ("urd", "ur"),
    ("afr", "af"),
    ("hye", "hy"),
    ("arm", "hy"),
    ("bel", "be"),
    ("mal", "ml"),
    ("mar", "mr"),
    ("fil", "tl"),
    ("tgl", "tl"),
];

/// The two-letter code of a language given as 639-1, 639-2 or with a region (`pt-BR`).
/// `None` for anything that is not a known language.
pub fn two_letter(code: &str) -> Option<String> {
    let base = code.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    match base.len() {
        2 if base.bytes().all(|b| b.is_ascii_lowercase()) => Some(base),
        3 if base.bytes().all(|b| b.is_ascii_lowercase()) => TABLE
            .iter()
            .find(|(three, _)| *three == base)
            .map(|(_, two)| (*two).to_owned()),
        _ => None,
    }
}

/// The three-letter code Jellyfin clients expect (`en` gives `eng`). Unknown codes come back as is.
pub fn three_letter(code: &str) -> String {
    let base = code
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if base.len() == 3 {
        return base;
    }
    TABLE
        .iter()
        .find(|(_, two)| *two == base)
        .map_or(base, |(three, _)| (*three).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_convert_both_ways() {
        assert_eq!(two_letter("eng").as_deref(), Some("en"));
        assert_eq!(two_letter("GER").as_deref(), Some("de"));
        assert_eq!(two_letter("pt-BR").as_deref(), Some("pt"));
        assert_eq!(two_letter("de").as_deref(), Some("de"));
        assert_eq!(two_letter("xxx"), None);
        assert_eq!(two_letter("english"), None);
        assert_eq!(three_letter("en"), "eng");
        assert_eq!(three_letter("de"), "deu");
        assert_eq!(three_letter("fra"), "fra");
    }
}
