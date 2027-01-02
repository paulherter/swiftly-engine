//! Session manager: one long-lived ffmpeg per play session and stream, seek restart, limits,
//! cleanup, idle kill, disk guards (ARCHITECTURE.md 2.6, SECURITY.md 2.6, 03 2.4).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use engine_domain::EngineError;

use crate::argv::{AudioMode, Hw, JobSpec, VideoMode, build_argv};
use crate::chain::{ASS_FONTS, ASS_SRC, AssBurn};
use crate::hw::HwInfo;
use crate::keyframes::{KeyframeIndex, SegmentPlan, cached_index};
use crate::proc::{free_bytes, kill_group, signal_group, tail_text};
use crate::report::{HwReport, ProbeEnv};
use crate::tonemap::ToneMap;
use crate::{ENCODE_SEGMENT_SECS, SEGMENT_SECS};

#[derive(Debug, Clone)]
pub struct Limits {
    pub heavy_global: usize,
    pub light_global: usize,
    /// Copy/remux sessions one user may hold at once.
    pub light_per_user: usize,
    pub heavy_per_user: usize,
    /// Sound-only sessions (music over HLS), apart from both kinds above: a song never takes the
    /// place of a picture. Per person as many as copies: the song, the next one, a second device.
    pub sound_global: usize,
    pub sound_per_user: usize,
    pub max_job_bytes: u64,
    pub min_free_bytes: u64,
    /// A session with no segment request and no playback ping for this long stops its job and
    /// frees its slot at once (Jellyfin: 30 s for HLS, kept alive by progress pings).
    pub idle_kill: Duration,
    pub session_ttl: Duration,
    /// Segments kept behind the last requested one. This and the next two are for a converted picture
    /// (two seconds each); a copy gets two thirds of them.
    pub keep_segments: u32,
    /// Segments the job may run ahead of the last request before it is paused.
    pub ahead_segments: u32,
    /// The same for an encode, and the chip works at full speed only for the first third of it. Every part that is made and
    /// not watched (a jump, somebody who leaves) was work for nothing, and the player holds half a minute itself.
    pub encode_ahead: u32,
    pub wait_timeout: Duration,
    /// A request further than this many segments past the produced end restarts the job.
    pub far_seek: u32,
    pub busy_retry: Duration,
    /// A new start of the same user and device replaces that device's earlier sessions only when
    /// they have been quiet this long. A session that is being fetched (or pinged) is live and
    /// counts against the limits instead, so a third start answers Busy and the running streams
    /// are never torn down under their clients.
    pub device_replace_idle: Duration,
    /// Slots for the keyframe scan (ffprobe) that runs while a session opens.
    pub probe_slots: usize,
    /// Segment requests waiting for a file, per session and in total.
    pub waiters_per_session: u32,
    pub waiters_global: u32,
    /// A seek restart of a running job needs this much time since the previous restart.
    pub restart_gap: Duration,
    /// At most this many seek restarts per session within a minute.
    pub restart_burst: usize,
    /// Every ffmpeg start (first starts and restarts) per user within a minute.
    pub user_starts_per_min: usize,
    /// Every ffmpeg start per session within a minute.
    pub session_starts_per_min: usize,
    /// An ffmpeg that read nothing for this long while somebody waited hangs on its disk or share.
    pub hang_after: Duration,
    /// How long opening a copy session waits for a scan slot or for another scan of the same
    /// file before it answers Busy.
    pub index_wait: Duration,
}

impl Limits {
    pub fn auto(hw: bool) -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Limits {
            heavy_global: if hw { 2 } else { (cores / 4).max(1) },
            light_global: cores * 2,
            light_per_user: 4,
            heavy_per_user: 1,
            sound_global: (cores * 2).max(8),
            sound_per_user: 4,
            max_job_bytes: 4 << 30,
            min_free_bytes: 2 << 30,
            idle_kill: Duration::from_secs(30),
            session_ttl: Duration::from_secs(600),
            keep_segments: 150,
            ahead_segments: 23,
            encode_ahead: 11,
            // A cold remux of a large file on a NAS disk (spin-up, keyframe scan) can need more than
            // 20 s for its first segment; the client's retry would then miss it again. Jellyfin waits
            // as long as ffmpeg runs.
            wait_timeout: Duration::from_secs(60),
            far_seek: 6,
            busy_retry: Duration::from_secs(10),
            device_replace_idle: Duration::from_secs(5),
            probe_slots: 2,
            waiters_per_session: 8,
            waiters_global: 64,
            restart_gap: Duration::from_secs(1),
            restart_burst: 30,
            // These two only stop a client that loops; how much runs at once is limited above. The
            // session's one has to stay above `restart_burst`: at 10 the eleventh jump in a film
            // within a minute was refused. 30 per user was reached by going through titles quickly,
            // and one account can be a whole family.
            user_starts_per_min: 120,
            session_starts_per_min: 40,
            hang_after: Duration::from_secs(30),
            index_wait: Duration::from_secs(30),
        }
    }
}

/// A DVD folder as the input of a session: the VOBs of one title set, in play order, opened by
/// the caller (absolute canonical paths). They play as one stream through `concat:`.
#[derive(Debug, Clone)]
pub struct DiscInput {
    pub parts: Vec<PathBuf>,
    /// Seconds of the whole set from the probes; 0 when unknown (then the VOBs are measured).
    pub duration: f64,
    /// Summed size and newest mtime of the VOBs.
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone)]
pub struct OpenRequest {
    /// Set for a DVD folder (`input` is then its first VOB; always an encode).
    pub disc: Option<DiscInput>,
    /// The client's play session id; validated to `[A-Za-z0-9_-]{1,64}`.
    pub session_id: String,
    /// Owner key (user id as text).
    pub user: String,
    /// The device row that opened the session (so a sign-out ends only its own sessions).
    pub device: String,
    /// Absolute path from the file row.
    pub input: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
    /// How long the film is, in seconds, where the library knows it: then no ffprobe is asked before the first start.
    pub duration: Option<f64>,
    pub video: VideoMode,
    pub audio: AudioMode,
    pub audio_pos: u32,
    /// Image subtitle to burn in (`0:s:N`); needs an H.264 encode.
    pub burn_sub: Option<u32>,
    /// See `JobSpec::burn_size`.
    pub burn_size: Option<(u32, u32)>,
    /// The source's video codec name (`h264`, `hevc`, `av1` ...) and whether it is 10-bit; the
    /// GPU decodes it only when the hardware report proved that exact case.
    pub src_codec: Option<String>,
    pub src_ten_bit: bool,
    /// The source is HDR10/HLG (PQ or HLG transfer); an SDR output tone maps it.
    pub src_hdr: bool,
    /// Dolby Vision profile 5: only some tone maps know it, see [`ToneMap::reads_dovi`].
    pub src_dv5: bool,
    /// Styled text subtitle to burn in, read from the input MKV.
    pub ass: Option<AssSource>,
    /// The source is interlaced: the encode deinterlaces it on the CPU (no GPU decode).
    pub deinterlace: bool,
    /// Which quality of a master with several this is (`None`: there is only this one). All of them share the play
    /// session; asking for the playlist of another one ends nothing, asking for a part of it switches.
    pub level: Option<u32>,
    /// How the times of the picture are written, see [`crate::fmp4::Form`].
    pub form: crate::fmp4::Form,
}

/// A styled subtitle to burn in: position among the subtitle streams and the MKV's font files
/// (already extracted; the manager links them into the job's folder).
#[derive(Debug, Clone)]
pub struct AssSource {
    pub sub_pos: u32,
    pub fonts: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct SegmentFile {
    pub path: PathBuf,
    pub offset: u64,
    pub len: u64,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub plan: Arc<SegmentPlan>,
    pub heavy: bool,
}

struct Job {
    child: Child,
    /// Latest `speed=` of ffmpeg in thousandths of 1x; 0 before the first report.
    speed: Arc<AtomicU32>,
    start: u32,
    started: Instant,
    stopped: bool,
    /// Beats of a bar it may run, see [`share`].
    share: u32,
}

impl Drop for Job {
    fn drop(&mut self) {
        let _ = kill_group(&mut self.child);
    }
}

struct Session {
    /// Nobody deletes what is converted here.
    _in_use: engine_domain::in_use::InUse,
    key: Key,
    user: String,
    device: String,
    heavy: bool,
    dir: PathBuf,
    base: JobSpec,
    /// See [`OpenRequest::level`].
    level: Option<u32>,
    /// The VOBs of a DVD folder (empty: `base.input` is the one input file).
    disc_parts: Vec<PathBuf>,
    plan: Arc<SegmentPlan>,
    /// Where a seek is sure to land without a look (empty: always look first).
    keyframes: Vec<f64>,
    last_req: Mutex<Instant>,
    last_index: Mutex<u32>,
    /// A segment was asked for, or ffmpeg was started ahead of the first request.
    begun: std::sync::atomic::AtomicBool,
    job: Mutex<Option<Job>>,
    /// Held across a whole `ensure_job` (probe and start included) so two requests of one
    /// session cannot both restart. Never taken by anything that only looks at the job, and
    /// never held while waiting for `job` by a thread that already holds `job`.
    start_gate: Mutex<()>,
    /// Held while a finished piece is corrected in place (`fmp4::align_picture`).
    aligning: Mutex<()>,
    form: crate::fmp4::Form,
    quick_failures: Mutex<u32>,
    /// GPU decode failed at start for this session: retry with software decode, GPU encode.
    hw_decode_off: std::sync::atomic::AtomicBool,
    /// The session was ended and its folder removed; a request that still waits for a segment
    /// holds the session and must not start ffmpeg again.
    ended: std::sync::atomic::AtomicBool,
    /// The GPU tone-mapping filter failed at start: use the CPU filter.
    tone_off: std::sync::atomic::AtomicBool,
    /// The fixed-function (low power) encoder failed at start: use the normal one.
    lp_off: std::sync::atomic::AtomicBool,
    /// The player says that the film is paused.
    paused: AtomicBool,
    /// Parts that were taken over from somebody who watches the same: whole, without one after them.
    taken: Mutex<HashSet<u32>>,
    /// Lives on the parts of somebody else's ffmpeg right now, so it holds no place.
    follows: AtomicBool,
    /// The part somebody who watches the same asked for last, and when: this ffmpeg works for both.
    lent: Mutex<Option<(Instant, u32)>>,
    src_hdr: bool,
    src_dv5: bool,
    finished_ok: Mutex<bool>,
    /// Set when the session gave up (ffmpeg keeps failing): it no longer holds a slot.
    failed: std::sync::atomic::AtomicBool,
    /// Its ffmpeg hangs on a disk or share that does not answer: it holds no slot until it writes
    /// again.
    hung: std::sync::atomic::AtomicBool,
    /// Times of recent seek restarts of a running job (newest last, at most a minute old).
    restarts: Mutex<VecDeque<Instant>>,
    waiting: AtomicU32,
}

/// One running transcode job, for the admin list.
#[derive(Debug, Clone)]
pub struct ActiveJob {
    pub session_id: String,
    pub user: String,
    pub device: String,
    /// The video is re-encoded (a copy or audio-only job is not heavy).
    pub heavy: bool,
    pub running_secs: u64,
    /// What ffmpeg reports as its speed (1.0 is real time); `None` before the first report.
    pub speed: Option<f32>,
}

/// Sets the flag when dropped (the scan thread ended, so its pause watcher can stop).
struct DoneGuard(Arc<AtomicBool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// True while any session has a running video encode.
fn heavy_running(inner: &Inner) -> bool {
    // Snapshot first: `ensure_job` takes a job lock and then the sessions lock, so the
    // sessions lock must not be held while a job lock is taken.
    snapshot_sessions(inner)
        .iter()
        .any(|s| s.heavy && lock(&s.job).is_some())
}

fn snapshot_sessions(inner: &Inner) -> Vec<Arc<Session>> {
    lock(&inner.sessions).values().cloned().collect()
}

impl Session {
    /// A limit counted in converted parts of two seconds, for this session: the parts of a copy are
    /// longer, so it gets fewer of them.
    fn parts(&self, n: u32) -> u32 {
        if self.heavy { n } else { (n * 2 / 3).max(1) }
    }
}

/// `(user, play session id)`: ids are private to the user that opened them.
type Key = (String, String);

/// A session slot taken before the slow work of `open` starts; counted by the limit check
/// until it is dropped (after the session is in the map, or when `open` fails).
struct Reservation {
    inner: Arc<Inner>,
    key: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        lock(&self.inner.pending).retain(|p| p.key != self.key);
    }
}

/// How long a late request for a part opens nothing after its player signed off. Short: a player that
/// only paused may go on under the same id.
const SIGNED_OFF: Duration = Duration::from_secs(3);

struct Pending {
    key: u64,
    user: String,
    class: Class,
}

/// Which limit a session counts against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// The video is re-encoded.
    Heavy,
    /// The video is copied.
    Light,
    /// No video at all.
    Sound,
}

impl Class {
    fn of(v: &VideoMode) -> Self {
        match v {
            VideoMode::H264 { .. } | VideoMode::Hevc { .. } => Class::Heavy,
            VideoMode::Copy { .. } => Class::Light,
            VideoMode::None => Class::Sound,
        }
    }
}

/// Counting semaphore for the keyframe scans. `reserved` slots are for play starts only:
/// background scans leave them free, so a person's start never waits behind background work.
struct Slots {
    free: Mutex<usize>,
    cv: Condvar,
    reserved: usize,
}

/// The scan slots of each mount: scans that hang on a dead share take none from the other disks.
struct Probes {
    per_mount: usize,
    mounts: Mutex<HashMap<PathBuf, Arc<Slots>>>,
}

impl Probes {
    fn of(&self, file: &Path) -> Arc<Slots> {
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mount = crate::proc::mount_of(&info, file);
        Arc::clone(
            lock(&self.mounts)
                .entry(mount)
                .or_insert_with(|| Arc::new(Slots::new(self.per_mount))),
        )
    }
}

struct SlotGuard<'a>(&'a Slots);

impl Slots {
    fn new(total: usize) -> Self {
        Slots {
            free: Mutex::new(total),
            cv: Condvar::new(),
            // With one slot in all, background scans share it (and give it back while paused).
            reserved: usize::from(total > 1),
        }
    }

    /// A background scan's slot: waits while only the reserved slots are free.
    fn take_background(&self) -> SlotGuard<'_> {
        let mut n = lock(&self.free);
        while *n <= self.reserved {
            n = self
                .cv
                .wait(n)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *n -= 1;
        SlotGuard(self)
    }
}

impl Slots {
    /// Like `take`, but gives up at `deadline`.
    fn take_until(&self, deadline: Instant) -> Option<SlotGuard<'_>> {
        let mut n = lock(&self.free);
        while *n == 0 {
            let left = deadline.checked_duration_since(Instant::now())?;
            n = self
                .cv
                .wait_timeout(n, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        *n -= 1;
        Some(SlotGuard(self))
    }
}

/// A scan's probe slot that the scan gives back while it is paused (a paused scan must not keep
/// a slot a play start needs) and takes again before it continues.
struct PausableSlot<'a> {
    slots: &'a Slots,
    held: Mutex<Option<SlotGuard<'a>>>,
}

impl<'a> PausableSlot<'a> {
    fn take(slots: &'a Slots) -> Self {
        Self {
            slots,
            held: Mutex::new(Some(slots.take_background())),
        }
    }

    fn on_pause(&self, paused: bool) {
        if paused {
            *lock(&self.held) = None;
        } else {
            let g = self.slots.take_background();
            *lock(&self.held) = Some(g);
        }
    }
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        *lock(&self.0.free) += 1;
        // Waiters with different thresholds (play starts, background scans): wake them all.
        self.0.cv.notify_all();
    }
}

/// A segment request that waits for its file. Holds one of the limited waiting places until
/// dropped. Advance it with [`TranscodeManager::poll`].
pub struct Waiter {
    s: Arc<Session>,
    inner: Arc<Inner>,
    idx: u32,
    want_init: bool,
    deadline: Instant,
    attempts: u32,
    need_job: bool,
    /// Its restart has to wait until the one before is old enough ([`Limits::restart_gap`]).
    held: bool,
    /// What ffmpeg had read [`Limits::hang_after`] before the deadline, and when that was asked.
    read: Option<(u64, Instant)>,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.s.waiting.fetch_sub(1, Ordering::AcqRel);
        self.inner.waiting.fetch_sub(1, Ordering::AcqRel);
    }
}

/// One session is being opened, until this is dropped.
struct Opening<'a> {
    inner: &'a Inner,
    key: Key,
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        lock(&self.inner.opening).remove(&self.key);
        self.inner.opened.notify_all();
    }
}

struct Inner {
    /// The sessions being opened right now: two requests for the same one must not take turns in
    /// removing each other's folder. Nobody waits for the session of somebody else.
    opening: Mutex<HashSet<Key>>,
    opened: Condvar,
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    cache: PathBuf,
    root: PathBuf,
    limits: Limits,
    /// The active choice. Starts from the cache (or none) and is replaced when a probe ends, so
    /// a first start never waits for the hardware test.
    /// What is used: the hardware test the way the administrator wants it ([`HwInfo::tuned`]).
    hw: Mutex<HwInfo>,
    /// The hardware test as it came out, and the wishes.
    proven: Mutex<(HwInfo, crate::hw::Tuning)>,
    /// The newest hardware report (a re-test replaces it; the running choice stays).
    report: Mutex<Option<HwReport>>,
    testing: std::sync::atomic::AtomicBool,
    hw_failed_until: Mutex<Option<Instant>>,
    /// CPU filters of this ffmpeg build, looked up on first use.
    cpu_filters: std::sync::OnceLock<crate::tonemap::CpuFilters>,
    sessions: Mutex<HashMap<Key, Arc<Session>>>,
    /// Sessions their player signed off a moment ago, and the film each of them played
    /// ([`TranscodeManager::end_session_of_player`]).
    signed_off: Mutex<HashMap<Key, (Instant, PathBuf)>>,
    user_starts: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Start times per `(user, id)`; outlives the session so stop/open cycles still count.
    session_starts: Mutex<HashMap<Key, VecDeque<Instant>>>,
    starts: std::sync::atomic::AtomicU64,
    pending: Mutex<Vec<Pending>>,
    next_key: std::sync::atomic::AtomicU64,
    probe: Probes,
    waiting: AtomicU32,
    /// Added to the clock of idle checks; only tests move it (`advance_clock`).
    skew: Mutex<Duration>,
}

#[derive(Clone)]
pub struct TranscodeManager {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `[A-Za-z0-9_-]{1,64}`: safe as a directory name.
pub fn valid_session_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_busy(e: &EngineError) -> bool {
    matches!(e, EngineError::Busy { .. })
}

impl TranscodeManager {
    /// `cache` is the `/cache` dir: transcodes live in `<cache>/transcodes/`, hwaccel and
    /// keyframe caches next to it. Sweeps orphan session dirs of an earlier run.
    pub fn new(
        ffmpeg: PathBuf,
        ffprobe: PathBuf,
        cache: PathBuf,
        hw: HwInfo,
        limits: Limits,
    ) -> Self {
        let root = cache.join("transcodes");
        let limits_probe = limits.probe_slots.max(1);
        let _ = std::fs::create_dir_all(&root);
        kill_orphans(&root, &ffmpeg);
        sweep(&root);
        TranscodeManager {
            inner: Arc::new(Inner {
                opening: Mutex::default(),
                opened: Condvar::new(),
                ffmpeg,
                ffprobe,
                cache,
                root,
                limits,
                report: Mutex::new(hw.report.clone()),
                testing: std::sync::atomic::AtomicBool::new(false),
                proven: Mutex::new((hw.clone(), crate::hw::Tuning::default())),
                hw: Mutex::new(hw),
                hw_failed_until: Mutex::new(None),
                cpu_filters: std::sync::OnceLock::new(),
                sessions: Mutex::new(HashMap::new()),
                signed_off: Mutex::new(HashMap::new()),
                user_starts: Mutex::new(HashMap::new()),
                session_starts: Mutex::new(HashMap::new()),
                starts: std::sync::atomic::AtomicU64::new(0),
                pending: Mutex::new(Vec::new()),
                next_key: std::sync::atomic::AtomicU64::new(0),
                probe: Probes {
                    per_mount: limits_probe,
                    mounts: Mutex::default(),
                },
                waiting: AtomicU32::new(0),
                skew: Mutex::new(Duration::ZERO),
            }),
        }
    }

    /// The clock of the idle checks: real time plus the test skew.
    fn now(&self) -> Instant {
        Instant::now() + *lock(&self.inner.skew)
    }

    /// Moves the idle clock forward without sleeping (tests).
    pub fn advance_clock(&self, by: Duration) {
        *lock(&self.inner.skew) += by;
    }

    /// Time since the session last saw a segment request, a reopen or a ping.
    fn idle_of(&self, s: &Session) -> Duration {
        self.now().saturating_duration_since(*lock(&s.last_req))
    }

    /// A playback progress report of the client keeps its session alive without a segment
    /// request (a paused or fully buffered player). False when the session is unknown.
    pub fn ping(&self, id: &str, user: &str) -> bool {
        match self.session(id, user) {
            Ok(s) => {
                *lock(&s.last_req) = self.now();
                true
            }
            Err(_) => false,
        }
    }

    /// The film was paused or goes on.
    pub fn set_paused(&self, id: &str, user: &str, paused: bool) {
        if let Ok(s) = self.session(id, user) {
            s.paused.store(paused, Ordering::Relaxed);
        }
    }

    /// The ffmpeg binary (from config, never from a request).
    pub fn ffmpeg(&self) -> &Path {
        &self.inner.ffmpeg
    }

    /// The `/cache` dir.
    pub fn cache(&self) -> &Path {
        &self.inner.cache
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn hw_info(&self) -> HwInfo {
        lock(&self.inner.hw).clone()
    }

    /// The card for a live picture in this codec; `None`: the CPU converts it.
    pub fn live_card(&self, codec: &str) -> Option<crate::LiveCard> {
        let now = self.current_hw();
        let hw = lock(&self.inner.hw);
        // A station does not say how deep its HEVC picture is, so both have to be proven.
        let reads =
            hw.can_hw_decode(codec, false) && (codec != "hevc" || hw.can_hw_decode(codec, true));
        (now != Hw::None).then(|| crate::LiveCard {
            hw: now,
            device: hw.device.clone().unwrap_or_default(),
            whole: reads && hw.deinterlaces(),
            low_power: hw.low_power(),
        })
    }

    /// The newest hardware report, if any probe ran.
    pub fn hardware_report(&self) -> Option<HwReport> {
        lock(&self.inner.report).clone()
    }

    /// A hardware test is running now.
    pub fn hardware_testing(&self) -> bool {
        self.inner.testing.load(Ordering::Acquire)
    }

    /// Starts the hardware test in the background: of every card with `all` ("Test again"), else
    /// only of those without a valid result (the start of the server).
    /// False when one already runs. The result shows in [`Self::hardware_report`] and becomes
    /// the active choice for the next job; running jobs keep theirs.
    pub fn start_hardware_test(&self, all: bool) -> bool {
        if self.inner.testing.swap(true, Ordering::AcqRel) {
            return false;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            me.cpu_filters(); // asked now, so that no start has to
            let env = ProbeEnv::system(&me.inner.ffmpeg, &me.inner.cache);
            let test = if all {
                crate::hw::retest
            } else {
                crate::hw::test_new
            };
            let info = test(&env, &me.inner.cache);
            *lock(&me.inner.report) = info.report.clone();
            tracing::info!(hwaccel = %info.kind, "hardware test done");
            let mut p = lock(&me.inner.proven);
            *lock(&me.inner.hw) = info.tuned(&p.1);
            p.0 = info;
            drop(p);
            me.inner.testing.store(false, Ordering::Release);
        });
        true
    }

    /// Takes the administrator's wishes; the next ffmpeg that starts follows them.
    pub fn tune(&self, t: crate::hw::Tuning) {
        let mut p = lock(&self.inner.proven);
        *lock(&self.inner.hw) = p.0.tuned(&t);
        // Another card deserves its own try, and "the card failed a minute ago" was about the old one.
        *lock(&self.inner.hw_failed_until) = None;
        p.1 = t;
    }

    /// How many parts a conversion runs ahead at most.
    fn encode_ahead(&self) -> u32 {
        let wish = lock(&self.inner.proven).1.ahead_seconds;
        wish.map_or(self.inner.limits.encode_ahead, |s| {
            (s.clamp(10, 300) / ENCODE_SEGMENT_SECS).max(2)
        })
    }

    /// The CPU filters of the ffmpeg build.
    pub fn cpu_filters(&self) -> crate::tonemap::CpuFilters {
        *self
            .inner
            .cpu_filters
            .get_or_init(|| crate::tonemap::detect_cpu_filters(&self.inner.ffmpeg))
    }

    /// Can a picture in Dolby Vision profile 5 be converted in its real colours?
    pub fn converts_dv5(&self) -> bool {
        self.cpu_filters().dovi
    }

    /// The tone-mapping filter for an HDR source: the method the hardware report proved for the
    /// chosen device, else the CPU filter (`tonemapx`, then `zscale` + `tonemap`). Burning a
    /// subtitle needs the CPU filter. `None` when the build has no way at all (the picture is
    /// then converted without tone mapping; the log says so).
    fn tone_for(&self, hw: Hw, burning: bool, gpu_off: bool, dv5: bool) -> Option<ToneMap> {
        let cpu = self.cpu_filters().pick();
        let gpu = if hw == Hw::None || burning || gpu_off {
            None
        } else {
            lock(&self.inner.hw)
                .tonemap()
                .filter(|t| t.fits(hw) && (!dv5 || t.reads_dovi()))
        };
        let pick = gpu.or(cpu);
        if pick.is_none() {
            tracing::warn!(
                "no tone-mapping filter in this ffmpeg: an HDR source keeps its HDR colours"
            );
        }
        pick
    }

    /// Does the chosen card lay this kind of subtitle over the picture itself? A styled one also
    /// needs a transparent picture to be drawn on, which not every ffmpeg makes.
    fn overlays(&self, hw: &HwInfo, styled: bool) -> bool {
        hw.overlays() && (!styled || self.cpu_filters().alphasrc)
    }

    fn current_hw(&self) -> Hw {
        let failed = lock(&self.inner.hw_failed_until).is_some_and(|t| Instant::now() < t);
        if failed {
            Hw::None
        } else {
            lock(&self.inner.hw).hw()
        }
    }

    /// Does this session count for the limits? One that failed or that nobody asks for does not.
    fn holds_place(&self, s: &Session) -> bool {
        !s.failed.load(Ordering::Relaxed)
            && !s.hung.load(Ordering::Relaxed)
            && !s.follows.load(Ordering::Relaxed)
            && self.idle_of(s) < self.inner.limits.idle_kill
    }

    /// Checks the limits; with `reserve` the slot is taken under the same locks, so parallel
    /// callers cannot all pass the check before any of them is counted.
    fn check_limits(
        &self,
        excluding: Option<&Key>,
        user: &str,
        class: Class,
        reserve: bool,
    ) -> Result<Option<Reservation>, EngineError> {
        let l = &self.inner.limits;
        let busy = || EngineError::Busy {
            retry_after: l.busy_retry,
        };
        if let Some(f) = free_bytes(&self.inner.root).filter(|f| *f < l.min_free_bytes) {
            tracing::warn!(
                free_bytes = f,
                min = l.min_free_bytes,
                "transcode refused: too little free disk"
            );
            return Err(busy());
        }
        // Lock order: sessions, then pending.
        let map = lock(&self.inner.sessions);
        let mut pending = lock(&self.inner.pending);
        let (mut total, mut of_user) = (0, 0);
        for (id, s) in map.iter() {
            if excluding == Some(id) || !self.holds_place(s) {
                continue;
            }
            if Class::of(&s.base.video) == class {
                total += 1;
                of_user += usize::from(s.user == user);
            }
        }
        for p in pending.iter().filter(|p| p.class == class) {
            total += 1;
            of_user += usize::from(p.user == user);
        }
        let (max, max_user) = match class {
            Class::Heavy => (l.heavy_global, l.heavy_per_user),
            Class::Light => (l.light_global, l.light_per_user),
            Class::Sound => (l.sound_global, l.sound_per_user),
        };
        if total >= max || of_user >= max_user {
            tracing::warn!(
                ?class,
                user,
                total,
                of_user,
                pending = pending.len(),
                "transcode refused: all slots in use"
            );
            return Err(busy());
        }
        if !reserve {
            return Ok(None);
        }
        let key = self.inner.next_key.fetch_add(1, Ordering::Relaxed);
        pending.push(Pending {
            key,
            user: user.to_owned(),
            class,
        });
        Ok(Some(Reservation {
            inner: Arc::clone(&self.inner),
            key,
        }))
    }

    /// The place of a converted live picture (`live`): it counts like any other converted picture
    /// of this person until the returned value is dropped.
    pub fn reserve_live_picture(
        &self,
        user: &str,
    ) -> Result<Box<dyn std::any::Any + Send>, EngineError> {
        let r = self.check_limits(None, user, Class::Heavy, true)?;
        Ok(Box::new(r))
    }

    /// [`Self::open`] for a player that says where it will begin, in seconds: ffmpeg starts there at
    /// once, beside the requests for the playlist and the init part. Without the place the init part
    /// is asked for first and starts ffmpeg at the beginning of the film, for nothing.
    pub fn open_at(&self, r: OpenRequest, at: f64) -> Result<SessionInfo, EngineError> {
        let (id, user) = (r.session_id.clone(), r.user.clone());
        let info = self.open_cut(r, Some(at), true)?;
        let s = self.session(&id, &user)?;
        let index = info.plan.index_at(at);
        // An open session that was fetched from already goes on where it is.
        if lock(&s.job).is_some() || s.begun.swap(true, Ordering::AcqRel) {
            return Ok(info);
        }
        *lock(&s.last_index) = index;
        let m = self.clone();
        // A failure shows in the request for the segment, which starts ffmpeg again.
        let _ = std::thread::Builder::new()
            .name("play-begin".into())
            .spawn(move || {
                let _gate = lock(&s.start_gate);
                // A request that was faster has started it, maybe at another place.
                if lock(&s.job).is_none() && m.take_over(&s, index).is_none() {
                    let _ = m.ensure_job_gated(&s, index);
                }
            });
        Ok(info)
    }

    /// A session that was cleaned away is opened again for one of its parts: cut as [`Self::open_at`]
    /// cut it, but only the request for that part starts ffmpeg, and there. It ends no
    /// other session that is in use: a late request of the choice before must not take the place of the new one.
    pub fn reopen(&self, r: OpenRequest, at: Option<f64>) -> Result<SessionInfo, EngineError> {
        let key = (r.user.clone(), r.session_id.clone());
        if lock(&self.inner.signed_off)
            .get(&key)
            .is_some_and(|(t, film)| t.elapsed() < SIGNED_OFF && *film == r.input)
        {
            return Err(EngineError::NotFound);
        }
        self.open_cut(r, at, false)
    }

    /// Opens (or reuses) the session and returns its segment plan.
    pub fn open(&self, r: OpenRequest) -> Result<SessionInfo, EngineError> {
        self.open_cut(r, None, true)
    }

    /// Ends what this device still holds of the same film when the person's places, or all of them, are taken:
    /// another quality was chosen, and the player did not sign the one before off. Any other film,
    /// device or person keeps its session.
    fn replace_same_film(&self, r: &OpenRequest) {
        let class = Class::of(&r.video);
        let l = &self.inner.limits;
        let (max, max_all) = match class {
            Class::Heavy => (l.heavy_per_user, l.heavy_global),
            Class::Light => (l.light_per_user, l.light_global),
            Class::Sound => return,
        };
        let all = snapshot_sessions(&self.inner);
        let held: Vec<_> = all
            .iter()
            .filter(|s| Class::of(&s.base.video) == class && self.holds_place(s))
            .collect();
        let mine: Vec<_> = held.iter().filter(|s| s.user == r.user).collect();
        if mine.len() < max && held.len() < max_all {
            return;
        }
        let same: Vec<_> = mine
            .iter()
            .filter(|s| s.device == r.device && s.base.input == r.input && s.key.1 != r.session_id)
            .collect();
        // With places of their own left, only a device that plays the film once has surely left that
        // one: two at a time are two players under one name, and neither may lose its picture.
        if mine.len() < max && same.len() > 1 {
            return;
        }
        // The one asked for longest ago is the one that was left.
        if let Some(s) = same.into_iter().min_by_key(|s| *lock(&s.last_req)) {
            tracing::info!(session = %s.key.1, "conversion ended: the same device asked for the same film again");
            self.kill_session(&s.key.1, &s.key.0);
        }
    }

    /// Waits until nobody else opens this session, at most as long as for a keyframe scan (which is
    /// what the other one is busy with then).
    fn opening(&self, key: &Key) -> Result<Opening<'_>, EngineError> {
        let l = &self.inner.limits;
        let (mut keys, _) = self
            .inner
            .opened
            .wait_timeout_while(lock(&self.inner.opening), l.index_wait, |k| k.contains(key))
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !keys.insert(key.clone()) {
            return Err(EngineError::Busy {
                retry_after: l.busy_retry,
            });
        }
        Ok(Opening {
            inner: &self.inner,
            key: key.clone(),
        })
    }

    fn open_cut(
        &self,
        r: OpenRequest,
        at: Option<f64>,
        replace: bool,
    ) -> Result<SessionInfo, EngineError> {
        if !valid_session_id(&r.session_id) {
            return Err(EngineError::invalid(
                "PlaySessionId",
                "not a valid session id",
            ));
        }
        let heavy = matches!(r.video, VideoMode::H264 { .. } | VideoMode::Hevc { .. });
        // Audio only: no keyframes to cut at, so equal segments like an encode, but no GPU slot.
        let audio_only = r.video == VideoMode::None;
        let ass_pos = r.ass.as_ref().map(|a| a.sub_pos);
        let skey: Key = (r.user.clone(), r.session_id.clone());
        let dir = session_dir(&self.inner.root, &r.user, &r.session_id);
        let _opening = self.opening(&skey)?;
        let mut was = None;
        {
            let mut map = lock(&self.inner.sessions);
            if let Some(s) = map.get(&skey) {
                let same = s.level == r.level
                    && s.base.video == r.video
                    && s.base.audio == r.audio
                    && s.base.audio_pos == r.audio_pos
                    && s.base.burn_sub == r.burn_sub
                    && s.base.ass.map(|a| a.sub_pos) == ass_pos
                    && s.base.input == r.input;
                if same {
                    *lock(&s.last_req) = self.now();
                    return Ok(SessionInfo {
                        plan: Arc::clone(&s.plan),
                        heavy: s.heavy,
                    });
                }
                // The playlist of another quality of the film that plays: the player only looks at it.
                if replace
                    && r.level.is_some()
                    && r.level != s.level
                    && s.level.is_some()
                    // Another file of the same film counts its tracks by itself.
                    && (s.base.input != r.input
                        || s.base.audio_pos == r.audio_pos
                            && s.base.burn_sub == r.burn_sub
                            && s.base.ass.map(|a| a.sub_pos) == ass_pos)
                {
                    let s = Arc::clone(s);
                    drop(map);
                    *lock(&s.last_req) = self.now();
                    let plan = if heavy && s.heavy {
                        Arc::clone(&s.plan)
                    } else {
                        let idx = self.index_for_open(&r, heavy)?;
                        Arc::new(plan_for(&idx, Class::of(&r.video), at))
                    };
                    return Ok(SessionInfo { plan, heavy });
                }
                // Another stream under the same id (audio track or burned-in subtitle change):
                // start over. The old ffmpeg dies now: the new job writes into the same folder.
                let old = map.remove(&skey);
                drop(map);
                if let Some(old) = old {
                    let i = *lock(&old.last_index);
                    was = old.plan.segments.get(i as usize).map(|p| p.start);
                    end_session(&self.inner.root, &old);
                }
            }
        }
        // Like Jellyfin's TranscodeManager: a new start from the same user and device ends that
        // device's earlier encodes first, so a closed tab or killed app never blocks the
        // next start. Other devices of the user keep theirs (the per-user limit still holds).
        for (_, id) in self.sessions_of_device(&r.user, &r.device) {
            if id != r.session_id && self.session_quiet(&r.user, &id) {
                self.kill_session(&id, &r.user);
            }
        }
        if replace {
            self.replace_same_film(&r);
        }
        // Who watches what is being converted already costs the card nothing.
        let follows =
            heavy && self.runs_already(&r, was.or(at).filter(|_| !replace).unwrap_or(0.0));
        let reservation = if follows {
            None
        } else {
            self.check_limits(None, &r.user, Class::of(&r.video), true)?
        };
        let idx = match r.disc.as_ref() {
            Some(d) => self.disc_index(d)?,
            None => self.index_for_open(&r, heavy || audio_only)?,
        };
        let plan = Arc::new(plan_for(&idx, Class::of(&r.video), at));
        let keyframes = if !heavy && !audio_only && crate::keyframes::seeks_by_index(&r.input) {
            idx.keyframes
        } else {
            Vec::new()
        };
        std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
        // One lock for both reads: a second lock() in the same struct literal deadlocks,
        // because the first guard lives until the end of the statement.
        let (hw_device, hw_decode) = {
            let hw = lock(&self.inner.hw);
            let burning = r.burn_sub.is_some() || r.ass.is_some();
            let decode = heavy
                && r.disc.is_none()
                && (!r.deinterlace || hw.deinterlaces())
                && (!burning || self.overlays(&hw, r.ass.is_some()))
                && r.src_codec
                    .as_deref()
                    .is_some_and(|c| hw.can_hw_decode(c, r.src_ten_bit));
            (hw.device.clone().unwrap_or_default(), decode)
        };
        let base = JobSpec {
            input: r.input,
            video: r.video,
            audio: r.audio,
            audio_pos: r.audio_pos,
            start_segment: 0,
            start_time: 0.0,
            cuts: Vec::new(),
            hw: Hw::None,
            hw_device,
            out_dir: dir.clone(),
            burn_sub: r.burn_sub,
            burn_size: r.burn_size,
            hw_decode,
            hw_overlay: false,
            hw_deinterlace: false,
            tone: None,
            low_power: false,
            ass: r.ass.as_ref().map(|a| AssBurn { sub_pos: a.sub_pos }),
            deinterlace: r.deinterlace,
            cpu: self.cpu_now(),
        };
        if let Some(a) = r.ass.as_ref().filter(|_| heavy) {
            link_ass_sources(&dir, &base.input, &a.fonts)
                .map_err(|e| EngineError::Io(format!("subtitle fonts: {e}")))?;
        }
        // The init part carries no place of its own. The quality before knows where the player is by
        // now; `at` is only where it began.
        let place = was.or(at).filter(|_| !replace);
        let s = Arc::new(Session {
            _in_use: engine_domain::in_use::InUse::new(Path::new(&base.input)),
            key: skey.clone(),
            disc_parts: r.disc.map(|d| d.parts).unwrap_or_default(),
            user: r.user,
            device: r.device,
            heavy,
            dir,
            base,
            level: r.level,
            plan: Arc::clone(&plan),
            keyframes,
            last_req: Mutex::new(self.now()),
            last_index: Mutex::new(place.map_or(0, |t| plan.index_at(t))),
            begun: std::sync::atomic::AtomicBool::new(false),
            job: Mutex::new(None),
            quick_failures: Mutex::new(0),
            hw_decode_off: std::sync::atomic::AtomicBool::new(false),
            ended: std::sync::atomic::AtomicBool::new(false),
            tone_off: std::sync::atomic::AtomicBool::new(false),
            lp_off: std::sync::atomic::AtomicBool::new(false),
            paused: AtomicBool::new(false),
            taken: Mutex::default(),
            follows: AtomicBool::new(follows),
            lent: Mutex::new(None),
            src_hdr: r.src_hdr || r.src_dv5,
            src_dv5: r.src_dv5,
            finished_ok: Mutex::new(false),
            failed: std::sync::atomic::AtomicBool::new(false),
            hung: std::sync::atomic::AtomicBool::new(false),
            restarts: Mutex::new(VecDeque::new()),
            start_gate: Mutex::new(()),
            aligning: Mutex::new(()),
            form: r.form,
            waiting: AtomicU32::new(0),
        });
        {
            // The slot moves from "pending" to "session" without a gap for other callers.
            let mut map = lock(&self.inner.sessions);
            map.insert(skey, s);
            drop(reservation);
        }
        Ok(SessionInfo { plan, heavy })
    }

    /// A DVD folder plans equal segments over the summed duration (it always encodes, so there
    /// is no keyframe index; the cached index of one VOB would be too short).
    fn disc_index(&self, d: &DiscInput) -> Result<KeyframeIndex, EngineError> {
        let duration = if d.duration > 0.0 {
            d.duration
        } else {
            d.parts
                .iter()
                .filter_map(|p| crate::keyframes::quick_duration(&self.inner.ffprobe, p))
                .sum()
        };
        if duration <= 0.0 {
            return Err(EngineError::invalid(
                "input",
                "the length of this DVD folder is unknown",
            ));
        }
        Ok(KeyframeIndex {
            keyframes: Vec::new(),
            duration,
        })
    }

    /// The index a new session plans with. A cached index is exact. An encode forces its own
    /// keyframes, so it plans equal segments from the container duration and never waits for a
    /// scan (which then runs in the background). A copy cuts at the file's own keyframes, so it
    /// waits for the exact scan: equal entries over 4-8 s segments stopped Safari's clock at 0.
    fn index_for_open(&self, r: &OpenRequest, heavy: bool) -> Result<KeyframeIndex, EngineError> {
        let (f, size, mt, cache) = (&r.input, r.size, r.mtime_ns, &self.inner.cache);
        if let Some(i) = cached_index(f, size, mt, cache) {
            return Ok(i);
        }
        let known = r.duration.filter(|d| d.is_finite() && *d > 0.0);
        let estimate = heavy
            .then(|| known.or_else(|| crate::keyframes::quick_duration(&self.inner.ffprobe, f)))
            .flatten();
        if let Some(duration) = estimate {
            tracing::info!(file = %f.display(), duration, "keyframe index not built yet: the encode plans equal segments");
            return Ok(KeyframeIndex {
                keyframes: Vec::new(),
                duration,
            });
        }
        // Bounded: the wait for a probe slot and for another scan of the same file (not the scan
        // itself, whose own failure is a real error) must not hang the open until the encodes end.
        let busy = || EngineError::Busy {
            retry_after: self.inner.limits.busy_retry,
        };
        let wait = self.inner.limits.index_wait;
        let deadline = Instant::now() + wait;
        let slots = self.inner.probe.of(f);
        let Some(_slot) = slots.take_until(deadline) else {
            tracing::warn!(
                file = %f.display(),
                waited_secs = wait.as_secs(),
                "play start refused: no keyframe scan slot free (other starts are scanning)"
            );
            return Err(busy());
        };
        crate::keyframes::keyframe_index_with(
            &self.inner.ffprobe,
            f,
            size,
            mt,
            cache,
            crate::keyframes::ScanCtl {
                wait_until: Some(deadline),
                ..Default::default()
            },
        )
        .map_err(|e| {
            if is_busy(&e) {
                tracing::warn!(
                    file = %f.display(),
                    waited_secs = wait.as_secs(),
                    "play start refused: another scan of this file did not finish in time"
                );
                busy()
            } else {
                e
            }
        })
    }

    /// Builds the keyframe index of a file in the background (one scan per file at a time, at most
    /// the probe slots at once). Nothing happens when the index exists or is being built.
    /// `stop` kills the scan, `pause` stops it while somebody plays.
    pub fn warm_index(
        &self,
        input: &Path,
        size: u64,
        mtime_ns: i64,
        stop: Option<Arc<AtomicBool>>,
        pause: Option<Arc<AtomicBool>>,
    ) {
        if cached_index(input, size, mtime_ns, &self.inner.cache).is_some()
            || crate::keyframes::index_building(input, size, mtime_ns)
        {
            return;
        }
        let (inner, input) = (Arc::clone(&self.inner), input.to_path_buf());
        // A whole-file packet scan competes with a running encode for CPU and disk (measured on
        // the N100: 1.5x instead of 2.1x). Without a caller's flag the scan stands still while
        // any heavy job runs.
        let done = Arc::new(AtomicBool::new(false));
        let pause = pause.unwrap_or_else(|| {
            let flag = Arc::new(AtomicBool::new(false));
            let (f, i, d) = (Arc::clone(&flag), Arc::clone(&inner), Arc::clone(&done));
            let _ = std::thread::Builder::new()
                .name("keyframes-pause".into())
                .spawn(move || {
                    while !d.load(Ordering::Acquire) {
                        f.store(heavy_running(&i), Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(500));
                    }
                });
            flag
        });
        let pause = Some(pause);
        let _ = std::thread::Builder::new()
            .name("keyframes".into())
            .spawn(move || {
                let _done = DoneGuard(done);
                let slots = inner.probe.of(&input);
                let slot = PausableSlot::take(&slots);
                let hook = |p: bool| slot.on_pause(p);
                if let Err(e) = crate::keyframes::keyframe_index_with(
                    &inner.ffprobe,
                    &input,
                    size,
                    mtime_ns,
                    &inner.cache,
                    // Not `background`: this is the play start's own scan (the open waits
                    // for it), only the slot is a background one.
                    crate::keyframes::ScanCtl {
                        stop: stop.as_deref(),
                        pause: pause.as_deref(),
                        on_pause: Some(&hook),
                        wait_until: None,
                        background: false,
                    },
                ) {
                    tracing::debug!(file = %input.display(), error = %e, "background keyframe index failed");
                }
            });
    }

    /// Runs the scan on the calling thread (the media job): same dedupe, probe slot and pause.
    pub fn build_index(
        &self,
        input: &Path,
        size: u64,
        mtime_ns: i64,
        stop: &AtomicBool,
        pause: &AtomicBool,
    ) -> Result<(), EngineError> {
        let slots = self.inner.probe.of(input);
        let slot = PausableSlot::take(&slots);
        let hook = |p: bool| slot.on_pause(p);
        crate::keyframes::keyframe_index_with(
            &self.inner.ffprobe,
            input,
            size,
            mtime_ns,
            &self.inner.cache,
            crate::keyframes::ScanCtl {
                stop: Some(stop),
                pause: Some(pause),
                on_pause: Some(&hook),
                wait_until: None,
                background: true,
            },
        )
        .map(|_| ())
    }

    fn session(&self, id: &str, user: &str) -> Result<Arc<Session>, EngineError> {
        lock(&self.inner.sessions)
            .get(&(user.to_owned(), id.to_owned()))
            .cloned()
            .ok_or(EngineError::NotFound)
    }

    /// The bytes of segment `index` (`-1` is the init segment), starting or restarting the job
    /// when needed and waiting until the segment is complete. Blocking; servers use
    /// [`begin`](Self::begin) and [`poll`](Self::poll) so no thread sleeps here.
    pub fn segment(&self, id: &str, user: &str, index: i64) -> Result<SegmentFile, EngineError> {
        let mut w = self.begin(id, user, index)?;
        loop {
            if let Some(f) = self.poll(&mut w)? {
                return Ok(f);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// [`Self::begin`] for a part of one quality of several: not found while another one runs, so that the caller opens
    /// this one ([`Self::reopen`]).
    pub fn begin_level(
        &self,
        id: &str,
        user: &str,
        index: i64,
        level: Option<u32>,
    ) -> Result<Waiter, EngineError> {
        let s = self.session(id, user)?;
        if level.is_some() && s.level != level {
            return Err(EngineError::NotFound);
        }
        self.begin_in(s, index)
    }

    /// Starts waiting for segment `index` (`-1` is the init segment). Busy when the session
    /// or the server already has too many waiting requests.
    pub fn begin(&self, id: &str, user: &str, index: i64) -> Result<Waiter, EngineError> {
        self.begin_in(self.session(id, user)?, index)
    }

    fn begin_in(&self, s: Arc<Session>, index: i64) -> Result<Waiter, EngineError> {
        let l = &self.inner.limits;
        *lock(&s.last_req) = self.now();
        let want_init = index == crate::INIT_INDEX;
        let idx = if want_init {
            0u32
        } else {
            let i = u32::try_from(index).map_err(|_| EngineError::NotFound)?;
            if i as usize >= s.plan.len() {
                return Err(EngineError::NotFound);
            }
            i
        };
        let busy = || EngineError::Busy {
            retry_after: l.busy_retry,
        };
        if s.waiting.fetch_add(1, Ordering::AcqRel) >= l.waiters_per_session {
            s.waiting.fetch_sub(1, Ordering::AcqRel);
            return Err(busy());
        }
        if self.inner.waiting.fetch_add(1, Ordering::AcqRel) >= l.waiters_global {
            self.inner.waiting.fetch_sub(1, Ordering::AcqRel);
            s.waiting.fetch_sub(1, Ordering::AcqRel);
            return Err(busy());
        }
        s.begun.store(true, Ordering::Release);
        if !want_init {
            *lock(&s.last_index) = idx;
            cleanup_behind(&s.dir, idx, s.parts(l.keep_segments));
        }
        // The disk budget holds on the segment path too, not only when a job starts.
        let over = free_bytes(&self.inner.root).is_some_and(|f| f < l.min_free_bytes)
            || dir_bytes(&s.dir) > l.max_job_bytes && {
                cleanup_behind(&s.dir, idx, 2);
                dir_bytes(&s.dir) > l.max_job_bytes
            };
        if over {
            s.waiting.fetch_sub(1, Ordering::AcqRel);
            self.inner.waiting.fetch_sub(1, Ordering::AcqRel);
            return Err(busy());
        }
        Ok(Waiter {
            s,
            inner: Arc::clone(&self.inner),
            idx,
            want_init,
            deadline: Instant::now() + l.wait_timeout,
            attempts: 0,
            need_job: true,
            held: false,
            read: None,
        })
    }

    /// One non-blocking step: the segment when it is complete, `None` while it is not, an error
    /// when the wait is over (deadline, ffmpeg failure, busy restart).
    pub fn poll(&self, w: &mut Waiter) -> Result<Option<SegmentFile>, EngineError> {
        let s = Arc::clone(&w.s);
        if s.ended.load(Ordering::Acquire) {
            return Err(EngineError::NotFound);
        }
        // Notice a job that ended cleanly (its last segment is complete then).
        let state = self.job_state(&s);
        if let Some(f) = self.ready(&s, w.idx, w.want_init) {
            s.hung.store(false, Ordering::Relaxed);
            return Ok(Some(f));
        }
        if matches!(state, JobState::Gone) && w.need_job {
            let index = match w.want_init {
                true => *lock(&s.last_index),
                false => w.idx,
            };
            let all = self.inner.limits.wait_timeout;
            let waited = all.saturating_sub(w.deadline.saturating_duration_since(Instant::now()));
            let _gate = lock(&s.start_gate);
            match self.take_over(&s, index) {
                Some(true) => return Ok(self.ready(&s, w.idx, w.want_init)),
                Some(false) if waited < TAKE_WAIT.min(all / 2) => return Ok(None),
                _ => {}
            }
        }
        if matches!(state, JobState::Running) && !w.need_job {
            let (now, hang) = (Instant::now(), self.inner.limits.hang_after);
            // One that was halted on purpose reads nothing either: it says nothing.
            let read = || {
                let g = lock(&s.job);
                g.as_ref()
                    .filter(|j| !j.stopped)
                    .and_then(|j| crate::proc::bytes_read(j.child.id()))
            };
            if now > w.deadline {
                if w.read
                    .is_some_and(|(n, at)| now >= at + hang && read() == Some(n))
                {
                    tracing::warn!(session = %s.key.1, "ffmpeg reads nothing any more (its disk or share does not answer), its place is free");
                    s.hung.store(true, Ordering::Relaxed);
                }
                return Err(EngineError::Io("segment timed out".into()));
            }
            // Asked a little early, so that `hang` is over when the deadline comes.
            if w.read.is_none() && now + hang + hang / 4 >= w.deadline {
                w.read = read().map(|n| (n, now));
            }
            return Ok(None);
        }
        if !w.need_job {
            // The job ended without the segment.
            w.attempts += 1;
            if let JobState::QuickFail = state {
                if s.base.hw_decode
                    && self.current_hw() != Hw::None
                    && !s.hw_decode_off.swap(true, Ordering::AcqRel)
                {
                    // First step down: keep the GPU encode, decode in software.
                    tracing::warn!("hardware decode failed at start, decoding in software");
                } else if s.src_hdr
                    && s.heavy
                    && self.current_hw() != Hw::None
                    && !s.tone_off.swap(true, Ordering::AcqRel)
                {
                    // Second step: the GPU tone-mapping filter may be what failed.
                    tracing::warn!(
                        "hardware tone mapping failed at start, tone mapping on the CPU"
                    );
                    w.attempts = w.attempts.saturating_sub(1);
                } else if self.current_hw() != Hw::None
                    && lock(&self.inner.hw).low_power()
                    && !s.lp_off.swap(true, Ordering::AcqRel)
                {
                    // Third step: the low-power encoder is not usable on this chip/driver.
                    tracing::warn!("low-power encode failed at start, using the normal encoder");
                    w.attempts = w.attempts.saturating_sub(1);
                } else if self.current_hw() != Hw::None {
                    tracing::warn!("hardware encode failed at start, using software for 10 min");
                    *lock(&self.inner.hw_failed_until) =
                        Some(Instant::now() + Duration::from_secs(600));
                } else {
                    let mut f = lock(&s.quick_failures);
                    *f += 1;
                    if *f >= 2 {
                        s.failed.store(true, Ordering::Relaxed);
                        return Err(EngineError::Io("ffmpeg failed to start".into()));
                    }
                }
            }
            if w.attempts >= 3 {
                s.failed.store(true, Ordering::Relaxed);
                return Err(EngineError::Io("ffmpeg stopped before the segment".into()));
            }
            w.need_job = true;
        }
        // The init part is the same in every segment of the session: a request for it waits for whatever job runs
        // (a resume starts at segment 281, not 0) instead of restarting it at 0. The two requests restarted each
        // other until the restart guard answered 429, which Safari reports as a decode error.
        let running = matches!(state, JobState::Running);
        if w.attempts < 3 && !(w.want_init && running) {
            let idx = if w.want_init {
                *lock(&s.last_index)
            } else {
                w.idx
            };
            // While this one waited out the gap the player jumped on: its newer request gets the job.
            // A player asks for neighbours in any order, so near means near on either side.
            let newest = *lock(&s.last_index);
            if w.held && !w.want_init && idx.abs_diff(newest) > s.parts(self.inner.limits.far_seek)
            {
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(1),
                });
            }
            // Starting at the earlier of two neighbours serves both.
            let earlier = w.held && newest < idx && !s.dir.join(format!("{newest}.m4s")).is_file();
            let from = if earlier { newest } else { idx };
            if !self.ensure_job(&s, from)? {
                // A second jump right after the first: the segment waits out the gap and asks again.
                w.held = true;
                return Ok(None);
            }
        }
        w.need_job = false;
        Ok(None)
    }

    /// A segment file is complete once the next one exists (ffmpeg opens it after closing this
    /// one) or the job ended cleanly and this is its last. Never serves a growing file.
    fn ready(&self, s: &Session, idx: u32, init: bool) -> Option<SegmentFile> {
        let init_path = s.dir.join("init.mp4");
        if init && let Ok(m) = std::fs::metadata(&init_path) {
            return Some(SegmentFile {
                path: init_path,
                offset: 0,
                len: m.len(),
            });
        }
        let idx = if init {
            first_complete_segment(s)?
        } else {
            idx
        };
        let this = s.dir.join(format!("{idx}.m4s"));
        if !this.is_file() {
            return None;
        }
        if !init {
            let last = idx as usize + 1 == s.plan.len();
            // Sound that goes on after the picture stays in the piece of the last picture: the plan
            // has one more, ffmpeg does not. After a clean end its highest piece is whole too.
            let done = lock(&s.taken).contains(&idx)
                || !last && s.dir.join(format!("{}.m4s", idx + 1)).is_file()
                || *lock(&s.finished_ok) && (last || highest_segment(&s.dir) == Some(idx));
            if !done {
                return None;
            }
        }
        let sp = crate::fmp4::split(&this)?;
        if !init {
            // Two players may ask for one piece at once; neither may read it half corrected.
            let _one = lock(&s.aligning);
            if let Err(e) = crate::fmp4::align_picture(&this, s.form) {
                tracing::warn!(session = %s.key.1, segment = idx, error = %e, "could not align picture and sound, the piece is made again");
                let _ = std::fs::remove_file(&this);
                return None;
            }
        }
        if !init_path.is_file() {
            let tmp = s.dir.join("init.tmp");
            if std::fs::write(&tmp, &sp.init).is_ok() {
                let _ = std::fs::rename(&tmp, &init_path);
            }
        }
        if init {
            return Some(SegmentFile {
                path: init_path,
                offset: 0,
                len: sp.init.len() as u64,
            });
        }
        Some(SegmentFile {
            path: this,
            offset: sp.body_start,
            len: sp.body_len,
        })
    }

    /// How this ffmpeg and the administrator want the processor to work. A session keeps it: the head of its stream
    /// names it once.
    fn cpu_now(&self) -> crate::chain::CpuEnc {
        let mut cpu = lock(&self.inner.proven).1.cpu();
        // Only what is known already: a start does not wait for the question.
        cpu.fdk_aac = self.inner.cpu_filters.get().is_some_and(|f| f.fdk_aac);
        cpu
    }

    /// Is somebody's ffmpeg making exactly this picture and sound right now, at the place where this one begins?
    fn runs_already(&self, r: &OpenRequest, at: f64) -> bool {
        let cpu = self.cpu_now();
        let all = snapshot_sessions(&self.inner);
        let following = all.iter().filter(|s| s.follows.load(Ordering::Relaxed));
        following.count() < MOST_FOLLOWERS
            && all.iter().any(|p| {
                let b = &p.base;
                (p.key.0 != r.user || p.key.1 != r.session_id)
                    && lends(p)
                    && p.form == r.form
                    && b.input == r.input
                    && b.video == r.video
                    && b.audio == r.audio
                    && (b.audio_pos, b.burn_sub) == (r.audio_pos, r.burn_sub)
                    && b.ass.map(|a| a.sub_pos) == r.ass.as_ref().map(|a| a.sub_pos)
                    && b.cpu == cpu
                    && {
                        let index = p.plan.index_at(at);
                        let works = lock(&p.job).as_ref().map(|j| j.start);
                        works.is_some_and(|start| {
                            self.ready(p, index, false).is_some() || self.comes(p, start, index)
                        })
                    }
            })
    }

    /// Will the ffmpeg of `p`, which began at part `start`, soon make this part?
    fn comes(&self, p: &Session, start: u32, index: u32) -> bool {
        let next = highest_segment(&p.dir).map_or(start, |h| h.max(start));
        (next..=next.saturating_add(p.parts(self.inner.limits.far_seek))).contains(&index)
    }

    /// Two people watch the same at nearly the same place (together, or one after the other): the second gets the
    /// parts the first one's ffmpeg makes instead of an ffmpeg of its own. `None`: nobody has or makes this part.
    /// `Some(false)`: it is being made right now.
    fn take_over(&self, s: &Session, index: u32) -> Option<bool> {
        if !s.heavy {
            return None;
        }
        let same = |p: &Session| {
            let (a, b) = (&p.base, &s.base);
            p.key != s.key
                && lends(p)
                && p.form == s.form
                && a.input == b.input
                && a.video == b.video
                && a.audio == b.audio
                && (a.audio_pos, a.burn_sub, a.ass) == (b.audio_pos, b.burn_sub, b.ass)
                && a.cpu == b.cpu
                && p.plan.len() == s.plan.len()
        };
        let mut coming = false;
        for p in snapshot_sessions(&self.inner).iter().filter(|p| same(p)) {
            let works = {
                let mut g = lock(&p.job);
                g.as_mut()
                    .and_then(|j| matches!(j.child.try_wait(), Ok(None)).then_some(j.start))
            };
            if let Some(f) = self.ready(p, index, false) {
                // Nobody corrects it while it is copied.
                let _one = lock(&p.aligning);
                let tmp = s.dir.join("taken.tmp");
                let to = s.dir.join(format!("{index}.m4s"));
                if std::fs::copy(&f.path, &tmp).is_ok() && std::fs::rename(&tmp, &to).is_ok() {
                    lock(&s.taken).insert(index);
                    // No ffmpeg of its own, so no place either, also after the other one has finished.
                    s.follows.store(true, Ordering::Relaxed);
                    if works.is_some() {
                        *lock(&p.lent) = Some((Instant::now(), index));
                    }
                    return Some(true);
                }
            } else if let Some(start) = works {
                if self.comes(p, start, index) {
                    *lock(&p.lent) = Some((Instant::now(), index));
                    coming = true;
                }
            } else if p.key < s.key && p.start_gate.try_lock().is_err() {
                // Both begin at the same moment: one of them goes first.
                coming = true;
            }
        }
        coming.then_some(false)
    }

    fn job_state(&self, s: &Session) -> JobState {
        let mut g = lock(&s.job);
        let Some(j) = g.as_mut() else {
            return JobState::Gone;
        };
        match j.child.try_wait() {
            Ok(None) => JobState::Running,
            Ok(Some(st)) => {
                let quick = !st.success() && j.started.elapsed() < Duration::from_secs(5);
                tracing::debug!(session = %s.key.1, start_segment = j.start, status = %st, "ffmpeg ended");
                if st.success() {
                    *lock(&s.finished_ok) = true;
                } else {
                    log_failure(s, j.start, &st.to_string());
                }
                *g = None;
                if quick {
                    JobState::QuickFail
                } else {
                    JobState::Gone
                }
            }
            Err(_) => {
                *g = None;
                JobState::Gone
            }
        }
    }

    /// `Ok(false)`: the running job should restart but the previous restart is younger than the
    /// gap; the caller waits and asks again (a scrubbing player jumps twice within a second).
    fn ensure_job(&self, s: &Arc<Session>, index: u32) -> Result<bool, EngineError> {
        // One start per session at a time: the second caller then sees the first one's job.
        let _gate = lock(&s.start_gate);
        self.ensure_job_gated(s, index)
    }

    fn ensure_job_gated(&self, s: &Arc<Session>, index: u32) -> Result<bool, EngineError> {
        let l = &self.inner.limits;
        let mut g = lock(&s.job);
        let mut restart = true;
        let mut was_alive = false;
        if let Some(j) = g.as_mut() {
            let ended = j.child.try_wait();
            let alive = matches!(ended, Ok(None));
            // It ended well between the look of `poll` and this one: the part is there, whole. Another run
            // would write it again, a picture or two away from what this one wrote.
            if index >= j.start
                && matches!(ended, Ok(Some(st)) if st.success())
                && s.dir.join(format!("{index}.m4s")).is_file()
            {
                return Ok(true);
            }
            let highest = highest_segment(&s.dir);
            let produced = highest.map_or(j.start.saturating_sub(1), |h| {
                h.max(j.start.saturating_sub(1))
            });
            was_alive = alive;
            // What lies far behind the player was deleted (`cleanup_behind`), and the running job never
            // goes back to write it again. Before its first part nothing is written, so nothing was deleted.
            let deleted = highest.is_some_and(|h| (j.start..h).contains(&index))
                && !s.dir.join(format!("{index}.m4s")).is_file();
            restart = !alive
                || deleted
                || index < j.start
                || index > produced.saturating_add(s.parts(l.far_seek));
            if !restart && j.stopped {
                signal_group(&j.child, false);
                j.stopped = false;
            }
        }
        if !restart {
            return Ok(true);
        }
        // No job lock across the limit check (it takes the sessions lock) or the landing probe
        // (an ffmpeg run): other threads need the job lock to look at this session.
        drop(g);
        if was_alive {
            // A seek restart of a running job: bounded, so a client cannot make the server
            // start ffmpeg in a loop.
            let mut r = lock(&s.restarts);
            while r
                .front()
                .is_some_and(|t| t.elapsed() > Duration::from_secs(60))
            {
                r.pop_front();
            }
            let in_gap = r.back().is_some_and(|t| t.elapsed() < l.restart_gap);
            if r.len() >= l.restart_burst {
                tracing::warn!(
                    restarts = r.len(),
                    "transcode refused: too many jumps this minute"
                );
                return Err(EngineError::Busy {
                    retry_after: Duration::from_secs(1),
                });
            }
            // A scrubbing player jumps twice a second: the request waits out the gap. No player asks
            // again after a refusal: hls.js gives up on any 4xx, Safari calls the film broken.
            if in_gap {
                return Ok(false);
            }
            drop(r);
        }
        // Every start counts, restart or not (a client cycling open/stop/open included).
        self.allow_start(s)?;
        if was_alive {
            lock(&s.restarts).push_back(Instant::now());
        }
        // Whoever watched along and lost the other one (that one jumped, say) goes on, also when every place is taken:
        // a film does not end in the middle for that. From here on it counts like any other.
        if !s.follows.swap(false, Ordering::Relaxed) {
            self.check_limits(Some(&s.key), &s.user, Class::of(&s.base.video), false)?;
        }
        // The old job (if any) dies here, its group with it; its last file may be partial.
        stop_job(s, &mut lock(&s.job));
        *lock(&s.finished_ok) = false;
        remove_tmp_files(&s.dir);
        let mut spec = s.base.clone();
        spec.hw = if s.heavy { self.current_hw() } else { Hw::None };
        spec.hw_decode =
            spec.hw != Hw::None && spec.hw_decode && !s.hw_decode_off.load(Ordering::Acquire);
        spec.low_power = spec.hw != Hw::None
            && !s.lp_off.load(Ordering::Acquire)
            && lock(&self.inner.hw).low_power();
        if spec.hw_decode {
            let hw = lock(&self.inner.hw);
            spec.hw_deinterlace = hw.deinterlaces();
            spec.hw_overlay = self.overlays(&hw, spec.ass.is_some());
        }
        if s.heavy && s.src_hdr {
            let burning = spec.burn_sub.is_some() || spec.ass.is_some();
            let tone_off = s.tone_off.load(Ordering::Acquire);
            let on_cpu = burning && !spec.hw_overlay;
            spec.tone = self.tone_for(spec.hw, on_cpu, tone_off, s.src_dv5);
            if burning && spec.tone.is_none_or(|t| !t.on_gpu()) {
                // The colours are made on the CPU, so the subtitle is laid over there as well.
                spec.hw_overlay = false;
            }
        }
        spec.start_segment = index;
        spec.start_time = s.plan.segments.get(index as usize).map_or(0.0, |x| x.start);
        if index == 0 {
            spec.start_time = 0.0;
        }
        let mut base = spec.start_time;
        // An ffmpeg of its own, before the one that is waited for: only where it can say something new.
        if !s.heavy
            && index > 0
            && s.base.video != VideoMode::None
            && !crate::keyframes::landing_is_known(&s.keyframes, base)
        {
            // Where the seek really lands decides where the cuts are counted from.
            base = crate::keyframes::landing(
                &self.inner.ffmpeg,
                &s.dir,
                &spec.input,
                spec.seek_time(),
            )
            .unwrap_or(base)
            // The restart drops what lies before the segment start, so counting begins there.
            .max(base);
        }
        spec.cuts = s
            .plan
            .segments
            .iter()
            .skip(index as usize + 1)
            .map(|x| x.start - base)
            .collect();
        let mut cmd = Command::new(&self.inner.ffmpeg);
        let argv = if s.disc_parts.is_empty() {
            build_argv(&spec)
        } else {
            crate::disc::build_disc_argv(&spec, &s.disc_parts)
                .map_err(|e| EngineError::invalid("input", e.to_string()))?
        };
        cmd.args(argv).current_dir(&s.dir);
        crate::proc::clean_env(&mut cmd);
        self.inner
            .starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::debug!(session = %s.key.1, index, was_alive, start_time = spec.start_time, argv = ?cmd.get_args().collect::<Vec<_>>(), "ffmpeg start");
        let mut g = lock(&s.job);
        // Under the job lock, as in `end_session`: the folder is there until the lock is free.
        if s.ended.load(Ordering::Acquire) {
            return Err(EngineError::NotFound);
        }
        // A parallel call may have started a job while the landing probe ran.
        stop_job(s, &mut g);
        drop_from(&s.dir, index);
        lock(&s.taken).retain(|n| *n < index);
        let mut child = crate::proc::spawn_group_piped(&mut cmd, Some(&s.dir.join(ERRLOG)), true)
            .map_err(|e| EngineError::Io(format!("ffmpeg: {e}")))?;
        let speed = Arc::new(AtomicU32::new(0));
        if let Some(out) = child.stdout.take() {
            crate::proc::read_progress(out, Arc::clone(&speed));
        }
        // After a crash the next start finds the process by this file (see `kill_orphans`).
        let _ = std::fs::write(s.dir.join(PIDFILE), child.id().to_string());
        *g = Some(Job {
            child,
            speed,
            start: index,
            started: Instant::now(),
            stopped: false,
            share: BEATS,
        });
        Ok(true)
    }

    /// Token buckets for every ffmpeg start: per user and per session, `*_starts_per_min` within
    /// a sliding minute. Takes a token from both only when both have one.
    fn allow_start(&self, s: &Session) -> Result<(), EngineError> {
        let l = &self.inner.limits;
        let minute = Duration::from_secs(60);
        let busy = EngineError::Busy {
            retry_after: l.busy_retry,
        };
        let mut users = lock(&self.inner.user_starts);
        users.retain(|_, q| q.back().is_some_and(|t| t.elapsed() <= minute));
        let mut sessions = lock(&self.inner.session_starts);
        sessions.retain(|_, q| q.back().is_some_and(|t| t.elapsed() <= minute));
        let mine = sessions.entry(s.key.clone()).or_default();
        while mine.front().is_some_and(|t| t.elapsed() > minute) {
            mine.pop_front();
        }
        let uq = users.entry(s.user.clone()).or_default();
        while uq.front().is_some_and(|t| t.elapsed() > minute) {
            uq.pop_front();
        }
        if uq.len() >= l.user_starts_per_min || mine.len() >= l.session_starts_per_min {
            tracing::warn!(
                user_starts = uq.len(),
                session_starts = mine.len(),
                "transcode refused: too many starts this minute"
            );
            return Err(busy);
        }
        let now = Instant::now();
        uq.push_back(now);
        mine.push_back(now);
        Ok(())
    }

    /// [`Self::kill_session`] for a player that signs its stream off. A request for a part that was
    /// still on its way opens nothing again ([`Self::reopen`]): that started ffmpeg for nobody and
    /// held the place the next quality needs. Another film under the same id is no late request.
    pub fn end_session_of_player(&self, id: &str, user: &str) -> bool {
        let key = (user.to_owned(), id.to_owned());
        let film = lock(&self.inner.sessions)
            .get(&key)
            .map(|s| s.base.input.clone());
        if let Some(film) = film {
            let mut off = lock(&self.inner.signed_off);
            off.retain(|_, (t, _)| t.elapsed() < SIGNED_OFF);
            off.insert(key, (Instant::now(), film));
        }
        self.kill_session(id, user)
    }

    /// Kills the job and removes the session. Returns false when the id or owner is unknown.
    pub fn kill_session(&self, id: &str, user: &str) -> bool {
        let s = lock(&self.inner.sessions).remove(&(user.to_owned(), id.to_owned()));
        let found = s.is_some();
        if let Some(s) = s {
            end_session(&self.inner.root, &s);
        }
        found
    }

    /// Kills every session of `user` (sign-out, password change, disabled or deleted account,
    /// transcoding switched off). Returns how many there were.
    pub fn kill_user(&self, user: &str) -> usize {
        let ids: Vec<String> = lock(&self.inner.sessions)
            .keys()
            .filter(|(u, _)| u == user)
            .map(|(_, id)| id.clone())
            .collect();
        ids.iter().filter(|i| self.kill_session(i, user)).count()
    }

    /// True when the session is gone or has been quiet for `device_replace_idle`.
    fn session_quiet(&self, user: &str, id: &str) -> bool {
        match self.session(id, user) {
            Ok(s) => self.idle_of(&s) >= self.inner.limits.device_replace_idle,
            Err(_) => false,
        }
    }

    /// The player of this session takes its pieces from somewhere else by now: what still converts for it ends, once nobody asked
    /// for it for a moment.
    pub fn end_if_quiet(&self, user: &str, id: &str) {
        if self.session_quiet(user, id) {
            self.kill_session(id, user);
        }
    }

    fn sessions_of_device(&self, user: &str, device: &str) -> Vec<Key> {
        lock(&self.inner.sessions)
            .iter()
            .filter(|((u, _), s)| u == user && s.device == device)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Kills the sessions `device` of `user` opened; other devices of the user keep playing.
    pub fn kill_device(&self, user: &str, device: &str) -> usize {
        let ids: Vec<String> = lock(&self.inner.sessions)
            .iter()
            .filter(|((u, _), s)| u == user && s.device == device)
            .map(|((_, id), _)| id.clone())
            .collect();
        ids.iter().filter(|i| self.kill_session(i, user)).count()
    }

    /// Where the files of this user's session live.
    pub fn session_path(&self, id: &str, user: &str) -> PathBuf {
        session_dir(&self.inner.root, user, id)
    }

    /// True while any session has a running video re-encode. The one signal background work
    /// (library probes, media jobs) yields to.
    pub fn heavy_active(&self) -> bool {
        heavy_running(&self.inner)
    }

    /// Number of running ffmpeg processes.
    pub fn running_jobs(&self) -> usize {
        snapshot_sessions(&self.inner)
            .iter()
            .filter(|s| lock(&s.job).is_some())
            .count()
    }

    /// The limits this manager runs with.
    pub fn limits(&self) -> &Limits {
        &self.inner.limits
    }

    /// Sessions with a running ffmpeg, oldest first.
    pub fn active_jobs(&self) -> Vec<ActiveJob> {
        let now = self.now();
        let mut out: Vec<ActiveJob> = snapshot_sessions(&self.inner)
            .iter()
            .filter_map(|s| {
                let (started, speed) = {
                    let j = lock(&s.job);
                    let j = j.as_ref()?;
                    (j.started, j.speed.load(Ordering::Relaxed))
                };
                Some(ActiveJob {
                    speed: (speed > 0).then(|| speed as f32 / 1000.0),
                    session_id: s.key.1.clone(),
                    user: s.user.clone(),
                    device: s.device.clone(),
                    heavy: s.heavy,
                    running_secs: now.saturating_duration_since(started).as_secs(),
                })
            })
            .collect();
        out.sort_by_key(|j| std::cmp::Reverse(j.running_secs));
        out
    }

    /// How many ffmpeg processes were started (restarts included).
    pub fn job_starts(&self) -> u64 {
        self.inner.starts.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn session_count(&self) -> usize {
        lock(&self.inner.sessions).len()
    }

    /// Process id of the running job of a session (tests, diagnostics).
    pub fn job_pid(&self, id: &str, user: &str) -> Option<u32> {
        let s = lock(&self.inner.sessions)
            .get(&(user.to_owned(), id.to_owned()))
            .cloned()?;
        lock(&s.job).as_ref().map(|j| j.child.id())
    }

    /// One housekeeping pass: idle kill, throttle, per-job budget, TTL, global watermark.
    pub fn tick(&self) {
        let l = &self.inner.limits;
        let ahead = self.encode_ahead();
        let sessions: Vec<(Key, Arc<Session>)> = lock(&self.inner.sessions)
            .iter()
            .map(|(k, v)| (k.clone(), Arc::clone(v)))
            .collect();
        let low_disk = free_bytes(&self.inner.root).is_some_and(|f| f < l.min_free_bytes);
        let mut expired = Vec::new();
        for (id, s) in &sessions {
            let idle = self.idle_of(s);
            let mut g = lock(&s.job);
            if g.is_some() && (idle >= l.idle_kill || low_disk) {
                stop_job(s, &mut g);
            }
            if let Some(j) = g.as_mut() {
                let last = *lock(&s.last_index);
                hold(j, rests(s, l, ahead));
                if dir_bytes(&s.dir) > l.max_job_bytes {
                    cleanup_behind(&s.dir, last, 2);
                    if dir_bytes(&s.dir) > l.max_job_bytes {
                        stop_job(s, &mut g);
                    }
                }
            }
            if g.is_none() && idle >= l.session_ttl {
                expired.push(id.clone());
            }
        }
        for id in expired {
            let s = lock(&self.inner.sessions).remove(&id);
            if let Some(s) = s {
                end_session(&self.inner.root, &s);
            }
        }
    }

    /// Slows an encode down to the speed the film is watched at once it is well ahead. Without it the chip works at
    /// full load for some seconds and then rests, over and over. `beat` counts up from call to call; the answer says whether an encode runs at all.
    pub fn pace(&self, beat: u32) -> bool {
        let ahead = self.encode_ahead();
        let l = &self.inner.limits;
        let mut any = false;
        let all = snapshot_sessions(&self.inner);
        let begins = all
            .iter()
            .find(|s| s.heavy && waits_for_its_first_part(s))
            .map(|s| s.key.clone());
        for s in all.iter().filter(|s| s.heavy) {
            let mut g = lock(&s.job);
            if let Some(j) = g.as_mut() {
                any = true;
                if beat.is_multiple_of(BEATS) {
                    j.share = share(lead(s), ahead);
                }
                // One that fills its store takes nearly the whole card: a film that begins or jumps
                // beside it waited 5 s instead of 1. Who has enough lets it go first.
                let lets_go_first =
                    begins.as_ref().is_some_and(|b| *b != s.key) && lead(s) >= ENOUGH_AHEAD;
                hold(
                    j,
                    lets_go_first || rests(s, l, ahead) || beat % BEATS >= j.share,
                );
            }
        }
        any
    }

    /// Runs [`tick`](Self::tick) every `every`, and [`pace`](Self::pace) in between, until the manager is dropped.
    pub fn spawn_reaper(&self, every: Duration) {
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            let mut any = false;
            for beat in (0..BEATS).cycle() {
                // Nothing to slow down: no reason to wake a resting server twenty times a second.
                std::thread::sleep(if any { BEAT } else { BEAT * BEATS });
                let Some(inner) = weak.upgrade() else { return };
                any = TranscodeManager { inner }.pace(beat);
            }
        });
        let weak: Weak<Inner> = Arc::downgrade(&self.inner);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(every);
                let Some(inner) = weak.upgrade() else { return };
                TranscodeManager { inner }.tick();
            }
        });
    }
}

/// One beat of [`TranscodeManager::pace`], and how many make a bar: an encode runs for the first beats of each bar.
const BEAT: Duration = Duration::from_millis(50);
const BEATS: u32 = 10;

/// Parts an encode has to be ahead to rest for another one that begins (12 s of film), and for how long at most.
const ENOUGH_AHEAD: u32 = 6;
/// Parts that lie ready while the film is paused.
const PAUSED_AHEAD: u32 = 2;
const FIRST_PART: Duration = Duration::from_secs(4);

/// Its ffmpeg has just started and the part the player asked for is not complete.
fn waits_for_its_first_part(s: &Session) -> bool {
    let new = lock(&s.job)
        .as_ref()
        .is_some_and(|j| j.started.elapsed() < FIRST_PART);
    let next = *lock(&s.last_index) + 1;
    new && !s.dir.join(format!("{next}.m4s")).is_file()
}

/// How many parts the encode is ahead of the one asked for last.
fn lead(s: &Session) -> u32 {
    let other = lock(&s.lent)
        .filter(|(t, _)| t.elapsed() < LENT)
        .map_or(0, |(_, n)| n);
    highest_segment(&s.dir)
        .unwrap_or(0)
        .saturating_sub(other.max(*lock(&s.last_index)))
}

/// Who else watches from an ffmpeg counts this long after the last part it asked for.
const LENT: Duration = Duration::from_secs(15);

/// So long a part is waited for that somebody else's ffmpeg is about to write; after that one of its own starts.
const TAKE_WAIT: Duration = Duration::from_secs(6);

/// How many may live on the parts of others. They cost no card, but each keeps a copy of some parts.
const MOST_FOLLOWERS: usize = 12;

/// May others take the parts of this session?
fn lends(p: &Session) -> bool {
    p.heavy
        && !p.ended.load(Ordering::Acquire)
        && !p.failed.load(Ordering::Relaxed)
        && !p.hung.load(Ordering::Relaxed)
}

/// Has this ffmpeg done enough for now? While the film is paused it needs only what makes going on instant.
fn rests(s: &Session, l: &Limits, ahead: u32) -> bool {
    let lead = lead(s);
    if s.paused.load(Ordering::Relaxed) && lead >= PAUSED_AHEAD {
        return true;
    }
    match s.heavy {
        true => lead > ahead,
        false => lead > s.parts(l.ahead_segments),
    }
}

/// How many beats of a bar an encode runs that is `lead` parts ahead, with `most` as the end: all of them up to one
/// third of the way, fewer and fewer after that. It settles where it is as fast as the film is watched, at double
/// speed too.
fn share(lead: u32, most: u32) -> u32 {
    let free = most / 3;
    if lead > most {
        return 0;
    }
    let left = most + 1 - lead.max(free);
    let span = most + 1 - free;
    ((BEATS * left + span / 2) / span).max(1)
}

/// Stops an ffmpeg or lets it go on.
fn hold(j: &mut Job, stop: bool) {
    if stop != j.stopped {
        signal_group(&j.child, stop);
        j.stopped = stop;
    }
}

enum JobState {
    Running,
    QuickFail,
    Gone,
}

/// The end of a session that was taken out of the list: its ffmpeg dies now, not when the last
/// waiting request lets go of it, and only then the folder goes.
fn end_session(root: &Path, s: &Session) {
    {
        let mut g = lock(&s.job);
        s.ended.store(true, Ordering::Release);
        stop_job(s, &mut g);
    }
    let _ = remove_session_dir(root, &s.dir);
}

/// Kills the job; a segment that was still being written is deleted.
fn stop_job(s: &Session, g: &mut Option<Job>) {
    if let Some(mut j) = g.take() {
        let ok = matches!(j.child.try_wait(), Ok(Some(st)) if st.success());
        drop(j);
        if ok {
            *lock(&s.finished_ok) = true;
        } else if let Some(h) = highest_segment(&s.dir) {
            let _ = std::fs::remove_file(s.dir.join(format!("{h}.m4s")));
        }
    }
}

fn plan_for(idx: &KeyframeIndex, class: Class, at: Option<f64>) -> SegmentPlan {
    match at {
        _ if class == Class::Heavy => {
            // The length a file names is often some tenths longer than its picture (a DVD: 0.6 s). In
            // pieces this short that would be one more, which ffmpeg never writes.
            let piece = f64::from(ENCODE_SEGMENT_SECS);
            SegmentPlan::uniform_with_tail(idx.duration, piece, piece / 2.0)
        }
        _ if class == Class::Sound => SegmentPlan::uniform(idx.duration, f64::from(SEGMENT_SECS)),
        Some(at) => SegmentPlan::for_start(idx, at),
        None => SegmentPlan::from_keyframes(idx, f64::from(SEGMENT_SECS)),
    }
}

fn seg_number(name: &str) -> Option<u32> {
    name.strip_suffix(".m4s")?.parse().ok()
}

/// The lowest segment ffmpeg has finished (its successor exists, or the job ended cleanly): any of
/// them carries the session's init part.
fn first_complete_segment(s: &Session) -> Option<u32> {
    let mut have: Vec<u32> = std::fs::read_dir(&s.dir)
        .ok()?
        .flatten()
        .filter_map(|e| seg_number(&e.file_name().to_string_lossy()))
        .collect();
    have.sort_unstable();
    let done = *lock(&s.finished_ok);
    let taken = lock(&s.taken);
    have.iter()
        .enumerate()
        .find(|(i, n)| {
            taken.contains(n) || have.get(i + 1) == Some(&(**n + 1)) || done && i + 1 == have.len()
        })
        .map(|(_, n)| *n)
}

fn highest_segment(dir: &Path) -> Option<u32> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| seg_number(&e.file_name().to_string_lossy()))
        .max()
}

/// Deletes segments more than `keep` behind `index`.
pub fn cleanup_behind(dir: &Path, index: u32, keep: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        if let Some(n) = seg_number(&e.file_name().to_string_lossy())
            && n.saturating_add(keep) < index
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Deletes the segments from `index` on. A restart writes them again; what an earlier job left
/// further ahead would count as produced by the new one (throttle, seek rule).
fn drop_from(dir: &Path, index: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        if seg_number(&e.file_name().to_string_lossy()).is_some_and(|n| n >= index) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// File in the session dir that takes ffmpeg's stderr (the last start only).
const ERRLOG: &str = "ffmpeg.err";
/// How much of ffmpeg's stderr a failure logs.
const ERR_TAIL: usize = 4096;

/// Logs the stderr tail of a failed ffmpeg run (bounded; ffmpeg prints the media path and its
/// own messages, no tokens: the argv never reaches the log).
fn log_failure(s: &Session, start: u32, status: &str) {
    let tail = tail_text(&s.dir.join(ERRLOG), ERR_TAIL);
    tracing::warn!(
        session = %s.key.1,
        start_segment = start,
        status,
        stderr = %tail,
        "ffmpeg failed"
    );
}

/// Links the MKV and its fonts under the fixed names the subtitle filter reads, inside the job's
/// own folder: the filter graph never carries a path.
fn link_ass_sources(dir: &Path, input: &Path, fonts: &[PathBuf]) -> std::io::Result<()> {
    use std::os::unix::fs::symlink;
    let src = dir.join(ASS_SRC);
    let _ = std::fs::remove_file(&src);
    symlink(input, &src)?;
    let fd = dir.join(ASS_FONTS);
    std::fs::create_dir_all(&fd)?;
    for (i, f) in fonts.iter().enumerate().take(256) {
        let l = fd.join(format!("font-{i}"));
        let _ = std::fs::remove_file(&l);
        symlink(f, l)?;
    }
    Ok(())
}

fn remove_tmp_files(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

const PIDFILE: &str = "job.pid";

/// `<root>/<blake3(user)[..16]>/<id>`: one folder per user, so ids never clash across users.
pub fn session_dir(root: &Path, user: &str, id: &str) -> PathBuf {
    let h = blake3::hash(user.as_bytes()).to_hex();
    root.join(&h.as_str()[..16]).join(id)
}

fn valid_user_dir(n: &str) -> bool {
    n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Removes `dir` only when it is `<root>/<16 hex>/<valid id>`; an emptied user folder goes too.
fn remove_session_dir(root: &Path, dir: &Path) -> std::io::Result<()> {
    let user_dir = dir.parent();
    let ok = user_dir.and_then(Path::parent) == Some(root)
        && user_dir
            .and_then(|d| d.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(valid_user_dir)
        && dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(valid_session_id)
        && root.is_absolute()
        && root.file_name().is_some();
    if !ok {
        return Err(std::io::Error::other(
            "refusing to delete outside the transcode root",
        ));
    }
    let r = match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(dir),
        Ok(_) => std::fs::remove_file(dir),
        Err(_) => Ok(()),
    };
    if let Some(u) = user_dir {
        let _ = std::fs::remove_dir(u); // only succeeds when empty
    }
    r
}

/// After a crash: kills the process group of every job that left a pidfile, but only when
/// `/proc/<pid>/cmdline` still shows our ffmpeg and that session folder (the pid may belong to
/// someone else by now). Linux only; elsewhere nothing can be verified, so nothing is killed.
pub fn kill_orphans(root: &Path, ffmpeg: &Path) {
    let Ok(users) = std::fs::read_dir(root) else {
        return;
    };
    for u in users.flatten() {
        let Ok(sessions) = std::fs::read_dir(u.path()) else {
            continue;
        };
        for sd in sessions.flatten() {
            let dir = sd.path();
            let Some(pid) = std::fs::read_to_string(dir.join(PIDFILE))
                .ok()
                .and_then(|t| t.trim().parse::<u32>().ok())
            else {
                continue;
            };
            if crate::proc::cmdline_matches(pid, ffmpeg, &dir) {
                crate::proc::kill_pid_group(pid);
            }
        }
    }
}

/// Startup sweep: nothing in `root` belongs to a live session after a restart.
pub fn sweep(root: &Path) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.parent() != Some(root) {
            continue;
        }
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => {
                let _ = std::fs::remove_dir_all(&p);
            }
            Ok(_) => {
                let _ = std::fs::remove_file(&p);
            }
            Err(_) => {}
        }
    }
}

#[doc(hidden)]
pub fn busy(e: &EngineError) -> bool {
    is_busy(e)
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn an_encode_slows_down_the_further_it_is_ahead() {
        let of = |lead| share(lead, 15);
        assert_eq!((of(0), of(5)), (BEATS, BEATS), "free up to one third");
        assert!(
            (6..15).all(|n| of(n) < BEATS && of(n) >= of(n + 1)) && of(6) > 3 * of(15),
            "then slower and slower"
        );
        assert!(of(15) > 0, "it never rests before the end");
        assert_eq!((of(16), of(99)), (0, 0));
        assert_eq!((share(0, 0), share(1, 0)), (BEATS, 0));
    }

    #[test]
    fn ass_sources_are_links_under_fixed_names() {
        let d = tempfile::tempdir().unwrap();
        let (dir, lib) = (d.path().join("job"), d.path().join("lib"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        let input = lib.join("it's [a].mkv");
        std::fs::write(&input, b"x").unwrap();
        let font = lib.join("font-3");
        std::fs::write(&font, b"f").unwrap();
        link_ass_sources(&dir, &input, std::slice::from_ref(&font)).unwrap();
        link_ass_sources(&dir, &input, std::slice::from_ref(&font)).unwrap(); // again: replaces the links
        assert_eq!(std::fs::read_link(dir.join(ASS_SRC)).unwrap(), input);
        assert_eq!(
            std::fs::read_link(dir.join(ASS_FONTS).join("font-0")).unwrap(),
            font
        );
        // Removing the job folder removes the links, never what they point at.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(input.exists() && font.exists());
    }
}

#[cfg(test)]
mod end_tests {
    use super::*;

    /// A script written by another process: this one never holds it open ("Text file busy").
    fn script(path: &Path, body: &str) {
        let ok = Command::new("sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(format!("#!/bin/sh\n{body}\n"))
            .arg(path)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "can not write {}", path.display());
    }

    /// ffmpeg writes its last part and ends after `poll` saw it running and before the start is decided.
    /// Starting it again there gave the same part other times (0.04 to 0.08 s) than the first run had given it.
    #[test]
    fn an_ffmpeg_that_just_ended_well_is_not_started_again_for_a_part_it_wrote() {
        for (code, index, starts) in [(0, 1, 1), (0, 3, 2), (1, 1, 2)] {
            let d = tempfile::tempdir().unwrap();
            let (ffmpeg, ffprobe) = (d.path().join("ffmpeg.sh"), d.path().join("ffprobe.sh"));
            script(
                &ffmpeg,
                &format!("for i in 0 1 2; do echo x > $i.m4s; done; exit {code}"),
            );
            script(&ffprobe, "echo format,30.0");
            let film = d.path().join("a.mp4");
            std::fs::write(&film, b"x").unwrap();
            let mut l = Limits::auto(false);
            l.min_free_bytes = 0;
            let m = TranscodeManager::new(
                ffmpeg,
                ffprobe,
                d.path().join("cache"),
                HwInfo::none("test"),
                l,
            );
            m.open(OpenRequest {
                disc: None,
                session_id: "end".into(),
                user: "u".into(),
                device: "d".into(),
                input: film,
                size: 1,
                mtime_ns: 1,
                duration: None,
                video: VideoMode::H264 {
                    max_bitrate: 2_000_000,
                    max_height: None,
                },
                audio: AudioMode::Copy,
                audio_pos: 0,
                burn_sub: None,
                burn_size: None,
                src_codec: None,
                src_ten_bit: false,
                src_hdr: false,
                src_dv5: false,
                ass: None,
                deinterlace: false,
                level: None,
                form: crate::fmp4::Form::Plain,
            })
            .unwrap();
            let s = m.session("end", "u").unwrap();
            assert!(m.ensure_job(&s, 0).unwrap());
            let until = Instant::now() + Duration::from_secs(20);
            while matches!(
                lock(&s.job).as_mut().map(|j| j.child.try_wait()),
                Some(Ok(None))
            ) {
                assert!(Instant::now() < until, "the script never ends");
                std::thread::sleep(Duration::from_millis(10));
            }
            // Nobody asked `job_state` yet, as in the gap between the two looks.
            assert!(m.ensure_job(&s, index).unwrap());
            assert_eq!(m.job_starts(), starts, "exit {code}, part {index}");
        }
    }
}
