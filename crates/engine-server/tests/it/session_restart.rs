//! A restart or deploy keeps the web session (and the app token): same config folder, a second
//! boot, the cookie and the Bearer token still authenticate.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use engine_domain::LibraryRepo;
use engine_server::{Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn send(
    r: &Router,
    method: Method,
    uri: &str,
    hdr: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Vec<String>, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in hdr {
        b = b.header(*k, *v);
    }
    let body = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = r.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        cookies,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn login_body(device: &str) -> Value {
    json!({"username": "alice", "password": "correct horse", "deviceId": device,
           "deviceName": "Browser", "client": "Swiftly Web", "clientVersion": "0.1.0"})
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_keeps_the_web_session() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("media")).unwrap();
    let cfg = Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };

    // First run: sign in like the web (cookie) and like an app (token).
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (st, set, _) = send(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[("x-swiftly-session", "cookie")],
        Some(login_body("web-1")),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pair = |name: &str| {
        set.iter()
            .find(|c| c.starts_with(&format!("{name}=")))
            .map(|c| c.split(';').next().unwrap().to_owned())
            .unwrap()
    };
    let cookie = format!("{}; {}", pair("swiftly_session"), pair("swiftly_csrf"));
    let (_, _, app_login) = send(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(login_body("app-1")),
    )
    .await;
    let bearer = format!("Bearer {}", app_login["token"].as_str().unwrap());
    let (st, _, _) = send(
        &app.router,
        Method::GET,
        "/swiftly/v1/me",
        &[("cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    app.close();
    drop(app);

    // Second run on the same config folder (a restart or a deploy).
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (st, _, me) = send(
        &app.router,
        Method::GET,
        "/swiftly/v1/me",
        &[("cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "the web cookie must still sign in after a restart"
    );
    assert_eq!(me["user"]["name"], "alice");
    let (st, _, _) = send(
        &app.router,
        Method::GET,
        "/swiftly/v1/me",
        &[("authorization", &bearer)],
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "the app token must still sign in after a restart"
    );
    // A write with the cookie and its CSRF value is accepted too.
    let csrf = pair("swiftly_csrf").split_once('=').unwrap().1.to_owned();
    let (st, _, _) = send(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/session",
        &[("cookie", &cookie), ("x-csrf-token", &csrf)],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    app.close();
}

/// Libraries of books are shown to nobody. An app that loaded one before the server stopped showing
/// it hears at its first sync after the start that it is gone, and only then.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_start_an_old_cursor_hears_that_hidden_libraries_are_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir_all(root.join("media/Shelf")).unwrap();
    std::fs::create_dir_all(root.join("media/Films")).unwrap();
    let media = root.join("media").display().to_string();
    let cfg = Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        libraries: Some(format!(
            "Shelf={media}/Shelf:books,Films={media}/Films:movies"
        )),
        ..Config::default()
    };
    let removed = async |router: &Router, bearer: &str, since: &str| -> (Vec<Value>, String) {
        let (st, _, page) = send(
            router,
            Method::GET,
            &format!("/swiftly/v1/sync?since={since}"),
            &[("authorization", bearer)],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        let ids = page["changes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["type"] == "library_removed")
            .map(|c| c["id"].clone())
            .collect();
        (ids, page["cursor"].as_str().unwrap().to_owned())
    };

    let app = boot_with_key(&cfg, default_scanner(), None);
    let (_, _, login) = send(
        &app.router,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(login_body("app-1")),
    )
    .await;
    let bearer = format!("Bearer {}", login["token"].as_str().unwrap());
    let shelf = LibraryRepo::list(app.store().unwrap())
        .unwrap()
        .into_iter()
        .find(|l| l.name == "Shelf")
        .unwrap()
        .id;
    let (ids, first) = removed(&app.router, &bearer, "").await;
    assert!(ids.is_empty(), "a first sync names no hidden library");
    let (ids, cursor) = removed(&app.router, &bearer, &first).await;
    assert!(ids.is_empty(), "nor does one within the same start");
    app.close();
    drop(app);

    let app = boot_with_key(&cfg, default_scanner(), None);
    let (ids, next) = removed(&app.router, &bearer, &cursor).await;
    assert_eq!(ids, [json!(shelf)]);
    let (ids, _) = removed(&app.router, &bearer, &next).await;
    assert!(ids.is_empty(), "once is enough");
    app.close();
}
