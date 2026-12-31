//! Sidecar subtitle, audio and lyrics files: `<video stem>[.lang][.forced][.default][.sdh][.title].ext`.

use crate::ext::split_ext;
use crate::{ExternalFile, ExternalKind, FileKind, RelPath, extension_kind};

const LANGS: &[(&str, &[&str])] = &[
    ("en", &["eng", "english"]),
    ("de", &["deu", "ger", "german", "deutsch"]),
    ("fr", &["fra", "fre", "french", "français"]),
    ("es", &["spa", "spanish", "español"]),
    ("it", &["ita", "italian", "italiano"]),
    ("pt", &["por", "portuguese"]),
    ("ru", &["rus", "russian"]),
    ("ja", &["jpn", "japanese"]),
    ("ko", &["kor", "korean"]),
    ("zh", &["zho", "chi", "chinese"]),
    ("nl", &["nld", "dut", "dutch"]),
    ("sv", &["swe", "swedish"]),
    ("no", &["nor", "norwegian"]),
    ("da", &["dan", "danish"]),
    ("fi", &["fin", "finnish"]),
    ("pl", &["pol", "polish"]),
    ("tr", &["tur", "turkish"]),
    ("ar", &["ara", "arabic"]),
    ("hi", &["hin", "hindi"]),
    ("cs", &["ces", "cze", "czech"]),
    ("hu", &["hun", "hungarian"]),
    ("el", &["ell", "gre", "greek"]),
    ("he", &["heb", "hebrew"]),
    ("th", &["tha", "thai"]),
    ("uk", &["ukr", "ukrainian"]),
    ("vi", &["vie", "vietnamese"]),
    ("id", &["ind", "indonesian"]),
];

/// More codes that name one language, for [`same_language`] only: a file name with one of these
/// short words (`no`, `is`, `et`) is not read as a language.
const MORE_LANGS: &[&[&str]] = &[
    &["no", "nob", "nb", "nno", "nn"],
    &["ro", "ron", "rum"],
    &["sk", "slk", "slo"],
    &["bg", "bul"],
    &["hr", "hrv"],
    &["sr", "srp"],
    &["sl", "slv"],
    &["et", "est"],
    &["lv", "lav"],
    &["lt", "lit"],
    &["is", "isl", "ice"],
    &["sq", "sqi", "alb"],
    &["mk", "mkd", "mac"],
    &["ca", "cat"],
    &["eu", "eus", "baq"],
    &["gl", "glg"],
    &["cy", "cym", "wel"],
    &["ga", "gle"],
    &["fa", "fas", "per"],
    &["ms", "msa", "may"],
    &["tl", "tgl", "fil"],
    &["ta", "tam"],
    &["te", "tel"],
    &["ml", "mal"],
    &["kn", "kan"],
    &["mr", "mar"],
    &["pa", "pan"],
    &["bn", "ben"],
    &["ur", "urd"],
    &["ka", "kat", "geo"],
    &["hy", "hye", "arm"],
    &["kk", "kaz"],
    &["af", "afr"],
];

/// Full names for the languages above and a few more ways to write one. Unlike the short codes no word of a title.
const NAMES: &[(&str, &str)] = &[
    ("romanian", "ro"),
    ("slovak", "sk"),
    ("bulgarian", "bg"),
    ("croatian", "hr"),
    ("serbian", "sr"),
    ("slovenian", "sl"),
    ("estonian", "et"),
    ("latvian", "lv"),
    ("lithuanian", "lt"),
    ("icelandic", "is"),
    ("catalan", "ca"),
    ("persian", "fa"),
    ("farsi", "fa"),
    ("malay", "ms"),
    ("brazilian", "pt-br"),
];

/// Whether two tags name one language, in any spelling: `de`, `deu`, `ger`, `de-DE`, `German`.
pub fn same_language(a: &str, b: &str) -> bool {
    fn code(l: &str) -> String {
        let l = l.trim().to_lowercase();
        let base = l.split(['-', '_']).next().unwrap_or("");
        LANGS
            .iter()
            .find(|(two, rest)| base == *two || rest.contains(&base))
            .map(|(two, _)| *two)
            .or_else(|| {
                let same = MORE_LANGS.iter().find(|names| names.contains(&base))?;
                same.first().copied()
            })
            .unwrap_or(base)
            .to_owned()
    }
    let a = code(a);
    !a.is_empty() && a == code(b)
}

/// The language a part of a file name means: `en`, `eng`, `English`, `pt-BR`. Two letters, with the region in
/// small letters where one is named.
pub fn language_tag(tok: &str) -> Option<String> {
    let t = tok.to_lowercase();
    let (base, region) = match t.split_once('-') {
        Some((b, r)) => (b, Some(r)),
        None => (t.as_str(), None),
    };
    if let Some(r) = region
        && (!(2..=4).contains(&r.len()) || !r.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    for (two, rest) in LANGS {
        if base == *two || rest.contains(&base) {
            return Some(match region {
                Some(r) => format!("{two}-{r}"),
                None => (*two).to_string(),
            });
        }
    }
    let named = NAMES.iter().find(|(name, _)| *name == t)?;
    Some(named.1.to_owned())
}

pub fn external_file(video_stem: &str, path: &RelPath) -> Option<ExternalFile> {
    let video_stem = crate::text::cap(video_stem);
    let name = path.file_name();
    let (stem, ext) = split_ext(name);
    let ext = ext?;
    let kind = match extension_kind(ext) {
        FileKind::Subtitle => ExternalKind::Subtitle,
        FileKind::Audio => ExternalKind::Audio,
        FileKind::Lyrics => ExternalKind::Lyrics,
        _ => return None,
    };
    let n = video_stem.chars().count();
    let sc: Vec<char> = stem.chars().collect();
    if sc.len() < n {
        return None;
    }
    let head: String = sc[..n].iter().collect();
    if head.to_lowercase() != video_stem.to_lowercase() {
        return None;
    }
    let rest: String = sc[n..].iter().collect();
    let mut out = ExternalFile {
        kind,
        lang: None,
        forced: false,
        hi: false,
        default: false,
        title: None,
        ext: ext.to_lowercase(),
    };
    if rest.is_empty() {
        return Some(out);
    }
    let rest = rest.strip_prefix('.')?;
    let mut title: Vec<&str> = Vec::new();
    let mut hi_tok = false;
    for tok in rest.split('.').filter(|t| !t.is_empty()) {
        match tok.to_lowercase().as_str() {
            "default" => out.default = true,
            "forced" | "foreign" => out.forced = true,
            "sdh" | "cc" => out.hi = true,
            "hi" => hi_tok = true,
            _ => match language_tag(tok) {
                Some(l) if out.lang.is_none() => out.lang = Some(l),
                _ => title.push(tok),
            },
        }
    }
    if hi_tok {
        if out.lang.is_some() {
            out.hi = true;
        } else {
            out.lang = Some("hi".into());
        }
    }
    if !title.is_empty() {
        out.title = Some(title.join("."));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::same_language;

    #[test]
    fn every_spelling_of_a_language_is_the_same_language() {
        for l in [
            "de", "deu", "ger", "GER", "de-DE", "de_AT", "German", " de ",
        ] {
            assert!(same_language(l, "deu"), "{l}");
        }
        assert!(same_language("nob", "no") && same_language("rum", "ro"));
        assert!(same_language("xyz", "XYZ"), "a code we do not know");
        assert!(!same_language("de", "en") && !same_language("", ""));
    }
}
