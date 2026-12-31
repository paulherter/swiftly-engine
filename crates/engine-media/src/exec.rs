//! Runs one helper binary without a shell: typed argument vector, no stdin, output capped,
//! wall-clock timeout, killed on overrun (SECURITY.md 2.6).

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use engine_domain::ProbeError;

/// Runs `cmd` and returns its stdout. Over `timeout` or over `max_out` bytes the process is
/// killed and the result is `OverBudget`; a non-zero exit is `Corrupt`; a spawn failure `Io`.
pub(crate) fn run_capped(
    cmd: &mut Command,
    timeout: Duration,
    max_out: usize,
) -> Result<Vec<u8>, ProbeError> {
    if LEFT.crowded() {
        return Err(ProbeError::Io);
    }
    // Only `PATH` and the VA-API variables reach the tool, never the server's secrets.
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k == "PATH" || k.starts_with("LIBVA_") {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|_| ProbeError::Io)?;
    let Some(mut stdout) = child.stdout.take() else {
        kill(child);
        return Err(ProbeError::Io);
    };
    let cap = max_out as u64;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(cap + 1).read_to_end(&mut buf);
        buf
    });
    let started = Instant::now();
    let mut reader = Some(reader);
    let mut collected: Option<Vec<u8>> = None;
    let mut status = None;
    loop {
        if collected.is_none() && reader.as_ref().is_some_and(|r| r.is_finished()) {
            collected = reader.take().and_then(|r| r.join().ok());
            if collected.as_ref().is_none_or(|b| b.len() as u64 > cap) {
                kill(child);
                return Err(ProbeError::OverBudget);
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(s) => status = s,
                Err(_) => {
                    kill(child);
                    return Err(ProbeError::Io);
                }
            }
        }
        // The output may stay open longer than the tool: a helper it started still holds it.
        if let (Some(status), Some(_)) = (status, &collected) {
            if !status.success() {
                return Err(ProbeError::Corrupt);
            }
            return collected.ok_or(ProbeError::Io);
        }
        if started.elapsed() > timeout {
            kill(child);
            return Err(ProbeError::OverBudget);
        }
        thread::sleep(Duration::from_millis(4));
    }
}

/// How long the caller waits for the end of a process it killed.
const LAST_WAIT: Duration = Duration::from_secs(1);
/// More than this many are never left over at once.
const MOST_LEFT: usize = 32;
static LEFT: Left<Child> = Left::new();
/// How often the ones left over are looked at.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// Kills the whole process group (the child leads its own group, see `process_group(0)`), so
/// a helper the binary started dies with it, then reaps the child. No `unsafe`: rustix.
fn kill(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    LEFT.reap(child, LAST_WAIT);
}

/// A process that was killed.
trait Ended: Send + 'static {
    /// It is gone and reaped, or nobody can say any more.
    fn ended(&mut self) -> bool;
}

impl Ended for Child {
    fn ended(&mut self) -> bool {
        !matches!(self.try_wait(), Ok(None))
    }
}

/// Killed processes that do not end: one that reads from a drive that hangs sits in the kernel
/// until the drive answers, whatever signal it got. Nobody waits for them; one thread reaps each
/// once it is gone and ends with the last.
struct Left<P>(Mutex<Waiting<P>>);

struct Waiting<P> {
    all: Vec<P>,
    watched: bool,
}

impl<P: Ended> Left<P> {
    const fn new() -> Self {
        Left(Mutex::new(Waiting {
            all: Vec::new(),
            watched: false,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, Waiting<P>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn crowded(&self) -> bool {
        self.lock().all.len() >= MOST_LEFT
    }

    /// Returns after `within` at the latest.
    fn reap(&'static self, mut p: P, within: Duration) {
        let started = Instant::now();
        while !p.ended() {
            if started.elapsed() >= within {
                self.keep(p);
                return;
            }
            thread::sleep(Duration::from_millis(4));
        }
    }

    fn keep(&'static self, p: P) {
        let mut w = self.lock();
        w.all.push(p);
        if w.watched {
            return;
        }
        // Without a thread the next one that is left over tries again.
        w.watched = thread::Builder::new()
            .name("reap-tools".into())
            .spawn(move || self.watch())
            .is_ok();
    }

    fn watch(&self) {
        loop {
            thread::sleep(LOOK_AGAIN);
            let mut w = self.lock();
            w.all.retain_mut(|p| !p.ended());
            if w.all.is_empty() {
                w.watched = false;
                return;
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    /// Stands for a process that sits in the kernel: no signal ends it.
    struct Stuck(Arc<AtomicBool>);
    impl Ended for Stuck {
        fn ended(&mut self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn a_process_that_cannot_be_killed_is_not_waited_for_and_reaped_later() {
        static LEFT: Left<Stuck> = Left::new();
        let (one, two) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let at = Instant::now();
        LEFT.reap(Stuck(Arc::clone(&one)), Duration::from_millis(50));
        LEFT.reap(Stuck(Arc::clone(&two)), Duration::from_millis(50));
        assert!(at.elapsed() < Duration::from_secs(5), "{:?}", at.elapsed());
        assert_eq!(LEFT.lock().all.len(), 2);
        let until = |n: usize| {
            let end = Instant::now() + Duration::from_secs(10);
            while LEFT.lock().all.len() > n {
                assert!(Instant::now() < end, "never reaped");
                thread::sleep(Duration::from_millis(10));
            }
        };
        one.store(true, Ordering::SeqCst);
        until(1);
        two.store(true, Ordering::SeqCst);
        until(0);
        // The thread ended with the last one; the next gets a new one.
        let three = Arc::new(AtomicBool::new(false));
        LEFT.reap(Stuck(Arc::clone(&three)), Duration::ZERO);
        three.store(true, Ordering::SeqCst);
        until(0);
    }

    #[test]
    fn a_dead_drive_never_collects_tools_without_end() {
        static LEFT: Left<Stuck> = Left::new();
        let over = Arc::new(AtomicBool::new(false));
        for _ in 0..MOST_LEFT {
            assert!(!LEFT.crowded());
            LEFT.reap(Stuck(Arc::clone(&over)), Duration::ZERO);
        }
        assert!(LEFT.crowded());
        over.store(true, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(10);
        while LEFT.crowded() {
            assert!(
                Instant::now() < end,
                "tools start again once the drive is back"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_helper_that_keeps_the_output_open_does_not_hold_the_caller() {
        let at = Instant::now();
        let r = run_capped(
            &mut sh("sleep 30 & exit 0"),
            Duration::from_millis(500),
            100,
        );
        assert_eq!(r, Err(ProbeError::OverBudget));
        assert!(at.elapsed() < Duration::from_secs(10), "{:?}", at.elapsed());
    }

    #[test]
    fn output_errors_and_limits_are_told_apart() {
        let run = |script: &str| run_capped(&mut sh(script), Duration::from_secs(20), 5);
        assert_eq!(run("printf hello"), Ok(b"hello".to_vec()));
        assert_eq!(run("printf hello; exit 3"), Err(ProbeError::Corrupt));
        assert_eq!(run("printf toolong; sleep 30"), Err(ProbeError::OverBudget));
    }
}
