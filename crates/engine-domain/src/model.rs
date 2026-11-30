//! Read models, library/user/device rows and the query types of the repositories.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::enums::{Confidence, FileKind, ItemKind, Provider};
use crate::scan::ScanState;
use crate::upsert::Numbers;
use swiftly_proto::Id;

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Total matching rows, when the caller asked for it.
    pub total: Option<u64>,
    pub start: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortField {
    SortName,
    DateCreated,
    PremiereDate,
    CommunityRating,
    Runtime,
    PlayCount,
    DatePlayed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortOrder {
    Ascending,
    Descending,
}

/// A listing query (`GET /Items` and the web UI's lists). The SQL lives in `engine-db::query`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemQuery {
    pub library: Option<Id>,
    pub parent: Option<Id>,
    pub kinds: Vec<ItemKind>,
    /// With `parent`: all descendants instead of the direct children.
    pub recursive: bool,
    pub ids: Vec<Id>,
    /// Search-as-you-type, case-insensitive (ARCHITECTURE.md 2.2): fewer than 3 characters
    /// match as a PREFIX of `sort_title`; 3 or more match as a substring of `title` or
    /// `original_title`.
    pub search: Option<String>,
    pub genres: Vec<String>,
    pub years: Vec<i32>,
    pub is_played: Option<bool>,
    pub is_favorite: Option<bool>,
    pub is_resumable: Option<bool>,
    pub sort: Vec<(SortField, SortOrder)>,
    pub start: u32,
    /// At most 1000.
    pub limit: u32,
    /// Whose user data the played/favorite/resumable filters read.
    pub user: Option<Id>,
}

impl ItemQuery {
    pub const MAX_LIMIT: u32 = 1000;
}

impl Default for ItemQuery {
    fn default() -> Self {
        ItemQuery {
            library: None,
            parent: None,
            kinds: Vec::new(),
            recursive: false,
            ids: Vec::new(),
            search: None,
            genres: Vec::new(),
            years: Vec::new(),
            is_played: None,
            is_favorite: None,
            is_resumable: None,
            sort: Vec::new(),
            start: 0,
            limit: 100,
            user: None,
        }
    }
}

/// A stored directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirRow {
    pub id: Id,
    pub library: Id,
    /// Absolute path.
    pub path: PathBuf,
    pub parent_id: Option<Id>,
    pub fingerprint: i64,
    pub mtime_ns: i64,
    pub num_subdirs: u32,
    pub seen_at: i64,
    pub missing_since: Option<i64>,
    pub unreadable_since: Option<i64>,
}

/// A stored file. Full path = dir path + `/` + `name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub id: Id,
    pub dir_id: Id,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub kind: FileKind,
    /// The only file-to-item link.
    pub item_id: Option<Id>,
    pub part_no: Option<u32>,
    pub version_label: Option<String>,
    pub probe_tier: u8,
    pub missing_since: Option<i64>,
    pub unreadable_since: Option<i64>,
    pub inode: Option<u64>,
}

/// A stored item with its files.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    pub id: Id,
    pub library_id: Id,
    pub kind: ItemKind,
    pub parent_id: Option<Id>,
    pub logical_key: String,
    pub content_key: String,
    pub title: String,
    pub original_title: Option<String>,
    pub sort_title: String,
    pub year: Option<i32>,
    pub premiere_at: Option<i64>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime_ms: Option<i64>,
    pub official_rating: Option<String>,
    pub community_rating: Option<f64>,
    pub critic_rating: Option<i32>,
    pub confidence: Confidence,
    pub locked_fields: Vec<String>,
    pub numbers: Option<Numbers>,
    pub provider_ids: Vec<(Provider, String)>,
    pub added_at: i64,
    pub modified_at: i64,
    pub metadata_at: Option<i64>,
    pub missing_since: Option<i64>,
    pub files: Vec<FileRow>,
}

/// A rescan candidate for the logical-key step of the matching rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub id: Id,
    /// At least one file of the item OR of any of its descendants (series -> seasons -> episodes,
    /// album -> tracks) is not marked missing. The name is kept for compatibility.
    pub has_live_file: bool,
}

/// Counters of a container item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildCounts {
    pub children: u32,
    pub recursive: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
    Videos,
}

impl LibraryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            LibraryKind::Movies => "movies",
            LibraryKind::Shows => "shows",
            LibraryKind::Music => "music",
            LibraryKind::Videos => "videos",
        }
    }
}

/// A library. `roots` are absolute and never overlap each other.
#[derive(Debug, Clone, PartialEq)]
pub struct Library {
    pub id: Id,
    pub name: String,
    pub kind: LibraryKind,
    pub roots: Vec<PathBuf>,
    pub language: Option<String>,
    pub country: Option<String>,
    pub scan_rule_version: u32,
    pub music_enabled: bool,
    pub created_at: i64,
    pub last_scan_at: Option<i64>,
    pub state: ScanState,
}

/// Input of `LibraryRepo::create`.
#[derive(Debug, Clone, PartialEq)]
pub struct NewLibrary {
    pub name: String,
    pub kind: LibraryKind,
    pub roots: Vec<PathBuf>,
    pub language: Option<String>,
    pub country: Option<String>,
    pub music_enabled: bool,
    pub now: i64,
}

/// What a user may do (`user.policy`, JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub is_administrator: bool,
    pub is_disabled: bool,
    pub is_hidden: bool,
    pub enable_all_folders: bool,
    pub enabled_folders: Vec<Id>,
    pub enable_remote_access: bool,
    pub enable_media_playback: bool,
    pub enable_transcoding: bool,
    pub enable_content_downloading: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            is_administrator: false,
            is_disabled: false,
            is_hidden: false,
            enable_all_folders: true,
            enabled_folders: Vec::new(),
            enable_remote_access: true,
            enable_media_playback: true,
            enable_transcoding: true,
            enable_content_downloading: true,
        }
    }
}

/// A user. `password_hash` is `None` for external sign-in providers.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: Id,
    pub name: String,
    pub password_hash: Option<String>,
    pub auth_provider: String,
    pub pin_hash: Option<String>,
    pub policy: Policy,
    pub config: serde_json::Value,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
    pub failed_logins: u32,
    pub locked_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewUser {
    pub name: String,
    pub password_hash: Option<String>,
    pub policy: Policy,
    pub now: i64,
}

/// A signed-in device. One row per `(user, device_id)`; a new login replaces it (token rotation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: Id,
    pub user_id: Id,
    pub device_id: String,
    pub name: String,
    pub app: String,
    pub app_version: String,
    /// blake3 of the token (hex); the token itself is never stored.
    pub token_hash: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub last_ip: Option<String>,
}

/// Watched state of one user for one `content_key` (no link to an item row: it survives a
/// library purge, a re-created library and a move).
#[derive(Debug, Clone, PartialEq)]
pub struct UserItemData {
    pub user_id: Id,
    pub content_key: String,
    pub played: bool,
    pub play_count: u32,
    pub position_ms: i64,
    pub is_favorite: bool,
    pub rating: Option<f64>,
    pub last_played_at: Option<i64>,
    pub updated_at: i64,
}

impl UserItemData {
    pub fn new(user_id: Id, content_key: impl Into<String>, now: i64) -> Self {
        UserItemData {
            user_id,
            content_key: content_key.into(),
            played: false,
            play_count: 0,
            position_ms: 0,
            is_favorite: false,
            rating: None,
            last_played_at: None,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageOwner {
    Item,
    Person,
    User,
}

/// A stored image reference (`image`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRow {
    pub id: Id,
    pub owner: ImageOwner,
    pub owner_id: Id,
    /// `primary`, `backdrop`, `logo`, `thumb`, `banner`, `disc`.
    pub kind: String,
    pub idx: u32,
    /// `local`, `tmdb`, `fanart`, `embedded`.
    pub source: String,
    pub path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub blurhash: Option<String>,
    pub dominant_rgb: Option<u32>,
    pub tag: String,
    pub fetched_at: i64,
}

/// A provider id of an item (`provider_ref`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRef {
    pub item_id: Id,
    pub provider: Provider,
    pub external_id: String,
    pub confidence: Option<f64>,
    pub fetched_at: i64,
}
