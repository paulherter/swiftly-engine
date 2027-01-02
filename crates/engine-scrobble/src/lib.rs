//! Scrobbling (D14). Every report of a music track, from the Jellyfin API and the Swiftly API
//! alike, reaches [`Scrobbler`] through the core's play sink. A tracker turns the reports into
//! "now playing" (on start) and one scrobble per play (after half the track or 4 minutes, and
//! never for a track under 30 s: the Last.fm rule). A scrobble is written to a durable queue per
//! linked service and sent from there with retry and backoff, so a dead service costs nothing and
//! playback never waits. The secrets (a ListenBrainz token, a Last.fm session key) are sealed.
//! Nothing here talks to a server of Swiftly: the addresses are the services' own, or the ones
//! an admin sets (a self-hosted ListenBrainz).

mod lastfm;
mod listen;
mod listenbrainz;
mod outcome;
mod service;
pub mod simkl;
mod tracker;

pub use listen::{Listen, TrackLookup, TrackMeta};
pub use outcome::Outcome;
pub use service::{
    AccountView, AdminConfig, AdminPatch, OnRefused, ScrobbleConfig, Scrobbler, md5_hex,
    percent_encode,
};
pub use tracker::{MAX_NEEDED_MS, MIN_TRACK_MS, needed_ms};

/// An in-memory repo (tests, and the API tests of other crates).
pub mod memory;

/// A scripted local server for tests.
#[cfg(feature = "testing")]
pub mod mock;
