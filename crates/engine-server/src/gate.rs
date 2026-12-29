//! When heavy background work may run. Trickplay and segment jobs start only inside the night
//! window (default 23:00-07:00 local time, `SWIFTLY_JOBS_WINDOW="HH:MM-HH:MM"` changes it).
//! Outside it only a NEW title (first seen after the first full scan finished) is processed,
//! one at a time. While anyone plays, everything pauses, a running ffmpeg included; it carries
//! on once playback has been quiet for two minutes. A machine that other programs keep busy (a media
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
/// German status lines of the health page (the English code never shows them).
pub const LINE_WAITING: &str = "Hintergrundarbeit wartet auf das Nachtfenster";
pub const LINE_PAUSED: &str = "pausiert, weil gerade abgespielt wird";
pub const LINE_BUSY: &str = "wartet, weil der Rechner gerade viel zu tun hat";
pub const LINE_RUNNING: &str = "Hintergrundarbeit läuft im Nachtfenster";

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
        let (start, end) = (t(a)?, t(b)?);
        (start != end).then_some(Window { start, end })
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

/// The tasks of one "run now" hour, by their key on the job board.
#[derive(Default)]
struct Asked {
    /// Their work comes before everybody else's, in the order they were asked for.
    first: Vec<&'static str>,
    /// Stopped by hand while others go on: nothing of these starts until the hour is over.
    stopped: Vec<&'static str>,
}

pub struct Gate {
    window: Window,
    clock: Arc<dyn Clock>,
    offset: Offset,
    playing: OnceLock<Box<dyn Fn(i64) -> bool + Send + Sync>>,
    load: OnceLock<Box<dyn Fn() -> Option<f64> + Send + Sync>>,
    disk: OnceLock<Box<dyn Fn() -> Option<f64> + Send + Sync>>,
    /// Cores that wait for a disk, smoothed.
    disk_wait: Mutex<f64>,
    /// Share of the usual reading speed for background work, in percent.
    read_share: AtomicU32,
    /// Other programs keep the machine busy.
    busy: AtomicBool,
    /// Unix ms since when it waits for that (0 = it does not); `BUSY_MAX_MS` ends the wait.
    busy_since: AtomicI64,
    last_active_ms: AtomicI64,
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
}

impl Gate {
    pub fn new(
        window: Window,
        clock: Arc<dyn Clock>,
        offset: Offset,
        scan_done: Arc<AtomicBool>,
    ) -> Arc<Gate> {
        Arc::new(Gate {
            window,
            clock,
            offset,
            playing: OnceLock::new(),
            load: OnceLock::new(),
            disk: OnceLock::new(),
            disk_wait: Mutex::new(0.0),
            read_share: AtomicU32::new(100),
            busy: AtomicBool::new(false),
            busy_since: AtomicI64::new(0),
            last_active_ms: AtomicI64::new(0),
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
        })
    }

    /// The production gate: window from `SWIFTLY_JOBS_WINDOW`, zone from the system.
    pub fn from_env(clock: Arc<dyn Clock>, scan_done: Arc<AtomicBool>) -> Arc<Gate> {
        let raw = std::env::var("SWIFTLY_JOBS_WINDOW").ok();
        let g = Gate::new(
            Window::from_env(raw.as_deref()),
            clock,
            system_offset(),
            scan_done,
        );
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

    pub fn window(&self) -> Window {
        self.window
    }

    pub fn in_window(&self) -> bool {
        let secs = i64::try_from(self.clock.now_secs()).unwrap_or(0);
        let local = secs + i64::from((self.offset)(secs));
        let minute = u32::try_from(local.rem_euclid(86_400) / 60).unwrap_or(0);
        self.window.contains(minute)
    }

    /// Minute of the local day at which the window opens.
    pub fn start_minute(&self) -> u32 {
        self.window.start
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
        let wait_min = (i64::from(self.window.start) - minute).rem_euclid(1440);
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
    /// after the window ended, a busy machine, or the off part of the duty cycle). Returns the long
    /// pauses only (playback, window over, busy), not the duty cycle.
    pub fn tick(&self) -> bool {
        let paused = self.refresh();
        self.look_at_load();
        // A night job still running when the window ends (a 4K trickplay ran on at
        // half a core all morning) stops until the next window; its lease keeps it claimed.
        let held = self.is_busy()
            || self.night_job.load(Ordering::SeqCst) && !self.in_window() && !self.run_now_active();
        let pct = i64::from(self.duty_pct.load(Ordering::SeqCst));
        let off = self.cpu_bound.load(Ordering::SeqCst)
            && pct < 100
            && self.clock.now_ms().rem_euclid(DUTY_CYCLE_MS) >= DUTY_CYCLE_MS * pct / 100;
        self.run_pause
            .store(paused || held || off, Ordering::SeqCst);
        paused || held
    }

    fn look_at_load(&self) {
        let now = self.clock.now_ms();
        let since = self.busy_since.load(Ordering::SeqCst);
        let limit = if since > 0 {
            BUSY_UNTIL
        } else if self.cpu_bound.load(Ordering::SeqCst) {
            BUSY_ABOVE + OWN_LOAD
        } else {
            BUSY_ABOVE
        };
        let load = self.load.get().and_then(|f| f()).unwrap_or(0.0);
        let wait = {
            let mut w = self.disk_wait.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(newest) = self.disk.get().and_then(|f| f()) {
                *w += (newest - *w) * DISK_NEWEST;
            }
            *w
        };
        self.read_share
            .store(share_for(load, wait), Ordering::SeqCst);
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
        let w = self.window.label();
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
        if let Event::LibraryChanged { added, .. } = &event {
            self.gate.note_added(added);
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

    #[test]
    fn a_daytime_job_is_not_stopped_by_the_window() {
        let (g, _clock) = gate_at(12, 0);
        g.set_duty_pct(100);
        g.set_night_job(false);
        assert!(!g.tick());
        assert!(!g.run_flag().load(Ordering::SeqCst));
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
