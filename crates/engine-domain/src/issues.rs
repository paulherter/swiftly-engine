//! Issues ("Problem melden", R8): a user tells the admins that a title has a problem (video,
//! audio, subtitles, other), optionally for one season or episode, and talks about it in
//! comments until it is resolved. Same numbers and states as Seerr (`server/constants/issue.ts`)
//! so the Seerr-compatible routes show real values. Pure: no I/O.

use serde::{Deserialize, Serialize};

use crate::requests::RequestKind;
use crate::{Id, Result};

/// What is wrong. The numbers are Seerr's `IssueType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueType {
    Video,
    Audio,
    Subtitles,
    Other,
}

impl IssueType {
    pub const ALL: [IssueType; 4] = [
        IssueType::Video,
        IssueType::Audio,
        IssueType::Subtitles,
        IssueType::Other,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            IssueType::Video => "video",
            IssueType::Audio => "audio",
            IssueType::Subtitles => "subtitles",
            IssueType::Other => "other",
        }
    }

    /// Seerr's number (1 video, 2 audio, 3 subtitles, 4 other).
    pub fn number(self) -> u8 {
        match self {
            IssueType::Video => 1,
            IssueType::Audio => 2,
            IssueType::Subtitles => 3,
            IssueType::Other => 4,
        }
    }

    pub fn from_number(n: i64) -> Option<IssueType> {
        Self::ALL.into_iter().find(|t| i64::from(t.number()) == n)
    }

    pub fn parse(s: &str) -> Option<IssueType> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

/// Open or resolved. The numbers are Seerr's `IssueStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    Open,
    Resolved,
}

impl IssueStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            IssueStatus::Open => "open",
            IssueStatus::Resolved => "resolved",
        }
    }

    pub fn number(self) -> u8 {
        match self {
            IssueStatus::Open => 1,
            IssueStatus::Resolved => 2,
        }
    }

    pub fn parse(s: &str) -> Option<IssueStatus> {
        match s {
            "open" => Some(IssueStatus::Open),
            "resolved" => Some(IssueStatus::Resolved),
            _ => None,
        }
    }
}

/// What happened to an issue; the notification worker turns it into a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueChange {
    Created,
    Comment,
    Resolved,
    Reopened,
}

impl IssueChange {
    pub const ALL: [IssueChange; 4] = [
        IssueChange::Created,
        IssueChange::Comment,
        IssueChange::Resolved,
        IssueChange::Reopened,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            IssueChange::Created => "created",
            IssueChange::Comment => "comment",
            IssueChange::Resolved => "resolved",
            IssueChange::Reopened => "reopened",
        }
    }
}

/// Longest comment or first message.
pub const MAX_MESSAGE: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub id: Id,
    /// Who reported it.
    pub user_id: Id,
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub title: String,
    pub poster: Option<String>,
    pub issue_type: IssueType,
    pub status: IssueStatus,
    /// 0 = the whole title.
    pub season: u32,
    pub episode: u32,
    /// Who opened or resolved it last.
    pub modified_by: Option<Id>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub id: Id,
    pub issue_id: Id,
    pub user_id: Id,
    pub message: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A list question. `user` limits to one reporter.
#[derive(Debug, Clone, Default)]
pub struct IssueFilter {
    pub status: Option<IssueStatus>,
    pub user: Option<Id>,
    /// Sort by last change instead of creation.
    pub by_modified: bool,
}

/// Counts for `GET /issue/count`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IssueCounts {
    pub total: u32,
    pub video: u32,
    pub audio: u32,
    pub subtitles: u32,
    pub other: u32,
    pub open: u32,
    pub resolved: u32,
}

pub trait IssueRepo: Send + Sync {
    /// The issue and its first comment in one write.
    fn insert(&self, i: &Issue, first: &IssueComment) -> Result<()>;
    /// `NotFound` when the id is unknown.
    fn get(&self, id: Id) -> Result<Issue>;
    /// Newest first.
    fn list(&self, f: &IssueFilter) -> Result<Vec<Issue>>;
    fn counts(&self, user: Option<Id>) -> Result<IssueCounts>;
    /// Sets the status; `false` when it was that status already (nothing changed).
    fn set_status(&self, id: Id, s: IssueStatus, by: Id, at: i64) -> Result<bool>;
    /// Removes the issue with its comments.
    fn delete(&self, id: Id) -> Result<()>;
    /// Oldest first.
    fn comments(&self, issue: Id) -> Result<Vec<IssueComment>>;
    /// Adds a comment and moves the issue's `updated_at`.
    fn add_comment(&self, c: &IssueComment) -> Result<()>;
    fn comment(&self, id: Id) -> Result<IssueComment>;
    fn edit_comment(&self, id: Id, message: &str, at: i64) -> Result<()>;
    fn delete_comment(&self, id: Id) -> Result<()>;
}
