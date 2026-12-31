//! Where TMDB search and discover come from. The server implements it over `engine-meta`'s
//! client; tests use a fake.

use std::future::Future;
use std::pin::Pin;

use engine_domain::requests::{DiscoverCard, RequestKind, TitleDetail};
use serde_json::Value;

pub type DFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// Which picture a page wants; each kind has one fixed size, so nobody can ask for the original.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PictureSize {
    /// The cover on a tile.
    #[default]
    Poster,
    /// The wide picture on top of a title's page.
    Wide,
    /// The round photo of a person.
    Person,
    /// The picture of an episode.
    Still,
    /// The square sign of a streaming service.
    Logo,
}

pub trait DiscoverSource: Send + Sync {
    fn search(&self, query: &str, page: u32) -> DFut<'_, Vec<DiscoverCard>>;
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>>;
    fn popular(&self, kind: RequestKind) -> DFut<'_, Vec<DiscoverCard>>;
    fn upcoming(&self, kind: RequestKind) -> DFut<'_, Vec<DiscoverCard>>;
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail>;
    /// The language the next answers come in, as the settings say right now. It is part of every
    /// cache key: after the server's language changed nobody gets answers in the old one.
    fn language(&self) -> String {
        String::new()
    }
    /// The country (`DE`) whose streaming services count. Empty: not known, then there are none.
    fn region(&self) -> String {
        String::new()
    }
    /// One poster (`path` like `/abc.jpg`, already checked) at a fixed small size, for clients that
    /// may not load pictures from third-party hosts. Sources without it answer with an error.
    fn poster(&self, _path: &str) -> DFut<'_, Vec<u8>> {
        Box::pin(async { Err("not supported".to_owned()) })
    }
    /// Like [`DiscoverSource::poster`], in the size of `size`.
    fn picture(&self, path: &str, _size: PictureSize) -> DFut<'_, Vec<u8>> {
        self.poster(path)
    }
    /// One TMDB v3 GET (`path` below `/3/`, already checked by the caller) as raw JSON, for the
    /// Seerr-compatible routes. Sources without it answer with an error.
    fn raw(&self, _path: &str, _query: &[(String, String)]) -> DFut<'_, Value> {
        Box::pin(async { Err("not supported".to_owned()) })
    }
}
