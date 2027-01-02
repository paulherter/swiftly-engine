//! When heavy background work may run. Trickplay and segment jobs start only inside the night
//! window (default 23:00-07:00 local time; Settings > System > Tasks changes it, and
//! `SWIFTLY_JOBS_WINDOW="HH:MM-HH:MM"` goes before that).
//! Outside it only a NEW title (first seen after the first full scan finished) is processed,
//! one at a time. While anyone plays, everything pauses, a running ffmpeg included (only the intros
//! of the season that plays are searched on, slowly, see [`Gate::beside_playback`]); it carries
//! on once playback has been quiet for two minutes. Intros and credits of new episodes have a worker
//! of their own that does not wait for the night, for a small number of titles a day; it takes turns with
//! the other work, so that neither waits for days. New
//! titles have one too: a night job that the end of the window stopped halfway stays as it is until
//! the evening and is in nobody's way. A machine that other programs keep busy (a media
//! server next to this one) is left alone the same way until its load falls, except for "run now".

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use engine_domain::{Event, EventSink, Id};

use crate::clock::Clock;

pub const DEFAULT_WINDOW: &str = "23:00-07:00";
/// Playback must be quiet this long before paused work continues.
const QUIET_MS: i64 = 120_000;
/// Share of each cycle in which CPU-bound background work (trickplay, segments, keyframes,
/// chapter pictures) may run, in percent. The rest of the cycle its ffmpeg is stopped, so the
/// work never takes more than about this share of one core. `SWIFTLY_JOBS_DUTY` changes it
/// (10-100; 100 = no limit).
pub const DEFAULT_DUTY_PCT: u32 = 50;
/// One duty cycle; the stop/continue signals go out at most twice per cycle.
const DUTY_CYCLE_MS: i64 = 20_000;
/// "Jetzt starten" on the Aufgaben page lets the background work run outside the window this long.
pub const RUN_NOW_MS: i64 = 60 * 60 * 1000;
/// The list of new titles that wait for a free moment never grows beyond this.
const NEW_MAX: usize = 10_000;
/// A disk that was read is taken to turn for this long (most are set to sleep later than that).
const DISK_TURNS_MS: i64 = 10 * 60_000;
/// So many films and episodes are searched for intros by day, outside the window: two seasons and
/// more. A library of which more than that came on one day is a new one and waits for the night.
pub const DAY_MAX: usize = 60;
/// While the intro worker and another one both have work, they take turns of this length.
const TURN_MS: i64 = 10 * 60_000;
/// German status lines of the health page (the English code never shows them).
pub const LINE_WAITING: &str = "Hintergrundarbeit wartet auf das Nachtfenster";
pub const LINE_PAUSED: &str = "pausiert, weil gerade abgespielt wird";
pub const LINE_BUSY: &str = "wartet, weil der Rechner gerade viel zu tun hat";
pub const LINE_RUNNING: &str = "Hintergrundarbeit läuft im Nachtfenster";

/// The setting that holds the window, as `HH:MM-HH:MM`.
pub const WINDOW_KEY: &str = "tasks.window";

/// A daily window in minutes since local midnight; it may cross midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    start: u32,
    end: u32,
}

impl Window {
    pub const DEFAULT: Window = Window {
        start: 23 * 60,
        end: 7 * 60,
    };

    /// Strictly `HH:MM-HH:MM`; start and end must differ.
    pub fn parse(s: &str) -> Option<Window> {
        let (a, b) = s.split_once('-')?;
        let t = |x: &str| -> Option<u32> {
            let (h, m) = x.split_once(':')?;
            let ok = |p: &str| p.len() == 2 && p.bytes().all(|c| c.is_ascii_digit());
            if !ok(h) || !ok(m) {
                return None;
            }
            let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
            (h < 24 && m < 60).then_some(h * 60 + m)
        };
        Window::new(t(a)?, t(b)?)
    }

    /// Minutes since midnight. 24:00 is 00:00; start and end must differ.
    pub fn new(start: u32, end: u32) -> Option<Window> {
        let day = |m: u32| (m <= 1440).then_some(m % 1440);
        let (start, end) = (day(start)?, day(end)?);
        (start != end).then_some(Window { start, end })
    }

    /// Start and end in minutes since midnight.
    pub fn minutes(&self) -> (u32, u32) {
        (self.start, self.end)
    }

    /// `HH:MM-HH:MM`, what [`Window::parse`] reads.
    pub fn text(&self) -> String {
        let f = |m: u32| format!("{:02}:{:02}", m / 60, m % 60);
        format!("{}-{}", f(self.start), f(self.end))
    }

    /// The window from the environment value; an invalid one falls back with a warning.
    pub fn from_env(raw: Option<&str>) -> Window {
        match raw {
            None => Window::DEFAULT,
            Some(v) => Window::parse(v).unwrap_or_else(|| {
                tracing::warn!(
                    value = v,
                    "SWIFTLY_JOBS_WINDOW is not HH:MM-HH:MM, using {DEFAULT_WINDOW}"
                );
                Window::DEFAULT
            }),
        }
    }

    pub fn contains(&self, minute: u32) -> bool {
        if self.start < self.end {
            (self.start..self.end).contains(&minute)
        } else {
            minute >= self.start || minute < self.end
        }
    }

    /// "23–07 Uhr" (with minutes only where they are not zero).
    pub fn label(&self) -> String {
        format!("{} Uhr", self.hours())
    }

    /// `23–07`, for the log.
    pub fn hours(&self) -> String {
        let f = |m: u32| {
            if m.is_multiple_of(60) {
                format!("{:02}", m / 60)
            } else {
                format!("{:02}:{:02}", m / 60, m % 60)
            }
        };
        format!("{}–{}", f(self.start), f(self.end))
    }
}

/// The load of the machine per processor core (1.0 = every core has one task), over the last
/// minute. In a container too this is the whole machine. `None` where the system does not say.
fn load_per_core() -> Option<f64> {
    let load = std::fs::read_to_string("/proc/loadavg").ok()?;
    let load: f64 = load.split_whitespace().next()?.parse().ok()?;
    let cores = std::fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .filter(|l| {
            l.strip_prefix("cpu")
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        })
        .count();
    (cores > 0).then(|| load / cores as f64)
}

/// How many cores sit idle because a task waits for a disk, since the last call. `None` on the
/// first call and where the system does not say.
fn disk_wait(last: &Mutex<Option<CpuTimes>>) -> Option<f64> {
    let now = CpuTimes::parse(&std::fs::read_to_string("/proc/stat").ok()?)?;
    let before = last
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .replace(now)?;
    now.disk_wait_since(before)
}

/// The first line of /proc/stat: ticks of all cores together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpuTimes {
    total: u64,
    disk: u64,
    cores: u32,
}

impl CpuTimes {
    fn parse(stat: &str) -> Option<CpuTimes> {
        let mut lines = stat.lines();
        // user nice system idle iowait irq softirq steal; the guest times are inside user.
        let t: Vec<u64> = lines
            .next()?
            .strip_prefix("cpu ")?
            .split_whitespace()
            .take(8)
            .map_while(|v| v.parse().ok())
            .collect();
        let cores = lines.take_while(|l| l.starts_with("cpu")).count();
        Some(CpuTimes {
            total: t.iter().sum(),
            disk: *t.get(4)?,
            cores: u32::try_from(cores).ok()?,
        })
    }

    fn disk_wait_since(self, before: CpuTimes) -> Option<f64> {
        let total = self.total.checked_sub(before.total).filter(|t| *t > 0)?;
        // The kernel's iowait may go back a little.
        let disk = self.disk.saturating_sub(before.disk);
        Some(disk as f64 / total as f64 * f64::from(self.cores))
    }
}

/// How much of the usual reading speed background work may use, in percent, by the load per core
/// and the cores that wait for a disk.
fn share_for(load: f64, wait: f64) -> u32 {
    if load > 1.0 || wait > 1.0 {
        25
    } else if load > 0.75 || wait > 0.6 {
        50
    } else {
        100
    }
}

/// Background work waits while more cores than this wait for a disk, and goes on below the second.
const DISK_BUSY_ABOVE: f64 = 2.0;
const DISK_BUSY_UNTIL: f64 = 1.0;
/// Weight of the newest second in the smoothed disk wait: about ten seconds count.
const DISK_NEWEST: f64 = 0.1;

/// Background work waits above this load per core and goes on below the second one.
const BUSY_ABOVE: f64 = 1.5;
const BUSY_UNTIL: f64 = 1.0;
/// What a running job of our own may add: software encoding takes every core.
const OWN_LOAD: f64 = 1.0;
/// A load that never falls in this time is how the machine always is (tasks that wait for a slow
/// disk count too): the work goes on until the load has been low once.
const BUSY_MAX_MS: i64 = 2 * 3600 * 1000;

/// Beside somebody who plays a file as it is, the intros of that season may be searched, while no
/// more cores than this wait for a disk and the load per core stays below that: `(load, wait)` to
/// begin with and to go on. The second pair is where [`share_for`] sees other work on the machine.
/// A server that waits for a full disk shows in the wait, one without a free core in the load.
const BESIDE_FROM: (f64, f64) = (0.5, 0.3);
const BESIDE_UNTIL: (f64, f64) = (0.75, 0.6);
/// It has to be like that for this long: a play start and a new conversion have the machine alone.
const BESIDE_AFTER_MS: i64 = 60_000;
/// Share of the usual reading speed for it, in percent: 7.7 MB/s, which is one more person who
/// watches a 4K film. The full speed takes a third of an N100
/// ([`engine_ffmpeg::proc::BACKGROUND_READ_RATE`]), so this is about a twenty-fifth of it.
const BESIDE_SHARE: u32 = 12;

/// What one of the worker threads is there for. Each follows a pause flag of its own, so none
/// waits for a job that another one has to leave lying halfway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The queue of the whole library, in the night window.
    Night,
    /// New titles, by day.
    Day,
    /// The intros and credits of what just came.
    Intros,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Night, Role::Day, Role::Intros];
}

/// Whose turn it is while the intro worker and another one both have work.
#[derive(Default)]
struct Turn {
    intros: bool,
    since: i64,
}

/// What the worker may start right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permit {
    /// Inside the window: any queued job.
    Any,
    /// Daytime: only a new title.
    NewOnly,
    /// Somebody plays (or just did): nothing, and a running job is paused.
    Hold,
}

pub type Offset = Box<dyn Fn(i64) -> i32 + Send + Sync>;

/// Local UTC offset in seconds for a Unix time, read from the TZ database (`TZ`, then
/// /etc/localtime) without the unsound local-offset call; UTC+1 when no zone can be read.
pub fn system_offset() -> Offset {
    match local_zone(std::env::var("TZ").ok().as_deref()) {
        Ok(z) => Box::new(move |t| {
            z.find_local_time_type(t)
                .map_or(3600, tz::LocalTimeType::ut_offset)
        }),
        Err(e) => {
            tracing::warn!(error = %e, "no time zone can be read (TZ, /etc/localtime), using UTC+1 for the night window");
            Box::new(|_| 3600)
        }
    }
}

/// `TZ` first (a zone name or a POSIX rule), else /etc/localtime. `tz::TimeZone::local()` reads
/// only /etc/localtime, which is UTC in the Docker image, so `TZ=Europe/Berlin` was ignored and
/// the night window ran an hour late.
fn local_zone(tz_env: Option<&str>) -> Result<tz::TimeZone, tz::Error> {
    match tz_env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => tz::TimeZone::from_posix_tz(v),
        None => tz::TimeZone::local(),
    }
}

/// The name of the zone this machine is in: `TZ`, else where /etc/localtime points, else what
/// /etc/timezone says. Plain UTC is what a container has when nobody said anything: no answer.
pub fn zone_name(tz_env: Option<&str>, etc: &std::path::Path) -> Option<String> {
    let name = |v: &str| {
        let v = v.trim().trim_start_matches(':');
        let v = v.rsplit_once("zoneinfo/").map_or(v, |x| x.1);
        let utc = [
            "",
            "utc",
            "gmt",
            "etc/utc",
            "etc/gmt",
            "etc/uct",
            "universal",
        ];
        (!utc.contains(&v.to_lowercase().as_str())).then(|| v.to_owned())
    };
    if let Some(v) = tz_env.filter(|v| !v.trim().is_empty()) {
        return name(v);
    }
    std::fs::read_link(etc.join("localtime"))
        .ok()
        .and_then(|p| name(p.to_str()?))
        .or_else(|| name(&std::fs::read_to_string(etc.join("timezone")).ok()?))
}

/// The tasks of one "run now" hour, by their key on the job board.
#[derive(Default)]
struct Asked {
    /// Their work comes before everybody else's, in the order they were asked for.
    first: Vec<&'static str>,
    /// Stopped by hand while others go on: nothing of these starts until the hour is over.
    stopped: Vec<&'static str>,
}

pub struct Gate {
    window: Mutex<Window>,
    /// The window comes from the environment: the setting does not change it.
    window_fixed: AtomicBool,
    clock: Arc<dyn Clock>,
    offset: Offset,
    playing: OnceLock<Box<dyn Fn(i64) -> bool + Send + Sync>>,
    load: OnceLock<Box<dyn Fn() -> Option<f64> + Send + Sync>>,
    disk: OnceLock<Box<dyn Fn() -> Option<f64> + Send + Sync>>,
    /// Cores that wait for a disk, smoothed.
    disk_wait: Mutex<f64>,
    /// Share of the usual reading speed for background work, in percent.
    read_share: AtomicU32,
    /// A film is converted right now.
    converting: OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    /// Unix ms since when there is room beside the person who plays (0 = there is none).
    beside_since: AtomicI64,
    /// There was room for long enough.
    beside: AtomicBool,
    /// Other programs keep the machine busy.
    busy: AtomicBool,
    /// Unix ms since when it waits for that (0 = it does not); `BUSY_MAX_MS` ends the wait.
    busy_since: AtomicI64,
    last_active_ms: AtomicI64,
    /// Unix ms of the last own reading in the libraries that [`Gate::note_disk_used`] was told of.
    disk_used_ms: AtomicI64,
    paused: Arc<AtomicBool>,
    /// What the ffmpeg runs follow: playback pause OR the off part of the duty cycle.
    run_pause: Arc<AtomicBool>,
    duty_pct: AtomicU32,
    /// The job that runs now burns CPU (not the hardware-encoder optimize job).
    cpu_bound: AtomicBool,
    /// The job that runs now was started for the night window: it stops when the window ends.
    night_job: AtomicBool,
    /// Unix ms until which an administrator's "run now" counts as the window; 0 = not asked.
    run_now_until: AtomicI64,
    /// Somebody pressed "run now" on the page of the smaller versions, which keeps its own time.
    optimize_now: OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    /// The media tasks somebody pressed "run now" for in that hour, and those stopped in it.
    asked: Mutex<Asked>,
    scan_done: Arc<AtomicBool>,
    new_items: Mutex<VecDeque<Id>>,
    /// Titles that came or changed and may lack their intro.
    intro_wanted: Mutex<VecDeque<Id>>,
    /// The worker for the intros of new episodes has a job: the other work stands still.
    intro_job: AtomicBool,
    /// What the ffmpeg runs of that worker follow.
    intro_pause: Arc<AtomicBool>,
    /// The worker for new titles has a job: the queue of the night stands still.
    day_job: AtomicBool,
    /// What the ffmpeg runs of that worker follow.
    day_pause: Arc<AtomicBool>,
    turn: Mutex<Turn>,
    /// By [`Role`]: the worker stands still for longer than a rest of the duty cycle.
    held: [AtomicBool; 3],
    /// By [`Role`]: its job does not come back (a disk that hangs). Nobody waits for it.
    hung: [AtomicBool; 3],
    /// The local day, and how many titles were searched for intros on it outside the window.
    searched: Mutex<(i64, usize)>,
    /// Keeps the films and episodes of some titles.
    watchable: OnceLock<Watchable>,
}

type Watchable = Box<dyn Fn(&[Id]) -> Vec<Id> + Send + Sync>;

impl Gate {
    pub fn new(
        window: Window,
        clock: Arc<dyn Clock>,
        offset: Offset,
        scan_done: Arc<AtomicBool>,
    ) -> Arc<Gate> {
        Arc::new(Gate {
            window: Mutex::new(window),
            window_fixed: AtomicBool::new(false),
            clock,
            offset,
            playing: OnceLock::new(),
            load: OnceLock::new(),
            disk: OnceLock::new(),
            disk_wait: Mutex::new(0.0),
            read_share: AtomicU32::new(100),
            converting: OnceLock::new(),
            beside_since: AtomicI64::new(0),
            beside: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            busy_since: AtomicI64::new(0),
            last_active_ms: AtomicI64::new(0),
            disk_used_ms: AtomicI64::new(0),
            paused: Arc::default(),
            run_pause: Arc::default(),
            duty_pct: AtomicU32::new(DEFAULT_DUTY_PCT),
            cpu_bound: AtomicBool::new(false),
            night_job: AtomicBool::new(false),
            run_now_until: AtomicI64::new(0),
            optimize_now: OnceLock::new(),
            asked: Mutex::default(),
            scan_done,
            new_items: Mutex::default(),
            intro_wanted: Mutex::default(),
            intro_job: AtomicBool::new(false),
            intro_pause: Arc::default(),
            day_job: AtomicBool::new(false),
            day_pause: Arc::default(),
            turn: Mutex::default(),
            held: Default::default(),
            hung: Default::default(),
            searched: Mutex::default(),
            watchable: OnceLock::new(),
        })
    }

    /// The production gate: window from `SWIFTLY_JOBS_WINDOW`, else `saved` (the setting), zone
    /// from the system.
    pub fn from_env(
        clock: Arc<dyn Clock>,
        scan_done: Arc<AtomicBool>,
        saved: Option<&str>,
    ) -> Arc<Gate> {
        let raw = std::env::var("SWIFTLY_JOBS_WINDOW").ok();
        let g = Gate::new(
            Window::from_env(raw.as_deref()),
            clock,
            system_offset(),
            scan_done,
        );
        g.choose_window(raw.as_deref(), saved);
        if let Some(p) = std::env::var("SWIFTLY_JOBS_DUTY")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
        {
            g.set_duty_pct(p);
        }
        g.set_load_source(load_per_core);
        let last = Mutex::new(None);
        g.set_disk_source(move || disk_wait(&last));
        g
    }

    /// Where the load per core comes from; set once. Without one the machine is never busy.
    pub fn set_load_source(&self, f: impl Fn() -> Option<f64> + Send + Sync + 'static) {
        let _ = self.load.set(Box::new(f));
    }

    /// Where the number of cores that wait for a disk comes from; set once.
    pub fn set_disk_source(&self, f: impl Fn() -> Option<f64> + Send + Sync + 'static) {
        let _ = self.disk.set(Box::new(f));
    }

    /// Where "is a film converted right now" comes from; set once. Without it nothing is done
    /// beside somebody who plays.
    pub fn set_converting_source(&self, f: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.converting.set(Box::new(f));
    }

    /// Somebody plays a file as it is, and the machine has hardly anything to do: the intros of
    /// that season may be searched, slowly.
    pub fn beside_playback(&self) -> bool {
        self.beside.load(Ordering::SeqCst)
    }

    /// Is there room beside the person who plays? What the system does not tell counts as no.
    fn look_beside(&self, now: i64, load: Option<f64>, wait: Option<f64>) {
        let since = self.beside_since.load(Ordering::SeqCst);
        let limit = if since > 0 { BESIDE_UNTIL } else { BESIDE_FROM };
        let room = self.is_paused()
            && self.converting.get().is_some_and(|f| !f())
            && load.is_some_and(|l| l <= limit.0)
            && wait.is_some_and(|w| w <= limit.1);
        let since = match (room, since) {
            (false, _) => 0,
            (true, 0) => now,
            (true, s) => s,
        };
        self.beside_since.store(since, Ordering::SeqCst);
        self.beside
            .store(room && now - since >= BESIDE_AFTER_MS, Ordering::SeqCst);
    }

    /// Share of the usual reading speed for background work, in percent; "run now" changes
    /// nothing about it.
    pub fn read_share(&self) -> u32 {
        self.read_share.load(Ordering::SeqCst)
    }

    /// Other programs keep the machine busy, and nobody asked for the work right now.
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
            && !self.run_now_active()
            && !self.optimize_now.get().is_some_and(|f| f())
    }

    /// Where "smaller versions, now" comes from; set once.
    pub fn set_optimize_now_source(&self, f: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.optimize_now.set(Box::new(f));
    }

    /// Where "is somebody playing" comes from (Unix ms in); set once.
    pub fn set_playing_source(&self, f: impl Fn(i64) -> bool + Send + Sync + 'static) {
        let _ = self.playing.set(Box::new(f));
    }

    /// Did somebody signed in ask for something at or after `since` (Unix ms), or does somebody play
    /// right now? An API key is a program, not a person. When the database can not say: no.
    pub fn used_since(&self, devices: &dyn engine_domain::DeviceRepo, since: i64) -> bool {
        let now = self.clock.now_ms();
        self.playing.get().is_some_and(|f| f(now))
            || devices.list_seen_since(since).is_ok_and(|d| !d.is_empty())
    }

    pub fn window(&self) -> Window {
        *self.window.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The environment goes before the setting; one that can not be read counts as not set.
    fn choose_window(&self, env: Option<&str>, saved: Option<&str>) {
        if env.and_then(Window::parse).is_some() {
            self.window_fixed.store(true, Ordering::SeqCst);
        } else if let Some(w) = saved.and_then(Window::parse) {
            self.set_window(w);
        }
    }

    /// The window comes from the environment and can not be changed here.
    pub fn window_fixed(&self) -> bool {
        self.window_fixed.load(Ordering::SeqCst)
    }

    /// Applies at once, also to a job that runs: it stops when it is outside now. `false`: the
    /// environment has set the window.
    pub fn set_window(&self, w: Window) -> bool {
        if self.window_fixed() {
            return false;
        }
        *self.window.lock().unwrap_or_else(|p| p.into_inner()) = w;
        true
    }

    /// Seconds since 1970 by the clock on the wall.
    fn local_secs(&self) -> i64 {
        let secs = i64::try_from(self.clock.now_secs()).unwrap_or(0);
        secs + i64::from((self.offset)(secs))
    }

    /// The day by the clock on the wall.
    pub fn local_day(&self) -> i64 {
        self.local_secs().div_euclid(86_400)
    }

    /// May one more title be searched for intros now? By day there are [`DAY_MAX`] of them.
    pub fn take_day_place(&self) -> bool {
        if self.in_window() || self.run_now_active() {
            return true;
        }
        let today = self.local_day();
        let mut s = self.searched.lock().unwrap_or_else(|p| p.into_inner());
        if s.0 != today {
            *s = (today, 0);
        }
        s.1 += 1;
        s.1 <= DAY_MAX
    }

    /// The title could not be searched, its drive is away.
    pub fn give_day_place_back(&self) {
        let mut s = self.searched.lock().unwrap_or_else(|p| p.into_inner());
        s.1 = s.1.saturating_sub(1);
    }

    pub fn in_window(&self) -> bool {
        let local = self.local_secs();
        let minute = u32::try_from(local.rem_euclid(86_400) / 60).unwrap_or(0);
        self.window().contains(minute)
    }

    /// Minute of the local day at which the window opens.
    pub fn start_minute(&self) -> u32 {
        self.window().start
    }

    /// Unix ms at which the window opens next (now while it is open).
    pub fn next_window_start_ms(&self) -> i64 {
        let now = self.clock.now_ms();
        if self.in_window() {
            return now;
        }
        let secs = now.div_euclid(1000);
        let local = secs + i64::from((self.offset)(secs));
        let minute = local.rem_euclid(86_400) / 60;
        let wait_min = (i64::from(self.window().start) - minute).rem_euclid(1440);
        let into_minute = local.rem_euclid(60);
        (secs - into_minute + wait_min * 60) * 1000
    }

    /// An administrator pressed "run now" for one media task: for an hour from now the queue runs
    /// like in the window (still stopped while somebody plays), this task's work first.
    pub fn ask_now(&self, key: &'static str) {
        let mut a = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        if !self.run_now_active() {
            *a = Asked::default();
        }
        a.stopped.retain(|k| *k != key);
        if !a.first.contains(&key) {
            a.first.push(key);
        }
        self.run_now_until
            .store(self.clock.now_ms() + RUN_NOW_MS, Ordering::SeqCst);
    }

    /// Somebody stopped this media task: the hour ends, unless another task was asked for in it.
    pub fn stop_now(&self, key: &'static str) {
        let mut a = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        a.first.retain(|k| *k != key);
        if a.first.is_empty() {
            *a = Asked::default();
            self.run_now_until.store(0, Ordering::SeqCst);
        } else if !a.stopped.contains(&key) {
            a.stopped.push(key);
        }
    }

    /// The order in which the worker looks for work, from its usual one: asked tasks first, and in
    /// daytime without those that were stopped.
    pub fn order(&self, usual: &[&'static str]) -> Vec<&'static str> {
        if !self.run_now_active() {
            return usual.to_vec();
        }
        let night = self.in_window();
        let a = self.asked.lock().unwrap_or_else(|p| p.into_inner());
        let mut v: Vec<_> = usual
            .iter()
            .copied()
            .filter(|k| night || !a.stopped.contains(k))
            .collect();
        v.sort_by_key(|k| a.first.iter().position(|f| f == k).unwrap_or(usize::MAX));
        v
    }

    pub fn run_now_active(&self) -> bool {
        self.clock.now_ms() < self.run_now_until.load(Ordering::SeqCst)
    }

    /// The flag the ffmpeg runs follow (true = stop the process group).
    pub fn pause_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.paused)
    }

    /// The flag the ffmpeg runs of background jobs follow: playback pause plus the duty cycle.
    pub fn run_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.run_pause)
    }

    /// The flag the ffmpeg runs of the intro worker follow: like [`Gate::run_flag`], but the end of
    /// the night window does not set it.
    pub fn intro_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.intro_pause)
    }

    /// The flag the ffmpeg runs of the worker for new titles follow: it stands still for the same
    /// reasons as [`Gate::run_flag`], but not at the end of the night window.
    pub fn day_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.day_pause)
    }

    /// The worker for new titles tells whether it has a job: a night job that is not done waits
    /// for it, so that never two of them work at the same time.
    pub fn set_day_job(&self, on: bool) {
        self.day_job.store(on, Ordering::SeqCst);
    }

    pub fn has_day_job(&self) -> bool {
        self.day_job.load(Ordering::SeqCst) && !self.hangs(Role::Day)
    }

    /// The watchdog tells whose job does not come back: the others go on without it.
    pub fn set_hung(&self, role: Role, on: bool) {
        self.hung[role as usize].store(on, Ordering::SeqCst);
    }

    fn hangs(&self, role: Role) -> bool {
        self.hung[role as usize].load(Ordering::SeqCst)
    }

    /// The worker stands still, and not only for the rest of the duty cycle: its silence says
    /// nothing.
    pub fn is_held(&self, role: Role) -> bool {
        self.held[role as usize].load(Ordering::SeqCst)
    }

    /// Is it the turn of the intro worker? Alone it always is. The one that comes second begins at
    /// once when it is the intro worker, else after a whole turn.
    fn intros_turn(&self, intros: bool, others: bool) -> bool {
        let now = self.clock.now_ms();
        let mut t = self.turn.lock().unwrap_or_else(|p| p.into_inner());
        if !intros {
            *t = Turn::default();
        } else if !others {
            *t = Turn {
                intros: true,
                since: now,
            };
        } else if now - t.since >= TURN_MS {
            *t = Turn {
                intros: !t.intros,
                since: now,
            };
        }
        t.intros
    }

    /// The intro worker tells whether it has work. It takes turns with the other work, so together
    /// they never take more than the duty share.
    pub fn set_intro_job(&self, on: bool) {
        self.intro_job.store(on, Ordering::SeqCst);
    }

    /// Sets the duty share (clamped to 10-100 %).
    pub fn set_duty_pct(&self, pct: u32) {
        self.duty_pct.store(pct.clamp(10, 100), Ordering::SeqCst);
    }

    /// The worker tells whether the job it starts is CPU-bound (the duty cycle applies).
    pub fn set_cpu_bound(&self, on: bool) {
        self.cpu_bound.store(on, Ordering::SeqCst);
    }

    /// The worker tells whether the job it starts belongs to the night window (not a new title
    /// or "run now" in daytime).
    pub fn set_night_job(&self, on: bool) {
        self.night_job.store(on, Ordering::SeqCst);
    }

    /// One look per second: re-reads playback and sets the run flag (playback pause, a night job
    /// after the window ended, a busy machine, a job of another worker, or the off part of the duty
    /// cycle). Returns the long pauses only, not the duty cycle.
    pub fn tick(&self) -> bool {
        let paused = self.refresh();
        self.look_at_load();
        // A night job still running when the window ends (a 4K trickplay ran on at
        // half a core all morning) stops until the next window; its lease keeps it claimed.
        let busy = self.is_busy();
        let night = self.in_window() || self.run_now_active();
        let night_job = self.night_job.load(Ordering::SeqCst);
        let intros = self.intro_job.load(Ordering::SeqCst) && !self.hangs(Role::Intros);
        let others = self.has_day_job()
            || night_job && night && !self.hangs(Role::Night)
            || !night && !self.hangs(Role::Day) && self.new_waits();
        let turn = if paused || busy {
            // Nobody works, so no turn passes.
            self.turn.lock().unwrap_or_else(|p| p.into_inner()).intros
        } else {
            self.intros_turn(intros, others)
        };
        let day_held = busy || intros && turn;
        let held = day_held || self.has_day_job() || night_job && !night;
        let pct = i64::from(self.duty_pct.load(Ordering::SeqCst));
        let rest =
            pct < 100 && self.clock.now_ms().rem_euclid(DUTY_CYCLE_MS) >= DUTY_CYCLE_MS * pct / 100;
        let off = self.cpu_bound.load(Ordering::SeqCst) && rest;
        self.run_pause
            .store(paused || held || off, Ordering::SeqCst);
        self.day_pause
            .store(paused || day_held || rest, Ordering::SeqCst);
        // Beside somebody who plays the slow reading keeps it below the duty share by far.
        let intro_held = busy
            || if paused {
                !self.beside_playback()
            } else {
                intros && !turn
            };
        self.intro_pause
            .store(intro_held || !paused && rest, Ordering::SeqCst);
        for (role, on) in [
            (Role::Night, paused || held),
            (Role::Day, paused || day_held),
            (Role::Intros, intro_held),
        ] {
            self.held[role as usize].store(on, Ordering::SeqCst);
        }
        paused || held
    }

    fn look_at_load(&self) {
        let now = self.clock.now_ms();
        let since = self.busy_since.load(Ordering::SeqCst);
        let limit = if since > 0 {
            BUSY_UNTIL
        } else if self.cpu_bound.load(Ordering::SeqCst)
            || self.intro_job.load(Ordering::SeqCst)
            || self.has_day_job()
        {
            BUSY_ABOVE + OWN_LOAD
        } else {
            BUSY_ABOVE
        };
        let known_load = self.load.get().and_then(|f| f());
        let newest = self.disk.get().and_then(|f| f());
        let load = known_load.unwrap_or(0.0);
        let wait = {
            let mut w = self.disk_wait.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(newest) = newest {
                *w += (newest - *w) * DISK_NEWEST;
            }
            *w
        };
        self.look_beside(now, known_load, newest.map(|_| wait));
        // Slow from the first second somebody plays: what was started before goes on slowly.
        let most = if self.is_paused() { BESIDE_SHARE } else { 100 };
        self.read_share
            .store(share_for(load, wait).min(most), Ordering::SeqCst);
        let disk_limit = if since > 0 {
            DISK_BUSY_UNTIL
        } else {
            DISK_BUSY_ABOVE
        };
        let high = load > limit || wait > disk_limit;
        let since = match (high, since) {
            (false, _) => 0,
            (true, 0) => now,
            (true, s) => s,
        };
        self.busy_since.store(since, Ordering::SeqCst);
        self.busy
            .store(high && now - since < BUSY_MAX_MS, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    /// The server just read files of a library: their disk turns.
    pub fn note_disk_used(&self) {
        self.disk_used_ms
            .store(self.clock.now_ms(), Ordering::SeqCst);
    }

    /// Somebody played or the server read in the libraries within the last ten minutes, so the
    /// disks still turn. Also while "run now" lasts: then somebody asked for the work.
    pub fn disk_used_lately(&self) -> bool {
        let last = self
            .disk_used_ms
            .load(Ordering::SeqCst)
            .max(self.last_active_ms.load(Ordering::SeqCst));
        self.run_now_active() || (last > 0 && self.clock.now_ms() - last < DISK_TURNS_MS)
    }

    /// Re-reads playback; paused stays on until it has been quiet for two minutes.
    pub fn refresh(&self) -> bool {
        let now = self.clock.now_ms();
        if self.playing.get().is_some_and(|f| f(now)) {
            self.last_active_ms.store(now, Ordering::SeqCst);
        }
        let last = self.last_active_ms.load(Ordering::SeqCst);
        let paused = last > 0 && now - last < QUIET_MS;
        self.paused.store(paused, Ordering::SeqCst);
        paused
    }

    pub fn permit(&self) -> Permit {
        if self.refresh() {
            Permit::Hold
        } else if self.in_window() || self.run_now_active() {
            Permit::Any
        } else {
            Permit::NewOnly
        }
    }

    /// Remembers titles the scanner just added; ignored until the first full scan is done.
    pub fn note_added(&self, ids: &[Id]) {
        self.note_disk_used();
        if !self.scan_done.load(Ordering::SeqCst) {
            return;
        }
        let mut q = self.new_items.lock().unwrap_or_else(|p| p.into_inner());
        for id in ids {
            if q.len() < NEW_MAX && !q.contains(id) {
                q.push_back(*id);
            }
        }
    }

    /// Titles that came or changed: the intro worker looks which of them lack a result.
    pub fn note_for_intros(&self, ids: &[Id]) {
        let mut q = self.intro_wanted.lock().unwrap_or_else(|p| p.into_inner());
        let room = NEW_MAX.saturating_sub(q.len());
        q.extend(ids.iter().take(room));
    }

    /// Everything noted since the last call.
    pub fn take_for_intros(&self) -> Vec<Id> {
        self.intro_wanted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect()
    }

    /// What keeps the films and episodes of some titles; set once. Without it all of them count.
    pub fn set_watchable_source(&self, f: impl Fn(&[Id]) -> Vec<Id> + Send + Sync + 'static) {
        let _ = self.watchable.set(Box::new(f));
    }

    /// Titles the scanner added or changed. Songs take no places in the lists.
    pub fn note(&self, added: &[Id], updated: &[Id]) {
        let watchable = |ids: &[Id]| match self.watchable.get() {
            Some(f) if !ids.is_empty() => f(ids),
            _ => ids.to_vec(),
        };
        let (added, updated) = (watchable(added), watchable(updated));
        self.note_added(&added);
        self.note_for_intros(&added);
        self.note_for_intros(&updated);
    }

    fn new_waits(&self) -> bool {
        let q = self.new_items.lock().unwrap_or_else(|p| p.into_inner());
        !q.is_empty()
    }

    /// The oldest new title that waits, if any.
    pub fn take_new(&self) -> Option<Id> {
        self.new_items
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front()
    }

    /// Inside the window the regular queue covers everything: forget the waiting list.
    pub fn clear_new(&self) {
        self.new_items
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// The current state for the log, which is English.
    pub fn log_state(&self) -> &'static str {
        if self.is_paused() {
            "paused while somebody watches"
        } else if self.is_busy() {
            "waiting, the machine is busy"
        } else if self.in_window() {
            "running in the night window"
        } else {
            "waiting for the night window"
        }
    }

    /// The health line (German) for the current state.
    pub fn status_line(&self) -> String {
        let w = self.window().label();
        if self.is_paused() {
            LINE_PAUSED.to_owned()
        } else if self.is_busy() {
            LINE_BUSY.to_owned()
        } else if self.in_window() {
            format!("{LINE_RUNNING} ({w})")
        } else {
            format!("{LINE_WAITING} ({w})")
        }
    }
}

/// Passes events on and tells the gate which titles the scanner added.
pub struct NewTitleTap {
    pub inner: Arc<dyn EventSink>,
    pub gate: Arc<Gate>,
    /// Tells the image warm-up that pictures may have been added.
    pub warm: Option<std::sync::mpsc::Sender<()>>,
}

impl EventSink for NewTitleTap {
    fn emit(&self, event: Event) {
        if let Event::LibraryChanged { added, updated, .. } = &event {
            self.gate.note(added, updated);
            if let Some(w) = &self.warm {
                let _ = w.send(());
            }
        }
        self.inner.emit(event);
    }
}

/// `nice 19` for the calling thread (threads it starts inherit it).
pub fn lower_priority() {
    #[cfg(unix)]
    let _ = rustix::process::nice(19);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::FakeClock;

    /// 2026-11-30 00:00:00 UTC; the zone below is UTC+1.
    const MIDNIGHT_UTC: u64 = 1_795_996_800 / 86_400 * 86_400;

    fn gate_at(local_h: u64, local_m: u64) -> (Arc<Gate>, Arc<FakeClock>) {
        let clock = Arc::new(FakeClock::new(
            MIDNIGHT_UTC + local_h * 3600 + local_m * 60 - 3600,
        ));
        let g = Gate::new(
            Window::DEFAULT,
            Arc::clone(&clock) as Arc<dyn Clock>,
            Box::new(|_| 3600),
            Arc::new(AtomicBool::new(true)),
        );
        (g, clock)
    }

    #[test]
    fn the_window_is_parsed_strictly() {
        let w = Window::parse("23:00-07:00").unwrap();
        assert_eq!(w, Window::DEFAULT);
        assert_eq!(
            Window::parse("01:30-04:00").unwrap().label(),
            "01:30–04 Uhr"
        );
        for bad in [
            "",
            "23-07",
            "23:00",
            "23:00-23:00",
            "24:00-07:00",
            "7:00-8:00",
            "23:00-07:60",
            "23:00 - 07:00",
            "ab:cd-ef:gh",
        ] {
            assert!(Window::parse(bad).is_none(), "{bad}");
        }
        assert_eq!(Window::from_env(Some("nonsense")), Window::DEFAULT);
        assert_eq!(Window::from_env(None), Window::DEFAULT);
        assert_eq!(Window::DEFAULT.label(), "23–07 Uhr");
    }

    #[test]
    fn a_new_window_holds_at_once_and_the_environment_goes_before_it() {
        let (g, clock) = gate_at(22, 30);
        assert_eq!(g.permit(), Permit::NewOnly);
        let cheap = Window::new(22 * 60, 6 * 60).unwrap();
        assert!(g.set_window(cheap));
        assert_eq!(g.permit(), Permit::Any);
        assert_eq!(
            (g.start_minute(), cheap.text().as_str()),
            (1320, "22:00-06:00")
        );
        assert!(g.status_line().contains("22–06 Uhr"));
        // A night job that runs is outside of a window that was moved away from it.
        g.set_night_job(true);
        assert!(!g.tick());
        g.set_window(Window::new(60, 300).unwrap());
        assert!(g.tick());
        clock.advance(3 * 3600);
        assert!(!g.tick(), "01:30");
        let (env, _) = gate_at(12, 0);
        env.choose_window(Some("nonsense"), Some("22:00-06:00"));
        assert_eq!((env.window(), env.window_fixed()), (cheap, false));
        let (env, _) = gate_at(12, 0);
        env.choose_window(Some("23:00-07:00"), Some("22:00-06:00"));
        assert!(env.window_fixed() && !env.set_window(cheap));
        assert_eq!(env.window(), Window::DEFAULT);
        assert_eq!(Window::new(0, 1440), None);
        assert_eq!(Window::new(1320, 1440), Window::new(1320, 0));
        assert_eq!(Window::new(1320, 1441), None);
    }

    #[test]
    fn a_window_may_cross_midnight() {
        let w = Window::DEFAULT;
        let m = |h: u32, mi: u32| h * 60 + mi;
        assert!(w.contains(m(23, 0)) && w.contains(m(23, 59)) && w.contains(m(0, 0)));
        assert!(w.contains(m(6, 59)));
        assert!(!w.contains(m(22, 59)) && !w.contains(m(7, 0)) && !w.contains(m(12, 0)));
        let day = Window::parse("01:00-05:00").unwrap();
        assert!(day.contains(m(1, 0)) && !day.contains(m(5, 0)) && !day.contains(m(0, 59)));
    }

    #[test]
    fn nothing_starts_before_23_00_and_it_runs_inside_the_window() {
        let (g, clock) = gate_at(22, 59);
        assert_eq!(g.permit(), Permit::NewOnly);
        clock.advance(60);
        assert_eq!(g.permit(), Permit::Any, "23:00 local");
        clock.advance(8 * 3600);
        assert_eq!(g.permit(), Permit::NewOnly, "07:00 local");
    }

    #[test]
    fn a_new_title_is_taken_once_and_only_after_the_first_scan() {
        let done = Arc::new(AtomicBool::new(false));
        let g = Gate::new(
            Window::DEFAULT,
            Arc::new(FakeClock::new(MIDNIGHT_UTC + 12 * 3600)),
            Box::new(|_| 3600),
            Arc::clone(&done),
        );
        let (old, new) = (engine_auth::fresh_id(), engine_auth::fresh_id());
        g.note_added(&[old]);
        assert!(
            g.take_new().is_none(),
            "seen during the first scan: not new"
        );
        done.store(true, Ordering::SeqCst);
        g.note_added(&[new, new]);
        assert_eq!(g.take_new(), Some(new));
        assert_eq!(g.take_new(), None);
    }

    #[test]
    fn playing_holds_everything_until_two_quiet_minutes() {
        let (g, clock) = gate_at(23, 30);
        let on = Arc::new(AtomicBool::new(true));
        let on2 = Arc::clone(&on);
        g.set_playing_source(move |_| on2.load(Ordering::SeqCst));
        assert_eq!(g.permit(), Permit::Hold);
        assert!(g.pause_flag().load(Ordering::SeqCst));
        on.store(false, Ordering::SeqCst);
        clock.advance(119);
        assert_eq!(g.permit(), Permit::Hold, "quiet for under 2 min");
        clock.advance(2);
        assert_eq!(g.permit(), Permit::Any);
        assert!(!g.pause_flag().load(Ordering::SeqCst));
    }

    #[test]
    fn the_server_is_in_use_by_a_request_or_a_film() {
        use engine_domain::{Device, DeviceRepo, NewUser, Policy, UserRepo};
        let dir = tempfile::tempdir().unwrap();
        let store =
            engine_db::Store::open(&dir.path().join("e.db"), engine_db::DbOptions::default())
                .unwrap();
        let user = UserRepo::create(
            &store,
            NewUser {
                name: "ann".into(),
                password_hash: None,
                policy: Policy::default(),
                now: 1,
            },
        )
        .unwrap();
        let (g, _clock) = gate_at(12, 0);
        assert!(!g.used_since(&store, 0), "nobody ever signed in");
        DeviceRepo::replace_on_login(
            &store,
            Device {
                id: Id::from_bytes([3; 16]),
                user_id: user.id,
                device_id: "phone".into(),
                name: "phone".into(),
                app: "Swiftly".into(),
                app_version: "1".into(),
                token_hash: "h".into(),
                created_at: 1,
                last_seen_at: 5_000,
                last_ip: None,
                pin_login: false,
            },
        )
        .unwrap();
        assert!(g.used_since(&store, 5_000));
        assert!(!g.used_since(&store, 5_001), "nothing since then");
        g.set_playing_source(|_| true);
        assert!(g.used_since(&store, 5_001), "a film runs");
    }

    #[test]
    fn a_night_job_stops_when_the_window_ends_and_goes_on_in_the_next() {
        let (g, clock) = gate_at(6, 59);
        g.set_duty_pct(100);
        g.set_night_job(true);
        assert!(!g.tick());
        assert!(
            !g.run_flag().load(Ordering::SeqCst),
            "inside the window it runs"
        );
        clock.advance(60);
        assert!(
            g.tick(),
            "07:00: a long pause, the watchdog must not judge it"
        );
        assert!(
            g.run_flag().load(Ordering::SeqCst),
            "stopped after the window"
        );
        clock.advance(16 * 3600);
        assert!(!g.tick());
        assert!(!g.run_flag().load(Ordering::SeqCst), "23:00: it goes on");
    }

    #[test]
    fn a_busy_machine_is_left_alone_until_its_load_falls_but_not_when_asked() {
        let (g, _) = gate_at(23, 30);
        g.set_duty_pct(100);
        let load = Arc::new(Mutex::new(Some(1.4)));
        let l2 = Arc::clone(&load);
        g.set_load_source(move || *l2.lock().unwrap());
        let stopped = |v: Option<f64>| {
            *load.lock().unwrap() = v;
            let long = g.tick();
            assert_eq!(long, g.is_busy(), "a long pause for the watchdog");
            g.run_flag().load(Ordering::SeqCst)
        };
        assert!(!stopped(Some(1.4)));
        assert!(stopped(Some(2.6)));
        assert_eq!(g.status_line(), LINE_BUSY);
        assert!(stopped(Some(1.2)), "not at every small dip");
        assert!(!stopped(Some(0.9)));
        assert!(!stopped(None), "a system that does not say is never busy");
        assert!(stopped(Some(2.6)));
        g.ask_now("trickplay");
        assert!(!stopped(Some(2.6)), "somebody pressed run now");
    }

    #[test]
    fn a_busy_machine_does_not_hold_the_smaller_versions_somebody_asked_for() {
        let (g, _) = gate_at(14, 0);
        g.set_duty_pct(100);
        g.set_load_source(|| Some(2.6));
        let asked = Arc::new(AtomicBool::new(false));
        let a2 = Arc::clone(&asked);
        g.set_optimize_now_source(move || a2.load(Ordering::SeqCst));
        assert!(g.tick() && g.is_busy());
        asked.store(true, Ordering::SeqCst);
        assert!(!g.tick() && !g.is_busy());
        asked.store(false, Ordering::SeqCst);
        assert!(g.tick() && g.is_busy(), "its time is over");
    }

    #[test]
    fn a_machine_with_other_work_gets_slower_reading_and_waiting_disks_a_pause() {
        let (g, _) = gate_at(23, 30);
        g.set_duty_pct(100);
        let now = Arc::new(Mutex::new((0.4, 0.1)));
        let (l, d) = (Arc::clone(&now), Arc::clone(&now));
        g.set_load_source(move || Some(l.lock().unwrap().0));
        g.set_disk_source(move || Some(d.lock().unwrap().1));
        // A minute of ticks at this load and disk wait.
        let after = |load: f64, wait: f64| {
            *now.lock().unwrap() = (load, wait);
            for _ in 0..60 {
                g.tick();
            }
            (g.read_share(), g.run_flag().load(Ordering::SeqCst))
        };
        assert_eq!(after(0.4, 0.1), (100, false), "a quiet machine");
        assert_eq!(after(0.8, 0.1), (50, false));
        assert_eq!(after(1.2, 0.1), (25, false));
        assert_eq!(after(0.4, 0.8), (50, false), "the disks have work");
        assert_eq!(after(0.4, 1.5), (25, false));
        assert_eq!(after(0.4, 3.0), (25, true), "the disks cannot keep up");
        assert_eq!(after(0.4, 1.2), (25, true), "not at every small dip");
        assert_eq!(after(0.4, 0.1), (100, false));
        *now.lock().unwrap() = (0.4, 4.0);
        g.tick();
        assert_eq!(g.read_share(), 100, "one busy second is nothing");
    }

    #[test]
    fn the_disk_wait_comes_from_two_looks_at_the_processor_times() {
        let stat = |idle: u64, disk: u64| {
            format!(
                "cpu  100 0 100 {idle} {disk} 0 0 0 9 9\ncpu0 1 1\ncpu1 1 1\ncpu2 1 1\ncpu3 1 1\nintr 5\n"
            )
        };
        let a = CpuTimes::parse(&stat(1000, 50)).unwrap();
        assert_eq!((a.cores, a.total, a.disk), (4, 1250, 50));
        let b = CpuTimes::parse(&stat(1300, 150)).unwrap();
        assert_eq!(b.disk_wait_since(a), Some(1.0), "a quarter of four cores");
        assert_eq!(a.disk_wait_since(a), None);
        assert_eq!(CpuTimes::parse("nonsense"), None);
    }

    #[test]
    fn a_load_that_never_falls_holds_the_work_up_for_two_hours_only() {
        let (g, clock) = gate_at(23, 30);
        g.set_duty_pct(100);
        let load = Arc::new(Mutex::new(Some(1.6)));
        let l2 = Arc::clone(&load);
        g.set_load_source(move || *l2.lock().unwrap());
        assert!(g.tick());
        *load.lock().unwrap() = Some(1.2);
        clock.advance(2 * 3600 - 1);
        assert!(g.tick());
        clock.advance(1);
        assert!(!g.tick(), "this machine is always like that");
        clock.advance(60);
        assert!(!g.tick(), "and it stays so");
        *load.lock().unwrap() = Some(0.5);
        assert!(!g.tick());
        *load.lock().unwrap() = Some(1.6);
        assert!(g.tick(), "a new rush counts again");
    }

    #[test]
    fn a_job_does_not_stop_itself_with_its_own_load() {
        let (g, _) = gate_at(23, 30);
        g.set_duty_pct(100);
        let load = Arc::new(Mutex::new(Some(2.0)));
        let l2 = Arc::clone(&load);
        g.set_load_source(move || *l2.lock().unwrap());
        g.set_cpu_bound(true);
        assert!(!g.tick(), "every core encodes for us");
        *load.lock().unwrap() = Some(2.6);
        assert!(g.tick(), "somebody else needs the machine too");
        *load.lock().unwrap() = Some(1.2);
        assert!(g.tick(), "stopped, it adds nothing: the lower line counts");
    }

    const USUAL: [&str; 3] = ["keyframes", "trickplay", "segments"];

    #[test]
    fn asked_tasks_come_first_and_each_press_gives_a_full_hour() {
        let (g, clock) = gate_at(12, 0);
        assert_eq!(g.order(&USUAL), USUAL);
        g.ask_now("trickplay");
        clock.advance(1800);
        g.ask_now("segments");
        assert_eq!(g.permit(), Permit::Any);
        assert_eq!(g.order(&USUAL), ["trickplay", "segments", "keyframes"]);
        clock.advance(3599);
        assert_eq!(g.permit(), Permit::Any, "an hour from the second press");
        clock.advance(1);
        assert_eq!(g.permit(), Permit::NewOnly);
        // A new hour does not remember the old one.
        g.ask_now("segments");
        assert_eq!(g.order(&USUAL), ["segments", "keyframes", "trickplay"]);
    }

    #[test]
    fn stopping_one_task_leaves_the_others_that_were_asked_for() {
        let (g, _clock) = gate_at(12, 0);
        g.ask_now("trickplay");
        g.ask_now("segments");
        g.stop_now("trickplay");
        assert_eq!(g.permit(), Permit::Any);
        assert_eq!(g.order(&USUAL), ["segments", "keyframes"]);
        g.stop_now("segments");
        assert_eq!(g.permit(), Permit::NewOnly, "nothing asked for is left");
    }

    #[test]
    fn stopping_a_task_nobody_asked_for_keeps_it_away_for_the_hour() {
        let (g, _clock) = gate_at(12, 0);
        g.ask_now("segments");
        g.stop_now("keyframes");
        assert_eq!(g.order(&USUAL), ["segments", "trickplay"]);
        g.ask_now("keyframes");
        assert_eq!(g.order(&USUAL), ["segments", "keyframes", "trickplay"]);
    }

    /// A night job that the end of the window stopped sits there all day: the intros of what comes
    /// in the meantime do not wait for it.
    #[test]
    fn the_intro_worker_runs_by_day_and_the_other_work_waits_for_it() {
        let (g, clock) = gate_at(6, 59);
        g.set_duty_pct(100);
        let on = Arc::new(AtomicBool::new(false));
        let o = Arc::clone(&on);
        g.set_playing_source(move |_| o.load(Ordering::SeqCst));
        let (other, intro) = (g.run_flag(), g.intro_flag());
        g.set_night_job(true);
        g.tick();
        assert!(!other.load(Ordering::SeqCst) && !intro.load(Ordering::SeqCst));
        // Inside the window too only one of them reads the disk.
        g.set_intro_job(true);
        assert!(g.tick(), "the watchdog does not count this silence");
        assert!(other.load(Ordering::SeqCst) && !intro.load(Ordering::SeqCst));
        g.set_intro_job(false);
        clock.advance(120);
        g.tick();
        assert!(other.load(Ordering::SeqCst), "the window is over");
        assert!(!intro.load(Ordering::SeqCst));
        on.store(true, Ordering::SeqCst);
        g.tick();
        assert!(intro.load(Ordering::SeqCst), "somebody watches");
        on.store(false, Ordering::SeqCst);
        clock.advance(121);
        g.tick();
        assert!(!intro.load(Ordering::SeqCst));
        // The duty share holds for it as well.
        g.set_duty_pct(50);
        let mut runs = 0;
        for _ in 0..20 {
            g.tick();
            runs += i32::from(!intro.load(Ordering::SeqCst));
            clock.advance(1);
        }
        assert_eq!(runs, 10);
    }

    /// Whoever watches a new season in one go has its buttons too, unless the film needs the machine.
    #[test]
    fn beside_a_direct_play_with_room_the_intro_worker_goes_on() {
        use std::sync::atomic::AtomicU64;
        let (g, clock) = gate_at(20, 0);
        let (load, disk) = (Arc::new(AtomicU64::new(20)), Arc::new(AtomicU64::new(0)));
        let converts = Arc::new(AtomicBool::new(false));
        let of = |a: &Arc<AtomicU64>| {
            let a = Arc::clone(a);
            move || Some(a.load(Ordering::SeqCst) as f64 / 100.0)
        };
        let c = Arc::clone(&converts);
        g.set_playing_source(|_| true);
        g.set_load_source(of(&load));
        g.set_disk_source(of(&disk));
        let (other, day, intro) = (g.run_flag(), g.day_flag(), g.intro_flag());
        let pass = |secs: u64| {
            for _ in 0..secs {
                clock.advance(1);
                g.tick();
            }
            assert!(other.load(Ordering::SeqCst) && day.load(Ordering::SeqCst));
            !intro.load(Ordering::SeqCst)
        };
        assert!(!pass(120), "nobody says whether a film is converted");
        g.set_converting_source(move || c.load(Ordering::SeqCst));
        assert!(!pass(50), "a play start has the machine alone");
        assert!(pass(15) && g.beside_playback());
        assert_eq!(g.read_share(), BESIDE_SHARE);
        // A conversion stops it with the next look, and it does not come back in a hurry.
        converts.store(true, Ordering::SeqCst);
        assert!(!pass(1));
        converts.store(false, Ordering::SeqCst);
        assert!(!pass(50));
        assert!(pass(15));
        // A disk that others keep busy, then a load without a free core.
        disk.store(100, Ordering::SeqCst);
        assert!(!pass(15));
        disk.store(40, Ordering::SeqCst);
        assert!(!pass(120), "still more than there may be to begin with");
        disk.store(0, Ordering::SeqCst);
        assert!(pass(90));
        load.store(80, Ordering::SeqCst);
        assert!(!pass(1));
    }

    #[test]
    fn where_the_system_tells_nothing_playback_stops_everything() {
        let (g, clock) = gate_at(20, 0);
        g.set_playing_source(|_| true);
        g.set_converting_source(|| false);
        for _ in 0..120 {
            clock.advance(1);
            g.tick();
        }
        assert!(g.intro_flag().load(Ordering::SeqCst) && !g.beside_playback());
    }

    /// Never two workers at the same time: the night job waits for the last new title of the day.
    #[test]
    fn new_titles_and_the_night_job_take_turns() {
        let (g, clock) = gate_at(12, 0);
        g.set_duty_pct(100);
        let (night, day) = (g.run_flag(), g.day_flag());
        let state = || {
            g.tick();
            (night.load(Ordering::SeqCst), day.load(Ordering::SeqCst))
        };
        g.set_night_job(true);
        g.set_day_job(true);
        assert_eq!(state(), (true, false), "by day");
        clock.advance(12 * 3600);
        assert_eq!(state(), (true, false), "the window is open");
        g.set_day_job(false);
        assert_eq!(state(), (false, false));
        g.set_day_job(true);
        g.set_intro_job(true);
        assert_eq!(state(), (true, true), "intros go first");
        g.set_intro_job(false);
        g.set_playing_source(|_| true);
        assert_eq!(state(), (true, true), "somebody watches");
    }

    /// A large collection of music that is read after a start filled the list, and the new episodes
    /// of the evening had no place in it.
    #[test]
    fn songs_take_no_place_from_new_episodes() {
        let (g, _clock) = gate_at(12, 0);
        let episode = engine_auth::fresh_id();
        g.set_watchable_source(move |ids| ids.iter().copied().filter(|i| *i == episode).collect());
        let mut ids: Vec<Id> = (0..NEW_MAX).map(|_| engine_auth::fresh_id()).collect();
        ids.push(episode);
        g.note(&ids, &ids);
        assert_eq!(g.take_for_intros(), [episode, episode]);
        assert_eq!(g.take_new(), Some(episode));
        assert_eq!(g.take_new(), None);
    }

    #[test]
    fn by_day_a_small_number_of_titles_is_searched() {
        let (g, clock) = gate_at(12, 0);
        let places = |n: usize| (0..n).filter(|_| g.take_day_place()).count();
        assert_eq!(places(500), DAY_MAX);
        clock.advance(11 * 3600);
        assert_eq!(places(500), 500, "the window is open");
        clock.advance(13 * 3600);
        assert_eq!(places(500), DAY_MAX, "the next day");
    }

    /// The intros of one new title after the other kept the previews of all of them waiting.
    #[test]
    fn the_intro_worker_and_the_others_take_turns() {
        for night in [false, true] {
            let (g, clock) = gate_at(if night { 0 } else { 12 }, 0);
            g.set_duty_pct(100);
            let (day, intro) = (g.day_flag(), g.intro_flag());
            let other = if night { g.run_flag() } else { day };
            if night {
                g.set_night_job(true);
            } else {
                g.note_added(&[engine_auth::fresh_id()]);
            }
            g.set_intro_job(true);
            let (mut intros, mut others) = (0, 0);
            for minute in 0..120 {
                g.tick();
                let runs = |f: &Arc<AtomicBool>| !f.load(Ordering::SeqCst);
                assert!(runs(&intro) != runs(&other), "one of them at a time");
                assert!(minute > 0 || runs(&intro), "intros go first");
                assert_eq!(g.is_held(Role::Intros), !runs(&intro));
                intros += i32::from(runs(&intro));
                others += i32::from(runs(&other));
                clock.advance(60);
            }
            assert_eq!((intros, others), (60, 60));
        }
    }

    #[test]
    fn nobody_waits_for_a_job_that_hangs() {
        let (g, clock) = gate_at(0, 0);
        g.set_duty_pct(100);
        let (night, intro) = (g.run_flag(), g.intro_flag());
        g.set_night_job(true);
        for (hung, set) in [
            (
                Role::Intros,
                (|g, on| g.set_intro_job(on)) as fn(&Gate, bool),
            ),
            (Role::Day, |g, on| g.set_day_job(on)),
        ] {
            set(&g, true);
            g.tick();
            assert!(night.load(Ordering::SeqCst));
            g.set_hung(hung, true);
            for _ in 0..60 {
                g.tick();
                assert!(!night.load(Ordering::SeqCst), "{hung:?} hangs");
                clock.advance(60);
            }
            set(&g, false);
            g.set_hung(hung, false);
        }
        g.set_hung(Role::Night, true);
        g.set_intro_job(true);
        for _ in 0..60 {
            g.tick();
            assert!(!intro.load(Ordering::SeqCst));
            clock.advance(60);
        }
    }

    #[test]
    fn a_daytime_job_is_not_stopped_by_the_window() {
        let (g, _clock) = gate_at(12, 0);
        g.set_duty_pct(100);
        g.set_night_job(false);
        assert!(!g.tick());
        assert!(!g.run_flag().load(Ordering::SeqCst));
    }

    #[test]
    fn the_machine_names_its_zone_unless_nobody_said_anything() {
        let etc = tempfile::tempdir().unwrap();
        let named = |tz| zone_name(tz, etc.path());
        assert_eq!(named(None), None);
        std::fs::write(etc.path().join("timezone"), "Asia/Tokyo\n").unwrap();
        assert_eq!(named(Some(" ")).as_deref(), Some("Asia/Tokyo"));
        let to = "../usr/share/zoneinfo/America/New_York";
        std::os::unix::fs::symlink(to, etc.path().join("localtime")).unwrap();
        assert_eq!(named(None).as_deref(), Some("America/New_York"));
        let tz = Some(":Europe/Lisbon");
        assert_eq!(named(tz).as_deref(), Some("Europe/Lisbon"));
        assert_eq!(named(Some("UTC")), None);
    }

    #[test]
    fn tz_wins_over_etc_localtime() {
        // A POSIX rule needs no zone files, so this holds on any test machine.
        let z = local_zone(Some("CET-1CEST,M3.5.0,M10.5.0/3")).unwrap();
        let winter = z.find_local_time_type(MIDNIGHT_UTC as i64).unwrap();
        assert_eq!(winter.ut_offset(), 3600);
        assert!(
            local_zone(Some("  ")).is_ok(),
            "blank TZ falls back to /etc/localtime"
        );
    }

    #[test]
    fn cpu_bound_work_runs_only_its_duty_share_of_each_cycle() {
        let (g, clock) = gate_at(23, 30);
        g.set_cpu_bound(true);
        // Align to the start of a cycle.
        while clock.now_ms().rem_euclid(DUTY_CYCLE_MS) != 0 {
            clock.advance(1);
        }
        let mut off = 0;
        for _ in 0..20 {
            assert!(!g.tick(), "duty is not a playback pause");
            if g.run_flag().load(Ordering::SeqCst) {
                off += 1;
            }
            clock.advance(1);
        }
        assert_eq!(off, 10, "half of the cycle is stopped at 50 %");
        g.set_duty_pct(100);
        g.tick();
        assert!(!g.run_flag().load(Ordering::SeqCst), "100 % = no limit");
        g.set_duty_pct(1);
        g.set_cpu_bound(false);
        clock.advance(19);
        g.tick();
        assert!(
            !g.run_flag().load(Ordering::SeqCst),
            "a hardware-encoder job is never throttled"
        );
    }

    #[test]
    fn playback_stops_the_run_flag_even_for_a_job_that_is_not_cpu_bound() {
        let (g, _clock) = gate_at(23, 30);
        g.set_playing_source(|_| true);
        assert!(g.tick());
        assert!(g.run_flag().load(Ordering::SeqCst));
    }

    #[test]
    fn the_status_line_names_the_state() {
        let (g, _c) = gate_at(12, 0);
        assert_eq!(
            g.status_line(),
            "Hintergrundarbeit wartet auf das Nachtfenster (23–07 Uhr)"
        );
        assert_eq!(g.log_state(), "waiting for the night window");
        g.set_playing_source(|_| true);
        g.refresh();
        assert_eq!(g.status_line(), LINE_PAUSED);
        assert_eq!(g.log_state(), "paused while somebody watches");
    }
}
