//! OpenSubtitles as a built-in subtitle source (SUBS-1), no plugin: search by file hash, IMDb or
//! TMDB id and language, download, and save the file so it shows up as an external subtitle
//! stream. Off until an administrator enters an API key; the key and the login are sealed at rest
//! and only ever shown masked. All HTTP goes through the address guard of `engine_requests::net`.

mod api;
mod hash;
pub mod lang;
mod service;

pub use api::{Api, Creds, DEFAULT_BASE, Downloaded, Found, Query, QuotaInfo, Timing};
pub use hash::moviehash;
pub use service::{ConfigPatch, Hit, Saved, Status, SubId, Subtitles, SubtitlesConfig};

/// A fake OpenSubtitles server for tests.
#[cfg(feature = "testing")]
pub mod fake;
