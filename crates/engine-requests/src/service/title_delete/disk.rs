//! What lies on the disk around a title, as far as the engine can read it, and whose it is by its name. Reads only.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use swiftly_naming::{FileKind as Naming, extension_kind, parse_season_dir};
use unicode_normalization::UnicodeNormalization;

/// A folder with more in it than this is not judged at all.
const MOST: usize = 20_000;
const DEEPEST: usize = 6;

/// What Radarr (7.1.2) and Sonarr (4.0.20) themselves call a video, `MediaFileExtensions.cs`. They never keep one of these as something
/// beside a file. Everything else in the folder they do, whatever it is, and delete it with the file.
const THEIR_VIDEO: &[&str] = &[
    "3gp", "asf", "asx", "avc", "avi", "bin", "bivx", "dat", "divx", "dv", "dvr-ms", "fli", "flv",
    "ifo", "img", "iso", "m2ts", "m2v", "m3u", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "nrg",
    "nsv", "nuv", "ogm", "ogv", "pva", "qt", "rm", "rmvb", "strm", "svq3", "ts", "ty", "viv",
    "vob", "vp3", "webm", "wmv", "wpl", "wtv", "xvid",
];

/// What a picture is of: of Kodi, Jellyfin (`LocalImageProvider`, `ImageSaver`), tinyMediaManager, Radarr and Sonarr (`XbmcMetadata`).
const PICTURE: &[&str] = &[
    "art",
    "backdrop",
    "background",
    "banner",
    "cdart",
    "characterart",
    "clearart",
    "clearlogo",
    "cover",
    "default",
    "disc",
    "discart",
    "fanart",
    "folder",
    "jacket",
    "keyart",
    "landscape",
    "logo",
    "movie",
    "poster",
    "show",
    "thumb",
];

/// Files with these very names are written by media programs for the folder. `theme.mp3`: the plugin Theme Songs of Jellyfin.
const GENERIC: &[&str] = &[
    "movie.nfo",
    "movie.nfo-orig",
    "movie.xml",
    "movieset.nfo",
    "season.nfo",
    "series.xml",
    "theme.mp3",
    "tvshow.nfo",
    "tvshow.nfo-orig",
];

/// Subtitles lie in here, below the folder of the film or episode.
const SUBTITLE_FOLDERS: &[&str] = &["subs", "subtitles"];

/// What a subtitle or a track of its own says about itself, beside its language.
const TRACK: &[&str] = &[
    "cc",
    "commentary",
    "default",
    "forced",
    "foreign",
    "hi",
    "sdh",
];

/// ISO 639-1, 639-2 and names; then countries and scripts behind a language (`pt-BR`, `zh-Hant`).
const LANGUAGE: &[&str] = &[
    "aa",
    "ab",
    "af",
    "am",
    "ar",
    "as",
    "az",
    "ba",
    "be",
    "bg",
    "bn",
    "bo",
    "br",
    "bs",
    "ca",
    "ce",
    "co",
    "cs",
    "cy",
    "da",
    "de",
    "dv",
    "dz",
    "el",
    "en",
    "eo",
    "es",
    "et",
    "eu",
    "fa",
    "fi",
    "fj",
    "fo",
    "fr",
    "fy",
    "ga",
    "gd",
    "gl",
    "gn",
    "gu",
    "ha",
    "he",
    "hi",
    "hr",
    "ht",
    "hu",
    "hy",
    "id",
    "ig",
    "is",
    "it",
    "iu",
    "ja",
    "jv",
    "ka",
    "kk",
    "kl",
    "km",
    "kn",
    "ko",
    "ku",
    "ky",
    "la",
    "lb",
    "lo",
    "lt",
    "lv",
    "mg",
    "mi",
    "mk",
    "ml",
    "mn",
    "mr",
    "ms",
    "mt",
    "my",
    "nb",
    "ne",
    "nl",
    "nn",
    "no",
    "oc",
    "or",
    "pa",
    "pl",
    "ps",
    "pt",
    "qu",
    "ro",
    "ru",
    "sa",
    "sd",
    "se",
    "si",
    "sk",
    "sl",
    "sm",
    "sn",
    "so",
    "sq",
    "sr",
    "su",
    "sv",
    "sw",
    "ta",
    "te",
    "tg",
    "th",
    "ti",
    "tk",
    "tl",
    "to",
    "tr",
    "tt",
    "ug",
    "uk",
    "ur",
    "uz",
    "vi",
    "wo",
    "xh",
    "yi",
    "yo",
    "zh",
    "zu",
    "afr",
    "alb",
    "amh",
    "ara",
    "arm",
    "aze",
    "baq",
    "bel",
    "ben",
    "bos",
    "bul",
    "bur",
    "cat",
    "ces",
    "chi",
    "cym",
    "cze",
    "dan",
    "deu",
    "dut",
    "ell",
    "eng",
    "est",
    "eus",
    "fas",
    "fil",
    "fin",
    "fra",
    "fre",
    "geo",
    "ger",
    "gle",
    "glg",
    "gre",
    "guj",
    "heb",
    "hin",
    "hrv",
    "hun",
    "hye",
    "ice",
    "ind",
    "isl",
    "ita",
    "jpn",
    "kan",
    "kat",
    "kaz",
    "khm",
    "kor",
    "kur",
    "lao",
    "lat",
    "lav",
    "lit",
    "ltz",
    "mac",
    "mal",
    "mar",
    "may",
    "mkd",
    "mlt",
    "mon",
    "msa",
    "mya",
    "nep",
    "nld",
    "nno",
    "nob",
    "nor",
    "pan",
    "per",
    "pol",
    "por",
    "pus",
    "ron",
    "rum",
    "rus",
    "sin",
    "slk",
    "slo",
    "slv",
    "som",
    "spa",
    "sqi",
    "srp",
    "swa",
    "swe",
    "tam",
    "tel",
    "tgl",
    "tha",
    "tur",
    "ukr",
    "urd",
    "uzb",
    "vie",
    "wel",
    "zho",
    "zul",
    "albanian",
    "arabic",
    "bulgarian",
    "catalan",
    "chinese",
    "croatian",
    "czech",
    "danish",
    "dutch",
    "english",
    "estonian",
    "finnish",
    "french",
    "german",
    "greek",
    "hebrew",
    "hindi",
    "hungarian",
    "icelandic",
    "indonesian",
    "italian",
    "japanese",
    "korean",
    "latvian",
    "lithuanian",
    "norwegian",
    "persian",
    "polish",
    "portuguese",
    "romanian",
    "russian",
    "serbian",
    "slovak",
    "slovenian",
    "spanish",
    "swedish",
    "thai",
    "turkish",
    "ukrainian",
    "vietnamese",
    "deutsch",
    "englisch",
    "español",
    "français",
    "französisch",
    "italiano",
    "italienisch",
    "spanisch",
];
const REGION: &[&str] = &[
    "at", "au", "ch", "cn", "cyrl", "gb", "hans", "hant", "hk", "latn", "mx", "sg", "tw", "us",
];

/// Codes that are no word a title may end with, and no Roman number: `Thin.Ice.srt`, `Saw.VI.srt`, `Let.It.srt`, `Dr.No.srt` and
/// `Film.Pt.2.srt` may be films of their own beside `Thin.mkv`, `Saw.mkv`, `Let.mkv`, `Dr.mkv` and `Film.mkv`.
const NO_WORD: &[&str] = &[
    "bg", "ces", "cs", "cze", "de", "deu", "dut", "ell", "en", "eng", "fr", "fra", "ger", "heb",
    "hr", "hrv", "hu", "hun", "ita", "jpn", "kor", "lt", "lv", "nl", "nld", "pl", "por", "ru",
    "rus", "sk", "sl", "slk", "slv", "srp", "sv", "swe", "tha", "tr", "tur", "ukr", "zh", "zho",
];

/// The kinds of pictures media programs write behind the name of a video with `-`, and that hardly any title ends with.
const PICTURE_OF_ONE: &[&str] = &[
    "backdrop",
    "banner",
    "cdart",
    "characterart",
    "clearart",
    "clearlogo",
    "discart",
    "fanart",
    "keyart",
    "landscape",
    "logo",
    "poster",
    "thumb",
];

/// What a subtitle in a folder for subtitles says about itself as well: `10_Chinese (Simplified).srt`.
const LANGUAGE_KIND: &[&str] = &[
    "american",
    "brazilian",
    "canadian",
    "cantonese",
    "castilian",
    "european",
    "latin",
    "mandarin",
    "simplified",
    "traditional",
];

/// Folders below the one of a title neither Radarr nor Sonarr ever looks into, and files they never see, `DiskScanService.cs`.
fn is_unseen(below: &Path) -> bool {
    let small = |c: std::path::Component<'_>| c.as_os_str().to_string_lossy().to_lowercase();
    let mut names: Vec<String> = below.components().map(small).collect();
    let name = names.pop().unwrap_or_default();
    let folder = |d: &String| {
        ["@eadir", ".@__thumb", "plex versions"].contains(&d.as_str())
            || (d.starts_with('.') && d.len() > 1)
    };
    name.starts_with("._")
        || name.starts_with(".unmanic")
        || name == ".ds_store"
        || name == "thumbs.db"
        || names.iter().any(folder)
}

/// Does it lie in a folder for extras? `below`: seen from the folder of the title.
pub(super) fn is_in_extras(below: &Path, film: bool) -> bool {
    let of = [
        "extras",
        "extrafanart",
        "behind the scenes",
        "deleted scenes",
        "featurettes",
        "interviews",
        "other",
        "scenes",
        "samples",
        "shorts",
        "trailers",
    ];
    let mut dirs = below.ancestors().skip(1).filter_map(Path::file_name);
    dirs.any(|d| {
        let name = d.to_string_lossy().to_lowercase();
        // Only Radarr leaves this one out.
        of.contains(&name.as_str()) || (film && name == "sample")
    })
}

/// The same for extras, `FilterPaths`: they stay out of what the services take for a film or episode, and out of what they keep beside it.
fn is_unseen_extra(below: &Path, film: bool) -> bool {
    let end = [
        "-trailer",
        "-other",
        "-behindthescenes",
        "-deleted",
        "-featurette",
        "-interview",
        "-scene",
        "-short",
    ];
    is_in_extras(below, film) || end.iter().any(|e| stem(below).ends_with(e))
}

/// Is `below` (seen from the folder of a title) something the services do not see?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seen {
    Yes,
    /// It is an extra: no look into the folder finds it. Radarr says when it keeps one all the same.
    Extra,
    Never,
}

pub(super) fn seen(below: &Path, film: bool) -> Seen {
    if is_unseen(below) {
        Seen::Never
    } else if is_unseen_extra(below, film) {
        Seen::Extra
    } else {
        Seen::Yes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OnDisk {
    /// It is there, with this size.
    Here(u64),
    /// It is not there, but the folders around it are, with other things in them.
    Gone,
    /// It can not be seen, and that proves nothing: the disk is not mounted, or does not answer.
    Away,
}

pub(super) fn on_disk(path: &Path, roots: &[PathBuf]) -> OnDisk {
    match std::fs::symlink_metadata(path) {
        Ok(_) => match std::fs::metadata(path) {
            Ok(m) if m.is_file() => OnDisk::Here(m.len()),
            _ => OnDisk::Away,
        },
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let Some(root) = roots.iter().find(|r| path.starts_with(r)) else {
                return OnDisk::Away;
            };
            for dir in path.ancestors().skip(1) {
                match std::fs::read_dir(dir) {
                    // The empty folder a disk is mounted on looks the same as one whose last file went.
                    Ok(mut l) => {
                        return if l.next().is_some_and(|e| e.is_ok()) {
                            OnDisk::Gone
                        } else {
                            OnDisk::Away
                        };
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound && dir != root => {}
                    Err(_) => return OnDisk::Away,
                }
            }
            OnDisk::Away
        }
        Err(_) => OnDisk::Away,
    }
}

/// When it was written (Unix seconds).
pub(super) fn modified(path: &Path) -> Option<i64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    let at = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(at.as_secs()).ok()
}

pub(super) fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_file())
}

/// Every season the name speaks of: `S01E06-S02E01` and `1x06-2x01` are of two. Sonarr and the library can both know only the
/// first episode of such a file.
pub(in crate::service) fn seasons_in(path: &Path) -> BTreeSet<u32> {
    let stem = stem(path);
    let of = seasons_marked(&stem, b'e');
    // `S01E06 - 24x7`: whoever writes the one way does not write the other as well.
    if of.is_empty() {
        seasons_marked(&stem, b'x')
    } else {
        of
    }
}

/// The same for a show with the seasons `known`: `Show - 01 [16x9]` is of season 16 only where there is one, or else it is the shape of
/// the picture.
pub(super) fn seasons_in_show(path: &Path, known: &BTreeSet<u32>) -> BTreeSet<u32> {
    let mut of = seasons_in(path);
    if seasons_marked(&stem(path), b'e').is_empty() {
        of.retain(|n| known.contains(n));
    }
    of
}

/// Every season the name of a download speaks of. It is read more widely than that of a file: a pack names seasons without
/// episodes (`S01-S03`, `S01-02`, `Season 1-3`), and between two of them all others count too.
pub(in crate::service) fn seasons_loading(name: &str) -> BTreeSet<u32> {
    let name = name.to_lowercase();
    let mut out = seasons_marked(&name, b'e');
    if out.is_empty() {
        out = seasons_marked(&name, b'x');
    }
    let b = name.as_bytes();
    // The number at this place and where it ends.
    let number = |from: usize, long: usize| {
        let n = b.iter().skip(from).take_while(|c| c.is_ascii_digit());
        let n = n.count();
        let v = name.get(from..from + n)?.parse::<u32>().ok()?;
        (n <= long).then_some((v, from + n))
    };
    let skip = |from: usize, of: &[u8]| {
        let n = b.iter().skip(from).take_while(|c| of.contains(c));
        from + n.count()
    };
    for i in 0..b.len() {
        if i > 0 && b[i - 1].is_ascii_alphabetic() {
            continue;
        }
        let word = ["seasons", "season", "staffeln", "staffel", "s"];
        let Some(word) = word.iter().find(|w| b[i..].starts_with(w.as_bytes())) else {
            continue;
        };
        let start = skip(i + word.len(), b" ._");
        if start > i + 1 && *word == "s" {
            continue;
        }
        let Some((first, mut end)) = number(start, 4) else {
            continue;
        };
        out.insert(first);
        // `1-3`, `01 + 02`, `1 to 3`: more numbers of the same kind.
        loop {
            let at = skip(end, b" ._");
            let rest = b.get(at..).unwrap_or_default();
            let sign = ["-", "+", "&", ",", "to ", "bis ", "und ", "and "];
            let Some(sign) = sign.iter().find(|s| rest.starts_with(s.as_bytes())) else {
                break;
            };
            let at = skip(at + sign.len(), b" ._");
            // Not the size of the picture, nor something with a letter behind it.
            let Some((next, stop)) = number(at, 2) else {
                break;
            };
            if b.get(stop).is_some_and(u8::is_ascii_alphanumeric) {
                break;
            }
            out.insert(next);
            end = stop;
        }
    }
    match (out.first().copied(), out.last().copied()) {
        (Some(a), Some(z)) if z - a <= 100 => (a..=z).collect(),
        _ => out,
    }
}

/// `mark` between season and episode: `s01e06` or `1x06`.
fn seasons_marked(stem: &str, mark: u8) -> BTreeSet<u32> {
    let b = stem.as_bytes();
    let digits = |from: usize| {
        b.iter()
            .skip(from)
            .take_while(|c| c.is_ascii_digit())
            .count()
    };
    let word = mark == b'e';
    // `1920x1080` is a size of a picture.
    let (long, most) = if word { (4, 5) } else { (2, 3) };
    // `1x06 - 24x7`: episodes of one file are written alike.
    let mut least = 1;
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < b.len() {
        // `S01E06S02E01` runs on without a gap.
        let open =
            i == 0 || !b[i - 1].is_ascii_alphanumeric() || (word && b[i - 1].is_ascii_digit());
        let from = i + usize::from(word);
        let n = digits(from);
        if open
            && (!word || b[i] == b's')
            && (1..=long).contains(&n)
            && b.get(from + n) == Some(&mark)
        {
            let episode = digits(from + n + 1);
            if (least..=most).contains(&episode) {
                if !word {
                    least = episode;
                }
                out.extend(stem.get(from..from + n).and_then(|x| x.parse::<u32>().ok()));
                i = from + n + 1 + episode;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// What a file (or a folder with preview pictures) is right now: another one at the same place has another mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mark {
    pub size: u64,
    /// Seconds and nanoseconds.
    pub modified: (i64, i64),
    /// When anything of it changed last, its name and its times too: nobody can set that back.
    pub changed: (i64, i64),
    pub folder: bool,
    /// A link to a folder, or to something nobody can see right now: the services would go on behind it.
    pub leads_away: bool,
    pub link: bool,
    /// The season Sonarr reads in a folder of preview pictures: `320 - 10x10/0.jpg` is S10E10 to it, whatever that folder is called.
    pub tiles: Option<u32>,
}

fn tiles(path: &Path) -> Option<u32> {
    let of = std::fs::read_dir(path).ok()?.filter_map(Result::ok);
    let mut of = of.map(|e| seasons_marked(&alike(&e.file_name().to_string_lossy()), b'x'));
    of.find_map(|l| l.first().copied())
}

/// `None`: it is gone, or can not be read.
pub(super) fn mark(path: &Path) -> Option<Mark> {
    let m = std::fs::symlink_metadata(path).ok()?;
    Some(Mark {
        size: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
        folder: m.is_dir(),
        link: m.is_symlink(),
        tiles: tiles(path).filter(|_| m.is_dir()),
        leads_away: m.is_symlink() && !std::fs::metadata(path).is_ok_and(|m| m.is_file()),
    })
}

/// What a file is to a person. Nothing is decided by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Video,
    Subtitle,
    Picture,
    Nfo,
    /// The `season.nfo` of the folder of a season.
    #[serde(rename = "season_info")]
    SeasonInfo,
    Other,
}

/// A file Sonarr keeps for the show or a season and with no episode, so it never deletes it with one: what its readers of metadata
/// (4.0.20, `XbmcMetadata`, `WdtvMetadata`, `RoksboxMetadata`) call `SeriesImage`, `SeasonImage` or `SeriesMetadata` (`tvshow.nfo`), by
/// their very names, and what `PlexMetadata` does: `.plexmatch` right in the folder of the show (`top`). They come before
/// everything that reads an episode in a name or folder (`ExistingMetadataImporter`), and their file is left alone by the rest.
/// That is read in its source and proves nothing about one file: Sonarr is asked about each of them like about any other.
pub(super) fn is_kept_for_show(path: &Path, top: &Path) -> bool {
    let name = file_name(path);
    if is_show_note(path, top) {
        return true;
    }
    let Some((stem, "jpg" | "png")) = name.rsplit_once('.') else {
        return false;
    };
    let kodi = |s: &str| ["poster", "banner", "fanart"].contains(&s);
    // `season-all-poster.jpg` is none to it.
    let of_season = stem.strip_prefix("season").and_then(|s| s.split_once('-'));
    let of_season = match stem.strip_prefix("season-specials-") {
        Some(s) => kodi(s),
        None => of_season.is_some_and(|(n, s)| n.len() == 2 && n.parse::<u8>().is_ok() && kodi(s)),
    };
    // `Season 2/Season 2.jpg`
    let of_folder = || {
        let number = stem.strip_prefix("season ");
        let season = number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        folder_of(path).as_deref() == Some(stem) && (season || stem == "specials")
    };
    kodi(stem) || of_season || (name.ends_with(".jpg") && (stem == "folder" || of_folder()))
}

/// What a media program notes about the whole show: `tvshow.nfo`, wherever it lies, and the `.plexmatch` in the folder of the show.
pub(super) fn is_show_note(path: &Path, top: &Path) -> bool {
    file_name(path) == "tvshow.nfo" || path == top.join(".plexmatch")
}

/// Such a note in its own place and by its very name: only there Sonarr's clear "nothing" is enough to leave it out.
pub(super) fn is_note_in_place(path: &Path, top: &Path) -> bool {
    path == top.join("tvshow.nfo") || path == top.join(".plexmatch")
}

/// An ordinary small file, as media programs write their notes.
pub(super) fn is_small_file(mark: &Mark) -> bool {
    !(mark.folder || mark.link) && mark.size < 1_000_000
}

/// Does a file lie there? A folder counts by what is in it: the services delete the preview pictures one by one and leave the empty
/// folders. What can not be read may have something in it.
pub(super) fn holds_a_file(path: &Path) -> bool {
    match path.symlink_metadata() {
        Err(e) => e.kind() != ErrorKind::NotFound,
        Ok(m) if m.is_dir() => std::fs::read_dir(path).map_or(true, |mut l| {
            l.any(|e| e.map_or(true, |e| holds_a_file(&e.path())))
        }),
        Ok(_) => true,
    }
}

/// The `season.nfo` a media program writes into the folder of a season: an ordinary small file, right in it.
pub(super) fn is_season_info(path: &Path, top: &Path, mark: &Mark) -> bool {
    let folder = path.parent();
    let name = folder.and_then(Path::file_name).unwrap_or_default();
    file_name(path) == "season.nfo"
        && is_small_file(mark)
        && folder.and_then(Path::parent) == Some(top)
        && parse_season_dir(&name.to_string_lossy()).is_some()
}

/// The season a picture is of that Sonarr keeps with a season and never with an episode: `season02-poster.jpg` right in the folder of the
/// show, `poster.jpg` and `folder.jpg` right in the folder of a season. Only these very names in these places: each was seen to stay at a real
/// Sonarr (4.0.20, 27.12.2026). What its source alone says of others (`banner.jpg`, `fanart.jpg`) is not enough. No example for anything
/// that is no picture: a picture can be loaded again.
pub(super) fn is_season_picture(path: &Path, top: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?;
    let folder = path.parent()?;
    let season = if folder == top {
        let number = name.strip_prefix("season")?.strip_suffix("-poster.jpg")?;
        let two = number.len() == 2 && number.bytes().all(|b| b.is_ascii_digit());
        two.then(|| number.parse().ok()).flatten()
    } else {
        let there = folder.parent() == Some(top) && matches!(name, "poster.jpg" | "folder.jpg");
        there.then(|| season_of_dir(path)).flatten()
    };
    season.filter(|n| *n > 0)
}

/// The season the folder of this file says it is of.
pub(super) fn season_of_dir(path: &Path) -> Option<u32> {
    let folder = path.parent()?.file_name()?;
    parse_season_dir(&folder.to_string_lossy()).map(|i| i.number)
}

pub(super) fn kind(path: &Path) -> FileKind {
    if is_trickplay(Path::new(path.file_name().unwrap_or_default())) {
        return FileKind::Picture;
    }
    if is_video(path) {
        return FileKind::Video;
    }
    match companion(path) {
        Some(Companion::Subtitle) => FileKind::Subtitle,
        Some(Companion::Picture) => FileKind::Picture,
        Some(Companion::Note) if ends_in(path, &["nfo", "nfo-orig"]) => FileKind::Nfo,
        _ => FileKind::Other,
    }
}

/// The preview pictures Jellyfin keeps beside a video: `<name>.trickplay/320 - 10x10/0.jpg`. Made from the video and made again when
/// they are missing, and the scan does not look into them either: one such folder is one thing.
pub(super) fn is_trickplay(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.to_ascii_lowercase().ends_with(".trickplay")
    })
}

/// Every file in and below `folder`, or only the ones right in it; a folder of `is_trickplay` stands for all that is in it. `None`:
/// it can not be read, or there is too much in it.
pub(super) fn files_in(folder: &Path, deep: bool) -> Option<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut todo = vec![(folder.to_owned(), 0)];
    while let Some((dir, depth)) = todo.pop() {
        let list = match std::fs::read_dir(&dir) {
            // Gone with its last file: nothing lies in it.
            Err(e) if e.kind() == ErrorKind::NotFound && depth == 0 => return Some(out),
            l => l.ok()?,
        };
        for e in list {
            let e = e.ok()?;
            if out.len() + todo.len() >= MOST {
                return None;
            }
            // A link to a folder is not followed: what is behind it is not in here.
            if e.file_type().ok()?.is_dir() {
                if deep && is_trickplay(Path::new(&e.file_name())) {
                    out.push(e.path());
                } else if deep {
                    if depth >= DEEPEST {
                        return None;
                    }
                    todo.push((e.path(), depth + 1));
                }
            } else {
                out.push(e.path());
            }
        }
    }
    out.sort();
    Some(out)
}

/// Everything the scan reads as a video, or may read as one.
pub(super) fn is_video(path: &Path) -> bool {
    let kind = |e: &str| {
        matches!(
            extension_kind(e),
            Naming::Video
                | Naming::MaybeVideo
                | Naming::DiscImage
                | Naming::DiscPart
                | Naming::DiscStub
        )
    };
    path.extension().and_then(|e| e.to_str()).is_some_and(kind)
}

fn ends_in(path: &Path, of: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| of.contains(&e.to_ascii_lowercase().as_str()))
}

/// A video the scan and the service both know as one: a file of its own that never goes with another.
pub(super) fn is_known_video(path: &Path, film: bool) -> bool {
    // Only Radarr knows this one.
    is_video(path) && (ends_in(path, THEIR_VIDEO) || (film && ends_in(path, &["mk3d"])))
}

/// May it be a film or an episode in a form nobody lists as a video: packed, only the stream, half loaded, or just big? Radarr and Sonarr
/// would take it along, and a tick is not enough for that.
pub(super) fn may_be_a_version(path: &Path, size: u64) -> bool {
    let end = path.extension().and_then(|e| e.to_str());
    let end = end.unwrap_or_default().to_ascii_lowercase();
    // `.r00`, `.s01`: the parts of a `.rar`.
    let part = end.strip_prefix(['r', 's']);
    let part = part.is_some_and(|n| n.len() >= 2 && n.bytes().all(|b| b.is_ascii_digit()));
    let known = is_video(path) || ends_in(path, THEIR_VIDEO);
    !known
        && (part
            || ["rar", "part", "h264", "h265", "264", "265", "hevc"].contains(&end.as_str())
            || (size >= 100_000_000 && companion(path).is_none()))
}

/// A picture or music, by its ending. Only of these Sonarr's word that it reads no episode in them counts by itself.
pub(super) fn is_media(path: &Path) -> bool {
    let of = [
        "jpg", "jpeg", "png", "webp", "gif", "tbn", "bmp", "mp3", "flac", "m4a", "ogg", "opus",
        "wav",
    ];
    ends_in(path, &of)
}

/// One spelling for one name: in small letters, and `ü` is one sign however the disk or a service writes it.
pub(in crate::service) fn alike(s: &str) -> String {
    s.to_lowercase().nfc().collect()
}

pub(super) fn stem(path: &Path) -> String {
    alike(&path.file_stem().unwrap_or_default().to_string_lossy())
}

fn file_name(path: &Path) -> String {
    alike(&path.file_name().unwrap_or_default().to_string_lossy())
}

/// Subtitles are never made by a media program for a folder: each is of one film or episode.
const SUBTITLE: &[&str] = &[
    "aqt", "ass", "dfxp", "idx", "jss", "mks", "pgs", "psb", "rt", "sami", "sbv", "scc", "smi",
    "srt", "ssa", "stl", "sub", "sup", "ttml", "usf", "utf", "utf-8", "utf8", "vtt",
];

/// The kinds of files that can go with a video. Everything else is of its own, whatever its name says: `.txt` may be somebody's
/// notes, though Radarr calls it a subtitle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Companion {
    Subtitle,
    /// A track of its own, `Film.de.ac3`.
    Audio,
    Picture,
    /// About exactly this video: of Kodi, Jellyfin and Emby (`.nfo`), what a service made of an older one (`-orig`), where to skip,
    /// pictures for seeking (`.bif`), Synology (`.vsmeta`), and what a release says about its files.
    Note,
    Xml,
}

fn companion(path: &Path) -> Option<Companion> {
    let ext = path.extension()?.to_str()?;
    if ends_in(path, SUBTITLE) {
        return Some(Companion::Subtitle);
    }
    let note = [
        "bif", "edl", "nfo", "nfo-orig", "vprj", "vsmeta", "md5", "nzb", "par2", "sfv", "srr",
        "srs", "url",
    ];
    if ends_in(path, &note) {
        return Some(Companion::Note);
    }
    if ends_in(path, &["xml"]) {
        return Some(Companion::Xml);
    }
    match extension_kind(ext) {
        Naming::Image => Some(Companion::Picture),
        Naming::Audio => Some(Companion::Audio),
        _ => ends_in(path, &["svg"]).then_some(Companion::Picture),
    }
}

/// `poster`, `fanart3`
fn is_picture(word: &str) -> bool {
    let bare = word.trim_end_matches(|c: char| c.is_ascii_digit());
    word.len() - bare.len() <= 2 && PICTURE.contains(&bare)
}

/// A picture or note of a media program that says nothing about whose it is: `poster.jpg`, `season01-poster.jpg`, `movie.nfo`,
/// `extrafanart/fanart2.jpg`. The whole name has to be one of theirs.
pub(super) fn is_generic(path: &Path) -> bool {
    if GENERIC.contains(&file_name(path).as_str()) {
        return true;
    }
    if companion(path) != Some(Companion::Picture) {
        return false;
    }
    let stem = stem(path);
    let whole = match stem.strip_prefix("season") {
        Some(rest) => {
            let of = rest.trim_start_matches(|c: char| c.is_ascii_digit());
            let (digits, all) = (rest.len() - of.len(), ["-all", "-specials"]);
            let of = all.iter().find_map(|a| of.strip_prefix(a)).unwrap_or(of);
            // `season.jpg` in its folder, `season01.jpg`, `season-all-poster.jpg`.
            digits <= 4 && (of.is_empty() || of.strip_prefix('-').is_some_and(is_picture))
        }
        None => is_picture(stem.strip_prefix("movieset-").unwrap_or(&stem)),
    };
    whole
        && match folder_of(path).as_deref() {
            Some("extrafanart") => stem.starts_with("fanart"),
            Some("extrathumbs") => stem.starts_with("thumb"),
            _ => true,
        }
}

/// The folder a generic file speaks of.
pub(super) fn generic_of(path: &Path) -> Option<&Path> {
    let dir = path.parent()?;
    match folder_of(path).as_deref() {
        Some("extrafanart" | "extrathumbs") => dir.parent(),
        _ => Some(dir),
    }
}

fn folder_of(path: &Path) -> Option<String> {
    let dir = path.parent()?.file_name()?;
    Some(alike(&dir.to_string_lossy()))
}

/// Written by Windows and macOS on their own, again and again, with nothing of a person in it. It may go along with every file.
pub(super) fn is_litter(path: &Path) -> bool {
    ["desktop.ini", "thumbs.db", ".ds_store"].contains(&file_name(path).as_str())
}

/// Can Sonarr read an episode in it at all? It reads the name, and then the one of its folder in front of it: `Season 02/poster.jpg`
/// is episode 2 counted through, `2019-03-05/Notes.txt` one of that day. Every pattern of `Parser.cs` asks for a digit, but the one for
/// `Part One`.
pub(super) fn has_number(path: &Path, top: &Path) -> bool {
    counts(&stem(path))
        || match path.parent() {
            Some(d) if d == top => is_numbered(d),
            _ => folder_of(path).is_some_and(|d| counts(&d)),
        }
}

/// Has it something every pattern of Sonarr asks for?
pub(super) fn counts(name: &str) -> bool {
    name.contains(char::is_numeric) || name.to_lowercase().contains("part")
}

/// `S02E00`: to Sonarr that may be a special, found by its title.
pub(super) fn is_episode_zero(path: &Path) -> bool {
    let stem = stem(path);
    let mut behind = stem.split('e').skip(1);
    behind.any(|s| s.starts_with('0') && !s.trim_start_matches('0').starts_with(char::is_numeric))
}

/// What stands between two words of a name.
fn is_sign(c: char) -> bool {
    c.is_whitespace() || "._-+,&()[]".contains(c)
}

/// Does the name say more than a title: a year, a season with an episode, a day, the lines of the picture? What follows behind such
/// a name is not the rest of another title: `Broken.2012.English.srt`, but not `Broken.English.srt`.
fn says_more_than_a_title(stem: &str) -> bool {
    let words = stem.split(|c: char| !c.is_alphanumeric());
    // `2012` alone is the title.
    let mut later = words.filter(|w| !w.is_empty()).skip(1);
    let digits = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    !seasons_marked(stem, b'e').is_empty()
        || says_a_day(stem)
        || later.any(|w| {
            let lines = w.strip_suffix(['p', 'i']);
            (w.len() == 4 && digits(w) && (w.starts_with("19") || w.starts_with("20")))
                || lines.is_some_and(|n| (3..=4).contains(&n.len()) && digits(n))
        })
}

/// `2019-03-05`, `05.03.2019`, `20190305` or `190305`: Sonarr finds the episode of a daily show by it.
pub(super) fn says_a_day(name: &str) -> bool {
    name.split(|c: char| c.is_alphanumeric() && !c.is_ascii_digit())
        .any(|piece| {
            let runs = piece.split(|c: char| !c.is_ascii_digit());
            let long: Vec<usize> = runs.map(str::len).filter(|n| *n > 0).collect();
            long.iter().any(|n| *n == 8 || *n == 6)
                || long.windows(3).any(|w| w == [4, 2, 2] || w == [2, 2, 4])
        })
}

/// The words behind the name of a video, each with the sign in front of it. No program writes a blank there, but titles do:
/// `Saw VI.srt`. So a blank, or any other sign, stays in the word, and nobody knows that word.
fn words_behind(rest: &str) -> Option<Vec<(char, &str)>> {
    let sign = |c: char| matches!(c, '.' | '_' | '-');
    if !rest.is_empty() && !rest.starts_with(sign) {
        return None;
    }
    let words = rest.split(sign).skip(1);
    let all = rest.chars().filter(|c| sign(*c)).zip(words);
    Some(all.filter(|(_, w)| !w.is_empty()).collect())
}

fn is_number(w: &str) -> bool {
    (1..=2).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Does what follows the name of the video say only which kind of companion it is? Any other word may be the name of another film:
/// `Matrix.Reloaded.srt`, `Film.2.srt`, `Film.2003.srt`. `title`: the name of the video says no more than a title does.
fn says_only_the_kind(rest: &str, kind: Companion, title: bool) -> bool {
    let Some(words) = words_behind(rest) else {
        return false;
    };
    match kind {
        Companion::Note => words.is_empty(),
        Companion::Xml => matches!(words.as_slice(), [] | [(_, "chapters" | "mediainfo")]),
        Companion::Picture => match words.as_slice() {
            [] => true,
            [(sign, w)] => {
                let bare = w.trim_end_matches(|c: char| c.is_ascii_digit());
                // `Epic.Movie.jpg`: `movie` and `show` stand alone only.
                is_picture(w)
                    && !["movie", "show"].contains(&bare)
                    && (!title || (*sign == '-' && PICTURE_OF_ONE.contains(&bare)))
            }
            _ => false,
        },
        Companion::Subtitle | Companion::Audio => says_a_language(&words, title),
    }
}

fn says_a_language(words: &[(char, &str)], title: bool) -> bool {
    let language = |i: Option<usize>| {
        let w = i.and_then(|i| words.get(i));
        w.is_some_and(|(_, w)| LANGUAGE.contains(w))
    };
    // `pt-BR`, `es-419`, `zh-Hant`
    let region = |i: usize| {
        let before = i.checked_sub(1);
        let of_spanish = before
            .and_then(|b| words.get(b))
            .is_some_and(|(_, w)| *w == "es");
        let code = words.get(i).filter(|_| language(before));
        code.is_some_and(|(_, w)| {
            REGION.contains(w) || ["br", "pt"].contains(w) || (of_spanish && *w == "419")
        })
    };
    let first = words.first().is_none_or(|(_, w)| {
        // The number: see `may_be_of_a_sequel`.
        let tag = w.len() <= 3 && region(1) && words.get(1).is_some_and(|(s, _)| *s == '-');
        NO_WORD.contains(w) || *w == "sdh" || is_number(w) || tag
    });
    if title && !first {
        return false;
    }
    let mut numbers = 0;
    words.iter().enumerate().all(|(i, (_, w))| {
        if LANGUAGE.contains(w) || TRACK.contains(w) || region(i) {
            return true;
        }
        // `Film.en.2.srt`: one of several of a language.
        numbers += 1;
        numbers == 1 && is_number(w) && (language(i.checked_sub(1)) || language(Some(i + 1)))
    })
}

/// `2_English`, `English (SDH)`: in a folder for subtitles that is enough of a name, and any other word is one of another film.
fn is_only_a_language(stem: &str) -> bool {
    let words: Vec<&str> = stem.split(is_sign).filter(|w| !w.is_empty()).collect();
    let known = |w: &&str| {
        [LANGUAGE, TRACK, REGION, LANGUAGE_KIND]
            .iter()
            .any(|l| l.contains(w))
    };
    words.iter().any(|w| LANGUAGE.contains(w))
        && words.iter().all(|w| known(w) || is_number(w))
        && words.iter().filter(|w| is_number(w)).count() <= 1
}

/// How well a file fits this video, by its ending, its name and where it lies; 0: not at all. The longer the name they share, the
/// better: `Film 2.de.srt` is of `Film 2.mkv` and not of `Film.mkv`.
fn fit(file: &Path, video: &Path) -> usize {
    let Some(kind) = companion(file) else {
        return 0;
    };
    let (Some(dir), Some(home)) = (file.parent(), video.parent()) else {
        return 0;
    };
    let subtitle = kind == Companion::Subtitle;
    let of_subtitles = |d: &Path| {
        subtitle && d.parent() == Some(home) && {
            let name = alike(&d.file_name().unwrap_or_default().to_string_lossy());
            SUBTITLE_FOLDERS.contains(&name.as_str())
        }
    };
    let in_subs = of_subtitles(dir);
    let below_subs = dir.parent().is_some_and(of_subtitles);
    if dir != home && !in_subs && !below_subs {
        return 0;
    }
    let (full, short) = (file_name(video), stem(video));
    if short.is_empty() {
        return 0;
    }
    let mine = stem(file);
    let title = !says_more_than_a_title(&short);
    let named =
        behind_the_name(&mine, video).is_some_and(|rest| says_only_the_kind(rest, kind, title));
    let language = subtitle && is_only_a_language(&mine);
    // `Subs/<name of the video>/2_English.srt`
    let own_folder = below_subs && folder_of(file).is_some_and(|d| d == short || d == full);
    if (named && !below_subs) || (own_folder && (named || language)) {
        2 + short.len()
    } else {
        usize::from(in_subs && language)
    }
}

/// What the name of a file says behind the one of this video. `Film.mkv.chapters.xml` as well.
fn behind_the_name<'a>(mine: &'a str, video: &Path) -> Option<&'a str> {
    let full = mine.strip_prefix(file_name(video).as_str());
    full.or_else(|| mine.strip_prefix(stem(video).as_str()))
}

/// `Film.2.en.srt`: Radarr and Sonarr count several of one language in front of it and from 1 on (`SubtitleService.GetSuffix`).
/// Written in another way, or without the first one, it may be of the film `Film 2`.
pub(super) fn may_be_of_a_sequel(file: &Path, videos: &[&Path], there: &[PathBuf]) -> bool {
    let mine = stem(file);
    videos.iter().any(|v| {
        let Some(rest) = behind_the_name(&mine, v) else {
            return false;
        };
        let digit = |c: char| c.is_ascii_digit();
        let bare = rest.trim_start_matches(is_sign);
        let tail = bare.trim_start_matches(digit);
        let number = &bare[..bare.len() - tail.len()];
        if number.is_empty() {
            return false;
        }
        if rest != format!(".{number}{tail}") {
            return true;
        }
        let first = format!("{}.1{tail}", &mine[..mine.len() - rest.len()]);
        number != "1"
            && !there.iter().any(|p| {
                p.parent() == file.parent() && p.extension() == file.extension() && stem(p) == first
            })
    })
}

/// The videos the file fits best: nobody, one, or several that fit it alike.
pub(super) fn whose<'a>(file: &Path, videos: impl Iterator<Item = &'a Path>) -> Vec<&'a Path> {
    let all: Vec<(usize, &Path)> = videos.map(|v| (fit(file, v), v)).collect();
    let best = all.iter().map(|(n, _)| *n).max().unwrap_or(0);
    let of = all.into_iter().filter(|(n, _)| *n > 0 && *n == best);
    let mut out: Vec<&Path> = of.map(|(_, v)| v).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Has it the very name of this video, but for the ending?
pub(super) fn is_called_like(file: &Path, video: &Path) -> bool {
    stem(file) == stem(video)
}

/// The first `S01E06` in the name, when no number stands in front of it. Of several Sonarr takes the season of the first, and reads
/// what lies beside an episode by it.
pub(super) fn first_episode(path: &Path) -> Option<(u32, u32)> {
    let stem = stem(path);
    let digit = |c: char| c.is_ascii_digit();
    let at = stem.find(digit)?;
    let before = stem[..at].strip_suffix('s')?;
    if before.ends_with(char::is_alphanumeric) || says_a_day(&stem) {
        return None;
    }
    let (season, rest) = stem[at..].split_once('e')?;
    let end = rest.find(|c: char| !digit(c)).unwrap_or(rest.len());
    Some((season.parse().ok()?, rest[..end].parse().ok()?))
}

/// Has the folder of a show a number in its name that is not its year (`Fleabag (2016)`)? Sonarr reads the name of the folder with
/// the one of the file.
pub(super) fn is_numbered(folder: &Path) -> bool {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    let year = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    let mut parts = name.split(['(', ')']);
    parts.any(|s| !year(s) && counts(s))
}

/// Letters and digits alone, in small letters.
pub(super) fn plain(s: &str) -> String {
    alike(s)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// May this video be another version of the title, or the same one renamed? Its name begins like one of these names. Only used to
/// name it: nothing is deleted by this.
pub(super) fn may_be<'a>(file: &Path, mut names: impl Iterator<Item = &'a str>) -> bool {
    let mine = plain(&stem(file));
    names.any(|n| {
        let n = plain(n);
        !n.is_empty() && mine.starts_with(&n)
    })
}

/// The folders these files lie in.
pub(super) fn folders<'a>(paths: impl Iterator<Item = &'a Path>) -> BTreeSet<PathBuf> {
    paths.filter_map(Path::parent).map(Path::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_the_scan_reads_is_a_video_here_too() {
        for e in [
            "mkv", "f4v", "m2v", "m2t", "qt", "rm", "tp", "mpe", "xvid", "dvr-ms", "TS", "disc",
        ] {
            assert!(is_video(Path::new(&format!("Film.{e}"))), "{e}");
        }
        for e in ["srt", "jpg", "nfo", "mp3", "txt"] {
            assert!(!is_video(Path::new(&format!("Film.{e}"))), "{e}");
        }
    }

    /// Three kinds: a video both sides know, something that can go with a video, and what is of its own.
    #[test]
    fn what_is_of_its_own_is_neither_a_video_nor_a_companion() {
        let of = |f: &str| {
            let p = Path::new(f);
            (is_known_video(p, true), companion(p).is_some())
        };
        for f in [
            "Film.mkv",
            "Film.TS",
            "Film.iso",
            "Film.qt",
            "Film.rm",
            "Film.mk3d",
        ] {
            assert_eq!(of(f), (true, false), "{f}");
        }
        for f in [
            "Film.srt",
            "Film.sub",
            "Film.IDX",
            "Film.nfo",
            "Film.nfo-orig",
            "Film.jpg",
            "Film.svg",
            "Film.xml",
            "Film.edl",
            "Film.Vprj",
            "Film.ac3",
            "Film.bif",
            "Film.sfv",
            "Film.url",
        ] {
            assert_eq!(of(f), (false, true), "{f}");
        }
        for f in [
            "Film.txt",
            "Film.f4v",
            "Film.m2t",
            "Film.mts",
            "Film.tp",
            "Film.mpe",
            "Film.avc",
            "Film.dat",
            "Film.xyz",
            "Film",
            "Film.mkv.partial~",
            "Film.mkv.part",
            "Film.rar",
            "Film.r00",
            "Film.zip",
            "Film.exe",
            "Film.bup",
            "Film.db",
            "Film.pdf",
        ] {
            assert_eq!(of(f), (false, false), "{f}");
        }
        assert!(!is_known_video(Path::new("Show S01E01.mk3d"), false));
    }

    #[test]
    fn what_the_services_never_see() {
        let of = |f: &str| seen(Path::new(f), true);
        for f in [
            ".DS_Store",
            "._Film.xyz",
            "Thumbs.db",
            ".hidden/notes.txt",
            "@eaDir/Film.mkv/SYNOVIDEO_VIDEO_SCREENSHOT.jpg",
        ] {
            assert_eq!(of(f), Seen::Never, "{f}");
        }
        for f in [
            "trailers/a.txt",
            "Extras/b.srt",
            "Film-trailer.f4v",
            "Sample/c.mkv",
        ] {
            assert_eq!(of(f), Seen::Extra, "{f}");
        }
        for f in ["Film.srt", ".plexmatch", "Subs/a.srt", "desktop.ini"] {
            assert_eq!(of(f), Seen::Yes, "{f}");
        }
        assert_eq!(seen(Path::new("Sample/c.mkv"), false), Seen::Yes);
        assert!(is_litter(Path::new("a/Desktop.ini")) && !is_litter(Path::new(".plexmatch")));
    }

    #[test]
    fn a_file_goes_with_a_video_only_by_its_whole_name_and_known_words() {
        let with = |f: &str, v: &str| fit(Path::new(f), Path::new(v)) > 0;
        for video in [
            "/m/Sintel (2010)/Sintel (2010) Bluray-1080p.mkv",
            "/m/Sintel (2010)/Sintel.2010.German.DL.1080p.BluRay.x264-GRP.mkv",
            "/m/Gr\u{fc}n/Gr\u{fc}n.mkv",
        ] {
            let name = Path::new(video).file_stem().unwrap().to_str().unwrap();
            let there = |f: &str| {
                let f = f.replace('@', name);
                let f = Path::new(video).with_file_name(f);
                with(f.to_str().unwrap(), video)
            };
            for own in [
                "@.srt",
                "@.de.srt",
                "@.DE.SRT",
                "@.ger.srt",
                "@.pt-BR.srt",
                "@.es-419.srt",
                "@.zh-Hant.srt",
                "@.en.forced.srt",
                "@.en.sdh.ass",
                "@.en.hi.srt",
                "@.de.2.srt",
                "@.2.de.srt",
                "@.jpg",
                "@-thumb.jpg",
                "@-poster.jpg",
                "@-fanart2.jpg",
                "@-clearlogo.png",
                "@.nfo",
                "@.mkv.nfo",
                "@.nfo-orig",
                "@.mkv.chapters.xml",
                "@-mediainfo.xml",
                "@.edl",
                "@.sfv",
                "@.url",
                "Subs/2_English.srt",
                "Subs/English.srt",
                "Subs/10_Chinese (Simplified).srt",
                "Subs/SDH.eng.srt",
                "Subtitles/@.de.srt",
                "subs/@/2_English.srt",
            ] {
                assert!(there(own), "{own} {video}");
            }
            // Words a title may end with: sure only behind a name that says more than a title.
            for maybe in [
                "@.German.srt",
                "@.it.srt",
                "@.vi.srt",
                "@.ice.srt",
                "@.no.srt",
                "@.pt.srt",
                "@.default.en.cc.vtt",
                "@.commentary.en.ac3",
                "@-cover.jpg",
                "@.poster.jpg",
            ] {
                assert_eq!(there(maybe), name.contains("2010"), "{maybe} {video}");
            }
            for other in [
                "Urlaub.srt",
                "2.srt",
                "@X.srt",
                "@.Reloaded.srt",
                "@.Reloaded.2003.srt",
                "@.2003.srt",
                "@.2.srt",
                "@ 2.srt",
                "@.de.2.3.srt",
                "@.123.de.srt",
                "@.US.srt",
                "@.Klingonisch.srt",
                "@-Urlaub.jpg",
                "@.de.nfo",
                "@-part2.sfv",
                "@.Urlaub.url",
                "@ de.srt",
                "@ VI.srt",
                "@ German.srt",
                "@ [German].srt",
                "@ poster.jpg",
                "@ Movie.jpg",
                "@-movie.jpg",
                "@.txt",
                "@.de.txt",
                "@.xyz",
                "Subs/2.srt",
                "Subs/Urlaub.srt",
                "Subs/Broken English.srt",
                "Subs/Matrix Reloaded (2003).de.srt",
                "subs/@/Urlaub.srt",
                "Subs/notes.txt",
                "Subs/poster.jpg",
                "Subs/Urlaub/2_English.srt",
                "Other/@.de.srt",
                "../@.de.srt",
            ] {
                assert!(!there(other), "{other} {video}");
            }
        }
        // The disk writes the umlaut in two signs.
        assert!(with("/m/a/Gru\u{308}n.de.srt", "/m/a/Gr\u{fc}n.mkv"));
        // The number of the episode alone does not name the file.
        let episode = "/m/a/The Show - S01E02 - Pilot.mkv";
        for f in [
            "The.Show.S01E02.German.srt",
            "S01E02.srt",
            "The Show - S01E02.srt",
        ] {
            assert!(!with(&format!("/m/a/{f}"), episode), "{f}");
        }
    }

    #[test]
    fn the_first_episode_a_name_says() {
        for (name, want) in [
            ("Show - S01E06-S02E01.de.srt", Some((1, 6))),
            ("show.s01e06e07.srt", Some((1, 6))),
            ("9-1-1 S01E06-S02E01.srt", None),
            ("e2.srt", None),
            ("Shows01e02.srt", None),
            ("Show 1x06.srt", None),
            ("Show S01.srt", None),
        ] {
            assert_eq!(first_episode(Path::new(name)), want, "{name}");
        }
        assert!(!is_numbered(Path::new("/m/Fleabag (2016)")) && !is_numbered(Path::new("/m/Show")));
        assert!(is_numbered(Path::new("/m/24")) && is_numbered(Path::new("/m/The 100 (2014)")));
    }

    #[test]
    fn what_a_file_is_to_a_person() {
        for (name, want) in [
            ("a/Film.mkv", FileKind::Video),
            ("Film.de.srt", FileKind::Subtitle),
            ("poster.jpg", FileKind::Picture),
            ("Film.trickplay", FileKind::Picture),
            ("Film.nfo", FileKind::Nfo),
            ("notes.txt", FileKind::Other),
            ("Film.trickplay/0.xyz", FileKind::Other),
        ] {
            assert_eq!(kind(Path::new(name)), want, "{name}");
        }
    }

    #[test]
    fn what_a_name_says() {
        for s in [
            "film (1999)",
            "film.2003.1080p",
            "show s01e02",
            "show - 2019-03-05",
            "film 720p",
        ] {
            assert!(says_more_than_a_title(s), "{s}");
        }
        for s in ["film", "2012", "ocean's 11", "saw", "e1"] {
            assert!(!says_more_than_a_title(s), "{s}");
        }
        for s in [
            "2019-03-05",
            "show 05.03.2019",
            "show.20190305",
            "a_190305_b",
        ] {
            assert!(says_a_day(s), "{s}");
        }
        for s in ["season 2", "show 1080p x264", "24-7", "2019", "s01e02"] {
            assert!(!says_a_day(s), "{s}");
        }
        let number = |p: &str| has_number(&Path::new("/m/Show").join(p), Path::new("/m/Show"));
        for p in [
            "2019-03-05/Notes.txt",
            "Season 2/notes 3.txt",
            "Season 02/poster.jpg",
            "Extras/Making of Part One.txt",
            "Show E\u{661}.srt",
        ] {
            assert!(number(p), "{p}");
        }
        assert!(!number("Specials/notes.txt") && !number("notes.txt"));
        let top = Path::new("/m/The 100");
        assert!(has_number(&top.join("notes.txt"), top));
        let zero = |n: &str| is_episode_zero(Path::new(n));
        assert!(
            zero("Show S02E00 Special.srt")
                && !zero("Show S02E01.srt")
                && !zero("Show S02E010.srt")
        );
    }

    /// Two films in one folder, and one name begins with the other.
    #[test]
    fn a_file_belongs_to_the_video_whose_name_fits_best() {
        let of = |f: &str, videos: &[&str]| -> Vec<String> {
            let at = |n: &str| Path::new("/m/a").join(n);
            let videos: Vec<PathBuf> = videos.iter().map(|v| at(v)).collect();
            let l = whose(&at(f), videos.iter().map(PathBuf::as_path));
            let name = |p: &&Path| p.file_name().unwrap().to_string_lossy().into_owned();
            l.iter().map(name).collect()
        };
        let two = ["Film.mkv", "Film 2.mkv"];
        assert_eq!(of("Film.de.srt", &two), ["Film.mkv"]);
        assert_eq!(of("Film 2.de.srt", &two), ["Film 2.mkv"]);
        // Nobody can tell whose it is.
        let both = ["Film.mkv", "Film.mp4"];
        assert_eq!(of("Film.de.srt", &both), both);
        assert_eq!(of("Subs/2_English.srt", &two), ["Film 2.mkv", "Film.mkv"]);
        // Parts of one film: what names one of them is of that one, what names neither is of nobody.
        let parts = ["Film cd1.avi", "Film cd2.avi"];
        assert_eq!(of("Film cd1.srt", &parts), ["Film cd1.avi"]);
        assert!(of("Film.srt", &parts).is_empty());
    }

    #[test]
    fn a_number_before_the_language_counts_only_as_radarr_counts() {
        let of = |f: &str, there: &[&str]| {
            let at = |n: &str| Path::new("/m/a").join(n);
            let there: Vec<PathBuf> = there.iter().map(|n| at(n)).collect();
            may_be_of_a_sequel(&at(f), &[&at("Film.mkv")], &there)
        };
        let two = ["Film.mkv", "Film.1.en.srt", "Film.2.en.srt"];
        assert!(!of("Film.1.en.srt", &two) && !of("Film.2.en.srt", &two));
        assert!(!of("Film.en.2.srt", &[]) && !of("Film.en.srt", &[]));
        for (f, there) in [
            ("Film.2.en.srt", "Film.mkv"),
            ("Film.2.en.srt", "Film.1.de.srt"),
            ("Film.2.en.srt", "Film.1.en.sub"),
            ("Film 2.en.srt", "Film 1.en.srt"),
            ("Film - 2.en.srt", "Film.1.en.srt"),
        ] {
            assert!(of(f, &[there]), "{f} {there}");
        }
    }

    #[test]
    fn a_video_that_may_be_a_version_begins_like_the_title() {
        let may = |f: &str| may_be(Path::new(f), ["Film", "Film.mkv"].into_iter());
        assert!(may("Film (1999).mkv") && may("Film - 2160p.mkv") && may("film.1999.mkv"));
        assert!(!may("Holiday at the sea.mkv") && !may("A Film.mkv"));
        assert!(!may_be(Path::new("Film.mkv"), ["", "---"].into_iter()));
    }

    #[test]
    fn the_seasons_a_name_speaks_of() {
        let of = |f: &str| seasons_in(Path::new(f)).into_iter().collect::<Vec<u32>>();
        for (name, want) in [
            ("Show - S01E06-S02E01 WEBDL-1080p.mkv", vec![1, 2]),
            ("show.s01e06s02e01.mkv", vec![1, 2]),
            ("Show 1x06-2x01.mkv", vec![1, 2]),
            ("Show S01E01E02.mkv", vec![1]),
            ("Show - S01E01-E02.mkv", vec![1]),
            ("Show - S01E06-S02E03.mkv", vec![1, 2]),
            ("Show S01E06E07.mkv", vec![1]),
            ("Show S01E06-E08 1920x1080.mkv", vec![1]),
            ("Show 1x06-2x03.mkv", vec![1, 2]),
            ("Show 1x6-2x10.mkv", vec![1, 2]),
            ("Show - S01E06 - 24x7.mkv", vec![1]),
            ("Show - 1x06 - 24x7.mkv", vec![1]),
            ("Show - S01E06 - 2x04 in 2001.mkv", vec![1]),
            ("Show - S01E06 - Area S2 E51.mkv", vec![1]),
            ("Show (1920x1080).mkv", vec![]),
            ("Show 01.mkv", vec![]),
            ("Series2E01.mkv", vec![]),
        ] {
            assert_eq!(of(name), want, "{name}");
        }
    }

    #[test]
    fn the_seasons_the_name_of_a_download_speaks_of() {
        let of = |f: &str| seasons_loading(f).into_iter().collect::<Vec<u32>>();
        for (name, want) in [
            ("Show.S01-S02.1080p", vec![1, 2]),
            ("Show.S01-S03.German.1080p.x264", vec![1, 2, 3]),
            ("Show.S01-03.1080p", vec![1, 2, 3]),
            ("Show.S01S02.720p", vec![1, 2]),
            ("Show S01+S02", vec![1, 2]),
            ("Show S01 & S02 WEB-DL", vec![1, 2]),
            ("Show Season 1-3 Complete", vec![1, 2, 3]),
            ("Show Seasons 1 to 3", vec![1, 2, 3]),
            ("Show.Staffel.1-2.German", vec![1, 2]),
            ("Show Staffel 1 und 2", vec![1, 2]),
            ("Show.S01E06-S02E03.1080p", vec![1, 2]),
            ("Show.1x06-2x03", vec![1, 2]),
            ("Show.S01.1080p.WEB-DL.DD5.1.H.264-GRP", vec![1]),
            ("Show.S01-1080p", vec![1]),
            ("Show.S01E01-E08.2160p", vec![1]),
            ("Show.S01E01-08.2160p", vec![1]),
            ("Show S02E03 10-Bit", vec![2]),
            ("Shows.2024.1080p", vec![]),
            ("Better", vec![]),
        ] {
            assert_eq!(of(name), want, "{name}");
        }
    }

    #[test]
    fn what_media_programs_write_is_known_by_its_whole_name() {
        for g in [
            "poster.jpg",
            "fanart3.jpg",
            "Folder.jpg",
            "backdrop2.jpg",
            "logo.svg",
            "season.jpg",
            "season01.jpg",
            "season01-poster.jpg",
            "season-specials-poster.jpg",
            "season-all-banner.jpg",
            "tvshow.nfo",
            "season.nfo",
            "movie.nfo",
            "movie.xml",
            "theme.mp3",
            "extrafanart/fanart1.jpg",
            "extrathumbs/thumb1.jpg",
        ] {
            assert!(is_generic(Path::new(g)), "{g}");
        }
        for f in [
            "Urlaub.srt",
            "101.srt",
            "disc1.flac",
            "movie.txt",
            "movie.de.srt",
            "movie.f4v",
            "movie.xyz",
            "poster",
            "poster.mkv",
            "poster.srt",
            "poster.nfo",
            "poster2003.jpg",
            "Cover Girl.jpg",
            "theme.flac",
            "RARBG.txt",
            "release.nfo",
            "desktop.ini",
            "seasons greetings.jpg",
            "season of the witch.jpg",
            "Season of the Witch.nfo",
            "Season of the Witch (2011).de.srt",
            "extrafanart/Urlaub.jpg",
        ] {
            assert!(!is_generic(Path::new(f)), "{f}");
        }
    }

    #[test]
    fn a_file_that_is_missing_proves_something_only_beside_others() {
        let root = std::env::temp_dir().join(format!(
            "swiftly-on-disk-{}",
            engine_domain::Id::from_bytes(rand::random())
        ));
        let film = root.join("Films/A/a.mkv");
        std::fs::create_dir_all(film.parent().unwrap()).unwrap();
        std::fs::write(&film, "abc").unwrap();
        let roots = [root.clone()];
        assert_eq!(on_disk(&film, &roots), OnDisk::Here(3));
        std::fs::remove_file(&film).unwrap();
        assert_eq!(on_disk(&film, &roots), OnDisk::Away, "its folder is empty");
        std::fs::remove_dir(film.parent().unwrap()).unwrap();
        assert_eq!(on_disk(&film, &roots), OnDisk::Away, "so is the one above");
        std::fs::write(root.join("Films/b.mkv"), "b").unwrap();
        assert_eq!(on_disk(&film, &roots), OnDisk::Gone);
        assert_eq!(on_disk(&film, &[PathBuf::from("/elsewhere")]), OnDisk::Away);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            on_disk(&film, &roots),
            OnDisk::Away,
            "the root itself is gone"
        );
    }

    #[test]
    fn what_may_be_a_version_can_not_be_ticked() {
        let of = |p: &str, size| may_be_a_version(Path::new(p), size);
        for p in [
            "Film.2160p.rar",
            "Film.part01.RAR",
            "Film.r00",
            "Film.s01",
            "Film.h264",
            "Film.h265",
            "Film.mkv.part",
        ] {
            assert!(of(p, 1), "{p}");
        }
        for p in ["Film.xyz", "Film", "Film.txt"] {
            assert!(of(p, 100_000_000) && !of(p, 99_999_999), "{p}");
        }
        for p in [
            "Film.mkv",
            "Film.f4v",
            "Film.de.sup",
            "Film.de.dts",
            "Film.jpg",
            "Film.bin",
        ] {
            assert!(!of(p, 200_000_000), "{p}");
        }
    }

    #[test]
    fn the_shape_of_a_picture_is_no_season() {
        let known = BTreeSet::from([1, 2]);
        let of = |p: &str| -> Vec<u32> {
            let l = seasons_in_show(Path::new(p), &known);
            l.into_iter().collect()
        };
        assert_eq!(of("Show - 01 [16x9].mkv"), [0; 0]);
        assert_eq!(of("Show 24x7.mkv"), [0; 0]);
        assert_eq!(of("Show 2x05.mkv"), [2]);
        assert_eq!(of("Show S07E01 [16x9].mkv"), [7]);
    }

    #[test]
    fn a_picture_of_a_season_is_one_of_three_names_in_its_place() {
        let of = |p: &str| is_season_picture(Path::new(p), Path::new("Show"));
        for p in [
            "season02-poster.jpg",
            "Season 02/poster.jpg",
            "Season 2/folder.jpg",
            "Staffel 02/poster.jpg",
        ] {
            assert_eq!(of(&format!("Show/{p}")), Some(2), "{p}");
        }
        for p in [
            "poster.jpg",
            "folder.jpg",
            "season2-poster.jpg",
            "season002-poster.jpg",
            "season00-poster.jpg",
            "season+2-poster.jpg",
            "season-all-poster.jpg",
            "season-specials-poster.jpg",
            "season02-banner.jpg",
            "season02-fanart.jpg",
            "season02-poster.png",
            "season02-poster.de.srt",
            "Season02-Poster.jpg",
            "Season 02/season02-poster.jpg",
            "Season 02/banner.jpg",
            "Season 02/fanart.jpg",
            "Season 02/poster.png",
            "Season 02/poster2.jpg",
            "Season 02/Poster.jpg",
            "Season 02/season.nfo",
            "Season 02/extras/poster.jpg",
            "Season 00/poster.jpg",
            "Specials/poster.jpg",
            "Bonus/poster.jpg",
        ] {
            assert_eq!(of(&format!("Show/{p}")), None, "{p}");
        }
    }

    #[test]
    fn what_is_kept_for_the_show_is_known_by_its_very_name() {
        let of = |p: &str| is_kept_for_show(Path::new(p), Path::new("Show"));
        for p in [
            "Show/poster.jpg",
            "Show/Season 02/Folder.JPG",
            "Show/Season 02/fanart.png",
            "Show/season02-poster.jpg",
            "Show/season-specials-banner.png",
            "Show/Season 02/Season 02.jpg",
            "Show/Specials/specials.jpg",
            "Show/tvshow.nfo",
            "Show/Season 02/TVShow.nfo",
            "Show/.plexmatch",
        ] {
            assert!(of(p), "{p}");
        }
        for p in [
            "Show/Season 02/folder.png",
            "Show/Season 02/poster.jpeg",
            "Show/Season 02/poster2.jpg",
            "Show/Season 02/cover.jpg",
            "Show/season-all-poster.jpg",
            "Show/season2-poster.jpg",
            "Show/Season 02/Season 01.jpg",
            "Show/Staffel 02/Staffel 02.jpg",
            "Show/Season 02/Season 02.txt",
            "Show/Season 02/poster.jpg.srt",
            "Show/tvshow.nfo-orig",
            "Show/tvshow 2.nfo",
            "Show/Season 02/.plexmatch",
            "Show/season.nfo",
        ] {
            assert!(!of(p), "{p}");
        }
    }
}
