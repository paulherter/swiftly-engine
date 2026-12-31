//! Live TV (LIVE-1): M3U and XMLTV parsing, incremental ingest, the address rules for tuner and
//! stream URLs. Pure where it can be: the parsers and the diff take text and return rows; the
//! store is a trait (`engine-db` implements it); `refresh` ties fetch, parse, diff and write.
//! Logic follows what Jellyfin's M3U tuner and XMLTV provider do, written from scratch.

pub mod feed;
pub mod guard;
pub mod hdhomerun;
pub mod health;
pub mod hub;
pub mod ingest;
pub mod lineup;
pub mod logo;
pub mod m3u;
pub mod preset;
pub mod refresh;
pub mod store;
pub mod time;
pub mod tsinfo;
pub mod xmltv;

pub use ingest::{ChannelRow, ProgramRow, ProgramTime};
pub use store::{Channel, GuideSource, Health, LiveTvStore, Tuner};
