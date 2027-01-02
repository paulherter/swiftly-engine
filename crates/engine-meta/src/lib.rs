//! Metadata in three tiers (ARCHITECTURE.md 2.4):
//! 1. with a TMDB key (`SWIFTLY_TMDB_KEY`): TMDB;
//! 2. without a key: NFO files and local images next to the media;
//! 3. always: the scanner's frame grabs stay as the fallback image.
//!
//! Security (SECURITY.md 2.7, 2.20): provider hosts are fixed; no URL from an NFO or from media is
//! ever fetched; an NFO is parsed without DTD or entity expansion and with size, depth and count caps;
//! the TMDB key is a `Secret` that never reaches a log.

pub mod absolute;
pub mod acoustid;
pub mod artist_pictures;
pub mod artist_profile;
pub mod backoff;
pub mod covers;
pub mod date;
pub mod discover;
pub mod job;
pub mod listenbrainz;
pub mod local;
pub mod lost;
pub mod matcher;
mod mb_line;
pub mod music_identify;
pub mod musicbrainz;
mod namesakes;
pub mod nfo;
pub mod openlibrary;
pub mod opf;
pub mod sanitize;
pub mod search_rank;
pub mod song_finder;
pub mod song_places;
pub mod songs;
mod stock;
pub mod tmdb;
pub mod trailers;
mod warm;
pub mod wide_pictures;

pub use artist_pictures::ArtistPictures;
pub use artist_profile::ArtistProfileJob;
pub use covers::MusicCovers;
pub use job::{
    BlockingIdentifier, IMAGE_RULE_KEY, IMAGE_RULE_REV, MetaEnv, MetaJob, NoNet, Outcome,
};
pub use listenbrainz::TopArtists;
pub use lost::LostPictures;
pub use mb_line::Urgency;
pub use music_identify::{BlockingMusicIdentifier, MusicIdentity};
pub use musicbrainz::{MbPass, MusicBrainzClient, MusicBrainzJob, MusicSearch, NewReleases};
pub use nfo::{Nfo, NfoError, NfoKind};
pub use song_finder::PlaylistSongs;
pub use songs::Songs;
pub use tmdb::{ImageKind, TmdbClient, TmdbError, is_v4_token};
pub use warm::ArtistWarmer;
pub use wide_pictures::WidePictures;

/// The environment variable that holds the TMDB key.
pub const TMDB_KEY_ENV: &str = "SWIFTLY_TMDB_KEY";

/// Reads the key from the environment. An empty value counts as no key.
pub fn tmdb_key_from_env() -> Option<swiftly_net::redact::Secret> {
    std::env::var(TMDB_KEY_ENV)
        .ok()
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty())
        .map(swiftly_net::redact::Secret::new)
}

#[cfg(test)]
mod tests;
