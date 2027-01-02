//! Playlists (PL-1). They are stored apart from scan data: an entry names an item by id and by
//! content key, so a rescan or a moved file never removes a playlist or an entry.

use crate::{Id, Result};

/// What a playlist holds. Clients that create one say it (Finamp: `Audio`); otherwise the first item decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistMedia {
    Audio,
    Video,
}

impl PlaylistMedia {
    pub fn as_str(self) -> &'static str {
        match self {
            PlaylistMedia::Audio => "Audio",
            PlaylistMedia::Video => "Video",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "audio" => Some(PlaylistMedia::Audio),
            "video" => Some(PlaylistMedia::Video),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub id: Id,
    pub owner: Id,
    pub name: String,
    pub media: PlaylistMedia,
    pub created_at: i64,
    pub updated_at: i64,
    /// All entries, also those whose item is hidden or gone for now.
    pub entry_count: u32,
    /// The list fills itself by this rule (JSON, read by the engine) and has no entries of its own.
    pub rule: Option<String>,
}

/// One place in a playlist. `item` is the item it points at TODAY (`None` = the item is gone or
/// missing right now; the entry stays and comes back when the item does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistEntry {
    pub id: Id,
    pub pos: u32,
    pub item: Option<Id>,
}

/// An item to put in a playlist: its id and the content key that finds it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub item: Id,
    pub content_key: String,
}

pub trait PlaylistRepo: Send + Sync {
    /// Creates the playlist with its first entries in one step.
    fn create_playlist(&self, p: Playlist, entries: Vec<NewEntry>) -> Result<()>;
    fn playlist(&self, id: Id) -> Result<Option<Playlist>>;
    /// The playlists of one person, A to Z.
    fn playlists_of(&self, owner: Id) -> Result<Vec<Playlist>>;
    fn rename_playlist(&self, id: Id, name: &str, now: i64) -> Result<()>;
    /// Removes the playlist with all its entries. False when it did not exist.
    fn delete_playlist(&self, id: Id) -> Result<bool>;
    /// Adds at `position` (`None` or past the end = the end; 0 or less = the front); returns the new entry ids in order.
    fn add_entries(
        &self,
        id: Id,
        entries: Vec<NewEntry>,
        position: Option<i64>,
        now: i64,
    ) -> Result<Vec<Id>>;
    /// Entries in order, each with the item it resolves to now (id, a redirect, or the content key).
    fn entries(&self, id: Id) -> Result<Vec<PlaylistEntry>>;
    /// Moves one entry so it ends at `new_pos` (clamped). False when the entry is not in the playlist.
    fn move_entry(&self, id: Id, entry: Id, new_pos: i64, now: i64) -> Result<bool>;
    /// Removes the named entries and closes the gaps; returns how many went.
    fn remove_entries(&self, id: Id, entries: &[Id], now: i64) -> Result<u32>;
}
