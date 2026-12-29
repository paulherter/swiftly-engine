//! The settings Jellyfin keeps in files, not in its database: `root/default/<library>/options.xml`
//! (language, country and switches of one library) and `config/system.xml` (language and country of
//! the server). Looked for relative to a copy of the database, like `encoding.xml`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::encoding::{find_config, flag, is_small_file, tag};
use crate::source::{SrcDb, SrcLibrary, SrcLibraryOptions};

/// More libraries than any server has; keeps a strange folder from being read for ever.
const MAX_LIBRARIES: usize = 200;

/// Jellyfin's folder of library folders: beside the copy, or beside the `data` folder it sits in.
fn library_dirs(db: &Path) -> Vec<PathBuf> {
    let Some(dir) = db.parent() else {
        return Vec::new();
    };
    let mut spots = vec![dir.join("root/default")];
    spots.extend(dir.parent().map(|up| up.join("root/default")));
    let Some(rd) = spots.iter().find_map(|s| std::fs::read_dir(s).ok()) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    out.sort();
    out.truncate(MAX_LIBRARIES);
    out
}

/// Every `options.xml`, with the place it has beside a copy of the database.
pub(crate) fn files(db: &Path) -> Vec<(PathBuf, String)> {
    library_dirs(db)
        .into_iter()
        .filter_map(|d| {
            let name = d.file_name()?.to_str()?.to_owned();
            let f = d.join("options.xml");
            is_small_file(&f).then(|| (f, format!("root/default/{name}/options.xml")))
        })
        .collect()
}

fn text(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= 16)
        .map(str::to_owned)
}

/// The `<string>` entries of a list element.
fn list_has(xml: &str, name: &str, entry: &str) -> Option<bool> {
    let open = format!("<{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&format!("</{name}>"))? + start;
    Some(
        xml[start..end]
            .to_lowercase()
            .contains(&format!("<string>{}</string>", entry.to_lowercase())),
    )
}

fn apply_xml(l: &mut SrcLibrary, xml: &str) {
    let b = |n: &str| tag(xml, n).and_then(flag);
    l.language = text(tag(xml, "PreferredMetadataLanguage"));
    l.country = text(tag(xml, "MetadataCountryCode"));
    l.enabled = b("Enabled").unwrap_or(true);
    l.options = SrcLibraryOptions {
        watch: b("EnableRealtimeMonitor"),
        trickplay: b("EnableTrickplayImageExtraction"),
        chapter_images: b("EnableChapterImageExtraction"),
        nfo_write: list_has(xml, "MetadataSavers", "Nfo"),
    };
}

/// The same from the API's `LibraryOptions` object.
pub(crate) fn apply_json(l: &mut SrcLibrary, v: &Value) {
    let b = |n: &str| v.get(n).and_then(Value::as_bool);
    let s = |n: &str| text(v.get(n).and_then(Value::as_str));
    l.settings_known = v.is_object();
    l.language = s("PreferredMetadataLanguage");
    l.country = s("MetadataCountryCode");
    l.enabled = b("Enabled").unwrap_or(true);
    l.options = SrcLibraryOptions {
        watch: b("EnableRealtimeMonitor"),
        trickplay: b("EnableTrickplayImageExtraction"),
        chapter_images: b("EnableChapterImageExtraction"),
        nfo_write: v.get("MetadataSavers").and_then(Value::as_array).map(|a| {
            a.iter()
                .any(|t| t.as_str().is_some_and(|t| t.eq_ignore_ascii_case("nfo")))
        }),
    };
}

/// The server's own language and country from the API's `System/Configuration`.
pub(crate) fn server_json(v: &Value, db: &mut SrcDb) {
    db.language = text(v.get("PreferredMetadataLanguage").and_then(Value::as_str));
    db.country = text(v.get("MetadataCountryCode").and_then(Value::as_str));
}

/// Adds language, country and switches to the libraries the database named. What is not there is
/// "not known", and the admin is told so once.
pub(crate) fn fill(db_file: &Path, db: &mut SrcDb) {
    if let Some(xml) =
        find_config(db_file, "system.xml").and_then(|p| std::fs::read_to_string(p).ok())
    {
        db.language = text(tag(&xml, "PreferredMetadataLanguage"));
        db.country = text(tag(&xml, "MetadataCountryCode"));
    }
    let files = files(db_file);
    let mut read = 0usize;
    for l in &mut db.libraries {
        let hit = files.iter().find(|(p, _)| {
            p.parent()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                == Some(l.name.as_str())
        });
        if let Some(xml) = hit.and_then(|(p, _)| std::fs::read_to_string(p).ok()) {
            apply_xml(l, &xml);
            l.settings_known = true;
            read += 1;
        }
    }
    if !db.libraries.is_empty() && db.language.is_none() && read == 0 {
        db.library_note = Some("The language of the old libraries is not in the database: copy config/system.xml and the folder root/default next to jellyfin.db to take it over.".into());
    }
}
