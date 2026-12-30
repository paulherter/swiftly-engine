//! Background jobs after a scan: trickplay sheets and media segments (ZIELE 2a, 2b). One worker
//! thread, concurrency 1, `nice 19` (children inherit it) and `ionice -c3` when that tool exists.
//! Heavy work follows the [`Gate`]: night window, new titles by day, and a full stop while
//! anyone plays (the running ffmpeg is paused with SIGSTOP).
//! Both use the job table: an enqueue pass finds files that lack their result, then the worker
//! claims one job at a time. Failures are logged and retried by the job system (5 attempts); a file that can never
//! get a set carries a `failed.json` mark and is not queued again until it changes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_db::Store;
use engine_domain::{
    EngineError, FileRow, Id, ItemKind, ItemQuery, ItemRow, JobKind, JobRepo, JobSpec,
    MediaSegment, SegmentKind, SegmentRepo, SegmentSource, StreamKind, Tier1Info,
};
use engine_ffmpeg::{chapters, segments, subs, trickplay};

use crate::config::Config;
use crate::gate::{Gate, Permit};
use crate::tasks::TaskBoard;
use crate::watchdog::Watchdog;
use engine_api_jellyfin::tasks::{TaskFailure, TaskStats};

const ENQUEUE_EVERY: Duration = Duration::from_secs(300);
const FIRST_PASS_DELAY: Duration = Duration::from_secs(20);
const RUN_NOW_ENQUEUE_EVERY: Duration = Duration::from_secs(30);
/// How often the trickplay count is made again: often while the night work runs, rarely by day.
const STATS_EVERY_NIGHT: Duration = Duration::from_secs(120);
const STATS_EVERY_DAY: Duration = Duration::from_secs(600);
/// The task row lists this many failed files by title; the count is complete.
const MAX_FAILURES_LISTED: usize = 50;
const IDLE_TICK: Duration = Duration::from_secs(5);
const LEASE_MS: i64 = 2 * 3600 * 1000;
/// How often a running job renews its lease. Throttled and paused jobs run far longer than the
/// lease (a 4K optimize took 95 min of wall time), and an expired lease put the job back
/// in the queue while it still ran.
const LEASE_RENEW: Duration = Duration::from_secs(600);
/// Bumped when the detection rules change; items with an older run are done again.
/// 2: chapter names are matched by word ("openCreditStart" was an outro) and by position.
/// 3: the right chromaprint algorithm; times found by fingerprint before were wrong.
pub const RULE_VERSION: u32 = 3;
/// What a part of an episode is, its start and its end in milliseconds.
type Part = (SegmentKind, i64, i64);
const FP_WINDOWS: [(u32, u32); 2] = [(240, 180), (600, 450)];
const MAX_SIBLINGS: usize = 3;
/// A set that did not fit the disk is tried again after this long.
const NO_ROOM_RETRY_MS: i64 = 24 * 3600 * 1000;
/// The fingerprint cache never grows beyond this, nor beyond the trickplay rule.
const FP_CACHE_MAX: u64 = 200 << 20;

/// Stops the worker when dropped.
pub struct MediaJobs {
    stop: Arc<AtomicBool>,
    wd: Watchdog,
}

impl Drop for MediaJobs {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Kills the ffmpeg of the job that runs now.
        self.wd.cancel_all();
    }
}

/// `SWIFTLY_TRICKPLAY=0`, `SWIFTLY_SEGMENTS=0` and `SWIFTLY_KEYFRAMES=0` switch a job off; both are on by default.
pub fn enabled(name: &str) -> bool {
    std::env::var(name).map_or(true, |v| v != "0")
}

pub fn start(
    store: Store,
    cfg: &Config,
    wd: Watchdog,
    gate: Arc<Gate>,
    health: engine_api_swiftly::HealthBoard,
    opt: Option<Arc<crate::optimize::Optimizer>>,
    tasks: Option<TaskBoard>,
) -> MediaJobs {
    let stop = Arc::new(AtomicBool::new(false));
    let wd_for_drop = wd.clone();
    if let Some(o) = opt.clone() {
        gate.set_optimize_now_source(move || o.run_now_active());
    }
    let w = Worker {
        store,
        ffmpeg: cfg.ffmpeg.clone(),
        ffprobe: cfg.ffprobe.clone(),
        cache: cfg.cache_dir.clone(),
        stop: Arc::clone(&stop),
        trickplay: enabled("SWIFTLY_TRICKPLAY"),
        segments: enabled("SWIFTLY_SEGMENTS"),
        subtitles: enabled("SWIFTLY_SUBTITLES"),
        keyframes: enabled("SWIFTLY_KEYFRAMES"),
        chapter_images: enabled("SWIFTLY_CHAPTER_IMAGES"),
        chapter_todo: Mutex::default(),
        indexed: Mutex::default(),
        low_io: which("ionice"),
        opt,
        tasks,
        pause: gate.run_flag(),
        gate: Arc::clone(&gate),
        wd,
        job_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
    };
    let spawned = std::thread::Builder::new()
        .name("mediajobs".into())
        .spawn(move || w.run());
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "media jobs can not start");
    }
    // Follows playback every second: sets the pause flag the ffmpeg runs watch, tells the
    // watchdog, and keeps the health line and the log current.
    let (s2, wd2) = (Arc::clone(&stop), wd_for_drop.clone());
    let _ = std::thread::Builder::new()
        .name("mediajobs-gate".into())
        .spawn(move || {
            let mut last = None;
            while !s2.load(Ordering::SeqCst) {
                let paused = gate.tick();
                engine_ffmpeg::proc::set_read_share(gate.read_share());
                wd2.set_paused(paused);
                let line = gate.status_line();
                if last.as_ref() != Some(&line) {
                    tracing::info!(state = gate.log_state(), window = %gate.window().hours(), "background work");
                    health.set_light("background", swiftly_proto::v1::HealthStatus::Ok, line.clone());
                    last = Some(line);
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    MediaJobs {
        stop,
        wd: wd_for_drop,
    }
}

/// The media tasks in the order the worker takes them, by their key on the job board.
const NIGHT_ORDER: [&str; 6] = [
    "keyframes",
    "subtitles",
    "trickplay",
    "segments",
    "optimize",
    "chapter-images",
];

/// The job-board entry a kind of media work is recorded under.
fn task_key(kind: JobKind) -> Option<&'static str> {
    Some(match kind {
        JobKind::Keyframes => "keyframes",
        JobKind::Subtitles => "subtitles",
        JobKind::Trickplay => "trickplay",
        JobKind::Segments => "segments",
        JobKind::Optimize => "optimize",
        JobKind::Images => "chapter-images",
        _ => return None,
    })
}

fn which(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
}

struct Worker {
    store: Store,
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    cache: PathBuf,
    stop: Arc<AtomicBool>,
    trickplay: bool,
    segments: bool,
    subtitles: bool,
    keyframes: bool,
    chapter_images: bool,
    /// (item, file) pairs found by the enqueue pass that still lack their chapter pictures.
    chapter_todo: Mutex<Vec<(Id, Id)>>,
    /// Files whose keyframe index is known to exist (id, mtime): the pass does not stat them again.
    indexed: Mutex<std::collections::HashSet<(Id, i64)>>,
    low_io: bool,
    /// Optimized versions (OPT-1); `None` in tests that run without a core.
    opt: Option<Arc<crate::optimize::Optimizer>>,
    /// The job board every piece of work is recorded on.
    tasks: Option<TaskBoard>,
    gate: Arc<Gate>,
    /// The gate's run flag (playback pause or the off part of the duty cycle): the ffmpeg runs stop their process group while it is set.
    pause: Arc<AtomicBool>,
    wd: Watchdog,
    /// Set by the watchdog for the job that runs now; the ffmpeg calls kill on it.
    job_cancel: Mutex<Arc<AtomicBool>>,
}

/// Renews the lease of job `id` every `every` until `done` is set; a job that runs keeps its
/// claim however long throttling and playback pauses stretch it.
pub fn hold_lease(store: &Store, id: Id, done: &AtomicBool, every: Duration) {
    let step = Duration::from_millis(50).min(every);
    let mut waited = Duration::ZERO;
    while !done.load(Ordering::SeqCst) {
        std::thread::sleep(step);
        waited += step;
        if waited >= every {
            waited = Duration::ZERO;
            let _ = JobRepo::heartbeat(store, id, now_ms(), LEASE_MS);
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

impl Worker {
    fn run(self) {
        // Lowest priority: children inherit the niceness of the thread that spawns them.
        #[cfg(unix)]
        let _ = rustix::process::nice(19);
        let has_fp = self.segments && segments::has_chromaprint(&self.ffmpeg);
        if self.segments && !has_fp {
            tracing::info!(
                "this ffmpeg has no chromaprint muxer: intro detection uses chapters only"
            );
            // The same sentence on the Aufgaben page, where the person looks, not only in the log.
            if let Some(b) = &self.tasks {
                b.set_warning(
                    "segments",
                    Some(
                        "Dieses ffmpeg kann keine Fingerabdrücke (chromaprint): Intros werden nur aus Kapitelnamen erkannt."
                            .into(),
                    ),
                );
            }
        }
        // This worker is the only one on this database: a job still marked running was cut off
        // by the last stop (a restart) and waited out its whole 2 h lease before.
        match JobRepo::requeue_expired(&self.store, i64::MAX) {
            Ok(n) if n > 0 => {
                tracing::info!(jobs = n, "jobs cut off by the last stop are queued again")
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "cut-off jobs could not be queued again"),
        }
        let mut last_enqueue: Option<std::time::Instant> = None;
        let mut last_stats: Option<std::time::Instant> = None;
        self.sleep(FIRST_PASS_DELAY);
        while !self.stop.load(Ordering::SeqCst) {
            let permit = self.gate.permit();
            if self.trickplay && self.tasks.is_some() {
                let every = if permit == Permit::Any {
                    STATS_EVERY_NIGHT
                } else {
                    STATS_EVERY_DAY
                };
                if last_stats.is_none_or(|t| t.elapsed() >= every) {
                    self.publish_trickplay_stats();
                    last_stats = Some(std::time::Instant::now());
                }
            }
            let did_one = match permit {
                Permit::Hold => false,
                _ if self.gate.is_busy() => false,
                Permit::Any => {
                    // The queue covers every title now; the daytime list is not needed.
                    self.gate.clear_new();
                    self.gate.set_night_job(true);
                    if last_enqueue.is_none_or(|t| {
                        t.elapsed() >= ENQUEUE_EVERY
                            || (self.gate.run_now_active() && t.elapsed() >= RUN_NOW_ENQUEUE_EVERY)
                    }) {
                        self.enqueue_pass();
                        if let Some(o) = &self.opt {
                            o.enqueue_pass();
                        }
                        last_enqueue = Some(std::time::Instant::now());
                    }
                    self.gate
                        .order(&NIGHT_ORDER)
                        .into_iter()
                        .any(|key| self.step(key, has_fp))
                }
                Permit::NewOnly => match self.gate.take_new() {
                    Some(item) => {
                        self.new_title(item, has_fp);
                        true
                    }
                    // Daytime, but the admin pressed "run now": the optimize job only.
                    None => match &self.opt {
                        Some(o) if o.run_now_active() => {
                            if last_enqueue.is_none_or(|t| t.elapsed() >= RUN_NOW_ENQUEUE_EVERY) {
                                o.enqueue_pass();
                                last_enqueue = Some(std::time::Instant::now());
                            }
                            self.one(JobKind::Optimize, |w, f| w.optimize_job(f))
                        }
                        _ => false,
                    },
                },
            };
            self.gate.set_night_job(false);
            if !did_one {
                self.sleep(IDLE_TICK);
            }
        }
    }

    /// One piece of work of a media task; false when nothing waits.
    fn step(&self, key: &str, has_fp: bool) -> bool {
        match key {
            "keyframes" => self.one(JobKind::Keyframes, |w, f| w.keyframes_job(f)),
            "subtitles" => self.one(JobKind::Subtitles, |w, f| w.subtitles_job(f)),
            "trickplay" => self.one(JobKind::Trickplay, |w, f| w.trickplay_job(f)),
            "segments" => self.one(JobKind::Segments, |w, f| w.segments_job(f, has_fp)),
            "optimize" => self.one(JobKind::Optimize, |w, f| w.optimize_job(f)),
            "chapter-images" => self.chapter_step(),
            _ => false,
        }
    }

    /// Daytime: the work of one title that was just added, right away and alone.
    fn new_title(&self, item_id: Id, has_fp: bool) {
        use engine_domain::ItemRepo;
        let Ok(Some(row)) = ItemRepo::by_id(&self.store, item_id) else {
            return;
        };
        if !matches!(row.kind, ItemKind::Movie | ItemKind::Episode) || row.missing_since.is_some() {
            return;
        }
        tracing::info!(item = %item_id, "new title: background work now, outside the night window");
        let opts = self.options_of(row.library_id);
        for f in row.files.iter().filter(|f| usable(f)) {
            if self.keyframes && !self.has_keyframes(f) {
                self.log_failed(
                    JobKind::Keyframes,
                    &f.id.to_string(),
                    self.guarded(JobKind::Keyframes, &f.id.to_string(), |w| {
                        w.keyframes_job(f.id)
                    }),
                );
            }
            if self.subtitles && !self.has_subtitles(f) {
                self.log_failed(
                    JobKind::Subtitles,
                    &f.id.to_string(),
                    self.guarded(JobKind::Subtitles, &f.id.to_string(), |w| {
                        w.subtitles_job(f.id)
                    }),
                );
            }
            if self.trickplay && opts.trickplay && !self.has_trickplay(f) {
                self.log_failed(
                    JobKind::Trickplay,
                    &f.id.to_string(),
                    self.guarded(JobKind::Trickplay, &f.id.to_string(), |w| {
                        w.trickplay_job(f.id)
                    }),
                );
            }
        }
        // Before the chapter pictures: this job reads the chapters.
        if self.segments
            && opts.intro_detection
            && SegmentRepo::rule_version(&self.store, row.id, SegmentSource::Chapter)
                .unwrap_or(RULE_VERSION)
                < RULE_VERSION
        {
            self.log_failed(
                JobKind::Segments,
                &row.id.to_string(),
                self.guarded(JobKind::Segments, &row.id.to_string(), |w| {
                    w.segments_job(row.id, has_fp)
                }),
            );
        }
        if self.chapter_images
            && opts.chapter_images
            && let Some(f) = row.files.iter().find(|f| usable(f))
            && !self.has_chapter_images(f)
        {
            self.log_failed(
                JobKind::Images,
                &f.id.to_string(),
                self.guarded(JobKind::Images, &f.id.to_string(), |w| {
                    w.chapters_job(row.id, f.id)
                }),
            );
        }
    }

    fn log_failed(&self, kind: JobKind, key: &str, r: Result<(), EngineError>) {
        if let Err(e) = r {
            tracing::warn!(kind = kind.as_str(), key, error = %e, "media job failed");
        }
    }

    /// Waits while the work is paused (between two ffmpeg runs of one job).
    fn wait_unpaused(&self) {
        while self.pause.load(Ordering::SeqCst)
            && !self.stop.load(Ordering::SeqCst)
            && !self.job_cancel().load(Ordering::SeqCst)
        {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Runs one piece of work under the watchdog; a panic costs this piece only.
    fn guarded(
        &self,
        kind: JobKind,
        key: &str,
        f: impl FnOnce(&Worker) -> Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        // The watchdog aborts work that is silent for as long as its lease (2 h): the ffmpeg
        // process group is killed through the cancel flag. While paused it does not judge.
        let guard = self.wd.begin(kind.as_str(), key, (LEASE_MS / 1000) as u64);
        *self.job_cancel.lock().unwrap_or_else(|p| p.into_inner()) = guard.cancel_flag();
        // The Aufgaben page shows this piece of work as the run of its kind.
        let record = self
            .tasks
            .as_ref()
            .zip(task_key(kind))
            .and_then(|(b, k)| b.begin(k));
        if let Some(r) = &record {
            r.link_cancel(guard.cancel_flag());
        }
        // The duty cycle (gate) slows every job: the hardware-encoder job too still demuxes and
        // decodes audio on the CPU (40-75 % of a core for a 4K file on a small NAS chip).
        self.gate.set_cpu_bound(true);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)))
            .unwrap_or_else(|_| Err(EngineError::Io("job panicked".into())));
        if let Some(rec) = record {
            rec.finish(match &r {
                Ok(()) => Ok(()),
                Err(e) => Err(e.to_string()),
            });
        }
        drop(guard);
        self.gate.set_cpu_bound(false);
        r
    }

    fn job_cancel(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.job_cancel.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn sleep(&self, d: Duration) {
        let end = std::time::Instant::now() + d;
        while std::time::Instant::now() < end && !self.stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    fn one(&self, kind: JobKind, f: impl Fn(&Worker, Id) -> Result<(), EngineError>) -> bool {
        let Ok(Some(job)) = JobRepo::claim(&self.store, kind, now_ms(), LEASE_MS) else {
            return false;
        };
        let Ok(id) = job.spec.key.parse::<Id>() else {
            let _ = JobRepo::fail(&self.store, job.id, "bad job key", now_ms());
            return true;
        };
        let done = AtomicBool::new(false);
        let r = std::thread::scope(|s| {
            s.spawn(|| hold_lease(&self.store, job.id, &done, LEASE_RENEW));
            let r = self.guarded(kind, &job.spec.key, |w| f(w, id));
            done.store(true, Ordering::SeqCst);
            r
        });
        match r {
            Ok(()) => {
                let _ = JobRepo::complete(&self.store, job.id, now_ms());
            }
            Err(e) => {
                tracing::warn!(kind = kind.as_str(), key = %job.spec.key, error = %e, "media job failed");
                let _ = JobRepo::fail(&self.store, job.id, &e.to_string(), now_ms());
            }
        }
        true
    }

    /// Walks the library and queues what lacks a result. Newest items first.
    fn enqueue_pass(&self) {
        use engine_domain::LibraryRepo;
        let Ok(libs) = LibraryRepo::list(&self.store) else {
            return;
        };
        let (mut tp, mut sg, mut sb, mut kf) = (0, 0, 0, 0);
        let subs_room = self.subtitles && !self.subs_cache_full();
        for lib in libs {
            let opts = lib.options;
            let mut start = 0;
            loop {
                let q = ItemQuery {
                    library: Some(lib.id),
                    kinds: vec![ItemKind::Movie, ItemKind::Episode],
                    recursive: true,
                    start,
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                };
                let Ok(page) = engine_domain::ItemRepo::query(&self.store, &q) else {
                    break;
                };
                let n = page.items.len();
                for row in &page.items {
                    if row.missing_since.is_some() {
                        continue;
                    }
                    if self.chapter_images
                        && opts.chapter_images
                        && let Some(f) = row.files.iter().find(|f| usable(f))
                        && !self.has_chapter_images(f)
                        && !self.chapters_unread(row.id, f.id, &opts).unwrap_or(true)
                    {
                        let mut todo = self.chapter_todo.lock().unwrap_or_else(|p| p.into_inner());
                        if todo.len() < 100_000 && !todo.contains(&(row.id, f.id)) {
                            todo.push((row.id, f.id));
                        }
                    }
                    for f in row.files.iter().filter(|f| usable(f)) {
                        if self.keyframes && !self.has_keyframes(f) {
                            let mut spec = JobSpec::new(JobKind::Keyframes, f.id.to_string());
                            spec.priority = 3;
                            if JobRepo::enqueue(&self.store, spec, now_ms()).is_ok() {
                                kf += 1;
                            }
                        }
                        if subs_room && !self.has_subtitles(f) {
                            let mut spec = JobSpec::new(JobKind::Subtitles, f.id.to_string());
                            spec.priority = 2;
                            if JobRepo::enqueue(&self.store, spec, now_ms()).is_ok() {
                                sb += 1;
                            }
                        }
                        if self.trickplay && opts.trickplay && !self.has_trickplay(f) {
                            let mut spec = JobSpec::new(JobKind::Trickplay, f.id.to_string());
                            spec.priority = 1;
                            if JobRepo::enqueue(&self.store, spec, now_ms()).is_ok() {
                                tp += 1;
                            }
                        }
                    }
                    if self.segments
                        && opts.intro_detection
                        && SegmentRepo::rule_version(&self.store, row.id, SegmentSource::Chapter)
                            .unwrap_or(RULE_VERSION)
                            < RULE_VERSION
                    {
                        let mut spec = JobSpec::new(JobKind::Segments, row.id.to_string());
                        spec.priority = 1;
                        if JobRepo::enqueue(&self.store, spec, now_ms()).is_ok() {
                            sg += 1;
                        }
                    }
                }
                if n < ItemQuery::MAX_LIMIT as usize {
                    break;
                }
                start += ItemQuery::MAX_LIMIT;
            }
        }
        if tp + sg + sb + kf > 0 {
            tracing::info!(
                keyframes = kf,
                trickplay = tp,
                segments = sg,
                subtitles = sb,
                "media jobs queued"
            );
        }
    }

    /// Counts every usable file of the libraries that have trickplay switched on: set made, set
    /// failed (with the reason) or still to do.
    fn trickplay_stats(&self) -> TaskStats {
        use engine_domain::LibraryRepo;
        let mut st = TaskStats {
            counted_ms: now_ms(),
            ..TaskStats::default()
        };
        let Ok(libs) = LibraryRepo::list(&self.store) else {
            return st;
        };
        for lib in libs.into_iter().filter(|l| l.options.trickplay) {
            let mut start = 0;
            loop {
                let q = ItemQuery {
                    library: Some(lib.id),
                    kinds: vec![ItemKind::Movie, ItemKind::Episode],
                    recursive: true,
                    start,
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                };
                let Ok(page) = engine_domain::ItemRepo::query(&self.store, &q) else {
                    break;
                };
                for row in page.items.iter().filter(|r| r.missing_since.is_none()) {
                    for f in row.files.iter().filter(|f| usable(f)) {
                        match self.trickplay_state(f) {
                            TpState::Done => st.done += 1,
                            TpState::Todo => st.todo += 1,
                            TpState::Failed(why) => {
                                st.failed += 1;
                                if st.failures.len() < MAX_FAILURES_LISTED {
                                    st.failures.push(TaskFailure {
                                        title: row.title.clone(),
                                        reason_text: crate::tasks::trickplay_reason_text(&why),
                                        reason: why,
                                    });
                                }
                            }
                        }
                    }
                }
                if page.items.len() < ItemQuery::MAX_LIMIT as usize {
                    break;
                }
                start += ItemQuery::MAX_LIMIT;
            }
        }
        st
    }

    fn publish_trickplay_stats(&self) {
        if let Some(b) = &self.tasks {
            b.set_stats("trickplay", self.trickplay_stats());
        }
    }

    fn trickplay_state(&self, f: &FileRow) -> TpState {
        let dir = trickplay::set_dir(&self.cache, &f.id.to_string(), trickplay::DEFAULT_WIDTH);
        if trickplay::is_current(&dir, f.size, f.mtime_ns) {
            TpState::Done
        } else if let Some(why) = trickplay::failed_reason(&dir, f.size, f.mtime_ns, now_ms()) {
            TpState::Failed(why)
        } else {
            TpState::Todo
        }
    }

    /// The subtitle cache folder of this version of the file (the request path derives the same).
    fn subs_folder(&self, f: &FileRow) -> PathBuf {
        let mtime = u128::try_from(f.mtime_ns).unwrap_or(0);
        subs::cache_folder(&self.cache, &f.id.to_string(), f.size, mtime)
    }

    fn has_subtitles(&self, f: &FileRow) -> bool {
        subs::done_marker(&self.subs_folder(f)).exists()
    }

    /// The subtitle cache has reached its limit: no new extractions (evicting old ones would only
    /// make the next pass extract them again).
    fn subs_cache_full(&self) -> bool {
        trickplay::used_bytes(&self.cache.join("subs")) >= subs::CACHE_LIMIT_BYTES
    }

    /// The folder of one file's chapter pictures; the name is the file id, never request text.
    fn chapter_dir(&self, f: &FileRow) -> PathBuf {
        self.cache.join("chapters").join(f.id.to_string())
    }

    /// True when the marker says every chapter picture of this version of the file was tried.
    fn has_chapter_images(&self, f: &FileRow) -> bool {
        let want = format!("{}:{}", f.size, f.mtime_ns);
        std::fs::read_to_string(self.chapter_dir(f).join("done")).is_ok_and(|m| m == want)
    }

    /// True while no chapters are known and the segments job, which reads them, has not looked yet.
    fn chapters_unread(
        &self,
        item: Id,
        file: Id,
        opts: &engine_domain::LibraryOptions,
    ) -> Result<bool, EngineError> {
        Ok(self.segments
            && opts.intro_detection
            && engine_domain::FileRepo::chapters(&self.store, file)?.is_empty()
            && SegmentRepo::rule_version(&self.store, item, SegmentSource::Chapter)? < RULE_VERSION)
    }

    /// Makes the chapter pictures of the next file in the list; false when none is waiting.
    fn chapter_step(&self) -> bool {
        let next = self
            .chapter_todo
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop();
        let Some((item, file)) = next else {
            return false;
        };
        let key = file.to_string();
        let r = self.guarded(JobKind::Images, &key, |w| w.chapters_job(item, file));
        self.log_failed(JobKind::Images, &key, r);
        true
    }

    /// One JPEG per chapter mark of the file (frame at the chapter start), stored below
    /// `<cache>/chapters/<file id>/` and listed as the item's `chapter` pictures. A chapter that
    /// ffmpeg can not read is skipped; the marker is written once every chapter was tried, so a
    /// stop in the middle resumes with the missing ones.
    fn chapters_job(&self, item: Id, file_id: Id) -> Result<(), EngineError> {
        use engine_domain::{FileRepo, ImageRepo};
        let f = FileRepo::get(&self.store, file_id)?.ok_or(EngineError::NotFound)?;
        let opts = self.options_of_dir(f.dir_id);
        if f.missing_since.is_some()
            || !usable(&f)
            || self.has_chapter_images(&f)
            || !opts.chapter_images
        {
            return Ok(());
        }
        let marks = FileRepo::chapters(&self.store, f.id)?;
        let dir = self.chapter_dir(&f);
        let want = format!("{}:{}", f.size, f.mtime_ns);
        if self.chapters_unread(item, f.id, &opts)? {
            // A later pass asks again.
            return Ok(());
        }
        if marks.is_empty() {
            // Nothing to make: the mark keeps the next pass from asking again.
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
            return std::fs::write(dir.join("done"), &want)
                .map_err(|e| EngineError::Io(e.to_string()));
        }
        let runtime_ms =
            engine_domain::ItemRepo::by_id(&self.store, item)?.and_then(|r| r.runtime_ms);
        let path = self.path_of(&f)?;
        std::fs::metadata(&path).map_err(|e| EngineError::Io(e.to_string()))?;
        // Pictures of an older version of the file are thrown away; a stop resumes with the rest.
        if std::fs::read_to_string(dir.join("wip")).is_ok_and(|w| w != want) {
            let _ = std::fs::remove_dir_all(&dir);
        }
        std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
        std::fs::write(dir.join("wip"), &want).map_err(|e| EngineError::Io(e.to_string()))?;
        for (i, (ms, _)) in marks.iter().enumerate().take(500) {
            self.wait_unpaused();
            if self.stop.load(Ordering::SeqCst) {
                return Err(EngineError::Io("chapter images stopped".into()));
            }
            let out = dir.join(format!("{i}.jpg"));
            if !std::fs::metadata(&out).is_ok_and(|m| m.len() > 0) {
                let r = chapters::extract(
                    &self.ffmpeg,
                    self.low_io,
                    &path,
                    // Jellyfin takes the first chapter's picture 15 s in (or at the end of a short clip).
                    if i == 0 && *ms == 0 {
                        runtime_ms.map_or(15_000, |r| r.clamp(0, 15_000))
                    } else {
                        *ms
                    },
                    &out,
                    Duration::from_secs(120),
                    &self.job_cancel(),
                    &self.pause,
                );
                if let Err(e) = r {
                    if self.stop.load(Ordering::SeqCst)
                        || self.job_cancel().load(Ordering::SeqCst)
                        || !can_read(&path)
                    {
                        return Err(e);
                    }
                    tracing::debug!(file = %f.id, chapter = i, error = %e, "no picture for this chapter");
                    continue;
                }
            }
            let Ok(d) = engine_images::describe(&out) else {
                let _ = std::fs::remove_file(&out);
                continue;
            };
            let tag: String =
                blake3::hash(format!("{}:{i}:{}:{}", f.id, f.size, f.mtime_ns).as_bytes())
                    .to_hex()
                    .chars()
                    .take(16)
                    .collect();
            let idx = u32::try_from(i).unwrap_or(0);
            ImageRepo::set(
                &self.store,
                engine_domain::ImageRow {
                    id: Id::from_bytes(
                        *blake3::hash(format!("{item}chapter{idx}").as_bytes())
                            .as_bytes()
                            .first_chunk::<16>()
                            .unwrap_or(&[0; 16]),
                    ),
                    owner: engine_domain::ImageOwner::Item,
                    owner_id: item,
                    kind: "chapter".to_owned(),
                    idx,
                    source: "generated".to_owned(),
                    path: out.to_string_lossy().into_owned(),
                    width: Some(d.width),
                    height: Some(d.height),
                    blurhash: Some(d.blurhash),
                    dominant_rgb: Some(d.dominant_rgb),
                    tag,
                    fetched_at: now_ms() / 1000,
                },
            )?;
        }
        std::fs::write(dir.join("done"), &want).map_err(|e| EngineError::Io(e.to_string()))
    }

    /// The switches of a library (the defaults when it is gone).
    fn options_of(&self, library: Id) -> engine_domain::LibraryOptions {
        use engine_domain::LibraryRepo;
        LibraryRepo::get(&self.store, library)
            .map(|l| l.options)
            .unwrap_or_default()
    }

    fn options_of_dir(&self, dir: Id) -> engine_domain::LibraryOptions {
        use engine_domain::DirRepo;
        DirRepo::get(&self.store, dir)
            .ok()
            .flatten()
            .map(|d| self.options_of(d.library))
            .unwrap_or_default()
    }

    fn has_trickplay(&self, f: &FileRow) -> bool {
        let dir = trickplay::set_dir(&self.cache, &f.id.to_string(), trickplay::DEFAULT_WIDTH);
        trickplay::is_current(&dir, f.size, f.mtime_ns)
            || trickplay::is_marked_failed(&dir, f.size, f.mtime_ns, now_ms())
    }

    /// The keyframe index of a file exists in the cache (a stat per file, remembered).
    fn has_keyframes(&self, f: &FileRow) -> bool {
        let known = |m: &Mutex<std::collections::HashSet<(Id, i64)>>| {
            m.lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&(f.id, f.mtime_ns))
        };
        if known(&self.indexed) {
            return true;
        }
        let Ok(path) = self.path_of(f) else {
            return true;
        };
        let Ok(meta) = std::fs::metadata(&path) else {
            return true;
        };
        let have =
            engine_ffmpeg::keyframes::cached_index(&path, meta.len(), mtime_ns(&meta), &self.cache)
                .is_some();
        if have {
            self.indexed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert((f.id, f.mtime_ns));
        }
        have
    }

    /// Builds the keyframe index of one file (what the first playlist request needs), ahead of
    /// time: a play start then never waits for the scan. Pauses while anyone plays.
    fn keyframes_job(&self, file_id: Id) -> Result<(), EngineError> {
        use engine_domain::FileRepo;
        let f = FileRepo::get(&self.store, file_id)?.ok_or(EngineError::NotFound)?;
        if f.missing_since.is_some() || !usable(&f) {
            return Ok(());
        }
        let path = self.path_of(&f)?;
        let meta = std::fs::metadata(&path).map_err(|e| EngineError::Io(e.to_string()))?;
        self.wait_unpaused();
        engine_ffmpeg::keyframes::keyframe_index_ctl(
            &self.ffprobe,
            &path,
            meta.len(),
            mtime_ns(&meta),
            &self.cache,
            Some(&self.job_cancel()),
            Some(&self.pause),
        )
        .map(|_| ())
    }

    /// The absolute path of a file row, inside one of its library's roots.
    fn path_of(&self, f: &FileRow) -> Result<PathBuf, EngineError> {
        use engine_domain::{DirRepo, LibraryRepo};
        let dir = DirRepo::get(&self.store, f.dir_id)?.ok_or(EngineError::NotFound)?;
        let lib = LibraryRepo::get(&self.store, dir.library)?;
        // Open first, verify the opened handle (no check-then-open window).
        engine_core::safefile::open_inside(&dir.path.join(&f.name), &lib.roots, None)
            .map(|o| o.path)
    }

    /// Extracts every text track of one file in one low-priority pass and marks the folder done.
    /// A file without text tracks gets the marker at once. Stopped or paused runs leave no marker.
    fn subtitles_job(&self, file_id: Id) -> Result<(), EngineError> {
        use engine_domain::FileRepo;
        let f = FileRepo::get(&self.store, file_id)?.ok_or(EngineError::NotFound)?;
        if f.missing_since.is_some() || !usable(&f) || self.subs_cache_full() {
            return Ok(());
        }
        let path = self.path_of(&f)?;
        let meta = std::fs::metadata(&path).map_err(|e| EngineError::Io(e.to_string()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let folder = subs::cache_folder(&self.cache, &f.id.to_string(), meta.len(), mtime);
        if subs::done_marker(&folder).exists() {
            return Ok(());
        }
        let info = FileRepo::media_info(&self.store, f.id)?.ok_or(EngineError::NotFound)?;
        let texts: Vec<u32> = info
            .streams
            .iter()
            .filter(|s| s.kind == Some(StreamKind::Subtitle))
            .filter(|s| s.codec.as_deref().is_some_and(subs::is_text_codec))
            .map(|s| s.idx)
            .collect();
        self.wait_unpaused();
        subs::extract_file(
            &self.ffmpeg,
            &path,
            &folder,
            &texts,
            &self.job_cancel(),
            &self.pause,
        )
        .map_err(|e| EngineError::Io(format!("subtitles: {e}")))
    }

    /// The pre-made HLS ladder of one file (OPT-1): hardware encode, software fallback.
    fn optimize_job(&self, file_id: Id) -> Result<(), EngineError> {
        use engine_domain::FileRepo;
        let Some(o) = &self.opt else {
            return Ok(());
        };
        let f = FileRepo::get(&self.store, file_id)?.ok_or(EngineError::NotFound)?;
        if f.missing_since.is_some() || !usable(&f) {
            return Ok(());
        }
        let path = self.path_of(&f)?;
        self.wait_unpaused();
        o.job(&f, &path, &self.job_cancel(), &self.pause, self.low_io)
    }

    fn trickplay_job(&self, file_id: Id) -> Result<(), EngineError> {
        use engine_domain::FileRepo;
        let f = FileRepo::get(&self.store, file_id)?.ok_or(EngineError::NotFound)?;
        if f.missing_since.is_some() || !usable(&f) {
            return Ok(());
        }
        // Queued before the switch was turned off: nothing to do.
        if !self.options_of_dir(f.dir_id).trickplay {
            return Ok(());
        }
        let path = self.path_of(&f)?;
        let meta = std::fs::metadata(&path).map_err(|e| EngineError::Io(e.to_string()))?;
        let mtime_ns = mtime_ns(&meta);
        let dir = trickplay::set_dir(&self.cache, &f.id.to_string(), trickplay::DEFAULT_WIDTH);
        if trickplay::is_current(&dir, meta.len(), mtime_ns) {
            return Ok(());
        }
        // Without a size or a usable length no ffmpeg run can help: remember it, answer Ok.
        let permanent = |why: &str| {
            tracing::info!(file = %f.id, why, "no trickplay for this file");
            trickplay::mark_failed_why(&dir, meta.len(), mtime_ns, i64::MAX, why);
            Ok(())
        };
        let info = FileRepo::media_info(&self.store, f.id)?.ok_or(EngineError::NotFound)?;
        let Some((w, h)) = video_size(&info) else {
            return permanent("no video size");
        };
        let Some(layout) = trickplay::Layout::new(
            info.duration_ms.unwrap_or(0),
            w,
            h,
            trickplay::DEFAULT_WIDTH,
        ) else {
            return permanent("no layout");
        };
        let root = self.cache.join("trickplay");
        let keep = dir.parent().unwrap_or(&root).to_owned();
        if !trickplay::make_room(&root, &keep, layout.estimate_bytes()) {
            tracing::warn!(file = %f.id, need = layout.estimate_bytes(), "trickplay skipped: the cache has no room");
            trickplay::mark_failed_why(
                &dir,
                meta.len(),
                mtime_ns,
                now_ms() + NO_ROOM_RETRY_MS,
                "no room in the cache",
            );
            return Ok(());
        }
        let limit = Duration::from_secs(3600);
        let gpu = self.gpu_for(&info);
        // A failed run leaves the 24 h mark and ends the job; only a stop retries.
        let Some(_) = trickplay::generate_or_mark(
            &self.ffmpeg,
            self.low_io,
            gpu.as_ref(),
            &path,
            &layout,
            meta.len(),
            mtime_ns,
            &dir,
            limit,
            &self.job_cancel(),
            &self.pause,
            now_ms(),
            NO_ROOM_RETRY_MS,
        )?
        else {
            return Ok(());
        };
        let used = trickplay::used_bytes(&root);
        trickplay::evict_lru(&root, trickplay::cap_bytes(&root, used), &keep);
        if !trickplay::fits(&root) {
            // Everything else is gone and this set alone breaks the rule.
            tracing::warn!(file = %f.id, "trickplay dropped: the set does not fit the cache");
            let _ = std::fs::remove_dir_all(&dir);
            trickplay::mark_failed_why(
                &dir,
                meta.len(),
                mtime_ns,
                now_ms() + NO_ROOM_RETRY_MS,
                "no room in the cache",
            );
        }
        Ok(())
    }

    /// The graphics chip for a file, when the test at start proved that it decodes this video. No
    /// test result yet (first start) means the CPU.
    fn gpu_for(&self, info: &Tier1Info) -> Option<trickplay::Gpu> {
        let v = info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video))?;
        let hw = engine_ffmpeg::cached(&self.ffmpeg, Path::new("/dev/dri"), &self.cache).ok()?;
        let ten_bit = v.bit_depth.is_some_and(|b| b > 8);
        trickplay::Gpu::for_source(&hw, v.codec.as_deref()?, ten_bit)
    }

    fn segments_job(&self, item_id: Id, has_fp: bool) -> Result<(), EngineError> {
        use engine_domain::{FileRepo, ItemRepo};
        let row = ItemRepo::by_id(&self.store, item_id)?.ok_or(EngineError::NotFound)?;
        if !self.options_of(row.library_id).intro_detection {
            return Ok(());
        }
        // The first part of a film in several files.
        let Some(file) = row
            .files
            .iter()
            .filter(|f| usable(f) && f.missing_since.is_none())
            .min_by_key(|f| f.part_no)
        else {
            return Ok(());
        };
        let path = self.path_of(file)?;
        let info = FileRepo::media_info(&self.store, file.id)?;
        let duration_s = info.as_ref().and_then(|i| i.duration_ms).unwrap_or(0) / 1000;

        // Stage 0: chapters.
        self.wait_unpaused();
        let mut cmd = if self.low_io {
            let mut c = std::process::Command::new("ionice");
            c.args(["-c", "3"]).arg(&self.ffprobe);
            c
        } else {
            std::process::Command::new(&self.ffprobe)
        };
        engine_ffmpeg::proc::clean_env(&mut cmd);
        cmd.args(engine_media::FfprobeProbe::probe_args(&path));
        // No answer (the share is gone, the disk still wakes up) is not "no chapters": the job
        // fails and is tried again, and what an older run found stays.
        let out = engine_ffmpeg::keyframes::run_capped(
            &mut cmd,
            Duration::from_secs(60),
            engine_media::MAX_PROBE_JSON,
        )
        .ok_or_else(|| EngineError::Io("ffprobe chapters failed".into()))?;
        let parsed = engine_media::parse_chapters(&out);
        // The chapter marks also feed `Chapters` in the Jellyfin item DTO.
        let marks: Vec<(i64, Option<String>)> = parsed
            .iter()
            .map(|c| (c.start_ms, c.title.clone()))
            .collect();
        if let Err(e) = FileRepo::set_chapters(&self.store, file.id, &marks) {
            tracing::debug!(error = %e, "chapter marks not stored");
        }
        let ch: Vec<_> = parsed
            .into_iter()
            .map(|c| (c.title, c.start_ms, c.end_ms))
            .collect();
        let dur_ms = info.as_ref().and_then(|i| i.duration_ms).unwrap_or(0);
        let mut chapter = segments::from_chapters(&ch);
        chapter.retain(|(k, s, _)| segments::plausible_position(*k, *s, dur_ms));
        let to_rows = |v: &[(SegmentKind, i64, i64)], conf: u8| -> Vec<MediaSegment> {
            v.iter()
                .map(|(k, s, e)| MediaSegment {
                    id: engine_db::ids::new_id(),
                    item_id,
                    kind: *k,
                    start_ms: *s,
                    end_ms: *e,
                    source: SegmentSource::Chapter,
                    confidence: conf,
                })
                .collect()
        };

        // Stage 1: fingerprints across the episodes of the season.
        if has_fp && row.kind == ItemKind::Episode && duration_s > 0 {
            let found =
                self.fingerprint_stage(&row, &path, file.id, duration_s as u32, &chapter)?;
            // A search that was stopped, or whose file went away, found nothing out.
            if self.job_cancel().load(Ordering::SeqCst) || !can_read(&path) {
                return Err(EngineError::Io("intro search was cut off".into()));
            }
            // Alone in its season there was nothing to compare with. Version 0 says so, and the
            // next episode's search sends this one back to the queue.
            let version = if found.is_some() { RULE_VERSION } else { 0 };
            let rows: Vec<MediaSegment> = found
                .unwrap_or_default()
                .into_iter()
                .map(|(k, s, e)| MediaSegment {
                    id: engine_db::ids::new_id(),
                    item_id,
                    kind: k,
                    start_ms: s,
                    end_ms: e,
                    source: SegmentSource::Fingerprint,
                    confidence: 80,
                })
                .collect();
            SegmentRepo::replace(
                &self.store,
                item_id,
                SegmentSource::Fingerprint,
                version,
                rows,
            )?;
            if version == RULE_VERSION {
                self.requeue_lone_episodes(&row)?;
            }
        }
        // Last: this run is what the enqueue pass asks for.
        SegmentRepo::replace(
            &self.store,
            item_id,
            SegmentSource::Chapter,
            RULE_VERSION,
            to_rows(&chapter, 95),
        )?;
        Ok(())
    }

    /// Queues the episodes of this season whose search ran before there was a second episode.
    fn requeue_lone_episodes(&self, row: &ItemRow) -> Result<(), EngineError> {
        for s in self.other_episodes(row)? {
            let version = |source| SegmentRepo::rule_version(&self.store, s.id, source);
            if version(SegmentSource::Chapter)? == RULE_VERSION
                && version(SegmentSource::Fingerprint)? < RULE_VERSION
            {
                let mut spec = JobSpec::new(JobKind::Segments, s.id.to_string());
                spec.priority = 1;
                JobRepo::enqueue(&self.store, spec, now_ms())?;
            }
        }
        Ok(())
    }

    /// The other episodes of the same season that are there.
    fn other_episodes(&self, row: &ItemRow) -> Result<Vec<ItemRow>, EngineError> {
        use engine_domain::ItemRepo;
        let Some(parent) = row.parent_id else {
            return Ok(Vec::new());
        };
        let q = ItemQuery {
            parent: Some(parent),
            kinds: vec![ItemKind::Episode],
            limit: 200,
            ..ItemQuery::default()
        };
        Ok(ItemRepo::query(&self.store, &q)?
            .items
            .into_iter()
            .filter(|s| s.id != row.id && s.missing_since.is_none())
            .collect())
    }

    /// `None`: no other episode of the season can be read, so nothing was searched.
    fn fingerprint_stage(
        &self,
        row: &ItemRow,
        path: &Path,
        file_id: Id,
        duration_s: u32,
        chapter: &[Part],
    ) -> Result<Option<Vec<Part>>, EngineError> {
        use engine_domain::FileRepo;
        let sibs = self.other_episodes(row)?;
        // (item key, file path, file id, duration) of the partners we can read.
        let mut partners: Vec<(Id, PathBuf, Id, u32)> = Vec::new();
        for s in &sibs {
            if partners.len() >= MAX_SIBLINGS {
                break;
            }
            if let Some(f) = s
                .files
                .iter()
                .find(|f| usable(f) && f.missing_since.is_none())
                && let Ok(p) = self.path_of(f)
                && let Some(d) =
                    FileRepo::media_info(&self.store, f.id)?.and_then(|i| i.duration_ms)
            {
                partners.push((s.id, p, f.id, u32::try_from(d / 1000).unwrap_or(0)));
            }
        }
        if partners.is_empty() {
            return Ok(None);
        }
        let mut out: Vec<Part> = Vec::new();
        let have = |k: SegmentKind| chapter.iter().any(|c| c.0 == k);
        // Start windows find the intro, end windows the outro; the window grows only on a miss.
        for (kind, at_end) in [(SegmentKind::Intro, false), (SegmentKind::Outro, true)] {
            if have(kind) {
                continue;
            }
            for (len_start, len_end) in FP_WINDOWS {
                let len = if at_end { len_end } else { len_start };
                let window = |dur: u32| -> (u32, u32) {
                    if at_end {
                        let l = len.min(dur);
                        (dur - l, l)
                    } else {
                        (0, len.min(dur))
                    }
                };
                let mut eps: segments::SeasonFps<u8> = Vec::new();
                let (from, l) = window(duration_s);
                let Some(me) = self.cached_fp(path, file_id, from, l) else {
                    break;
                };
                eps.push((0, me));
                let mut offsets = vec![from];
                for (n, (_, p, fid, d)) in partners.iter().enumerate() {
                    let (pf, pl) = window(*d);
                    if let Some(fp) = self.cached_fp(p, *fid, pf, pl) {
                        eps.push((u8::try_from(n + 1).unwrap_or(u8::MAX), fp));
                        offsets.push(pf);
                    }
                }
                if let Some((st, en, _)) = segments::detect_season(&eps).get(&0) {
                    let base = f64::from(offsets[0]);
                    out.push((
                        kind,
                        ((base + st) * 1000.0) as i64,
                        ((base + en) * 1000.0) as i64,
                    ));
                    break;
                }
            }
        }
        Ok(Some(out))
    }

    /// A window's fingerprint from `<cache>/fp/` or computed (and kept: ~1 KB per minute). The
    /// name carries the file's size and mtime, so a replaced file never reads an old print, and the
    /// rule version, so new rules never read a print of the old ones.
    fn cached_fp(&self, path: &Path, file: Id, from: u32, len: u32) -> Option<Vec<u32>> {
        let dir = self.cache.join("fp");
        let meta = std::fs::metadata(path).ok()?;
        let name = dir.join(format!(
            "{file}-{}-{}-{from}-{len}-r{RULE_VERSION}.bin",
            meta.len(),
            mtime_ns(&meta)
        ));
        // Empty or not whole numbers: cut off by a full disk or a power cut.
        if let Ok(b) = std::fs::read(&name)
            && !b.is_empty()
            && b.len().is_multiple_of(4)
        {
            return Some(segments::parse_raw(&b));
        }
        self.wait_unpaused();
        let fp = segments::fingerprint(
            &self.ffmpeg,
            self.low_io,
            path,
            from,
            len,
            &self.job_cancel(),
            &self.pause,
        )?;
        if std::fs::create_dir_all(&dir).is_ok() {
            let bytes: Vec<u8> = fp.iter().flat_map(|v| v.to_le_bytes()).collect();
            let tmp = name.with_extension("tmp");
            let whole = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &name));
            if whole.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            let used = trickplay::used_bytes(&dir);
            let cap = trickplay::cap_bytes(&dir, used).min(FP_CACHE_MAX);
            trickplay::evict_oldest_files(&dir, cap);
        }
        Some(fp)
    }
}

/// Where one file stands with its trickplay set.
enum TpState {
    Done,
    Failed(String),
    Todo,
}

fn usable(f: &FileRow) -> bool {
    f.kind == engine_domain::FileKind::Video
        && f.missing_since.is_none()
        && f.unreadable_since.is_none()
}

/// The file can be read right now (an unplugged share answers the open or the first read with an
/// error).
fn can_read(path: &Path) -> bool {
    use std::io::Read;
    std::fs::File::open(path).is_ok_and(|mut f| f.read(&mut [0; 1]).is_ok())
}

fn video_size(i: &Tier1Info) -> Option<(u32, u32)> {
    i.streams
        .iter()
        .find(|s| s.kind == Some(StreamKind::Video))
        .and_then(|s| Some((s.width?, s.height?)))
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    m.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{Clock, FakeClock};
    use engine_db::DbOptions;
    use engine_domain::{
        Confidence, DirRef, DirRepo, FileKind, FileUpsert, ItemUpsert, LibraryKind, LibraryOptions,
        LibraryRepo, NewLibrary,
    };

    fn worker(store: Store, cache: PathBuf) -> Worker {
        let clock = Arc::new(FakeClock::new(1_800_000_000));
        let gate = Gate::new(
            crate::gate::Window::DEFAULT,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Box::new(|_| 0),
            Arc::new(AtomicBool::new(true)),
        );
        Worker {
            store,
            ffmpeg: PathBuf::from("ffmpeg"),
            ffprobe: PathBuf::from("ffprobe"),
            cache,
            stop: Arc::new(AtomicBool::new(false)),
            trickplay: true,
            segments: true,
            subtitles: false,
            keyframes: false,
            chapter_images: true,
            chapter_todo: Mutex::default(),
            indexed: Mutex::default(),
            low_io: false,
            opt: None,
            pause: gate.run_flag(),
            gate,
            wd: Watchdog::new(clock),
            job_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            tasks: None,
        }
    }

    /// One library with one movie file; returns the library id and the item id.
    fn library_with_movie(store: &Store, root: &Path, name: &str) -> (Id, Id) {
        let lib = LibraryRepo::create(
            store,
            NewLibrary {
                name: name.into(),
                kind: LibraryKind::Movies,
                roots: vec![root.to_path_buf()],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap();
        let dref = DirRef {
            library: lib.id,
            abs_path: root.to_path_buf(),
        };
        DirRepo::upsert(store, &dref, None, 1, 1, 0, 1).unwrap();
        let ids = engine_domain::ItemRepo::upsert_batch(
            store,
            vec![ItemUpsert {
                library: lib.id,
                kind: ItemKind::Movie,
                parent: None,
                existing: None,
                logical_key: format!("movie:{name}"),
                content_key: format!("ck:{name}"),
                title: name.into(),
                original_title: None,
                sort_title: name.to_lowercase(),
                year: Some(2001),
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![FileUpsert {
                    dir: dref,
                    name: format!("{name}.mkv"),
                    size: 1,
                    mtime_ns: 1,
                    created_ms: None,
                    inode: None,
                    kind: FileKind::Video,
                    part_no: None,
                    version_label: None,
                    probe_tier: 0,
                    media: None,
                    existing_file: None,
                }],
            }],
        )
        .unwrap();
        (lib.id, ids[0])
    }

    fn queued(store: &Store, kind: JobKind) -> bool {
        JobRepo::claim(store, kind, now_ms(), LEASE_MS)
            .unwrap()
            .is_some()
    }

    #[test]
    fn library_switches_decide_which_background_work_is_queued() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (a, item) = library_with_movie(&store, &tmp.path().join("a"), "A");
        // Its chapters are known; without them the pictures wait for the segments job.
        let file = first_file(&store, item).id;
        engine_domain::FileRepo::set_chapters(&store, file, &[(0, None)]).unwrap();
        let w = worker(store.clone(), tmp.path().join("cache"));
        // Defaults: nothing to configure, everything is queued.
        w.enqueue_pass();
        assert!(queued(&store, JobKind::Trickplay));
        assert!(queued(&store, JobKind::Segments));
        assert_eq!(w.chapter_todo.lock().unwrap().len(), 1);
        // Switched off for the library: a fresh pass queues none of the three.
        let store2 = Store::open(&tmp.path().join("e2.db"), DbOptions::default()).unwrap();
        let (b, _) = library_with_movie(&store2, &tmp.path().join("b"), "B");
        LibraryRepo::set_options(
            &store2,
            b,
            None,
            None,
            LibraryOptions {
                trickplay: false,
                intro_detection: false,
                chapter_images: false,
                ..Default::default()
            },
        )
        .unwrap();
        let w2 = worker(store2.clone(), tmp.path().join("cache2"));
        w2.enqueue_pass();
        assert!(!queued(&store2, JobKind::Trickplay));
        assert!(!queued(&store2, JobKind::Segments));
        assert!(w2.chapter_todo.lock().unwrap().is_empty());
        let _ = a;
    }

    #[test]
    fn trickplay_stats_count_one_made_one_failed_and_the_rest_as_todo() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, made) = library_with_movie(&store, &tmp.path().join("a"), "Made");
        let (_, bad) = library_with_movie(&store, &tmp.path().join("b"), "Bad");
        let (_, wait) = library_with_movie(&store, &tmp.path().join("c"), "Wait");
        let w = worker(store.clone(), tmp.path().join("cache"));
        let file_of = |item: Id| {
            engine_domain::ItemRepo::by_id(&store, item)
                .unwrap()
                .unwrap()
                .files[0]
                .clone()
        };
        let dir_of =
            |f: &FileRow| trickplay::set_dir(&w.cache, &f.id.to_string(), trickplay::DEFAULT_WIDTH);
        let (fm, fb, _) = (file_of(made), file_of(bad), file_of(wait));
        let info = trickplay::Info {
            width: 320,
            height: 180,
            tile_width: 10,
            tile_height: 10,
            thumbnail_count: 20,
            interval_ms: 10_000,
            bandwidth: 1,
            size: fm.size,
            mtime_ns: fm.mtime_ns,
        };
        std::fs::create_dir_all(dir_of(&fm)).unwrap();
        std::fs::write(
            dir_of(&fm).join("info.json"),
            serde_json::to_vec(&info).unwrap(),
        )
        .unwrap();
        trickplay::mark_failed_why(
            &dir_of(&fb),
            fb.size,
            fb.mtime_ns,
            i64::MAX,
            "no video size",
        );
        let st = w.trickplay_stats();
        assert_eq!((st.done, st.todo, st.failed), (1, 1, 1));
        assert_eq!(st.failures.len(), 1);
        assert_eq!(st.failures[0].title, "Bad");
        assert_eq!(st.failures[0].reason, "no video size");
        assert_eq!(
            st.failures[0].reason_text,
            "Die Datei hat kein lesbares Videobild."
        );
        // The enqueue pass queues only the waiting file, not the made or failed ones.
        w.enqueue_pass();
        assert!(queued(&store, JobKind::Trickplay));
        assert!(!queued(&store, JobKind::Trickplay));
    }

    /// A stand-in for ffmpeg or ffprobe. A process of its own writes it: a file open for writing
    /// here is inherited by whatever another test starts, and then it can not be executed ("Text
    /// file busy").
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        let ok = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(format!("#!/bin/sh\n{body}\n"))
            .arg(&p)
            .status();
        assert!(ok.unwrap().success());
        p
    }

    /// Episode `n` of season 1 of one series, 20 minutes long, with its file on the disk. The
    /// first call makes the series and the season; later ones hang on to `season`.
    fn episode(store: &Store, root: &Path, lib: Id, season: Option<Id>, n: u32) -> (Id, Id) {
        use engine_domain::{Numbers, ParentRef};
        let up = |kind, parent, key: String, numbers, files| ItemUpsert {
            library: lib,
            kind,
            parent,
            existing: None,
            logical_key: format!("series:show{key}"),
            content_key: format!("ck:show{key}"),
            title: format!("Show{key}"),
            original_title: None,
            sort_title: format!("show{key}"),
            year: None,
            premiere_at: None,
            numbers,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files,
        };
        let numbers = |episode| {
            Some(Numbers {
                season: Some(1),
                episode,
                ..Numbers::default()
            })
        };
        let name = format!("Show S01E0{n}.mkv");
        std::fs::write(root.join(&name), b"x").unwrap();
        let file = FileUpsert {
            dir: DirRef {
                library: lib,
                abs_path: root.to_path_buf(),
            },
            name,
            size: 1,
            mtime_ns: 1,
            created_ms: None,
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 1,
            media: Some(Tier1Info {
                container: "matroska".into(),
                duration_ms: Some(1_200_000),
                ..Tier1Info::default()
            }),
            existing_file: None,
        };
        let mut batch = Vec::new();
        let parent = if let Some(id) = season {
            ParentRef::Existing(id)
        } else {
            batch.push(up(ItemKind::Series, None, String::new(), None, vec![]));
            batch.push(up(
                ItemKind::Season,
                Some(ParentRef::InBatch(0)),
                "/s1".into(),
                numbers(None),
                vec![],
            ));
            ParentRef::InBatch(1)
        };
        batch.push(up(
            ItemKind::Episode,
            Some(parent),
            format!("/s1/e{n}"),
            numbers(Some(n)),
            vec![file],
        ));
        let ids = engine_domain::ItemRepo::upsert_batch(store, batch).unwrap();
        (
            season.unwrap_or_else(|| ids[1]),
            ids.last().copied().unwrap(),
        )
    }

    fn run_of(store: &Store, item: Id, source: SegmentSource) -> u32 {
        SegmentRepo::rule_version(store, item, source).unwrap()
    }

    #[test]
    fn a_probe_that_failed_does_not_count_as_a_file_without_an_intro() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("a");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("A.mkv"), b"x").unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, item) = library_with_movie(&store, &root, "A");
        // An older run found an intro.
        let old = MediaSegment {
            id: engine_db::ids::new_id(),
            item_id: item,
            kind: SegmentKind::Intro,
            start_ms: 0,
            end_ms: 60_000,
            source: SegmentSource::Chapter,
            confidence: 95,
        };
        SegmentRepo::replace(
            &store,
            item,
            SegmentSource::Chapter,
            RULE_VERSION - 1,
            vec![old],
        )
        .unwrap();
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        w.ffprobe = script(tmp.path(), "ffprobe", "exit 1");
        assert!(w.segments_job(item, false).is_err());
        assert!(run_of(&store, item, SegmentSource::Chapter) < RULE_VERSION);
        assert_eq!(SegmentRepo::list(&store, item).unwrap().len(), 1);
        // The next run, with the file back, is a normal one.
        w.ffprobe = script(tmp.path(), "ffprobe2", r#"echo '{"chapters":[]}'"#);
        w.segments_job(item, false).unwrap();
        assert_eq!(run_of(&store, item, SegmentSource::Chapter), RULE_VERSION);
    }

    #[test]
    fn a_stopped_intro_search_is_done_again_later() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("a");
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (lib, _) = library_with_movie(&store, &root, "A");
        let (season, _) = episode(&store, &root, lib, None, 1);
        let (_, second) = episode(&store, &root, lib, Some(season), 2);
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        w.ffprobe = script(tmp.path(), "ffprobe", r#"echo '{"chapters":[]}'"#);
        w.ffmpeg = script(tmp.path(), "ffmpeg", "exit 1");
        // "Abbrechen" on the tasks page, the watchdog or a shutdown.
        w.job_cancel().store(true, Ordering::SeqCst);
        assert!(w.segments_job(second, true).is_err());
        assert_eq!(run_of(&store, second, SegmentSource::Chapter), 0);
        assert_eq!(run_of(&store, second, SegmentSource::Fingerprint), 0);
    }

    #[test]
    fn the_first_episode_is_looked_at_again_when_the_second_one_comes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("a");
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (lib, _) = library_with_movie(&store, &root, "A");
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        w.ffprobe = script(tmp.path(), "ffprobe", r#"echo '{"chapters":[]}'"#);
        w.ffmpeg = script(tmp.path(), "ffmpeg", "printf abcdefgh");
        // Alone there is nothing to compare with: no search took place.
        let (season, first) = episode(&store, &root, lib, None, 1);
        w.segments_job(first, true).unwrap();
        assert_eq!(run_of(&store, first, SegmentSource::Fingerprint), 0);
        // Next week the second episode arrives and is searched; now the first one can be too.
        let (_, second) = episode(&store, &root, lib, Some(season), 2);
        w.segments_job(second, true).unwrap();
        assert_eq!(
            run_of(&store, second, SegmentSource::Fingerprint),
            RULE_VERSION
        );
        let job = JobRepo::claim(&store, JobKind::Segments, now_ms(), LEASE_MS)
            .unwrap()
            .unwrap();
        assert_eq!(job.spec.key, first.to_string());
        JobRepo::complete(&store, job.id, now_ms()).unwrap();
        w.segments_job(first, true).unwrap();
        assert_eq!(
            run_of(&store, first, SegmentSource::Fingerprint),
            RULE_VERSION
        );
        // And that is the end of it: the two do not send each other back to the queue.
        assert!(!queued(&store, JobKind::Segments));
    }

    fn first_file(store: &Store, item: Id) -> FileRow {
        engine_domain::ItemRepo::by_id(store, item)
            .unwrap()
            .unwrap()
            .files[0]
            .clone()
    }

    #[test]
    fn chapter_pictures_wait_until_the_chapters_are_known() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("a");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("A.mkv"), b"x").unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, item) = library_with_movie(&store, &root, "A");
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        w.ffprobe = script(tmp.path(), "ffprobe", r#"echo '{"chapters":[]}'"#);
        let f = first_file(&store, item);
        // A new title: the segments job, which reads the chapters, has not run yet.
        w.chapters_job(item, f.id).unwrap();
        assert!(!w.has_chapter_images(&f), "marked as done without a look");
        // It ran and there are none: now the file is done.
        w.segments_job(item, false).unwrap();
        w.chapters_job(item, f.id).unwrap();
        assert!(w.has_chapter_images(&f));
    }

    /// Two versions of a film, and one is gone: the work is for the one that is there.
    #[test]
    fn a_version_that_is_gone_gets_no_work() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let root = tmp.path().join("a");
        let (lib, item) = library_with_movie(&store, &root, "A");
        let up = FileUpsert {
            dir: DirRef {
                library: lib,
                abs_path: root,
            },
            name: "A 2160p.mkv".into(),
            size: 2,
            mtime_ns: 2,
            created_ms: None,
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 0,
            media: None,
            existing_file: None,
        };
        let row = engine_domain::ItemRepo::by_id(&store, item)
            .unwrap()
            .unwrap();
        engine_domain::ItemRepo::upsert_batch(
            &store,
            vec![ItemUpsert {
                library: lib,
                kind: ItemKind::Movie,
                parent: None,
                existing: Some(item),
                logical_key: row.logical_key,
                content_key: row.content_key,
                title: row.title,
                original_title: None,
                sort_title: "a".into(),
                year: Some(2001),
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![up],
            }],
        )
        .unwrap();
        let files = engine_domain::ItemRepo::by_id(&store, item)
            .unwrap()
            .unwrap()
            .files;
        assert_eq!(files.len(), 2);
        // Whichever the lists name first.
        engine_domain::FileRepo::mark_missing(&store, files[0].id, 5).unwrap();
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        w.segments = false;
        w.enqueue_pass();
        assert_eq!(*w.chapter_todo.lock().unwrap(), [(item, files[1].id)]);
        let job = JobRepo::claim(&store, JobKind::Trickplay, now_ms(), LEASE_MS)
            .unwrap()
            .unwrap();
        assert_eq!(job.spec.key, files[1].id.to_string());
        assert!(!queued(&store, JobKind::Trickplay), "only this one");
    }

    /// Every pass would take each title of a large new library out of the list again for nothing.
    #[test]
    fn a_title_without_known_chapters_is_not_queued_for_chapter_pictures() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, item) = library_with_movie(&store, &tmp.path().join("a"), "A");
        let w = worker(store.clone(), tmp.path().join("cache"));
        w.enqueue_pass();
        assert!(w.chapter_todo.lock().unwrap().is_empty());
        // The segments job looked and found none: the file gets its mark.
        SegmentRepo::replace(&store, item, SegmentSource::Chapter, RULE_VERSION, vec![]).unwrap();
        w.enqueue_pass();
        assert_eq!(w.chapter_todo.lock().unwrap().len(), 1);
        // Nobody looks for chapters: nothing to wait for.
        let store2 = Store::open(&tmp.path().join("e2.db"), DbOptions::default()).unwrap();
        library_with_movie(&store2, &tmp.path().join("b"), "B");
        let mut w2 = worker(store2, tmp.path().join("cache2"));
        w2.segments = false;
        w2.enqueue_pass();
        assert_eq!(w2.chapter_todo.lock().unwrap().len(), 1);
    }

    #[test]
    fn chapter_pictures_are_tried_again_when_the_file_went_away() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("a");
        std::fs::create_dir_all(&root).unwrap();
        let film = root.join("A.mkv");
        std::fs::write(&film, b"x").unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, item) = library_with_movie(&store, &root, "A");
        let f = first_file(&store, item);
        engine_domain::FileRepo::set_chapters(&store, f.id, &[(0, None), (60_000, None)]).unwrap();
        let mut w = worker(store.clone(), tmp.path().join("cache"));
        // The share goes away while the pictures are made.
        w.ffmpeg = script(
            tmp.path(),
            "ffmpeg",
            &format!("rm -f '{}'; exit 1", film.display()),
        );
        assert!(w.chapters_job(item, f.id).is_err());
        assert!(!w.has_chapter_images(&f));
        // A chapter that ffmpeg can not read in a file that is there is skipped, as before.
        std::fs::write(&film, b"x").unwrap();
        w.ffmpeg = script(tmp.path(), "ffmpeg2", "exit 1");
        w.chapters_job(item, f.id).unwrap();
        assert!(w.has_chapter_images(&f));
    }

    #[test]
    fn a_cut_off_sound_print_is_made_again() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let film = tmp.path().join("film.mkv");
        std::fs::write(&film, b"x").unwrap();
        let mut w = worker(store, tmp.path().join("cache"));
        w.ffmpeg = script(tmp.path(), "ffmpeg", "printf abcdefgh");
        let id = Id::from_bytes([7; 16]);
        assert_eq!(w.cached_fp(&film, id, 0, 60).unwrap().len(), 2);
        let kept: Vec<PathBuf> = std::fs::read_dir(tmp.path().join("cache/fp"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(kept.len(), 1, "no temp file stays: {kept:?}");
        // What a power cut or a full disk leaves behind.
        for broken in [&b""[..], &b"abcdef"[..]] {
            std::fs::write(&kept[0], broken).unwrap();
            assert_eq!(w.cached_fp(&film, id, 0, 60).unwrap().len(), 2);
            assert_eq!(std::fs::read(&kept[0]).unwrap(), b"abcdefgh");
        }
    }
}
