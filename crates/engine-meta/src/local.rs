//! Local images next to the media, by Jellyfin's naming rules (our own table, our own tests).
//! Only jpg, jpeg, png and webp count; SVG and everything else is ignored (SECURITY.md 2.8).

use std::fs;
use std::path::{Path, PathBuf};

/// What kind of item the folder describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// A movie file: `<stem>-poster.jpg`, `<stem>.jpg` and the folder names.
    Movie,
    /// An episode file: `<stem>.jpg` and `<stem>-thumb.jpg` are its primary image.
    Episode,
    /// A folder item (series, season, album, artist): the folder names only.
    Folder,
    /// A season: `seasonNN-poster.jpg` (and `-landscape`, `-fanart` ...) in the series or season
    /// folder, `season-specials-*` for season 0. `generic` is true when the folder is the season's
    /// own folder, so `folder.jpg` / `poster.jpg` there belong to the season.
    Season { number: u32, generic: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalImage {
    /// `primary`, `backdrop`, `thumb`, `logo`, `banner`, `disc`, `art`.
    pub kind: &'static str,
    pub idx: u32,
    pub path: PathBuf,
}

const EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];

/// `(kind, preference)`; lower preference wins for the single-image kinds.
fn classify_base(base: &str) -> Option<(&'static str, u32)> {
    const PRIMARY: &[&str] = &[
        "poster", "folder", "cover", "default", "front", "movie", "show", "albumart", "album",
    ];
    if let Some(i) = PRIMARY.iter().position(|n| *n == base) {
        return Some(("primary", i as u32));
    }
    // numbered kinds: backdrop, backdrop1, backdrop-2, fanart, fanart3, background, art (not "clearart")
    let strip = |names: &[&str]| -> Option<u32> {
        for n in names {
            if let Some(rest) = base.strip_prefix(n) {
                let rest = rest.trim_start_matches(['-', '_']);
                if rest.is_empty() {
                    return Some(0);
                }
                if rest.bytes().all(|c| c.is_ascii_digit()) {
                    return rest.parse::<u32>().ok().map(|x| x.min(1000));
                }
            }
        }
        None
    };
    if let Some(n) = strip(&["backdrop", "fanart", "background", "art"]) {
        return Some(("backdrop", n));
    }
    if let Some(n) = strip(&["landscape", "thumb"]) {
        return Some(("thumb", n));
    }
    match base {
        "logo" | "clearlogo" => Some(("logo", 0)),
        "banner" => Some(("banner", 0)),
        "disc" | "cdart" | "discart" => Some(("disc", 0)),
        "clearart" => Some(("art", 0)),
        _ => None,
    }
}

/// The kind of one file name, or `None`. `stem` is the media file's name without extension.
pub fn classify(name: &str, stem: Option<&str>, scope: Scope) -> Option<(&'static str, u32)> {
    if name.starts_with('.') {
        return None; // dotfiles and macOS "._" copies
    }
    let (base, ext) = name.rsplit_once('.')?;
    if !EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
        return None;
    }
    let lower = base.to_lowercase();
    if let (Some(stem), Scope::Movie | Scope::Episode) = (stem, scope) {
        let stem = stem.to_lowercase();
        if lower == stem {
            return Some(("primary", 0));
        }
        if let Some(suffix) = lower.strip_prefix(&format!("{stem}-")) {
            return match (scope, suffix) {
                (Scope::Episode, "thumb") => Some(("primary", 0)),
                _ => classify_base(suffix),
            };
        }
    }
    if let Scope::Season { number, generic } = scope {
        if let Some(rest) = lower.strip_prefix("season") {
            let rest = rest.trim_start_matches(['-', '_', ' ']);
            let (n, suffix) = if let Some(s) = rest.strip_prefix("specials") {
                (Some(0), s)
            } else {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                (digits.parse::<u32>().ok(), &rest[digits.len()..])
            };
            let suffix = suffix.trim_start_matches(['-', '_', ' ']);
            return match n {
                Some(n) if n == number && !suffix.is_empty() => classify_base(suffix),
                _ => None,
            };
        }
        return if generic { classify_base(&lower) } else { None };
    }
    match scope {
        Scope::Episode | Scope::Season { .. } => None, // folder-level poster.jpg in a season folder is not the episode's image
        _ => classify_base(&lower),
    }
}

/// Picks the images of a folder. Single-image kinds take the best-named file; backdrops are all kept,
/// ordered by their number then name.
pub fn discover(dir: &Path, stem: Option<&str>, scope: Scope) -> Vec<LocalImage> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        // `DirEntry::file_type` does not follow links: a symlinked image is skipped.
        .filter(|e| fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    pick_images(dir, &names, stem, scope)
}

/// The pure part of [`discover`], on a list of names.
pub fn pick_images(
    dir: &Path,
    names: &[String],
    stem: Option<&str>,
    scope: Scope,
) -> Vec<LocalImage> {
    let mut found: Vec<(&'static str, u32, &String)> = names
        .iter()
        .filter_map(|n| classify(n, stem, scope).map(|(k, p)| (k, p, n)))
        .collect();
    found.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    let mut out: Vec<LocalImage> = Vec::new();
    let mut backdrops = 0u32;
    for (kind, _, name) in found {
        if kind == "backdrop" {
            out.push(LocalImage {
                kind,
                idx: backdrops,
                path: dir.join(name),
            });
            backdrops += 1;
        } else if !out.iter().any(|i| i.kind == kind) {
            out.push(LocalImage {
                kind,
                idx: 0,
                path: dir.join(name),
            });
        }
    }
    out
}

/// The tag of a picture file: another one as soon as its size or its time is.
pub fn picture_tag(path: &Path, meta: &fs::Metadata) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let mut h = blake3::Hasher::new();
    h.update(path.as_os_str().as_encoded_bytes());
    h.update(&mtime.to_le_bytes());
    h.update(&meta.len().to_le_bytes());
    h.finalize().to_hex().chars().take(16).collect()
}
