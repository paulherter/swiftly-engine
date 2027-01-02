//! What a person watched, kept equal with a service outside (Simkl), for films and episodes.
//!
//! The rules: a title is marked here or sent there once. What both sides are known to hold is
//! remembered as a [`WatchRef`], so nothing goes back and forth, and neither side ever unmarks
//! something because the other does not know it.

use crate::{Id, Provider, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchLinkState {
    /// Linked; the numbers of the first sync wait for the person's yes. Nothing was changed.
    Preview,
    On,
    Paused,
    /// The service does not accept the link any more: the person links again.
    Refused,
}

impl WatchLinkState {
    pub fn as_str(self) -> &'static str {
        match self {
            WatchLinkState::Preview => "preview",
            WatchLinkState::On => "on",
            WatchLinkState::Paused => "paused",
            WatchLinkState::Refused => "refused",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Preview, Self::On, Self::Paused, Self::Refused]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchLink {
    pub user_id: Id,
    pub service: String,
    /// Both tokens, sealed with the master key.
    pub secret_sealed: Vec<u8>,
    /// When the access token ends (Unix ms).
    pub expires_at: i64,
    pub username: Option<String>,
    pub state: WatchLinkState,
    /// The service's timestamps before the last complete pull; `None`: never pulled.
    pub snapshot: Option<String>,
    pub linked_at: i64,
    pub last_ok_at: Option<i64>,
    pub last_error: Option<String>,
}

/// One film or episode that is watched at the service or was sent there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRef {
    /// `m:tmdb:603`, `e:tmdb:1399:1:2` (series, season, episode).
    pub key: String,
    /// When it was watched there (Unix ms); `None`: nobody knows.
    pub at: Option<i64>,
    /// Watched there and not settled here yet (not in the library, or not looked at).
    pub waiting: bool,
}

pub trait WatchSyncRepo: Send + Sync {
    fn watch_link(&self, user: Id, service: &str) -> Result<Option<WatchLink>>;
    fn watch_links(&self, service: &str) -> Result<Vec<WatchLink>>;
    fn put_watch_link(&self, link: &WatchLink) -> Result<()>;
    /// Removes the link and everything remembered for it; what is marked watched stays.
    fn delete_watch_link(&self, user: Id, service: &str) -> Result<()>;
    fn watch_refs(&self, user: Id, service: &str) -> Result<Vec<WatchRef>>;
    /// Inserts or replaces.
    fn put_watch_refs(&self, user: Id, service: &str, refs: Vec<WatchRef>) -> Result<()>;
}

/// A film or episode of the library as the outside names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfTitle {
    pub item: Id,
    /// See [`WatchRef::key`], the surest first. A film has one per id; an episode has one only,
    /// since each catalog counts seasons its own way.
    pub keys: Vec<String>,
    /// TMDB, IMDb and TVDB ids of the film, or of the series of an episode.
    pub ids: Vec<(Provider, String)>,
    /// Season, first and last episode of the file; `None`: a film.
    pub episode: Option<(u32, u32, u32)>,
    pub played: bool,
    /// Begun and not finished.
    pub begun: bool,
    pub last_played_at: Option<i64>,
}

/// The library and the watched marks of one person.
pub trait WatchShelf: Send + Sync {
    /// What the person has watched and what changed since `since` (Unix ms), with an id the
    /// outside knows.
    fn watched(&self, user: Id, since: i64) -> Result<Vec<ShelfTitle>>;
    /// The titles of these keys that the person may see.
    fn find(&self, user: Id, keys: &[String]) -> Result<Vec<ShelfTitle>>;
    /// Marks titles watched with the time they were watched. Never unmarks.
    fn mark(&self, user: Id, titles: &[(Id, Option<i64>)]) -> Result<()>;
}

/// The keys of a film or episode of the library (see [`ShelfTitle::keys`]). Empty: no id.
pub fn watch_keys(ids: &[(Provider, String)], episode: Option<(u32, u32)>) -> Vec<String> {
    let all = [Provider::Tmdb, Provider::Tvdb, Provider::Imdb]
        .into_iter()
        .filter_map(|p| {
            let (_, id) = ids.iter().find(|(q, id)| *q == p && !id.is_empty())?;
            Some(watch_key_of(p, id, episode))
        });
    all.take(if episode.is_some() { 1 } else { 3 }).collect()
}

pub fn watch_key_of(p: Provider, id: &str, episode: Option<(u32, u32)>) -> String {
    match episode {
        None => format!("m:{}:{id}", p.as_str()),
        Some((s, e)) => format!("e:{}:{id}:{s}:{e}", p.as_str()),
    }
}
