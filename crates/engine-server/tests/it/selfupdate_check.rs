//! Self-update, step 2: the daily version check against a fake GitHub (a local HTTP server).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login};

/// What the fake server saw and what it answers.
#[derive(Default)]
pub(super) struct Fake {
    body: Mutex<String>,
    seen: Mutex<Vec<HeaderMap>>,
}

async fn releases(State(f): State<Arc<Fake>>, headers: HeaderMap) -> impl IntoResponse {
    f.seen.lock().unwrap().push(headers.clone());
    if headers.get("if-none-match").is_some_and(|v| v == "\"v1\"") {
        return (
            StatusCode::NOT_MODIFIED,
            [("etag", "\"v1\"")],
            String::new(),
        );
    }
    (
        StatusCode::OK,
        [("etag", "\"v1\"")],
        f.body.lock().unwrap().clone(),
    )
}

pub(super) async fn serve_fake(body: &str) -> (String, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    *fake.body.lock().unwrap() = body.to_owned();
    let app = Router::new()
        .route("/releases", get(releases))
        .with_state(Arc::clone(&fake));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/releases", l.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    (url, fake)
}

fn config(r: &std::path::Path, source: Option<String>) -> Config {
    Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        update_source: source,
        ..Config::default()
    }
}

fn dirs() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("media")).unwrap();
    std::fs::create_dir_all(tmp.path().join("config")).unwrap();
    tmp
}

pub(super) const NEWER: &str = r#"[{"tag_name":"v99.0.0","html_url":"https://example.invalid/r","published_at":"2026-12-01T00:00:00Z","assets":[]},
                       {"tag_name":"v0.0.1","html_url":"x"}]"#;

async fn get_json(app: &Router, token: &str, uri: &str) -> Value {
    let (st, v) = call(app, Method::GET, uri, Some(token), None).await;
    assert_eq!(st, StatusCode::OK, "{uri}");
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_release_is_found_once_noticed_once_and_sends_no_user_data() {
    let tmp = dirs();
    let (url, fake) = serve_fake(NEWER).await;
    let app = boot_with_key(&config(tmp.path(), Some(url)), default_scanner(), None);
    let (_, v1) = login(&app.router).await;

    let before = get_json(&app.router, &v1, "/swiftly/v1/admin/update").await;
    assert_eq!(before["state"], "unknown");
    assert_eq!(before["check"], true);

    let (st, after) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(after["state"], "outdated");
    assert_eq!(after["latest"], "99.0.0");
    assert_eq!(after["current"], engine_server::VERSION);
    assert_eq!(after["releaseUrl"], "https://example.invalid/r");

    // The request carried nothing but the agent and the accept header.
    {
        let seen = fake.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        for name in seen[0].keys() {
            assert!(
                ["host", "user-agent", "accept", "accept-encoding"].contains(&name.as_str()),
                "unexpected header {name}"
            );
        }
        assert_eq!(seen[0]["user-agent"], "Swiftly-Engine");
    }

    // A second manual check within a minute does not ask again.
    let _ = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(fake.seen.lock().unwrap().len(), 1);

    // One bell notice, for the administrator.
    let mut notices = Value::Null;
    for _ in 0..50 {
        notices = get_json(&app.router, &v1, "/swiftly/v1/me/notices").await;
        if notices
            .to_string()
            .contains("\"event\":\"update_available\"")
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let text = notices.to_string();
    assert_eq!(
        text.matches("\"event\":\"update_available\"").count(),
        1,
        "{text}"
    );
    assert!(text.contains("99.0.0"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_version_twice_makes_one_notice_and_the_etag_is_used() {
    let tmp = dirs();
    let (url, fake) = serve_fake(NEWER).await;
    let app = boot_with_key(&config(tmp.path(), Some(url)), default_scanner(), None);
    let updates = Arc::clone(app.updates().expect("update service"));
    let (_, v1) = login(&app.router).await;
    updates.check(false).await;
    updates.check(false).await;
    assert_eq!(fake.seen.lock().unwrap().len(), 2);
    assert_eq!(fake.seen.lock().unwrap()[1]["if-none-match"], "\"v1\"");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let n = get_json(&app.router, &v1, "/swiftly/v1/me/notices")
        .await
        .to_string();
    assert_eq!(
        n.matches("\"event\":\"update_available\"").count(),
        1,
        "{n}"
    );
    // 304 kept the answer.
    let view = get_json(&app.router, &v1, "/swiftly/v1/admin/update").await;
    assert_eq!(view["latest"], "99.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_list_says_current() {
    let tmp = dirs();
    let (url, _) = serve_fake(r#"[{"tag_name":"v0.0.1","html_url":"x"}]"#).await;
    let app = boot_with_key(&config(tmp.path(), Some(url)), default_scanner(), None);
    let (_, v1) = login(&app.router).await;
    let (_, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(v["state"], "current");
}

#[tokio::test(flavor = "multi_thread")]
async fn off_with_the_placeholder_owner_and_after_the_opt_out_and_no_request_is_made() {
    // No source and a build without a repository owner: off, nothing asked.
    let tmp = dirs();
    let app = boot_with_key(&config(tmp.path(), None), default_scanner(), None);
    let (_, v1) = login(&app.router).await;
    let (_, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("off"), Some("no_source"))
    );

    // Opt-out by the admin.
    let tmp2 = dirs();
    let (url, fake) = serve_fake(NEWER).await;
    let app = boot_with_key(
        &config(tmp2.path(), Some(url.clone())),
        default_scanner(),
        None,
    );
    let (_, v1) = login(&app.router).await;
    let (st, v) = call(
        &app.router,
        Method::PUT,
        "/swiftly/v1/admin/update",
        Some(&v1),
        Some(json!({"check": false})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("off"), Some("disabled"))
    );
    let _ = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;

    // Opt-out by the variable.
    let tmp3 = dirs();
    let mut cfg = config(tmp3.path(), Some(url));
    cfg.update_check = false;
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (_, v1) = login(&app.router).await;
    let (_, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(v["state"], "off");
    assert_eq!(
        fake.seen.lock().unwrap().len(),
        0,
        "an opted-out engine must not ask"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_server_means_unknown_and_everything_else_works() {
    let tmp = dirs();
    // A port nobody listens on.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/releases", l.local_addr().unwrap());
    drop(l);
    let app = boot_with_key(&config(tmp.path(), Some(url)), default_scanner(), None);
    let (_, v1) = login(&app.router).await;
    let (st, v) = call(
        &app.router,
        Method::POST,
        "/swiftly/v1/admin/update/check",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (v["state"].as_str(), v["reason"].as_str()),
        (Some("unknown"), Some("check_failed"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_administrators_may_use_it() {
    let tmp = dirs();
    let app = boot_with_key(&config(tmp.path(), None), default_scanner(), None);
    let (st, _) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/admin/update",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}
