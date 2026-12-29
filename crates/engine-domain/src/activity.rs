//! The activity log (OPS-2): who signed in, what was played, which setting an administrator
//! changed, which scan finished. Kept 90 days; the admin page and Jellyfin's
//! `GET /System/ActivityLog/Entries` read it.

use crate::{Id, Result};

/// How long a line is kept (Unix ms).
pub const ACTIVITY_KEEP_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// Longest `name` and `overview` stored (characters); longer text is cut.
pub const ACTIVITY_NAME_MAX: usize = 200;
pub const ACTIVITY_OVERVIEW_MAX: usize = 1000;

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEntry {
    /// Row number; 0 on insert (the store assigns it).
    pub id: i64,
    /// Unix ms.
    pub at: i64,
    /// Jellyfin's type names: `AuthenticationSucceeded`, `AuthenticationFailed`, `VideoPlayback`,
    /// `VideoPlaybackStopped`, `UserCreated`, `UserDeleted`, `UserPolicyUpdated`,
    /// `LibraryScanCompleted`, `AdminChange`, `Notification`.
    pub kind: String,
    pub name: String,
    pub overview: Option<String>,
    /// `info`, `warning` or `error`.
    pub severity: String,
    pub user_id: Option<Id>,
    pub item_id: Option<Id>,
}

/// Which lines to read; newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityQuery {
    pub start: u32,
    /// 0 = no lines (only the count).
    pub limit: u32,
    /// Only lines at or after this time (Unix ms).
    pub min_at: Option<i64>,
    /// `Some(true)`: only lines with a person, `Some(false)`: only lines without one.
    pub has_user: Option<bool>,
}

pub trait ActivityRepo: Send + Sync {
    fn add_activity(&self, entry: ActivityEntry) -> Result<()>;
    /// The page and the number of all lines that match (before `start` and `limit`).
    fn activity(&self, q: &ActivityQuery) -> Result<(Vec<ActivityEntry>, u64)>;
    /// Deletes lines older than `before` (Unix ms); returns the number removed.
    fn prune_activity_before(&self, before: i64) -> Result<u32>;
}
