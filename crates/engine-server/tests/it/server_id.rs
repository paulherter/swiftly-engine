//! WP4 (switch from Jellyfin): the admin takes over Jellyfin's server id before any app signed
//! in; after one more device it is locked (409). The id shows in `GET /System/Info/Public` at
//! once and after a restart. The env override is covered by the unit test next to `server_id` in `lib.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use engine_server::{Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const JELLYFIN_ID: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";

async fn send(
    r: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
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
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(r: &Router, device: &str) -> String {
    let (st, v) = send(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(
            json!({"username": "alice", "password": "correct horse", "deviceId": device,
                    "deviceName": "Browser", "client": "Swiftly Web", "clientVersion": "0.1.0"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v["token"].as_str().unwrap().to_owned()
}

fn same_id(a: &str, b: &str) -> bool {
    a.replace('-', "").eq_ignore_ascii_case(&b.replace('-', ""))
}

#[tokio::test(flavor = "multi_thread")]
async fn server_id_is_taken_over_before_any_app_and_locked_after() {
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
    let app = boot_with_key(&cfg, default_scanner(), None);
    let r = &app.router;
    let (_, before) = send(r, Method::GET, "/System/Info/Public", None, None).await;
    assert!(!same_id(before["Id"].as_str().unwrap(), JELLYFIN_ID));

    // Only the admin's own session exists: allowed. Garbage is refused, anonymous too.
    let t1 = login(r, "admin-web").await;
    let url = "/swiftly/v1/admin/server-id";
    let (st, _) = send(
        r,
        Method::PUT,
        url,
        None,
        Some(json!({"serverId": JELLYFIN_ID})),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = send(
        r,
        Method::PUT,
        url,
        Some(&t1),
        Some(json!({"serverId": "nope"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = send(
        r,
        Method::PUT,
        url,
        Some(&t1),
        Some(json!({"serverId": JELLYFIN_ID})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["restartRequired"], false);
    let (_, now) = send(r, Method::GET, "/System/Info/Public", None, None).await;
    assert!(same_id(now["Id"].as_str().unwrap(), JELLYFIN_ID), "{now}");
    // Same call again is fine while still no other device.
    let (st, _) = send(
        r,
        Method::PUT,
        url,
        Some(&t1),
        Some(json!({"serverId": JELLYFIN_ID})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Another device signs in: the id is locked, with a clear German text.
    let _t2 = login(r, "an-app").await;
    let other = "ffffffffffffffffffffffffffffffff";
    let (st, v) = send(
        r,
        Method::PUT,
        url,
        Some(&t1),
        Some(json!({"serverId": other})),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "server_id_locked");
    assert!(v["message"].as_str().unwrap().contains("Geräte angemeldet"));
    drop(app);

    // After a restart the Jellyfin id is the server's id, in both API families.
    let app = boot_with_key(&cfg, default_scanner(), None);
    let (st, after) = send(&app.router, Method::GET, "/System/Info/Public", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        same_id(after["Id"].as_str().unwrap(), JELLYFIN_ID),
        "{after}"
    );
}
