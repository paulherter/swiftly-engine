//! File extension classes.

use crate::FileKind;

const VIDEO: &[&str] = &[
    "3g2", "3gp", "amv", "asf", "asx", "avi", "bivx", "divx", "dv", "dvr-ms", "f4v", "fli", "flv",
    "m2t", "m2ts", "m2v", "m4v", "mkv", "mk3d", "mov", "mp4", "mpe", "mpeg", "mpg", "mts", "mxf",
    "nsv", "nuv", "ogm", "ogv", "pva", "qt", "rm", "rmvb", "strm", "svq3", "viv", "vp3", "webm",
    "wmv", "wtv", "xvid",
];
const MAYBE_VIDEO: &[&str] = &["001", "bin", "rec", "tp", "ts", "ty"];
const DISC_IMAGE: &[&str] = &["iso", "img", "nrg"];
const DISC_PART: &[&str] = &["ifo", "vob"];
const AUDIO: &[&str] = &[
    "aa", "aac", "aax", "ac3", "aif", "aiff", "alac", "amr", "aob", "ape", "dff", "dsf", "dts",
    "eac3", "flac", "m4a", "m4b", "mid", "midi", "mka", "mp1", "mp2", "mp3", "mpc", "oga", "ogg",
    "opus", "wav", "wave", "weba", "wma", "wv",
];
const SUBTITLE: &[&str] = &[
    "ass", "idx", "mks", "sami", "smi", "srt", "ssa", "sub", "sup", "vtt",
];
const LYRICS: &[&str] = &["elrc", "lrc"];
const IMAGE: &[&str] = &[
    "avif", "bmp", "gif", "heic", "heif", "jpeg", "jpg", "png", "tbn", "webp",
];

/// Class of a file extension, with or without the leading dot, any case.
pub fn extension_kind(ext: &str) -> FileKind {
    let e = ext.trim_start_matches('.').to_lowercase();
    let e = e.as_str();
    let has = |l: &[&str]| l.contains(&e);
    if has(VIDEO) {
        FileKind::Video
    } else if has(MAYBE_VIDEO) {
        FileKind::MaybeVideo
    } else if has(DISC_IMAGE) {
        FileKind::DiscImage
    } else if has(DISC_PART) {
        FileKind::DiscPart
    } else if e == "disc" {
        FileKind::DiscStub
    } else if has(AUDIO) {
        FileKind::Audio
    } else if has(SUBTITLE) {
        FileKind::Subtitle
    } else if has(LYRICS) {
        FileKind::Lyrics
    } else if has(IMAGE) {
        FileKind::Image
    } else if e == "nfo" {
        FileKind::Nfo
    } else {
        FileKind::Other
    }
}

/// Splits `name.ext` into stem and a *known* extension. Unknown suffixes
/// stay in the stem (`Mr. Robot`, `Movie.2020`).
pub(crate) fn split_ext(name: &str) -> (&str, Option<&str>) {
    if let Some(pos) = name.rfind('.') {
        let ext = &name[pos + 1..];
        if pos > 0 && extension_kind(ext) != FileKind::Other {
            return (&name[..pos], Some(ext));
        }
    }
    (name, None)
}
