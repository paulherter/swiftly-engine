//! The subtitle address carries the key of the person (`?ApiKey=`). It shows in no log line, also not
//! in the most talkative log, and not in the support bundle.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner, logring_writer};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PATH: &str = "/Videos/0123456789abcdef0123456789abcdef/0123456789abcdef0123456789abcdef/Subtitles/3/0/Stream.vtt";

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

/// How often the address shows (the log has paths in small letters).
fn times(text: &str) -> usize {
    let (text, path) = (text.to_lowercase(), PATH.to_lowercase());
    text.matches(&path).count()
}

async fn call(r: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = r.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// Signs in and opens a subtitle address with the key in it, in each spelling; returns the key.
async fn open_subtitle(r: &Router) -> String {
    let body = json!({"username": "alice", "password": "correct horse", "deviceId": "tv",
                      "deviceName": "TV", "client": "Test", "clientVersion": "1"});
    let login = Request::post("/swiftly/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (st, b) = call(r, login).await;
    assert_eq!(st, StatusCode::OK);
    let key = serde_json::from_str::<Value>(&b).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned();
    for name in ["ApiKey", "api_key", "Api%4Bey"] {
        let req = Request::get(format!("{PATH}?{name}={key}"))
            .body(Body::empty())
            .unwrap();
        // The key is taken, the title does not exist.
        assert_eq!(call(r, req).await.0, StatusCode::NOT_FOUND, "{name}");
    }
    key
}

fn config(root: &std::path::Path) -> Config {
    std::fs::create_dir_all(root.join("media")).unwrap();
    Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    }
}

#[tokio::test]
async fn the_key_of_a_subtitle_address_is_in_no_log_line() {
    let cap = Capture::default();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(cap.clone())
        .with_ansi(false)
        .finish();
    let _log = tracing::subscriber::set_default(sub);
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    let key = open_subtitle(&app.router).await;
    app.close();
    let log = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
    assert_eq!(times(&log), 3, "the three requests are logged: {log}");
    assert!(!log.contains(&key), "the key is in the log");
}

#[tokio::test]
async fn the_key_of_a_subtitle_address_is_not_in_the_support_bundle() {
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(logring_writer::Tee)
        .with_ansi(false)
        .finish();
    let _log = tracing::subscriber::set_default(sub);
    let tmp = tempfile::tempdir().unwrap();
    let app = boot_with_key(&config(tmp.path()), default_scanner(), None);
    let key = open_subtitle(&app.router).await;
    // A line that names the whole address, as a careless message might.
    tracing::warn!("could not open {PATH}?ApiKey={key}");
    let req = Request::get("/swiftly/v1/admin/support-bundle")
        .header("authorization", format!("Bearer {key}"))
        .body(Body::empty())
        .unwrap();
    let (st, bundle) = call(&app.router, req).await;
    app.close();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(times(&bundle), 4, "the lines are in it");
    assert!(!bundle.contains(&key), "the key is in the bundle");
}
