//! SyncPlay: the routes, the rights, and a real two-client run over WebSocket against a served app.
//! `syncplay_player.rs` plays whole evenings.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{self, get};

use std::time::Duration;

use axum::http::{Method, StatusCode};
use engine_domain::{NewUser, Policy, UserRepo};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(w: &common::World) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

async fn connect(addr: std::net::SocketAddr, token: &str) -> Ws {
    let url = format!("ws://{addr}/socket?api_key={token}");
    let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    ws
}

/// Reads until a message passes `pick`; other messages (keep-alives, state) are skipped.
async fn until(ws: &mut Ws, pick: impl Fn(&Value) -> bool) -> Value {
    let mut seen = Vec::new();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap_or_else(|_| panic!("no matching message in time; saw {seen:?}"))
            .expect("open")
            .expect("ok");
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if pick(&v) {
                return v;
            }
            seen.push(
                v["MessageType"].as_str().unwrap_or("").to_owned() + &v["Data"]["Type"].to_string(),
            );
        }
    }
}

fn update(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["MessageType"] == "SyncPlayGroupUpdate" && v["Data"]["Type"] == kind
}

fn command(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["MessageType"] == "SyncPlayCommand" && v["Data"]["Command"] == kind
}

async fn post(w: &common::World, t: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let r = w
        .send(get(path).method(Method::POST).token(t).json(body))
        .await;
    let j = if r.body.is_empty() {
        Value::Null
    } else {
        r.json()
    };
    (r.status, j)
}

fn add_admin(w: &common::World) {
    let pw = engine_auth::hash_password("secret-pass").unwrap();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "root".into(),
            password_hash: Some(pw),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
}

#[tokio::test]
async fn two_clients_watch_together_over_websockets() {
    let w = common::world();
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    let addr = serve(&w).await;
    let (mut wa, mut wb) = (connect(addr, &a).await, connect(addr, &b).await);

    let (st, info) = post(&w, &a, "/SyncPlay/New", json!({"GroupName": "movie night"})).await;
    assert_eq!(st, StatusCode::OK);
    let gid = info["GroupId"].as_str().unwrap().to_owned();
    assert_eq!(info["State"], "Idle");
    until(&mut wa, update("GroupJoined")).await;

    let r = w.send(get("/SyncPlay/List").token(&b)).await;
    assert_eq!(r.json()[0]["GroupName"], "movie night");
    let (st, _) = post(&w, &b, "/SyncPlay/Join", json!({"GroupId": gid})).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, update("GroupJoined")).await;
    let joined = until(&mut wa, update("UserJoined")).await;
    assert_eq!(joined["Data"]["Data"], "bob");

    // Alice starts a queue: both get it, then both say they are ready and both start.
    let (st, _) = post(
        &w,
        &a,
        "/SyncPlay/SetNewQueue",
        json!({"PlayingQueue": [w.movie.to_string()], "PlayingItemPosition": 0, "StartPositionTicks": 0}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let q = until(&mut wa, update("PlayQueue")).await;
    let qb = until(&mut wb, update("PlayQueue")).await;
    assert_eq!(
        q["Data"]["Data"]["Playlist"][0]["ItemId"],
        w.movie.to_string()
    );
    let pid = qb["Data"]["Data"]["Playlist"][0]["PlaylistItemId"]
        .as_str()
        .unwrap()
        .to_owned();
    let ready = json!({"When": "2026-01-01T00:00:00.0000000Z", "PositionTicks": 0, "IsPlaying": false, "PlaylistItemId": pid});
    for t in [&a, &b] {
        assert_eq!(
            post(&w, t, "/SyncPlay/Ready", ready.clone()).await.0,
            StatusCode::NO_CONTENT
        );
    }
    let go = until(&mut wb, command("Unpause")).await;
    assert_eq!(go["Data"]["PlaylistItemId"], pid);
    until(&mut wa, command("Unpause")).await;

    // Pause reaches the other client; a stale Ping from a client outside the group is harmless.
    post(&w, &a, "/SyncPlay/Pause", Value::Null).await;
    until(&mut wb, command("Pause")).await;
    assert_eq!(
        post(&w, &b, "/SyncPlay/Ping", json!({"Ping": 40})).await.0,
        StatusCode::NO_CONTENT
    );

    // Bob leaves: Alice is told; a request outside a group is refused.
    post(&w, &b, "/SyncPlay/Leave", Value::Null).await;
    until(&mut wb, update("GroupLeft")).await;
    until(&mut wa, update("UserLeft")).await;
    assert_eq!(
        post(&w, &b, "/SyncPlay/Pause", Value::Null).await.0,
        StatusCode::FORBIDDEN
    );

    // The last one goes: the group is gone.
    post(&w, &a, "/SyncPlay/Leave", Value::Null).await;
    assert!(w.core.syncplay_summary().is_empty());
}

#[tokio::test]
async fn rights_and_unknown_groups() {
    let w = common::world();
    add_admin(&w);
    let (a, b) = (w.login("alice").await, w.login("bob").await);
    let r = w.login("root").await;
    let addr = serve(&w).await;
    let mut wb = connect(addr, &b).await;
    // A group that does not exist is answered on the socket.
    let (st, _) = post(
        &w,
        &b,
        "/SyncPlay/Join",
        json!({"GroupId": "0123456789abcdef0123456789abcdef"}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    until(&mut wb, update("GroupDoesNotExist")).await;

    let bob = w.bob.to_string();
    let policy = |v: &str| json!({"SyncPlayAccess": v});
    assert_eq!(
        post(
            &w,
            &r,
            &format!("/Users/{bob}/Policy"),
            policy("JoinGroups")
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post(&w, &b, "/SyncPlay/New", json!({"GroupName": "x"}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(get("/SyncPlay/List").token(&b)).await.status,
        StatusCode::OK
    );
    assert_eq!(
        post(&w, &r, &format!("/Users/{bob}/Policy"), policy("None"))
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get("/SyncPlay/List").token(&b)).await.status,
        StatusCode::FORBIDDEN
    );
    // Alice may create; the queue Bob may not play keeps him out of the list and the group.
    post(
        &w,
        &r,
        &format!("/Users/{bob}/Policy"),
        policy("CreateAndJoinGroups"),
    )
    .await;
    let (_, info) = post(&w, &a, "/SyncPlay/New", json!({"GroupName": "g"})).await;
    let gid = info["GroupId"].as_str().unwrap().to_owned();
    let (st, _) = post(&w, &a, "/SyncPlay/SetNewQueue",
        json!({"PlayingQueue": [w.secret_movie.to_string()], "PlayingItemPosition": 0, "StartPositionTicks": 0})).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let r = w.send(get("/SyncPlay/List").token(&b)).await;
    assert_eq!(r.json(), json!([]));
    // A policy change ends the user's sockets; Bob connects again.
    let mut wb = connect(addr, &b).await;
    post(&w, &b, "/SyncPlay/Join", json!({"GroupId": gid})).await;
    until(&mut wb, update("LibraryAccessDenied")).await;
}

#[tokio::test]
async fn utc_time_and_orphan_groups() {
    let w = common::world();
    let a = w.login("alice").await;
    let r = w.send(get("/GetUtcTime").token(&a)).await;
    let j = r.json();
    assert!(j["RequestReceptionTime"].as_str().unwrap().ends_with('Z'));
    assert!(
        j["ResponseTransmissionTime"].as_str().unwrap()
            >= j["RequestReceptionTime"].as_str().unwrap()
    );
    // Apps ask before they sign in.
    let r = w.send(get("/GetUtcTime")).await;
    assert_eq!(r.status, StatusCode::OK);
    // A group whose only member never had a socket goes after a minute and a half.
    let (st, _) = post(&w, &a, "/SyncPlay/New", json!({"GroupName": "ghost"})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(w.core.syncplay_tick());
    w.clock
        .fetch_add(120_000, std::sync::atomic::Ordering::SeqCst);
    assert!(!w.core.syncplay_tick());
    assert!(w.core.syncplay_summary().is_empty());
}
