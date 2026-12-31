//! The engine's background jobs as one list: what the server's job board knows, in a shape both
//! the Swiftly route (`/swiftly/v1/admin/tasks`) and the Jellyfin `ScheduledTasks` routes show.
//! The server implements [`TaskHost`] over its real job runner; there is no list made up here.

use std::sync::Arc;

use serde_json::{Value, json};

/// What a task does right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Idle,
    Running,
    /// Work is queued but waits for the night window or until nobody plays.
    Waiting,
}

impl TaskState {
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskState::Idle => "idle",
            TaskState::Running => "running",
            TaskState::Waiting => "waiting",
        }
    }
}

/// When a task starts by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskTrigger {
    /// Every `secs` seconds.
    Interval { secs: u64 },
    /// In the night window, which starts at this minute of the local day.
    Night { start_minute: u32 },
    /// When something changes (files, a new title, a request).
    OnChange,
}

impl TaskTrigger {
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskTrigger::Interval { .. } => "interval",
            TaskTrigger::Night { .. } => "night",
            TaskTrigger::OnChange => "change",
        }
    }
}

/// How the last run went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRun {
    pub started_ms: i64,
    pub duration_ms: i64,
    pub ok: bool,
    /// The raw error, for the support bundle and the log.
    pub error: Option<String>,
    /// The same error in plain German.
    pub error_text: Option<String>,
}

/// One file a media task gave up on, shown by title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFailure {
    pub title: String,
    /// The short raw reason (English), for support.
    pub reason: String,
    /// The same in plain German.
    pub reason_text: String,
}

/// What a media task has made so far across the libraries it is switched on for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskStats {
    pub done: u64,
    /// Files that still wait for their result (not counting failures).
    pub todo: u64,
    /// How many files failed; `failures` lists the first few.
    pub failed: u64,
    pub failures: Vec<TaskFailure>,
    /// Unix ms when these numbers were counted.
    pub counted_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskInfo {
    pub key: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub trigger: TaskTrigger,
    /// German line for the trigger ("Nachts zwischen 23–07 Uhr").
    pub trigger_text: String,
    /// The night window as the person reads it ("23–07 Uhr"); only for night tasks.
    pub trigger_window: Option<String>,
    pub state: TaskState,
    /// Done and total of a running job, when it knows.
    pub progress: Option<(u64, u64)>,
    pub last: Option<TaskRun>,
    /// Done, waiting and failed files of a media task; `None` for tasks that do not count.
    pub stats: Option<TaskStats>,
    /// A standing remark in plain German (the task works, but with less than it could); `None` = fine.
    pub warning: Option<String>,
    /// Unix ms of the next start by itself; `None` when it only starts on a change.
    pub next_ms: Option<i64>,
    pub can_run: bool,
    pub can_cancel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Started,
    AlreadyRunning,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    NotRunning,
    Unknown,
    /// This job can not be interrupted.
    Unsupported,
}

/// When the night tasks run, in minutes of the local day; it may cross midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightWindow {
    pub start_minute: u32,
    pub end_minute: u32,
    /// An environment variable sets it; it can not be changed here.
    pub fixed: bool,
}

/// The job runner as the API sees it.
pub trait TaskHost: Send + Sync {
    fn tasks(&self) -> Vec<TaskInfo>;
    fn night_window(&self) -> Option<NightWindow> {
        None
    }
    /// Moves the night window; it applies at once and is kept.
    fn set_night_window(&self, _start_minute: u32, _end_minute: u32) -> engine_domain::Result<()> {
        Err(engine_domain::EngineError::NotFound)
    }
    /// Starts the task once; a task that runs already is left alone.
    fn run(&self, key: &str) -> RunOutcome;
    fn cancel(&self, key: &str) -> CancelOutcome;
}

pub type SharedTasks = Arc<dyn TaskHost>;

/// Jellyfin's id of the scan task, so clients that remember it still find it.
pub const SCAN_TASK_ID: &str = "7738148ffcd07979c7ceb148e06b3aed";

/// A stable 32-hex id for a task key (FNV-1a, twice with different seeds).
pub fn task_id(key: &str) -> String {
    if key == "scan" {
        return SCAN_TASK_ID.to_owned();
    }
    let fnv = |seed: u64| {
        key.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    };
    format!(
        "{:016x}{:016x}",
        fnv(0xcbf2_9ce4_8422_2325),
        fnv(0x8422_2325_cbf2_9ce4)
    )
}

fn ticks(secs: u64) -> u64 {
    secs.saturating_mul(10_000_000)
}

/// The Jellyfin `TaskInfo` of one task.
pub fn jellyfin_task(t: &TaskInfo) -> Value {
    let id = task_id(&t.key);
    let triggers = match t.trigger {
        TaskTrigger::Interval { secs } => {
            vec![json!({ "Type": "IntervalTrigger", "IntervalTicks": ticks(secs) })]
        }
        TaskTrigger::Night { start_minute } => vec![json!({
            "Type": "DailyTrigger",
            "TimeOfDayTicks": ticks(u64::from(start_minute) * 60),
        })],
        TaskTrigger::OnChange => Vec::new(),
    };
    let last = t.last.as_ref().map(|r| {
        let mut v = json!({
            "StartTimeUtc": swiftly_proto::time::format_unix_ms(r.started_ms),
            "EndTimeUtc": swiftly_proto::time::format_unix_ms(r.started_ms + r.duration_ms),
            "Status": if r.ok { "Completed" } else { "Failed" },
            "Name": t.name,
            "Key": t.key,
            "Id": id,
        });
        if let (false, Some(e)) = (r.ok, r.error_text.as_ref().or(r.error.as_ref())) {
            v["ErrorMessage"] = json!(e);
        }
        v
    });
    let mut v = json!({
        "Name": t.name,
        "State": if t.state == TaskState::Running { "Running" } else { "Idle" },
        "Id": id,
        "Triggers": triggers,
        "Description": t.description,
        "Category": t.category,
        "IsHidden": false,
        "Key": t.key,
    });
    if let Some(l) = last {
        v["LastExecutionResult"] = l;
    }
    if let (TaskState::Running, Some((done, total))) = (t.state, t.progress)
        && total > 0
    {
        v["CurrentProgressPercentage"] = json!(done as f64 * 100.0 / total as f64);
    }
    v
}
