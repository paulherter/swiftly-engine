//! The real launcher process around a shell script that plays the image's engine: signals, exit
//! codes and one-off commands (the update logic itself: `engine-update/tests/launcher.rs`).
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn launcher(dir: &Path, body: &str) -> Command {
    use std::os::unix::fs::PermissionsExt;
    let engine = dir.join("engine");
    let log = dir.join("log");
    std::fs::write(
        &engine,
        format!("#!/bin/sh\necho \"run $*\" >> {}\n{body}\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_swiftly-launcher"));
    c.env_remove("PUID")
        .env_remove("PGID")
        .env("SWIFTLY_CONFIG_DIR", dir.join("config"))
        .env("SWIFTLY_CACHE_DIR", dir.join("cache"))
        .env("SWIFTLY_IMAGE_BINARY", &engine)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

fn log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("log")).unwrap_or_default()
}

#[test]
fn a_stop_reaches_the_engine_and_its_exit_code_comes_back() {
    for (sig, code) in [("TERM", 0), ("INT", 5)] {
        let tmp = tempfile::tempdir().unwrap();
        let body = format!(
            "trap 'echo {sig} >> {log}; exit {code}' {sig}\necho armed >> {log}\nwhile :; do sleep 0.05; done",
            log = tmp.path().join("log").display()
        );
        let mut child = launcher(tmp.path(), &body).spawn().unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while !log(tmp.path()).contains("armed") {
            assert!(Instant::now() < until, "the engine did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = rustix::process::Pid::from_child(&child);
        let s = if sig == "TERM" {
            rustix::process::Signal::TERM
        } else {
            rustix::process::Signal::INT
        };
        rustix::process::kill_process(pid, s).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(code));
        assert_eq!(log(tmp.path()), format!("run serve\narmed\n{sig}\n"));
    }
}

#[test]
fn exit_codes_and_crashes_pass_through() {
    let tmp = tempfile::tempdir().unwrap();
    let code = |body: &str| launcher(tmp.path(), body).status().unwrap().code();
    assert_eq!(code("exit 3"), Some(3));
    // Killed by a signal: the shell convention, as Docker shows it.
    assert_eq!(code("kill -9 $$"), Some(137));
}

#[test]
fn one_off_commands_keep_their_arguments_and_the_name_may_be_repeated() {
    let tmp = tempfile::tempdir().unwrap();
    for args in [
        &["admin", "reset-password", "a b"][..],
        &["swiftly-engine", "admin", "reset-password", "a b"],
        &["healthcheck"],
    ] {
        let st = launcher(tmp.path(), "exit 4").args(args).status().unwrap();
        assert_eq!(st.code(), Some(4));
    }
    assert_eq!(
        log(tmp.path()),
        "run admin reset-password a b\nrun admin reset-password a b\nrun healthcheck\n"
    );
    // Nothing was set up or changed for them.
    assert!(!tmp.path().join("config").exists());
}

/// The real engine on a database it can not use (a failed migration ends in the same place).
fn real_engine(first: bool) -> (tempfile::TempDir, std::process::Child, u16) {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let db = rusqlite::Connection::open(config.join("engine.db")).unwrap();
    db.pragma_update(None, "user_version", 9999).unwrap();
    drop(db);
    let port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let mut c = Command::new(env!("CARGO_BIN_EXE_swiftly-engine"));
    c.env_remove("PUID")
        .env_remove("PGID")
        .env("SWIFTLY_CONFIG_DIR", &config)
        .env("SWIFTLY_CACHE_DIR", tmp.path().join("cache"))
        .env("SWIFTLY_MEDIA_DIR", tmp.path())
        .env("SWIFTLY_PORT", port.to_string())
        .env("SWIFTLY_DISCOVERY", "false")
        .env("SWIFTLY_READY_FILE", tmp.path().join("ready"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if first {
        c.env("SWIFTLY_FIRST_START", engine_server::VERSION);
    }
    let child = c.spawn().unwrap();
    (tmp, child, port)
}

#[test]
fn a_new_version_that_can_not_use_the_database_ends_and_is_never_ready() {
    let (tmp, mut child, _) = real_engine(true);
    let until = Instant::now() + Duration::from_secs(30);
    let code = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st.code();
        }
        if Instant::now() > until || tmp.path().join("ready").exists() {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(code, Some(1));
    assert!(!tmp.path().join("ready").exists());
}

/// Outside an update it stays and says at `/health` what is wrong, but it is not ready.
#[test]
fn a_broken_server_answers_but_is_not_ready() {
    use std::io::{Read, Write};
    let (tmp, mut child, port) = real_engine(false);
    let until = Instant::now() + Duration::from_secs(30);
    let mut answer = String::new();
    while Instant::now() < until && !answer.contains("database_open_failed") {
        answer.clear();
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            let _ = s.write_all(b"GET /health HTTP/1.0\r\n\r\n");
            let _ = s.read_to_string(&mut answer);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    let ready = tmp.path().join("ready").exists();
    let _ = child.kill();
    let _ = child.wait();
    assert!(answer.contains("database_open_failed"), "{answer}");
    assert!(!ready);
}
