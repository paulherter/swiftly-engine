//! Move from Seerr (Jellyseerr, Overseerr) to Swiftly Wish: users' request rights and quotas, all
//! requests, Radarr/Sonarr connections, blocklist, issues with comments and the server defaults,
//! read through Seerr's HTTP API with an administrator API key. A dry run plans and counts; the
//! real run writes in ONE transaction. Idempotent: every imported row has an id derived from its
//! Seerr id, so a second run finds everything again and changes nothing.

mod client;
mod read;
mod run;

pub use read::SeerrData;
pub use run::{Problem, SeerrReport, SeerrRequest, UnmatchedUser, run_seerr};
