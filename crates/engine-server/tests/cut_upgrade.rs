//! Upgrade from an install that had the removed features on (recording, own channels, DLNA, Web Push,
//! SyncPlay, LDAP, single sign-on): the database still holds their settings, rows and `advanced.keep`
//! names. The server must start with no new warning or error in the log, sign in, and the routes that
//! Jellyfin clients still call must answer what Jellyfin answers without the feature. Its own test
//! binary: it installs the global log subscriber.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use tower::ServiceExt;

#[derive(Clone, Default)]
struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

impl Capture {
    /// The warning and error lines since the last call, without their time stamp.
    fn problems(&self) -> Vec<String> {
        let text =
            String::from_utf8_lossy(&std::mem::take(&mut *self.0.lock().unwrap())).into_owned();
        text.lines()
            .filter(|l| l.contains(" WARN ") || l.contains(" ERROR "))
            // The UDP port of LAN discovery may still be held by the first run of this test.
            .filter(|l| !l.contains("LAN discovery is off"))
            .map(|l| l.split_once(' ').map_or(l, |(_, r)| r).to_owned())
            .collect()
    }
}

/// What an install of the last release could hold for the removed features: settings (JSON values),
/// the names `advanced.keep` carried, and rows of the tables the removed code owned.
fn seed(config_dir: &std::path::Path) {
    // The Web Push key pair of the earlier release.
    std::fs::create_dir_all(config_dir.join("keys")).unwrap();
    std::fs::write(config_dir.join("keys").join("vapid.key"), "old key file").unwrap();
    let db = config_dir.join("engine.db");
    let c = rusqlite::Connection::open(db).unwrap();
    let settings: &[(&str, Value)] = &[
        (
            "advanced.keep",
            json!("dlna,ldap,oidc,web-push,dvr,own-channels"),
        ),
        ("dvr.dir", json!("/media/Aufnahmen")),
        ("dvr.tuners", json!(2)),
        ("dlna.enabled", json!(true)),
        ("dlna.user", json!("00000000000000000000000000000001")),
        ("dlna.name", json!("Wohnzimmer")),
        ("livetv.own.zone", json!("Europe/Berlin")),
        ("ldap.enabled", json!(true)),
        ("ldap.server", json!("ldap.example")),
        ("ldap.base_dn", json!("dc=example")),
        ("ldap.create_users", json!(true)),
        ("oidc.enabled", json!(true)),
        ("oidc.issuer", json!("https://id.example")),
        ("oidc.client_id", json!("swiftly")),
        (
            "oidc.redirect_uri",
            json!("https://tv.example/swiftly/v1/auth/oidc/callback"),
        ),
    ];
    for (k, v) in settings {
        c.execute(
            "INSERT OR REPLACE INTO setting(key, value, updated_at) VALUES (?1, ?2, 1)",
            rusqlite::params![k, v.to_string()],
        )
        .unwrap();
    }
    let id = |n: u8| vec![n; 16];
    c.execute(
        "INSERT INTO dvr_series(id, name, any_channel, created_at) VALUES (?1, 'Tagesschau', 1, 1)",
        [id(1)],
    )
    .unwrap();
    for (n, state) in [(2, "scheduled"), (3, "recording"), (4, "done")] {
        c.execute(
            "INSERT INTO dvr_timer(id, series_id, channel_id, name, start_ms, end_ms, state, created_at) \
             VALUES (?1, ?2, ?3, 'Tagesschau', 4102444800000, 4102448400000, ?4, 1)",
            rusqlite::params![id(n), id(1), id(9), state],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO own_channel(id, name, sort_number, rules, seed, zone, created_at, updated_at) \
         VALUES (?1, 'Kino', 7, '{}', 1, 'Europe/Berlin', 1, 1)",
        [id(5)],
    )
    .unwrap();
    c.execute(
        "INSERT INTO own_schedule(channel_id, start_ms, end_ms, kind, title, rule, program_id) \
         VALUES (?1, 0, 1000, 'item', 'Film', 0, ?2)",
        rusqlite::params![id(5), id(6)],
    )
    .unwrap();
    c.execute(
        "INSERT INTO webpush_sub(id, user_id, name, endpoint_hash, sealed, host, created_at) \
         SELECT ?1, id, 'Browser', 'abc', x'00', 'push.example', 1 FROM user LIMIT 1",
        [id(7)],
    )
    .unwrap();
    c.execute(
        "INSERT INTO dvr_setting(key, value) VALUES ('dir', '/media/Aufnahmen')",
        [],
    )
    .unwrap();
    // People: Bob with a password of his own, Dora from LDAP and Olaf from single sign-on without one.
    let bob = engine_auth::hash_password("bobs own word").unwrap();
    for (n, name, hash, provider) in [
        (10, "bob", Some(bob), "local"),
        (11, "dora", None, "ldap"),
        (12, "olaf", None, "oidc"),
    ] {
        c.execute(
            "INSERT INTO user(id, name, password_hash, auth_provider, policy, config, created_at) \
             SELECT ?1, ?2, ?3, ?4, json_set(policy, '$.is_administrator', json('false')), '{}', 1 \
             FROM user WHERE name = 'alice'",
            rusqlite::params![id(n), name, hash, provider],
        )
        .unwrap();
        c.execute(
            "INSERT INTO user_item_data(user_id, content_key, played, position_ms, updated_at) \
             VALUES (?1, 'tmdb:603', 0, 61000, 1)",
            [id(n)],
        )
        .unwrap();
        if provider != "local" {
            c.execute(
                "INSERT INTO user_external(user_id, provider, external_id, display_name) \
                 VALUES (?1, ?2, 'uid-1', 'Somebody')",
                rusqlite::params![id(n), provider],
            )
            .unwrap();
        }
    }
    // The SyncPlay right an earlier release stored with every person.
    let people = c
        .execute(
            "UPDATE user SET policy = json_set(policy, '$.sync_play_access', 'CreateAndJoinGroups')",
            [],
        )
        .unwrap();
    assert!(people > 0, "there is a person to carry the right");
}

async fn send(app: &Router, method: Method, uri: &str, token: &str) -> (StatusCode, Value) {
    send_json(app, method, uri, token, Value::Null).await
}

/// A call from the home network (a passwordless account may sign in only from there).
async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .extension(ConnectInfo(SocketAddr::from(([192, 168, 1, 20], 50_000))));
    if !token.is_empty() {
        b = b.header("x-emby-token", token);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        b = b.header("content-type", "application/json");
        Body::from(body.to_string())
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `(status, token, user id)` of a sign-in at home.
async fn sign_in(app: &Router, name: &str, password: &str) -> (StatusCode, String, String) {
    let auth = format!(r#"MediaBrowser Client="T", Device="M", DeviceId="d-{name}", Version="1""#);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .extension(ConnectInfo(SocketAddr::from(([192, 168, 1, 20], 50_000))))
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"Username": name, "Pw": password}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let st = res.status();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null);
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    (st, text(&v["AccessToken"]), text(&v["User"]["Id"]))
}

/// The rows of a query with one text column.
fn rows(config_dir: &std::path::Path, select: &str) -> Vec<String> {
    let c = rusqlite::Connection::open(config_dir.join("engine.db")).unwrap();
    let mut st = c.prepare(select).unwrap();
    st.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_that_had_the_removed_features_on_starts_clean_and_answers_like_jellyfin() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let cap = Capture::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(cap.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::set_global_default(sub).unwrap();

    // A clean install first: whatever it warns about by itself is the baseline.
    let app = boot_with_key(&cfg, default_scanner(), None);
    app.start_background();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    app.close();
    drop(app);
    let baseline = cap.problems();

    // The same folder, now with what the last release left in the database.
    seed(&cfg.config_dir);
    let kept = [
        "SELECT json_array(hex(id), name, password_hash, auth_provider, policy ->> '$.is_administrator') \
         FROM user ORDER BY 1",
        "SELECT json_array(hex(user_id), provider, external_id) FROM user_external ORDER BY 1",
        "SELECT json_array(hex(user_id), content_key, position_ms) FROM user_item_data ORDER BY 1",
    ];
    let before = kept.map(|select| rows(&cfg.config_dir, select));
    assert_eq!(before.each_ref().map(Vec::len), [4, 2, 3]);
    let app = boot_with_key(&cfg, default_scanner(), None);
    app.start_background();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let (st, t, _) = sign_in(&app.router, "alice", "correct horse").await;
    assert_eq!(st, StatusCode::OK);

    // What Jellyfin answers for a server without a recording service.
    for p in [
        "/LiveTv/Timers",
        "/LiveTv/SeriesTimers",
        "/LiveTv/Recordings",
        "/LiveTv/Recordings/Folders",
    ] {
        let (st, v) = send(&app.router, Method::GET, p, &t).await;
        assert_eq!(st, StatusCode::OK, "{p}");
        assert_eq!(v["TotalRecordCount"], 0, "{p}");
        assert_eq!(v["Items"], json!([]), "{p}");
    }
    let (st, _) = send(&app.router, Method::GET, "/LiveTv/Timers/Defaults", &t).await;
    assert_eq!(st, StatusCode::OK);
    let one = "00000000000000000000000000000002";
    for p in [
        format!("/LiveTv/Timers/{one}"),
        format!("/LiveTv/Recordings/{one}"),
    ] {
        let (st, _) = send(&app.router, Method::GET, &p, &t).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{p}");
    }
    // SyncPlay: the answer of an account without the right, whatever the old row says.
    let (st, _) = send(&app.router, Method::GET, "/SyncPlay/List", &t).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, me) = send(&app.router, Method::GET, "/Users/Me", &t).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(me["Policy"]["SyncPlayAccess"], "None");
    assert_eq!(me["Policy"]["IsAdministrator"], true, "the rest stays");
    // LDAP and single sign-on: the routes are gone, a local password works as before.
    for p in [
        "/swiftly/v1/admin/ldap",
        "/swiftly/v1/admin/oidc",
        "/swiftly/v1/auth/oidc/start",
    ] {
        let (st, _) = send(&app.router, Method::GET, p, &t).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{p}");
    }
    let (st, _, _) = sign_in(&app.router, "bob", "bobs own word").await;
    assert_eq!(st, StatusCode::OK);
    // A directory account has no password: nobody gets in with an empty or a made-up one, not even
    // from the home network, and the picker does not call it open.
    let (_, people) = send(&app.router, Method::GET, "/swiftly/v1/auth/users", "").await;
    for name in ["dora", "olaf"] {
        for pw in ["", "anything"] {
            let (st, _, _) = sign_in(&app.router, name, pw).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{name} with {pw:?}");
        }
        let row = people
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name);
        assert_eq!(row.unwrap()["hasPassword"], true, "{name}");
    }
    // Nothing of the people was lost by the start.
    assert_eq!(kept.map(|select| rows(&cfg.config_dir, select)), before);
    // The administrator gives Dora a password: the same account, with her watch state.
    let dora = "0b".repeat(16);
    let (st, _) = send_json(
        &app.router,
        Method::POST,
        &format!("/Users/{dora}/Password"),
        &t,
        json!({"NewPw": "doras new word"}),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, who) = sign_in(&app.router, "dora", "doras new word").await;
    assert_eq!((st, who), (StatusCode::OK, dora));
    let (st, _, _) = sign_in(&app.router, "dora", "wrong").await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(rows(&cfg.config_dir, kept[2]), before[2]);
    // The app itself is up.
    let (st, _) = send(&app.router, Method::GET, "/System/Info", &t).await;
    assert_eq!(st, StatusCode::OK);

    app.close();
    let now = cap.problems();
    assert_eq!(
        now, baseline,
        "the upgrade logged something a clean install does not"
    );
}
