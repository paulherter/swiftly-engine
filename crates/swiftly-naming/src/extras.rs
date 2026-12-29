//! Extras (trailers, featurettes ...), ignore globs.

use crate::ext::split_ext;
use crate::{ExtraKind, FileKind, RelPath, extension_kind};

fn dir_kind(d: &str, audio: bool) -> Option<ExtraKind> {
    let d = d.to_lowercase();
    Some(match d.as_str() {
        "trailers" => ExtraKind::Trailer,
        "backdrops" => ExtraKind::ThemeVideo,
        "theme-music" if audio => ExtraKind::ThemeSong,
        "behind the scenes" => ExtraKind::BehindTheScenes,
        "deleted scenes" => ExtraKind::DeletedScene,
        "interviews" => ExtraKind::Interview,
        "scenes" => ExtraKind::Scene,
        "sample" | "samples" => ExtraKind::Sample,
        "shorts" => ExtraKind::Short,
        "featurettes" => ExtraKind::Featurette,
        "clips" => ExtraKind::Clip,
        "extras" | "extra" | "other" => ExtraKind::Other,
        _ => return None,
    })
}

fn suffix_kind(w: &str) -> Option<ExtraKind> {
    Some(match w {
        "trailer" => ExtraKind::Trailer,
        "sample" => ExtraKind::Sample,
        "scene" => ExtraKind::Scene,
        "clip" => ExtraKind::Clip,
        "interview" => ExtraKind::Interview,
        "behindthescenes" => ExtraKind::BehindTheScenes,
        "deleted" | "deletedscene" => ExtraKind::DeletedScene,
        "featurette" => ExtraKind::Featurette,
        "short" => ExtraKind::Short,
        "extra" => ExtraKind::Other,
        "other" => ExtraKind::Other,
        _ => return None,
    })
}

/// Whether a folder name is an extras folder (`trailers`, `extras`, `featurettes` ...).
pub fn dir_is_extras(d: &str) -> bool {
    dir_kind(d, true).is_some()
}

/// Extra kind of a path (folder name, then file name, then `-suffix`).
/// `library_root` is stripped from the front first, so the root folder
/// itself is never an extras folder.
pub fn classify_extra(path: &RelPath, library_root: &str) -> Option<ExtraKind> {
    let root = RelPath::new(library_root);
    let mut comps = path.components();
    let rc = root.components();
    if !rc.is_empty() && comps.len() > rc.len() && comps[..rc.len()] == rc[..] {
        comps.drain(..rc.len());
    }
    let (file, dirs) = comps.split_last()?;
    let (stem, ext) = split_ext(file);
    let fk = ext.map_or(FileKind::Other, extension_kind);
    let video = matches!(fk, FileKind::Video | FileKind::MaybeVideo);
    let audio = fk == FileKind::Audio;
    if !video && !audio {
        return None;
    }
    let lower = stem.to_lowercase();
    for d in dirs.iter().rev() {
        if let Some(k) = dir_kind(d, audio) {
            if audio && k != ExtraKind::ThemeSong {
                continue;
            }
            return Some(k);
        }
    }
    let base = lower.trim_end_matches(|c: char| c.is_ascii_digit());
    if audio {
        return (base == "theme").then_some(ExtraKind::ThemeSong);
    }
    match base {
        "trailer" => return Some(ExtraKind::Trailer),
        "sample" => return Some(ExtraKind::Sample),
        "theme" => return Some(ExtraKind::ThemeVideo),
        _ => {}
    }
    let chars: Vec<char> = base.chars().collect();
    let mut j = chars.len();
    while j > 0 && chars[j - 1].is_alphanumeric() {
        j -= 1;
    }
    let word: String = chars[j..].iter().collect();
    let mut k = j;
    while k > 0 && chars[k - 1] == ' ' {
        k -= 1;
    }
    if k > 0 && k < j + 1 && matches!(chars[k - 1], '-' | '.' | '_') && k > 1 {
        return suffix_kind(&word);
    }
    None
}

/// Paths the scanner never looks at (hidden files, metadata folders, samples).
pub fn is_ignored_path(path: &RelPath) -> bool {
    let comps = path.components();
    let Some((file, dirs)) = comps.split_last() else {
        return false;
    };
    for c in comps.iter() {
        let l = c.to_lowercase();
        if l.starts_with('.') && l != "." && l != ".." {
            return true;
        }
    }
    for d in dirs {
        let l = d.to_lowercase();
        if matches!(
            l.as_str(),
            "metadata"
                | "extrafanart"
                | "extrathumbs"
                | "lost+found"
                | "@eadir"
                | "#recycle"
                | "sample"
                | "temprec"
                | "$recycle.bin"
                | "system volume information"
        ) || l.ends_with(".trickplay")
            || l.starts_with("ps3_")
        {
            return true;
        }
    }
    let l = file.to_lowercase();
    let (stem, _) = split_ext(&l);
    matches!(
        l.as_str(),
        "thumbs.db" | "desktop.ini" | "small.jpg" | "albumart.jpg"
    ) || stem == "sample"
        || l.starts_with("sample.")
        || l.contains(".sample.")
        || l.starts_with("ps3_")
}
