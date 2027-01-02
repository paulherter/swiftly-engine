use serde::{Deserialize, Serialize};

use crate::job::JobKind;
use crate::scan::ScanState;
use swiftly_proto::Id;

/// What the engine announces (carried by a `broadcast` channel in `engine-jobs`; the WebSocket
/// hub and the web UI listen).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    LibraryChanged {
        added: Vec<Id>,
        removed: Vec<Id>,
        updated: Vec<Id>,
    },
    UserDataChanged {
        user: Id,
        item: Id,
        /// Everything below the item changed too (a whole series marked played).
        below: bool,
    },
    /// `searchable: true` is sent exactly once per scan, after P2a (all titles persisted).
    ScanProgress {
        library: Id,
        state: ScanState,
        searchable: bool,
    },
    SessionsChanged,
    JobProgress {
        job: Id,
        kind: JobKind,
        done: u64,
        total: u64,
    },
    RequestChanged {
        request: Id,
    },
    /// A music request was created, approved, declined or changed otherwise.
    MusicRequestChanged {
        request: Id,
    },
    /// A notice row was added to the inbox of `user` (sockets forward it to that user only).
    NoticeAdded {
        user: Id,
        notice: i64,
    },
    /// An issue was reported, commented on, resolved or reopened (`comment` is set for
    /// `Comment` and `Created`: the message that was written).
    IssueChanged {
        issue: Id,
        change: crate::issues::IssueChange,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<Id>,
    },
    /// Somebody asked for a title to be deleted, took it back, or it was decided.
    DeleteAskChanged {
        ask: Id,
    },
    /// One activity line. `kind` is the line's Jellyfin-style type name (`VideoPlayback`,
    /// `AuthenticationFailed`, `HealthProblem`, …); the notification worker reads it. Sockets
    /// never forward this event.
    ActivityLog {
        text: String,
        severity: String,
        #[serde(default)]
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overview: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<Id>,
        /// Who it is about (play lines: the user who plays).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user: Option<Id>,
        /// Play lines: how far the user got; the webhook body carries it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        play: Option<PlayFacts>,
    },
}

/// What a play start or stop line adds for the webhook body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayFacts {
    /// Position in ms at the report.
    pub position_ms: i64,
    /// Stop lines: played to the end by the engine's "played" rule.
    pub completed: bool,
    /// The app name the device reported.
    pub client: String,
    /// The device's own name (the activity text holds a longer line).
    pub device_name: String,
}
