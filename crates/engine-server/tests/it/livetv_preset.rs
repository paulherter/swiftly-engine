//! LIVE-4: the admin side of the built-in broadcaster list and of guide fallbacks. Switching the
//! list on is not done here because it would start a download of the real guide file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::json;

use super::livetv::{call, login};

#[tokio::test(flavor = "multi_thread")]
async fn presets_are_listed_off_by_default_and_a_fallback_needs_a_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    std::fs::write(r.join("config/a.xml"), "<tv></tv>").unwrap();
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
    let app = boot_with_key(&cfg, default_scanner(), None);
    super::arr1::advanced_on(&app);
    let rt = &app.router;
    let (_, v1) = login(rt).await;

    let (st, ov) = call(rt, Method::GET, "/swiftly/v1/admin/livetv", Some(&v1), None).await;
    assert_eq!(st, StatusCode::OK);
    let p = &ov["presets"][0];
    assert_eq!(p["id"], "oeffentlich-rechtlich");
    assert_eq!(p["enabled"], false);
    assert_eq!(p["channels"], 19);
    assert!(ov["tuners"].as_array().unwrap().is_empty());

    // Unknown preset; switching an off preset off changes nothing; a bad body is refused.
    let put = |id: &'static str, body: serde_json::Value| {
        call(
            rt,
            Method::PUT,
            Box::leak(format!("/swiftly/v1/admin/livetv/presets/{id}").into_boxed_str()),
            Some(&v1),
            Some(body),
        )
    };
    assert_eq!(
        put("nope", json!({"enabled": true})).await.0,
        StatusCode::NOT_FOUND
    );
    let (st, b) = put("oeffentlich-rechtlich", json!({"enabled": false})).await;
    assert_eq!((st, &b["enabled"]), (StatusCode::OK, &json!(false)));
    assert!(
        put("oeffentlich-rechtlich", json!({"on": 1}))
            .await
            .0
            .is_client_error()
    );
    // Nobody but an admin: no token, no access.
    let (st, _) = call(
        rt,
        Method::PUT,
        "/swiftly/v1/admin/livetv/presets/oeffentlich-rechtlich",
        None,
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Guide chain: a fallback names a primary; a fallback of a fallback and an unknown primary fail.
    let path = r.join("config/a.xml").canonicalize().unwrap();
    let src = path.to_string_lossy().to_string();
    let add = |body: serde_json::Value| {
        call(
            rt,
            Method::POST,
            "/swiftly/v1/admin/livetv/guides",
            Some(&v1),
            Some(body),
        )
    };
    let (st, a) = add(json!({"name": "A", "source": src})).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let (st, b) =
        add(json!({"name": "B", "source": src, "fallbackOf": a["id"], "minChannels": 5})).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(
        (&b["fallbackOf"], &b["position"], &b["minChannels"]),
        (&a["id"], &json!(1), &json!(5))
    );
    let (st, _) = add(json!({"name": "C", "source": src, "fallbackOf": b["id"]})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = add(
        json!({"name": "D", "source": src, "fallbackOf": "00000000-0000-4000-8000-000000000000"}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = add(json!({"name": "E", "source": src, "minChannels": 0})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Removing the primary removes its fallback.
    let uri = format!(
        "/swiftly/v1/admin/livetv/guides/{}",
        a["id"].as_str().unwrap()
    );
    assert_eq!(
        call(rt, Method::DELETE, &uri, Some(&v1), None).await.0,
        StatusCode::OK
    );
    let (_, ov) = call(rt, Method::GET, "/swiftly/v1/admin/livetv", Some(&v1), None).await;
    assert!(ov["guides"].as_array().unwrap().is_empty(), "{ov}");
}
