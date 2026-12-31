//! The v1 `/events` socket against a real user token and a seeded library
//! (ARCHITECTURE.md 2.7a: (a) to (f), SECURITY.md 2.15).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::StatusCode;
use common::{World, get, world, world_with};
use engine_api_swiftly::LiveConfig;
use engine_core::{DeviceCaps, ProgressKind, ProgressReport};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

enum Got {
    Json(Value),
    Close(Option<u16>),
}

async fn connect(addr: SocketAddr, origin: Option<&str>) -> Ws {
    let mut req = format!("ws://{addr}/events").into_client_request().unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    tokio_tungstenite::connect_async(req).await.unwrap().0
}

async fn say_hello(ws: &mut Ws, token: &str, cursor: Option<&str>) {
    let mut h = json!({"type": "hello", "token": token});
    if let Some(c) = cursor {
        h["cursor"] = json!(c);
    }
    ws.send(Message::Text(h.to_string().into())).await.unwrap();
}

async fn open(addr: SocketAddr, token: &str, cursor: Option<&str>) -> Ws {
    let mut ws = connect(addr, None).await;
    say_hello(&mut ws, token, cursor).await;
    ws
}

async fn next(ws: &mut Ws, secs: u64) -> Option<Got> {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(secs), ws.next())
            .await
            .ok()?;
        match m {
            Some(Ok(Message::Text(t))) => {
                return Some(Got::Json(serde_json::from_str(t.as_str()).unwrap()));
            }
            Some(Ok(Message::Close(f))) => return Some(Got::Close(f.map(|f| f.code.into()))),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return Some(Got::Close(None)),
        }
    }
}

/// The next message of this type; other types (sessions, scan state) are skipped.
async fn of_type(ws: &mut Ws, ty: &str) -> Value {
    loop {
        match next(ws, 5).await.expect("a message in time") {
            Got::Json(v) if v["type"] == ty => return v,
            Got::Json(_) => {}
            Got::Close(c) => panic!("closed ({c:?}) while waiting for {ty}"),
        }
    }
}

async fn close_code(ws: &mut Ws) -> Option<u16> {
    loop {
        match next(ws, 10).await.expect("a close in time") {
            Got::Close(c) => return c,
            Got::Json(_) => {}
        }
    }
}

fn titles(prefix: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{prefix} {i}")).collect()
}

// (a)
#[tokio::test]
async fn hello_gets_welcome_then_a_scan_change_arrives() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    let welcome = of_type(&mut ws, "welcome").await;
    assert!(welcome["cursor"].is_string());
    assert_eq!(welcome["serverId"], w.core.config().server_id.to_string());
    let ids = w.add_movies(&titles("Fresh", 1));
    let page = of_type(&mut ws, "changes").await;
    assert!(page.to_string().contains(&ids[0].to_string()), "{page}");
}

// (b)
#[tokio::test]
async fn push_equals_sync_for_the_same_cursor() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    let c0 = of_type(&mut ws, "welcome").await["cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    w.add_movies(&titles("Seed", 3));
    let pushed = of_type(&mut ws, "changes").await;
    let r = w
        .send(get(&format!("/sync?since={c0}&limit=1000")).token(&token))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let pulled = r.json();
    assert_eq!(pushed["changes"].as_array().unwrap().len(), 3);
    assert_eq!(pushed["changes"], pulled["changes"]);
    assert_eq!(pushed["cursor"], pulled["cursor"]);
    assert_eq!(pushed["hasMore"], pulled["hasMore"]);
}

// (c)
#[tokio::test]
async fn reconnect_with_an_old_cursor_loses_nothing() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    let c0 = of_type(&mut ws, "welcome").await["cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(ws);
    let missed = w.add_movies(&titles("Missed", 2));
    let mut ws = open(addr, &token, Some(&c0)).await;
    of_type(&mut ws, "welcome").await;
    let page = of_type(&mut ws, "changes").await.to_string();
    for id in &missed {
        assert!(page.contains(&id.to_string()), "missed {id}: {page}");
    }
    let live = w.add_movies(&titles("Live", 1));
    let page = of_type(&mut ws, "changes").await.to_string();
    assert!(page.contains(&live[0].to_string()));
}

// (d)
#[tokio::test]
async fn expired_cursor_closes_4410_after_resync_required() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    let c0 = of_type(&mut ws, "welcome").await["cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(ws);
    w.add_movies(&titles("Gone", 1));
    w.repos.expire_tombstones();
    let mut ws = open(addr, &token, Some(&c0)).await;
    of_type(&mut ws, "resync_required").await;
    assert_eq!(close_code(&mut ws).await, Some(4410));
}

// (d) a cursor that is not ours at all
#[tokio::test]
async fn garbage_cursor_closes_4410() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, Some("not-a-cursor")).await;
    of_type(&mut ws, "resync_required").await;
    assert_eq!(close_code(&mut ws).await, Some(4410));
}

// (f) a message flood
#[tokio::test]
async fn message_flood_closes_4008() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    of_type(&mut ws, "welcome").await;
    for _ in 0..30 {
        let _ = ws
            .send(Message::Text(json!({"type": "ping"}).to_string().into()))
            .await;
    }
    assert_eq!(close_code(&mut ws).await, Some(4008));
}

// (f) a client that stops reading is dropped: its slot is freed, it never blocks the server
#[tokio::test]
async fn slow_consumer_is_dropped() {
    let w = world_with(LiveConfig {
        stall: Duration::from_millis(200),
        pull_gap: Duration::ZERO,
        ..LiveConfig::default()
    });
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &token, None).await;
    of_type(&mut ws, "welcome").await;
    // From here the client reads nothing while pages of 500 changes pile up.
    let mut n = 0;
    while w.core.hub().socket_count() > 0 {
        n += 1;
        assert!(n < 400, "the slow socket was never dropped");
        w.add_movies(&titles(&format!("Bulk{n}-"), 400));
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    // What the client may still read ends in a close (4008 when the frame fits), never in data forever.
    let end = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(f))) => return f.map(|f| u16::from(f.code)),
                Some(Ok(_)) => {}
                _ => return None,
            }
        }
    })
    .await
    .expect("the dropped socket ends");
    assert!(end.is_none() || end == Some(4008), "{end:?}");
}

// the 11th socket of a user
#[tokio::test]
async fn eleventh_socket_closes_4009() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut open_ws = Vec::new();
    for _ in 0..10 {
        let mut ws = open(addr, &token, None).await;
        of_type(&mut ws, "welcome").await;
        open_ws.push(ws);
    }
    let mut eleventh = open(addr, &token, None).await;
    assert_eq!(close_code(&mut eleventh).await, Some(4009));
    // Another user is not affected.
    let bob = w.login("bob").await;
    let mut ws = open(addr, &bob, None).await;
    of_type(&mut ws, "welcome").await;
}

// foreign Origin, also with a valid token
#[tokio::test]
async fn foreign_origin_closes_4003_even_with_a_valid_token() {
    let w = world();
    let token = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws = connect(addr, Some("https://evil.example")).await;
    say_hello(&mut ws, &token, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4003));
    // The server's own origin is fine.
    let mut ws = connect(addr, Some(&format!("http://{addr}"))).await;
    say_hello(&mut ws, &token, None).await;
    of_type(&mut ws, "welcome").await;
}

// no hello within the timeout
#[tokio::test]
async fn silence_closes_4001() {
    let w = world_with(LiveConfig {
        hello_timeout: Duration::from_millis(300),
        ..LiveConfig::default()
    });
    let addr = w.serve().await;
    let mut ws = connect(addr, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
}

#[allow(dead_code)]
/// Serves the app so that every request comes from `ip` (a LAN or a public address).
async fn serve_from(w: &World, ip: [u8; 4]) -> SocketAddr {
    use axum::middleware::{self, Next};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone().layer(middleware::from_fn(
        move |mut req: axum::extract::Request, next: Next| async move {
            req.extensions_mut()
                .insert(engine_api_swiftly::TestPeer(std::net::IpAddr::from(ip)));
            next.run(req).await
        },
    ));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn set(w: &World, f: impl FnOnce(&mut engine_domain::Policy)) {
    use engine_domain::UserRepo;
    let mut p = UserRepo::get(&w.repos, w.bob).unwrap().unwrap().policy;
    f(&mut p);
    UserRepo::set_policy(&w.repos, w.bob, p).unwrap();
}

// remote access, device list and schedule on the hello
#[tokio::test]
async fn hello_obeys_remote_access_the_device_list_and_the_schedule() {
    use engine_domain::{AccessSchedule, ScheduleDay};
    let w = world();
    let token = w.login_on("bob", "dev-1").await;
    let lan = serve_from(&w, [192, 168, 1, 20]).await;
    let wan = serve_from(&w, [8, 8, 8, 8]).await;
    // remote access off: an old token is refused from outside, fine on the LAN
    set(&w, |p| p.enable_remote_access = false);
    let mut ws = open(wan, &token, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
    let mut ws = open(lan, &token, None).await;
    of_type(&mut ws, "welcome").await;
    set(&w, |p| p.enable_remote_access = true);
    // device list: the token's device is not on it
    set(&w, |p| {
        p.enable_all_devices = false;
        p.enabled_devices = vec!["other".into()];
    });
    let mut ws = open(lan, &token, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
    set(&w, |p| p.enabled_devices = vec!["DEV-1".into()]);
    let mut ws = open(lan, &token, None).await;
    of_type(&mut ws, "welcome").await;
    // schedule: outside the hours sign-in and the hello are refused
    set(&w, |p| {
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 0,
            end_minute: 0,
        }]
    });
    let r = w
        .send(
            get("/auth/login")
                .method(axum::http::Method::POST)
                .json(json!({"username": "bob", "password": "secret-pass", "deviceId": "dev-2"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let mut ws = open(lan, &token, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
}

/// Without a password an account stays at home: a sign-in made there opens no socket from outside.
#[tokio::test]
async fn hello_from_outside_needs_an_account_with_a_password() {
    let w = world();
    let token = w.login_on("bob", "dev-1").await;
    let lan = serve_from(&w, [192, 168, 1, 20]).await;
    let wan = serve_from(&w, [8, 8, 8, 8]).await;
    of_type(&mut open(wan, &token, None).await, "welcome").await;
    engine_domain::UserRepo::set_password_hash(&w.repos, w.bob, None).unwrap();
    let mut ws = open(wan, &token, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
    of_type(&mut open(lan, &token, None).await, "welcome").await;
}

/// A browser has no token to say hello with: its HttpOnly cookie on the upgrade request does it,
/// and a foreign origin is still refused.
#[tokio::test]
async fn a_browser_says_hello_with_its_cookie() {
    let w = world();
    let a = w.login("alice").await;
    let addr = w.serve().await;
    let hello = json!({"type": "hello", "topics": []}).to_string();
    let go = |origin: &str, cookie: &str| {
        let mut req = format!("ws://{addr}/events").into_client_request().unwrap();
        req.headers_mut().insert("origin", origin.parse().unwrap());
        req.headers_mut().insert("cookie", cookie.parse().unwrap());
        req
    };
    let (mut ws, _) = tokio_tungstenite::connect_async(go(
        &format!("http://{addr}"),
        &format!("swiftly_session={a}"),
    ))
    .await
    .unwrap();
    ws.send(Message::Text(hello.clone().into())).await.unwrap();
    let first = loop {
        if let Message::Text(t) = ws.next().await.unwrap().unwrap() {
            break serde_json::from_str::<Value>(t.as_str()).unwrap();
        }
    };
    assert_eq!(first["type"], "welcome");
    // A foreign page gets nothing before the close, even with the cookie.
    let (mut ws, _) = tokio_tungstenite::connect_async(go(
        "https://evil.example",
        &format!("swiftly_session={a}"),
    ))
    .await
    .unwrap();
    ws.send(Message::Text(hello.clone().into())).await.unwrap();
    match ws.next().await {
        Some(Ok(Message::Close(Some(f)))) => assert_eq!(u16::from(f.code), 4003),
        other => panic!("not closed at once: {other:?}"),
    }
    // No cookie and no token: refused.
    let (mut ws, _) = tokio_tungstenite::connect_async(go(&format!("http://{addr}"), "x=1"))
        .await
        .unwrap();
    ws.send(Message::Text(hello.into())).await.unwrap();
    let closed = loop {
        match ws.next().await {
            Some(Ok(Message::Close(f))) => break f.map(|f| u16::from(f.code)),
            Some(Ok(_)) => {}
            _ => break None,
        }
    };
    assert_eq!(closed, Some(4001));
}

/// `sessions` says which device a browser may steer: own, reachable, taking commands.
#[tokio::test]
async fn sessions_tell_whose_device_it_is_and_what_runs_there() {
    let w = world();
    let film = w.add_movies(&titles("Evening", 1))[0];
    let (tv, web) = (
        w.login_on("alice", "tv").await,
        w.login_on("alice", "web").await,
    );
    let boss = w.login_on("root", "desk").await;
    let addr = w.serve().await;

    let s = w.session(&tv);
    w.core.set_capabilities(
        &s,
        DeviceCaps {
            supports_media_control: true,
            ..DeviceCaps::default()
        },
    );
    w.core
        .report_progress(
            &s,
            ProgressReport {
                kind: ProgressKind::Start,
                item: film,
                position_ms: Some(60_000),
            },
        )
        .unwrap();
    // The television listens, so a command reaches it.
    let mut tv_ws = open(addr, &tv, None).await;
    of_type(&mut tv_ws, "welcome").await;

    let device = |list: &Value, id: &str| -> Option<Value> {
        let l = list["sessions"].as_array().unwrap();
        l.iter().find(|d| d["id"] == id).cloned()
    };
    let (tv_id, web_id) = (
        s.device.id.to_string(),
        w.session(&web).device.id.to_string(),
    );

    let mut ws = open(addr, &web, None).await;
    let list = of_type(&mut ws, "sessions").await;
    let seen = device(&list, &tv_id).expect("the television");
    assert_eq!(seen["own"], true);
    assert_eq!(seen["current"], false);
    assert_eq!(seen["controllable"], true);
    assert_eq!(seen["nowPlaying"]["itemId"], film.to_string());
    assert_eq!(seen["nowPlaying"]["kind"], "movie");
    assert_eq!(seen["nowPlaying"]["title"], "Evening 0");
    let me = device(&list, &web_id).expect("this browser");
    assert_eq!(me["current"], true);
    assert_eq!(me["controllable"], false, "a browser takes no commands");

    // `id` is the one the commands take.
    let r = w
        .send(
            get(&format!("/sessions/{tv_id}/playing/Pause"))
                .method(axum::http::Method::POST)
                .token(&web),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["delivered"], 1);
    assert_eq!(
        of_type(&mut tv_ws, "remote").await["messageType"],
        "Playstate"
    );

    // An administrator sees the television too, but not as their own.
    let mut boss_ws = open(addr, &boss, None).await;
    let list = of_type(&mut boss_ws, "sessions").await;
    assert_eq!(device(&list, &tv_id).expect("seen")["own"], false);
}

/// The cookie session of the Seerr routes is good for those only.
#[tokio::test]
async fn a_seerr_session_opens_neither_the_socket_nor_a_route() {
    let w = world();
    let s = w
        .core
        .login(engine_core::LoginRequest {
            username: "root".into(),
            password: Some("secret-pass".to_owned().into()),
            client: engine_auth::ClientAuth {
                client: engine_core::SEERR_APP.into(),
                device: "d".into(),
                device_id: format!("{}x", engine_core::SEERR_DEVICE_PREFIX),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap();
    let t = s.token.expose();
    let addr = w.serve().await;
    let mut ws = open(addr, t, None).await;
    assert_eq!(close_code(&mut ws).await, Some(4001));
    for uri in ["/me", "/home", "/admin/users"] {
        let r = w.send(get(uri).token(t)).await;
        assert_eq!(r.status, axum::http::StatusCode::UNAUTHORIZED, "{uri}");
        let r = w
            .send(get(uri).header("cookie", &format!("swiftly_session={t}")))
            .await;
        assert_eq!(r.status, axum::http::StatusCode::UNAUTHORIZED, "{uri}");
    }
}
