//! OPS-2: `GET /System/ActivityLog/Entries` in Jellyfin's shape.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::UserRepo;
use serde_json::json;
use std::sync::atomic::Ordering;

fn make_admin(w: &World) {
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
}

async fn play(w: &World, token: &str, path: &str) {
    let r = w
        .send(get(path).method(Method::POST).token(token).json(
            json!({"ItemId": w.movie.to_string(), "PositionTicks": 0, "IsPaused": false,
                    "PlayMethod": "DirectPlay", "CanSeek": true}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{path}");
}

#[tokio::test]
async fn the_entries_route_is_for_administrators() {
    let w = world();
    let bob = w.login("bob").await;
    let r = w.send(get("/System/ActivityLog/Entries").token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get("/System/ActivityLog/Entries")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn entries_have_jellyfins_shape_and_filters() {
    let w = world();
    make_admin(&w);
    let bob = w.login("bob").await;
    w.clock.fetch_add(5000, Ordering::SeqCst);
    play(&w, &bob, "/Sessions/Playing").await;
    w.clock.fetch_add(5000, Ordering::SeqCst);
    play(&w, &bob, "/Sessions/Playing/Stopped").await;
    w.clock.fetch_add(5000, Ordering::SeqCst);
    let bad = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "nobody-here", "Pw": "wrong-password-xyz"})),
        )
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
    let root = w.login("alice").await;

    let r = w
        .send(get("/System/ActivityLog/Entries").token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(v["TotalRecordCount"], 5);
    assert_eq!(v["StartIndex"], 0);
    let items = v["Items"].as_array().unwrap();
    let types: Vec<&str> = items.iter().map(|e| e["Type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "AuthenticationSucceeded",
            "AuthenticationFailed",
            "VideoPlaybackStopped",
            "VideoPlayback",
            "AuthenticationSucceeded"
        ]
    );
    let playing = &items[3];
    for key in [
        "Id",
        "Name",
        "Overview",
        "ShortOverview",
        "Type",
        "ItemId",
        "Date",
        "UserId",
        "Severity",
    ] {
        assert!(playing.get(key).is_some(), "{key} missing: {playing}");
    }
    assert!(playing["Id"].is_i64());
    assert_eq!(playing["Severity"], "Information");
    assert_eq!(playing["ItemId"], w.movie.to_string());
    assert_eq!(playing["UserId"], w.bob.to_string());
    assert!(playing["Date"].as_str().unwrap().ends_with('Z'));
    assert_eq!(items[1]["Severity"], "Warning");
    assert_eq!(items[1]["UserId"], "0".repeat(32));
    assert!(!v.to_string().contains("wrong-password-xyz"));

    // Paging.
    let p = w
        .send(get("/System/ActivityLog/Entries?startIndex=3&limit=1").token(&root))
        .await
        .json();
    assert_eq!(p["Items"].as_array().unwrap().len(), 1);
    assert_eq!(p["Items"][0]["Type"], "VideoPlayback");
    assert_eq!(p["TotalRecordCount"], 5);
    assert_eq!(p["StartIndex"], 3);
    // hasUserId.
    let no_user = w
        .send(get("/System/ActivityLog/Entries?hasUserId=false").token(&root))
        .await
        .json();
    assert_eq!(no_user["TotalRecordCount"], 1);
    let with_user = w
        .send(get("/System/ActivityLog/Entries?hasUserId=true").token(&root))
        .await
        .json();
    assert_eq!(with_user["TotalRecordCount"], 4);
    // minDate: the start of the playback is 10 s after the first sign-in.
    let at = items[3]["Date"].as_str().unwrap().to_owned();
    let newer = w
        .send(get(&format!("/System/ActivityLog/Entries?minDate={at}")).token(&root))
        .await
        .json();
    assert_eq!(newer["TotalRecordCount"], 4);
    let bad_date = w
        .send(get("/System/ActivityLog/Entries?minDate=yesterday").token(&root))
        .await;
    assert_eq!(bad_date.status, StatusCode::BAD_REQUEST);
}
