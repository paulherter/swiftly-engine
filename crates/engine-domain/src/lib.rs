//! Domain types, repository traits and ports of the Swiftly Engine.
//!
//! **Frozen in M0** (ARCHITECTURE.md 7.1, "Vertrag engine-domain"): later changes are additive
//! and go through the orchestrator. No I/O, no HTTP, no database, no async runtime: this crate
//! depends on `swiftly-proto`, `serde`, `serde_json` and `thiserror` only (a test enforces it).
//!
//! The repository traits are synchronous. `engine-db` implements them over its writer thread and
//! reader pool; async handlers call them only through `spawn_blocking` or the `Db` API.
//! Times are Unix milliseconds UTC (`i64`), except `mtime_ns`.
//!
//! # Vertragsergänzung M0 (Review)
//!
//! Additive changes after the M0 review (nothing renamed or removed):
//!
//! - `Candidate::has_live_file` now counts the files of all descendants, so series, seasons and
//!   albums are no longer always "dead" (same name, same field).
//! - `FileUpsert::existing_file: Option<Id>`: a moved or renamed file keeps its `file.id`.
//! - `ItemRepo::mark_missing(ids, at)` and `ItemRepo::purge_missing_before(at)`.
//! - `FileRepo::delete(file_id)` and `DirRepo::delete(id)`.
//! - `LibraryRepo::change_roots(id, Vec<RootChange>, now)` and the type `RootChange`;
//!   `update_roots` now compares sets (reorder = no-op, removal marks dirs missing, never
//!   re-prefixes).
//! - `ItemQuery::search` documents the rule: under 3 characters a prefix of `sort_title`,
//!   otherwise a substring of `title` / `original_title`.
//!
//! # Vertragsergänzung M0b
//!
//! Additive, for delta sync (module `sync`): `ItemRow::rev`, `Library::rev`,
//! `Policy::parental_rating`, `Policy::admin`, `Policy::can_see`, `rating_age`, `SyncPos`,
//! `SyncBatch`, `SyncChange`, trait `SyncRepo` and `EngineError::CursorExpired`.
//!
//! # Vertragsergänzung M3
//!
//! Additive: module `meta` with `MetaRepo`, `MetaPatch`, `PersonCredit`, `PersonView`, `CollectionRef`.
//! Implemented by `engine-db::Store`; the testkit fakes do not implement it.
//!
//! # Vertragsergänzung M0c
//!
//! Additive: `Visibility`, `ItemQuery::visibility` (default = all), `Policy::visibility()`,
//! `ApiKey`, trait `ApiKeyRepo`, `DeviceRepo::delete_for_user`.

pub mod acoustid;
mod activity;
pub mod artist_profile;
pub mod book;
pub mod delete_asks;
pub mod enums;
pub mod error;
pub mod event;
pub mod follow;
pub mod in_use;
mod invite;
pub mod issues;
pub mod job;
pub mod loudness;
pub mod meta;
pub mod missing;
pub mod model;
pub mod music_affinity;
pub mod namesakes;
pub mod notice;
mod notify;
mod optimized;
pub mod outside_match;
mod playlist;
pub mod playlist_import;
pub mod ports;
mod poster_wishes;
pub mod repo;
pub mod roots;
pub mod scan;
mod scrobble;
pub mod search_text;
mod segment;
pub mod soundprint;
pub mod sync;
pub mod upsert;
mod wait;
mod watch_sync;

pub use book::BookMeta;
pub use enums::{
    Confidence, ExtraType, FileKind, ItemKind, Locality, Provider, extra_logical_key, extra_type_of,
};
pub use error::{EngineError, Result};
pub use event::{Event, PlayFacts};
pub use job::{JobKind, JobRow, JobSpec, JobState};
pub use meta::{
    CollectionRef, FILE_TAG, FirstRead, Identifier, MetaPatch, MetaRepo, MusicEditStep,
    MusicFieldEdit, NetTrailer, PersonCredit, PersonRow, PersonView, RemoteHit, RemoteImage,
    SeriesStatus, Unread, canonical_genres, genre_spellings, meta_state_key, patch_fields,
};
pub use missing::{MissingTitle, MissingTitles};
pub use model::{
    AccessSchedule, ApiKey, BOOTSTRAP_PASSWORD_USER, Candidate, ChildCounts, Device, DirRow,
    Distinct, FileRow, ImageOwner, ImageRow, ItemFilter, ItemQuery, ItemRow, LIKED_RATING, Library,
    LibraryKind, LibraryOptions, NewLibrary, NewUser, Page, PlayEvent, Policy, ProviderRef,
    Resolution, ScheduleDay, SizeCounts, SortField, SortOrder, SyncPlayAccess, UnratedItem, User,
    UserItemData, Visibility, WATCHED_AGAIN_MS, fold_name, shuffle_key, start_config,
};
pub use ports::{EventSink, HeaderProbe, JobSink, ProbeBudget, ProbeError};
pub use poster_wishes::PosterWishes;
pub use repo::{
    ApiKeyRepo, CueSlice, CueTrack, DeviceRepo, DirRepo, FileRepo, ImageRepo, ItemRepo, JobRepo,
    Known, LibraryRepo, PlayEventRepo, ProviderRefRepo, READ_BY_OLDER_RULES, SettingRepo,
    TreePlaylist, TreePlaylistRow, UserItemDataRepo, UserRepo,
};
pub mod music_requests;
pub mod requests;
pub use roots::RootChange;
pub use scan::{ScanState, ScanStats, UnreadClass, UnreadReason, unread_summary};
pub use swiftly_proto::Id;
pub use sync::{
    NFO_UNREAD, PLUGIN_MARK, RATING_UNREAD, SyncBatch, SyncChange, SyncPos, SyncRepo,
    inherited_rating, rating_age,
};
pub use upsert::{
    DirRef, FileUpsert, Gain, ItemUpsert, MusicTags, Numbers, ParentRef, PhotoExif, StreamKind,
    StreamRow, Tier1Info,
};

pub use activity::{
    ACTIVITY_KEEP_MS, ACTIVITY_NAME_MAX, ACTIVITY_OVERVIEW_MAX, ActivityEntry, ActivityQuery,
    ActivityRepo,
};
pub use invite::{INVITE_TTL_MS, Invite, InviteRepo};
pub use notify::{NotifyEvent, NotifyKind, NotifyRepo, NotifyTarget};
pub use optimized::{OptimizedRepo, OptimizedState, OptimizedVersion, SameCut};
pub use playlist::{NewEntry, Playlist, PlaylistEntry, PlaylistMedia, PlaylistRepo};
pub use scrobble::{
    PlayNote, PlayPhase, PlaySink, SCROBBLE_WAIT_MAX_MS, ScrobbleAccount, ScrobbleJob,
    ScrobbleRepo, ScrobbleService,
};
pub use segment::{MediaSegment, SegmentKind, SegmentRepo, SegmentSource};
pub use wait::still_waits;
pub use watch_sync::{
    ShelfTitle, WatchLink, WatchLinkState, WatchRef, WatchShelf, WatchSyncRepo, watch_key_of,
    watch_keys,
};
