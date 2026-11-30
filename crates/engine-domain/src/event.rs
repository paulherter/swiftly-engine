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
    ActivityLog {
        text: String,
        severity: String,
    },
}
