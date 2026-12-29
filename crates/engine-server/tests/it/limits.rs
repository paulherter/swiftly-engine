//! DoS and first-run rules over a real socket (SECURITY.md 2.17, 2.19): SEC-62, 67, 68, 93, 94.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use engine_server::serve::{self, Limits};
use engine_server::{App, Config, boot, default_scanner};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Srv {
    port: u16,
    app: App,
    _tmp: tempfile::TempDir,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

async fn start(limits: Limits) -> Srv {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        ..Config::default()
    };
    let app = boot(&cfg, default_scanner());
    let listener = serve::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let router = app.router.clone();
    tokio::spawn(serve::serve(listener, router, limits, async {
        let _ = rx.await;
    }));
    Srv {
        port,
        app,
        _tmp: tmp,
        stop: Some(tx),
    }
}

impl Drop for Srv {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

async fn raw(port: u16, request: Vec<u8>) -> String {
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut rd, mut wr) = c.split();
    let write = async {
        let _ = wr.write_all(&request).await;
        let _ = wr.flush().await;
    };
    let read = async {
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(10), rd.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).into_owned()
    };
    tokio::pin!(write);
    tokio::pin!(read);
    // The server may answer before it has read the whole body: read while writing.
    tokio::select! {
        r = &mut read => r,
        () = &mut write => read.await,
    }
}

fn status(resp: &str) -> &str {
    resp.lines().next().unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn sec62_twenty_parallel_setups_create_one_admin() {
    let s = start(Limits::default()).await;
    let token = s.app.setup_token.clone().unwrap();
    let body = r#"{"username":"alice","password":"long enough pw"}"#;
    let req = format!(
        "POST /swiftly/v1/setup HTTP/1.0\r\ncontent-type: application/json\r\nx-swiftly-setup-token: {token}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (port, req) = (s.port, req.clone().into_bytes());
        set.spawn(async move { raw(port, req).await });
    }
    let mut created = 0;
    while let Some(r) = set.join_next().await {
        let r = r.unwrap();
        if status(&r).contains(" 201 ") {
            created += 1;
        } else {
            assert!(status(&r).contains(" 404 "), "{}", status(&r));
        }
    }
    assert_eq!(created, 1);
    let core = s.app.core.clone().unwrap();
    assert!(!core.setup_required().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn right_logins_are_not_throttled_but_wrong_ones_still_are() {
    // A household signs five devices in at once (and more than ten times a minute in all).
    let s = start(Limits::default()).await;
    let token = s.app.setup_token.clone().unwrap();
    let body = r#"{"username":"alice","password":"long enough pw"}"#;
    let req = format!(
        "POST /swiftly/v1/setup HTTP/1.0\r\ncontent-type: application/json\r\nx-swiftly-setup-token: {token}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    assert!(status(&raw(s.port, req.into_bytes()).await).contains(" 201 "));
    let login = |pw: &str, n: usize| {
        let body = format!(r#"{{"Username":"alice","Pw":"{pw}"}}"#);
        format!(
            "POST /Users/AuthenticateByName HTTP/1.0\r\ncontent-type: application/json\r\nx-emby-authorization: MediaBrowser Client=\"T\", Device=\"D\", DeviceId=\"d{n}\", Version=\"1\"\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    };
    for round in 0..3 {
        let mut set = tokio::task::JoinSet::new();
        for i in 0..5 {
            let (port, req) = (s.port, login("long enough pw", round * 5 + i));
            set.spawn(async move { raw(port, req).await });
        }
        while let Some(r) = set.join_next().await {
            let r = r.unwrap();
            assert!(status(&r).contains(" 200 "), "{}", status(&r));
        }
    }
    let mut busy = false;
    for i in 0..15 {
        let r = raw(s.port, login("wrong password", 100 + i)).await;
        busy |= status(&r).contains(" 429 ");
    }
    assert!(busy, "guessing must still hit the limit");
}

#[tokio::test(flavor = "multi_thread")]
async fn sec67_three_mb_body_is_413_on_both_apis() {
    let s = start(Limits::default()).await;
    for path in ["/swiftly/v1/auth/login", "/Users/AuthenticateByName"] {
        let n = 3 * 1024 * 1024;
        let mut req = format!(
            "POST {path} HTTP/1.0\r\ncontent-type: application/json\r\ncontent-length: {n}\r\n\r\n"
        )
        .into_bytes();
        req.extend(std::iter::repeat_n(b'a', n));
        let r = raw(s.port, req).await;
        assert!(status(&r).contains(" 413 "), "{path}: {}", status(&r));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sec68_slowloris_is_closed_after_the_header_timeout() {
    let limits = Limits {
        header_timeout: Duration::from_secs(2),
        ..Limits::default()
    };
    let s = start(limits).await;
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
    c.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    let t = Instant::now();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(8), c.read_to_end(&mut buf)).await;
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "still open after {:?}",
        t.elapsed()
    );
    assert_eq!(Limits::default().header_timeout, Duration::from_secs(10));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_keep_alive_connection_outlives_the_header_timeout() {
    // Clients report progress every 10 s on one connection: the header timeout is for the
    // first request only, the idle wait follows `idle_timeout`.
    let limits = Limits {
        header_timeout: Duration::from_secs(1),
        idle_timeout: Duration::from_secs(30),
        ..Limits::default()
    };
    let s = start(limits).await;
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
    let req = b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n";
    let mut buf = [0u8; 4096];
    c.write_all(req).await.unwrap();
    let n = c.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
    tokio::time::sleep(Duration::from_millis(2500)).await;
    c.write_all(req).await.unwrap();
    let n = c.read(&mut buf).await.unwrap();
    assert!(
        String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"),
        "second request on the idle connection failed"
    );
    assert_eq!(Limits::default().idle_timeout, Duration::from_secs(130));
}

#[tokio::test(flavor = "multi_thread")]
async fn sec93_too_many_or_too_large_headers_are_431() {
    let s = start(Limits::default()).await;
    let mut many = String::from("GET /health HTTP/1.0\r\n");
    for i in 0..101 {
        many.push_str(&format!("x-h{i}: v\r\n"));
    }
    many.push_str("\r\n");
    let r = raw(s.port, many.into_bytes()).await;
    assert!(status(&r).contains(" 431 "), "{}", status(&r));
    let big = format!(
        "GET /health HTTP/1.0\r\nx-big: {}\r\n\r\n",
        "a".repeat(17 * 1024)
    );
    let r = raw(s.port, big.into_bytes()).await;
    assert!(status(&r).contains(" 431 "), "{}", status(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn sec94_connection_over_the_limit_gets_503_with_retry_after() {
    let limits = Limits {
        max_connections: 4,
        max_per_ip: 64,
        ..Limits::default()
    };
    let s = start(limits).await;
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(TcpStream::connect(("127.0.0.1", s.port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = Instant::now();
    let r = raw(s.port, b"GET /health HTTP/1.0\r\n\r\n".to_vec()).await;
    assert!(status(&r).contains(" 503 "), "{}", status(&r));
    assert!(r.to_ascii_lowercase().contains("retry-after: 1"), "{r}");
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(held);
}

#[tokio::test(flavor = "multi_thread")]
async fn sec94_one_ip_may_hold_only_64_connections() {
    let limits = Limits {
        max_connections: 1024,
        max_per_ip: 3,
        ..Limits::default()
    };
    let s = start(limits).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(TcpStream::connect(("127.0.0.1", s.port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = raw(s.port, b"GET /health HTTP/1.0\r\n\r\n".to_vec()).await;
    assert!(r.is_empty(), "served over the per-IP limit: {}", status(&r));
    assert_eq!(Limits::default().max_per_ip, 64);
    drop(held);
}

#[tokio::test(flavor = "multi_thread")]
async fn headers_nosniff_referrer_permissions_on_every_kind_of_route() {
    let s = start(Limits::default()).await;
    let missing = "00000000000000000000000000000001";
    for path in [
        "/".to_owned(),
        "/web/".to_owned(),
        "/System/Info/Public".to_owned(),
        format!("/Items/{missing}/Images/Primary"),
        "/swiftly/v1/nope".to_owned(),
    ] {
        let r = raw(
            s.port,
            format!("GET {path} HTTP/1.0\r\nhost: x\r\n\r\n").into_bytes(),
        )
        .await
        .to_ascii_lowercase();
        let head = r.split("\r\n\r\n").next().unwrap_or("");
        for want in [
            "x-content-type-options: nosniff",
            "referrer-policy: no-referrer",
            "permissions-policy: ",
        ] {
            assert!(head.contains(want), "{path} lacks {want}: {head}");
        }
    }
}
