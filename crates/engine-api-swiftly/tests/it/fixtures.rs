//! E-7: recorded JSON fixtures of the v1 routes the Swiftly Player calls. They are produced by
//! this test from a seeded test server (never written by hand) and land in
//! `crates/swiftly-proto/tests/fixtures/v1/`, where `swiftly-proto` deserialises each one.
//!
//! `UPDATE_FIXTURES=1 cargo test -p engine-api-swiftly --test it fixtures` rewrites the files.
//! Without it the test compares the shape (keys and value types) of a fresh answer with the
//! stored file, so a route that changes its answer fails here until the fixtures are refreshed.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{get, world};
use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::{Value, json};
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../swiftly-proto/tests/fixtures/v1")
}

/// Keys and value types only; an array is described by its first element.
fn shape(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), shape(v))).collect()),
        Value::Array(a) => Value::Array(a.first().map(shape).into_iter().collect()),
        Value::String(_) => json!("string"),
        Value::Number(_) => json!("number"),
        Value::Bool(_) => json!("bool"),
        Value::Null => json!("null"),
    }
}

/// Secrets and one-time values never go into a fixture.
fn scrub(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                if k == "token" {
                    *x = json!("fixture-token");
                } else {
                    scrub(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(scrub),
        Value::String(s) => {
            if let Some(i) = s.find("sig=") {
                s.truncate(i + 4);
                s.push_str("fixture-signature");
            }
        }
        _ => {}
    }
}

fn record(name: &str, mut v: Value) {
    scrub(&mut v);
    let path = dir().join(format!("{name}.json"));
    if std::env::var_os("UPDATE_FIXTURES").is_some() {
        std::fs::create_dir_all(dir()).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap() + "\n").unwrap();
        return;
    }
    let stored: Value = serde_json::from_str(
        &std::fs::read_to_string(&path)
            .unwrap_or_else(|_| panic!("{name}: fixture missing, run with UPDATE_FIXTURES=1")),
    )
    .unwrap();
    assert_eq!(
        shape(&stored),
        shape(&v),
        "{name}: the answer changed shape"
    );
}

#[tokio::test]
async fn the_v1_fixtures_match_what_the_routes_answer() {
    let w = world();
    // A picture with blurhash and colour on the movie, so the item fixtures carry `image`.
    let poster = w.root.join("movies").join("poster.jpg");
    ImageRepo::set(
        &w.repos,
        ImageRow {
            id: Id::from_bytes([40; 16]),
            owner: ImageOwner::Item,
            owner_id: w.movie,
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: poster.to_string_lossy().into_owned(),
            width: Some(2000),
            height: Some(3000),
            blurhash: Some("LKO2?U%2Tw=w]~RBVZRi};RPxuwH".into()),
            dominant_rgb: Some(0x2a3b4c),
            tag: "t1".into(),
            fetched_at: 1,
        },
    )
    .unwrap();

    let sys = w.send(get("/system")).await;
    assert_eq!(sys.status, StatusCode::OK);
    record("system", sys.json());

    let login = w
        .send(get("/auth/login").method(Method::POST).json(json!(
            {"username": "alice", "password": "secret-pass", "deviceId": "fixture-device",
             "deviceName": "Fixture TV", "client": "swiftly-player", "clientVersion": "1.1.2"}
        )))
        .await;
    assert_eq!(login.status, StatusCode::OK);
    record("auth-login", login.json());
    let t = login.json()["token"].as_str().unwrap().to_owned();

    for (name, uri) in [
        ("me", "/me".to_owned()),
        ("libraries", "/libraries".into()),
        ("items", format!("/items?libraryId={}", w.lib_movies)),
        ("item", format!("/items/{}", w.movie)),
        ("item-episode", format!("/items/{}", w.ep1)),
        ("home", "/home".into()),
        ("sync", "/sync".into()),
        ("user-data", format!("/user-data/{}", w.movie)),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{name}: {}",
            String::from_utf8_lossy(&r.body)
        );
        record(name, r.json());
    }

    let plan = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(&t)
                .json(json!({
                    "itemId": w.movie.to_string(),
                    "capabilities": {
                        "containers": ["matroska", "mp4"],
                        "videoCodecs": ["h264", "hevc"],
                        "audioCodecs": ["aac", "eac3"],
                        "subtitles": ["subrip"],
                        "maxHeight": 2160, "hdr": true, "dv": false
                    }
                })),
        )
        .await;
    assert_eq!(plan.status, StatusCode::OK);
    record("playback-plan", plan.json());

    let patched = w
        .send(
            get(&format!("/user-data/{}", w.movie))
                .method(Method::PATCH)
                .token(&t)
                .json(json!({"played": true, "positionMs": 0})),
        )
        .await;
    assert_eq!(patched.status, StatusCode::OK);
    record("user-data-patched", patched.json());

    let err = w
        .send(get("/items/00000000000000000000000000000000").token(&t))
        .await;
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    record("error", err.json());
}

#[tokio::test]
async fn items_carry_their_pictures_and_the_image_route_takes_q() {
    let w = world();
    let t = w.login("alice").await;
    let poster = w.root.join("movies").join("poster.jpg");
    for (n, (kind, tag)) in [("primary", "p1"), ("backdrop", "b1"), ("clearlogo", "l1")]
        .into_iter()
        .enumerate()
    {
        ImageRepo::set(
            &w.repos,
            ImageRow {
                id: Id::from_bytes([60 + n as u8; 16]),
                owner: ImageOwner::Item,
                owner_id: w.movie,
                kind: kind.into(),
                idx: 0,
                source: "local".into(),
                path: poster.to_string_lossy().into_owned(),
                width: Some(2),
                height: Some(3),
                blurhash: (kind == "primary").then(|| "LKO2?U%2Tw=w]~RBVZRi};RPxuwH".into()),
                dominant_rgb: (kind == "primary").then_some(0x0a0b0c),
                tag: tag.into(),
                fetched_at: 1,
            },
        )
        .unwrap();
    }
    let v = w
        .send(get(&format!("/items/{}", w.movie)).token(&t))
        .await
        .json();
    assert_eq!(v["image"]["tag"], "p1");
    assert_eq!(v["image"]["color"], "#0a0b0c");
    assert_eq!(v["image"]["blurhash"], "LKO2?U%2Tw=w]~RBVZRi};RPxuwH");
    assert_eq!(v["images"]["backdrop"]["tag"], "b1");
    assert_eq!(v["images"]["logo"]["tag"], "l1");
    assert!(v["images"]["backdrop"].get("blurhash").is_none());

    let r = w
        .send(get(&format!(
            "/images/{}/primary?tag=p1&w=100&q=70",
            w.movie
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}
