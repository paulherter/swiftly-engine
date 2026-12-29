//! Runs one helper binary without a shell: typed argument vector, no stdin, output capped,
//! wall-clock timeout, killed on overrun (SECURITY.md 2.6).

use std::io::Read;
use std::process::{Command, Stdio};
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
        let _ = child.kill();
        let _ = child.wait();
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
    let status = loop {
        if collected.is_none() && reader.as_ref().is_some_and(|r| r.is_finished()) {
            collected = reader.take().and_then(|r| r.join().ok());
            if collected.as_ref().is_some_and(|b| b.len() as u64 > cap) {
                kill(&mut child);
                return Err(ProbeError::OverBudget);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                kill(&mut child);
                return Err(ProbeError::Io);
            }
        }
        if started.elapsed() > timeout {
            kill(&mut child);
            return Err(ProbeError::OverBudget);
        }
        thread::sleep(Duration::from_millis(4));
    };
    let out = match collected {
        Some(b) => b,
        None => reader.and_then(|r| r.join().ok()).ok_or(ProbeError::Io)?,
    };
    if out.len() as u64 > cap {
        return Err(ProbeError::OverBudget);
    }
    if !status.success() {
        return Err(ProbeError::Corrupt);
    }
    Ok(out)
}

/// Kills the whole process group (the child leads its own group, see `process_group(0)`), so
/// a helper the binary started dies with it, then reaps the child. No `unsafe`: rustix.
fn kill(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}
