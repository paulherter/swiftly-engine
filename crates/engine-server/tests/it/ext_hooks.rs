//! Plugin system option B, layer 1: an inbound webhook token starts a fixed action, a wrong or
//! deleted token is refused, a burst is limited, and a scheduled outbound call reaches its target
//! with the token and address never shown again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::arr1::{login, no_watch_scanner};

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    t: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (st, b) = super::livetv::raw(app, method, uri, t, body).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn app() -> (tempfile::TempDir, engine_server::App) {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::create_dir_all(r.join("media")).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, no_watch_scanner(), None);
    super::arr1::advanced_on(&app);
    (tmp, app)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inbound_token_runs_its_action_and_a_wrong_or_deleted_one_is_refused() {
    let (_tmp, app) = app();
    let rt = &app.router;
    let t = login(rt).await;
    let p = "/swiftly/v1/admin/hooks/inbound";

    // Only the fixed actions are accepted.
    let (st, _) = call(
        rt,
        Method::POST,
        p,
        Some(&t),
        Some(json!({"name": "x", "action": {"type": "rm_rf"}})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Not for anonymous callers.
    let (st, _) = call(rt, Method::GET, p, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, made) = call(
        rt,
        Method::POST,
        p,
        Some(&t),
        Some(json!({"name": "NAS script", "action": {"type": "scan_all"}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    let token = made["token"].as_str().unwrap().to_owned();
    let id = made["id"].as_str().unwrap().to_owned();
    assert_eq!(made["url"], format!("/swiftly/v1/hooks/{token}"));

    // The list never shows the token again.
    let (_, list) = call(rt, Method::GET, p, Some(&t), None).await;
    assert!(!list.to_string().contains(&token));
    assert_eq!(list["hooks"][0]["name"], "NAS script");

    let (st, b) = call(rt, Method::POST, made["url"].as_str().unwrap(), None, None).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["action"], "scan_all");
    let (_, list) = call(rt, Method::GET, p, Some(&t), None).await;
    assert_eq!(list["hooks"][0]["lastResult"], "started");

    // A wrong token and a malformed one are 401.
    let (st, _) = call(
        rt,
        Method::POST,
        &format!("/swiftly/v1/hooks/{}", "0".repeat(64)),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(rt, Method::POST, "/swiftly/v1/hooks/short", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // One hook may be called 6 times a minute (the first call above counted).
    let url = format!("/swiftly/v1/hooks/{token}");
    for _ in 0..5 {
        let (st, _) = call(rt, Method::POST, &url, None, None).await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, _) = call(rt, Method::POST, &url, None, None).await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

    // Deleted: the token is dead.
    let (st, _) = call(rt, Method::DELETE, &format!("{p}/{id}"), Some(&t), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(rt, Method::POST, &url, None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_call_is_sent_with_its_payload_and_its_address_stays_masked() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned());
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await;
        }
    });
    let (_tmp, app) = app();
    let rt = &app.router;
    let t = login(rt).await;
    let p = "/swiftly/v1/admin/hooks/scheduled";

    let (st, _) = call(
        rt,
        Method::POST,
        p,
        Some(&t),
        Some(json!({"name": "x", "url": "ftp://a/b", "every": "daily"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        rt,
        Method::POST,
        p,
        Some(&t),
        Some(json!({"name": "x", "url": "http://169.254.169.254/x", "every": "daily"})),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "the metadata address is refused"
    );
    let (st, _) = call(rt, Method::POST, p, Some(&t), Some(json!({"name": "x", "url": format!("http://127.0.0.1:{port}/secret-path-1234"), "every": "weekly"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, made) = call(
        rt,
        Method::POST,
        p,
        Some(&t),
        Some(json!({"name": "Nightly export", "url": format!("http://127.0.0.1:{port}/secret-path-1234"),
            "every": "daily", "payload": {"job": "export"}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    assert!(!made.to_string().contains("secret-path"));
    let id = made["id"].as_str().unwrap().to_owned();

    let (st, ran) = call(rt, Method::POST, &format!("{p}/{id}/run"), Some(&t), None).await;
    assert_eq!(st, StatusCode::OK, "{ran}");
    assert_eq!(ran["ok"], true, "{ran}");
    let req = rx.recv().await.unwrap();
    assert!(req.starts_with("POST /secret-path-1234 "), "{req}");
    let body: Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["NotificationType"], "ScheduledCall");
    assert_eq!(body["Name"], "Nightly export");
    assert_eq!(body["Payload"]["job"], "export");

    let (_, list) = call(rt, Method::GET, p, Some(&t), None).await;
    assert_eq!(list["calls"][0]["lastOk"], true);
    assert!(!list.to_string().contains("secret-path-1234"));

    let (st, _) = call(rt, Method::DELETE, &format!("{p}/{id}"), Some(&t), None).await;
    assert_eq!(st, StatusCode::OK);
}
