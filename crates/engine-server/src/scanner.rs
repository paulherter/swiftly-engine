//! The server's view of the library scanner: one small trait and the adapter over `engine-scan`.
//! Everything scanner-specific lives in this file.

use std::any::Any;
use std::sync::Arc;

use engine_db::Store;
use engine_domain::Id;
use engine_media::FfprobeProbe;
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::config::Config;

pub trait LibraryScanner: Send + Sync {
    /// Scans every library (blocking).
    fn scan_all(&self);
    /// Scans one library (blocking).
    fn scan_library(&self, id: Id);
    /// Scans only what these paths touch (blocking). Default: everything.
    fn scan_paths(&self, _paths: &[std::path::PathBuf]) {
        self.scan_all();
    }
    /// Like `scan_paths` for files a download app reported as imported: they are complete, so
    /// no growth wait. Default: `scan_paths`.
    fn scan_paths_ready(&self, paths: &[std::path::PathBuf]) {
        self.scan_paths(paths);
    }
    /// Is the disk of the library there that holds `folder`? Default: yes.
    fn reachable(&self, _folder: &std::path::Path) -> bool {
        true
    }
    /// Makes a batch of pictures again that are gone from the cache (blocking); true while more
    /// are waiting. Default: none.
    fn restore_pictures(&self) -> bool {
        false
    }
    /// Starts the watcher; dropping the returned handle stops it.
    fn watch(&self) -> Box<dyn Any + Send>;
}

pub struct RealScanner(pub Arc<Scanner>);

impl LibraryScanner for RealScanner {
    fn reachable(&self, folder: &std::path::Path) -> bool {
        self.0.reachable(folder)
    }

    fn scan_all(&self) {
        for r in self.0.scan_all() {
            match r {
                Ok(rep) => tracing::info!(
                    library = ?rep.library,
                    errors = rep.errors.len(),
                    unmatched = rep.unmatched,
                    searchable_ms = rep.searchable_ms,
                    "scan finished"
                ),
                Err(e) => tracing::warn!(error = %e, "scan failed"),
            }
        }
    }

    fn scan_library(&self, id: Id) {
        if let Err(e) = self.0.scan_library(id) {
            tracing::warn!(error = %e, "scan failed");
        }
    }

    fn scan_paths(&self, paths: &[std::path::PathBuf]) {
        match self.0.scan_paths(paths) {
            Ok(reports) => tracing::info!(
                libraries = reports.len(),
                paths = paths.len(),
                "targeted scan finished"
            ),
            Err(e) => tracing::warn!(error = %e, "targeted scan failed"),
        }
    }

    fn scan_paths_ready(&self, paths: &[std::path::PathBuf]) {
        match self.0.scan_paths_ready(paths) {
            Ok(reports) => tracing::info!(
                libraries = reports.len(),
                paths = paths.len(),
                "reported paths scanned"
            ),
            Err(e) => tracing::warn!(error = %e, "scan of reported paths failed"),
        }
    }

    fn restore_pictures(&self) -> bool {
        self.0.restore_pictures()
    }

    fn watch(&self) -> Box<dyn Any + Send> {
        Box::new(self.0.watch())
    }
}

/// Builds the scanner for a store: ffprobe from the config, thumbnails into the cache dir.
/// The scanner reports its events to the given sink (the core's live hub).
pub type ScannerFactory = Box<
    dyn FnOnce(&Store, &Config, Arc<dyn engine_domain::EventSink>) -> Arc<dyn LibraryScanner>
        + Send,
>;

static FULL_SCAN_GATE: std::sync::Mutex<Option<engine_scan::FullScanGate>> =
    std::sync::Mutex::new(None);

/// Periodic full rescans of scanners built from now on wait until `gate` answers true.
pub fn set_full_scan_gate(gate: engine_scan::FullScanGate) {
    *FULL_SCAN_GATE.lock().unwrap_or_else(|p| p.into_inner()) = Some(gate);
}

static USED_SINCE: std::sync::Mutex<Option<engine_scan::UsedSince>> = std::sync::Mutex::new(None);

/// Scanners built from now on leave shares alone by day while `used` says that nobody is there.
pub fn set_used_since(used: engine_scan::UsedSince) {
    *USED_SINCE.lock().unwrap_or_else(|p| p.into_inner()) = Some(used);
}

static HELD_BACK: std::sync::Mutex<Option<engine_scan::HeldBack>> = std::sync::Mutex::new(None);

/// Music files `held` answers true for stay out of the library for now. Heard by scanners that run already.
pub fn set_held_back(held: engine_scan::HeldBack) {
    *HELD_BACK.lock().unwrap_or_else(|p| p.into_inner()) = Some(held);
}

fn held_back(path: &std::path::Path) -> bool {
    let held = HELD_BACK.lock().unwrap_or_else(|p| p.into_inner()).clone();
    held.is_some_and(|h| h(path))
}

static HEAVY_GATE: std::sync::Mutex<Option<HeavyFlag>> = std::sync::Mutex::new(None);

/// True while a video re-encode runs.
pub type HeavyFlag = Arc<dyn Fn() -> bool + Send + Sync>;

/// Scanners built from now on start no ffprobe/ffmpeg while `heavy` answers true.
pub fn set_heavy_gate(heavy: HeavyFlag) {
    *HEAVY_GATE.lock().unwrap_or_else(|p| p.into_inner()) = Some(heavy);
}

/// Runs the library scan's header reads and thumbnails only while no heavy transcode runs:
/// each new item waits first (a started read is short and finishes).
pub struct YieldingProbe {
    inner: Arc<FfprobeProbe>,
    heavy: HeavyFlag,
    poll: std::time::Duration,
}

impl YieldingProbe {
    pub fn new(inner: Arc<FfprobeProbe>, heavy: HeavyFlag) -> Self {
        Self {
            inner,
            heavy,
            poll: std::time::Duration::from_millis(500),
        }
    }

    fn wait(&self) {
        while (self.heavy)() {
            std::thread::sleep(self.poll);
        }
    }
}

impl engine_domain::HeaderProbe for YieldingProbe {
    fn probe(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        self.wait();
        self.inner.probe(path, budget)
    }

    // Forwarded explicitly: the trait default returns no marks, so a wrapper that leaves this out
    // silently drops every m4b chapter.
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        self.wait();
        self.inner.probe_with_chapters(path, budget)
    }
}

impl engine_media::Thumbnailer for YieldingProbe {
    fn thumbnail_at(
        &self,
        file: &std::path::Path,
        seconds: f64,
    ) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.wait();
        self.inner.thumbnail_at(file, seconds)
    }

    fn embedded_cover(&self, file: &std::path::Path) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.wait();
        self.inner.embedded_cover(file)
    }

    fn photo_preview(&self, file: &std::path::Path) -> Result<Vec<u8>, engine_domain::ProbeError> {
        self.wait();
        self.inner.photo_preview(file)
    }
}

pub fn default_scanner() -> ScannerFactory {
    Box::new(|store, cfg, events| {
        let ff = Arc::new(FfprobeProbe::new(&cfg.ffprobe, &cfg.ffmpeg));
        let heavy = HEAVY_GATE.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let probe: Arc<YieldingProbe> = Arc::new(YieldingProbe::new(
            ff,
            heavy.unwrap_or_else(|| Arc::new(|| false)),
        ));
        let repos = Repos::from_one(Arc::new(store.clone()));
        let meta = Arc::new(store.clone());
        let scanner = Scanner::new(
            repos,
            Arc::clone(&probe) as _,
            ScanConfig::new(&cfg.cache_dir),
        )
        .with_thumbnailer(probe)
        .with_expecting(Arc::new(crate::hooks::expecting))
        .with_held_back(Arc::new(held_back))
        .with_meta(meta)
        .with_events(events);
        let scanner = match FULL_SCAN_GATE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            Some(g) => scanner.with_full_scan_gate(g),
            None => scanner,
        };
        let used = USED_SINCE.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let scanner = match used {
            Some(u) => scanner.with_used_since(u),
            None => scanner,
        };
        Arc::new(RealScanner(Arc::new(scanner)))
    })
}

/// Collects the paths of `Library/Media/Updated` calls and scans them together: a burst (Sonarr
/// sends one call per episode of a season) becomes one targeted scan after a quiet second.
pub struct PathQueue {
    scanner: Arc<dyn LibraryScanner>,
    /// The paths come from a download app that said the files are complete.
    ready: bool,
    state: Arc<std::sync::Mutex<QueueState>>,
    debounce: std::time::Duration,
    /// Called on the scan thread after every scanned batch.
    done: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct QueueState {
    pending: Vec<std::path::PathBuf>,
    last_add: Option<std::time::Instant>,
    running: bool,
}

impl PathQueue {
    pub fn new(scanner: Arc<dyn LibraryScanner>, debounce: std::time::Duration) -> Self {
        PathQueue {
            scanner,
            ready: false,
            state: Arc::default(),
            debounce,
            done: None,
        }
    }

    /// Runs `f` after every scanned batch (the requests check the library then).
    pub fn with_done(mut self, f: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.done = Some(f);
        self
    }

    /// A queue for paths a download app reported as imported.
    pub fn reported(scanner: Arc<dyn LibraryScanner>, debounce: std::time::Duration) -> Self {
        PathQueue {
            ready: true,
            ..Self::new(scanner, debounce)
        }
    }

    /// Queues paths; the scan starts once no call came for the debounce time.
    pub fn add(&self, paths: Vec<std::path::PathBuf>) {
        let start = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for p in paths {
                if !st.pending.contains(&p) {
                    st.pending.push(p);
                }
            }
            st.last_add = Some(std::time::Instant::now());
            !std::mem::replace(&mut st.running, true)
        };
        if !start {
            return;
        }
        let state = Arc::clone(&self.state);
        let scanner = Arc::clone(&self.scanner);
        let debounce = self.debounce;
        let ready = self.ready;
        let done = self.done.clone();
        let spawned = std::thread::Builder::new()
            .name("scan-paths".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(debounce / 4 + std::time::Duration::from_millis(1));
                    let batch = {
                        let mut st = state.lock().unwrap_or_else(|p| p.into_inner());
                        if st.pending.is_empty() {
                            st.running = false;
                            return;
                        }
                        let quiet = st.last_add.is_none_or(|t| t.elapsed() >= debounce);
                        if !quiet {
                            continue;
                        }
                        std::mem::take(&mut st.pending)
                    };
                    // A panicking scan loses its batch, but must not leave `running` set forever.
                    let scanned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if ready {
                            scanner.scan_paths_ready(&batch);
                        } else {
                            scanner.scan_paths(&batch);
                        }
                        if let Some(f) = &done {
                            f();
                        }
                    }));
                    if scanned.is_err() {
                        tracing::error!(paths = batch.len(), "scan of changed paths panicked");
                    }
                }
            });
        if spawned.is_err() {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).running = false;
        }
    }
}

/// Reports `Library/Media/Updated` paths that lie outside every library root: Radarr or Sonarr
/// see the media under another mount than the engine. One WARN per root and 10 minutes, and the
/// last path stays in the admin problems list until a path inside a library arrives.
#[derive(Default)]
pub struct OutsideLog {
    seen: std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, std::time::Instant>>,
}

pub const OUTSIDE_PROBLEM: &str = "ARR-PATH";
const OUTSIDE_EVERY: std::time::Duration = std::time::Duration::from_secs(600);

impl OutsideLog {
    /// The "root" of a reported path: its first two parts (`/movies/X` -> `/movies`).
    fn root_of(path: &std::path::Path) -> std::path::PathBuf {
        path.components().take(2).collect()
    }

    /// True when this call logged (the root was not reported within the throttle time).
    pub fn report(
        &self,
        path: &std::path::Path,
        health: &engine_api_swiftly::HealthBoard,
        ambiguous: bool,
    ) -> bool {
        let root = Self::root_of(path);
        let now = std::time::Instant::now();
        let due = {
            let mut m = self.seen.lock().unwrap_or_else(|p| p.into_inner());
            if m.len() > 32 {
                m.retain(|_, t| now.duration_since(*t) < OUTSIDE_EVERY);
            }
            match m.get(&root) {
                Some(t) if now.duration_since(*t) < OUTSIDE_EVERY => false,
                _ => {
                    m.insert(root.clone(), now);
                    true
                }
            }
        };
        // The list always shows the newest path; only the log line is throttled.
        health.set_runtime(
            OUTSIDE_PROBLEM,
            Some(crate::checks::problem(
                OUTSIDE_PROBLEM,
                swiftly_proto::v1::Severity::Warning,
                if ambiguous {
                    format!(
                        "A connected app (Radarr/Sonarr) reported {}, which fits more than one library folder",
                        path.display()
                    )
                } else {
                    format!(
                        "A connected app (Radarr/Sonarr) reported {}, which is outside every library and matches no folder",
                        path.display()
                    )
                },
                "Mount the media in Radarr and Sonarr under the same path as in the engine, or keep the folder names below the root the same",
            )),
        );
        if due {
            tracing::warn!(
                root = %root.display(),
                path = %path.display(),
                "path outside every library: check that Radarr/Sonarr see the media at the same path as the engine"
            );
        }
        due
    }

    /// The reported path was mapped to a folder of a library by its tail: the admin gets an
    /// information (never a warning) that says what happened and how to avoid the mapping.
    pub fn mapped(
        &self,
        path: &std::path::Path,
        folder: &std::path::Path,
        health: &engine_api_swiftly::HealthBoard,
    ) {
        health.set_runtime(
            OUTSIDE_PROBLEM,
            Some(crate::checks::problem(
                OUTSIDE_PROBLEM,
                swiftly_proto::v1::Severity::Info,
                format!(
                    "Radarr/Sonarr see the media under another path: {} was matched to {} automatically",
                    path.display(),
                    folder.display()
                ),
                "Nothing to do. For exact paths, mount the media in Radarr and Sonarr at the same path as in the engine",
            )),
        );
        tracing::info!(path = %path.display(), folder = %folder.display(), "Radarr/Sonarr path mapped to a library folder");
    }

    /// A path inside a library arrived: the mismatch is gone.
    pub fn clear(&self, health: &engine_api_swiftly::HealthBoard) {
        health.set_runtime(OUTSIDE_PROBLEM, None);
    }
}

#[cfg(test)]
mod path_queue_tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn background_probe_waits_while_a_heavy_transcode_runs() {
        use engine_domain::HeaderProbe;
        use std::sync::atomic::{AtomicBool, Ordering};
        let heavy = Arc::new(AtomicBool::new(true));
        let h = Arc::clone(&heavy);
        let mut p = YieldingProbe::new(
            Arc::new(FfprobeProbe::new(
                "/nonexistent-ffprobe",
                "/nonexistent-ffmpeg",
            )),
            Arc::new(move || h.load(Ordering::SeqCst)),
        );
        p.poll = Duration::from_millis(10);
        let p = Arc::new(p);
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = Arc::clone(&p);
        std::thread::spawn(move || {
            let _ = p2.probe(
                std::path::Path::new("/nonexistent.mkv"),
                engine_domain::ProbeBudget::local(),
            );
            let _ = tx.send(());
        });
        // Held while heavy is flagged ...
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // ... and continues once it is gone.
        heavy.store(false, Ordering::SeqCst);
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
    }

    #[derive(Default)]
    struct Rec(Mutex<Vec<Vec<std::path::PathBuf>>>);
    impl LibraryScanner for Rec {
        fn scan_all(&self) {}
        fn scan_library(&self, _: Id) {}
        fn scan_paths(&self, p: &[std::path::PathBuf]) {
            self.0.lock().unwrap().push(p.to_vec());
        }
        fn watch(&self) -> Box<dyn Any + Send> {
            Box::new(())
        }
    }

    #[test]
    fn a_burst_becomes_one_scan_of_the_distinct_paths() {
        let rec = Arc::new(Rec::default());
        let q = PathQueue::new(
            Arc::clone(&rec) as Arc<dyn LibraryScanner>,
            Duration::from_millis(120),
        );
        for i in 0..5 {
            q.add(vec![format!("/m/s/e{}", i % 3).into()]);
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(600));
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].len(), 3);
        q.add(vec!["/m/later".into()]);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(rec.0.lock().unwrap().len(), 2);
    }

    /// Panics on its first scan, records every later one.
    #[derive(Default)]
    struct PanicOnce(Mutex<Vec<Vec<std::path::PathBuf>>>);
    impl LibraryScanner for PanicOnce {
        fn scan_all(&self) {}
        fn scan_library(&self, _: Id) {}
        fn scan_paths(&self, p: &[std::path::PathBuf]) {
            let first = {
                let mut seen = self.0.lock().unwrap();
                seen.push(p.to_vec());
                seen.len() == 1
            };
            assert!(!first, "scanner broke");
        }
        fn watch(&self) -> Box<dyn Any + Send> {
            Box::new(())
        }
    }

    #[test]
    fn a_panicking_scan_does_not_stop_later_scans() {
        let sc = Arc::new(PanicOnce::default());
        let q = PathQueue::new(
            Arc::clone(&sc) as Arc<dyn LibraryScanner>,
            Duration::from_millis(60),
        );
        q.add(vec!["/m/first".into()]);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(sc.0.lock().unwrap().len(), 1);
        q.add(vec!["/m/second".into()]);
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(sc.0.lock().unwrap().len(), 2, "the queue stayed stuck");
    }
}

#[cfg(test)]
mod outside_tests {
    use super::*;
    use engine_api_swiftly::HealthBoard;
    use std::path::Path;

    #[test]
    fn one_warn_per_root_and_the_problem_shows_the_last_path_until_cleared() {
        let (log, health) = (OutsideLog::default(), HealthBoard::default());
        assert!(log.report(Path::new("/movies/A (2024)"), &health, false));
        assert!(
            !log.report(Path::new("/movies/B (2025)"), &health, false),
            "same root: throttled"
        );
        assert!(
            log.report(Path::new("/tv/Show/S01"), &health, false),
            "another root"
        );
        let p = health.problems();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].id, OUTSIDE_PROBLEM);
        assert!(p[0].message.contains("/tv/Show/S01") && p[0].fix.contains("same path"));
        log.clear(&health);
        assert!(health.problems().is_empty());
    }
}
