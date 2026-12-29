use serde::{Deserialize, Serialize};

use swiftly_proto::Id;

/// What a background job does. The database holds the lower-case name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum JobKind {
    Scan,
    Probe,
    Keyframes,
    Metadata,
    Images,
    Backup,
    Trickplay,
    Segments,
    /// Text subtitle tracks of one file, extracted once into the cache.
    Subtitles,
    /// The pre-made HLS ladder of one file (OPT-1), night window only.
    Optimize,
}

impl JobKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            JobKind::Scan => "scan",
            JobKind::Probe => "probe",
            JobKind::Keyframes => "keyframes",
            JobKind::Metadata => "metadata",
            JobKind::Images => "images",
            JobKind::Backup => "backup",
            JobKind::Trickplay => "trickplay",
            JobKind::Segments => "segments",
            JobKind::Subtitles => "subtitles",
            JobKind::Optimize => "optimize",
        }
    }
}

/// A request to run a job. `(kind, key)` is unique: enqueueing the same pair again re-queues a
/// finished job or only raises the priority of a waiting one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSpec {
    pub kind: JobKind,
    pub key: String,
    /// Higher runs first (visible > new > refresh).
    pub priority: u8,
    pub payload: serde_json::Value,
    /// Unix ms; not before this time.
    pub not_before: Option<i64>,
}

impl JobSpec {
    pub fn new(kind: JobKind, key: impl Into<String>) -> Self {
        JobSpec {
            kind,
            key: key.into(),
            priority: 0,
            payload: serde_json::Value::Null,
            not_before: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
}

/// A stored job.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRow {
    pub id: Id,
    pub spec: JobSpec,
    pub state: JobState,
    pub attempts: u32,
    pub leased_until: Option<i64>,
    pub progress: serde_json::Value,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}
