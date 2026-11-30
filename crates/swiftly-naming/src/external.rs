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

fn language(tok: &str) -> Option<String> {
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
    None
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
            _ => match language(tok) {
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
