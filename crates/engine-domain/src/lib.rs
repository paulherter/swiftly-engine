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

pub mod enums;
pub mod error;
pub mod event;
pub mod job;
pub mod model;
pub mod ports;
pub mod repo;
pub mod roots;
pub mod scan;
pub mod upsert;

pub use enums::{Confidence, FileKind, ItemKind, Locality, Provider};
pub use error::{EngineError, Result};
pub use event::Event;
pub use job::{JobKind, JobRow, JobSpec, JobState};
pub use model::{
    Candidate, ChildCounts, Device, DirRow, FileRow, ImageOwner, ImageRow, ItemQuery, ItemRow,
    Library, LibraryKind, NewLibrary, NewUser, Page, Policy, ProviderRef, SortField, SortOrder,
    User, UserItemData,
};
pub use ports::{EventSink, HeaderProbe, JobSink, ProbeBudget, ProbeError};
pub use repo::{
    DeviceRepo, DirRepo, FileRepo, ImageRepo, ItemRepo, JobRepo, LibraryRepo, ProviderRefRepo,
    SettingRepo, UserItemDataRepo, UserRepo,
};
pub use roots::RootChange;
pub use scan::{ScanState, ScanStats};
pub use swiftly_proto::Id;
pub use upsert::{
    DirRef, FileUpsert, ItemUpsert, Numbers, ParentRef, StreamKind, StreamRow, Tier1Info,
};
