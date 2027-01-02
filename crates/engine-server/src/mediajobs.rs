//! Background jobs after a scan: trickplay sheets and media segments (ZIELE 2a, 2b). One worker
//! thread, concurrency 1, `nice 19` (children inherit it) and `ionice -c3` when that tool exists.
//! Heavy work follows the [`Gate`]: night window, new titles by day, and a full stop while
//! anyone plays (the running ffmpeg is paused with SIGSTOP).
//! Intros and credits of new episodes have a second thread that works at any hour ([`intros`]).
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
use engine_scan::Drives;

use crate::config::Config;
use crate::gate::{Gate, Permit, Role};
use crate::tasks::TaskBoard;
use crate::watchdog::Watchdog;
use engine_api_jellyfin::tasks::{TaskFailure, TaskStats};

mod intros;

const ENQUEUE_EVERY: Duration = Duration::from_secs(300);
/// A disk that gives no answer for this long is offline, as for the scanner; one that sleeps needs
/// about ten seconds.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);
/// The longest silence of the intro worker: ten minutes of a 4K film at the slowest reading speed
/// take less than half of it.
const INTRO_SILENCE_SECS: u64 = 45 * 60;
/// A title on a drive that does not answer is tried again after this time.
const OFFLINE_RETRY_MS: i64 = 10 * 60_000;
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
/// 4: compared with the nearest episodes instead of the first ones, and long credits are found.
pub const RULE_VERSION: u32 = 4;
/// Part of a print's file name: bumped when ffmpeg is asked for another kind of print.
const PRINT_VERSION: u32 = 3;
/// What a part of an episode is, its start and its end in milliseconds.
type Part = (SegmentKind, i64, i64);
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

/// `SWIFTLY_TRICKPLAY`, `SWIFTLY_SEGMENTS`, `SWIFTLY_SUBTITLES`, `SWIFTLY_KEYFRAMES` and
/// `SWIFTLY_CHAPTER_IMAGES` switch a job off with any word for no; all are on by default.
pub fn enabled(name: &str) -> bool {
    is_on(std::env::var(name).ok().as_deref())
}

fn is_on(said: Option<&str>) -> bool {
    said.and_then(crate::config::yes_or_no) != Some(false)
}

#[allow(clippy::too_many_arguments)]
pub fn start(
    store: Store,
    cfg: &Config,
    wd: Watchdog,
    gate: Arc<Gate>,
    health: engine_api_swiftly::HealthBoard,
    opt: Option<Arc<crate::optimize::Optimizer>>,
    tasks: Option<TaskBoard>,
    plays: Option<tokio::sync::broadcast::Receiver<engine_domain::Event>>,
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
        real_roots: Mutex::default(),
        low_io: which("ionice"),
        opt,
        tasks,
        pause: gate.run_flag(),
        gate: Arc::clone(&gate),
        wd,
        job_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        role: Role::Night,
        drives: Arc::new(Drives::new(ANSWER_WITHIN)),
        last_try: AtomicBool::new(false),
        timed_out: AtomicBool::new(false),
        first_pass_delay: FIRST_PASS_DELAY,
    };
    if let Err(e) = w.spawn(plays) {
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
                for role in Role::ALL {
                    gate.set_hung(role, wd2.hangs(role));
                }
                let paused = gate.tick();
                engine_ffmpeg::proc::set_read_share(gate.read_share());
                wd2.set_paused(paused);
                for role in Role::ALL {
                    wd2.set_held(role, gate.is_held(role));
                }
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
    // Seconds per episode; the two behind it read whole files and take weeks in a large library.
    "segments",
    "subtitles",
    "trickplay",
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
    /// Library folders and where they really are.
    real_roots: Mutex<std::collections::HashMap<PathBuf, PathBuf>>,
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
    role: Role,
    /// A disk or a share that hangs is given up after a while, with the job that needs it.
    drives: Arc<Drives>,
    /// The job that runs is not tried again: it keeps what it finds, also when a file can not be
    /// read to its end.
    last_try: AtomicBool,
    /// The watchdog ended the last job of this worker, not a person.
    timed_out: AtomicBool,
    first_pass_delay: Duration,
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
    /// Starts the threads: this worker, and the one for the intros of new episodes.
    fn spawn(
        self,
        plays: Option<tokio::sync::broadcast::Receiver<engine_domain::Event>>,
    ) -> std::io::Result<Vec<std::thread::JoinHandle<()>>> {
        let thread = |name: &str| std::thread::Builder::new().name(name.into());
        let mut running = Vec::new();
        // These workers are the only ones on this database: a job still marked running was cut off
        // by the last stop (a restart) and waited out its whole 2 h lease before.
        match JobRepo::requeue_expired(&self.store, i64::MAX) {
            Ok(n) if n > 0 => {
                tracing::info!(jobs = n, "jobs cut off by the last stop are queued again")
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "cut-off jobs could not be queued again"),
        }
        let w = self.second(Role::Day, self.gate.day_flag());
        running.push(thread("mediajobs-new").spawn(move || w.run_day())?);
        if self.segments {
            let w = self.second(Role::Intros, self.gate.intro_flag());
            running.push(thread("mediajobs-intros").spawn(move || w.run_intros(plays))?);
        }
        running.push(thread("mediajobs").spawn(move || self.run())?);
        Ok(running)
    }

    /// The same worker with a pause flag and a cancel flag of its own.
    fn second(&self, role: Role, pause: Arc<AtomicBool>) -> Worker {
        Worker {
            store: self.store.clone(),
            ffmpeg: self.ffmpeg.clone(),
            ffprobe: self.ffprobe.clone(),
            cache: self.cache.clone(),
            stop: Arc::clone(&self.stop),
            chapter_todo: Mutex::default(),
            indexed: Mutex::default(),
            real_roots: Mutex::default(),
            opt: self.opt.clone(),
            tasks: self.tasks.clone(),
            gate: Arc::clone(&self.gate),
            pause,
            wd: self.wd.clone(),
            job_cancel: Mutex::default(),
            role,
            drives: Arc::clone(&self.drives),
            last_try: AtomicBool::new(false),
            timed_out: AtomicBool::new(false),
            ..*self
        }
    }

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
        let mut last_enqueue: Option<std::time::Instant> = None;
        let mut searched = false;
        self.sleep(self.first_pass_delay);
        while !self.stop.load(Ordering::SeqCst) {
            let did_one = match self.gate.permit() {
                Permit::Hold | Permit::NewOnly => false,
                // The last new title of the day comes to its end first.
                _ if self.gate.is_busy() || self.gate.has_day_job() => false,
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
                    self.next_work(has_fp, &mut searched)
                }
            };
            self.gate.set_night_job(false);
            if !did_one {
                self.sleep(IDLE_TICK);
            }
        }
    }

    /// New titles outside the night window, one after the other.
    fn run_day(self) {
        crate::gate::lower_priority();
        let mut last_enqueue: Option<std::time::Instant> = None;
        let mut last_stats: Option<std::time::Instant> = None;
        self.sleep(self.first_pass_delay);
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
                Permit::Hold | Permit::Any => false,
                _ if self.gate.is_busy() => false,
                Permit::NewOnly => match self.gate.take_new() {
                    Some(item) => {
                        self.new_title(item);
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
            if !did_one {
                self.sleep(IDLE_TICK);
            }
        }
    }

    /// The next piece of the night. After one search for intros (`searched`) comes something else:
    /// a new rule for them goes through the whole library, and that takes weeks in a large one.
    fn next_work(&self, has_fp: bool, searched: &mut bool) -> bool {
        let mut order = self.gate.order(&NIGHT_ORDER);
        if *searched && !self.gate.run_now_active() {
            order.sort_by_key(|k| *k == "segments");
        }
        let done = order.into_iter().find(|key| self.step(key, has_fp));
        *searched = done == Some("segments");
        done.is_some()
    }

    /// One piece of work of a media task; false when nothing waits or its drive does not answer.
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
    fn new_title(&self, item_id: Id) {
        use engine_domain::ItemRepo;
        let Ok(Some(row)) = ItemRepo::by_id(&self.store, item_id) else {
            return;
        };
        if !matches!(row.kind, ItemKind::Movie | ItemKind::Episode) || row.missing_since.is_some() {
            return;
        }
        tracing::info!(item = %item_id, "new title: background work now, outside the night window");
        let opts = self.options_of(row.library_id);
        // What the night left halfway goes on there.
        let free = |kind: JobKind, f: &FileRow| {
            !self
                .wd
                .working_on(kind.as_str())
                .contains(&f.id.to_string())
        };
        for f in row.files.iter().filter(|f| usable(f)) {
            if self.keyframes && !self.has_keyframes(f) && free(JobKind::Keyframes, f) {
                self.log_failed(
                    JobKind::Keyframes,
                    &f.id.to_string(),
                    self.guarded(JobKind::Keyframes, &f.id.to_string(), |w| {
                        w.keyframes_job(f.id)
                    }),
                );
            }
            if self.subtitles && !self.has_subtitles(f) && free(JobKind::Subtitles, f) {
                self.log_failed(
                    JobKind::Subtitles,
                    &f.id.to_string(),
                    self.guarded(JobKind::Subtitles, &f.id.to_string(), |w| {
                        w.subtitles_job(f.id)
                    }),
                );
            }
            if self.trickplay
                && opts.trickplay
                && !self.has_trickplay(f)
                && free(JobKind::Trickplay, f)
            {
                self.log_failed(
                    JobKind::Trickplay,
                    &f.id.to_string(),
                    self.guarded(JobKind::Trickplay, &f.id.to_string(), |w| {
                        w.trickplay_job(f.id)
                    }),
                );
            }
        }
        // The intro worker reads the chapters; until it has, the pictures wait for the night.
        if self.chapter_images
            && opts.chapter_images
            && let Some(f) = row.files.iter().find(|f| usable(f))
            && !self.has_chapter_images(f)
            && free(JobKind::Images, f)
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
        // The intro worker says after every piece of sound that it goes on.
        let silence = match self.role {
            Role::Intros => INTRO_SILENCE_SECS,
            Role::Night | Role::Day => (LEASE_MS / 1000) as u64,
        };
        let guard = self.wd.begin_for(self.role, kind.as_str(), key, silence);
        *self.job_cancel.lock().unwrap_or_else(|p| p.into_inner()) = guard.cancel_flag();
        // The Aufgaben page shows this piece of work as the run of its kind.
        let record = self
            .tasks
            .as_ref()
            .zip(task_key(kind))
            .and_then(|(b, k)| b.begin_beside(k, guard.cancel_flag()));
        // The duty cycle (gate) slows every job: the hardware-encoder job too still demuxes and
        // decodes audio on the CPU (40-75 % of a core for a 4K file on a small NAS chip).
        // The other workers always keep to it (`Gate::intro_flag`, `Gate::day_flag`).
        let at_work = |on| match self.role {
            Role::Night => self.gate.set_cpu_bound(on),
            Role::Day => self.gate.set_day_job(on),
            Role::Intros => {}
        };
        at_work(true);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self)))
            .unwrap_or_else(|_| Err(EngineError::Io("job panicked".into())));
        if let Some(rec) = record {
            rec.finish(match &r {
                Ok(()) => Ok(()),
                Err(e) => Err(e.to_string()),
            });
        }
        self.timed_out.store(guard.is_stuck(), Ordering::SeqCst);
        drop(guard);
        at_work(false);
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
        let last = i64::from(job.attempts) >= engine_db::repo::job::MAX_ATTEMPTS;
        self.last_try.store(last, Ordering::SeqCst);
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
            Err(e @ EngineError::Offline { .. }) => {
                // The title is not to blame, and the next ones may lie on the same drive.
                tracing::debug!(kind = kind.as_str(), key = %job.spec.key, error = %e, "media job waits for its drive");
                let later = now_ms() + OFFLINE_RETRY_MS;
                let _ = JobRepo::put_back(&self.store, job.id, &e.to_string(), later);
                return false;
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
        // What is worth most is made first: on a small disk the rest stays without.
        let mut best: Option<Vec<i64>> = None;
        let mut worth = std::collections::HashMap::new();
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
                            let all = best.get_or_insert_with(|| {
                                worth = preview_worth(&self.store);
                                let mut all: Vec<i64> = worth.values().copied().collect();
                                all.sort_unstable();
                                all
                            });
                            let mine = worth.get(&f.id.to_string()).copied().unwrap_or(0);
                            let below = all.partition_point(|w| *w < mine);
                            spec.priority =
                                u8::try_from(1 + 250 * below / all.len().max(1)).unwrap_or(1);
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
        subs::text_bytes(&self.cache.join("subs")) >= subs::CACHE_LIMIT_BYTES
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
        let worked = !matches!(r, Err(EngineError::Offline { .. }));
        self.log_failed(JobKind::Images, &key, r);
        worked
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
                        || !self.can_read(&path)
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

    /// Where a file lies by the database, and the folder of its library. Nothing is opened.
    fn listed_path(&self, f: &FileRow) -> Result<(PathBuf, Vec<PathBuf>, PathBuf), EngineError> {
        use engine_domain::{DirRepo, LibraryRepo};
        let dir = DirRepo::get(&self.store, f.dir_id)?.ok_or(EngineError::NotFound)?;
        let lib = LibraryRepo::get(&self.store, dir.library)?;
        let (path, roots) = (dir.path.join(&f.name), lib.roots);
        let root = roots.iter().find(|r| path.starts_with(r)).unwrap_or(&path);
        let root = root.clone();
        Ok((path, roots, root))
    }

    /// The same path when the folder of the library is reached through a link.
    fn real_path(&self, path: &Path, root: &Path) -> Option<PathBuf> {
        let below = path.strip_prefix(root).ok()?;
        let known = |m: &Mutex<std::collections::HashMap<PathBuf, PathBuf>>| {
            let m = m.lock().unwrap_or_else(|p| p.into_inner());
            m.get(root).cloned()
        };
        let real = match known(&self.real_roots) {
            Some(r) => r,
            None => {
                let at = root.to_path_buf();
                let real = self
                    .drives
                    .ask(root, move || std::fs::canonicalize(at))?
                    .ok()?;
                let mut m = self.real_roots.lock().unwrap_or_else(|p| p.into_inner());
                m.insert(root.to_path_buf(), real.clone());
                real
            }
        };
        Some(real.join(below))
    }

    /// The keyframe index of a file exists in the cache (remembered). An index that is there is found
    /// by what the database says: a restart does not open every file once to ask.
    fn has_keyframes(&self, f: &FileRow) -> bool {
        let known = |m: &Mutex<std::collections::HashSet<(Id, i64)>>| {
            m.lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&(f.id, f.mtime_ns))
        };
        if known(&self.indexed) {
            return true;
        }
        let index = |path: &Path, size, mtime_ns| {
            engine_ffmpeg::keyframes::cached_index(path, size, mtime_ns, &self.cache).is_some()
        };
        let listed = || {
            let (path, _, root) = self.listed_path(f).ok()?;
            let here = index(&path, f.size, f.mtime_ns);
            Some(here || index(&self.real_path(&path, &root)?, f.size, f.mtime_ns))
        };
        let opened = || {
            let path = self.path_of(f).ok()?;
            let meta = std::fs::metadata(&path).ok()?;
            Some(index(&path, meta.len(), mtime_ns(&meta)))
        };
        let have = listed() == Some(true)
            || match opened() {
                Some(have) => have,
                None => return true,
            };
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
        let (path, roots, root) = self.listed_path(f)?;
        let open = move || {
            // Open first, verify the opened handle (no check-then-open window).
            let mut o = engine_core::safefile::open_inside(&path, &roots, None)?;
            // Some disks hang only here.
            let _ = std::io::Read::read(&mut o.file, &mut [0; 1]);
            Ok(o.path)
        };
        self.drives
            .ask(&root, open)
            .unwrap_or(Err(EngineError::Offline { path: root }))
    }

    /// The file can be read right now (an unplugged share answers the open or the first read with
    /// an error, or not at all).
    fn can_read(&self, path: &Path) -> bool {
        use std::io::Read;
        let p = path.to_path_buf();
        let open = move || std::fs::File::open(p).is_ok_and(|mut f| f.read(&mut [0; 1]).is_ok());
        let folder = path.parent().unwrap_or(path);
        self.drives.ask(folder, open).unwrap_or(false)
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
        let need = layout.estimate_bytes();
        let disk = trickplay::Disk::of(&self.cache);
        let again = now_ms() + NO_ROOM_RETRY_MS;
        if !trickplay::make_room(
            &root,
            &keep,
            need,
            disk,
            || preview_worth(&self.store),
            again,
        ) {
            tracing::info!(file = %f.id, need, "trickplay skipped: the disk has no room");
            let why = trickplay::NO_ROOM;
            trickplay::mark_failed_why(&dir, meta.len(), mtime_ns, again, why);
            return Ok(());
        }
        let limit = Duration::from_secs(3600);
        let gpu = self.gpu_for(&info);
        // A failed run leaves the 24 h mark and ends the job; only a stop retries.
        trickplay::generate_or_mark(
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
        )
        .map(|_| ())
    }

    /// The graphics chip for a file, when the hardware test proved that it decodes this video. No
    /// test result yet (first start) means the CPU.
    fn gpu_for(&self, info: &Tier1Info) -> Option<trickplay::Gpu> {
        let v = info
            .streams
            .iter()
            .find(|s| s.kind == Some(StreamKind::Video))?;
        let hw = self.opt.as_ref()?.hw_info()?;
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
        // A probe that failed while the file was still copied left no length behind.
        let dur_ms = info
            .and_then(|i| i.duration_ms)
            .or_else(|| engine_media::parse_ffprobe_json(&out).ok()?.duration_ms)
            .unwrap_or(0);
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
        if has_fp && row.kind == ItemKind::Episode {
            let found = self.fingerprint_stage(&row, &path, file.id, dur_ms, &chapter)?;
            // A search that was stopped, or whose file went away, found nothing out.
            if self.job_cancel().load(Ordering::SeqCst) || !self.can_read(&path) {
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
            self.keep(item_id, SegmentSource::Fingerprint, version, rows)?;
            if version == RULE_VERSION {
                self.requeue_lone_episodes(&row)?;
            }
        }
        // Last: this run is what the enqueue pass asks for.
        self.keep(
            item_id,
            SegmentSource::Chapter,
            RULE_VERSION,
            to_rows(&chapter, 95),
        )
    }

    /// Stores what a search found. The same result again writes nothing: every write sends the
    /// episode to all apps once more.
    fn keep(
        &self,
        item: Id,
        source: SegmentSource,
        version: u32,
        rows: Vec<MediaSegment>,
    ) -> Result<(), EngineError> {
        let times = |v: &[MediaSegment]| -> Vec<Part> {
            let mut t: Vec<Part> = v
                .iter()
                .filter(|s| s.source == source)
                .map(|s| (s.kind, s.start_ms, s.end_ms))
                .collect();
            t.sort_unstable();
            t
        };
        if SegmentRepo::rule_version(&self.store, item, source)? == version
            && version > 0
            && times(&SegmentRepo::list(&self.store, item)?) == times(&rows)
        {
            return Ok(());
        }
        SegmentRepo::replace(&self.store, item, source, version, rows)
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

    /// The other episodes of the same season that are there, the nearest first.
    fn other_episodes(&self, row: &ItemRow) -> Result<Vec<ItemRow>, EngineError> {
        let season = self.season_of(row)?;
        let at = season.iter().position(|e| e.id == row.id).unwrap_or(0);
        Ok(intros::nearest(season.len(), at)
            .into_iter()
            .map(|i| season[i].clone())
            .collect())
    }

    /// `None`: no other episode of the season can be read, so nothing was searched.
    fn fingerprint_stage(
        &self,
        row: &ItemRow,
        path: &Path,
        file_id: Id,
        duration_ms: i64,
        chapter: &[Part],
    ) -> Result<Option<Vec<Part>>, EngineError> {
        use engine_domain::FileRepo;
        use segments::{NoPrint, Window};
        let secs = |ms: i64| u32::try_from(ms / 1000).unwrap_or(0);
        // (file path, file id, duration) of the partners we can read.
        let mut partners: Vec<(PathBuf, Id, u32)> = Vec::new();
        for s in self.other_episodes(row)? {
            if partners.len() >= segments::PARTNERS {
                break;
            }
            if let Some(f) = s
                .files
                .iter()
                .find(|f| usable(f) && f.missing_since.is_none())
                && let Some(d) =
                    FileRepo::media_info(&self.store, f.id)?.and_then(|i| i.duration_ms)
            {
                match self.path_of(f) {
                    Ok(p) => partners.push((p, f.id, secs(d))),
                    // Not "nothing to compare with": the job is tried again.
                    Err(e @ EngineError::Offline { .. }) => return Err(e),
                    Err(_) => {}
                }
            }
        }
        if partners.is_empty() {
            return Ok(None);
        }
        let mut out: Vec<Part> = Vec::new();
        // Start windows find the intro, end windows the outro; the window grows only on a miss.
        for kind in [SegmentKind::Intro, SegmentKind::Outro] {
            if chapter.iter().any(|c| c.0 == kind) {
                continue;
            }
            for (n, w) in Window::of(kind, secs(duration_ms)).iter().enumerate() {
                let me = match w.print(|from, len| self.cached_fp(path, file_id, from, len)) {
                    Ok(fp) => fp,
                    // No sound to compare.
                    Err(NoPrint::Unreadable) => break,
                    // Not "no intro": the job fails and is tried again.
                    Err(NoPrint::CutOff) if self.try_again(path) => {
                        return Err(EngineError::Io("intro search was cut off".into()));
                    }
                    Err(NoPrint::CutOff) => break,
                };
                let (mut others, mut cut) = (Vec::new(), false);
                for (p, fid, d) in &partners {
                    let windows = Window::of(kind, *d);
                    let w = windows[n.min(windows.len() - 1)];
                    match w.print(|from, len| self.cached_fp(p, *fid, from, len)) {
                        Ok(fp) => others.push((w, fp)),
                        Err(NoPrint::Unreadable) => {}
                        Err(NoPrint::CutOff) => cut |= self.try_again(p),
                    }
                }
                if let Some((start, end, _)) = segments::detect(kind, (w, &me), &others) {
                    let (start, end) = segments::to_file_ms(w, (start, end), duration_ms);
                    out.push((kind, start, end));
                    break;
                }
                // The episode that could not be read may be the one with the same opening.
                if cut {
                    return Err(EngineError::Io("intro search was cut off".into()));
                }
            }
        }
        Ok(Some(out))
    }

    /// A print of this file was cut off: is that a reason to try again? A file with a bad place, or
    /// on a line that is too slow, stays like that, so the last try goes on without it. One that
    /// was stopped or whose drive went away says nothing about the file.
    fn try_again(&self, path: &Path) -> bool {
        !self.last_try.load(Ordering::SeqCst)
            || self.job_cancel().load(Ordering::SeqCst)
            || self.stop.load(Ordering::SeqCst)
            || !self.can_read(path)
    }

    /// A window's fingerprint from `<cache>/fp/` or computed (and kept: ~1 KB per minute). The
    /// name carries the file's size and mtime, so a replaced file never reads an old print, and the
    /// version of the prints, so a new kind never reads one of the old kind.
    fn cached_fp(
        &self,
        path: &Path,
        file: Id,
        from: u32,
        len: u32,
    ) -> Result<Vec<u32>, segments::NoPrint> {
        let dir = self.cache.join("fp");
        let meta = std::fs::metadata(path).map_err(|_| segments::NoPrint::CutOff)?;
        let name = dir.join(format!(
            "{file}-{}-{}-{from}-{len}-r{PRINT_VERSION}.bin",
            meta.len(),
            mtime_ns(&meta)
        ));
        // Empty or not whole numbers: cut off by a full disk or a power cut.
        if let Ok(b) = std::fs::read(&name)
            && !b.is_empty()
            && b.len().is_multiple_of(4)
        {
            return Ok(segments::parse_raw(&b));
        }
        self.wait_unpaused();
        self.wd.beat_of(self.role);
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
            // Two workers may make the same print at the same time.
            let tmp = name.with_extension(match self.role {
                Role::Intros => "new",
                Role::Night | Role::Day => "tmp",
            });
            let whole = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &name));
            if whole.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            let used = trickplay::used_bytes(&dir);
            let cap = trickplay::cap_bytes(&dir, used).min(FP_CACHE_MAX);
            trickplay::evict_oldest_files(&dir, cap);
        }
        Ok(fp)
    }
}

/// What each file's previews are worth ([`engine_domain::FileRepo::preview_worth`]), by the name of
/// its folder.
fn preview_worth(store: &Store) -> std::collections::HashMap<String, i64> {
    engine_domain::FileRepo::preview_worth(store)
        .map(|w| w.into_iter().map(|(id, n)| (id.to_string(), n)).collect())
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "what the previews are worth is not known");
            Default::default()
        })
}

/// The hourly look at the previews ([`trickplay::tend`]): how many sets went, and the bytes kept.
pub fn tend_previews(store: &Store, cache: &Path) -> Result<(usize, u64), EngineError> {
    let worth = engine_domain::FileRepo::preview_worth(store)?
        .into_iter()
        .map(|(id, n)| (id.to_string(), n))
        .collect();
    let disk = || trickplay::Disk::of(cache);
    let again = now_ms() + NO_ROOM_RETRY_MS;
    Ok(trickplay::tend(
        &cache.join("trickplay"),
        &worth,
        disk,
        again,
    ))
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
        Confidence, DirRef, DirRepo, FileKind, FileUpsert, ItemUpsert, JobState, LibraryKind,
        LibraryOptions, LibraryRepo, NewLibrary,
    };

    #[test]
    fn a_job_is_switched_off_with_any_word_for_no() {
        for no in ["0", "false", "False", "off", "no", " 0 "] {
            assert!(!is_on(Some(no)), "{no}");
        }
        for yes in [None, Some("1"), Some("true"), Some("on"), Some("")] {
            assert!(is_on(yes), "{yes:?}");
        }
    }

    /// After a restart the index of a file is found by what the database says of it. The file is not
    /// opened: here it is gone, and an open would leave the question without an answer.
    #[test]
    fn a_restart_finds_the_keyframes_without_opening_the_files() {
        for linked in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let (cache, real) = (d.path().join("cache"), d.path().join("films"));
            std::fs::create_dir(&real).unwrap();
            let real = std::fs::canonicalize(&real).unwrap();
            let root = if linked {
                let link = d.path().join("link");
                std::os::unix::fs::symlink(&real, &link).unwrap();
                link
            } else {
                real.clone()
            };
            let store =
                Store::open(&d.path().join("e.db"), engine_db::DbOptions::default()).unwrap();
            let (_, item) = library_with_movie(&store, &root, "Film");
            let row = engine_domain::ItemRepo::by_id(&store, item)
                .unwrap()
                .unwrap();
            let f = row.files[0].clone();
            // Built once, under the name of where the file really lies.
            let film = real.join("Film.mkv");
            std::fs::write(&film, "x").unwrap();
            let probe = script(
                d.path(),
                "ffprobe",
                "echo packet,0.0,K__\necho packet,2.0,K__\necho format,4.0",
            );
            engine_ffmpeg::keyframes::keyframe_index(&probe, &film, f.size, f.mtime_ns, &cache)
                .unwrap();
            std::fs::remove_file(&film).unwrap();
            let after_restart = worker(store, cache);
            assert!(after_restart.has_keyframes(&f));
            let known = after_restart.indexed.lock().unwrap().clone();
            assert!(known.contains(&(f.id, f.mtime_ns)), "linked: {linked}");
        }
    }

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
            real_roots: Mutex::default(),
            low_io: false,
            opt: None,
            pause: gate.run_flag(),
            gate,
            wd: Watchdog::new(clock),
            job_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
            tasks: None,
            role: Role::Night,
            drives: Arc::new(Drives::new(ANSWER_WITHIN)),
            last_try: AtomicBool::new(false),
            timed_out: AtomicBool::new(false),
            first_pass_delay: Duration::ZERO,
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
        (lib.id, movie_in(store, lib.id, root, name))
    }

    fn movie_in(store: &Store, lib: Id, root: &Path, name: &str) -> Id {
        let dref = DirRef {
            library: lib,
            abs_path: root.to_path_buf(),
        };
        DirRepo::upsert(store, &dref, None, 1, 1, 0, 1).unwrap();
        let ids = engine_domain::ItemRepo::upsert_batch(
            store,
            vec![ItemUpsert {
                library: lib,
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
        ids[0]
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

    /// After half a year the previews of every title nobody had opened were thrown away, and the
    /// next night made them again.
    #[test]
    fn previews_stay_however_old_until_the_file_leaves_the_library() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
        let (_, item) = library_with_movie(&store, &tmp.path().join("a"), "A");
        let cache = tmp.path().join("cache");
        let of_gone = engine_db::ids::new_id();
        let dirs = [first_file(&store, item).id, of_gone]
            .map(|id| trickplay::set_dir(&cache, &id.to_string(), trickplay::DEFAULT_WIDTH));
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
            let f = std::fs::File::create(dir.join("info.json")).unwrap();
            f.set_modified(std::time::UNIX_EPOCH).unwrap();
        }
        assert_eq!(tend_previews(&store, &cache).unwrap().0, 1);
        assert!(dirs[0].exists() && !dirs[1].exists());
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

    /// Values as a sound print holds them; the same `seed` gives the same sound.
    fn sound(seed: u64, secs: f64) -> Vec<u32> {
        let mut x = seed.wrapping_mul(6_364_136_223_846_793_005) + 1_442_695_040_888_963_407;
        (0..(secs / segments::HOP_SECS) as usize)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 16) as u32
            })
            .collect()
    }

    /// A season on the disk whose ffmpeg prints what [`Season::print`] was told. Everything else
    /// it or its ffprobe is asked for never ends.
    struct Season {
        tmp: tempfile::TempDir,
        store: Store,
        lib: Id,
        season: Option<Id>,
        gate: Arc<Gate>,
        clock: Arc<FakeClock>,
    }

    impl Season {
        /// At 12:00 UTC, which is far from the night window.
        fn new() -> (Season, Worker) {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(tmp.path().join("a")).unwrap();
            std::fs::create_dir_all(tmp.path().join("prints")).unwrap();
            let store = Store::open(&tmp.path().join("e.db"), DbOptions::default()).unwrap();
            let (lib, film) = library_with_movie(&store, &tmp.path().join("a"), "A");
            // Only the episodes count here.
            engine_domain::ItemRepo::mark_missing(&store, &[film], 1).unwrap();
            let clock = Arc::new(FakeClock::new(1_800_000_000 / 86_400 * 86_400 + 12 * 3600));
            let gate = Gate::new(
                crate::gate::Window::DEFAULT,
                Arc::clone(&clock) as Arc<dyn Clock>,
                Box::new(|_| 0),
                Arc::new(AtomicBool::new(true)),
            );
            gate.set_duty_pct(100);
            let mut w = worker(store.clone(), tmp.path().join("cache"));
            w.trickplay = false;
            w.chapter_images = false;
            w.gate = Arc::clone(&gate);
            w.pause = gate.run_flag();
            w.ffprobe = script(
                tmp.path(),
                "ffprobe",
                r#"case "$*" in *-show_chapters*) echo '{"chapters":[]}';; *) sleep 600;; esac"#,
            );
            w.ffmpeg = script(
                tmp.path(),
                "ffmpeg",
                &format!(
                    r#"case "$*" in
*-muxers*) echo ' E  chromaprint     Chromaprint'; exit;;
*chromaprint*) ;;
*) sleep 600;;
esac
while [ $# -gt 0 ]; do
  case "$1" in -ss) from=$2;; -i) file=${{2##*/}};; esac
  shift
done
[ -e '{0}'/"$file.cut" ] && exit 251
[ -e '{0}'/hang ] && {{ : > '{0}'/hang.on; exec sleep 600; }}
exec cat '{0}'/"$file.$from""#,
                    tmp.path().join("prints").display()
                ),
            );
            let s = Season {
                tmp,
                store,
                lib,
                season: None,
                gate,
                clock,
            };
            (s, w)
        }

        /// The next episode, `n`, whose first four minutes are its own but for `opening`, a sound
        /// of 40 seconds at `at`.
        fn add(&mut self, n: u32, opening: u64, at: f64) -> Id {
            let root = self.tmp.path().join("a");
            let (season, id) = episode(&self.store, &root, self.lib, self.season, n);
            self.season = Some(season);
            let mut p = sound(1000 + u64::from(n), 237.0);
            let from = (at / segments::HOP_SECS) as usize;
            let o = sound(opening, 40.0);
            p[from..from + o.len()].copy_from_slice(&o);
            let bytes: Vec<u8> = p.iter().flat_map(|v| v.to_le_bytes()).collect();
            let name = format!("prints/Show S01E0{n}.mkv.0");
            std::fs::write(self.tmp.path().join(name), bytes).unwrap();
            id
        }

        /// The second the found intro starts at.
        fn intro(&self, item: Id) -> Option<i64> {
            let v = SegmentRepo::list(&self.store, item).unwrap();
            v.iter()
                .find(|s| s.kind == SegmentKind::Intro)
                .map(|s| (s.start_ms + 500) / 1000)
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(40);
        while !f() {
            assert!(std::time::Instant::now() < end, "never: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// How a season stayed without intros for days: in the morning the end of the window stops a
    /// night job halfway, and the one worker sat in it until the evening. Then the episodes were
    /// behind the previews of the whole library.
    #[test]
    fn a_season_that_comes_by_day_has_its_intros_at_once() {
        let (mut s, mut w) = Season::new();
        w.keyframes = true;
        s.clock.advance(12 * 3600);
        let old = s.add(1, 7, 20.0);
        let (stop, wd) = (Arc::clone(&w.stop), w.wd.clone());
        // The night: it reads the first episode and does not get to the end of it.
        let threads = w.spawn(None).unwrap();
        until("the night job runs", || {
            !wd.working_on("keyframes").is_empty()
        });
        s.clock.advance(12 * 3600);
        assert!(s.gate.tick(), "stopped by the end of the window");
        let ids = [s.add(2, 7, 60.0), s.add(3, 7, 90.0)];
        s.gate.note_for_intros(&ids);
        until("the intros of the new episodes", || {
            s.intro(ids[0]) == Some(60) && s.intro(ids[1]) == Some(90)
        });
        // The one that was alone before has something to be compared with now.
        until("the intro of the first one", || s.intro(old) == Some(20));
        // Somebody watches: what comes now has to wait.
        s.gate.set_playing_source(|_| true);
        let late = s.add(4, 7, 30.0);
        s.gate.note_for_intros(&[late]);
        std::thread::sleep(LOOK_TWICE);
        assert_eq!(s.intro(late), None);
        stop.store(true, Ordering::SeqCst);
        wd.cancel_all();
        for t in threads {
            t.join().unwrap();
        }
    }
    const LOOK_TWICE: Duration = Duration::from_secs(11);

    #[test]
    fn intros_come_before_the_previews_of_the_whole_library() {
        let (mut s, mut w) = Season::new();
        w.trickplay = true;
        w.subtitles = true;
        s.add(1, 7, 20.0);
        w.enqueue_pass();
        let first = s
            .gate
            .order(&NIGHT_ORDER)
            .into_iter()
            .find(|k| w.step(k, true));
        assert_eq!(first, Some("segments"));
    }

    /// A new season watched in one go: the buttons come while the first episode plays, and nothing
    /// else is searched meanwhile.
    #[test]
    fn a_season_that_is_watched_in_one_go_gets_its_intros_meanwhile() {
        let (mut s, w) = Season::new();
        s.gate.set_playing_source(|_| true);
        s.gate.set_converting_source(|| false);
        s.gate.set_load_source(|| Some(0.1));
        s.gate.set_disk_source(|| Some(0.0));
        s.gate.tick();
        s.clock.advance(61);
        s.gate.tick();
        assert!(s.gate.beside_playback());
        let ids = [s.add(1, 7, 20.0), s.add(2, 7, 60.0), s.add(3, 7, 90.0)];
        let (stop, wd) = (Arc::clone(&w.stop), w.wd.clone());
        let (plays, rx) = tokio::sync::broadcast::channel(8);
        let threads = w.spawn(Some(rx)).unwrap();
        std::thread::sleep(LOOK_TWICE);
        assert_eq!(s.intro(ids[0]), None, "somebody watches something else");
        let start = engine_domain::Event::ActivityLog {
            text: String::new(),
            severity: String::new(),
            kind: "VideoPlayback".into(),
            overview: None,
            item: Some(ids[0]),
            user: None,
            play: None,
        };
        plays.send(start).unwrap();
        until("the intros of the season", || {
            ids.map(|id| s.intro(id)) == [Some(20), Some(60), Some(90)]
        });
        stop.store(true, Ordering::SeqCst);
        wd.cancel_all();
        for t in threads {
            t.join().unwrap();
        }
    }

    /// "No intro" was kept for good when the disk gave up on the episode it was compared with.
    #[test]
    fn a_comparison_that_was_cut_off_is_no_result() {
        let (mut s, w) = Season::new();
        let ids = [s.add(1, 7, 20.0), s.add(2, 7, 60.0)];
        let cut = s.tmp.path().join("prints/Show S01E02.mkv.cut");
        std::fs::write(&cut, b"").unwrap();
        assert!(w.segments_job(ids[0], true).is_err());
        let version = SegmentRepo::rule_version(&s.store, ids[0], SegmentSource::Chapter);
        assert_eq!(version.unwrap(), 0, "it is searched again");
        std::fs::remove_file(&cut).unwrap();
        w.segments_job(ids[0], true).unwrap();
        assert_eq!(s.intro(ids[0]), Some(20));
    }

    /// A bad place in one file: its neighbours lost the intro they had, and all of them were searched
    /// again every day.
    #[test]
    fn the_last_try_keeps_what_was_found_without_the_file_that_can_not_be_read() {
        let (mut s, w) = Season::new();
        let ids = [(1, 7, 20.0), (2, 7, 60.0), (3, 7, 90.0), (4, 8, 30.0)];
        let ids = ids.map(|(n, opening, at)| s.add(n, opening, at));
        std::fs::write(s.tmp.path().join("prints/Show S01E02.mkv.cut"), b"").unwrap();
        // The second is the bad one; the fourth has nothing in common with those that can be read.
        let ends = [(Some(20), 1), (None, 5), (Some(90), 1), (None, 5)];
        for (id, (intro, tries)) in ids.into_iter().zip(ends) {
            let spec = JobSpec::new(JobKind::Segments, id.to_string());
            JobRepo::enqueue(&s.store, spec, 1).unwrap();
            let version = || SegmentRepo::rule_version(&s.store, id, SegmentSource::Chapter);
            for _ in 0..tries {
                assert_eq!(version().unwrap(), 0, "not done yet");
                assert!(w.step("segments", true));
            }
            assert_eq!(version().unwrap(), RULE_VERSION);
            assert_eq!(s.intro(id), intro);
        }
    }

    /// Every title of a drive that hung used up its attempts within seconds and was then left alone
    /// for a day.
    #[test]
    fn a_drive_that_hangs_uses_up_no_attempts() {
        let (mut s, mut w) = Season::new();
        let id = s.add(1, 7, 20.0);
        let (_wake, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        w.drives = Arc::new(
            Drives::new(Duration::from_millis(100)).with_first_look(move |_| {
                let _ = wait.lock().unwrap().recv();
            }),
        );
        let spec = JobSpec::new(JobKind::Segments, id.to_string());
        let job = JobRepo::enqueue(&s.store, spec, 1).unwrap();
        for _ in 0..8 {
            assert!(!w.step("segments", true), "the worker rests");
        }
        let job = JobRepo::get(&s.store, job).unwrap().unwrap();
        assert_eq!((job.state, job.attempts), (JobState::Queued, 0));
        assert!(job.spec.not_before.is_some_and(|t| t > now_ms()));
    }

    /// A new rule for the intros went through the whole library before anything else had its turn.
    #[test]
    fn at_night_the_intro_search_and_the_rest_take_turns() {
        let (s, w) = Season::new();
        let jobs = [JobKind::Segments, JobKind::Trickplay].map(|kind| {
            // Titles that are gone: each attempt is counted and over at once.
            let spec = JobSpec::new(kind, engine_db::ids::new_id().to_string());
            JobRepo::enqueue(&s.store, spec, 1).unwrap()
        });
        let mut searched = false;
        for _ in 0..4 {
            assert!(w.next_work(true, &mut searched));
        }
        let tries = jobs.map(|j| JobRepo::get(&s.store, j).unwrap().unwrap().attempts);
        assert_eq!(tries, [2, 2]);
    }

    /// The watchdog ended one search, and with it everything that had come that day was forgotten.
    #[test]
    fn a_search_that_the_watchdog_ends_leaves_the_others_on_the_list() {
        let (mut s, mut w) = Season::new();
        w.wd = Watchdog::new(Arc::clone(&s.clock) as Arc<dyn Clock>);
        let ids = [s.add(1, 7, 20.0), s.add(2, 7, 60.0), s.add(3, 7, 90.0)];
        let hang = s.tmp.path().join("prints/hang");
        std::fs::write(&hang, b"").unwrap();
        let (stop, wd) = (Arc::clone(&w.stop), w.wd.clone());
        let threads = w.spawn(None).unwrap();
        s.gate.note_for_intros(&ids);
        until("the first search hangs", || {
            s.tmp.path().join("prints/hang.on").exists()
        });
        std::fs::remove_file(&hang).unwrap();
        s.clock.advance(INTRO_SILENCE_SECS + 1);
        assert_eq!(wd.check().len(), 1);
        until("the others", || {
            ids.iter().filter(|id| s.intro(**id).is_some()).count() >= 2
        });
        stop.store(true, Ordering::SeqCst);
        wd.cancel_all();
        for t in threads {
            t.join().unwrap();
        }
    }

    /// The open of a file on a dead disk never came back, and the worker with it.
    #[test]
    fn a_job_on_a_drive_that_hangs_comes_back() {
        let (mut s, mut w) = Season::new();
        let id = s.add(1, 7, 20.0);
        let (wake, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        w.drives = Arc::new(
            Drives::new(Duration::from_millis(100)).with_first_look(move |_| {
                let _ = wait.lock().unwrap().recv();
            }),
        );
        let r = w.segments_job(id, true);
        assert!(matches!(r, Err(EngineError::Offline { .. })), "{r:?}");
        // It answers again.
        drop(wake);
        until("the search", || w.segments_job(id, true).is_ok());
    }

    /// The limit held only for what waited at one moment, so a library of thousands went through by
    /// day, a handful after the other.
    #[test]
    fn a_new_library_is_left_to_the_night() {
        let (mut s, w) = Season::new();
        let few: Vec<Id> = (1..=3).map(|n| s.add(n, 7, 20.0)).collect();
        let mut came = intros::Arrivals::default();
        let mut todo = std::collections::VecDeque::new();
        w.arrived(&few, true, &mut came, &mut todo);
        assert_eq!(todo.len(), 3);
        let root = s.tmp.path().join("a");
        let mut many = Vec::new();
        for n in 0..=crate::gate::DAY_MAX {
            many.push(movie_in(&s.store, s.lib, &root, &format!("Film {n}")));
        }
        for one in many.chunks(7) {
            w.arrived(one, true, &mut came, &mut todo);
        }
        assert_eq!(todo.len(), 0, "the night has all of them");
        s.clock.advance(24 * 3600);
        w.arrived(&few, true, &mut came, &mut todo);
        assert_eq!(todo.len(), 3, "the next day");
    }

    /// The same for the rest of what a new title gets: the night job stands where the morning left
    /// it, the new title goes past it, and in the evening the old job goes on without a new start.
    #[test]
    fn a_new_title_goes_past_a_night_job_that_waits_for_the_evening() {
        let (mut s, mut w) = Season::new();
        (w.keyframes, w.segments) = (true, false);
        let log = s.tmp.path().join("started");
        w.ffprobe = script(
            s.tmp.path(),
            "ffprobe-log",
            &format!(
                r#"for f; do :; done; echo "${{f##*/}}" >> '{}'
case "$f" in *E01*) exec sleep 600;; esac; exit 1"#,
                log.display()
            ),
        );
        let started = |n: u32| {
            let all = std::fs::read_to_string(&log).unwrap_or_default();
            all.lines()
                .filter(|l| l.contains(&format!("E0{n}")))
                .count()
        };
        s.clock.advance(12 * 3600);
        s.add(1, 7, 20.0);
        let (stop, wd) = (Arc::clone(&w.stop), w.wd.clone());
        let threads = w.spawn(None).unwrap();
        until("the night job runs", || started(1) == 1);
        let night = wd.working_on("keyframes");
        s.clock.advance(12 * 3600);
        assert!(s.gate.tick(), "stopped by the end of the window");
        let new = s.add(2, 7, 20.0);
        s.gate.note_added(&[new]);
        until("the work on the new title", || started(2) > 0);
        until("its end", || wd.working_on("keyframes") == night);
        assert!(s.gate.run_flag().load(Ordering::SeqCst), "still halfway");
        s.clock.advance(12 * 3600);
        s.gate.tick();
        assert!(!s.gate.run_flag().load(Ordering::SeqCst), "goes on");
        assert_eq!((wd.working_on("keyframes"), started(1)), (night, 1));
        stop.store(true, Ordering::SeqCst);
        wd.cancel_all();
        for t in threads {
            t.join().unwrap();
        }
    }

    /// Two openings in one season: the first episodes say nothing about the last ones.
    #[test]
    fn an_opening_that_changes_in_the_middle_of_a_season_is_found() {
        let (mut s, w) = Season::new();
        let ids: Vec<Id> = (1..=9)
            .map(|n| s.add(n, if n < 5 { 7 } else { 8 }, 10.0 * f64::from(n)))
            .collect();
        for (n, id) in (1..).zip(&ids) {
            w.segments_job(*id, true).unwrap();
            assert_eq!(s.intro(*id), Some(10 * n), "episode {n}");
        }
    }

    #[test]
    fn a_print_that_was_cut_off_is_not_no_intro() {
        let (mut s, mut w) = Season::new();
        let (_, two) = (s.add(1, 7, 20.0), s.add(2, 7, 60.0));
        let good = std::mem::replace(
            &mut w.ffmpeg,
            // What ffmpeg ends with when the disk answers with an error.
            script(s.tmp.path(), "ffmpeg-eio", "exit 251"),
        );
        assert!(w.segments_job(two, true).is_err());
        assert_eq!(run_of(&s.store, two, SegmentSource::Chapter), 0);
        w.ffmpeg = good;
        w.segments_job(two, true).unwrap();
        assert_eq!(s.intro(two), Some(60));
    }

    #[test]
    fn a_later_episode_makes_the_neighbours_searched_again_and_nothing_else() {
        let (mut s, w) = Season::new();
        let ids: Vec<Id> = (1..=8).map(|n| s.add(n, 7, 20.0)).collect();
        assert_eq!(w.wanted(&ids, true, false), ids);
        for id in &ids {
            w.segments_job(*id, true).unwrap();
        }
        assert!(w.wanted(&ids, true, false).is_empty(), "nothing is new");
        assert!(w.wanted(&ids, true, true).is_empty());
        let ninth = s.add(9, 7, 20.0);
        let again = w.wanted(&[ninth], true, false);
        // The nearest four of an episode in the middle are the two on each side of it.
        assert_eq!(again, [ids[6], ids[7], ninth]);
        // The same result once more is not sent to the apps again.
        let rev = |id| {
            engine_domain::ItemRepo::by_id(&s.store, id)
                .unwrap()
                .unwrap()
                .rev
        };
        let before = rev(ids[7]);
        w.segments_job(ids[7], true).unwrap();
        assert_eq!(rev(ids[7]), before);
    }

    #[test]
    fn the_season_somebody_watches_is_next_from_that_episode_on() {
        let (mut s, w) = Season::new();
        let ids: Vec<Id> = (1..=4).map(|n| s.add(n, 7, 20.0)).collect();
        assert_eq!(
            w.wanted(&[ids[2]], true, true),
            [ids[2], ids[3], ids[0], ids[1]]
        );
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
