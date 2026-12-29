//! One film going from the phone to the browser, back to the phone and to the browser again. The phone speaks as
//! Swiftly Player does (`swiftly-playback` `handoff_flow.rs`: `/Sessions`, the hint, `Playing/Stop`, then it reads the
//! saved place until it changes), the browser as the web player does (`/events` and `/playback/*`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_domain::{FileRepo, Id, ItemRepo};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

use crate::common::{World, get, world};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const SECOND: i64 = 10_000_000;

/// A call of the player to the Jellyfin routes.
async fn jf(w: &World, token: &str, method: Method, uri: &str, body: Value) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-emby-token", token)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = engine_api_jellyfin::router(w.core.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert!(res.status().is_success(), "{uri}: {}", res.status());
    let body = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap_or(Value::Null)
}

async fn v1(w: &World, token: &str, uri: &str, body: Value) -> Value {
    let r = w
        .send(get(uri).method(Method::POST).token(token).json(body))
        .await;
    assert!(r.status.is_success(), "{uri}: {}", r.status);
    serde_json::from_slice(&r.body).unwrap_or(Value::Null)
}

async fn connect(url: String) -> Ws {
    tokio_tungstenite::connect_async(url).await.unwrap().0
}

/// The next message for which `is` holds.
async fn until(ws: &mut Ws, is: impl Fn(&Value) -> bool) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("a message in time")
            .expect("open")
            .expect("ok");
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if is(&v) {
                return v;
            }
        }
    }
}

async fn say(ws: &mut Ws, m: Value) {
    ws.send(Message::Text(m.to_string().into())).await.unwrap();
}

/// A tab of the browser; `player`: a film is open in it.
async fn tab(addr: std::net::SocketAddr, token: &str, player: bool) -> Ws {
    let mut ws = connect(format!("ws://{addr}/events")).await;
    say(
        &mut ws,
        json!({"type": "hello", "token": token, "topics": ["sessions"]}),
    )
    .await;
    until(&mut ws, |m| m["type"] == "welcome").await;
    if player {
        say(
            &mut ws,
            json!({"type": "control", "commands": ["PlayState", "DisplayMessage"]}),
        )
        .await;
    }
    ws
}

/// What the player reads of `/Sessions`, and its reasons not to offer a session (`takeover.rs` `why_not`).
fn why_not(s: &Value, me: &str, now: i64) -> Option<&'static str> {
    if s["DeviceId"] == me {
        return Some("ourselves");
    }
    if s["NowPlayingItem"]["Id"].as_str().unwrap_or("").is_empty() {
        return Some("plays nothing");
    }
    if s["SupportsRemoteControl"] != true {
        return Some("takes no commands");
    }
    let stir = engine_api_jellyfin::parse_iso_ms(s["LastActivityDate"].as_str().unwrap()).unwrap();
    (now - stir > 90_000).then_some("idle")
}

async fn offered(w: &World, phone: &str) -> Option<Value> {
    let l = jf(w, phone, Method::GET, "/Sessions", Value::Null).await;
    let now = w.clock.load(Ordering::SeqCst);
    let mut l = l.as_array().unwrap().clone();
    l.retain(|s| why_not(s, "phone", now).is_none());
    assert!(l.len() < 2, "one film, one offer");
    l.pop()
}

/// Waits until the server has worked through what a socket said.
async fn offered_soon(w: &World, phone: &str, want: bool) -> Option<Value> {
    for _ in 0..100 {
        let o = offered(w, phone).await;
        if o.is_some() == want {
            return o;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("offered: wanted {want}");
}

async fn saved(w: &World, token: &str, film: Id) -> i64 {
    let v = jf(
        w,
        token,
        Method::GET,
        &format!("/Items/{film}"),
        Value::Null,
    )
    .await;
    v["UserData"]["PlaybackPositionTicks"].as_i64().unwrap()
}

async fn phone_reports(w: &World, token: &str, what: &str, film: Id, seconds: i64) {
    let body = json!({"ItemId": film.to_string(), "MediaSourceId": film.to_string(), "PositionTicks": seconds * SECOND,
        "IsPaused": false, "CanSeek": true, "PlayMethod": "DirectPlay"});
    jf(
        w,
        token,
        Method::POST,
        &format!("/Sessions/Playing{what}"),
        body,
    )
    .await;
}

/// The browser opens the film: the play session to report with.
async fn browser_plays(w: &World, token: &str, film: Id, seconds: i64) -> String {
    let caps = json!({"containers": ["matroska", "mp4"], "videoCodecs": ["h264", "hevc"], "audioCodecs": ["aac", "eac3"],
        "subtitles": [], "maxHeight": 2160, "hdr": true, "dv": false});
    let p = v1(
        w,
        token,
        "/playback/plan",
        json!({"itemId": film.to_string(), "capabilities": caps, "startMs": seconds * 1000}),
    )
    .await;
    let id = p["playSessionId"].as_str().unwrap().to_owned();
    browser_reports(w, token, &id, "progress", seconds * 1000, false).await;
    id
}

async fn browser_reports(w: &World, token: &str, id: &str, what: &str, ms: i64, paused: bool) {
    let mut body = json!({"positionMs": ms});
    if what == "progress" {
        body["paused"] = json!(paused);
    }
    v1(w, token, &format!("/playback/{id}/{what}"), body).await;
}

/// How many devices of the person play right now.
async fn playing(w: &World, token: &str) -> usize {
    let l = jf(w, token, Method::GET, "/Sessions", Value::Null).await;
    let l = l.as_array().unwrap();
    l.iter().filter(|s| !s["NowPlayingItem"].is_null()).count()
}

fn two_hours(w: &World) -> Id {
    let file = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap().files[0].id;
    let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
    i.duration_ms = Some(7_200_000);
    FileRepo::set_probe(&w.repos, file, i).unwrap();
    w.movie
}

#[tokio::test]
async fn a_film_goes_from_the_phone_to_the_browser_and_back_and_never_plays_twice() {
    let w = world();
    let film = two_hours(&w);
    let phone = w.login_on("alice", "phone").await;
    let web = w.login_on("alice", "browser").await;
    let bob = w.login_on("bob", "phone-of-bob").await;
    let addr = w.serve().await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let jellyfin = l.local_addr().unwrap();
    let app = engine_api_jellyfin::router(w.core.clone());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    // The phone plays.
    let caps = json!({"PlayableMediaTypes": ["Video", "Audio"], "SupportedCommands": ["Play", "PlayState", "DisplayMessage"],
        "SupportsMediaControl": true, "SupportsPersistentIdentifier": true});
    jf(
        &w,
        &phone,
        Method::POST,
        "/Sessions/Capabilities/Full",
        caps,
    )
    .await;
    let mut phone_ws = connect(format!(
        "ws://{jellyfin}/socket?ApiKey={phone}&deviceId=phone"
    ))
    .await;
    until(&mut phone_ws, |m| m["MessageType"] == "ForceKeepAlive").await;
    phone_reports(&w, &phone, "", film, 0).await;
    phone_reports(&w, &phone, "/Progress", film, 600).await;

    // The browser shows it and goes on.
    let mut start_page = tab(addr, &web, false).await;
    let on_the_phone = |m: &Value| {
        m["type"] == "sessions"
            && m["sessions"].as_array().unwrap().iter().any(|d| {
                d["current"] == false && d["controllable"] == true && !d["nowPlaying"].is_null()
            })
    };
    let list = until(&mut start_page, on_the_phone).await;
    let l = list["sessions"].as_array().unwrap();
    let d = l.iter().find(|d| d["current"] == false).unwrap();
    assert_eq!(d["takesPlay"], true);
    assert_eq!(d["nowPlaying"]["positionMs"], 600_000);
    let id = d["id"].as_str().unwrap();
    let r = v1(&w, &web, &format!("/sessions/{id}/playing/Stop"), json!({})).await;
    assert_eq!(r["delivered"], 1);
    until(&mut phone_ws, |m| m["Data"]["Command"] == "Stop").await;
    phone_reports(&w, &phone, "/Stopped", film, 601).await;
    assert_eq!(playing(&w, &phone).await, 0);

    // The test clock stands still by itself; a session opened later is the newer one.
    w.clock.fetch_add(1_000, Ordering::SeqCst);
    // It plays in the browser: a tab without a player is nothing to talk to, the one with it is.
    let play = browser_plays(&w, &web, film, 601).await;
    assert_eq!(playing(&w, &phone).await, 1);
    assert!(
        offered(&w, &phone).await.is_none(),
        "nobody there would stop"
    );
    let mut player = tab(addr, &web, true).await;
    let s = offered_soon(&w, &phone, true).await.unwrap();
    assert_eq!(s["NowPlayingItem"]["Id"], film.to_string());
    // No place to send a film to: a browser does not start one by itself.
    assert_eq!(s["PlayableMediaTypes"], json!([]));
    let theirs = jf(&w, &bob, Method::GET, "/Sessions", Value::Null).await;
    let theirs = theirs.as_array().unwrap();
    assert!(
        theirs.iter().all(|s| s["DeviceId"] == "phone-of-bob"),
        "another account sees nothing of it"
    );

    // Paused for five minutes without a word: still offered.
    browser_reports(&w, &web, &play, "progress", 700_000, true).await;
    w.clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    let s = offered(&w, &phone).await.expect("paused is still there");
    assert_eq!(s["PlayState"]["PositionTicks"], 700 * SECOND);
    browser_reports(&w, &web, &play, "progress", 750_000, false).await;
    w.clock.fetch_add(4_000, Ordering::SeqCst);

    // The phone takes it over: the hint, the stop, then the exact place.
    let before = saved(&w, &phone, film).await;
    let s = offered(&w, &phone).await.unwrap();
    let point = s["PlayState"]["PositionTicks"].as_i64().unwrap();
    let sid = s["Id"].as_str().unwrap();
    let hint = json!({"Header": "Swiftly-Uebernahme", "Text": "iPhone", "TimeoutMs": 1000});
    jf(
        &w,
        &phone,
        Method::POST,
        &format!("/Sessions/{sid}/Message"),
        hint,
    )
    .await;
    jf(
        &w,
        &phone,
        Method::POST,
        &format!("/Sessions/{sid}/Playing/Stop"),
        Value::Null,
    )
    .await;
    let m = until(&mut player, |m| m["type"] == "remote").await;
    assert_eq!(m["messageType"], "GeneralCommand");
    assert_eq!(m["data"]["Arguments"]["Header"], "Swiftly-Uebernahme");
    let m = until(&mut player, |m| m["type"] == "remote").await;
    assert_eq!(
        (&m["messageType"], &m["data"]["Command"]),
        (&json!("Playstate"), &json!("Stop"))
    );
    browser_reports(&w, &web, &play, "stop", 754_300, false).await;
    say(&mut player, json!({"type": "control", "commands": []})).await;
    assert_eq!(
        playing(&w, &phone).await,
        0,
        "the browser stopped before the phone starts"
    );
    let after = saved(&w, &phone, film).await;
    assert_ne!(after, before);
    assert_eq!(after, 7543 * SECOND / 10);
    assert!((after - point).abs() <= 2 * SECOND, "{after} {point}");
    w.clock.fetch_add(1_000, Ordering::SeqCst);
    phone_reports(&w, &phone, "", film, after / SECOND).await;
    phone_reports(&w, &phone, "/Progress", film, 755).await;
    assert_eq!(playing(&w, &phone).await, 1);

    // And the browser, both tabs, shows the phone again.
    until(&mut start_page, on_the_phone).await;
    let list = until(&mut player, on_the_phone).await;
    let l = list["sessions"].as_array().unwrap();
    let me = l.iter().find(|d| d["current"] == true).unwrap();
    assert!(me["nowPlaying"].is_null());
}

#[tokio::test]
async fn a_closed_tab_is_no_longer_offered_although_another_one_is_open() {
    let w = world();
    let film = two_hours(&w);
    let phone = w.login_on("alice", "phone").await;
    let web = w.login_on("alice", "browser").await;
    let addr = w.serve().await;
    let _start_page = tab(addr, &web, false).await;
    let player = tab(addr, &web, true).await;
    browser_plays(&w, &web, film, 600).await;
    offered_soon(&w, &phone, true).await;
    // The connection breaks without a word; the film still stands in the list for a while.
    drop(player);
    offered_soon(&w, &phone, false).await;
    assert_eq!(playing(&w, &phone).await, 1);
    // Loaded again: it says so anew.
    let _player = tab(addr, &web, true).await;
    offered_soon(&w, &phone, true).await;
}

/// The setting "in Continue watching from": the standard is Jellyfin's 5 %, a choice holds from the next report on, for the
/// browser and for the apps, and a look at a watched film takes no tick away.
#[tokio::test]
async fn continue_watching_begins_where_the_administrator_says() {
    let w = world();
    let film = two_hours(&w);
    let phone = w.login_on("alice", "phone").await;
    let web = w.login_on("alice", "browser").await;
    let root = w.login("root").await;
    let patch = |t: &str, v: &str| {
        get("/admin/resume-from")
            .method(Method::PATCH)
            .token(t)
            .json(json!({"from": v}))
    };
    let shown = async || {
        let r = jf(&w, &phone, Method::GET, "/UserItems/Resume", Value::Null).await;
        r["Items"].as_array().unwrap().len()
    };
    let r = w.send(get("/admin/resume-from").token(&root)).await.json();
    assert_eq!(
        r,
        json!({"from": "5%", "choices": ["30s", "60s", "120s", "5%", "10%"]})
    );
    assert_eq!(
        w.send(patch(&phone, "30s")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(patch(&root, "7%")).await.status,
        StatusCode::BAD_REQUEST
    );

    let mut standard = true;
    for (name, at) in [
        ("5%", 360),
        ("30s", 30),
        ("60s", 60),
        ("120s", 120),
        ("10%", 720),
    ] {
        // The first round has the setting never touched.
        if !std::mem::take(&mut standard) {
            assert_eq!(w.send(patch(&root, name)).await.json()["from"], name);
        }
        for (seconds, want) in [(at - 1, 0), (at, 1)] {
            // An app: while it plays, and when it stops.
            phone_reports(&w, &phone, "", film, 0).await;
            phone_reports(&w, &phone, "/Progress", film, seconds).await;
            assert_eq!(shown().await, want, "app, playing, {name} {seconds}");
            phone_reports(&w, &phone, "/Stopped", film, seconds).await;
            assert_eq!(shown().await, want, "app, stopped, {name} {seconds}");
            w.clock.fetch_add(3_000, Ordering::SeqCst);
            // The browser: closed without a stop, and with one.
            let play = browser_plays(&w, &web, film, seconds).await;
            assert_eq!(shown().await, want, "browser, playing, {name} {seconds}");
            browser_reports(&w, &web, &play, "stop", seconds * 1000, false).await;
            assert_eq!(shown().await, want, "browser, stopped, {name} {seconds}");
            w.clock.fetch_add(3_000, Ordering::SeqCst);
        }
    }

    // Watched, then a look of a minute with the earliest choice: watched it stays, and not begun.
    assert_eq!(w.send(patch(&root, "30s")).await.status, StatusCode::OK);
    phone_reports(&w, &phone, "", film, 0).await;
    phone_reports(&w, &phone, "/Stopped", film, 7_000).await;
    w.clock.fetch_add(3_000, Ordering::SeqCst);
    let play = browser_plays(&w, &web, film, 60).await;
    browser_reports(&w, &web, &play, "stop", 60_000, false).await;
    assert_eq!(shown().await, 0);
    let v = jf(
        &w,
        &phone,
        Method::GET,
        &format!("/Items/{film}"),
        Value::Null,
    )
    .await;
    assert_eq!(v["UserData"]["Played"], true);
    assert_eq!(v["UserData"]["PlaybackPositionTicks"], 0);
}
