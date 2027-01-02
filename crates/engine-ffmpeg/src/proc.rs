//! Process group helpers. No `unsafe`: `process_group(0)` on spawn, rustix for the signals.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Spawns `cmd` in its own process group with stdin closed and stdout/stderr dropped.
pub fn spawn_group(cmd: &mut Command) -> std::io::Result<Child> {
    spawn_group_logged(cmd, None)
}

/// Like [`spawn_group`], with stderr written to `log` (truncated) when given.
pub fn spawn_group_logged(cmd: &mut Command, log: Option<&Path>) -> std::io::Result<Child> {
    spawn_group_piped(cmd, log, false)
}

/// [`spawn_group_logged`] with stdout piped when `progress` is set (`-progress pipe:1`); the
/// caller must drain `child.stdout`, or ffmpeg blocks on a full pipe.
pub fn spawn_group_piped(
    cmd: &mut Command,
    log: Option<&Path>,
    progress: bool,
) -> std::io::Result<Child> {
    let err = match log.map(std::fs::File::create) {
        Some(Ok(f)) => Stdio::from(f),
        _ => Stdio::null(),
    };
    let out = if progress {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    cmd.stdin(Stdio::null()).stdout(out).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
}

/// Drains an ffmpeg `-progress` stream and keeps the latest `speed=` (in thousandths of 1x,
/// 0 until the first report) in `speed`. Ends when ffmpeg closes the pipe.
pub fn read_progress(
    out: impl std::io::Read + Send + 'static,
    speed: std::sync::Arc<std::sync::atomic::AtomicU32>,
) {
    let _ = std::thread::Builder::new()
        .name("ffmpeg-progress".into())
        .spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if let Some(v) = parse_speed(&line) {
                    speed.store(v, std::sync::atomic::Ordering::Relaxed);
                }
            }
        });
}

/// `speed=1.72x` to 1720; `speed=N/A` and every other line to `None`.
pub fn parse_speed(line: &str) -> Option<u32> {
    let v = line
        .trim()
        .strip_prefix("speed=")?
        .trim()
        .strip_suffix('x')?;
    let f: f64 = v.trim().parse().ok()?;
    (f.is_finite() && (0.0..=1000.0).contains(&f)).then(|| (f * 1000.0).round() as u32)
}

/// The last `max` bytes of the text file `path` (lossy UTF-8, cut at a line start), trimmed.
/// Empty when the file is missing.
pub fn tail_text(path: &Path, max: usize) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let cut = len > max as u64;
    if cut && f.seek(SeekFrom::Start(len - max as u64)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.take(max as u64).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let text = if cut {
        text.split_once('\n').map_or("", |x| x.1)
    } else {
        &text
    };
    text.trim().to_owned()
}

/// SIGCONT then SIGKILL to the whole group of `child`, then reaps the child. A child that was
/// already reaped is never signalled (its pid may belong to someone else by now). Returns
/// whether a signal was sent.
pub fn kill_group(child: &mut Child) -> bool {
    if !matches!(child.try_wait(), Ok(None)) {
        return false;
    }
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::CONT);
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    reap(child, REAP_LIMIT);
    true
}

/// How long a killed child may take to go.
const REAP_LIMIT: Duration = Duration::from_secs(2);

/// Collects the exit of a killed child. False when it is still there after `limit`: a read from a
/// share that is gone can not be interrupted, not even by SIGKILL. A thread of its own collects it
/// then, so nobody else waits for that share.
fn reap(child: &mut Child, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= end {
            tracing::warn!(
                pid = child.id(),
                "a killed process does not end (its disk or share does not answer), going on without it"
            );
            #[cfg(unix)]
            if let Some(pid) = i32::try_from(child.id())
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            {
                let _ = std::thread::Builder::new()
                    .name("reap".into())
                    .spawn(move || {
                        let _ = rustix::process::waitpid(
                            Some(pid),
                            rustix::process::WaitOptions::empty(),
                        );
                    });
            }
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// True when `/proc/<pid>/cmdline` has an argument equal to `exe` and one under `dir`.
pub fn cmdline_matches(pid: u32, exe: &Path, dir: &Path) -> bool {
    let Ok(raw) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let args: Vec<&[u8]> = raw.split(|b| *b == 0).collect();
    let (exe, dir) = (
        exe.as_os_str().as_encoded_bytes(),
        dir.as_os_str().as_encoded_bytes(),
    );
    !dir.is_empty()
        && args.contains(&exe)
        && args.iter().any(|a| a.windows(dir.len()).any(|w| w == dir))
}

/// SIGCONT then SIGKILL to the process group led by `pid` (jobs are spawned as group leaders).
pub fn kill_pid_group(pid: u32) {
    #[cfg(unix)]
    if let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(p, rustix::process::Signal::CONT);
        let _ = rustix::process::kill_process_group(p, rustix::process::Signal::KILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Gives a tool only what it needs: `PATH` and the VA-API variables.
pub fn clean_env(cmd: &mut Command) {
    clean_env_from(cmd, std::env::vars());
}

/// [`clean_env`] with an explicit environment (tests).
pub fn clean_env_from(cmd: &mut Command, vars: impl IntoIterator<Item = (String, String)>) {
    cmd.env_clear();
    for (k, v) in vars {
        if k == "PATH" || k.starts_with("LIBVA_") {
            cmd.env(k, v);
        }
    }
}

/// Stops or resumes the group (throttle).
pub fn signal_group(child: &Child, stop: bool) {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let sig = if stop {
            rustix::process::Signal::STOP
        } else {
            rustix::process::Signal::CONT
        };
        let _ = rustix::process::kill_process_group(pid, sig);
    }
    #[cfg(not(unix))]
    let _ = (child, stop);
}

/// How fast background work may read a file, in bytes per second. Reading at full speed is what
/// costs on a small NAS, not the decoding: 450 MB/s through a merged folder kept all four cores of
/// an N100 busy, 64 MB/s about a third of the machine (measured 25.12.2026).
pub const BACKGROUND_READ_RATE: u64 = 64 * 1024 * 1024;

/// The share of [`BACKGROUND_READ_RATE`] that may be used right now, in percent.
static READ_SHARE: AtomicU32 = AtomicU32::new(100);

/// Slows background reading down while the machine has other work (1-100 %). It counts at once,
/// for running children too.
pub fn set_read_share(pct: u32) {
    READ_SHARE.store(pct.clamp(1, 100), Ordering::Relaxed);
}

/// Reading that was slower than the rate is made up for at most this long.
const PACE_CREDIT: Duration = Duration::from_millis(100);
/// How often the bytes read by the child are looked at.
const PACE_LOOK: Duration = Duration::from_millis(25);

/// Decides when a reader that is ahead of its rate has to wait. Knows no clock and no process.
struct Pace {
    rate: u64,
    /// Up to this moment the bytes in `read` are paid for.
    paid: Duration,
    read: u64,
}

impl Pace {
    fn new(rate: u64) -> Self {
        Pace {
            rate: rate.max(1),
            paid: Duration::ZERO,
            read: 0,
        }
    }

    /// True while the reader has to wait: `read` bytes in total are too many for the time `now`.
    /// `share` is the part of the rate that may be used, in percent.
    fn ahead(&mut self, now: Duration, read: u64, share: u32) -> bool {
        let more = read.saturating_sub(self.read);
        let rate = self.rate as f64 * f64::from(share.max(1)) / 100.0;
        let due = self.paid + Duration::from_secs_f64(more as f64 / rate);
        if now < due {
            return true;
        }
        self.paid = due.max(now.saturating_sub(PACE_CREDIT));
        self.read = read;
        false
    }
}

/// Bytes the process has read so far, from the page cache or not. `None` where the system does
/// not tell; the child then runs unpaced.
pub(crate) fn bytes_read(pid: u32) -> Option<u64> {
    let io = std::fs::read_to_string(format!("/proc/{pid}/io")).ok()?;
    io.lines()
        .find_map(|l| l.strip_prefix("rchar:"))?
        .trim()
        .parse()
        .ok()
}

/// True where the system tells what a process reads, so that background work can be slowed down.
pub fn can_pace() -> bool {
    bytes_read(std::process::id()).is_some()
}

/// The mount `path` lies on, by the text of `/proc/self/mountinfo` (empty where there is none). Only
/// the names are compared: asking the file itself would hang with its share.
pub(crate) fn mount_of(mountinfo: &str, path: &Path) -> std::path::PathBuf {
    mountinfo
        .lines()
        .filter_map(|l| l.split(' ').nth(4))
        .map(|p| std::path::PathBuf::from(p.replace("\\040", " ")))
        .filter(|p| path.starts_with(p))
        .max_by_key(|p| p.as_os_str().len())
        .unwrap_or_default()
}

/// Follows a pause flag for one running child: SIGSTOP to its group when the flag turns on,
/// SIGCONT when it turns off. [`Pauser::background`] also holds the child for moments when it
/// reads faster than [`BACKGROUND_READ_RATE`]. The time spent stopped, for either reason, does not
/// count against run limits.
#[derive(Default)]
pub struct Pauser {
    since: Option<Instant>,
    total: Duration,
    pace: Option<Pace>,
    /// Since when the child is held because it reads too fast (never together with `since`).
    held: Option<Instant>,
    started: Option<Instant>,
    looked: Option<Instant>,
}

impl Pauser {
    /// For work nobody waits for: the child reads its file at a moderate speed.
    pub fn background() -> Self {
        Self::with_rate(BACKGROUND_READ_RATE)
    }

    fn with_rate(rate: u64) -> Self {
        Pauser {
            pace: Some(Pace::new(rate)),
            ..Pauser::default()
        }
    }

    /// Call on every turn of the wait loop; true while the child is paused by the flag.
    pub fn poll(&mut self, child: &Child, want: bool) -> bool {
        match (want, self.since) {
            (true, None) => {
                self.release();
                signal_group(child, true);
                self.since = Some(Instant::now());
            }
            (false, Some(t)) => {
                signal_group(child, false);
                self.total += t.elapsed();
                self.since = None;
            }
            _ => {}
        }
        if self.since.is_none() {
            self.hold_when_ahead(child);
        }
        self.since.is_some()
    }

    /// Books the time the child was held; the caller sends the signal.
    fn release(&mut self) {
        if let Some(t) = self.held.take() {
            self.total += t.elapsed();
        }
    }

    fn hold_when_ahead(&mut self, child: &Child) {
        let Some(pace) = self.pace.as_mut() else {
            return;
        };
        if self.looked.is_some_and(|t| t.elapsed() < PACE_LOOK) {
            return;
        }
        self.looked = Some(Instant::now());
        let now = self.started.get_or_insert_with(Instant::now).elapsed();
        let ahead = bytes_read(child.id())
            .is_some_and(|read| pace.ahead(now, read, READ_SHARE.load(Ordering::Relaxed)));
        if ahead && self.held.is_none() {
            signal_group(child, true);
            self.held = Some(Instant::now());
        } else if !ahead && self.held.is_some() {
            signal_group(child, false);
            self.release();
        }
    }

    /// True while the child is paused by the flag.
    pub fn is_paused(&self) -> bool {
        self.since.is_some()
    }

    /// How long the child was stopped so far.
    pub fn paused_for(&self) -> Duration {
        let running = |t: Option<Instant>| t.map_or(Duration::ZERO, |t| t.elapsed());
        self.total + running(self.since) + running(self.held)
    }
}

/// True while a process with this pid exists (zombies count as gone only after a reap).
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        i32::try_from(pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|p| rustix::process::test_kill_process(p).is_ok())
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Free bytes on the filesystem holding `dir`.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    disk_bytes(dir).map(|(free, _)| free)
}

/// Free and total bytes of the filesystem holding `dir`.
pub fn disk_bytes(dir: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(dir).ok()?;
        let bytes = |blocks: u64| blocks.saturating_mul(s.f_frsize);
        Some((bytes(s.f_bavail), bytes(s.f_blocks)))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn progress_speed_is_parsed() {
        assert_eq!(parse_speed("speed=1.72x"), Some(1720));
        assert_eq!(parse_speed("speed= 2.15x"), Some(2150));
        assert_eq!(parse_speed("speed=N/A"), None);
        assert_eq!(parse_speed("fps=52.0"), None);
    }

    #[test]
    fn progress_stream_updates_the_speed() {
        let sp = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let mut c = Command::new("sh");
        c.args(["-c", "echo fps=1; echo speed=1.50x; echo progress=continue"]);
        let mut child = spawn_group_piped(&mut c, None, true).expect("spawn");
        read_progress(
            child.stdout.take().expect("pipe"),
            std::sync::Arc::clone(&sp),
        );
        child.wait().expect("wait");
        for _ in 0..200 {
            if sp.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(sp.load(std::sync::atomic::Ordering::Relaxed), 1500);
    }

    #[test]
    fn tail_text_keeps_the_end_at_a_line_start() {
        let d = tempfile::tempdir().expect("dir");
        let p = d.path().join("e.txt");
        std::fs::write(&p, "one\ntwo\nthree\n").expect("write");
        assert_eq!(tail_text(&p, 100), "one\ntwo\nthree");
        assert_eq!(tail_text(&p, 8), "three");
        assert_eq!(tail_text(&d.path().join("none"), 8), "");
    }

    #[test]
    fn a_reaped_child_is_never_signalled() {
        let mut c = spawn_group(Command::new("true").arg("")).expect("spawn");
        c.wait().expect("reap");
        assert!(!kill_group(&mut c), "killpg on a reaped pid");
    }

    #[test]
    fn the_environment_is_cleared_except_path_and_libva() {
        let mut c = Command::new("sh");
        c.args(["-c", "echo \"[$SECRET][$LIBVA_DRIVER_NAME][$HOME]\""]);
        c.env("SECRET", "x");
        clean_env_from(
            &mut c,
            [
                ("PATH".to_owned(), std::env::var("PATH").unwrap_or_default()),
                ("LIBVA_DRIVER_NAME".to_owned(), "iHD".to_owned()),
                ("HOME".to_owned(), "/home/x".to_owned()),
                ("TMDB_KEY".to_owned(), "k".to_owned()),
            ],
        );
        let out = c.output().expect("run");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "[][iHD][]");
    }

    #[test]
    fn a_running_child_is_killed() {
        let mut c = spawn_group(Command::new("sleep").arg("30")).expect("spawn");
        assert!(kill_group(&mut c));
        assert!(matches!(c.try_wait(), Ok(Some(_))));
    }

    #[cfg(target_os = "linux")]
    fn state_of(pid: u32) -> char {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        stat.rsplit(')')
            .next()
            .and_then(|r| r.trim().chars().next())
            .unwrap_or('?')
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pause_stops_the_group_and_the_end_of_it_continues_the_group() {
        let mut c = spawn_group(Command::new("sleep").arg("30")).expect("spawn");
        let mut p = Pauser::default();
        assert!(p.poll(&c, true));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(state_of(c.id()), 'T', "SIGSTOP");
        assert!(!p.poll(&c, false));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(state_of(c.id()), 'S', "SIGCONT");
        assert!(p.paused_for() >= std::time::Duration::from_millis(90));
        assert!(kill_group(&mut c));
    }

    #[test]
    fn a_reader_ahead_of_its_rate_waits_and_saves_up_no_credit() {
        let ms = Duration::from_millis;
        let mut p = Pace::new(1000);
        assert!(!p.ahead(ms(0), 0, 100));
        assert!(p.ahead(ms(100), 500, 100), "500 bytes need 500 ms");
        assert!(p.ahead(ms(499), 500, 100));
        assert!(!p.ahead(ms(500), 500, 100));
        // Ten idle seconds do not pay for ten seconds of full speed.
        assert!(!p.ahead(ms(10_500), 500, 100));
        assert!(p.ahead(ms(10_501), 1500, 100));
        assert!(!p.ahead(ms(11_400), 1500, 100));
        // At a quarter of the rate the same bytes take four times as long.
        assert!(p.ahead(ms(12_000), 2500, 25));
        assert!(!p.ahead(ms(15_500), 2500, 25));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn background_work_reads_at_its_rate_and_the_wait_is_not_counted() {
        const MB: u64 = 1024 * 1024;
        let dir = tempfile::tempdir().expect("dir");
        let film = dir.path().join("film");
        let f = std::fs::File::create(&film).expect("file");
        f.set_len(1024 * MB).expect("size");
        let run = |mut p: Pauser| {
            // Small pieces, so it takes a moment (`cat` hands a file over without reading it).
            let mut from = std::ffi::OsString::from("if=");
            from.push(&film);
            let mut dd = Command::new("dd");
            let mut c = spawn_group(dd.arg(from).arg("bs=1k")).expect("spawn");
            let start = Instant::now();
            while c.try_wait().expect("wait").is_none() {
                assert!(!p.poll(&c, false), "held is not paused");
                assert!(start.elapsed() < Duration::from_secs(20), "it never ended");
                std::thread::sleep(Duration::from_millis(1));
            }
            (start.elapsed(), p.paused_for())
        };
        let (took, held) = run(Pauser::with_rate(128 * MB));
        // Eight seconds at the rate; the last piece before the end is never waited for. On a busy machine this
        // thread wakes late and the piece grows: small blocks and a low rate leave room for that.
        assert!(took >= Duration::from_secs(2), "too fast: {took:?}");
        assert!(held >= Duration::from_secs(1), "held only {held:?}");
        let (_, held) = run(Pauser::default());
        assert_eq!(held, Duration::ZERO, "work somebody waits for is not held");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pause_while_the_child_is_held_keeps_it_stopped_until_the_pause_ends() {
        // It never ends by itself: a failed assertion must not leave it running for ever.
        struct Ends(Child);
        impl Drop for Ends {
            fn drop(&mut self) {
                kill_group(&mut self.0);
            }
        }
        let mut c = Ends(spawn_group(Command::new("cat").arg("/dev/zero")).expect("spawn"));
        let mut p = Pauser::with_rate(1);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!p.poll(&c.0, false));
        assert!(p.held.is_some(), "far ahead of one byte per second");
        assert!(p.poll(&c.0, true));
        assert!(p.held.is_none());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(state_of(c.0.id()), 'T');
        p.pace = None;
        assert!(!p.poll(&c.0, false));
        std::thread::sleep(Duration::from_millis(100));
        assert_ne!(state_of(c.0.id()), 'T');
        assert!(kill_group(&mut c.0));
    }

    /// A process that reads from a dead share does not even react to SIGKILL. Whoever ends it holds
    /// the lock of its session, so it must not wait for the share. (A child nobody killed stands in.)
    #[test]
    fn a_child_that_does_not_die_is_not_waited_for() {
        let mut c = spawn_group(Command::new("sleep").arg("15")).expect("spawn");
        let t = Instant::now();
        assert!(!reap(&mut c, Duration::from_millis(200)));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        // It is collected all the same as soon as it goes.
        let pid = c.id();
        kill_pid_group(pid);
        for _ in 0..250 {
            if !pid_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the dead child was never collected");
    }
}
