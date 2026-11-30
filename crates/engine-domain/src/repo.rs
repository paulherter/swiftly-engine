//! Repository traits. Synchronous; `engine-db` implements them, `engine-testkit` has fakes.
//! Async callers use `spawn_blocking` or the `Db` API (never call from an async task directly).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::enums::Provider;
use crate::error::Result;
use crate::job::{JobKind, JobRow, JobSpec};
use crate::model::{
    Candidate, ChildCounts, Device, DirRow, FileRow, ImageOwner, ImageRow, ItemQuery, ItemRow,
    Library, NewLibrary, NewUser, Page, Policy, ProviderRef, User, UserItemData,
};
use crate::roots::RootChange;
use crate::scan::ScanState;
use crate::upsert::{DirRef, ItemUpsert, Tier1Info};
use swiftly_proto::Id;

pub trait LibraryRepo: Send + Sync {
    /// Checks the roots (`roots::validate_roots`, `EngineError::Invalid{field: "roots"}`).
    fn create(&self, new: NewLibrary) -> Result<Library>;
    /// Replaces the roots by SET comparison; it can not express a rename. The same set in another
    /// order is a no-op (the stored order stays). Roots that are no longer listed get their dirs
    /// marked missing; new roots are added; no dir is ever re-prefixed. To rename a root use
    /// [`LibraryRepo::change_roots`].
    fn update_roots(&self, id: Id, roots: Vec<PathBuf>) -> Result<Library>;
    /// Explicit root change (see [`RootChange`]), all in ONE transaction: renamed roots re-prefix
    /// their `dir.path`s (planned on the old paths, so swaps work; ids stay), removed roots mark
    /// their dirs missing at `now`, added roots add nothing else. Invalid when an `old` is not a
    /// root of the library or is named twice, or when the new roots overlap or two dirs would
    /// end up with the same path; then nothing changes.
    fn change_roots(&self, id: Id, changes: Vec<RootChange>, now: i64) -> Result<Library>;
    fn get(&self, id: Id) -> Result<Library>;
    fn list(&self) -> Result<Vec<Library>>;
    /// Deletes the library with its dirs, files and items. User data stays (it hangs on
    /// `content_key`, not on items).
    fn delete(&self, id: Id) -> Result<()>;
    fn set_state(&self, id: Id, state: &ScanState) -> Result<()>;
    fn set_last_scan(&self, id: Id, at: i64) -> Result<()>;
}

pub trait DirRepo: Send + Sync {
    /// Creates the dir row for `(library, abs_path)` or updates it. Never clashes across
    /// libraries: the same physical path in two libraries is two rows.
    fn upsert(
        &self,
        dir: &DirRef,
        parent_id: Option<Id>,
        fingerprint: i64,
        mtime_ns: i64,
        num_subdirs: u32,
        seen_at: i64,
    ) -> Result<DirRow>;
    fn find(&self, dir: &DirRef) -> Result<Option<DirRow>>;
    fn get(&self, id: Id) -> Result<Option<DirRow>>;
    fn list(&self, library: Id) -> Result<Vec<DirRow>>;
    fn mark_missing(&self, id: Id, at: i64) -> Result<()>;
    fn mark_unreadable(&self, id: Id, at: i64) -> Result<()>;
    /// Deletes the dir row with its files; child dirs lose their `parent_id`. `NotFound` if unknown.
    fn delete(&self, id: Id) -> Result<()>;
}

pub trait FileRepo: Send + Sync {
    fn find_by_dir_name(&self, dir_id: Id, name: &str) -> Result<Option<FileRow>>;
    /// Move detection: rows of THIS library with the same size, mtime and inode that have no
    /// live file, i.e. `missing_since` is set. Never rows of other libraries or live rows.
    fn find_by_inode(
        &self,
        library: Id,
        size: u64,
        mtime_ns: i64,
        inode: u64,
    ) -> Result<Vec<FileRow>>;
    fn get(&self, id: Id) -> Result<Option<FileRow>>;
    fn list_dir(&self, dir_id: Id) -> Result<Vec<FileRow>>;
    fn set_probe(&self, file_id: Id, info: Tier1Info) -> Result<()>;
    /// The stored header data of a file, if any.
    fn media_info(&self, file_id: Id) -> Result<Option<Tier1Info>>;
    fn mark_missing(&self, file_id: Id, at: i64) -> Result<()>;
    fn mark_unreadable(&self, file_id: Id, at: i64) -> Result<()>;
    /// Deletes the file row with its stored header data. `NotFound` if unknown.
    fn delete(&self, file_id: Id) -> Result<()>;
}

pub trait ItemRepo: Send + Sync {
    /// Writes a batch in one transaction and returns the ids in input order. `existing` keeps
    /// its id, otherwise a fresh id is made (never computed from keys). `InBatch` parents must
    /// stand before their children. Files are matched by `(dir, name)` and keep their ids.
    fn upsert_batch(&self, batch: Vec<ItemUpsert>) -> Result<Vec<Id>>;
    /// Resolves unknown ids through `item_redirect`.
    fn by_id(&self, id: Id) -> Result<Option<ItemRow>>;
    fn query(&self, query: &ItemQuery) -> Result<Page<ItemRow>>;
    fn find_by_logical_key(&self, library: Id, key: &str) -> Result<Vec<Candidate>>;
    fn find_by_content_key(&self, key: &str) -> Result<Vec<Id>>;
    /// Changes the key of an item. A series cascades to seasons, episodes and all their
    /// `user_item_data` rows, an album to its tracks, in ONE transaction (prefix replace; on a
    /// clash the newer `last_played_at` wins).
    fn set_content_key(&self, id: Id, new_key: &str) -> Result<()>;
    fn children_counts(&self, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>>;
    /// Merge, split, re-match or Jellyfin import: `old_id` now resolves to `new_id`.
    /// Marks items as missing at `at`; an item that already has a mark keeps the older one. An
    /// upsert of the item clears the mark. Any unknown id is `NotFound` and nothing changes.
    fn mark_missing(&self, ids: &[Id], at: i64) -> Result<()>;
    /// Deletes every item whose `missing_since` is strictly before `at`, with its descendants,
    /// files, header data and provider refs; returns the number of items removed. User data and
    /// `item_redirect` rows stay.
    fn purge_missing_before(&self, at: i64) -> Result<u32>;
    fn add_redirect(&self, old_id: Id, new_id: Id, reason: &str, at: i64) -> Result<()>;
}

pub trait UserRepo: Send + Sync {
    fn create(&self, new: NewUser) -> Result<User>;
    fn get(&self, id: Id) -> Result<Option<User>>;
    fn by_name(&self, name: &str) -> Result<Option<User>>;
    fn list(&self) -> Result<Vec<User>>;
    fn set_policy(&self, id: Id, policy: Policy) -> Result<()>;
    fn set_password_hash(&self, id: Id, hash: Option<String>) -> Result<()>;
    /// Success resets `failed_logins` and sets `last_login_at`; failure counts up.
    fn record_login(&self, id: Id, success: bool, at: i64) -> Result<()>;
    fn set_locked_until(&self, id: Id, until: Option<i64>) -> Result<()>;
}

pub trait DeviceRepo: Send + Sync {
    /// A new login of the same `(user, device_id)` REPLACES the row (token rotation).
    fn replace_on_login(&self, device: Device) -> Result<Device>;
    fn by_token_hash(&self, token_hash: &str) -> Result<Option<Device>>;
    fn touch(&self, id: Id, at: i64, ip: Option<&str>) -> Result<()>;
    /// Devices seen at or after `since` (`/Sessions` shows the last hour).
    fn list_seen_since(&self, since: i64) -> Result<Vec<Device>>;
    fn delete(&self, id: Id) -> Result<()>;
}

pub trait UserItemDataRepo: Send + Sync {
    fn get(&self, user: Id, content_key: &str) -> Result<Option<UserItemData>>;
    fn set(&self, data: UserItemData) -> Result<()>;
    fn get_many(&self, user: Id, content_keys: &[String]) -> Result<Vec<UserItemData>>;
    fn list_for_user(&self, user: Id) -> Result<Vec<UserItemData>>;
}

pub trait JobRepo: Send + Sync {
    /// Idempotent over `(kind, key)`: a `done`/`failed` row is queued again, a `queued`/`running`
    /// row only gets the higher priority.
    fn enqueue(&self, spec: JobSpec, now: i64) -> Result<Id>;
    /// Takes the next due job of the kind and leases it until `now + lease_ms`.
    fn claim(&self, kind: JobKind, now: i64, lease_ms: i64) -> Result<Option<JobRow>>;
    fn heartbeat(&self, id: Id, now: i64, lease_ms: i64) -> Result<()>;
    fn complete(&self, id: Id, now: i64) -> Result<()>;
    /// `attempts >= 5` ends as `failed`, otherwise the job is queued again.
    fn fail(&self, id: Id, error: &str, now: i64) -> Result<()>;
    fn get(&self, id: Id) -> Result<Option<JobRow>>;
    /// Expired leases go back to `queued` (done at start).
    fn requeue_expired(&self, now: i64) -> Result<u32>;
}

pub trait SettingRepo: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<serde_json::Value>>;
    fn set(&self, key: &str, value: serde_json::Value, now: i64) -> Result<()>;
    fn list(&self) -> Result<Vec<(String, serde_json::Value)>>;
}

pub trait ImageRepo: Send + Sync {
    fn set(&self, image: ImageRow) -> Result<()>;
    fn list(&self, owner: ImageOwner, owner_id: Id) -> Result<Vec<ImageRow>>;
    fn delete_for_owner(&self, owner: ImageOwner, owner_id: Id) -> Result<()>;
}

pub trait ProviderRefRepo: Send + Sync {
    fn set(&self, reference: ProviderRef) -> Result<()>;
    fn list(&self, item: Id) -> Result<Vec<ProviderRef>>;
    fn find(&self, provider: Provider, external_id: &str) -> Result<Vec<Id>>;
}
