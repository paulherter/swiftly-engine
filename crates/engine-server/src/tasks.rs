//! The job board: one list of everything the server does in the background, with what each job
//! does, when it starts, how its last run went and whether it runs now. The workers (scanner,
//! media jobs, metadata, maintenance) report into it; `/admin/tasks` and the Jellyfin
//! `ScheduledTasks` routes read it. Nothing here is a made-up list: a job that never reports
//! shows "noch nie gelaufen".

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use engine_api_jellyfin::tasks::{
    CancelOutcome, NightWindow, RunOutcome, TaskHost, TaskInfo, TaskRun, TaskState, TaskStats,
    TaskTrigger,
};
use engine_db::Store;
use engine_domain::{EngineError, SettingRepo};
use serde_json::{Value, json};

use crate::clock::Clock;
use crate::gate::{Gate, WINDOW_KEY, Window};

/// How to start a task by hand.
#[derive(Clone)]
pub enum Runner {
    /// The board marks the task running and hands the guard to this closure, which runs the work
    /// (it may spawn a thread) and finishes the guard.
    Job(Arc<dyn Fn(RunGuard) + Send + Sync>),
    /// A worker that runs on its own is told to go now (night window opened, metadata woken).
    Signal(Arc<dyn Fn() -> RunOutcome + Send + Sync>),
}

type NextFn = Arc<dyn Fn() -> Option<i64> + Send + Sync>;
type WaitFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// What a task is; its state lives in the board.
pub struct Def {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
    pub trigger: TaskTrigger,
    /// `{window}` in it stands for the label of the night window as it is now.
    pub trigger_text: String,
    pub runner: Option<Runner>,
    /// Stops the work that runs now (`None` = can not be stopped).
    pub on_cancel: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Unix ms of the next start; default: last start + interval.
    pub next: Option<NextFn>,
    /// Work is queued but held back (night window, playback).
    pub waiting: Option<WaitFn>,
}

impl Def {
    pub fn new(
        key: &'static str,
        name: &'static str,
        category: &'static str,
        description: &'static str,
        trigger: TaskTrigger,
        trigger_text: impl Into<String>,
    ) -> Self {
        Def {
            key,
            name,
            description,
            category,
            trigger,
            trigger_text: trigger_text.into(),
            runner: None,
            on_cancel: None,
            next: None,
            waiting: None,
        }
    }

    pub fn runner(mut self, r: Runner) -> Self {
        self.runner = Some(r);
        self
    }

    pub fn cancel(mut self, f: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_cancel = Some(Arc::new(f));
        self
    }

    pub fn next(mut self, f: impl Fn() -> Option<i64> + Send + Sync + 'static) -> Self {
        self.next = Some(Arc::new(f));
        self
    }

    pub fn waiting(mut self, f: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.waiting = Some(Arc::new(f));
        self
    }
}

#[derive(Default)]
struct Running {
    started_ms: i64,
    progress: Option<(u64, u64)>,
    /// The flags of the work that runs now, one for each worker that is at it.
    cancel: Vec<Arc<AtomicBool>>,
    cancelled: bool,
}

#[derive(Default)]
struct Rt {
    running: Option<Running>,
    last: Option<TaskRun>,
    /// Counted by the worker of a media task; kept until the next count.
    stats: Option<TaskStats>,
    /// A standing remark the worker sets and clears (shown on the Aufgaben page).
    warning: Option<String>,
}

struct Entry {
    def: Def,
    rt: Mutex<Rt>,
}

struct Inner {
    clock: Arc<dyn Clock>,
    store: Option<Store>,
    entries: Mutex<Vec<Arc<Entry>>>,
    gate: OnceLock<Arc<Gate>>,
}

/// Cheap to clone; all clones are the same board.
#[derive(Clone)]
pub struct TaskBoard(Arc<Inner>);

fn setting_key(key: &str) -> String {
    format!("tasks.last.{key}")
}

/// The raw error in plain German.
pub fn german_error(raw: &str) -> String {
    let l = raw.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| l.contains(x));
    let text = if has(&["cancel", "abgebrochen"]) {
        "Der Lauf wurde abgebrochen."
    } else if has(&["aborted", "dropped"]) {
        "Der Lauf wurde vom Server beendet, weil er hing oder der Server anhielt."
    } else if has(&["database is damaged"]) {
        "Die Datenbank ist beschädigt. Starte den Server neu, er holt die letzte gute Sicherung zurück."
    } else if has(&["integrity"]) {
        "Die neue Sicherung hat die Prüfung nicht bestanden und wurde gelöscht."
    } else if has(&[
        "no space",
        "disk full",
        "disk is full",
        "not enough space",
        "full",
    ]) {
        "Auf dem Speicher ist kein Platz mehr."
    } else if has(&["permission", "denied", "read-only", "readonly"]) {
        "Dem Server fehlen die Rechte auf den Ordner."
    } else if has(&["panicked"]) {
        "Die Aufgabe ist unerwartet abgestürzt. Der Server versucht es später wieder."
    } else if has(&["ffmpeg", "ffprobe"]) {
        "ffmpeg konnte die Datei nicht verarbeiten."
    } else if has(&["offline", "not reachable", "no such file", "not found"]) {
        "Ein Ordner oder eine Datei ist nicht erreichbar."
    } else {
        "Der Lauf ist fehlgeschlagen. Die Einzelheiten stehen im Protokoll."
    };
    text.to_owned()
}

/// A failed trickplay file's reason in plain German (the mark stores a short English line).
pub fn trickplay_reason_text(raw: &str) -> String {
    let text = if raw.is_empty() {
        "Der Grund steht im Protokoll."
    } else if raw.contains("no video size") {
        "Die Datei hat kein lesbares Videobild."
    } else if raw.contains("no layout") {
        "Die Länge der Datei ist unbekannt oder zu kurz."
    } else if raw.contains("no room") {
        "Zu wenig freier Speicher."
    } else {
        return german_error(raw);
    };
    text.to_owned()
}

/// Why a title stays hidden from people with limits, in plain German.
pub fn unread_reason_text(raw: &str) -> String {
    match raw {
        "folder" => "Der Ordner ist nicht erreichbar.",
        "link" => "Die NFO-Datei ist eine Verknüpfung.",
        "cut off" => "Die NFO-Datei ist unvollständig.",
        "rating" => "Die Altersfreigabe kam nicht an.",
        _ => "Die NFO-Datei ist nicht lesbar.",
    }
    .to_owned()
}

impl TaskBoard {
    pub fn new(clock: Arc<dyn Clock>, store: Option<Store>) -> Self {
        TaskBoard(Arc::new(Inner {
            clock,
            store,
            entries: Mutex::default(),
            gate: OnceLock::new(),
        }))
    }

    /// Whose night window the night tasks follow; set once.
    pub fn follow(&self, gate: Arc<Gate>) {
        let _ = self.0.gate.set(gate);
    }

    /// Adds a task; its last run comes back from the database, so a restart keeps it.
    pub fn register(&self, def: Def) {
        let last = self.0.store.as_ref().and_then(|s| {
            let v = SettingRepo::get(s, &setting_key(def.key)).ok().flatten()?;
            let error = v.get("error").and_then(Value::as_str).map(str::to_owned);
            Some(TaskRun {
                started_ms: v.get("startedAt")?.as_i64()?,
                duration_ms: v.get("durationMs")?.as_i64()?,
                ok: v.get("ok")?.as_bool()?,
                error_text: error.as_deref().map(german_error),
                error,
            })
        });
        let e = Arc::new(Entry {
            def,
            rt: Mutex::new(Rt {
                running: None,
                last,
                stats: None,
                warning: None,
            }),
        });
        self.0
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(e);
    }

    fn entry(&self, key: &str) -> Option<Arc<Entry>> {
        self.0
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|e| e.def.key == key)
            .cloned()
    }

    /// Marks the task running. `None` when it runs already (the caller then does nothing) or
    /// the key is unknown.
    pub fn begin(&self, key: &str) -> Option<RunGuard> {
        let entry = self.entry(key)?;
        {
            let mut rt = entry.rt.lock().unwrap_or_else(|p| p.into_inner());
            if rt.running.is_some() {
                return None;
            }
            rt.running = Some(Running {
                started_ms: self.0.clock.now_ms(),
                ..Running::default()
            });
        }
        Some(RunGuard {
            board: self.clone(),
            entry,
            flag: None,
            done: false,
        })
    }

    /// Like [`TaskBoard::begin`] for work that several workers may do at the same time: it is one
    /// run of the task until the last of them is done, and "Abbrechen" reaches all of them.
    pub fn begin_beside(&self, key: &str, flag: Arc<AtomicBool>) -> Option<RunGuard> {
        let entry = self.entry(key)?;
        entry
            .rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .running
            .get_or_insert_with(|| Running {
                started_ms: self.0.clock.now_ms(),
                ..Running::default()
            })
            .cancel
            .push(Arc::clone(&flag));
        Some(RunGuard {
            board: self.clone(),
            entry,
            flag: Some(flag),
            done: false,
        })
    }

    /// How the last run of a task went.
    pub fn last_run(&self, key: &str) -> Option<TaskRun> {
        self.entry(key)?
            .rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last
            .clone()
    }

    /// True while the task runs.
    pub fn is_running(&self, key: &str) -> bool {
        self.entry(key).is_some_and(|e| {
            e.rt.lock()
                .unwrap_or_else(|p| p.into_inner())
                .running
                .is_some()
        })
    }

    /// Updates the progress of a running task (for work that is not driven through a guard).
    pub fn set_progress(&self, key: &str, done: u64, total: u64) {
        if let Some(e) = self.entry(key)
            && let Some(r) =
                e.rt.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .running
                    .as_mut()
        {
            r.progress = Some((done, total));
        }
    }

    /// Records what a media task has made so far (done, waiting, failed files).
    pub fn set_stats(&self, key: &str, stats: TaskStats) {
        if let Some(e) = self.entry(key) {
            e.rt.lock().unwrap_or_else(|p| p.into_inner()).stats = Some(stats);
        }
    }

    /// Sets (or clears, with `None`) the standing warning of a task.
    pub fn set_warning(&self, key: &str, warning: Option<String>) {
        if let Some(e) = self.entry(key) {
            e.rt.lock().unwrap_or_else(|p| p.into_inner()).warning = warning;
        }
    }

    fn finish(&self, entry: &Entry, flag: Option<&Arc<AtomicBool>>, result: Result<(), String>) {
        let now = self.0.clock.now_ms();
        let mut rt = entry.rt.lock().unwrap_or_else(|p| p.into_inner());
        let Some(mut run) = rt.running.take() else {
            return;
        };
        if let Some(flag) = flag {
            run.cancel.retain(|f| !Arc::ptr_eq(f, flag));
            if !run.cancel.is_empty() {
                // Another worker is still at it.
                rt.running = Some(run);
                return;
            }
        }
        let result = if run.cancelled {
            Err("cancelled".to_owned())
        } else {
            result
        };
        let (ok, error) = match result {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e)),
        };
        let last = TaskRun {
            started_ms: run.started_ms,
            duration_ms: (now - run.started_ms).max(0),
            ok,
            error_text: error.as_deref().map(german_error),
            error,
        };
        if let Some(s) = &self.0.store {
            let _ = SettingRepo::set(
                s,
                &setting_key(entry.def.key),
                json!({
                    "startedAt": last.started_ms,
                    "durationMs": last.duration_ms,
                    "ok": last.ok,
                    "error": last.error,
                }),
                now,
            );
        }
        rt.last = Some(last);
    }

    fn info(&self, e: &Entry) -> TaskInfo {
        let now = self.0.clock.now_ms();
        let rt = e.rt.lock().unwrap_or_else(|p| p.into_inner());
        let state = if rt.running.is_some() {
            TaskState::Running
        } else if e.def.waiting.as_ref().is_some_and(|w| w()) {
            TaskState::Waiting
        } else {
            TaskState::Idle
        };
        let next_ms = match (&e.def.next, e.def.trigger) {
            (Some(f), _) => f(),
            (None, TaskTrigger::Interval { secs }) => Some(match &rt.last {
                Some(l) => (l.started_ms + i64::try_from(secs).unwrap_or(0) * 1000).max(now),
                None => now,
            }),
            _ => None,
        };
        // Asked every time: the window may be moved while the server runs.
        let window = match e.def.trigger {
            TaskTrigger::Night { .. } => self.0.gate.get().map(|g| g.window()),
            _ => None,
        };
        let label = window.map(|w| w.label());
        TaskInfo {
            key: e.def.key.to_owned(),
            name: e.def.name.to_owned(),
            description: e.def.description.to_owned(),
            category: e.def.category.to_owned(),
            trigger: window.map_or(e.def.trigger, |w| TaskTrigger::Night {
                start_minute: w.minutes().0,
            }),
            trigger_text: label.as_ref().map_or_else(
                || e.def.trigger_text.clone(),
                |l| e.def.trigger_text.replace("{window}", l),
            ),
            trigger_window: label,
            state,
            progress: rt.running.as_ref().and_then(|r| r.progress),
            last: rt.last.clone(),
            stats: rt.stats.clone(),
            warning: rt.warning.clone(),
            next_ms,
            can_run: e.def.runner.is_some(),
            can_cancel: e.def.on_cancel.is_some(),
        }
    }
}

/// A running task. Finish it with [`RunGuard::finish`]; dropping it unfinished records an abort.
pub struct RunGuard {
    board: TaskBoard,
    entry: Arc<Entry>,
    /// Of [`TaskBoard::begin_beside`].
    flag: Option<Arc<AtomicBool>>,
    done: bool,
}

impl RunGuard {
    pub fn progress(&self, done: u64, total: u64) {
        if let Some(r) = self
            .entry
            .rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .running
            .as_mut()
        {
            r.progress = Some((done, total));
        }
    }

    /// Ties the work's own cancel flag to this run, so "Abbrechen" reaches it.
    pub fn link_cancel(&self, flag: Arc<AtomicBool>) {
        if let Some(r) = self
            .entry
            .rt
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .running
            .as_mut()
        {
            r.cancel = vec![flag];
        }
    }

    pub fn finish(mut self, result: Result<(), String>) {
        self.done = true;
        self.board.finish(&self.entry, self.flag.as_ref(), result);
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.done {
            self.board
                .finish(&self.entry, self.flag.as_ref(), Err("aborted".into()));
        }
    }
}

impl TaskHost for TaskBoard {
    fn tasks(&self) -> Vec<TaskInfo> {
        let all: Vec<Arc<Entry>> = self
            .0
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        all.iter().map(|e| self.info(e)).collect()
    }

    fn night_window(&self) -> Option<NightWindow> {
        let g = self.0.gate.get()?;
        let (start_minute, end_minute) = g.window().minutes();
        Some(NightWindow {
            start_minute,
            end_minute,
            fixed: g.window_fixed(),
        })
    }

    fn set_night_window(&self, start_minute: u32, end_minute: u32) -> engine_domain::Result<()> {
        let (Some(g), Some(store)) = (self.0.gate.get(), &self.0.store) else {
            return Err(EngineError::NotFound);
        };
        let w = Window::new(start_minute, end_minute)
            .ok_or_else(|| EngineError::invalid("endMinute", "two different times of day"))?;
        if g.window_fixed() {
            return Err(EngineError::invalid(
                "startMinute",
                "SWIFTLY_JOBS_WINDOW sets the window",
            ));
        }
        SettingRepo::set(store, WINDOW_KEY, json!(w.text()), self.0.clock.now_ms())?;
        g.set_window(w);
        Ok(())
    }

    fn run(&self, key: &str) -> RunOutcome {
        let Some(entry) = self.entry(key) else {
            return RunOutcome::Unknown;
        };
        match &entry.def.runner {
            None => RunOutcome::Unknown,
            Some(Runner::Signal(f)) => f(),
            Some(Runner::Job(f)) => match self.begin(key) {
                None => RunOutcome::AlreadyRunning,
                Some(guard) => {
                    f(guard);
                    RunOutcome::Started
                }
            },
        }
    }

    fn cancel(&self, key: &str) -> CancelOutcome {
        let Some(entry) = self.entry(key) else {
            return CancelOutcome::Unknown;
        };
        let Some(on_cancel) = &entry.def.on_cancel else {
            return CancelOutcome::Unsupported;
        };
        let flag = {
            let mut rt = entry.rt.lock().unwrap_or_else(|p| p.into_inner());
            let Some(run) = rt.running.as_mut() else {
                return CancelOutcome::NotRunning;
            };
            run.cancelled = true;
            run.cancel.clone()
        };
        for f in flag {
            f.store(true, Ordering::SeqCst);
        }
        on_cancel();
        CancelOutcome::Cancelled
    }
}

/// Runs `f` on its own thread under `guard`; a panic finishes the run as failed.
pub fn spawn_job(
    name: &str,
    guard: RunGuard,
    f: impl FnOnce(&RunGuard) -> Result<(), String> + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&guard)))
                .unwrap_or_else(|_| Err("job panicked".into()));
            guard.finish(r);
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "task thread can not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The night worker and the one for new episodes search for intros at the same time. "Stop"
    /// reached only the one that had begun first.
    #[test]
    fn stop_reaches_every_worker_of_a_task() {
        let b = TaskBoard::new(Arc::new(crate::clock::FakeClock::new(1_000)), None);
        b.register(Def::new("segments", "", "", "", TaskTrigger::OnChange, "").cancel(|| {}));
        let flags = [(); 2].map(|()| Arc::new(AtomicBool::new(false)));
        let begin = |i: usize| b.begin_beside("segments", Arc::clone(&flags[i]));
        let (first, second) = (begin(0).unwrap(), begin(1).unwrap());
        first.finish(Ok(()));
        assert!(b.is_running("segments"), "the other one is still at it");
        let first = begin(0).unwrap();
        assert_eq!(b.cancel("segments"), CancelOutcome::Cancelled);
        assert!(flags.iter().all(|f| f.load(Ordering::SeqCst)));
        drop(first);
        second.finish(Ok(()));
        assert!(!b.is_running("segments"));
        assert!(!b.last_run("segments").unwrap().ok);
    }
}
