//! OPS-1 / G15: a panic does not take the server down, the CLI tools, the support bundle's
//! log ring and `docker stop` (SIGTERM) shutdown.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::get;
use engine_db::{DbOptions, Store};
use engine_domain::{DeviceRepo, NewUser, Policy, UserRepo};
use engine_server::config::Config;
use engine_server::serve::{self, Limits};
use engine_server::{cli, isolate};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn get_status(port: u16, path: &str) -> String {
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    c.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), c.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned()
}

async fn boom() -> &'static str {
    panic!("handler bug")
}

#[tokio::test]
async fn a_panicking_request_answers_500_and_the_server_keeps_serving() {
    isolate::install_panic_hook();
    let app = Router::new()
        .route("/boom", get(boom))
        .route("/ok", get(|| async { "fine" }));
    let listener = serve::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve::serve(listener, app, Limits::default(), async {
        let _ = rx.await;
    }));
    assert!(get_status(port, "/ok").await.contains("200"));
    for _ in 0..5 {
        assert!(get_status(port, "/boom").await.contains("500"));
        assert!(
            get_status(port, "/ok").await.contains("200"),
            "server died after a panic"
        );
    }
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(12), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_panicking_background_pass_does_not_stop_the_loop() {
    let mut passes = 0;
    let mut panics = 0;
    for i in 0..4 {
        match isolate::supervised("test", move || {
            assert!(i != 1 && i != 2, "pass {i} fails");
            i
        })
        .await
        {
            Some(_) => passes += 1,
            None => panics += 1,
        }
    }
    assert_eq!((passes, panics), (2, 2));
}

fn config(dir: &std::path::Path) -> Config {
    Config {
        config_dir: dir.join("config"),
        cache_dir: dir.join("cache"),
        media_dir: dir.join("media"),
        ..Config::default()
    }
}

fn seeded(cfg: &Config) -> (Store, engine_domain::Id) {
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    let store = Store::open(
        &cfg.db_path(),
        DbOptions {
            backup_dir: Some(cfg.backup_dir()),
            ..DbOptions::default()
        },
    )
    .unwrap();
    let u = UserRepo::create(
        &store,
        NewUser {
            name: "alex".into(),
            password_hash: Some(engine_auth::hash_password("old password 1").unwrap()),
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    (store, u.id)
}

#[test]
fn backup_cli_copies_the_live_database_and_never_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (store, _) = seeded(&cfg); // still open = "online"
    let out = tmp.path().join("out.db");
    let msg = cli::backup(&cfg, &out).unwrap();
    assert!(msg.contains("integrity check ok"), "{msg}");
    assert!(engine_db::check_file(&out, true).unwrap());
    let c = rusqlite::Connection::open(&out).unwrap();
    let n: i64 = c
        .query_row("SELECT count(*) FROM user WHERE name='alex'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 1);
    assert!(cli::backup(&cfg, &out).unwrap_err().contains("exists"));
    store.db().close();
    let empty = tempfile::tempdir().unwrap();
    assert!(
        cli::backup(&config(empty.path()), &empty.path().join("x.db"))
            .unwrap_err()
            .contains("no database")
    );
}

#[test]
fn reset_password_cli_sets_a_new_password_and_signs_the_user_out() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (store, uid) = seeded(&cfg);
    UserRepo::set_locked_until(&store, uid, Some(i64::MAX)).unwrap();
    let other = engine_domain::Id::from_bytes([9; 16]);
    engine_domain::SettingRepo::set(
        &store,
        "subsonic.app_passwords",
        serde_json::json!([{"user": uid.to_string()}, {"user": other.to_string()}]),
        1,
    )
    .unwrap();
    store.db().close(); // the server is stopped

    let new = cli::reset_password(&cfg, "alex", None).unwrap();
    assert_eq!(new.len(), 20);
    let stdin_pw =
        cli::read_password(&mut std::io::Cursor::new(b"typed in password\n".to_vec())).unwrap();
    assert_eq!(stdin_pw, "typed in password");
    assert!(cli::read_password(&mut std::io::Cursor::new(b"\n".to_vec())).is_err());

    let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
    let u = UserRepo::by_name(&store, "alex").unwrap().unwrap();
    assert!(engine_auth::verify_password(
        u.password_hash.as_deref().unwrap(),
        &new
    ));
    assert!(!engine_auth::verify_password(
        u.password_hash.as_deref().unwrap(),
        "old password 1"
    ));
    assert!(u.locked_until.is_none());
    assert!(DeviceRepo::list_seen_since(&store, 0).unwrap().is_empty());
    assert_eq!(
        engine_domain::SettingRepo::get(&store, "subsonic.app_passwords").unwrap(),
        Some(serde_json::json!([{"user": other.to_string()}])),
        "the app passwords of this person are gone, nobody else's"
    );
    store.db().close();

    assert_eq!(
        cli::reset_password(&cfg, "alex", Some("typed in password".into())).unwrap(),
        "typed in password"
    );
    assert!(
        cli::reset_password(&cfg, "nobody", None)
            .unwrap_err()
            .contains("no user called")
    );
    assert!(cli::reset_password(&cfg, "alex", Some("short".into())).is_err());
    // Two generated passwords differ.
    assert_ne!(
        cli::random_password().unwrap(),
        cli::random_password().unwrap()
    );
}

#[test]
fn add_user_cli_creates_a_person_and_refuses_existing_names() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = config(tmp.path());
    let (store, _) = seeded(&cfg);
    store.db().close(); // the server is stopped

    cli::add_user(&cfg, "firstadmin", "a long test password", true).unwrap();
    cli::add_user(&cfg, "plain", "another test password", false).unwrap();
    // the same name again, also in another letter case, is refused and changes nothing
    assert!(
        cli::add_user(&cfg, "FirstAdmin", "a long test password", false)
            .unwrap_err()
            .contains("already")
    );
    assert!(
        cli::add_user(&cfg, "alex", "a long test password", false)
            .unwrap_err()
            .contains("already")
    );
    assert!(cli::add_user(&cfg, "short", "tiny", false).is_err());
    assert!(cli::add_user(&cfg, "  ", "a long test password", false).is_err());

    let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
    let a = UserRepo::by_name(&store, "firstadmin").unwrap().unwrap();
    assert!(a.policy.is_administrator);
    assert!(engine_auth::verify_password(
        a.password_hash.as_deref().unwrap(),
        "a long test password"
    ));
    let p = UserRepo::by_name(&store, "plain").unwrap().unwrap();
    assert!(!p.policy.is_administrator);
    assert!(UserRepo::by_name(&store, "short").unwrap().is_none());
    store.db().close();
    let empty = tempfile::tempdir().unwrap();
    assert!(
        cli::add_user(&config(empty.path()), "x", "a long test password", false)
            .unwrap_err()
            .contains("no database")
    );
}

#[test]
fn the_log_ring_feeds_the_bundle_and_masks_secrets() {
    use engine_api_swiftly::logring;
    logring::push("GET /Items?api_key=SECRETKEY123 200");
    logring::push("plain line");
    let all = logring::last(logring::KEEP).join("\n");
    assert!(all.contains("plain line") && !all.contains("SECRETKEY123"));
}

#[cfg(unix)]
#[test]
fn sigterm_stops_the_real_binary_within_ten_seconds_with_a_clean_database() {
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    std::fs::create_dir_all(tmp.path().join("media")).unwrap();
    let said = tmp.path().join("stdout");
    let mut child = Command::new(env!("CARGO_BIN_EXE_swiftly-engine"))
        .env_remove("RUST_LOG")
        .env("SWIFTLY_CONFIG_DIR", tmp.path().join("config"))
        .env("SWIFTLY_CACHE_DIR", tmp.path().join("cache"))
        .env("SWIFTLY_MEDIA_DIR", tmp.path().join("media"))
        .env("SWIFTLY_PORT", port.to_string())
        .env("SWIFTLY_DISCOVERY", "false")
        // What a log window shows: without any setting the version, the address and that it is ready.
        .stdout(std::fs::File::create(&said).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Wait for /health = 200 (readiness), never longer than 60 s.
    let started = Instant::now();
    let ready = loop {
        if let Ok(Some(_)) = child.try_wait() {
            break false;
        }
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            use std::io::{Read, Write};
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = s.write_all(b"GET /health HTTP/1.0\r\n\r\n");
            let mut b = [0u8; 16];
            let n = s.read(&mut b).unwrap_or(0);
            if b[..n].starts_with(b"HTTP/1.1 200") || b[..n].starts_with(b"HTTP/1.0 200") {
                break true;
            }
        }
        if started.elapsed() > Duration::from_secs(60) {
            break false;
        }
        // Short: the stop then comes while the background work is still starting.
        std::thread::sleep(Duration::from_millis(5));
    };
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the server did not become ready");
    }
    let pid = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let t = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no exit within 10 s of SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "exit status {status:?}");
    let said = std::fs::read_to_string(&said).unwrap();
    let ready = said
        .lines()
        .find(|l| l.contains("is ready"))
        .unwrap_or_default();
    assert!(
        ready.contains(engine_server::VERSION) && ready.contains(&format!(":{port}")),
        "no line with version and address on stdout:\n{said}"
    );
    assert!(
        !said.contains('\u{1b}'),
        "no colour codes in a file:\n{said}"
    );
    let db = tmp.path().join("config/engine.db");
    assert!(db.is_file());
    // Look BEFORE the integrity check opens the file again: a clean stop leaves neither
    // `-wal` nor `-shm` behind (G15 "no WAL left").
    for suffix in ["-wal", "-shm"] {
        let f = tmp.path().join(format!("config/engine.db{suffix}"));
        assert!(!f.exists(), "{} left behind after SIGTERM", f.display());
    }
    assert!(
        engine_db::check_file(&db, true).unwrap(),
        "database damaged"
    );
    println!("SIGTERM to exit: {:?}", t.elapsed());
}

#[test]
fn the_support_config_has_no_secrets_or_names() {
    let cfg = Config {
        admin_user: Some("alexname".into()),
        admin_password: Some("hunter2-secret".into()),
        admin_password_file: Some("/run/secrets/adminpw".into()),
        ..Config::default()
    };
    let v = engine_server::support_config(&cfg);
    let text = v.to_string();
    for bad in ["hunter2", "alexname", "adminpw", "password"] {
        assert!(!text.contains(bad), "{bad} leaked: {text}");
    }
    assert_eq!(v["port"], 8096);
}
