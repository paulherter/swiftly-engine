//! Audit findings for m4b: revocation windows (SEC-10), API keys, policy changes, per-user caps.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::{World, get, world};
use engine_domain::{Id, Policy};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn open(addr: std::net::SocketAddr, token: &str) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
        .await
        .unwrap();
    ws.send(Message::Text(
        json!({"type": "hello", "token": token}).to_string().into(),
    ))
    .await
    .unwrap();
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("welcome")
            .unwrap()
            .unwrap();
        if matches!(&m, Message::Text(t) if t.contains("welcome")) {
            return ws;
        }
    }
}

async fn close_code(ws: &mut Ws) -> Option<u16> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(f))) => return f.map(|f| u16::from(f.code)),
                Some(Ok(_)) => {}
                _ => return None,
            }
        }
    })
    .await
    .expect("closed in time")
}

async fn plan_url(w: &World, token: &str) -> String {
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(token)
                .json(json!({"itemId": w.movie.to_string(), "capabilities": {
                    "containers": ["matroska"], "videoCodecs": ["h264"], "audioCodecs": ["eac3"],
                    "subtitles": [], "hdr": false, "dv": false}})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()["url"]
        .as_str()
        .unwrap()
        .replacen("/swiftly/v1", "", 1)
}

// 1: a session that signed in before the revoke can neither register a socket nor a play session
#[tokio::test]
async fn a_session_revoked_in_between_cannot_register_anything() {
    let w = world();
    let t = w.login_on("alice", "dev-2").await;
    let stale = w.session(&t);
    w.core.logout(&stale).unwrap();
    assert!(
        w.core.register_socket(&stale).is_err(),
        "socket after revoke"
    );
    assert_eq!(w.core.hub().socket_count(), 0);
    assert!(
        w.core.prepare_play(&stale, w.movie, None).is_err(),
        "play session after revoke"
    );
    // password change and device delete take the same order
    let t2 = w.login_on("alice", "dev-3").await;
    let keep = w.session(&w.login_on("alice", "dev-1").await);
    let stale2 = w.session(&t2);
    w.core
        .change_password(
            &keep,
            w.alice,
            Some("secret-pass"),
            "another-secret-1",
            false,
        )
        .unwrap();
    assert!(w.core.register_socket(&stale2).is_err());
    assert!(w.core.prepare_play(&stale2, w.movie, None).is_err());
}

// 2: deleting an API key ends its sockets and signed URLs
#[tokio::test]
async fn deleting_an_api_key_closes_its_sockets_and_urls() {
    let w = world();
    let root = w.session(&w.login("root").await);
    let (_, key) = w.core.create_api_key(&root, "tool").unwrap();
    let key = key.expose().to_owned();
    let addr = w.serve().await;
    let mut ws = open(addr, &key).await;
    let url = plan_url(&w, &key).await;
    assert_eq!(w.send(get(&url)).await.status, StatusCode::OK);
    w.core.delete_api_key(&root, &key).unwrap();
    assert_eq!(close_code(&mut ws).await, Some(4003));
    assert_eq!(w.send(get(&url)).await.status, StatusCode::UNAUTHORIZED);
}

// 3: a policy change closes that user's sockets, other users keep theirs
#[tokio::test]
async fn a_policy_change_closes_that_users_sockets() {
    let w = world();
    let root = w.session(&w.login("root").await);
    let bob = w.login("bob").await;
    let alice = w.login("alice").await;
    let addr = w.serve().await;
    let mut ws_bob = open(addr, &bob).await;
    let mut ws_alice = open(addr, &alice).await;
    let same = w.core.user(&root, w.bob).unwrap().policy;
    w.core.set_policy(&root, w.bob, same).unwrap();
    let quiet = tokio::time::timeout(Duration::from_millis(300), ws_bob.next()).await;
    assert!(
        !matches!(quiet, Ok(Some(Ok(Message::Close(_))))),
        "an unchanged policy must not close the socket"
    );
    let mut p = w.core.user(&root, w.bob).unwrap().policy;
    p.enabled_folders = vec![w.lib_movies, w.lib_shows];
    w.core.set_policy(&root, w.bob, p).unwrap();
    assert_eq!(close_code(&mut ws_bob).await, Some(4003));
    let alive = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let Some(Ok(Message::Close(_))) | None = ws_alice.next().await {
                return;
            }
        }
    })
    .await;
    assert!(alive.is_err(), "alice's socket must stay");
}

// 5: per-user caps drop the user's own oldest, never another user's
#[tokio::test]
async fn per_user_caps_drop_only_the_own_oldest() {
    let w = world();
    let a = w.session(&w.login("alice").await);
    let b = w.session(&w.login("bob").await);
    let first = w.core.prepare_play(&a, w.movie, None).unwrap().session.id;
    let bobs = w.core.prepare_play(&b, w.movie, None).unwrap().session.id;
    let mut last = String::new();
    for _ in 0..50 {
        w.clock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        last = w.core.prepare_play(&a, w.movie, None).unwrap().session.id;
    }
    assert!(
        w.core.play_session(&a, &first).is_err(),
        "oldest of alice is gone"
    );
    assert!(w.core.play_session(&a, &last).is_ok());
    assert!(w.core.play_session(&b, &bobs).is_ok(), "bob is untouched");

    let caps = |n: u32| swiftly_proto::v1::play::Capabilities {
        max_height: Some(n),
        ..Default::default()
    };
    let ids: Vec<String> = (1..=21)
        .map(|n| w.core.register_capabilities(a.user.id, caps(n)))
        .collect();
    assert!(w.core.capabilities(a.user.id, &ids[0]).is_err());
    assert!(w.core.capabilities(a.user.id, &ids[20]).is_ok());
    assert!(w.core.capabilities(a.user.id, &ids[1]).is_ok());
    // another user cannot use alice's id
    assert!(w.core.capabilities(b.user.id, &ids[20]).is_err());
    let _ = (Id::from_bytes([0; 16]), Policy::default());
}

// 6: sockets waiting for hello are limited in total and per address; 429 before the upgrade
#[tokio::test]
async fn pre_hello_sockets_are_limited() {
    use engine_api_swiftly::LiveConfig;
    let w = common::world_with(LiveConfig {
        pre_hello_per_ip: 2,
        hello_timeout: Duration::from_secs(30),
        ..LiveConfig::default()
    });
    let addr = w.serve().await;
    let url = format!("ws://{addr}/events");
    let a = tokio_tungstenite::connect_async(&url).await.unwrap();
    let _b = tokio_tungstenite::connect_async(&url).await.unwrap();
    match tokio_tungstenite::connect_async(&url).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => {
            assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        }
        other => panic!(
            "third waiting socket was not refused: {:?}",
            other.map(|_| ())
        ),
    }
    // saying hello frees the place
    let token = w.login("alice").await;
    let mut a = a.0;
    a.send(Message::Text(
        json!({"type": "hello", "token": token}).to_string().into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(tokio_tungstenite::connect_async(&url).await.is_ok());
}

#[tokio::test]
async fn pre_hello_total_is_limited() {
    use engine_api_swiftly::LiveConfig;
    let w = common::world_with(LiveConfig {
        pre_hello_total: 1,
        hello_timeout: Duration::from_secs(30),
        ..LiveConfig::default()
    });
    let addr = w.serve().await;
    let url = format!("ws://{addr}/events");
    let _a = tokio_tungstenite::connect_async(&url).await.unwrap();
    assert!(tokio_tungstenite::connect_async(&url).await.is_err());
}

// 9: the best match is not lost behind 100 alphabetical ones; repeated kinds are one query
#[tokio::test]
async fn search_ranks_before_it_cuts() {
    let w = world();
    let t = w.login("alice").await;
    let mut titles: Vec<String> = (0..150).map(|i| format!("A Gem {i:03}")).collect();
    titles.push("Gem".into());
    w.add_movies(&titles);
    let r = w
        .send(get("/search?q=Gem&limit=5&kinds=movie,movie").token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let movies = r.json()["movies"].as_array().unwrap().clone();
    assert_eq!(movies.len(), 5);
    assert_eq!(movies[0]["title"], "Gem", "exact title first: {movies:?}");
}

// The search finds what is meant, not only what is written the same; and it tells nobody more than before.
#[tokio::test]
async fn search_forgives_spelling_and_hides_the_same() {
    let w = world();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    w.add_movies(&[
        "Spider-Man".into(),
        "Fast & Furious".into(),
        "Die Straße".into(),
        "Gladiator".into(),
        "Schöne Bescherung".into(),
    ]);
    let first = async |q: &str, token: &str| -> String {
        let r = w.send(get(&format!("/search?q={q}")).token(token)).await;
        assert_eq!(r.status, StatusCode::OK, "{q}");
        r.json()["movies"][0]["title"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    for (q, title) in [
        ("spider%20man", "Spider-Man"),
        ("spiderman", "Spider-Man"),
        ("fast%20and%20furious", "Fast & Furious"),
        ("strasse", "Die Straße"),
        ("schoene", "Schöne Bescherung"),
        ("gladiater", "Gladiator"),
    ] {
        assert_eq!(first(q, &alice).await, title, "{q}");
    }
    // A film bob may not see stays hidden from every way of writing it.
    for q in ["secret", "secrte", "sekret%20movie", "secret%20movie"] {
        let r = w.send(get(&format!("/search?q={q}")).token(&bob)).await;
        assert!(
            !r.json().to_string().contains(&w.secret_movie.to_string()),
            "{q}"
        );
    }
    assert!(!first("secrte", &alice).await.is_empty(), "alice may");
}

fn set_policy(w: &World, user: Id, f: impl FnOnce(&mut Policy)) {
    use engine_domain::UserRepo;
    let mut p = UserRepo::get(&w.repos, user).unwrap().unwrap().policy;
    f(&mut p);
    UserRepo::set_policy(&w.repos, user, p).unwrap();
}

/// 2023-11-14 22:13 UTC, the test clock, is Tuesday 23:13 in Berlin.
fn tuesday_night(p: &mut Policy) {
    p.access_schedules = vec![engine_domain::AccessSchedule {
        day_of_week: engine_domain::ScheduleDay::Tuesday,
        start_minute: 23 * 60,
        end_minute: 23 * 60 + 30,
    }];
}

// 6: an administrator sets somebody else's password
#[tokio::test]
async fn an_admin_sets_a_password_and_the_old_devices_are_out() {
    let w = world();
    let bob = w.login_on("bob", "dev-1").await;
    let root = w.login("root").await;
    let addr = w.serve().await;
    let mut ws = open(addr, &bob).await;
    let url = plan_url(&w, &bob).await;
    let set = |user: String, token: String, body: serde_json::Value| {
        let w = &w;
        async move {
            let r = get(&format!("/admin/users/{user}/password"))
                .method(Method::POST)
                .token(&token)
                .json(body);
            w.send(r).await.status
        }
    };
    let new = json!({"password": "fresh-from-dad-1"});
    let (id, own) = (w.bob.to_string(), w.root_user.to_string());
    // Only an administrator, only somebody else's, only a good password, only a real person.
    assert_eq!(
        set(w.alice.to_string(), bob.clone(), new.clone()).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        set(own, root.clone(), new.clone()).await,
        StatusCode::FORBIDDEN,
        "the own password needs the old one: /me/password"
    );
    assert_eq!(
        set(id.clone(), root.clone(), json!({"password": "short"})).await,
        StatusCode::BAD_REQUEST
    );
    let nobody = Id::from_bytes([5; 16]).to_string();
    assert_eq!(
        set(nobody, root.clone(), new.clone()).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(get("/me").token(&bob)).await.status,
        StatusCode::OK,
        "nothing happened so far"
    );

    // Bob guessed himself into the lock before he asked for help.
    let sign_in = |pw: &'static str| {
        let w = &w;
        async move {
            let r = get("/auth/login")
                .method(Method::POST)
                .json(json!({"username": "bob", "password": pw, "deviceId": "dev-9"}));
            w.send(r).await.status
        }
    };
    for _ in 0..5 {
        assert_eq!(sign_in("wrong-guess").await, StatusCode::UNAUTHORIZED);
    }

    assert_eq!(
        set(id, root.clone(), new).await,
        StatusCode::NO_CONTENT,
        "root sets bob's password"
    );
    assert_eq!(
        w.send(get("/me").token(&bob)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(close_code(&mut ws).await, Some(4003));
    assert_eq!(w.send(get(&url)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in("secret-pass").await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        sign_in("fresh-from-dad-1").await,
        StatusCode::OK,
        "the lock went with the old password"
    );
    assert_eq!(w.send(get("/me").token(&root)).await.status, StatusCode::OK);
}

// 7: the hours of a child end everything, not only the next sign-in
#[tokio::test]
async fn at_the_end_of_the_window_browsing_and_the_socket_stop() {
    use std::sync::atomic::Ordering::SeqCst;
    let w = world();
    set_policy(&w, w.bob, tuesday_night);
    let bob = w.login("bob").await;
    let root = w.login("root").await;
    let key = {
        let s = w.session(&root);
        let (_, k) = w.core.create_api_key(&s, "tool").unwrap();
        k.expose().to_owned()
    };
    let addr = w.serve().await;
    let mut ws = open(addr, &bob).await;
    let mut ws_root = open(addr, &root).await;
    let url = plan_url(&w, &bob).await;
    let (path, sig) = url.split_once("/file?").unwrap();
    let sub = format!("{path}/subs/0.vtt?{sig}");
    let status = |uri: String, t: Option<String>| {
        let w = &w;
        async move {
            let r = get(&uri);
            let r = match &t {
                Some(t) => r.token(t),
                None => r,
            };
            w.send(r).await.status
        }
    };
    let as_bob = |uri: &str| status(uri.to_owned(), Some(bob.clone()));
    w.core.sweep();
    assert_eq!(as_bob("/home").await, StatusCode::OK);
    assert_eq!(status(url.clone(), None).await, StatusCode::OK);

    w.clock.fetch_add(60 * 60_000, SeqCst);
    let r = w.send(get("/home").token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        r.json()["message"],
        "Zu dieser Zeit darfst du nicht auf Swiftly zugreifen."
    );
    for uri in ["/items?recursive=true", "/libraries", "/me/settings"] {
        assert_eq!(as_bob(uri).await, StatusCode::FORBIDDEN, "{uri}");
    }
    // Everything a play session hands out, not only its file.
    assert_eq!(status(url.clone(), None).await, StatusCode::FORBIDDEN);
    assert_eq!(status(sub, None).await, StatusCode::FORBIDDEN);
    // The minute task closes what is open; a new hello is refused.
    w.core.sweep();
    assert_eq!(close_code(&mut ws).await, Some(4003));
    let (mut again, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/events"))
        .await
        .unwrap();
    again
        .send(Message::Text(
            json!({"type": "hello", "token": bob}).to_string().into(),
        ))
        .await
        .unwrap();
    assert_eq!(close_code(&mut again).await, Some(4001));

    // An administrator with hours of his own still runs the server, and so does an API key.
    set_policy(&w, w.root_user, tuesday_night);
    w.core.sweep();
    for t in [&root, &key] {
        let s = status("/admin/users".into(), Some(t.clone())).await;
        assert_eq!(s, StatusCode::OK);
    }
    let quiet = tokio::time::timeout(Duration::from_millis(300), ws_root.next()).await;
    assert!(!matches!(quiet, Ok(Some(Ok(Message::Close(_))))));

    // The app still knows who is signed in, saves where the film stopped, and can sign out.
    assert_eq!(as_bob("/me").await, StatusCode::OK);
    let play = path.strip_prefix("/play/").unwrap();
    let stop = get(&format!("/playback/{play}/stop"))
        .method(Method::POST)
        .token(&bob)
        .json(json!({"positionMs": 5000}));
    assert_eq!(w.send(stop).await.status, StatusCode::NO_CONTENT);
    // The window opens again: the same sign-in goes on.
    set_policy(&w, w.bob, |p| p.access_schedules.clear());
    assert_eq!(as_bob("/home").await, StatusCode::OK);
    set_policy(&w, w.bob, tuesday_night);
    let out = get("/auth/logout").method(Method::POST).token(&bob);
    assert_eq!(w.send(out).await.status, StatusCode::NO_CONTENT);
}

// An administrator ends one sign-in: the same device of another person and the other devices stay.
#[tokio::test]
async fn an_admin_signs_out_one_device_of_one_person() {
    let w = world();
    let bob = w.login_on("bob", "shared-tv").await;
    let bob_phone = w.login_on("bob", "phone").await;
    let alice = w.login_on("alice", "shared-tv").await;
    let root = w.login("root").await;
    let people = w
        .send(get("/admin/users").token(&root))
        .await
        .json()
        .clone();
    let device_of = |who: &str, n: usize| {
        let id = who.to_owned();
        let p = people["users"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["id"] == id.as_str())
            .unwrap()
            .clone();
        assert_eq!(p["devices"].as_array().unwrap().len(), n);
        p["devices"][0]["id"].as_str().unwrap().to_owned()
    };
    let (bob_id, alice_id) = (w.bob.to_string(), w.alice.to_string());
    let alices = device_of(&alice_id, 1);
    let bobs = device_of(&bob_id, 2);
    let end = |user: String, device: String, token: String| {
        let w = &w;
        async move {
            let r = get(&format!("/admin/users/{user}/devices/{device}"))
                .method(Method::DELETE)
                .token(&token);
            w.send(r).await.status
        }
    };
    assert_eq!(
        end(alice_id.clone(), alices.clone(), bob.clone()).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        end(bob_id.clone(), alices, root.clone()).await,
        StatusCode::NOT_FOUND,
        "a sign-in of somebody else"
    );
    assert_eq!(
        end(bob_id.clone(), bobs.clone(), root.clone()).await,
        StatusCode::OK
    );
    assert_eq!(
        end(bob_id, bobs, root.clone()).await,
        StatusCode::NOT_FOUND,
        "it is gone"
    );
    let mut bob_in = 0;
    for t in [&bob, &bob_phone] {
        bob_in += usize::from(w.send(get("/me").token(t)).await.status == StatusCode::OK);
    }
    assert_eq!(bob_in, 1, "one of two sign-ins is left");
    assert_eq!(
        w.send(get("/me").token(&alice)).await.status,
        StatusCode::OK,
        "the same device of another person"
    );
    // The log names who was signed out; refused tries leave no line.
    let changes = async || -> Vec<String> {
        let log = w.send(get("/admin/activity").token(&root)).await.json();
        log["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "AdminChange")
            .map(|e| e["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let one = changes().await;
    assert_eq!(one.len(), 1, "{one:?}");
    assert!(
        one[0].starts_with("sign out device") && one[0].contains("bob"),
        "{one:?}"
    );
    // Both of bob's sign-ins are equally new, so either may have been the one that ended above.
    let on_tv = if w.send(get("/me").token(&bob)).await.status == StatusCode::OK {
        "alice, bob"
    } else {
        "alice"
    };
    // The older way, a device for everybody on it, leaves one as well.
    w.core
        .delete_device(&w.session(&root), "shared-tv")
        .unwrap();
    let two = changes().await;
    assert_eq!(two.len(), 2);
    // It names the people as well: the activity page says who was signed out.
    let line = format!("sign out device: (\"{on_tv}\",");
    assert!(two.iter().any(|l| l.starts_with(&line)), "{two:?}");
}
