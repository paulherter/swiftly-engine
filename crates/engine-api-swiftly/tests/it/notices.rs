//! The inbox routes: `/me/notices*`, `/me/notice-settings`, `/me/devices*` and the notice stream.
//! Only own rows; a foreign id is 404; the stream is signed in with a device token, resumes with
//! `after=` and never carries a foreign user's notice.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_api_swiftly::LiveConfig;
use engine_domain::notice::{NewNotice, NoticeRepo};
use engine_domain::{Event, EventSink, Id, NotifyEvent};
use engine_notify::{ItemBrief, Lookup, NoticeFacts, Notices, NoticesConfig, RequestBrief};
use engine_testkit::FakeNotices;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::common::{Req, World, get, world, world_with};

struct Nothing;
impl Lookup for Nothing {
    fn item(&self, _: Id) -> Option<ItemBrief> {
        None
    }
    fn request(&self, _: Id) -> Option<RequestBrief> {
        None
    }
}
impl NoticeFacts for Nothing {
    fn open_titles(&self, _: Id, titles: &[Id]) -> std::collections::HashSet<Id> {
        titles.iter().copied().collect()
    }
    fn may_see(&self, _: Id, rows: &[engine_domain::notice::Notice]) -> Vec<bool> {
        vec![true; rows.len()]
    }
}

fn with_notices(w: &mut World) -> (FakeNotices, Notices) {
    let repo = FakeNotices::new();
    let n = Notices::new(NoticesConfig {
        repo: Arc::new(repo.clone()),
        lookup: Arc::new(Nothing),
        facts: Arc::new(Nothing),
        sink: Arc::new(w.core.hub().clone()),
        clock: Arc::new(|| 5_000),
        quiet: Duration::from_millis(10),
    });
    w.app = w.app.clone().layer(Extension(n.clone()));
    (repo, n)
}

fn add(repo: &FakeNotices, hub: &engine_hub::Hub, user: Id, event: NotifyEvent) -> i64 {
    let row = repo
        .insert(&NewNotice {
            user_id: user,
            event,
            item_id: None,
            request_id: None,
            issue_id: None,
            args: json!({"title": "Dune"}),
            created_at: 100,
        })
        .unwrap()
        .unwrap();
    hub.emit(Event::NoticeAdded {
        user,
        notice: row.id,
    });
    row.id
}

#[tokio::test]
async fn list_read_and_count_touch_only_own_rows() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let hub = w.core.hub().clone();
    let a1 = add(&repo, &hub, w.alice, NotifyEvent::RequestAvailable);
    let a2 = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    let b1 = add(&repo, &hub, w.bob, NotifyEvent::IssueResolved);

    let r = w.send(get("/me/notices")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = w.send(get("/me/notices").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let ids: Vec<i64> = j["notices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [a2, a1], "newest first, own only");
    assert_eq!(j["unread"], 2);
    let n = &j["notices"][1];
    assert_eq!(n["titleKey"], "notice.request_available");
    assert_eq!(n["args"]["title"], "Dune");
    assert_eq!(n["alert"], true);
    assert_eq!(n["text"]["title"], "„Dune“ ist jetzt da");

    // after= catches up oldest first; limit works.
    let r = w
        .send(get(&format!("/me/notices?after={a1}")).token(&alice))
        .await;
    assert_eq!(r.json()["notices"].as_array().unwrap().len(), 1);
    assert_eq!(r.json()["cursor"], a2);
    let r = w.send(get("/me/notices?limit=1").token(&alice)).await;
    assert_eq!(r.json()["notices"].as_array().unwrap().len(), 1);

    // A foreign id is 404 and changes nothing, even beside an own id.
    fn post(ids: Value, tok: &str) -> Req<'_> {
        get("/me/notices/read")
            .method(Method::POST)
            .json(ids)
            .token(tok)
    }
    let r = w.send(post(json!({"ids": [a1, b1]}), &alice)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get("/me/notices/unread-count").token(&alice)).await;
    assert_eq!(r.json()["unread"], 2);
    let r = w.send(post(json!({"ids": [a1]}), &alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["unread"], 1);
    let r = w.send(post(json!({}), &alice)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.send(post(json!({"all": true}), &alice)).await;
    assert_eq!(r.json()["unread"], 0);
    // Bob's row stayed unread.
    let r = w.send(get("/me/notices/unread-count").token(&bob)).await;
    assert_eq!(r.json()["unread"], 1);
}

#[tokio::test]
async fn a_removed_notice_is_gone_for_good_and_only_for_its_person() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let hub = w.core.hub().clone();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let a1 = add(&repo, &hub, w.alice, NotifyEvent::RequestAvailable);
    let a2 = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    let b1 = add(&repo, &hub, w.bob, NotifyEvent::RequestAvailable);
    fn remove(body: Value, tok: &str) -> Req<'_> {
        send_json(Method::POST, "/me/notices/remove", tok, body)
    }
    let list = async |tok: &str| -> Vec<i64> {
        w.send(get("/me/notices").token(tok)).await.json()["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].as_i64().unwrap())
            .collect()
    };
    let r = w.send(remove(json!({"ids": [a1, b1]}), &alice)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(remove(json!({}), &alice)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(list(&alice).await, [a2, a1]);
    let r = w.send(remove(json!({"ids": [a1]}), &alice)).await;
    assert_eq!(
        (r.status, r.json()["unread"].as_i64()),
        (StatusCode::OK, Some(1))
    );
    assert_eq!(list(&alice).await, [a2]);
    let r = w.send(get("/me/notices?after=0").token(&alice)).await;
    assert_eq!(r.json()["notices"].as_array().unwrap().len(), 1);
    // What came after the person opened the list stays.
    let a3 = add(&repo, &hub, w.alice, NotifyEvent::NewAlbum);
    let r = w
        .send(remove(json!({"all": true, "upto": a2}), &alice))
        .await;
    assert_eq!(r.json()["unread"], 1);
    assert_eq!(list(&alice).await, [a3]);
    w.send(remove(json!({"all": true}), &alice)).await;
    assert!(list(&alice).await.is_empty());
    assert_eq!(list(&bob).await, [b1]);
}

#[tokio::test]
async fn settings_and_devices_are_per_person() {
    let mut w = world();
    with_notices(&mut w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);

    let r = w.send(get("/me/notice-settings").token(&alice)).await;
    let events = r.json()["events"].as_array().unwrap().clone();
    assert_eq!(events.len(), NotifyEvent::NOTICE_EVENTS.len());
    let find = |v: &[Value], e: &str| v.iter().find(|x| x["event"] == e).cloned().unwrap();
    assert_eq!(find(&events, "new_episode")["alert"], true);
    assert_eq!(find(&events, "request_approved")["alert"], false);

    let r = w
        .send(
            get("/me/notice-settings")
                .method(Method::PUT)
                .json(json!({"events": [{"event": "new_episode", "alert": false}]}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        find(r.json()["events"].as_array().unwrap(), "new_episode")["alert"],
        false
    );
    let r = w
        .send(
            get("/me/notice-settings")
                .method(Method::PUT)
                .json(json!({"events": [{"event": "playback_start", "inbox": true}]}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.send(get("/me/notice-settings").token(&bob)).await;
    assert_eq!(
        find(r.json()["events"].as_array().unwrap(), "new_episode")["alert"],
        true
    );

    // Devices: the token comes back once, lists never show it, a foreign delete is 404.
    let r = w
        .send(
            get("/me/devices")
                .method(Method::POST)
                .json(json!({"platform": "ios", "app": "ios-player", "name": "iPhone"}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let (dev, tok) = (
        r.json()["id"].as_str().unwrap().to_owned(),
        r.json()["token"].as_str().unwrap().to_owned(),
    );
    assert!(tok.len() >= 32);
    let r = w.send(get("/me/devices").token(&alice)).await;
    assert_eq!(r.json()["devices"].as_array().unwrap().len(), 1);
    assert!(!String::from_utf8_lossy(&r.body).contains(&tok));
    let r = w.send(get("/me/devices").token(&bob)).await;
    assert!(r.json()["devices"].as_array().unwrap().is_empty());
    let r = w
        .send(
            get(&format!("/me/devices/{dev}"))
                .method(Method::DELETE)
                .token(&bob),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w
        .send(
            get(&format!("/me/devices/{dev}"))
                .method(Method::DELETE)
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w
        .send(
            get("/me/devices")
                .method(Method::POST)
                .json(json!({"platform": "", "app": "x", "name": "y"}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

// ---- the stream ----

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn device_token(w: &World, user_token: &str) -> (String, String) {
    let r = w
        .send(
            get("/me/devices")
                .method(Method::POST)
                .json(json!({"platform": "ios", "app": "ios-player", "name": "iPhone"}))
                .token(user_token),
        )
        .await;
    (
        r.json()["id"].as_str().unwrap().to_owned(),
        r.json()["token"].as_str().unwrap().to_owned(),
    )
}

async fn open(
    addr: SocketAddr,
    token: &str,
    after: Option<i64>,
) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
    let url = match after {
        Some(a) => format!("ws://{addr}/me/notices/stream?after={a}"),
        None => format!("ws://{addr}/me/notices/stream"),
    };
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(req).await.map(|(w, _)| w)
}

/// The next JSON message, or `None` after `secs` of silence; `Err(code)` on close.
async fn next(ws: &mut Ws, secs: u64) -> Option<Result<Value, Option<u16>>> {
    loop {
        match tokio::time::timeout(Duration::from_secs(secs), ws.next())
            .await
            .ok()?
        {
            Some(Ok(Message::Text(t))) => {
                return Some(Ok(serde_json::from_str(t.as_str()).unwrap()));
            }
            Some(Ok(Message::Close(f))) => return Some(Err(f.map(|f| f.code.into()))),
            Some(Ok(_)) => {}
            _ => return Some(Err(None)),
        }
    }
}

async fn notice_ids(ws: &mut Ws, count: usize) -> Vec<i64> {
    let mut out = Vec::new();
    while out.len() < count {
        let m = next(ws, 5)
            .await
            .expect("a message in time")
            .expect("not closed");
        if m["type"] == "notice" {
            out.push(m["notice"]["id"].as_i64().unwrap());
        }
    }
    out
}

#[tokio::test]
async fn the_stream_needs_a_device_token_and_never_carries_a_foreign_notice() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    // A session token is not a device token.
    assert!(open(addr, &alice, None).await.is_err());
    assert!(open(addr, "nonsense", None).await.is_err());
    let (_, tok_a) = device_token(&w, &alice).await;
    let (_, tok_b) = device_token(&w, &bob).await;

    let b0 = add(&repo, &hub, w.bob, NotifyEvent::IssueResolved);
    let a0 = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    let mut sa = open(addr, &tok_a, Some(0)).await.unwrap();
    let welcome = next(&mut sa, 5).await.unwrap().unwrap();
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(notice_ids(&mut sa, 1).await, [a0]);
    // Live: bob's new notice never arrives on alice's socket; her own does.
    let b1 = add(&repo, &hub, w.bob, NotifyEvent::NewAlbum);
    let a1 = add(&repo, &hub, w.alice, NotifyEvent::RequestAvailable);
    assert_eq!(notice_ids(&mut sa, 1).await, [a1]);
    // Nothing else was queued for alice (bob's notices were never sent).
    while let Some(m) = next(&mut sa, 1).await {
        assert_ne!(
            m.unwrap()["type"],
            "notice",
            "a foreign or repeated notice arrived"
        );
    }
    // Bob's own socket gets exactly his.
    let mut sb = open(addr, &tok_b, Some(0)).await.unwrap();
    assert_eq!(notice_ids(&mut sb, 2).await, [b0, b1]);
}

#[tokio::test]
async fn reconnecting_with_after_loses_nothing() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    let (_, tok) = device_token(&w, &alice).await;

    let mut ws = open(addr, &tok, None).await.unwrap();
    assert_eq!(next(&mut ws, 5).await.unwrap().unwrap()["type"], "welcome");
    let n1 = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    let n2 = add(&repo, &hub, w.alice, NotifyEvent::RequestAvailable);
    assert_eq!(notice_ids(&mut ws, 2).await, [n1, n2]);
    drop(ws);
    // While the client is away three more arrive (their wake-ups reach nobody).
    let n3 = add(&repo, &hub, w.alice, NotifyEvent::NewAlbum);
    let n4 = add(&repo, &hub, w.alice, NotifyEvent::IssueResolved);
    let n5 = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    // Reconnect from the last id seen: exactly the missed ones, once, in order.
    let mut ws = open(addr, &tok, Some(n2)).await.unwrap();
    assert_eq!(notice_ids(&mut ws, 3).await, [n3, n4, n5]);
    while let Some(m) = next(&mut ws, 1).await {
        assert_ne!(m.unwrap()["type"], "notice", "repeated notice");
    }
}

#[tokio::test]
async fn the_stream_beats_and_ends_when_its_device_is_removed() {
    let mut w = world_with(LiveConfig {
        ping_every: Duration::from_millis(300),
        ..LiveConfig::default()
    });
    with_notices(&mut w);
    let alice = w.login("alice").await;
    let addr = w.serve().await;
    let (dev, tok) = device_token(&w, &alice).await;
    let mut ws = open(addr, &tok, None).await.unwrap();
    assert_eq!(next(&mut ws, 5).await.unwrap().unwrap()["type"], "welcome");
    let beat = next(&mut ws, 5).await.unwrap().unwrap();
    assert_eq!(beat["type"], "heartbeat");
    let r = w
        .send(
            get(&format!("/me/devices/{dev}"))
                .method(Method::DELETE)
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    loop {
        if let Err(code) = next(&mut ws, 5).await.expect("a close in time") {
            assert_eq!(code, Some(4003));
            break;
        }
    }
    // The removed token no longer opens a socket.
    assert!(open(addr, &tok, None).await.is_err());
}

/// Outside a child's hours the stream is silent. It stays open (a close says "device removed" to
/// the app), and what came meanwhile arrives when the hours open again.
#[tokio::test]
async fn the_stream_is_silent_outside_the_childs_hours() {
    use engine_domain::{AccessSchedule, ScheduleDay, UserRepo};
    let mut w = world_with(LiveConfig {
        ping_every: Duration::from_millis(300),
        ..LiveConfig::default()
    });
    let (repo, _) = with_notices(&mut w);
    let hub = w.core.hub().clone();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let addr = w.serve().await;
    let (_, tok_a) = device_token(&w, &alice).await;
    let (_, tok_b) = device_token(&w, &bob).await;
    let hours = |start_minute, end_minute| {
        let mut p = UserRepo::get(&w.repos, w.bob).unwrap().unwrap().policy;
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute,
            end_minute,
        }];
        UserRepo::set_policy(&w.repos, w.bob, p).unwrap();
    };
    // It is 23:13 in Berlin (22:13 UTC).
    hours(7 * 60, 20 * 60);
    let missed = add(&repo, &hub, w.bob, NotifyEvent::NewEpisode);
    let mut kid = open(addr, &tok_b, Some(0)).await.unwrap();
    let mut parent = open(addr, &tok_a, Some(0)).await.unwrap();
    let late = add(&repo, &hub, w.bob, NotifyEvent::NewAlbum);
    let hers = add(&repo, &hub, w.alice, NotifyEvent::NewAlbum);
    assert_eq!(notice_ids(&mut parent, 1).await, [hers]);
    let mut beats = 0;
    while beats < 3 {
        let m = next(&mut kid, 5).await.unwrap().expect("not closed");
        assert_ne!(m["type"], "notice", "a notice in the night");
        beats += usize::from(m["type"] == "heartbeat");
    }
    hours(0, 24 * 60);
    assert_eq!(notice_ids(&mut kid, 2).await, [missed, late]);
}

#[tokio::test]
async fn the_events_socket_tells_only_the_user_a_notice_was_added() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    let mut ws = {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
            .await
            .unwrap();
        use futures_util::SinkExt;
        ws.send(Message::Text(
            json!({"type": "hello", "token": alice, "topics": ["notices"]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        ws
    };
    assert_eq!(next(&mut ws, 5).await.unwrap().unwrap()["type"], "welcome");
    add(&repo, &hub, w.bob, NotifyEvent::NewEpisode);
    let a = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    let m = next(&mut ws, 5).await.unwrap().unwrap();
    assert_eq!(m, json!({"type": "notice_added", "id": a}));
}

fn send_json<'a>(method: Method, uri: &str, token: &'a str, body: Value) -> Req<'a> {
    get(uri).method(method).json(body).token(token)
}

/// An app that is closed has only its device token: it opens what a notice needs and nothing else.
#[tokio::test]
async fn a_device_token_reads_and_confirms_notices_and_opens_nothing_else() {
    use engine_domain::{AccessSchedule, ScheduleDay, UserRepo};
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let hub = w.core.hub().clone();
    let r = w
        .send(send_json(
            Method::POST,
            "/me/devices",
            &bob,
            json!({"platform": "ios", "app": "ios-player", "name": "iPhone", "lang": "de-AT"}),
        ))
        .await
        .json();
    let (dev, tok) = (
        r["id"].as_str().unwrap().to_owned(),
        r["token"].as_str().unwrap().to_owned(),
    );
    assert_eq!((&r["lang"], &r["push"]), (&json!("de-AT"), &json!(false)));
    let mine = add(&repo, &hub, w.bob, NotifyEvent::RequestAvailable);
    let foreign = add(&repo, &hub, w.alice, NotifyEvent::RequestAvailable);

    // The receipt of one pushed notice; an unknown or foreign one is 404.
    let ack = |id: i64| send_json(Method::POST, "/me/notices/ack", &tok, json!({"id": id}));
    assert_eq!(w.send(ack(foreign)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(w.send(ack(mine)).await.status, StatusCode::OK);
    let r = w.send(get("/me/devices/self").token(&tok)).await.json();
    assert_eq!((&r["id"], &r["deliveredUpto"]), (&json!(dev), &json!(mine)));

    // The list in the words of this phone, whatever the request asks for.
    let r = w
        .send(
            get("/me/notices")
                .token(&tok)
                .header("accept-language", "en"),
        )
        .await
        .json();
    assert_eq!(r["notices"][0]["text"]["title"], "„Dune“ ist jetzt da");
    assert_eq!(r["notices"].as_array().unwrap().len(), 1);
    let r = w
        .send(send_json(
            Method::POST,
            "/me/notices/read",
            &tok,
            json!({"ids": [mine]}),
        ))
        .await;
    assert_eq!(r.json()["unread"], 0);

    for path in [
        "/me",
        "/me/devices",
        "/me/notice-settings",
        "/libraries",
        "/home",
        "/items",
        "/sync",
    ] {
        let r = w.send(get(path).token(&tok)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let r = w
        .send(send_json(Method::POST, "/me/notices/test", &tok, json!({})))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // Alice has no installation behind her sign-in, and bob's is not hers to change.
    let r = w.send(get("/me/devices/self").token(&alice)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let uri = format!("/me/devices/{dev}");
    let r = w
        .send(send_json(Method::PUT, &uri, &alice, json!({"lang": "en"})))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Outside bob's hours the phone may only confirm; away from home not even that, when he may
    // not use the server from there.
    let policy = |f: &dyn Fn(&mut engine_domain::Policy)| {
        let mut p = UserRepo::get(&w.repos, w.bob).unwrap().unwrap().policy;
        f(&mut p);
        UserRepo::set_policy(&w.repos, w.bob, p).unwrap();
    };
    policy(&|p| {
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 2,
            end_minute: 1,
        }];
    });
    let list = || get("/me/notices").token(&tok);
    assert_eq!(w.send(list()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.send(ack(mine)).await.status, StatusCode::OK);
    policy(&|p| p.access_schedules.clear());
    assert_eq!(w.send(list()).await.status, StatusCode::OK);
    policy(&|p| p.enable_remote_access = false);
    assert_eq!(w.send(list()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.send(ack(mine)).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_phone_hands_over_its_relay_handle_and_takes_it_back() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let bob = w.login("bob").await;
    let (dev, tok) = device_token(&w, &bob).await;
    let uri = format!("/me/devices/{dev}");
    let put = |body: Value| w.send(send_json(Method::PUT, &uri, &bob, body));
    let key = "Sl2dqdrOZIrA_vYCS6YgCqWWVGQF2ViuvsUlEmgdsyM";
    for bad in [
        json!({"apns": {"device": "", "pub": key}}),
        json!({"apns": {"device": "x".repeat(2_000), "pub": key}}),
        json!({"apns": {"device": "h", "pub": "short"}}),
        json!({"apns": {"device": "h", "pub": key, "token": "apple"}}),
        json!({"apns": {"device": "h"}}),
        json!({"other": 1}),
    ] {
        assert_eq!(
            put(bad.clone()).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    // The device token alone does not redirect somebody's notices.
    let r = w
        .send(send_json(Method::PUT, &uri, &tok, json!({"apns": null})))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = put(json!({"apns": {"device": "handle", "pub": key}})).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["push"], true);
    assert!(!r.json().to_string().contains("handle"));
    let stored = repo.devices(w.bob).unwrap()[0].push.clone().unwrap();
    assert_eq!(
        (stored.handle.as_str(), stored.key.as_str()),
        ("handle", key)
    );
    // Only the language: the handle stays.
    let r = put(json!({"lang": "en"})).await.json();
    assert_eq!((&r["push"], &r["lang"]), (&json!(true), &json!("en")));
    let r = put(json!({"apns": null})).await.json();
    assert_eq!(r["push"], false);

    // Signing in with the same phone again replaces the installation, never doubles it.
    let (again, _) = device_token(&w, &bob).await;
    assert_ne!(again, dev);
    let r = w.send(get("/me/devices").token(&bob)).await.json();
    assert_eq!(r["devices"].as_array().unwrap().len(), 1);
    assert_eq!(
        w.send(get("/me/notices").token(&tok)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_test_notice_comes_once_in_ten_seconds_and_an_api_key_gets_no_notices() {
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let test = || w.send(get("/me/notices/test").method(Method::POST).token(&alice));
    let r = test().await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["alert"], true);
    assert_eq!(test().await.status, StatusCode::TOO_MANY_REQUESTS);
    let rows = repo.list_recent(w.alice, 9).unwrap();
    assert_eq!((rows.len(), rows[0].event), (1, NotifyEvent::Test));

    let made = w
        .send(send_json(
            Method::POST,
            "/admin/api-keys",
            &root,
            json!({"name": "Radarr"}),
        ))
        .await
        .json();
    let r = w
        .send(send_json(
            Method::POST,
            "/me/devices",
            made["key"].as_str().unwrap(),
            json!({"platform": "ios", "app": "ios-player", "name": "x"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn only_an_administrator_changes_the_notice_relay() {
    let mut w = world();
    with_notices(&mut w);
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let uri = "/admin/notice-relay";
    assert_eq!(
        w.send(get(uri).token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
    let put = |t, b| w.send(send_json(Method::PUT, uri, t, b));
    let r = put(&alice, json!({"enabled": false})).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get(uri).token(&root)).await.json();
    assert_eq!(r["enabled"], true);
    for bad in [
        "http://relay.example/x",
        "ftp://a",
        "https://me:pw@relay.example",
        "nonsense",
    ] {
        let r = put(&root, json!({"url": bad})).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let r = put(
        &root,
        json!({"enabled": false, "url": "https://relay.example/x/"}),
    )
    .await
    .json();
    assert_eq!(
        (&r["enabled"], &r["url"], &r["state"]),
        (
            &json!(false),
            &json!("https://relay.example/x"),
            &json!("off")
        )
    );
    let r = put(&root, json!({"enabled": true, "url": ""})).await.json();
    assert_eq!(r["url"], engine_notify::DEFAULT_RELAY_URL);
}

/// The app that is open has a notice as soon as it says so on the events socket, and the stream
/// takes the same word.
#[tokio::test]
async fn an_open_app_confirms_on_its_socket() {
    use futures_util::SinkExt;
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    let (_, tok) = device_token(&w, &alice).await;
    let upto = || repo.devices(w.alice).unwrap()[0].delivered_upto;
    let reached = async |id: i64| {
        for _ in 0..100 {
            if upto() == id {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no receipt for {id}: {}", upto());
    };
    let say = |v: Value| Message::Text(v.to_string().into());

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
        .await
        .unwrap();
    ws.send(say(
        json!({"type": "hello", "token": alice, "topics": ["notices"]}),
    ))
    .await
    .unwrap();
    assert_eq!(next(&mut ws, 5).await.unwrap().unwrap()["type"], "welcome");
    let a = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
    assert_eq!(next(&mut ws, 5).await.unwrap().unwrap()["id"], a);
    ws.send(say(json!({"type": "ack", "id": a}))).await.unwrap();
    reached(a).await;

    let mut stream = open(addr, &tok, Some(a)).await.unwrap();
    assert_eq!(
        next(&mut stream, 5).await.unwrap().unwrap()["type"],
        "welcome"
    );
    let b = add(&repo, &hub, w.alice, NotifyEvent::NewAlbum);
    assert_eq!(notice_ids(&mut stream, 1).await, [b]);
    stream
        .send(say(json!({"type": "ack", "id": b})))
        .await
        .unwrap();
    reached(b).await;
}

/// A short page confirms what it held, not the older ones it left out.
#[tokio::test]
async fn a_short_page_confirms_only_what_it_held() {
    use engine_domain::notice::DevicePush;
    let mut w = world();
    let (repo, _) = with_notices(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let (dev, tok) = device_token(&w, &alice).await;
    let push = DevicePush {
        handle: "h".into(),
        key: "k".into(),
        set_at: 1,
    };
    let dev: Id = dev.parse().unwrap();
    repo.set_device_push(w.alice, dev, Some(&push)).unwrap();
    let ids: Vec<i64> = (0..4)
        .map(|_| {
            let id = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
            repo.queue_push(w.alice, id, 1, 1).unwrap();
            id
        })
        .collect();
    let waiting = || -> Vec<i64> { repo.pushes().iter().map(|p| p.0).collect() };
    w.send(get("/me/notices?limit=1").token(&tok)).await;
    assert_eq!(waiting(), ids[..3]);
    let uri = format!("/me/notices?after={}&limit=1", ids[0]);
    w.send(get(&uri).token(&tok)).await;
    assert_eq!(waiting(), [ids[0], ids[2]]);
    w.send(get("/me/notices").token(&tok)).await;
    assert!(waiting().is_empty());
}

/// Facts and a repository whose answers a test holds back or changes.
#[derive(Default)]
struct Rules {
    /// Notices whose title is closed.
    closed: std::sync::Mutex<std::collections::HashSet<i64>>,
    /// How long the question takes.
    slow_ms: std::sync::atomic::AtomicU64,
}
struct Asked(Arc<Rules>);
impl NoticeFacts for Asked {
    fn open_titles(&self, _: Id, titles: &[Id]) -> std::collections::HashSet<Id> {
        titles.iter().copied().collect()
    }
    fn may_see(&self, _: Id, rows: &[engine_domain::notice::Notice]) -> Vec<bool> {
        let ms = self.0.slow_ms.load(std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(ms));
        let closed = self.0.closed.lock().unwrap();
        rows.iter().map(|n| !closed.contains(&n.id)).collect()
    }
}

fn with_rules(w: &mut World) -> (FakeNotices, Arc<Rules>) {
    let (repo, rules) = (FakeNotices::new(), Arc::new(Rules::default()));
    let n = Notices::new(NoticesConfig {
        repo: Arc::new(repo.clone()),
        lookup: Arc::new(Nothing),
        facts: Arc::new(Asked(Arc::clone(&rules))),
        sink: Arc::new(w.core.hub().clone()),
        clock: Arc::new(|| 5_000),
        quiet: Duration::from_millis(10),
    });
    w.app = w.app.clone().layer(Extension(n));
    (repo, rules)
}

fn say(v: &Value) -> Message {
    Message::Text(v.to_string().into())
}

/// A page that takes longer than what counts as fresh still arrives, all of it, and meanwhile the
/// socket is alive: it beats and answers.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_database_still_delivers() {
    use futures_util::SinkExt;
    let mut w = world_with(LiveConfig {
        ping_every: Duration::from_millis(300),
        ..LiveConfig::default()
    });
    let (repo, rules) = with_rules(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    let (_, tok) = device_token(&w, &alice).await;
    let ids: Vec<i64> = (0..3)
        .map(|_| add(&repo, &hub, w.alice, NotifyEvent::NewEpisode))
        .collect();
    rules
        .slow_ms
        .store(1_500, std::sync::atomic::Ordering::SeqCst);
    let mut ws = open(addr, &tok, Some(0)).await.unwrap();
    ws.send(say(&json!({"type": "ping"}))).await.unwrap();
    let mut before = Vec::new();
    let first = loop {
        let m = next(&mut ws, 8).await.expect("in time").expect("open");
        if m["type"] == "notice" {
            break m["notice"]["id"].as_i64().unwrap();
        }
        before.push(m["type"].as_str().unwrap().to_owned());
    };
    assert_eq!(first, ids[0]);
    for kind in ["heartbeat", "pong"] {
        assert!(before.iter().any(|k| k == kind), "{kind}: {before:?}");
    }
    assert_eq!(notice_ids(&mut ws, 2).await, ids[1..]);
}

/// The other end takes nothing for a while: what was read before that is asked again, so a title
/// that closed meanwhile does not go out.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_that_got_old_is_asked_again() {
    let mut w = world();
    let (repo, rules) = with_rules(&mut w);
    let alice = w.login("alice").await;
    let addr = w.serve().await;
    let (_, tok) = device_token(&w, &alice).await;
    // Far more than the sockets hold back.
    let ids: Vec<i64> = (0..20)
        .map(|_| {
            repo.insert(&NewNotice {
                user_id: w.alice,
                event: NotifyEvent::NewEpisode,
                item_id: None,
                request_id: None,
                issue_id: None,
                args: json!({"title": "x".repeat(2_000_000)}),
                created_at: 100,
            })
            .unwrap()
            .unwrap()
            .id
        })
        .collect();
    let mut ws = open(addr, &tok, Some(0)).await.unwrap();
    assert_eq!(notice_ids(&mut ws, 1).await, ids[..1]);
    tokio::time::sleep(Duration::from_millis(500)).await;
    rules.closed.lock().unwrap().extend(&ids[1..]);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let mut got = 1;
    while let Some(m) = next(&mut ws, 3).await {
        got += usize::from(m.unwrap()["type"] == "notice");
    }
    assert!((1..20).contains(&got), "{got} of 20 came");
}

/// A notice was hidden when its neighbours came. A receipt on a socket does not speak for it, and
/// once its title opens it comes, on the same stream and on the next one.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_notice_is_not_lost_behind_the_cursor() {
    use engine_domain::notice::DevicePush;
    use futures_util::SinkExt;
    let mut w = world_with(LiveConfig {
        ping_every: Duration::from_millis(300),
        ..LiveConfig::default()
    });
    let (repo, rules) = with_rules(&mut w);
    let alice = w.login("alice").await;
    let hub = w.core.hub().clone();
    let addr = w.serve().await;
    let (dev, tok) = device_token(&w, &alice).await;
    let push = DevicePush {
        handle: "h".into(),
        key: "k".into(),
        set_at: 1,
    };
    repo.set_device_push(w.alice, dev.parse().unwrap(), Some(&push))
        .unwrap();
    let new = |shut: bool| {
        // Closed before anybody hears of it.
        let next = repo.all().last().map_or(1, |n| n.id + 1);
        if shut {
            rules.closed.lock().unwrap().insert(next);
        }
        let id = add(&repo, &hub, w.alice, NotifyEvent::NewEpisode);
        assert_eq!(id, next);
        repo.queue_push(w.alice, id, 1, 1).unwrap();
        id
    };
    let waiting = || -> Vec<i64> { repo.pushes().iter().map(|p| p.0).collect() };
    let left = async |want: Vec<i64>| {
        for _ in 0..150 {
            if waiting() == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{:?} wait, not {want:?}", waiting());
    };
    let open_title = |id: i64| rules.closed.lock().unwrap().remove(&id);

    // The events socket.
    let (mut ev, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
        .await
        .unwrap();
    ev.send(say(
        &json!({"type": "hello", "token": alice, "topics": ["notices"]}),
    ))
    .await
    .unwrap();
    assert_eq!(next(&mut ev, 5).await.unwrap().unwrap()["type"], "welcome");
    let (a, hid, b) = (new(false), new(true), new(false));
    for want in [a, b] {
        let m = loop {
            let m = next(&mut ev, 5).await.unwrap().unwrap();
            if m["type"] == "notice_added" {
                break m;
            }
        };
        assert_eq!(m["id"], want);
    }
    ev.send(say(&json!({"type": "ack", "id": b})))
        .await
        .unwrap();
    left(vec![hid]).await;

    // The stream, from a cursor that is already past the hidden one.
    let mut ws = open(addr, &tok, Some(b)).await.unwrap();
    let c = new(false);
    assert_eq!(notice_ids(&mut ws, 1).await, [c]);
    ws.send(say(&json!({"type": "ack", "id": c})))
        .await
        .unwrap();
    left(vec![hid]).await;
    open_title(hid);
    assert_eq!(notice_ids(&mut ws, 1).await, [hid], "on the same stream");
    ws.send(say(&json!({"type": "ack", "id": hid})))
        .await
        .unwrap();
    left(vec![]).await;

    // Hidden while one stream passed it, opened while none was there.
    let (hid, d) = (new(true), new(false));
    assert_eq!(notice_ids(&mut ws, 1).await, [d]);
    ws.send(say(&json!({"type": "ack", "id": d})))
        .await
        .unwrap();
    left(vec![hid]).await;
    drop(ws);
    open_title(hid);
    let mut ws = open(addr, &tok, Some(d)).await.unwrap();
    assert_eq!(notice_ids(&mut ws, 1).await, [hid], "on the next stream");
    // Once, not with every beat.
    let quiet = tokio::time::Instant::now() + Duration::from_secs(1);
    while let Ok(m) = tokio::time::timeout_at(quiet, next(&mut ws, 5)).await {
        assert_ne!(m.unwrap().unwrap()["type"], "notice");
    }
}
