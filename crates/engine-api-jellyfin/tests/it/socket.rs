//! The Jellyfin `/socket`: token required, no Origin check, keep-alive, connection limit.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn serve(w: &common::World) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn req(addr: std::net::SocketAddr, query: &str, origin: Option<&str>) -> impl IntoClientRequest {
    let mut r = format!("ws://{addr}/socket{query}")
        .into_client_request()
        .unwrap();
    if let Some(o) = origin {
        r.headers_mut().insert("origin", o.parse().unwrap());
    }
    r
}

async fn next_json<S>(ws: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("a message in time")
        .expect("open")
        .expect("ok");
    match m {
        Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
        other => panic!("unexpected {other:?}"),
    }
}

// (g)
#[tokio::test]
async fn token_is_required() {
    let w = common::world();
    let addr = serve(&w).await;
    assert!(
        tokio_tungstenite::connect_async(req(addr, "", None))
            .await
            .is_err()
    );
    assert!(
        tokio_tungstenite::connect_async(req(addr, "?api_key=wrong", None))
            .await
            .is_err()
    );
}

// (h) + (i)
#[tokio::test]
async fn foreign_origin_is_accepted_and_keepalive_works() {
    let w = common::world();
    let token = w.login("alice").await;
    let addr = serve(&w).await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, Some("https://evil.example")))
        .await
        .expect("a foreign Origin is not refused");
    let first = next_json(&mut ws).await;
    assert_eq!(first["MessageType"], "ForceKeepAlive");
    ws.send(Message::Text(
        json!({"MessageType": "KeepAlive"}).to_string().into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "KeepAlive");
}

/// The browser sends its session cookie by itself, for whatever page asks; only a key the client puts in the address opens
/// the socket. (Own origin or foreign: the web UI uses the v1 `/events`.)
#[tokio::test]
async fn the_session_cookie_alone_opens_no_socket() {
    let w = common::world();
    let token = w.login("alice").await;
    let addr = serve(&w).await;
    let with_cookie = |query: &str| {
        let mut r = req(addr, query, Some("https://evil.example"))
            .into_client_request()
            .unwrap();
        let cookie = format!("swiftly_session={token}");
        r.headers_mut().insert("cookie", cookie.parse().unwrap());
        r
    };
    let refused = tokio_tungstenite::connect_async(with_cookie("")).await;
    match refused {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status(), 401),
        other => panic!("the cookie opened the socket: {other:?}"),
    }
    let key = format!("?api_key={token}&deviceId=dev-1");
    let (mut ws, _) = tokio_tungstenite::connect_async(with_cookie(&key))
        .await
        .expect("the key opens it as before");
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
}

// the 11th socket of a user is refused
#[tokio::test]
async fn eleventh_socket_per_user_is_refused() {
    let w = common::world();
    let token = w.login("alice").await;
    let addr = serve(&w).await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let mut open = Vec::new();
    for _ in 0..10 {
        let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, None))
            .await
            .unwrap();
        assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
        open.push(ws);
    }
    match tokio_tungstenite::connect_async(req(addr, &q, None)).await {
        Err(_) => {}
        Ok((mut ws, _)) => {
            let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap();
            assert!(
                matches!(m, Some(Ok(Message::Close(_))) | Some(Err(_)) | None),
                "11th socket stayed open: {m:?}"
            );
        }
    }
}

async fn open_as(
    w: &common::World,
    addr: std::net::SocketAddr,
    user: &str,
) -> impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin + use<> {
    let token = w.login(user).await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
    ws
}

/// Like `serve`, with a short debounce so the test need not wait 5 s.
async fn serve_fast(w: &common::World) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = engine_api_jellyfin::router_with_socket(
        w.core.clone(),
        Duration::from_secs(30),
        engine_api_jellyfin::SocketConfig {
            library_debounce: Duration::from_millis(200),
            ..Default::default()
        },
    );
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

// (j) LibraryChanged arrives after a scan, filtered by what the user may see
#[tokio::test]
async fn library_changed_is_filtered_by_visibility() {
    use engine_domain::{Event, EventSink};
    let w = common::world();
    let addr = serve_fast(&w).await;
    let mut alice = open_as(&w, addr, "alice").await;
    let mut bob = open_as(&w, addr, "bob").await;
    w.core.hub().emit(Event::LibraryChanged {
        added: vec![w.movie, w.secret_movie],
        removed: vec![],
        updated: vec![],
    });
    let a = next_json(&mut alice).await;
    assert_eq!(a["MessageType"], "LibraryChanged");
    let added = a["Data"]["ItemsAdded"].as_array().unwrap();
    assert_eq!(added.len(), 2, "alice sees both: {a}");
    let b = next_json(&mut bob).await;
    assert_eq!(b["MessageType"], "LibraryChanged");
    let added = b["Data"]["ItemsAdded"].to_string();
    assert!(added.contains(&w.movie.to_string()), "{b}");
    assert!(
        !added.contains(&w.secret_movie.to_string()),
        "bob must not hear of the hidden item: {b}"
    );
    // only hidden ids: bob gets no message at all
    w.core.hub().emit(Event::LibraryChanged {
        added: vec![],
        removed: vec![],
        updated: vec![w.secret_movie],
    });
    let m = tokio::time::timeout(Duration::from_millis(1500), bob.next()).await;
    assert!(m.is_err(), "unexpected message for bob: {m:?}");
    assert_eq!(next_json(&mut alice).await["MessageType"], "LibraryChanged");
}

// (k) UserDataChanged only reaches its own user
#[tokio::test]
async fn user_data_changed_reaches_only_its_own_user() {
    use engine_domain::{Event, EventSink};
    let w = common::world();
    let addr = serve(&w).await;
    let mut alice = open_as(&w, addr, "alice").await;
    let mut bob = open_as(&w, addr, "bob").await;
    w.core.hub().emit(Event::UserDataChanged {
        user: w.alice,
        item: w.movie,
        below: false,
    });
    let a = next_json(&mut alice).await;
    assert_eq!(a["MessageType"], "UserDataChanged");
    assert_eq!(a["Data"]["UserId"], w.alice.to_string());
    let m = tokio::time::timeout(Duration::from_millis(1500), bob.next()).await;
    assert!(m.is_err(), "bob heard alice's play state: {m:?}");
}

// A list that is already on screen follows the message alone: an episode brings its season and its
// series with the new counts, a whole series brings its seasons and episodes too.
#[tokio::test]
async fn a_played_mark_tells_every_level_it_changes() {
    let w = common::world();
    let addr = serve(&w).await;
    let token = w.login("alice").await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");

    let mut mark = async |method: axum::http::Method, id: engine_domain::Id| {
        let r = w
            .send(
                common::get(&format!("/UserPlayedItems/{id}"))
                    .method(method)
                    .token(&token),
            )
            .await;
        assert_eq!(r.status, 200);
        let m = next_json(&mut ws).await;
        assert_eq!(m["MessageType"], "UserDataChanged");
        let list = m["Data"]["UserDataList"].as_array().unwrap().clone();
        assert_eq!(list[0]["ItemId"], id.to_string(), "the marked item leads");
        list.into_iter()
            .map(|d| {
                let id = d["ItemId"].as_str().unwrap().to_owned();
                (id, (d["Played"].clone(), d["UnplayedItemCount"].clone()))
            })
            .collect::<std::collections::HashMap<_, _>>()
    };
    let (series, season) = (w.series.to_string(), w.season1.to_string());
    let (ep1, ep2) = (w.ep1.to_string(), w.ep2.to_string());

    let m = mark(axum::http::Method::POST, w.ep1).await;
    assert_eq!(m.len(), 3, "{m:?}");
    assert_eq!(m[&ep1].0, true);
    assert_eq!(m[&season], (json!(false), json!(1)));
    assert_eq!(m[&series], (json!(false), json!(1)));

    let m = mark(axum::http::Method::POST, w.series).await;
    assert_eq!(m.len(), 4, "{m:?}");
    assert_eq!(m[&series], (json!(true), json!(0)));
    assert_eq!(m[&season], (json!(true), json!(0)));
    assert_eq!((&m[&ep1].0, &m[&ep2].0), (&json!(true), &json!(true)));

    let m = mark(axum::http::Method::DELETE, w.series).await;
    assert_eq!(m.len(), 4, "{m:?}");
    assert_eq!(m[&series], (json!(false), json!(2)));
    assert_eq!(m[&season], (json!(false), json!(2)));
    assert_eq!((&m[&ep1].0, &m[&ep2].0), (&json!(false), &json!(false)));
}

// A series with more episodes than one page: its seasons are still told.
#[tokio::test]
async fn a_very_long_series_tells_its_seasons_too() {
    use engine_domain::{ItemKind, ItemRepo, Numbers, ParentRef};
    let w = common::world();
    let lib = w.lib_shows;
    let more = (0..1100)
        .map(|n| {
            common::item(
                lib,
                ItemKind::Episode,
                &format!("A {n:04}"),
                &format!("series:1:s1x{n}"),
                Some(ParentRef::Existing(w.season1)),
                Some(Numbers {
                    season: Some(1),
                    episode: Some(n + 10),
                    ..Numbers::default()
                }),
                vec![],
            )
        })
        .collect();
    ItemRepo::upsert_batch(&w.repos, more).unwrap();
    let token = w.login("alice").await;
    let me = w.core.authenticate(&token, None).unwrap();
    let ids: Vec<_> = w
        .core
        .changed_user_data(&me, w.series, true)
        .unwrap()
        .iter()
        .map(|v| v.row.id)
        .collect();
    assert_eq!(ids[0], w.series);
    assert!(ids.contains(&w.season1), "{}", ids.len());
    assert_eq!(ids.len(), 1002);
}

async fn library_changed(
    ws: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
) -> Value {
    for _ in 0..2000 {
        let v = next_json(ws).await;
        if v["MessageType"] == "LibraryChanged" {
            return v;
        }
    }
    panic!("no LibraryChanged");
}

// a removed id is never sent (it can not be checked): the client refreshes its own libraries
#[tokio::test]
async fn removals_become_a_refresh_without_ids() {
    use engine_domain::{Event, EventSink};
    let w = common::world();
    let addr = serve_fast(&w).await;
    let mut bob = open_as(&w, addr, "bob").await;
    w.core.hub().emit(Event::LibraryChanged {
        added: vec![],
        removed: vec![w.secret_movie],
        updated: vec![],
    });
    let m = library_changed(&mut bob).await;
    assert!(!m.to_string().contains(&w.secret_movie.to_string()), "{m}");
    assert_eq!(m["Data"]["ItemsRemoved"].as_array().unwrap().len(), 0);
    let folders = m["Data"]["CollectionFolders"].to_string();
    assert!(folders.contains(&w.lib_movies.to_string()), "{m}");
    assert!(
        !folders.contains(&w.lib_private.to_string()),
        "bob must not hear of the private library: {m}"
    );
}

// events lost to a slow reader become a refresh
#[tokio::test]
async fn lagged_events_become_a_refresh() {
    use engine_domain::{Event, EventSink};
    let w = common::world();
    let addr = serve_fast(&w).await;
    let mut alice = open_as(&w, addr, "alice").await;
    for _ in 0..1000 {
        w.core.hub().emit(Event::UserDataChanged {
            user: w.alice,
            item: w.movie,
            below: false,
        });
    }
    let m = library_changed(&mut alice).await;
    assert!(
        !m["Data"]["CollectionFolders"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{m}"
    );
}

// more than 5000 pending ids: no list, a refresh
#[tokio::test]
async fn too_many_pending_ids_become_a_refresh() {
    use engine_domain::{Event, EventSink, Id};
    let w = common::world();
    let addr = serve_fast(&w).await;
    let mut alice = open_as(&w, addr, "alice").await;
    let many: Vec<Id> = (0..6000u32)
        .map(|i| {
            let mut b = [0u8; 16];
            b[..4].copy_from_slice(&i.to_be_bytes());
            Id::from_bytes(b)
        })
        .collect();
    w.core.hub().emit(Event::LibraryChanged {
        added: many,
        removed: vec![],
        updated: vec![],
    });
    let m = library_changed(&mut alice).await;
    assert_eq!(m["Data"]["ItemsAdded"].as_array().unwrap().len(), 0);
    assert!(
        !m["Data"]["CollectionFolders"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

// binary frames are not part of the protocol
#[tokio::test]
async fn a_binary_frame_closes_the_socket() {
    let w = common::world();
    let addr = serve(&w).await;
    let token = w.login("alice").await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
    ws.send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(end.is_ok(), "the socket stayed open");
}

async fn serve_from(w: &common::World, ip: [u8; 4]) -> std::net::SocketAddr {
    use axum::middleware::{self, Next};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = w.app.clone().layer(middleware::from_fn(
        move |mut req: axum::extract::Request, next: Next| async move {
            req.extensions_mut()
                .insert(engine_api_jellyfin::TestPeer(std::net::IpAddr::from(ip)));
            next.run(req).await
        },
    ));
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    addr
}

fn set(w: &common::World, f: impl FnOnce(&mut engine_domain::Policy)) {
    use engine_domain::UserRepo;
    let mut p = UserRepo::get(&w.repos, w.bob).unwrap().unwrap().policy;
    f(&mut p);
    UserRepo::set_policy(&w.repos, w.bob, p).unwrap();
}

// remote access, device list and schedule on the socket upgrade
#[tokio::test]
async fn socket_obeys_remote_access_the_device_list_and_the_schedule() {
    use engine_domain::{AccessSchedule, ScheduleDay};
    let w = common::world();
    let token = w.login("bob").await;
    let lan = serve_from(&w, [192, 168, 1, 20]).await;
    let wan = serve_from(&w, [8, 8, 8, 8]).await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    set(&w, |p| p.enable_remote_access = false);
    assert!(
        tokio_tungstenite::connect_async(req(wan, &q, None))
            .await
            .is_err()
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req(lan, &q, None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
    set(&w, |p| {
        p.enable_remote_access = true;
        p.enable_all_devices = false;
        p.enabled_devices = vec!["other".into()];
    });
    assert!(
        tokio_tungstenite::connect_async(req(lan, &q, None))
            .await
            .is_err()
    );
    // schedule: outside the hours sign-in and the socket are refused
    set(&w, |p| {
        p.enabled_devices = vec!["dev-1".into()];
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 0,
            end_minute: 0,
        }];
    });
    let r = w
        .send(
            common::get_dev("/Users/AuthenticateByName", "dev-1")
                .method(axum::http::Method::POST)
                .json(json!({"Username": "bob", "Pw": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, axum::http::StatusCode::FORBIDDEN);
    assert!(
        tokio_tungstenite::connect_async(req(lan, &q, None))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_socket_ends_with_the_window() {
    use engine_domain::{AccessSchedule, ScheduleDay};
    let w = common::world();
    // The test clock is Tuesday 23:13 in Berlin.
    set(&w, |p| {
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Tuesday,
            start_minute: 23 * 60,
            end_minute: 23 * 60 + 30,
        }];
    });
    let token = w.login("bob").await;
    let addr = serve(&w).await;
    let q = ["?api_key=", token.as_str(), "&deviceId=dev-1"].concat();
    let (mut ws, _) = tokio_tungstenite::connect_async(req(addr, &q, None))
        .await
        .unwrap();
    assert_eq!(next_json(&mut ws).await["MessageType"], "ForceKeepAlive");
    w.clock
        .fetch_add(60 * 60_000, std::sync::atomic::Ordering::SeqCst);
    w.core.sweep();
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = ws.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the open socket ends");
    assert!(
        tokio_tungstenite::connect_async(req(addr, &q, None))
            .await
            .is_err()
    );
}
