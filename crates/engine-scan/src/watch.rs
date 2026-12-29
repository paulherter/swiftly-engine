//! The watcher: inotify through `notify`, debounced per path, with a periodic full rescan as a
//! fallback and a health state (SCAN-12, SCAN-13, SCAN-14).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::Scanner;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchHealth {
    /// Events arrive; the periodic rescan still runs as a safety net.
    Watching,
    /// No event source (inotify limit, network share): only the periodic rescan works.
    Polling { reason: String },
    /// The watcher thread fell over; it starts again after a short wait.
    Failed { reason: String },
}

/// How often the list of libraries without watching is read again.
const UNWATCHED_EVERY: Duration = Duration::from_secs(10);

/// True when `path` lies inside a root of a library that is not watched.
pub(crate) fn is_unwatched(path: &std::path::Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| path.starts_with(r))
}

/// Distinct paths kept while debouncing; beyond this a full rescan replaces them.
pub(crate) const MAX_PENDING: usize = 100_000;

pub struct WatchHandle {
    health: Arc<Mutex<WatchHealth>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WatchHandle {
    pub fn health(&self) -> WatchHealth {
        match self.health.lock() {
            Ok(g) => g.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn set(health: &Mutex<WatchHealth>, to: WatchHealth) {
    match health.lock() {
        Ok(mut g) => *g = to,
        Err(p) => *p.into_inner() = to,
    }
}

/// When the next periodic rescan is due. Pure: the caller passes the clock, so a test can
/// drive it with made-up instants (INSTANT-1, I2).
///
/// Files normally arrive through events; a rescan every `poll_interval` is the safety net.
/// Where events cannot be trusted (`polling`: a network share, no watcher) and a download is
/// expected (`expecting`), the interval drops to `poll_expecting`.
#[derive(Debug, Clone, Copy)]
pub struct PollSchedule {
    last: Instant,
    /// How long the last run took: the next one waits at least twice that.
    busy: Duration,
}

impl PollSchedule {
    pub fn new(now: Instant) -> Self {
        PollSchedule {
            last: now,
            busy: Duration::ZERO,
        }
    }

    /// The wait between two rescans in this situation.
    pub fn interval(cfg: &crate::ScanConfig, expecting: bool, polling: bool) -> Duration {
        if expecting && polling {
            cfg.poll_expecting.min(cfg.poll_interval)
        } else {
            cfg.poll_interval
        }
    }

    pub fn due(
        &self,
        now: Instant,
        cfg: &crate::ScanConfig,
        expecting: bool,
        polling: bool,
    ) -> bool {
        now.saturating_duration_since(self.last)
            >= Self::interval(cfg, expecting, polling).max(self.busy * 2)
    }

    pub fn mark(&mut self, now: Instant) {
        self.mark_run(now, now);
    }

    /// A run that started at `started` and ended at `ended`.
    pub fn mark_run(&mut self, started: Instant, ended: Instant) {
        self.last = ended;
        self.busy = ended.saturating_duration_since(started);
    }
}

/// Device and inode of a folder, `None` while it can not be reached.
fn folder_id(path: &std::path::Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        Some((0, u64::from(m.is_dir())))
    }
}

/// Which folder each library root was when it was last looked at.
#[derive(Default)]
struct RootsSeen(HashMap<PathBuf, Option<(u64, u64)>>);

impl RootsSeen {
    /// True when the root is there and is not the folder it was before: a drive came back, a share
    /// was mounted. The old watch reports nothing any more, and what changed meanwhile is unknown.
    fn came_back(&mut self, root: &std::path::Path, now: Option<(u64, u64)>) -> bool {
        self.0
            .insert(root.to_path_buf(), now)
            .is_some_and(|before| now.is_some() && before != now)
    }
}

/// True when `path` lies on a mount whose file type sends no change events (NFS, SMB, FUSE
/// network file systems, 9p). `mountinfo` is the text of `/proc/self/mountinfo`; the longest
/// matching mount point decides.
pub fn on_network_mount(mountinfo: &str, path: &std::path::Path) -> bool {
    let mut best: Option<(usize, bool)> = None;
    for line in mountinfo.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(point) = left.split_whitespace().nth(4) else {
            continue;
        };
        let point = point.replace("\\040", " ");
        let fstype = right.split_whitespace().next().unwrap_or("");
        if !path.starts_with(&point) {
            continue;
        }
        let net = matches!(
            fstype,
            "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "afs" | "ceph"
        ) || fstype.starts_with("fuse.sshfs")
            || fstype.starts_with("fuse.rclone")
            || fstype == "fuse.mergerfs-nfs";
        if best.is_none_or(|(len, _)| point.len() >= len) {
            best = Some((point.len(), net));
        }
    }
    best.is_some_and(|(_, net)| net)
}

pub(crate) fn start(scanner: Arc<Scanner>) -> WatchHandle {
    let health = Arc::new(Mutex::new(WatchHealth::Watching));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (health, stop) = (Arc::clone(&health), Arc::clone(&stop));
        std::thread::spawn(move || {
            // New files are found by this thread alone, so it goes on after a panic in a scan or
            // a lost event source, with a longer wait each time (1 s up to a minute).
            let mut wait = Duration::from_secs(1);
            let mut look = false;
            while !stop.load(Ordering::SeqCst) {
                let began = Instant::now();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    main_loop(&scanner, &health, &stop, look)
                }));
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if outcome.is_err() {
                    set(
                        &health,
                        WatchHealth::Failed {
                            reason: "watcher thread panicked".into(),
                        },
                    );
                }
                wait = wait_after(wait, began.elapsed());
                tracing::error!(health = ?health, "the folder watcher fell over, it starts again");
                let since = Instant::now();
                while since.elapsed() < wait && !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                // Changes it knew of and those since then are gone: it starts with a look at
                // everything, but not every minute for ever when that look is what fails.
                look = wait < LONGEST;
                wait = (wait * 2).min(LONGEST);
                set(&health, WatchHealth::Watching);
            }
        })
    };
    WatchHandle {
        health,
        stop,
        thread: Some(thread),
    }
}

/// The longest pause before the watcher starts again.
const LONGEST: Duration = Duration::from_secs(60);

/// The pause after a fall, when `wait` was next and the watcher had run for `ran`.
fn wait_after(wait: Duration, ran: Duration) -> Duration {
    // It got over what made it fall before: this is a new fall, not the next of a row.
    if ran > Duration::from_secs(600) {
        Duration::from_secs(1)
    } else {
        wait
    }
}

/// `look`: begin with a scan of every watched library.
fn main_loop(scanner: &Arc<Scanner>, health: &Mutex<WatchHealth>, stop: &AtomicBool, look: bool) {
    let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let watcher = notify::recommended_watcher(move |ev| {
        let _ = tx.send(ev);
    });
    let mut watcher = match watcher {
        Ok(w) => Some(w),
        Err(e) => {
            set(
                health,
                WatchHealth::Polling {
                    reason: format!("no watcher: {e}"),
                },
            );
            None
        }
    };
    let mut watched: Vec<PathBuf> = Vec::new();
    let mut seen = RootsSeen::default();
    // Events were lost (a flood, a full kernel queue): everything is read once it is quiet, by
    // day too, or the new titles would wait for the night window.
    let mut lost: Option<Instant> = look.then(Instant::now);
    // Roots on a network share: events do not arrive there, local roots keep inotify.
    let mut net_roots: Vec<PathBuf> = Vec::new();
    let mut sched = PollSchedule::new(Instant::now());
    // A full rescan that is due but waits for the gate (the night window).
    let mut full_due = false;
    let mut pending: HashMap<PathBuf, Instant> = HashMap::new();
    let tick = Duration::from_millis(100).min(scanner.cfg.debounce);
    let mut roots_checked = Instant::now() - Duration::from_secs(3600);
    // Roots of libraries whose "watch" switch is off: their events are dropped (the scheduled
    // and manual scans still read them).
    let mut unwatched: Vec<PathBuf> = Vec::new();
    let mut unwatched_checked = Instant::now() - Duration::from_secs(3600);
    while !stop.load(Ordering::SeqCst) {
        if unwatched_checked.elapsed() > UNWATCHED_EVERY {
            unwatched_checked = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                unwatched = libs
                    .into_iter()
                    .filter(|l| !l.options.watch)
                    .flat_map(|l| l.roots)
                    .collect();
            }
        }
        // Register new roots now and then (libraries come and go).
        if let Some(w) = watcher.as_mut()
            && roots_checked.elapsed() > Duration::from_secs(30)
        {
            roots_checked = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                let mut back: Vec<engine_domain::Id> = Vec::new();
                for (lib, root) in libs
                    .iter()
                    .flat_map(|l| l.roots.iter().map(move |r| (l, r)))
                {
                    if seen.came_back(root, folder_id(root)) {
                        let _ = w.unwatch(root);
                        watched.retain(|r| r != root);
                        net_roots.retain(|r| r != root);
                        if lib.options.watch && !back.contains(&lib.id) {
                            back.push(lib.id);
                        }
                    }
                    if watched.contains(root) {
                        continue;
                    }
                    if let Ok(mi) = std::fs::read_to_string("/proc/self/mountinfo")
                        && on_network_mount(&mi, root)
                    {
                        // inotify registers on a network mount but never fires for files
                        // other clients write: trust only the rescans for this root.
                        net_roots.push(root.clone());
                    }
                    match w.watch(root, RecursiveMode::Recursive) {
                        Ok(()) => watched.push(root.clone()),
                        Err(e) => set(
                            health,
                            WatchHealth::Polling {
                                reason: format!("cannot watch {}: {e}", root.display()),
                            },
                        ),
                    }
                }
                for id in back {
                    let _ = scanner.scan_library(id);
                }
            }
        }
        if !watched.is_empty() && watched.iter().all(|r| net_roots.contains(r)) {
            set(
                health,
                WatchHealth::Polling {
                    reason: "every library folder is a network share".into(),
                },
            );
        }
        match rx.recv_timeout(tick) {
            Ok(Ok(ev)) => {
                if ev.need_rescan() {
                    lost = Some(Instant::now());
                }
                if !matches!(ev.kind, notify::EventKind::Access(_)) {
                    for p in ev.paths {
                        if !is_unwatched(&p, &unwatched) {
                            pending.insert(p, Instant::now());
                        }
                    }
                    if pending.len() > MAX_PENDING {
                        // A flood (a library copied in one go): stop tracking paths and
                        // rescan everything once.
                        pending.clear();
                        lost = Some(Instant::now());
                    }
                }
            }
            Ok(Err(e)) => set(
                health,
                WatchHealth::Polling {
                    reason: format!("watch error: {e}"),
                },
            ),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if watcher.is_some() {
                    set(
                        health,
                        WatchHealth::Failed {
                            reason: "event channel closed".into(),
                        },
                    );
                    return;
                }
                std::thread::sleep(tick);
            }
        }
        // Debounce: a path is scanned once it has been quiet for `debounce` (SCAN-14).
        let quiet: Vec<PathBuf> = pending
            .iter()
            .filter(|(_, at)| at.elapsed() >= scanner.cfg.debounce)
            .map(|(p, _)| p.clone())
            .collect();
        if !quiet.is_empty() {
            for p in &quiet {
                pending.remove(p);
            }
            let _ = scanner.scan_paths(&quiet);
        }
        let expecting = scanner.expecting.as_ref().is_some_and(|f| f());
        let has_net = !net_roots.is_empty();
        let due = sched.due(Instant::now(), &scanner.cfg, expecting, has_net);
        if due && expecting && has_net {
            // A file is expected on a share without events: rescan only the libraries on a
            // share, now (no night window). `sched` keeps a gap of twice the run time.
            let started = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                for lib in libs
                    .iter()
                    .filter(|l| l.roots.iter().any(|r| net_roots.contains(r)))
                {
                    let _ = scanner.scan_library(lib.id);
                }
            }
            sched.mark_run(started, Instant::now());
        } else {
            full_due |= due;
        }
        if lost
            .is_some_and(|at| lost_is_due(at.elapsed(), scanner.cfg.debounce, pending.is_empty()))
        {
            lost = None;
            let started = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                for lib in libs.iter().filter(|l| l.options.watch) {
                    let _ = scanner.scan_library(lib.id);
                }
            }
            sched.mark_run(started, Instant::now());
        }
        if full_due && scanner.full_scan_gate.as_ref().is_none_or(|g| g()) {
            full_due = false;
            let started = Instant::now();
            for r in scanner.scan_all() {
                let _ = r;
            }
            sched.mark_run(started, Instant::now());
        }
    }
}

/// Lost events are made good once the copy that caused them is over: nothing new for `debounce` and
/// no path still moving. A file that is written for hours holds it up only ten times as long.
fn lost_is_due(since: Duration, debounce: Duration, nothing_moves: bool) -> bool {
    since >= debounce && (nothing_moves || since >= debounce * 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_watcher_that_ran_well_starts_again_at_once() {
        let s = Duration::from_secs;
        assert_eq!(wait_after(s(8), s(5)), s(8), "it falls again and again");
        assert_eq!(wait_after(LONGEST, s(600)), LONGEST);
        assert_eq!(wait_after(LONGEST, s(601)), s(1), "the falls of last week");
    }

    #[test]
    fn lost_events_wait_for_the_end_of_the_copy() {
        let s = Duration::from_secs;
        assert!(!lost_is_due(s(1), s(2), true), "just now");
        assert!(lost_is_due(s(2), s(2), true));
        assert!(!lost_is_due(s(19), s(2), false), "files still arrive");
        assert!(lost_is_due(s(20), s(2), false), "not for ever");
    }

    #[test]
    fn a_root_that_was_away_or_mounted_again_came_back() {
        let mut seen = RootsSeen::default();
        let r = Path::new("/media");
        assert!(!seen.came_back(r, Some((1, 2))), "first look");
        assert!(!seen.came_back(r, Some((1, 2))), "nothing changed");
        assert!(!seen.came_back(r, None), "the drive is away");
        assert!(!seen.came_back(r, None));
        assert!(seen.came_back(r, Some((1, 2))), "the same drive is back");
        assert!(!seen.came_back(r, Some((1, 2))));
        assert!(
            seen.came_back(r, Some((9, 2))),
            "another file system lies on the folder now"
        );
        let late = Path::new("/late");
        assert!(!seen.came_back(late, None), "offline at the start");
        assert!(seen.came_back(late, Some((3, 3))));
    }
}
