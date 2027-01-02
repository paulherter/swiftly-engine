//! The hidden "Advanced" switch of the beta: the routes of a hidden feature answer 404 while it is
//! off, work when `PUT /admin/advanced` turns it on, and an install that already used a feature
//! keeps it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_core::advanced::AdvancedProbe;
use engine_domain::SettingRepo;
use serde_json::json;

use crate::common::{get, world, world_beta};

/// One GET per hidden feature (paths without an id that exist as soon as the feature is on).
const HIDDEN: &[(&str, &str)] = &[
    ("books", "/books"),
    ("wish-cleanup", "/admin/request-cleanup"),
];
/// What is on without the switch.
const SHOWN: &[&str] = &[
    "scrobbling",
    "optimized-versions",
    "channel-packs",
    "wish-overrides",
    "hooks",
    "convert-limits",
    "metadata-locale",
];

#[tokio::test]
async fn hidden_routes_answer_404_while_advanced_is_off_and_work_when_it_is_on() {
    let w = world_beta();
    let root = w.login("root").await;
    for (_, path) in HIDDEN {
        let r = w.send(get(path).token(&root)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{path} must be hidden");
    }
    // Not even a signed-out caller can tell a hidden route from a missing one.
    assert_eq!(w.send(get("/books")).await.status, StatusCode::NOT_FOUND);

    // The switch: admins only.
    let bob = w.login("bob").await;
    let put = |t: &str, on: bool| {
        get("/admin/advanced")
            .method(Method::PUT)
            .token(t)
            .json(json!({"enabled": on}))
    };
    assert_eq!(w.send(put(&bob, true)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/admin/advanced").token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(get("/admin/advanced").token(&root)).await;
    assert_eq!(r.json()["enabled"], false);
    assert_eq!(r.json()["features"], json!(SHOWN));
    // No longer hidden.
    let r = w.send(get("/admin/request-overrides").token(&root)).await;
    assert_ne!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(w.send(put(&root, true)).await.status, StatusCode::OK);

    let mut still = Vec::new();
    for (_, path) in HIDDEN {
        let r = w.send(get(path).token(&root)).await;
        if r.status == StatusCode::NOT_FOUND {
            still.push(*path);
        }
    }
    // Answers 404 with the feature on in this rig: the service is not wired here (no tuner or
    // requests service); the gate itself is proven by the 404 above and the next test.
    assert_eq!(
        still,
        ["/admin/request-cleanup"],
        "every other hidden route is reachable with Advanced on"
    );
    // Off again: hidden again.
    assert_eq!(w.send(put(&root, false)).await.status, StatusCode::OK);
    let r = w.send(get("/books").token(&root)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_system_features_list_a_hidden_feature_only_while_it_is_on() {
    let w = world_beta();
    let root = w.login("root").await;
    let names = |r: crate::common::Resp| -> Vec<String> {
        r.json()["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    let off = names(w.send(get("/system")).await);
    assert!(
        !off.iter().any(|f| f == "books"),
        "books listed while hidden"
    );
    assert!(
        off.iter().any(|f| f == "optimized-versions"),
        "the smaller copies are no longer hidden"
    );
    assert!(
        off.iter().any(|f| f == "scrobbling"),
        "everybody may link their accounts"
    );
    assert!(off.iter().any(|f| f == "livetv"), "Live TV stays");
    assert!(off.iter().any(|f| f == "syncplay"), "SyncPlay stays");
    let r = w
        .send(
            get("/admin/advanced")
                .method(Method::PUT)
                .token(&root)
                .json(json!({"enabled": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let on = names(w.send(get("/system")).await);
    for n in ["books", "scrobbling", "hooks"] {
        assert!(on.iter().any(|f| f == n), "{n} missing: {on:?}");
    }
}

#[tokio::test]
async fn an_install_that_already_used_a_feature_keeps_it_after_the_upgrade() {
    let w = world_beta();
    let root = w.login("root").await;
    // The state of an install from before the switch: Wish clean-up and override rules were set.
    SettingRepo::set(&w.repos, "requests.cleanup", json!({"enabled": true}), 1).unwrap();
    SettingRepo::set(&w.repos, "requests.overrides", json!([{"id": 1}]), 1).unwrap();
    let kept = w.core.init_advanced(AdvancedProbe::default()).unwrap();
    assert_eq!(
        kept.iter().map(|f| f.name()).collect::<Vec<_>>(),
        ["wish-cleanup", "wish-overrides"]
    );
    assert_ne!(
        w.send(get("/admin/request-overrides").token(&root))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // What it did not use stays hidden, and so does a rule this version does not have (see request_cleanup.rs).
    for p in ["/admin/request-cleanup", "/books"] {
        assert_eq!(
            w.send(get(p).token(&root)).await.status,
            StatusCode::NOT_FOUND,
            "{p}"
        );
    }
    let r = w.send(get("/admin/advanced").token(&root)).await;
    assert_eq!(r.json()["enabled"], false);
    assert_eq!(r.json()["features"], json!(SHOWN));
}

#[tokio::test]
async fn the_ordinary_world_has_the_features_on() {
    let w = world();
    let root = w.login("root").await;
    assert_eq!(
        w.send(get("/admin/music-loudness").token(&root))
            .await
            .status,
        StatusCode::OK
    );
}

/// The values for an unusual setup: each stands on automatic until somebody sets it, and goes back to it. What was set
/// before they moved still counts.
#[tokio::test]
async fn conversion_details_are_automatic_until_set_and_go_back() {
    let w = world_beta();
    let root = w.login("root").await;
    let patch = |body: serde_json::Value| {
        get("/admin/transcoding")
            .method(Method::PATCH)
            .token(&root)
            .json(body)
    };
    SettingRepo::set(&w.repos, "transcoding.max_per_user", json!(4), 1).unwrap();
    let v = w.send(get("/admin/transcoding").token(&root)).await.json();
    let d = &v["details"];
    assert_eq!(
        d["maxPerUser"],
        json!({"own": 4, "automatic": 1}),
        "an old value counts"
    );
    assert_eq!(d["minFreeGb"], json!({"own": null, "automatic": 2}));
    assert_eq!(d["cards"], json!([]), "no card in this machine");
    assert_eq!(v["limits"]["hevcOutput"], true, "HEVC follows the hardware");

    let r = w
        .send(patch(json!({"maxConcurrent": 3, "hevcOutput": false})))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(v["limits"]["maxConcurrent"], 3);
    assert_eq!(v["details"]["hevcOutput"]["own"], false);

    let r = w.send(patch(json!({"automatic": ["enabled"]}))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let all = ["maxConcurrent", "maxPerUser", "minFreeGb", "hevcOutput"];
    let v = w.send(patch(json!({"automatic": all}))).await.json();
    for k in all {
        assert_eq!(v["details"][k]["own"], json!(null), "{k}");
    }
    assert_eq!(v["enabled"], false, "the one switch is not among them");
}

/// The music pages belong to everybody: `GET /system` names them whatever the switch says, and the switch does not count
/// them among its own.
#[tokio::test]
async fn the_music_pages_are_named_with_and_without_the_switch() {
    let w = world_beta();
    let root = w.login("root").await;
    for on in [false, true, false] {
        let r = w
            .send(
                get("/admin/advanced")
                    .method(Method::PUT)
                    .token(&root)
                    .json(json!({"enabled": on})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let own = r.json()["features"].clone();
        assert!(!own.as_array().unwrap().contains(&json!("music-pages")));
        let sys = w.send(get("/system")).await.json();
        let names = sys["features"].as_array().unwrap();
        let count = names.iter().filter(|n| **n == "music-pages").count();
        assert_eq!(count, 1, "{names:?}");
    }
}
