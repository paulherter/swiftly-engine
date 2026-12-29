//! Wish notices on a phone whose app is closed: a film somebody asked for is there, and the running
//! engine brings it to the phone. Once with a small stand-in for the relay (what ends the notices,
//! hours, the switch), once through the real relay of `relay/` with a fake Apple behind it
//! (`scripts/tests/notice-relay.sh` starts the two and runs the ignored test).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode};
use axum::routing::post;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use engine_domain::requests::{Request, RequestKind, RequestRepo, RequestState};
use engine_domain::{AccessSchedule, Id, Policy, ScheduleDay, UserRepo};
use engine_notify::envelope;
use engine_server::{App, Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login};

pub(super) const PHONE: [u8; 32] = [0x5a; 32];
/// Longer than the engine waits for the word of an open app.
pub(super) const GRACE: Duration = Duration::from_millis(4_500);
pub(super) const TITLE: &str = "Die fabelhafte Welt";

pub(super) fn config(root: &std::path::Path) -> Config {
    std::fs::create_dir_all(root.join("media")).unwrap();
    Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        discovery: false,
        ..Config::default()
    }
}

pub(super) async fn ok(
    app: &App,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> Value {
    let uri = format!("/swiftly/v1{uri}");
    let (st, v) = call(&app.router, method, &uri, Some(token), body).await;
    assert_eq!(st, StatusCode::OK, "{uri}: {v}");
    v
}

/// The phone registers; its id, its device token and the engine's key and relay id.
pub(super) async fn register(app: &App, session: &str) -> (String, String, [u8; 32], String) {
    let v = ok(
        app,
        Method::POST,
        "/me/devices",
        session,
        Some(json!({"platform": "ios", "app": "ios-player", "name": "iPhone", "lang": "de-DE"})),
    )
    .await;
    let text = |k: &str| v[k].as_str().unwrap().to_owned();
    let engine = B64.decode(text("enginePub")).unwrap().try_into().unwrap();
    (text("id"), text("token"), engine, text("relayEngineId"))
}

pub(super) async fn hand_over(app: &App, session: &str, device: &str, handle: &str) {
    let key = B64.encode(envelope::public_key(&PHONE));
    let v = ok(
        app,
        Method::PUT,
        &format!("/me/devices/{device}"),
        session,
        Some(json!({"apns": {"device": handle, "pub": key}})),
    )
    .await;
    assert_eq!(v["push"], true);
}

/// `who` asked for a film, and the administrator says that it is there.
pub(super) async fn film_is_there(app: &App, admin: &str, who: Id, n: u8) -> String {
    let id = Id::from_bytes([n; 16]);
    let store = app.store().unwrap();
    RequestRepo::insert(
        store,
        &Request {
            id,
            user_id: who,
            kind: RequestKind::Movie,
            is_4k: false,
            tmdb_id: Some(i64::from(n)),
            tvdb_id: None,
            title: TITLE.into(),
            year: Some(2001),
            poster: None,
            state: RequestState::Approved,
            approved_by: None,
            arr_service_id: None,
            arr_id: None,
            profile_id: None,
            root_folder: None,
            tags: vec![],
            series_type: None,
            language_profile_id: None,
            progress: None,
            created_at: 1,
            updated_at: 1,
            error: None,
            seasons: vec![],
        },
    )
    .unwrap();
    let uri = format!("/requests/{id}/mark-available");
    ok(app, Method::POST, &uri, admin, None).await;
    id.to_string()
}

fn alice(app: &App) -> Id {
    UserRepo::by_name(app.store().unwrap(), "alice")
        .unwrap()
        .unwrap()
        .id
}

/// Waits until `f` gives something.
pub(super) async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..300 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not in time: {what}");
}

pub(super) type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// Takes everything and keeps it: (path, body).
pub(super) async fn stand_in() -> (String, Seen) {
    async fn take(State(s): State<Seen>, uri: axum::http::Uri, body: Bytes) -> &'static str {
        s.lock().unwrap().push((
            uri.path().to_owned(),
            serde_json::from_slice(&body).unwrap(),
        ));
        r#"{"ok":true}"#
    }
    let seen = Seen::default();
    let app = Router::new()
        .route("/v1/{*rest}", post(take))
        .with_state(Arc::clone(&seen));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await });
    (url, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_app_hears_of_the_film_until_the_person_signs_out() {
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    app.start_background();
    let (_, session) = login(&app.router).await;
    let (url, seen) = stand_in().await;

    // The switch: on at first, only an https address or this machine, administrators only.
    let v = ok(&app, Method::GET, "/admin/notice-relay", &session, None).await;
    assert_eq!(
        v,
        json!({"enabled": true, "url": "https://swiftlyplayer.com/relay", "state": "unused", "clockOffSeconds": null})
    );
    let put = |body: Value| {
        ok(
            &app,
            Method::PUT,
            "/admin/notice-relay",
            &session,
            Some(body),
        )
    };
    put(json!({"url": url})).await;
    let (st, _) = call(
        &app.router,
        Method::PUT,
        "/swiftly/v1/admin/notice-relay",
        Some(&session),
        Some(json!({"url": "http://relay.example"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (device, token, engine, _) = register(&app, &session).await;
    hand_over(&app, &session, &device, "handle").await;
    let who = alice(&app);
    let request = film_is_there(&app, &session, who, 1).await;
    let blob = until("the first push", || seen.lock().unwrap().first().cloned()).await;
    assert_eq!(blob.0, "/v1/push");
    let text = envelope::open(&PHONE, &engine, &device, &blob.1["blob"].to_string()).unwrap();
    let text: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(text["title"], format!("„{TITLE}“ ist jetzt da"));
    assert_eq!(text["requestId"], request);
    let light = || async {
        let v = ok(&app, Method::GET, "/admin/notice-relay", &session, None).await;
        v["state"].clone()
    };
    assert_eq!(light().await, "ok");

    // The phone says that it shows it, with nothing but its device token.
    let id = text["id"].clone();
    ok(
        &app,
        Method::POST,
        "/me/notices/ack",
        &token,
        Some(json!({"id": id})),
    )
    .await;
    let v = ok(&app, Method::GET, "/me/devices/self", &token, None).await;
    assert_eq!((&v["deliveredUpto"], &v["push"]), (&id, &json!(true)));
    assert!(v["deliveredAt"].as_i64().unwrap() >= text["createdAt"].as_i64().unwrap());

    // An open app that reads it within the grace time spares the push.
    film_is_there(&app, &session, who, 2).await;
    let store = app.store().unwrap().clone();
    until("the second notice", || {
        use engine_domain::notice::NoticeRepo;
        (store.list_recent(who, 9).unwrap().len() == 2).then_some(())
    })
    .await;
    ok(&app, Method::GET, "/me/notices", &token, None).await;

    tokio::time::sleep(GRACE).await;
    assert_eq!(seen.lock().unwrap().len(), 1, "the app had it already");

    // The switch off: the app hears it, nothing goes out, what waited is gone for good.
    film_is_there(&app, &session, who, 3).await;
    put(json!({"enabled": false})).await;
    let v = ok(&app, Method::GET, "/me/devices/self", &token, None).await;
    assert_eq!(v["relayEngineId"], Value::Null);
    assert_eq!(light().await, "off");
    film_is_there(&app, &session, who, 5).await;
    tokio::time::sleep(GRACE).await;
    assert_eq!(seen.lock().unwrap().len(), 1);
    put(json!({"enabled": true})).await;
    film_is_there(&app, &session, who, 6).await;
    until("the next push", || {
        (seen.lock().unwrap().len() == 2).then_some(())
    })
    .await;
    tokio::time::sleep(GRACE).await;
    assert_eq!(seen.lock().unwrap().len(), 2, "no burst of the old ones");

    // Signed out: the token is dead and the next film stays on the server.
    let (_, other) = login_as(&app, "alice", "correct horse", "browser").await;
    let (st, _) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/logout",
        Some(&session),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/me/notices",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    film_is_there(&app, &other, who, 4).await;
    tokio::time::sleep(GRACE).await;
    assert_eq!(seen.lock().unwrap().len(), 2);
    app.close();
}

pub(super) async fn login_as(
    app: &App,
    name: &str,
    password: &str,
    device: &str,
) -> (StatusCode, String) {
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(json!({"username": name, "password": password, "deviceId": device})),
    )
    .await;
    (st, v["token"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_childs_hours_and_a_disabled_account_hold_on_the_way_to_the_phone() {
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    app.start_background();
    let (_, admin) = login(&app.router).await;
    let (url, seen) = stand_in().await;
    ok(
        &app,
        Method::PUT,
        "/admin/notice-relay",
        &admin,
        Some(json!({"url": url})),
    )
    .await;
    let store = app.store().unwrap();
    let v = Some(json!({"name": "kid", "password": "battery staple"}));
    let (st, _) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&admin),
        v,
    )
    .await;
    assert!(st.is_success());
    let kid = UserRepo::by_name(store, "kid").unwrap().unwrap().id;
    let (_, session) = login_as(&app, "kid", "battery staple", "kid-phone").await;
    let (phone, token, ..) = register(&app, &session).await;
    hand_over(&app, &session, &phone, "kid").await;
    let device: Id = phone.parse().unwrap();
    let change = |f: &dyn Fn(&mut Policy)| {
        let mut p = UserRepo::get(store, kid).unwrap().unwrap().policy;
        f(&mut p);
        UserRepo::set_policy(store, kid, p).unwrap();
    };
    change(&|p| p.enable_remote_access = true);
    // Not even one minute a day: the window ends before it starts.
    let night = |p: &mut Policy| {
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 2,
            end_minute: 1,
        }];
    };
    change(&night);
    film_is_there(&app, &admin, kid, 1).await;
    tokio::time::sleep(GRACE).await;
    assert!(seen.lock().unwrap().is_empty(), "a push in the night");
    let (st, _) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/me/notices",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "the bell is closed too");

    // The hours open again: the next notice wakes the queue, both arrive.
    change(&|p| p.access_schedules.clear());
    film_is_there(&app, &admin, kid, 2).await;
    until("both", || (seen.lock().unwrap().len() == 2).then_some(())).await;
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|(_, b)| b["device"] == "kid")
    );

    change(&|p| p.is_disabled = true);
    film_is_there(&app, &admin, kid, 3).await;
    tokio::time::sleep(GRACE).await;
    assert_eq!(seen.lock().unwrap().len(), 2, "a disabled account");
    // The account is deleted: its phone goes along.
    ok_or_no_content(&app, &admin, &format!("/admin/users/{kid}")).await;
    use engine_domain::notice::NoticeRepo;
    assert!(store.devices(kid).unwrap().is_empty());
    assert!(store.push_job(3, device).unwrap().is_none());
    app.close();
}

async fn ok_or_no_content(app: &App, token: &str, uri: &str) {
    let uri = format!("/swiftly/v1{uri}");
    let (st, v) = call(&app.router, Method::DELETE, &uri, Some(token), None).await;
    assert!(st.is_success(), "{uri}: {st} {v}");
}

/// The server stops at once while a relay holds a request.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_never_answers_does_not_hold_the_server() {
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    app.start_background();
    let (_, session) = login(&app.router).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    ok(
        &app,
        Method::PUT,
        "/admin/notice-relay",
        &session,
        Some(json!({"url": url})),
    )
    .await;
    let (device, ..) = register(&app, &session).await;
    hand_over(&app, &session, &device, "handle").await;
    film_is_there(&app, &session, alice(&app), 1).await;
    let (held, _) = tokio::time::timeout(Duration::from_secs(10), l.accept())
        .await
        .expect("the engine calls the relay")
        .unwrap();
    let start = std::time::Instant::now();
    for n in 2..12 {
        film_is_there(&app, &session, alice(&app), n).await;
    }
    ok(&app, Method::GET, "/me/notices", &session, None).await;
    app.close();
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    drop(held);
}

/// What the app does with the relay itself: swap Apple's token for a handle, or take it back.
async fn app_asks(relay: &str, route: &str, body: Value) -> Value {
    let r = reqwest::Client::new()
        .post(format!("{relay}{route}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200, "{route}");
    serde_json::from_str(&r.text().await.unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs the relay and the fake Apple: scripts/tests/notice-relay.sh"]
async fn a_film_reaches_the_phone_through_the_real_relay() {
    let relay = std::env::var("NOTICE_E2E_RELAY").unwrap();
    let apns = std::env::var("NOTICE_E2E_APNS").unwrap();
    let container = std::env::var("NOTICE_E2E_CONTAINER").unwrap();
    // The fake Apple's list of requests: (Apple's token, whole line).
    let at_apple = || -> Vec<Value> {
        std::fs::read_to_string(&apns)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    };
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    app.start_background();
    let (_, session) = login(&app.router).await;
    ok(
        &app,
        Method::PUT,
        "/admin/notice-relay",
        &session,
        Some(json!({"url": relay})),
    )
    .await;

    let (device, token, engine, relay_id) = register(&app, &session).await;
    let apple_token = "ab".repeat(32);
    let v = app_asks(
        &relay,
        "/v1/devices",
        json!({"engine": relay_id, "token": apple_token, "env": "sandbox", "topic": "de.paulherter.swiftly"}),
    )
    .await;
    let handle = v["device"].as_str().unwrap().to_owned();
    hand_over(&app, &session, &device, &handle).await;

    // 1. The film is there; the engine was never at this relay before.
    let who = alice(&app);
    let start = std::time::Instant::now();
    let request = film_is_there(&app, &session, who, 1).await;
    let got = until("the first push at Apple", || at_apple().first().cloned()).await;
    println!(
        "notice -> engine -> relay -> Apple: {:?} (3 s of it grace)",
        start.elapsed()
    );
    assert_eq!(
        (&got["env"], &got["token"]),
        (&json!("sandbox"), &json!(apple_token))
    );
    assert_eq!((&got["status"], &got["http"]), (&json!(200), &json!("2.0")));
    let body = got["body"].as_str().unwrap();
    assert!(
        !got.to_string().contains("fabelhafte"),
        "Apple can read the title"
    );
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(body["aps"]["mutable-content"], 1);
    let open = |v: &Value| -> Value {
        let body: Value = serde_json::from_str(v["body"].as_str().unwrap()).unwrap();
        let text = envelope::open(&PHONE, &engine, &device, &body["s"].to_string())
            .expect("the phone's key opens it");
        serde_json::from_str(&text).unwrap()
    };
    let text = open(&got);
    println!("on the phone: {text}");
    assert_eq!(text["title"], format!("„{TITLE}“ ist jetzt da"));
    assert_eq!(text["event"], "request_available");
    assert_eq!(text["requestId"], request);
    ok(
        &app,
        Method::POST,
        "/me/notices/ack",
        &token,
        Some(json!({"id": text["id"]})),
    )
    .await;

    // 2. The relay forgets the engine, as it does after 90 days: the next one arrives all the same.
    let forget = "$d = new PDO('sqlite:/lab/data/relay.db'); echo $d->exec('DELETE FROM engine');";
    let out = std::process::Command::new("podman")
        .args(["exec", &container, "php", "-r", forget])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "1",
        "one engine was known"
    );
    film_is_there(&app, &session, who, 2).await;
    let got = until("the second push at Apple", || at_apple().get(1).cloned()).await;
    assert_eq!(open(&got)["requestId"], Id::from_bytes([2; 16]).to_string());

    // 3. The app takes its handle back at the relay: the engine drops it by itself.
    app_asks(
        &relay,
        "/v1/devices/revoke",
        json!({"engine": relay_id, "device": handle}),
    )
    .await;
    film_is_there(&app, &session, who, 3).await;
    let store = app.store().unwrap().clone();
    until("the handle to go", || {
        use engine_domain::notice::NoticeRepo;
        store.devices(who).unwrap()[0].push.is_none().then_some(())
    })
    .await;
    assert_eq!(at_apple().len(), 2);
    let v = ok(&app, Method::GET, "/admin/notice-relay", &session, None).await;
    assert_eq!(v["state"], "ok");
    app.close();
}
