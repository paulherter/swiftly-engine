//! Jellyfin's video conversion setting (`encoding.xml`, or `System/Configuration/encoding` over the
//! API): the import turns the engine's own switch on when the old server converts video. Only ever
//! on, never off: the engine's default is off and an admin's own choice is never taken back.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::source::SrcEncoding;

/// `encoding.xml` is a few hundred bytes; anything bigger is not it.
const MAX_XML: u64 = 1 << 20;

/// Where Jellyfin keeps `encoding.xml` relative to a copy of its database: next to the file, in a
/// `config` folder next to it, or in the `config` folder beside the `data` folder it sits in.
pub(crate) fn find_xml(db: &Path) -> Option<PathBuf> {
    find_config(db, "encoding.xml")
}

/// The same places for any file of that `config` folder.
pub(crate) fn find_config(db: &Path, name: &str) -> Option<PathBuf> {
    let dir = db.parent()?;
    let mut spots = vec![dir.join(name), dir.join("config").join(name)];
    if let Some(up) = dir.parent() {
        spots.push(up.join("config").join(name));
    }
    spots.into_iter().find(|p| is_small_file(p))
}

/// A real file (no link) small enough to be a settings file.
pub(crate) fn is_small_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() <= MAX_XML)
}

/// The files the reader needs besides the database itself, with the name each has beside a copy:
/// the second database of Jellyfin 10.7 to 10.10 (with its journal), the conversion setting, the
/// server settings (metadata language) and the options of every library.
pub fn companions(db: &Path) -> Vec<(PathBuf, String)> {
    if db.file_name().is_none_or(|n| n != "jellyfin.db") {
        return Vec::new();
    }
    let mut out: Vec<(PathBuf, String)> = [
        "library.db",
        "library.db-wal",
        "library.db-shm",
        "device.txt",
    ]
    .into_iter()
    .map(|n| (db.with_file_name(n), n.to_owned()))
    .filter(|(p, _)| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
    .collect();
    for name in ["encoding.xml", "system.xml"] {
        out.extend(find_config(db, name).map(|p| (p, name.to_owned())));
    }
    out.extend(crate::library_options::files(db));
    out
}

/// Reads and parses the file; anything unreadable counts as "not known".
pub(crate) fn read_xml(path: &Path) -> Option<SrcEncoding> {
    let text = std::fs::read_to_string(path).ok()?;
    from_xml(&text)
}

pub(crate) fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find("</")? + start;
    Some(xml[start..end].trim())
}

pub(crate) fn flag(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// The two settings that say video is converted: an explicit `EnableTranscoding` and the
/// `HardwareAccelerationType`. `None` when the file names neither.
pub(crate) fn from_xml(xml: &str) -> Option<SrcEncoding> {
    let e = SrcEncoding {
        transcoding: tag(xml, "EnableTranscoding").and_then(flag),
        hw_accel: tag(xml, "HardwareAccelerationType")
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
    };
    e.is_known().then_some(e)
}

/// The same from the API answer (keys already start with a capital, see `http::client::pascal`).
pub(crate) fn from_json(v: &Value) -> Option<SrcEncoding> {
    let e = SrcEncoding {
        transcoding: v.get("EnableTranscoding").and_then(Value::as_bool),
        hw_accel: v
            .get("HardwareAccelerationType")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
    };
    e.is_known().then_some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_with_hardware_acceleration_means_on() {
        let x = "<?xml version=\"1.0\"?><EncodingOptions><HardwareAccelerationType>vaapi</HardwareAccelerationType></EncodingOptions>";
        let e = from_xml(x).unwrap();
        assert!(e.is_on());
        assert_eq!(e.hw_accel.as_deref(), Some("vaapi"));
    }

    #[test]
    fn software_means_on_and_only_an_explicit_off_means_off() {
        let x = "<EncodingOptions><HardwareAccelerationType>none</HardwareAccelerationType></EncodingOptions>";
        assert!(from_xml(x).unwrap().is_on());
        let x = "<EncodingOptions><EnableTranscoding>false</EnableTranscoding><HardwareAccelerationType>qsv</HardwareAccelerationType></EncodingOptions>";
        assert!(!from_xml(x).unwrap().is_on());
        assert!(from_xml("<EncodingOptions></EncodingOptions>").is_none());
        assert!(from_xml("not xml at all").is_none());
    }

    #[test]
    fn json_is_read_like_the_xml() {
        let e = from_json(&serde_json::json!({"HardwareAccelerationType": "nvenc"})).unwrap();
        assert!(e.is_on());
        assert!(from_json(&serde_json::json!({"Other": 1})).is_none());
    }
}
