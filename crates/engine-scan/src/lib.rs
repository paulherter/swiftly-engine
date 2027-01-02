//! The library scanner (ARCHITECTURE.md 2.3): parallel walk, name parsing, item hierarchy,
//! batched upserts, probing of new or changed files, missing-marking (never deleting), move
//! detection, thumbnails, events, a watcher with a polling fallback.
//!
//! The scanner knows only the repository traits and ports of `engine-domain`.

mod drives;
mod forget;
mod keys;
mod mounts;
mod pipeline;
mod plan;
mod queue;
mod reach;
mod restore;
mod state;
mod walk;
mod watch;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use engine_domain::{
    DirRepo, EngineError, Event, EventSink, FileRepo, HeaderProbe, Id, ImageRepo, ItemRepo,
    LibraryRepo, ProbeBudget, Result, ScanStats,
};
use engine_media::Thumbnailer;

pub use drives::Drives;
pub use keys::{norm, sort_title};
pub use reach::FirstLook;
pub use state::legal as legal_transition;
pub use walk::holds_nothing;
pub use watch::{DayLook, FolderLook, PollSchedule, WatchHandle, WatchHealth, on_network_mount};
// `FullScanGate` is defined below, next to `Scanner`.

/// The repositories a scanner writes to. Build it from one object that implements all of them
/// with [`Repos::from_one`].
#[derive(Clone)]
pub struct Repos {
    pub libraries: Arc<dyn LibraryRepo>,
    pub dirs: Arc<dyn DirRepo>,
    pub files: Arc<dyn FileRepo>,
    pub items: Arc<dyn ItemRepo>,
    pub images: Arc<dyn ImageRepo>,
}

impl Repos {
    pub fn from_one<T>(all: Arc<T>) -> Self
    where
        T: LibraryRepo + DirRepo + FileRepo + ItemRepo + ImageRepo + 'static,
    {
        Repos {
            libraries: Arc::clone(&all) as Arc<dyn LibraryRepo>,
            dirs: Arc::clone(&all) as Arc<dyn DirRepo>,
            files: Arc::clone(&all) as Arc<dyn FileRepo>,
            items: Arc::clone(&all) as Arc<dyn ItemRepo>,
            images: all as Arc<dyn ImageRepo>,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanConfig {
    /// Where thumbnails go (`<cache_dir>/thumbs/..`).
    pub cache_dir: PathBuf,
    /// Walker threads (parallel over folders).
    pub walk_threads: usize,
    /// Probe threads (ffprobe processes at once).
    pub probe_threads: usize,
    /// Leaf items per `upsert_batch`.
    pub batch_items: usize,
    pub budget: ProbeBudget,
    /// A path must be quiet this long before the watcher scans it.
    pub debounce: Duration,
    /// Full rescan every so often, also while the watcher works (a safety net).
    pub poll_interval: Duration,
    /// The rescan interval where file events cannot be trusted (network share) while a
    /// download is expected.
    pub poll_expecting: Duration,
    /// By day, where file events do not arrive: how often the dates of the folders are looked at,
    /// as long as somebody uses the server.
    pub look_interval: Duration,
    pub thumbnails: bool,
    /// A file modified within this window is re-checked before it is ingested (SCAN-15).
    pub stable_window: Duration,
    /// Wait between the two size checks; zero turns the check off.
    pub stable_interval: Duration,
    /// A library folder that gives no answer for this long counts as offline.
    pub answer_within: Duration,
}

impl ScanConfig {
    pub fn new(cache_dir: impl Into<PathBuf>) -> Self {
        ScanConfig {
            cache_dir: cache_dir.into(),
            walk_threads: 8,
            probe_threads: 2,
            batch_items: 400,
            budget: ProbeBudget::local(),
            debounce: Duration::from_secs(2),
            poll_interval: Duration::from_secs(300),
            poll_expecting: Duration::from_secs(30),
            look_interval: Duration::from_secs(900),
            thumbnails: true,
            stable_window: Duration::from_secs(10),
            stable_interval: Duration::from_secs(5),
            answer_within: Duration::from_secs(20),
        }
    }
}

/// What one scan did.
#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub library: Option<Id>,
    pub stats: ScanStats,
    /// The library root was unreachable: nothing changed.
    pub offline: bool,
    pub cancelled: bool,
    pub skipped_symlinks: u64,
    /// Folders with a file that still grew and waits for the next scan (SCAN-15).
    pub growing: Vec<PathBuf>,
    /// Folders of a small scan that were not read: their drive is away, or the scan was stopped.
    pub missed: Vec<PathBuf>,
    /// Files with a name that no rule could place (kept out of the library, not an error).
    pub unmatched: u64,
    pub extras_skipped: u64,
    /// Playlist files (`.m3u`, `.m3u8`) of a music library read in this scan.
    pub playlists: u64,
    /// Lines of those lists that matched no track of the library.
    pub playlist_lines_missing: u64,
    pub thumbnails: u64,
    /// Per-item problems; a broken file never stops the scan.
    pub errors: Vec<String>,
    /// Milliseconds from the start until all titles were persisted (the "searchable" mark).
    pub searchable_ms: u64,
}

struct NullEvents;
impl EventSink for NullEvents {
    fn emit(&self, _event: Event) {}
}

/// See [`Scanner::with_expecting`].
pub type ExpectingFlag = Arc<dyn Fn() -> bool + Send + Sync>;

/// See [`Scanner::with_used_since`].
pub type UsedSince = Arc<dyn Fn(i64) -> bool + Send + Sync>;

/// See [`Scanner::with_full_scan_gate`].
pub type FullScanGate = Arc<dyn Fn() -> bool + Send + Sync>;

/// See [`Scanner::with_held_back`].
pub type HeldBack = Arc<dyn Fn(&std::path::Path) -> bool + Send + Sync>;

pub struct Scanner {
    pub(crate) repos: Repos,
    pub(crate) probe: Arc<dyn HeaderProbe>,
    pub(crate) thumbs: Option<Arc<dyn Thumbnailer>>,
    /// Where tag genres of music tracks are stored; none: genres are left out.
    pub(crate) meta: Option<Arc<dyn engine_domain::MetaRepo>>,
    pub(crate) events: Arc<dyn EventSink>,
    pub(crate) cfg: ScanConfig,
    /// Asked before every periodic or flood-triggered full rescan; `false` postpones it.
    pub(crate) full_scan_gate: Option<FullScanGate>,
    /// New music files somebody still decides on.
    pub(crate) held_back: Option<HeldBack>,
    /// True while a download is expected (a request is downloading): see `poll_expecting`.
    pub(crate) expecting: Option<ExpectingFlag>,
    pub(crate) cancel: AtomicBool,
    /// Set while a scan runs for paths a download app reported as finished: files are not
    /// re-checked for growth (SCAN-15), the app said they are complete.
    pub(crate) trust_stable: Mutex<std::collections::HashSet<PathBuf>>,
    pub(crate) run_lock: Mutex<()>,
    /// Libraries somebody asked for: the scan that holds `run_lock` reads them in between.
    pub(crate) queue: Mutex<queue::Queue>,
    /// Audio files an embedded-cover read was tried on since the start: a file without a
    /// picture is not asked again on every scan.
    pub(crate) cover_tried: Mutex<std::collections::HashSet<std::path::PathBuf>>,
    /// How often since the start a video without any picture was asked for a frame again: one that
    /// gives none is not read on every scan.
    pub(crate) still_tried: Mutex<std::collections::HashMap<std::path::PathBuf, u8>>,
    /// Files that could not be read since the start (no rights, a broken disk): the catch-up
    /// of a scan takes them after all others, so many of them never hold up the rest.
    pub(crate) probe_failed: Mutex<std::collections::HashSet<std::path::PathBuf>>,
    /// Music files whose tags could not be read once since the start: their folder is read again
    /// one time, not by every scan.
    pub(crate) tags_failed: Mutex<std::collections::HashSet<std::path::PathBuf>>,
    /// Pictures made from media files that are gone from the cache (see `restore.rs`); none
    /// while thumbnails are off.
    pub(crate) lost: Option<engine_meta::LostPictures>,
    /// Every first touch of a library folder goes through here: a drive may hang.
    pub(crate) reach: Arc<reach::Reach>,
    /// Whether somebody used the server since a time (Unix ms); none: nobody can say.
    pub(crate) used_since: Option<UsedSince>,
    /// See [`Scanner::without_file_events`].
    pub(crate) file_events: bool,
    /// Where the system says what is mounted. See [`Scanner::with_mountinfo`].
    mountinfo: PathBuf,
    /// Drives mounted inside a library folder.
    pub(crate) mounts: mounts::Mounts,
}

impl Scanner {
    pub fn new(repos: Repos, probe: Arc<dyn HeaderProbe>, cfg: ScanConfig) -> Self {
        let lost = cfg
            .thumbnails
            .then(|| engine_meta::LostPictures::new(cfg.cache_dir.join("thumbs")));
        Scanner {
            reach: Arc::new(reach::Reach::new(cfg.answer_within)),
            mounts: mounts::Mounts::new(&cfg.cache_dir),
            lost,
            repos,
            probe,
            thumbs: None,
            meta: None,
            events: Arc::new(NullEvents),
            cfg,
            full_scan_gate: None,
            held_back: None,
            expecting: None,
            used_since: None,
            file_events: true,
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            cancel: AtomicBool::new(false),
            trust_stable: Mutex::new(std::collections::HashSet::new()),
            probe_failed: Mutex::new(std::collections::HashSet::new()),
            tags_failed: Mutex::default(),
            still_tried: Mutex::new(std::collections::HashMap::new()),
            run_lock: Mutex::new(()),
            queue: Mutex::new(queue::Queue::default()),
            cover_tried: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// The watcher runs its periodic full rescan only while `gate` answers true (the startup
    /// scan and the small incremental scans are not affected).
    pub fn with_full_scan_gate(mut self, gate: FullScanGate) -> Self {
        self.full_scan_gate = Some(gate);
        self
    }

    /// Music files `held` answers true for are left as if they still grew: a new one does not enter the library, a known one
    /// stays as it is. Whoever holds them has to ask for a scan of their folder once they are free.
    pub fn with_held_back(mut self, held: HeldBack) -> Self {
        self.held_back = Some(held);
        self
    }

    /// While `flag` answers true and file events are unreliable, the watcher rescans every
    /// `poll_expecting` instead of every `poll_interval`.
    pub fn with_expecting(mut self, flag: ExpectingFlag) -> Self {
        self.expecting = Some(flag);
        self
    }

    /// By day the folders without file events are looked at only when `used` says that somebody used
    /// the server since the last look: a disk nobody needs may sleep until the night.
    pub fn with_used_since(mut self, used: UsedSince) -> Self {
        self.used_since = Some(used);
        self
    }

    /// Called with the library folder before every look at it, and with every folder before it is
    /// listed, in the thread that may hang there (tests put a drive that does not answer in its
    /// place).
    pub fn with_first_look(mut self, look: FirstLook) -> Self {
        if let Some(r) = Arc::get_mut(&mut self.reach) {
            r.first = Some(look);
        }
        self
    }

    /// Drives count as mounted on these folders, whatever the system says (tests).
    pub fn with_drives(mut self, drives: Vec<PathBuf>) -> Self {
        if let Some(r) = Arc::get_mut(&mut self.reach) {
            r.fix_drives(drives);
        }
        self
    }

    /// The watcher gets no file events, as on a system that has no watcher left to give (tests).
    pub fn without_file_events(mut self) -> Self {
        self.file_events = false;
        self
    }

    /// Takes what is mounted from this file, for tests.
    #[doc(hidden)]
    pub fn with_mountinfo(mut self, file: PathBuf) -> Self {
        self.mountinfo = file;
        self
    }

    pub(crate) fn mountinfo(&self) -> String {
        std::fs::read_to_string(&self.mountinfo).unwrap_or_default()
    }

    pub fn with_events(mut self, events: Arc<dyn EventSink>) -> Self {
        self.events = events;
        self
    }

    pub fn with_meta(mut self, meta: Arc<dyn engine_domain::MetaRepo>) -> Self {
        self.meta = Some(meta);
        self
    }

    pub fn with_thumbnailer(mut self, thumbs: Arc<dyn Thumbnailer>) -> Self {
        self.thumbs = Some(thumbs);
        self
    }

    /// Asks the running scan to stop at the next folder or batch. State stays consistent;
    /// nothing is marked missing for folders that were not visited.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Is the disk of the library there that holds `folder`? `false`: folders of the library are
    /// known, but its own is empty or gone, like in [`ScanReport::offline`].
    pub fn reachable(&self, folder: &std::path::Path) -> bool {
        let libs = self.repos.libraries.list().unwrap_or_default();
        libs.iter().all(|l| {
            l.roots.iter().filter(|r| folder.starts_with(r)).all(|r| {
                let known = Arc::new(self.repos.dirs.list(l.id).unwrap_or_default());
                let (root, rows) = (r.clone(), Arc::clone(&known));
                let empty = self
                    .reach
                    .ask(r, move || walk::holds_nothing(&root, &rows).unwrap_or(true));
                !(self.held_something(r, &known) && empty.unwrap_or(true))
            })
        })
    }

    /// Did a scan ever find something in `root`? The row of the folder itself says no more than
    /// that it was looked at: a library that starts empty has it too. In doubt: yes.
    fn held_something(&self, root: &std::path::Path, known: &[engine_domain::DirRow]) -> bool {
        let mut below = known.iter().filter(|d| d.path.starts_with(root));
        below.clone().any(|d| d.missing_since.is_none())
            && below.any(|d| {
                d.path != root
                    || self
                        .repos
                        .files
                        .list_dir(d.id)
                        .map_or(true, |files| !files.is_empty())
            })
    }

    /// Full scan of one library. A deleted library is `NotFound`. A scan that runs already does it
    /// at its next break, so nobody waits until a large collection is probed.
    pub fn scan_library(&self, id: Id) -> Result<ScanReport> {
        let ticket = self.ask(id);
        let guard = self.guard();
        if let Some(done) = self.collect(ticket) {
            return done;
        }
        self.cancel.store(false, Ordering::SeqCst);
        // A library read under older naming rules is read again, folder by folder.
        self.repos.libraries.set_scan_rules(id, SCAN_RULES)?;
        let report = pipeline::run(self, id, pipeline::Scope::Full);
        drop(guard);
        self.restore_after_scan();
        report
    }

    /// One batch of lost pictures after a full scan; a new scan may start meanwhile.
    fn restore_after_scan(&self) {
        if let Some(l) = &self.lost {
            l.ask_again();
        }
        self.restore_pictures();
    }

    /// Scans every library; one failing library never stops the others (SCAN-03).
    pub fn scan_all(&self) -> Vec<Result<ScanReport>> {
        let Ok(libs) = self.repos.libraries.list() else {
            return Vec::new();
        };
        self.scan_these(&libs.iter().map(|l| l.id).collect::<Vec<_>>())
    }

    /// Like [`Scanner::scan_all`] for some of the libraries, in the same order: listed first, music last.
    pub(crate) fn scan_these(&self, ids: &[Id]) -> Vec<Result<ScanReport>> {
        let guard = self.guard();
        self.cancel.store(false, Ordering::SeqCst);
        let reports = pipeline::run_all(self, ids);
        drop(guard);
        self.restore_after_scan();
        reports
    }

    /// Scans only what the paths touch (watcher events). A path that is gone is handled by
    /// scanning its nearest existing parent; a path outside every library root is ignored.
    pub fn scan_paths(&self, paths: &[PathBuf]) -> Result<Vec<ScanReport>> {
        let _guard = self.guard();
        self.scan_paths_locked(paths)
    }

    /// Scans folders in which something came or went ([`FolderLook::changed`]): each by itself and
    /// what is new below it, never a whole tree again because of one new folder at its top.
    pub fn scan_folders(&self, folders: &[PathBuf]) -> Result<Vec<ScanReport>> {
        let _guard = self.guard();
        self.scan_scopes(|lib| {
            let known = self.repos.dirs.list(lib.id)?;
            Ok(pipeline::scope_for_folders(
                &self.reach,
                lib,
                folders,
                &known,
            ))
        })
    }

    fn scan_paths_locked(&self, paths: &[PathBuf]) -> Result<Vec<ScanReport>> {
        self.scan_scopes(|lib| Ok(pipeline::scope_for_paths(&self.reach, lib, paths)))
    }

    fn scan_scopes(
        &self,
        scope_of: impl Fn(&engine_domain::Library) -> Result<Option<pipeline::Scope>>,
    ) -> Result<Vec<ScanReport>> {
        self.cancel.store(false, Ordering::SeqCst);
        let libs = self.repos.libraries.list()?;
        let mut reports = Vec::new();
        for lib in libs {
            let Some(scope) = scope_of(&lib)? else {
                continue;
            };
            match pipeline::run(self, lib.id, scope) {
                Ok(r) => reports.push(r),
                Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(reports)
    }

    /// Like [`Scanner::scan_paths`] for paths that a download app (Radarr, Sonarr, Lidarr) has
    /// reported as imported: the files are complete, so the growth check of SCAN-15 is skipped
    /// and the items appear without its wait.
    pub fn scan_paths_ready(&self, paths: &[PathBuf]) -> Result<Vec<ScanReport>> {
        let _guard = self.guard();
        // Only these paths skip the growth wait; the guard clears them even on a panic.
        struct Clear<'a>(&'a Mutex<std::collections::HashSet<PathBuf>>);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(|p| p.into_inner()).clear();
            }
        }
        self.trust_stable
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(paths.iter().cloned());
        let _clear = Clear(&self.trust_stable);
        self.scan_paths_locked(paths)
    }

    /// Starts the watcher and the polling loop. Dropping the handle stops both.
    pub fn watch(self: &Arc<Self>) -> WatchHandle {
        watch::start(Arc::clone(self))
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        match self.run_lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }
}

/// Version of the naming and planning rules. Raise it whenever they change what an existing
/// folder would produce (titles, types, numbering): every library is then read again once,
/// by itself, on its next scan. 1: group tags and placeholder titles of episodes, mixed folders.
/// 2: files without a number, double episodes, season folders with release words.
pub const SCAN_RULES: u32 = 2;

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
