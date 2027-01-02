//! The watcher: inotify through `notify`, debounced per path, with a periodic full rescan as a
//! fallback and a health state (SCAN-12, SCAN-13, SCAN-14).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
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

/// How long a root the system refuses to watch is left alone.
const ASK_AGAIN: Duration = Duration::from_secs(600);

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

    /// [`PollSchedule::due`] with an interval of its own.
    pub fn after(&self, now: Instant, interval: Duration) -> bool {
        now.saturating_duration_since(self.last) >= interval.max(self.busy * 2)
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

/// When the folders without file events are looked at by day. Pure like [`PollSchedule`].
#[derive(Debug, Clone, Copy)]
pub struct DayLook {
    ran: PollSchedule,
    /// When the last look began (Unix ms).
    began: i64,
    /// Nobody was there when it was due: asked again from here on.
    ask_from: Instant,
}

/// The time somebody was last there is written down once a minute.
const USED_SLACK_MS: i64 = 60_000;

impl DayLook {
    pub fn new(now: Instant, now_ms: i64) -> Self {
        DayLook {
            ran: PollSchedule::new(now),
            began: now_ms,
            ask_from: now,
        }
    }

    pub fn due(
        &mut self,
        now: Instant,
        cfg: &crate::ScanConfig,
        used_since: Option<&crate::UsedSince>,
    ) -> bool {
        if now < self.ask_from || !self.ran.after(now, cfg.look_interval) {
            return false;
        }
        let used = used_since.is_none_or(|f| f(self.began - USED_SLACK_MS));
        if !used {
            self.ask_from = now + cfg.look_interval / 30;
        }
        used
    }

    /// A look that began at `started` (`started_ms`) and ended at `ended`.
    pub fn mark(&mut self, started: Instant, started_ms: i64, ended: Instant) {
        self.ran.mark_run(started, ended);
        self.began = started_ms;
    }
}

/// Finds the folders in which something came or went, from the date of the known folders alone: one
/// small question per folder instead of a list of all files. For places without file events.
#[derive(Default)]
pub struct FolderLook {
    /// The date each folder had at the last look; before the first one the stored date counts.
    seen: HashMap<PathBuf, i64>,
}

/// So many folders are asked for at once, so a slow share is not taken for one that hangs.
const LOOK_CHUNK: usize = 200;

impl FolderLook {
    /// The changed folders at or below `places`, of libraries that are watched.
    pub fn changed(&mut self, scanner: &Scanner, places: &[PathBuf]) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if places.is_empty() {
            return out;
        }
        let libs = scanner.repos.libraries.list().unwrap_or_default();
        for lib in libs.iter().filter(|l| l.options.watch) {
            let mut known = scanner.repos.dirs.list(lib.id).unwrap_or_default();
            known.retain(|d| d.missing_since.is_none());
            let inside = |p: &std::path::Path| lib.roots.iter().any(|r| p.starts_with(r));
            for place in places.iter().filter(|p| inside(p)) {
                let below: Vec<_> = known.iter().filter(|d| d.path.starts_with(place)).collect();
                for chunk in below.chunks(LOOK_CHUNK) {
                    let paths: Vec<PathBuf> = chunk.iter().map(|d| d.path.clone()).collect();
                    let dates = scanner.reach.ask(place, move || {
                        let date = |p: &PathBuf| std::fs::metadata(p).ok();
                        let dates = paths.iter().map(date);
                        dates
                            .map(|m| m.map(|m| crate::walk::mtime_ns(&m)))
                            .collect::<Vec<_>>()
                    });
                    let Some(dates) = dates else {
                        break; // the drive does not answer
                    };
                    for (d, date) in chunk.iter().zip(dates) {
                        // A folder that is gone changed the one around it.
                        let Some(date) = date else { continue };
                        let before = self.seen.insert(d.path.clone(), date);
                        if before.unwrap_or(d.mtime_ns) != date {
                            out.push(d.path.clone());
                        }
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Reads the folders [`FolderLook::changed`] named. One that could not be read, or in which a
    /// file is still growing, counts as changed at the next look too.
    pub fn scan(&mut self, scanner: &Scanner, changed: &[PathBuf]) {
        match scanner.scan_folders(changed) {
            Ok(reports) => {
                self.again(
                    reports
                        .iter()
                        .flat_map(|r| r.growing.iter().chain(&r.missed)),
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, "reading the changed folders failed, they are read again");
                self.again(changed.iter());
            }
        }
    }

    /// These folders count as changed at the next look too.
    pub fn again<'a>(&mut self, folders: impl Iterator<Item = &'a PathBuf>) {
        for f in folders {
            self.seen.insert(f.clone(), i64::MIN);
        }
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
    mount_type(mountinfo, path).is_some_and(|fstype| {
        matches!(
            fstype,
            "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "afs" | "ceph"
        ) || fstype.starts_with("fuse.sshfs")
            || fstype.starts_with("fuse.rclone")
            || fstype == "fuse.mergerfs-nfs"
    })
}

/// True when `root` and every mount below it is a share whose folders are looked at by their dates
/// (`net_roots`, [`FolderLook`]), and is mounted right now.
fn all_on_shares(mountinfo: &str, net_roots: &[PathBuf], root: &Path) -> bool {
    let share = |p: &Path| on_network_mount(mountinfo, p) && net_roots.iter().any(|n| n == p);
    let points = mountinfo
        .lines()
        .filter_map(|l| l.split_whitespace().nth(4))
        .map(|p| PathBuf::from(p.replace("\\040", " ")));
    share(root)
        && points
            .filter(|p| p.starts_with(root))
            .all(|p| p == root || share(&p))
}

/// The libraries the full rescan has read in this night window. Once a night is enough on a share, where
/// the dates of the folders say what is new, and where nobody wants the folders watched: every further run
/// would only keep the disks awake. A watched folder on a disk of this machine is read again and again: a
/// watch that ended without a word would be noticed by nobody else.
#[derive(Default)]
struct NightRead {
    /// When, and whether the library was watched then.
    read: HashMap<engine_domain::Id, (Instant, bool)>,
    /// What went wrong in the last full run: a file that is broken for good is no reason for another.
    errors: HashMap<engine_domain::Id, Vec<String>>,
}

impl NightRead {
    /// A window without an end still means once a day.
    const DAY: Duration = Duration::from_secs(86_400);

    fn has(&self, lib: &engine_domain::Library) -> bool {
        let read = self.read.get(&lib.id);
        read.is_some_and(|(at, watch)| at.elapsed() < Self::DAY && *watch == lib.options.watch)
    }

    fn forget(&mut self, lib: engine_domain::Id) {
        self.read.remove(&lib);
    }

    /// After a full run of `lib`.
    fn full(&mut self, lib: &engine_domain::Library, r: &crate::ScanReport) {
        let mut errors = r.errors.clone();
        errors.sort();
        let known = errors.is_empty() || self.errors.get(&lib.id) == Some(&errors);
        self.errors.insert(lib.id, errors);
        if known && Self::complete(r) {
            self.read
                .insert(lib.id, (Instant::now(), lib.options.watch));
        } else {
            self.forget(lib.id);
        }
    }

    /// After a small run: something was left for the next full one.
    fn small(&mut self, r: &crate::ScanReport) {
        if let Some(lib) = r.library
            && !(Self::complete(r) && r.errors.is_empty())
        {
            self.forget(lib);
        }
    }

    fn complete(r: &crate::ScanReport) -> bool {
        !r.offline
            && r.stats.offline_roots == 0
            && !r.cancelled
            && r.growing.is_empty()
            && r.missed.is_empty()
    }
}

/// The file system type of the mount `path` lies on.
pub(crate) fn mount_type<'a>(mountinfo: &'a str, path: &std::path::Path) -> Option<&'a str> {
    let mut best: Option<(usize, &str)> = None;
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
        if best.is_none_or(|(len, _)| point.len() >= len) {
            best = Some((point.len(), fstype));
        }
    }
    best.map(|(_, fstype)| fstype)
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

enum Told {
    Event(notify::Result<notify::Event>),
    /// The events of this folder have come to an end.
    Closed(u64),
}

/// Says so when its watch is over.
struct Teller {
    tx: mpsc::Sender<Told>,
    no: u64,
}

impl notify::EventHandler for Teller {
    fn handle_event(&mut self, ev: notify::Result<notify::Event>) {
        let _ = self.tx.send(Told::Event(ev));
    }
}

impl Drop for Teller {
    fn drop(&mut self) {
        let _ = self.tx.send(Told::Closed(self.no));
    }
}

enum Eye<W> {
    Opening(mpsc::Receiver<notify::Result<W>>),
    /// Holds the watch.
    Open(#[allow(dead_code)] W),
}

/// The watched folders, each with an event source of its own. To begin with one goes through its
/// whole tree and through every drive in it: that happens in a thread of its own, and on a drive
/// that hangs it holds up neither the scanner nor the events of the other folders.
struct Eyes<W> {
    next: u64,
    all: HashMap<PathBuf, (u64, Eye<W>)>,
}

impl<W: Send + 'static> Eyes<W> {
    fn new() -> Self {
        Eyes {
            next: 0,
            all: HashMap::new(),
        }
    }

    /// `open` gets the number of this watch.
    fn open(&mut self, at: &Path, open: impl FnOnce(u64) -> notify::Result<W> + Send + 'static) {
        let no = self.next;
        self.next += 1;
        let (tx, rx) = mpsc::channel();
        // Without a thread nobody answers, and that is an answer, too.
        let _ = std::thread::Builder::new()
            .name("scan-watch".into())
            .spawn(move || {
                let _ = tx.send(open(no));
            });
        self.all.insert(at.to_path_buf(), (no, Eye::Opening(rx)));
    }

    fn has(&self, at: &Path) -> bool {
        self.all.contains_key(at)
    }

    fn close(&mut self, at: &Path) {
        self.all.remove(at);
    }

    /// The folders whose watch began, or could not, since the last call.
    fn opened(&mut self) -> Vec<(PathBuf, notify::Result<()>)> {
        let mut out = Vec::new();
        for (at, (_, eye)) in &mut self.all {
            let Eye::Opening(rx) = eye else { continue };
            let done = match rx.try_recv() {
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::Disconnected) => Err(notify::Error::generic("no answer")),
                Ok(Err(e)) => Err(e),
                Ok(Ok(w)) => {
                    *eye = Eye::Open(w);
                    Ok(())
                }
            };
            out.push((at.clone(), done));
        }
        for (at, _) in out.iter().filter(|(_, done)| done.is_err()) {
            self.all.remove(at);
        }
        out
    }

    /// Whether this is a watch that should still be there.
    fn is_open(&self, no: u64) -> bool {
        self.all
            .values()
            .any(|(n, eye)| *n == no && matches!(eye, Eye::Open(_)))
    }
}

fn open_watch(at: &Path, tx: mpsc::Sender<Told>) -> impl FnOnce(u64) -> Opened + Send + 'static {
    let at = at.to_path_buf();
    move |no| {
        let mut w = notify::recommended_watcher(Teller { tx, no })?;
        w.watch(&at, RecursiveMode::Recursive)?;
        Ok(w)
    }
}

type Opened = notify::Result<notify::RecommendedWatcher>;

/// When paths whose drive gave no answer are looked at again.
const UNANSWERED_AGAIN: Duration = Duration::from_secs(30);

/// `look`: begin with a scan of every watched library.
fn main_loop(scanner: &Arc<Scanner>, health: &Mutex<WatchHealth>, stop: &AtomicBool, look: bool) {
    let (tx, rx) = mpsc::channel::<Told>();
    // Whether there is any event source here at all.
    let source = if scanner.file_events {
        notify::recommended_watcher(|_| {}).map(drop)
    } else {
        Err(notify::Error::generic("switched off"))
    };
    let events = source.is_ok();
    if let Err(e) = source {
        set(
            health,
            WatchHealth::Polling {
                reason: format!("no watcher: {e}"),
            },
        );
    }
    let mut eyes: Eyes<notify::RecommendedWatcher> = Eyes::new();
    let mut watched: Vec<PathBuf> = Vec::new();
    let mut seen = RootsSeen::default();
    // Events were lost (a flood, a full kernel queue): everything is read once it is quiet, by
    // day too, or the new titles would wait for the night window.
    let mut lost: Option<Instant> = look.then(Instant::now);
    // Roots on a network share: events do not arrive there, local roots keep inotify.
    let mut net_roots: Vec<PathBuf> = Vec::new();
    let mut sched = PollSchedule::new(Instant::now());
    // Roots the system refuses to watch (too many folders), and when it was asked last: asking
    // walks the whole tree, so not every time.
    let mut refused: HashMap<PathBuf, Instant> = HashMap::new();
    let mut look_at = FolderLook::default();
    let mut day_look = DayLook::new(Instant::now(), crate::now_ms());
    let mut night_look = day_look;
    // A full rescan that is due but waits for the gate (the night window).
    let mut full_due = false;
    let mut night = NightRead::default();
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
        if events && roots_checked.elapsed() > Duration::from_secs(30) {
            roots_checked = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                let mut back: Vec<engine_domain::Id> = Vec::new();
                for (lib, root) in libs
                    .iter()
                    .flat_map(|l| l.roots.iter().map(move |r| (l, r)))
                {
                    let at = root.clone();
                    let now = scanner.reach.ask(root, move || folder_id(&at)).flatten();
                    if seen.came_back(root, now) {
                        night.forget(lib.id);
                        eyes.close(root);
                        watched.retain(|r| r != root);
                        net_roots.retain(|r| r != root);
                        refused.remove(root);
                        if lib.options.watch && !back.contains(&lib.id) {
                            back.push(lib.id);
                        }
                    }
                    // Nothing to watch while the drive is away; one that hangs would hold this
                    // thread, and with it every other library.
                    let refused_lately = refused.get(root).is_some_and(|t| t.elapsed() < ASK_AGAIN);
                    if now.is_none() || eyes.has(root) || refused_lately {
                        continue;
                    }
                    if on_network_mount(&scanner.mountinfo(), root) && !net_roots.contains(root) {
                        // inotify registers on a network mount but never fires for files
                        // other clients write: trust only the rescans for this root.
                        net_roots.push(root.clone());
                    }
                    eyes.open(root, open_watch(root, tx.clone()));
                }
                // Drives inside a library folder: the watch of the folder around them ended with
                // the drive, and a share among them sends no events.
                let mountinfo = scanner.mountinfo();
                for m in scanner.mounts.list() {
                    let around = |l: &&engine_domain::Library| {
                        l.roots.iter().any(|r| m.starts_with(r) && *r != m)
                    };
                    let Some(lib) = libs.iter().find(around) else {
                        continue;
                    };
                    let at = m.clone();
                    let now = scanner.reach.ask(&m, move || folder_id(&at)).flatten();
                    if seen.came_back(&m, now) {
                        night.forget(lib.id);
                        eyes.close(&m);
                        eyes.open(&m, open_watch(&m, tx.clone()));
                        if lib.options.watch && !back.contains(&lib.id) {
                            back.push(lib.id);
                        }
                    }
                    if on_network_mount(&mountinfo, &m) && !net_roots.contains(&m) {
                        net_roots.push(m);
                    }
                }
                for id in back {
                    let _ = scanner.scan_library(id);
                }
            }
        }
        for (at, done) in eyes.opened() {
            match done {
                Ok(()) => {
                    refused.remove(&at);
                    if !watched.contains(&at) {
                        watched.push(at);
                    }
                }
                Err(e) => {
                    let reason = format!("cannot watch {}: {e}", at.display());
                    set(health, WatchHealth::Polling { reason });
                    refused.insert(at, Instant::now());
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
            Ok(Told::Event(Ok(ev))) => {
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
            Ok(Told::Event(Err(e))) => {
                set(
                    health,
                    WatchHealth::Polling {
                        reason: format!("watch error: {e}"),
                    },
                );
            }
            Ok(Told::Closed(no)) => {
                if eyes.is_open(no) {
                    set(
                        health,
                        WatchHealth::Failed {
                            reason: "event channel closed".into(),
                        },
                    );
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // This thread holds the other end.
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(tick),
        }
        // Debounce: a path is scanned once it has been quiet for `debounce` (SCAN-14).
        let quiet: Vec<PathBuf> = pending
            .iter()
            // One that lies in the future waits.
            .filter(|(_, at)| at.elapsed() >= scanner.cfg.debounce)
            .map(|(p, _)| p.clone())
            .collect();
        if !quiet.is_empty() {
            for p in &quiet {
                pending.remove(p);
            }
            let reports = scanner.scan_paths(&quiet).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "reading what is new failed, it is read again");
                night = NightRead::default();
                // A full disk, for example: they come once there is room, not only with the next night.
                let later = Instant::now() + UNANSWERED_AGAIN;
                for p in &quiet {
                    pending.entry(p.clone()).or_insert(later);
                }
                Vec::new()
            });
            reports.iter().for_each(|r| night.small(r));
            // No event comes a second time. A folder that is away as a whole is read when it is back.
            for p in reports
                .into_iter()
                .filter(|r| !r.offline)
                .flat_map(|r| r.missed)
            {
                let later = Instant::now() + UNANSWERED_AGAIN;
                pending.entry(p).or_insert(later);
            }
        }
        // Where no events arrive, the folders themselves say by day what is new; at night the full rescans do,
        // and on a share, which they read only once, its folders again.
        let by_day = scanner.full_scan_gate.as_ref().is_some_and(|g| !g());
        if by_day {
            night = NightRead::default();
        }
        let look = if by_day {
            &mut day_look
        } else {
            &mut night_look
        };
        if (by_day || (scanner.full_scan_gate.is_some() && !net_roots.is_empty()))
            && look.due(Instant::now(), &scanner.cfg, scanner.used_since.as_ref())
        {
            let (started, started_ms) = (Instant::now(), crate::now_ms());
            let blind: Vec<PathBuf> = if !by_day {
                net_roots.clone()
            } else if events {
                net_roots.iter().chain(refused.keys()).cloned().collect()
            } else {
                // No event comes from anywhere.
                let libs = scanner.repos.libraries.list().unwrap_or_default();
                libs.into_iter().flat_map(|l| l.roots).collect()
            };
            let changed = look_at.changed(scanner, &blind);
            if !changed.is_empty() {
                look_at.scan(scanner, &changed);
            }
            look.mark(started, started_ms, Instant::now());
        }
        let expecting = scanner.expecting.as_ref().is_some_and(|f| f());
        let has_net = !net_roots.is_empty();
        let due = sched.due(Instant::now(), &scanner.cfg, expecting, has_net);
        if due && expecting && has_net {
            // A file is expected on a share without events: rescan only the libraries on a
            // share, now (no night window). `sched` keeps a gap of twice the run time.
            let started = Instant::now();
            if let Ok(libs) = scanner.repos.libraries.list() {
                for lib in libs.iter().filter(|l| {
                    let on_share =
                        |r: &PathBuf| net_roots.iter().any(|n: &PathBuf| n.starts_with(r));
                    l.roots.iter().any(on_share)
                }) {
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
                    match scanner.scan_library(lib.id) {
                        Ok(r) => night.small(&r),
                        Err(_) => night.forget(lib.id),
                    }
                }
            }
            sched.mark_run(started, Instant::now());
        }
        if full_due && scanner.full_scan_gate.as_ref().is_none_or(|g| g()) {
            full_due = false;
            let started = Instant::now();
            let libs = scanner.repos.libraries.list().unwrap_or_default();
            let mountinfo = scanner.mountinfo();
            // Whoever switched the watching off wants the disks left alone; it waits for the night anyway.
            let enough = |l: &engine_domain::Library| {
                !l.options.watch
                    || l.roots
                        .iter()
                        .all(|r| all_on_shares(&mountinfo, &net_roots, r))
            };
            // Without a night window the rescan stays what it was.
            let once = scanner.full_scan_gate.is_some();
            let due: Vec<&engine_domain::Library> = libs
                .iter()
                .filter(|l| !(once && enough(l) && night.has(l)))
                .collect();
            let reports = if due.is_empty() {
                Vec::new()
            } else {
                scanner.scan_these(&due.iter().map(|l| l.id).collect::<Vec<_>>())
            };
            for lib in due {
                let of = |r: &&crate::ScanReport| r.library == Some(lib.id);
                match reports.iter().flatten().find(of) {
                    Some(r) => night.full(lib, r),
                    None => night.forget(lib.id),
                }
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
    fn a_folder_that_hangs_while_its_watch_begins_holds_up_no_other() {
        let (dead, fine) = (Path::new("/dead"), Path::new("/fine"));
        let (wake, wait) = mpsc::channel::<()>();
        let mut eyes: Eyes<u8> = Eyes::new();
        let until = |eyes: &mut Eyes<u8>| {
            let end = Instant::now() + Duration::from_secs(5);
            loop {
                let new = eyes.opened();
                if !new.is_empty() {
                    return new;
                }
                assert!(Instant::now() < end, "nothing opened");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        let at = Instant::now();
        eyes.open(dead, move |_| {
            let _ = wait.recv();
            Ok(1)
        });
        eyes.open(fine, |_| Ok(2));
        assert!(at.elapsed() < Duration::from_secs(1));
        let new = until(&mut eyes);
        assert_eq!((new.len(), new[0].0.as_path()), (1, fine));
        assert!(eyes.has(dead) && !eyes.is_open(0) && eyes.is_open(1));
        wake.send(()).expect("it still waits");
        assert_eq!(until(&mut eyes)[0].0, dead);
        assert!(eyes.is_open(0));
        // One the system refuses is asked again later.
        eyes.open(dead, |_| Err(notify::Error::generic("too many")));
        assert!(until(&mut eyes)[0].1.is_err());
        assert!(!eyes.has(dead));
    }

    #[test]
    fn once_a_night_is_enough_only_where_everything_is_a_share() {
        let info = "1 0 0:1 / / rw - overlay o rw\n\
                    2 1 0:2 / /disk rw - ext4 /dev/a rw\n\
                    3 1 0:3 / /nfs rw - nfs4 nas:/m rw\n\
                    4 1 0:4 / /pool rw - fuse.mergerfs m rw\n\
                    5 2 0:5 / /disk/films/nfs rw - nfs nas:/f rw\n\
                    6 1 0:6 / /two rw - cifs //nas/t rw\n\
                    7 6 0:7 / /two/usb rw - ext4 /dev/b rw\n\
                    8 1 0:8 / /three rw - nfs nas:/t rw\n\
                    9 8 0:9 / /three/new rw - nfs nas:/n rw\n";
        let known = ["/nfs", "/disk/films/nfs", "/two", "/three", "/away"].map(PathBuf::from);
        let at = |p: &str| all_on_shares(info, &known, Path::new(p));
        assert!(at("/nfs"), "a share");
        assert!(!at("/disk/films"), "a share in a disk of this machine");
        assert!(!at("/disk"), "a disk of this machine");
        assert!(!at("/pool"), "a pool");
        assert!(!at("/two"), "a disk in a share");
        assert!(!at("/three"), "a share in a share that nobody looks at yet");
        assert!(!at("/away"), "it was a share, now nothing is mounted there");
        assert!(
            !all_on_shares(info, &[], Path::new("/nfs")),
            "nobody looks there"
        );
        assert!(
            !all_on_shares("", &known, Path::new("/nfs")),
            "nobody knows"
        );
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
