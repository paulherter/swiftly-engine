//! Titles whose files are gone: they stay hidden until the files come back or an administrator
//! removes the entries.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::enums::ItemKind;
use crate::error::EngineError;
use swiftly_proto::Id;

/// One entry of the list. A season, series or album stands for everything in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingTitle {
    pub id: Id,
    pub kind: ItemKind,
    pub title: String,
    pub year: Option<i32>,
    /// The series of a season or episode, the album of a track; `None` for what stands alone.
    pub within: Option<String>,
    pub missing_since: i64,
    /// Episodes, tracks, photos and other titles in it that go with it.
    pub parts: u32,
    /// It or something in it was changed by hand (a field, the match, a picture).
    pub edited: bool,
    /// It or something in it has a place in a collection somebody made.
    pub collected: bool,
}

/// One page of the missing titles of a library.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MissingTitles {
    pub total: u32,
    /// Stands for the whole list, not only this page ([`missing_stamp`]).
    pub stamp: String,
    pub titles: Vec<MissingTitle>,
}

/// Another value as soon as one more entry is missing, one is back or one went missing anew.
/// `rows`: every entry a removal would take, in the order of the ids.
pub fn missing_stamp(rows: impl Iterator<Item = (Id, Option<i64>)>) -> String {
    let mut h = DefaultHasher::new();
    for row in rows {
        row.hash(&mut h);
    }
    format!("{:016x}", h.finish())
}

/// The list an administrator confirmed is not the list of now: nothing is removed.
pub fn missing_changed() -> EngineError {
    EngineError::Conflict {
        code: "missing_changed",
        message: "Die Liste hat sich geändert. Es wurde nichts entfernt. Sieh sie dir noch mal an."
            .into(),
    }
}

/// Files may come back at any moment while the library is read: nothing is removed.
pub fn scan_running() -> EngineError {
    EngineError::Conflict {
        code: "scan_running",
        message: "Die Mediathek wird gerade eingelesen. Versuch es danach noch mal.".into(),
    }
}
