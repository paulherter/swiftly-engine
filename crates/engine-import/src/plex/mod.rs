//! Moves from Plex Media Server. Two readers fill the same [`crate::SrcDb`]:
//! - [`PlexDbReader`] reads a COPY of `com.plexapp.plugins.library.db` (all accounts at once, passwords never exist there);
//! - [`PlexReader`] reads a running server over its HTTP API with an admin token (the token's own state, plus home users
//!   when the admin allows a plex.tv call to fetch their tokens).
//!
//! Plex ids are numbers (`ratingKey` = `metadata_items.id`), so both readers give the same engine-side [`Id`] for the same item.
//! Plex keeps no favourites; an optional switch turns a 5-star rating into one (off by default).

mod api;
mod client;
mod db;

use engine_domain::Provider;
use swiftly_proto::Id;

pub use api::{PlexProbe, PlexReader, PlexTv, probe as probe_plex_server};
pub use db::PlexDbReader;

/// Counts for the setup wizard from a copy of the Plex database: `(accounts, titles)`; `Err` for a layout the import does not know.
pub fn probe_plex_db(path: &std::path::Path) -> engine_domain::Result<(u32, u32)> {
    db::probe(path)
}

/// Plex's numeric id as an engine [`Id`], stable per `(kind, n)`.
pub(crate) fn id_of(kind: &str, n: i64) -> Id {
    let h = blake3::hash(format!("plex-{kind}:{n}").as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.as_bytes()[..16]);
    Id::from_bytes(b)
}

/// A 5-star rating is 10 of 10 in Plex; 9 and up counts when the admin turns favourites-from-ratings on.
pub(crate) const FAVOURITE_FROM: f64 = 9.0;

/// External id out of a Plex guid text: new agent (`imdb://tt1`, `tmdb://2`, `tvdb://3`) or legacy
/// (`com.plexapp.agents.themoviedb://2?lang=en`, `com.plexapp.agents.thetvdb://3?lang=en`).
/// Legacy episode guids (`thetvdb://3/1/2`) name the series, not the episode, so only the first part is kept.
pub(crate) fn provider_of(guid: &str) -> Option<(Provider, String)> {
    let g = guid.trim();
    let g = g.strip_prefix("com.plexapp.agents.").unwrap_or(g);
    let (scheme, rest) = g.split_once("://")?;
    let p = match scheme {
        "imdb" => Provider::Imdb,
        "tmdb" | "themoviedb" => Provider::Tmdb,
        "tvdb" | "thetvdb" => Provider::Tvdb,
        _ => return None,
    };
    let v = rest.split(['?', '/']).next()?.trim();
    (!v.is_empty()).then(|| (p, v.to_owned()))
}

/// Type number -> name for the "skipped" list.
pub(crate) fn type_name(t: i64) -> String {
    match t {
        5 => "show extra".into(),
        8 => "artist".into(),
        9 => "album".into(),
        10 => "track".into(),
        12 => "extra".into(),
        13 => "photo".into(),
        n => format!("type {n}"),
    }
}

/// A Plex library section by its `section_type` (1 movies, 2 shows, 8 music, 13 photos). Its
/// language is a tag like `de-DE`; `xn` means none.
pub(crate) fn library(
    id: swiftly_proto::Id,
    name: &str,
    section_type: i64,
    language: Option<&str>,
    roots: Vec<String>,
) -> Option<crate::source::SrcLibrary> {
    use engine_domain::LibraryKind as K;
    let kind = match section_type {
        1 => K::Movies,
        2 => K::Shows,
        8 => K::Music,
        13 => K::Photos,
        _ => return None,
    };
    let mut parts = language
        .unwrap_or_default()
        .split(['-', '_'])
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty());
    let language = parts.next().filter(|l| l.len() == 2 && l != "xn");
    let country = parts.next().filter(|c| c.len() == 2 && language.is_some());
    Some(crate::source::SrcLibrary {
        id,
        name: name.to_owned(),
        kind,
        roots,
        language,
        country,
        enabled: true,
        options: Default::default(),
        settings_known: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guids_new_and_legacy() {
        assert_eq!(
            provider_of("imdb://tt0111161"),
            Some((Provider::Imdb, "tt0111161".into()))
        );
        assert_eq!(
            provider_of("tmdb://278"),
            Some((Provider::Tmdb, "278".into()))
        );
        assert_eq!(
            provider_of("com.plexapp.agents.themoviedb://278?lang=en"),
            Some((Provider::Tmdb, "278".into()))
        );
        assert_eq!(
            provider_of("com.plexapp.agents.thetvdb://81189/1/2?lang=en"),
            Some((Provider::Tvdb, "81189".into()))
        );
        assert_eq!(provider_of("plex://movie/5d776b59ad5437001f79c6f8"), None);
        assert_eq!(provider_of("local://12"), None);
        assert_eq!(provider_of("com.plexapp.agents.none://x"), None);
    }

    #[test]
    fn ids_are_stable_and_kinds_do_not_collide() {
        assert_eq!(id_of("item", 7), id_of("item", 7));
        assert_ne!(id_of("item", 7), id_of("user", 7));
        assert_ne!(id_of("item", 7), id_of("item", 8));
    }
}
