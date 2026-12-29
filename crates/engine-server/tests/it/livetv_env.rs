//! LIVE-5: `SWIFTLY_LIVETV_PRESETS` switches built-in channel lists on at start, once, never off.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login};

fn config(r: &std::path::Path, presets: &str) -> Config {
    Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        livetv_presets: presets.into(),
        ..Config::default()
    }
}

async fn overview(cfg: &Config) -> Value {
    let app = boot_with_key(cfg, default_scanner(), None);
    let (_, v1) = login(&app.router).await;
    let (st, ov) = call(
        &app.router,
        Method::GET,
        "/swiftly/v1/admin/livetv",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    ov
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_from_the_variable_is_on_after_start_once_and_never_off() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();

    // An unknown id is skipped, the known one is switched on with its tuner and guides.
    let ov = overview(&config(r, " nope , oeffentlich-rechtlich ,")).await;
    assert_eq!(ov["presets"][0]["enabled"], true);
    assert_eq!(ov["tuners"].as_array().unwrap().len(), 1);
    assert_eq!(ov["tuners"][0]["preset"], "oeffentlich-rechtlich");
    assert_eq!(ov["tuners"][0]["health"]["notes"], json!([]));
    let guides = ov["guides"].as_array().unwrap().len();
    assert!(guides >= 1);

    // A second start with the same variable changes nothing (no second tuner, no second guide).
    let ov = overview(&config(r, "oeffentlich-rechtlich")).await;
    assert_eq!(ov["tuners"].as_array().unwrap().len(), 1);
    assert_eq!(ov["guides"].as_array().unwrap().len(), guides);

    // A start without the variable never switches it off.
    let ov = overview(&config(r, "")).await;
    assert_eq!(ov["presets"][0]["enabled"], true);
    assert_eq!(ov["tuners"].as_array().unwrap().len(), 1);
}
