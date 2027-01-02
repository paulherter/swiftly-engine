//! DoS and first-run rules over a real socket (SECURITY.md 2.17, 2.19): SEC-62, 67, 68, 93, 94.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use engine_server::admit::{Caller, Door, Plain};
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
    start_with(limits, false).await
}

/// `real`: with the rules of the running server; this machine is a trusted proxy then.
async fn start_with(limits: Limits, real: bool) -> Srv {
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
    let door: Arc<dyn Door> = if real {
        Arc::new(OnceLock::from(app.core.clone().unwrap()))
    } else {
        Arc::new(Plain)
    };
    tokio::spawn(serve::serve_at(listener, router, limits, door, async {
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

async fn make_admin(s: &Srv) {
    let token = s.app.setup_token.clone().unwrap();
    let body = r#"{"username":"alice","password":"long enough pw"}"#;
    let req = format!(
        "POST /swiftly/v1/setup HTTP/1.0\r\ncontent-type: application/json\r\nx-swiftly-setup-token: {token}\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    assert!(status(&raw(s.port, req.into_bytes()).await).contains(" 201 "));
}

fn sign_in(from: &str, device: &str, pw: &str) -> Vec<u8> {
    let body = format!(r#"{{"Username":"alice","Pw":"{pw}"}}"#);
    format!(
        "POST /Users/AuthenticateByName HTTP/1.0\r\ncontent-type: application/json\r\nx-forwarded-for: {from}\r\nx-emby-authorization: MediaBrowser Client=\"T\", Device=\"D\", DeviceId=\"{device}\", Version=\"1\"\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn json_of(resp: &str) -> serde_json::Value {
    serde_json::from_str(resp.split("\r\n\r\n").nth(1).unwrap_or("")).unwrap_or_default()
}

async fn token(s: &Srv, from: &str) -> String {
    let r = raw(s.port, sign_in(from, "phone", "long enough pw")).await;
    json_of(&r)["AccessToken"].as_str().expect(&r).to_owned()
}

/// A sign-in that never sends its body.
async fn hanging(port: u16, from: &str) -> TcpStream {
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let head = format!(
        "POST /Users/AuthenticateByName HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\nx-forwarded-for: {from}\r\ncontent-length: 60\r\n\r\n{{"
    );
    c.write_all(head.as_bytes()).await.unwrap();
    c
}

fn asks(path: &str, from: &str, token: Option<&str>) -> Vec<u8> {
    let token = token.map_or_else(String::new, |t| format!("x-emby-token: {t}\r\n"));
    format!("GET {path} HTTP/1.0\r\nx-forwarded-for: {from}\r\n{token}\r\n").into_bytes()
}

/// Behind a proxy everybody comes from one peer: what one visitor leaves unfinished is counted for that
/// visitor only, ends early, and people who are signed in find room all the same.
#[tokio::test(flavor = "multi_thread")]
async fn visitors_behind_a_proxy_do_not_take_each_others_room() {
    let limits = Limits {
        max_per_ip: 4,
        max_guests: 10,
        place_timeout: Duration::from_millis(300),
        body_timeout: Duration::from_secs(4),
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    make_admin(&s).await;
    let t = token(&s, "198.51.100.4").await;
    let begun = Instant::now();
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(hanging(s.port, "203.0.113.9").await);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let get = |path, from, t| raw(s.port, asks(path, from, t));
    let r = get("/System/Info/Public", "198.51.100.7", None).await;
    assert!(status(&r).contains(" 200 "), "another visitor: {r:?}");
    let r = get("/System/Info/Public", "203.0.113.9", None).await;
    assert!(status(&r).contains(" 503 "), "the same one: {r:?}");
    assert!(r.to_ascii_lowercase().contains("retry-after: 1"), "{r}");
    let r = get("/health", "203.0.113.9", None).await;
    assert!(status(&r).contains(" 200 "), "health always: {r:?}");
    let r = get("/Users/Me", "203.0.113.9", Some(&t)).await;
    assert!(
        status(&r).contains(" 200 "),
        "signed in, same address: {r:?}"
    );
    // Many addresses take what there is for everybody, never what is for people who are signed in.
    for n in 0..8 {
        held.push(hanging(s.port, &format!("192.0.2.{n}")).await);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = get("/System/Info/Public", "198.51.100.7", None).await;
    assert!(status(&r).contains(" 503 "), "{r:?}");
    let r = get("/Users/Me", "198.51.100.4", Some(&t)).await;
    assert!(status(&r).contains(" 200 "), "signed in: {r:?}");
    let r = get("/Users/Me", "198.51.100.4", Some("made-up")).await;
    assert!(
        status(&r).contains(" 503 "),
        "a made-up token is none: {r:?}"
    );
    assert!(begun.elapsed() < Duration::from_secs(4), "too slow to tell");
    // The unfinished ones are ended.
    for mut c in held {
        let mut out = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(8), c.read_to_end(&mut out)).await;
        assert!(end.is_ok(), "still open");
    }
    assert!(begun.elapsed() < Duration::from_secs(12));
    let r = get("/System/Info/Public", "203.0.113.9", None).await;
    assert!(status(&r).contains(" 200 "), "{r:?}");
}

/// Who is signed in may take the time a slow line needs.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_upload_of_somebody_signed_in_is_not_cut() {
    let limits = Limits {
        body_timeout: Duration::from_millis(500),
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    make_admin(&s).await;
    let t = token(&s, "198.51.100.4").await;
    let body = r#"{"name":"Slow","itemIds":[]}"#;
    for (auth, want) in [
        (format!("authorization: Bearer {t}\r\n"), " 201 "),
        (String::new(), " 401 "),
    ] {
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
        let head = format!(
            "POST /swiftly/v1/playlists HTTP/1.0\r\ncontent-type: application/json\r\nx-forwarded-for: 198.51.100.4\r\n{auth}content-length: {}\r\n\r\n",
            body.len()
        );
        c.write_all(head.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let _ = c.write_all(body.as_bytes()).await;
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), c.read_to_end(&mut out)).await;
        let out = String::from_utf8_lossy(&out).into_owned();
        assert!(status(&out).contains(want), "{out}");
    }
}

/// A burst of pictures waits for its turn instead of failing.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_requests_at_once_is_served_whole() {
    let limits = Limits {
        max_per_ip: 4,
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        set.spawn(raw(
            s.port,
            asks("/System/Info/Public", "203.0.113.9", None),
        ));
    }
    while let Some(r) = set.join_next().await {
        let r = r.unwrap();
        assert!(status(&r).contains(" 200 "), "{r:?}");
    }
}

/// Wrong secrets count for the visitor the proxy names, and the right one always gets through.
#[tokio::test(flavor = "multi_thread")]
async fn a_right_webhook_passes_whatever_others_tried() {
    let s = start_with(Limits::default(), true).await;
    make_admin(&s).await;
    let t = token(&s, "192.168.1.5").await;
    let r = raw(
        s.port,
        format!(
            "GET /swiftly/v1/admin/hooks HTTP/1.0\r\nx-forwarded-for: 192.168.1.5\r\nauthorization: Bearer {t}\r\n\r\n"
        )
        .into_bytes(),
    )
    .await;
    let v = json_of(&r);
    let url = v["urls"]["radarr"].as_str().expect(&r).to_owned();
    let hook = |url: &str, from: &str| {
        let body = r#"{"eventType":"Test"}"#;
        raw(
            s.port,
            format!(
                "POST {url} HTTP/1.0\r\nx-forwarded-for: {from}\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
        )
    };
    let wrong = format!("/swiftly/v1/hooks/radarr/{}", "0".repeat(64));
    for _ in 0..10 {
        let r = hook(&wrong, "203.0.113.9").await;
        assert!(status(&r).contains(" 401 "), "{r}");
    }
    let r = hook(&wrong, "203.0.113.9").await;
    assert!(status(&r).contains(" 429 "), "{r}");
    let r = hook(&wrong, "198.51.100.7").await;
    assert!(status(&r).contains(" 401 "), "another visitor: {r}");
    for from in ["198.51.100.7", "203.0.113.9"] {
        let r = hook(&url, from).await;
        assert!(status(&r).contains(" 200 "), "the right one, {from}: {r}");
    }
}

/// The place for a large body is taken before it is read: one per person.
#[tokio::test(flavor = "multi_thread")]
async fn one_large_body_per_person() {
    let s = start_with(Limits::default(), true).await;
    make_admin(&s).await;
    let t = token(&s, "192.168.1.5").await;
    let list = r#"{"fileName":"a.txt","text":"Band - One\nBand - Two\n"}"#;
    let preview = || {
        format!(
            "POST /swiftly/v1/playlists/import/preview HTTP/1.0\r\ncontent-type: application/json\r\nauthorization: Bearer {t}\r\ncontent-length: {}\r\n\r\n",
            list.len()
        )
    };
    let whole = || format!("{}{list}", preview()).into_bytes();
    let first = raw(s.port, whole()).await;
    assert!(status(&first).contains(" 200 "), "{first}");
    let mut slow = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
    slow.write_all(preview().as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = raw(s.port, whole()).await;
    assert!(status(&r).contains(" 429 "), "{r}");
    assert!(r.to_ascii_lowercase().contains("retry-after: 2"), "{r}");
    let picture = format!(
        "PUT /swiftly/v1/me/avatar HTTP/1.0\r\nauthorization: Bearer {t}\r\ncontent-length: 1\r\n\r\nx"
    );
    let r = raw(s.port, picture.into_bytes()).await;
    assert!(status(&r).contains(" 429 "), "{r}");
    slow.write_all(list.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut out)).await;
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(status(&out).contains(" 200 "), "{out}");
    let r = raw(s.port, whole()).await;
    assert!(status(&r).contains(" 200 "), "its place is free again: {r}");
}

/// A few addresses never take what is there for everybody, nor what is for the home, the sign-in and who watches
/// the server.
#[tokio::test(flavor = "multi_thread")]
async fn a_few_addresses_leave_room_for_everybody() {
    let small = Limits {
        max_per_ip: 8,
        max_guests: 24,
        place_timeout: Duration::from_millis(300),
        body_timeout: Duration::from_secs(60),
        body_stall: Duration::from_secs(60),
        ..Limits::default()
    };
    // (limits, addresses, requests of each, whether everything for everybody is taken)
    for (limits, addresses, each, full) in [(Limits::default(), 4, 64, false), (small, 40, 8, true)]
    {
        let s = start_with(limits, true).await;
        make_admin(&s).await;
        let mut held = Vec::new();
        for a in 0..addresses {
            for _ in 0..each {
                held.push(hanging(s.port, &format!("203.0.113.{a}")).await);
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let public = "/System/Info/Public";
        let r = raw(s.port, asks(public, "198.51.100.4", None)).await;
        let want = if full { " 503 " } else { " 200 " };
        assert!(status(&r).contains(want), "{addresses}: {r}");
        for from in ["192.168.1.5", "198.51.100.4"] {
            let r = raw(s.port, asks("/health", from, None)).await;
            assert!(status(&r).contains(" 200 "), "{addresses} {from}: {r}");
            let r = raw(s.port, sign_in(from, "phone", "long enough pw")).await;
            if !full || from.starts_with("192.") {
                assert!(status(&r).contains(" 200 "), "{addresses} {from}: {r}");
            }
        }
        let r = raw(s.port, asks(public, "192.168.1.5", None)).await;
        assert!(status(&r).contains(" 200 "), "{addresses} at home: {r}");
    }
}

/// Requests other than a sign-in leave the places of the sign-in alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_sign_in_has_its_own_places() {
    let limits = Limits {
        max_guests: 4,
        place_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    make_admin(&s).await;
    let t = token(&s, "198.51.100.9").await;
    let mut held = Vec::new();
    for a in 0..8 {
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
        let head = format!(
            "POST /swiftly/v1/playlists HTTP/1.1\r\nhost: x\r\nauthorization: Bearer {t}\r\ncontent-type: application/json\r\nx-forwarded-for: 203.0.113.{a}\r\ncontent-length: 60\r\n\r\n{{"
        );
        c.write_all(head.as_bytes()).await.unwrap();
        held.push(c);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = raw(s.port, asks("/System/Info/Public", "198.51.100.4", None)).await;
    assert!(status(&r).contains(" 503 "), "{r}");
    let r = raw(s.port, sign_in("198.51.100.4", "phone", "long enough pw")).await;
    assert!(status(&r).contains(" 200 "), "{r}");
}

/// A large body that stops coming gives its place back; one that keeps coming may take long.
#[tokio::test(flavor = "multi_thread")]
async fn a_body_that_stops_gives_its_place_back() {
    let limits = Limits {
        body_timeout: Duration::from_millis(500),
        body_stall: Duration::from_secs(1),
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    make_admin(&s).await;
    let list = r#"{"fileName":"a.txt","text":"Band - One\nBand - Two\n"}"#;
    for from in ["198.51.100.4", "192.168.1.5"] {
        let t = token(&s, from).await;
        let head = format!(
            "POST /swiftly/v1/playlists/import/preview HTTP/1.0\r\ncontent-type: application/json\r\nx-forwarded-for: {from}\r\nauthorization: Bearer {t}\r\ncontent-length: {}\r\n\r\n",
            list.len()
        );
        let whole = || format!("{head}{list}").into_bytes();
        let begin = || async {
            let mut c = TcpStream::connect(("127.0.0.1", s.port)).await.unwrap();
            c.write_all(format!("{head}{{").as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            c
        };
        // The line is gone without a word.
        let silent = begin().await;
        let r = raw(s.port, whole()).await;
        assert!(status(&r).contains(" 429 "), "{from}: {r}");
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let r = raw(s.port, whole()).await;
        assert!(status(&r).contains(" 200 "), "{from} silent: {r}");
        drop(silent);
        // The connection is closed.
        drop(begin().await);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let r = raw(s.port, whole()).await;
        assert!(status(&r).contains(" 200 "), "{from} closed: {r}");
        // Slow, but it goes on.
        let mut slow = begin().await;
        for part in list.as_bytes()[1..].chunks(list.len() / 5) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            slow.write_all(part).await.unwrap();
        }
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut out)).await;
        let out = String::from_utf8_lossy(&out).into_owned();
        assert!(status(&out).contains(" 200 "), "{from} slow: {out}");
    }
}

/// Every kind of sign-in counts when the rest is taken, not only the token of our own apps.
#[tokio::test(flavor = "multi_thread")]
async fn other_apps_that_are_signed_in_find_room_too() {
    let limits = Limits {
        max_guests: 2,
        place_timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let s = start_with(limits, true).await;
    make_admin(&s).await;
    let t = token(&s, "198.51.100.4").await;
    let music =
        |name: &str| format!("/rest/ping?u={name}&p=long%20enough%20pw&v=1.16.1&c=x&f=json");
    let r = raw(s.port, asks(&music("alice"), "198.51.100.4", None)).await;
    assert!(r.contains("\"ok\""), "{r}");
    let mut held = Vec::new();
    for a in 0..40 {
        for _ in 0..4 {
            held.push(hanging(s.port, &format!("203.0.113.{a}")).await);
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let seerr = |sid: &str| {
        format!("GET /api/v1/auth/me HTTP/1.0\r\nx-forwarded-for: 198.51.100.4\r\ncookie: a=b; connect.sid={sid}\r\n\r\n").into_bytes()
    };
    let r = raw(s.port, seerr("made-up")).await;
    assert!(status(&r).contains(" 503 "), "{r}");
    let r = raw(s.port, seerr(&t)).await;
    assert!(status(&r).contains(" 200 "), "{r}");
    for (name, from, want) in [
        ("alice", "198.51.100.4", " 200 "),
        ("alice", "198.51.100.5", " 503 "),
        ("nobody", "198.51.100.4", " 503 "),
    ] {
        let r = raw(s.port, asks(&music(name), from, None)).await;
        assert!(status(&r).contains(want), "{name} {from}: {r}");
    }
}

/// A peer that is from outside (a proxy brings others) or from the house, as the test wants it.
struct Switch(std::sync::atomic::AtomicBool);

impl Door for Switch {
    fn is_proxy(&self, _: std::net::IpAddr) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn visitor(&self, parts: &axum::http::request::Parts) -> (std::net::IpAddr, bool) {
        Plain.visitor(parts)
    }
    fn knows(&self, _: &Caller) -> bool {
        false
    }
}

/// Who comes from outside never has all connections: the house gets in.
#[tokio::test(flavor = "multi_thread")]
async fn some_connections_are_for_the_house() {
    let limits = Limits {
        max_connections: 32,
        ..Limits::default()
    };
    let door = Arc::new(Switch(true.into()));
    let listener = serve::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));
    let (_stop, rx) = tokio::sync::oneshot::channel::<()>();
    let d: Arc<dyn Door> = Arc::<Switch>::clone(&door);
    tokio::spawn(serve::serve_at(listener, app, limits, d, async {
        let _ = rx.await;
    }));
    let mut held = Vec::new();
    for _ in 0..30 {
        held.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ask = || raw(port, b"GET /health HTTP/1.0\r\n\r\n".to_vec());
    let r = ask().await;
    assert!(status(&r).contains(" 503 "), "from outside: {r}");
    door.0.store(false, std::sync::atomic::Ordering::Relaxed);
    let r = ask().await;
    assert!(status(&r).contains(" 200 "), "the house: {r}");
}
