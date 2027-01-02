//! Somebody asks an administrator to delete a title of the library. One entry per title while it is open, with everybody who asked.
//! Nothing here deletes a file: `engine_requests` does, and only for administrators.

use serde::Serialize;

use std::path::PathBuf;
use std::str::FromStr;

use crate::requests::RequestKind;
use crate::{Id, Result};

/// Longest reason of a person, and longest answer.
pub const MAX_REASON: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteAskState {
    Open,
    /// An administrator said yes, and what was asked for is gone.
    Deleted,
    Declined,
    /// Everybody who asked took it back.
    Withdrawn,
}

impl DeleteAskState {
    pub const ALL: [DeleteAskState; 4] = [
        DeleteAskState::Open,
        DeleteAskState::Deleted,
        DeleteAskState::Declined,
        DeleteAskState::Withdrawn,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            DeleteAskState::Open => "open",
            DeleteAskState::Deleted => "deleted",
            DeleteAskState::Declined => "declined",
            DeleteAskState::Withdrawn => "withdrawn",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// What is to be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteKind {
    Movie,
    Tv,
    Artist,
    Album,
    Track,
}

impl DeleteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DeleteKind::Movie => "movie",
            DeleteKind::Tv => "tv",
            DeleteKind::Artist => "artist",
            DeleteKind::Album => "album",
            DeleteKind::Track => "track",
        }
    }

    /// A film or a series; `None`: music.
    pub fn video(self) -> Option<RequestKind> {
        match self {
            DeleteKind::Movie => Some(RequestKind::Movie),
            DeleteKind::Tv => Some(RequestKind::Tv),
            _ => None,
        }
    }

    pub fn is_music(self) -> bool {
        self.video().is_none()
    }
}

impl From<RequestKind> for DeleteKind {
    fn from(k: RequestKind) -> Self {
        match k {
            RequestKind::Movie => DeleteKind::Movie,
            RequestKind::Tv => DeleteKind::Tv,
        }
    }
}

impl FromStr for DeleteKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        [
            DeleteKind::Movie,
            DeleteKind::Tv,
            DeleteKind::Artist,
            DeleteKind::Album,
            DeleteKind::Track,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
        .ok_or_else(|| format!("unknown kind {s:?}"))
    }
}

/// An artist, an album or a song of the library with its live files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicTitle {
    pub id: Id,
    pub kind: DeleteKind,
    pub title: String,
    /// Whose it is; not of an artist.
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub files: Vec<MusicTitleFile>,
    /// There are more files of it, which the one who looks may not see. They stay.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicTitleFile {
    pub file: Id,
    pub path: PathBuf,
    pub size: u64,
    /// The MusicBrainz release group of its album.
    pub group: Option<String>,
    /// Songs that are not meant are in it, too.
    pub shared: bool,
    /// The folders of its library.
    pub roots: Vec<std::path::PathBuf>,
    /// Every song in it with its album and artist: who may not see one of them may not see the file.
    pub items: Vec<Id>,
}

/// One person who asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteAsker {
    pub user_id: Id,
    /// The copy they asked at: the title can be in several libraries, and not everybody may open each.
    pub item_id: Id,
    /// The seasons they want gone; empty: the whole title.
    pub seasons: Vec<u32>,
    pub reason: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteAsk {
    pub id: Id,
    /// The film, series, artist, album or song of the library.
    pub item_id: Id,
    pub kind: DeleteKind,
    /// Whose album or song it is.
    pub artist: Option<String>,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub state: DeleteAskState,
    /// Why it was declined.
    pub answer: Option<String>,
    pub decided_by: Option<Id>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Who asked, the first one first.
    pub people: Vec<DeleteAsker>,
}

impl DeleteAsk {
    /// The seasons everybody together wants gone; empty: the whole title.
    pub fn seasons(&self) -> Vec<u32> {
        if self.people.iter().any(|p| p.seasons.is_empty()) {
            return Vec::new();
        }
        let all = self.people.iter().flat_map(|p| p.seasons.iter().copied());
        all.collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    pub fn asked_by(&self, user: Id) -> Option<&DeleteAsker> {
        self.people.iter().find(|p| p.user_id == user)
    }
}

/// What an administrator or a manager decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteDecision {
    pub state: DeleteAskState,
    pub answer: Option<String>,
    pub by: Id,
    pub at: i64,
}

pub trait DeleteAskRepo: Send + Sync {
    /// `new` carries the one person who asks. An open entry of the same title (one of the items `same`) takes the person in, or
    /// what they want and why anew if they are in it already. The answer is the entry, and whether it is a new one. One transaction.
    fn ask(&self, new: &DeleteAsk, same: &[Id]) -> Result<(DeleteAsk, bool)>;
    /// `NotFound` when the id is unknown.
    fn get(&self, id: Id) -> Result<DeleteAsk>;
    /// Newest first; `user`: only what this person asked for.
    fn list(&self, state: Option<DeleteAskState>, user: Option<Id>) -> Result<Vec<DeleteAsk>>;
    /// The newest entry of the title (one of `items`) this person asked in.
    fn of_title(&self, items: &[Id], user: Id) -> Result<Option<DeleteAsk>>;
    /// The open entry of the title (one of `items`), whoever asked.
    fn open_of(&self, items: &[Id]) -> Result<Option<DeleteAsk>>;
    /// Decides an open entry. `false`: it is not open any more, nothing was written.
    fn decide(&self, id: Id, d: &DeleteDecision) -> Result<bool>;
    /// The person takes their wish back; the last one ends the entry. `false`: it is not open any more, or they are not in it.
    fn withdraw(&self, id: Id, user: Id, at: i64) -> Result<bool>;
}
