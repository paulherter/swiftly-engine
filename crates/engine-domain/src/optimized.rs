//! Optimized versions (OPT-1): the catalog of pre-made HLS ladders. The files live in the cache;
//! this is the list the admin page shows and the eviction walks.

use serde::{Deserialize, Serialize};

use crate::{Id, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptimizedState {
    Ready,
    /// The job could not make a ladder; not tried again until the source file changes.
    Failed,
}

impl OptimizedState {
    pub const fn as_str(self) -> &'static str {
        match self {
            OptimizedState::Ready => "ready",
            OptimizedState::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ready" => Some(OptimizedState::Ready),
            "failed" => Some(OptimizedState::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizedVersion {
    pub file_id: Id,
    pub item_id: Id,
    pub state: OptimizedState,
    /// Heights of the ladder levels, best first (for example `[1080, 720]`).
    pub levels: Vec<u32>,
    /// Bytes on disk.
    pub bytes: u64,
    /// The source file this ladder was made from (a changed file makes it stale).
    pub src_size: u64,
    pub src_mtime_ns: i64,
    /// Revision of the ladder recipe it was made with; older than the current one = outdated.
    pub ladder_rev: u32,
    pub created_at: i64,
    pub last_used_at: i64,
    pub error: Option<String>,
}

pub trait OptimizedRepo: Send + Sync {
    fn get(&self, file: Id) -> Result<Option<OptimizedVersion>>;
    /// Every row, oldest `last_used_at` first.
    fn list(&self) -> Result<Vec<OptimizedVersion>>;
    /// Inserts or replaces the row of `v.file_id`.
    fn put(&self, v: OptimizedVersion) -> Result<()>;
    fn delete(&self, file: Id) -> Result<()>;
    /// Marks a version as just played (the eviction keeps what people watch).
    fn mark_used(&self, file: Id, now: i64) -> Result<()>;
    /// What was heard of two files (in any order); `None` = not compared yet.
    fn same_cut(&self, _a: Id, _b: Id) -> Result<Option<SameCut>> {
        Ok(None)
    }
    fn set_same_cut(&self, _a: Id, _b: Id, _cut: SameCut) -> Result<()> {
        Ok(())
    }
    /// `(measured at, kbit/s)` of a person's line from one network.
    fn line_speed(&self, _user: Id, _network: &str) -> Result<Option<(i64, u32)>> {
        Ok(None)
    }
    /// Keeps a speed; each person's oldest networks go beyond twenty.
    fn set_line_speed(&self, _user: Id, _network: &str, _kbps: u32, _now: i64) -> Result<()> {
        Ok(())
    }
}

/// Whether two files hold the same cut of a title, see `engine_ffmpeg::samecut`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SameCut {
    /// Size and time of both files when they were compared.
    pub stamp: String,
    pub same: bool,
    pub shift_ms: i32,
    pub checked_at: i64,
}
