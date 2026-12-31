//! The repository implementations, as functions over a connection or a write transaction.
//! `Store` (store.rs) wires them to the `engine-domain` traits.

pub mod acoustid;
pub mod activity;
pub mod apikey;
pub mod cleanup;
pub mod device;
pub mod dir;
pub mod file;
pub mod follow;
pub mod heal;
pub mod image;
pub mod invite;
pub mod issues;
pub mod item;
pub mod job;
pub mod library;
pub mod livetv;
pub mod loudness;
pub mod meta;
pub mod misc;
pub mod missing;
pub mod music_affinity;
pub mod music_requests;
pub mod notice;
pub mod notify;
pub mod optimized;
pub mod playevent;
pub mod playlist;
pub mod requests;
pub mod scrobble;
pub mod segment;
pub mod title_delete;
pub mod user;
pub mod userdata;
pub mod versions;
