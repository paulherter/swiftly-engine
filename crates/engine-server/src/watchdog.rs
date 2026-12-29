//! The watchdog for stuck background work (ZIELE "Hängende Jobs"). Every running piece of work
//! (scan, metadata, trickplay, segments, an ffmpeg run) registers a [`Guard`] and may `beat()`
//! while it makes progress. `Watchdog::check` finds work that has been silent longer than its
//! limit: a cancellable one gets its cancel flag set (the ffmpeg runs kill their process group
//! on it), a non-cancellable one is reported. Each stuck task is reported once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::clock::Clock;

/// Where a piece of work stands. Explicit so a task can not be both running and aborted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Running,
    /// Silent too long: the cancel flag is set (or, if it can not be cancelled, only reported).
    Stuck {
        cancelled: bool,
    },
}

struct Task {
    kind: &'static str,
    label: String,
    started: u64,
    last_beat: u64,
    max_silence: u64,
    cancel: Option<Arc<AtomicBool>>,
    state: TaskState,
}

impl Task {
    /// Trickplay and segment jobs: the work the playback pause applies to.
    fn is_media(&self) -> bool {
        matches!(self.kind, "trickplay" | "segments" | "subtitles")
    }
}

/// One stuck task as `check` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stuck {
    pub kind: &'static str,
    pub label: String,
    pub silent_secs: u64,
    pub cancelled: bool,
}

#[derive(Clone)]
pub struct Watchdog {
    clock: Arc<dyn Clock>,
    tasks: Arc<Mutex<HashMap<u64, Task>>>,
    next: Arc<AtomicU64>,
    aborted_total: Arc<AtomicU64>,
    /// Background media work is paused (playback): its silence does not count.
    paused: Arc<AtomicBool>,
}

/// Registration of one piece of work; dropping it (work done or failed) removes it.
pub struct Guard {
    id: u64,
    wd: Watchdog,
    cancel: Arc<AtomicBool>,
}

impl Watchdog {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Watchdog {
            clock,
            tasks: Arc::default(),
            next: Arc::default(),
            aborted_total: Arc::default(),
            paused: Arc::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Task>> {
        self.tasks.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn add(&self, kind: &'static str, label: &str, max_silence: u64, cancellable: bool) -> Guard {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let now = self.clock.now_secs();
        let cancel = Arc::new(AtomicBool::new(false));
        self.lock().insert(
            id,
            Task {
                kind,
                label: label.to_owned(),
                started: now,
                last_beat: now,
                max_silence,
                cancel: cancellable.then(|| Arc::clone(&cancel)),
                state: TaskState::Running,
            },
        );
        Guard {
            id,
            wd: self.clone(),
            cancel,
        }
    }

    /// Work that can be stopped: `check` sets [`Guard::cancel_flag`].
    pub fn begin(&self, kind: &'static str, label: &str, max_silence_secs: u64) -> Guard {
        self.add(kind, label, max_silence_secs, true)
    }

    /// Work that only can be reported (a scan has no stop hook).
    pub fn watch(&self, kind: &'static str, label: &str, max_silence_secs: u64) -> Guard {
        self.add(kind, label, max_silence_secs, false)
    }

    /// Tells the watchdog that the media jobs are paused (SIGSTOP on their ffmpeg). While it is
    /// set they are never reported or aborted; when it ends their silence timer starts anew.
    pub fn set_paused(&self, paused: bool) {
        if !paused && self.paused.swap(false, Ordering::SeqCst) {
            let now = self.clock.now_secs();
            for t in self.lock().values_mut().filter(|t| t.is_media()) {
                t.last_beat = now;
            }
        } else if paused {
            self.paused.store(true, Ordering::SeqCst);
        }
    }

    /// Finds work that was silent past its limit. A task is returned once; a later `beat` makes
    /// it `Running` again.
    pub fn check(&self) -> Vec<Stuck> {
        let now = self.clock.now_secs();
        let mut out = Vec::new();
        let paused = self.paused.load(Ordering::SeqCst);
        for t in self.lock().values_mut() {
            if paused && t.is_media() {
                t.last_beat = now;
                continue;
            }
            let silent = now.saturating_sub(t.last_beat);
            if silent <= t.max_silence || matches!(t.state, TaskState::Stuck { .. }) {
                continue;
            }
            let cancelled = t.cancel.is_some();
            if let Some(c) = &t.cancel {
                c.store(true, Ordering::SeqCst);
                self.aborted_total.fetch_add(1, Ordering::SeqCst);
            }
            t.state = TaskState::Stuck { cancelled };
            tracing::error!(
                kind = t.kind, task = %t.label, silent_secs = silent, running_secs = now.saturating_sub(t.started),
                "watchdog: work is stuck{}",
                if cancelled { ", aborting it" } else { " (it can not be stopped, only reported)" }
            );
            out.push(Stuck {
                kind: t.kind,
                label: t.label.clone(),
                silent_secs: silent,
                cancelled,
            });
        }
        out
    }

    /// Tasks that are stuck right now (for the health page).
    pub fn stuck_now(&self) -> Vec<(&'static str, String)> {
        self.lock()
            .values()
            .filter(|t| matches!(t.state, TaskState::Stuck { .. }))
            .map(|t| (t.kind, t.label.clone()))
            .collect()
    }

    pub fn running(&self) -> usize {
        self.lock().len()
    }

    /// How many tasks were aborted since start.
    pub fn aborted_total(&self) -> u64 {
        self.aborted_total.load(Ordering::SeqCst)
    }

    /// Sets every cancel flag (shutdown).
    pub fn cancel_all(&self) {
        for t in self.lock().values() {
            if let Some(c) = &t.cancel {
                c.store(true, Ordering::SeqCst);
            }
        }
    }
}

impl Guard {
    /// Progress: resets the silence timer (and clears a stuck mark).
    pub fn beat(&self) {
        let now = self.wd.clock.now_secs();
        if let Some(t) = self.wd.lock().get_mut(&self.id) {
            t.last_beat = now;
            if t.state != TaskState::Running && !self.cancel.load(Ordering::SeqCst) {
                t.state = TaskState::Running;
            }
        }
    }

    /// Set by the watchdog; the work passes it to whatever it runs (ffmpeg kills on it).
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.wd.lock().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FakeClock;

    fn setup() -> (Arc<FakeClock>, Watchdog) {
        let c = Arc::new(FakeClock::new(1_000));
        (Arc::clone(&c), Watchdog::new(c))
    }

    #[test]
    fn silent_work_is_cancelled_once_and_beating_work_is_left_alone() {
        let (clock, wd) = setup();
        let stuck = wd.begin("trickplay", "file-1", 600);
        let busy = wd.begin("segments", "item-2", 600);
        clock.advance(500);
        busy.beat();
        assert!(wd.check().is_empty());
        clock.advance(200);
        let found = wd.check();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "file-1");
        assert!(found[0].cancelled && stuck.cancel_flag().load(Ordering::SeqCst));
        assert!(!busy.cancel_flag().load(Ordering::SeqCst));
        assert!(wd.check().is_empty(), "reported once");
        assert_eq!((wd.aborted_total(), wd.stuck_now().len()), (1, 1));
        drop(stuck);
        assert_eq!((wd.running(), wd.stuck_now().len()), (1, 0));
    }

    #[test]
    fn work_without_a_stop_hook_is_reported_not_cancelled() {
        let (clock, wd) = setup();
        let scan = wd.watch("scan", "all", 60);
        clock.advance(61);
        let found = wd.check();
        assert!(found.len() == 1 && !found[0].cancelled);
        assert!(!scan.cancel_flag().load(Ordering::SeqCst));
        scan.beat();
        assert!(wd.stuck_now().is_empty(), "progress clears the mark");
    }

    #[test]
    fn a_paused_media_job_is_not_killed_and_its_timer_restarts_after_the_pause() {
        let (clock, wd) = setup();
        let job = wd.begin("trickplay", "file-1", 600);
        let scan = wd.watch("scan", "all", 600);
        wd.set_paused(true);
        clock.advance(5_000);
        let found = wd.check();
        assert!(
            !job.cancel_flag().load(Ordering::SeqCst),
            "paused: not cancelled"
        );
        assert_eq!(found.len(), 1, "only the scan is judged while paused");
        assert_eq!(found[0].kind, "scan");
        drop(scan);
        wd.set_paused(false);
        clock.advance(500);
        assert!(
            wd.check().is_empty(),
            "the silence timer started at the resume"
        );
        clock.advance(200);
        assert_eq!(wd.check().len(), 1, "and counts again after it");
        assert!(job.cancel_flag().load(Ordering::SeqCst));
    }
}
