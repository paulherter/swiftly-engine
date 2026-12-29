//! OPS-2: the activity log. Sign-ins and administrator changes leave lines, `GET /admin/activity`
//! pages them newest first for administrators only, and lines older than 90 days are pruned.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use common::{get, world};
use engine_domain::{ACTIVITY_KEEP_MS, ActivityEntry, ActivityQuery, ActivityRepo};
use serde_json::json;

const DAY: i64 = 24 * 60 * 60 * 1000;

async fn bad_login(w: &common::World, user: &str) {
    let r =
        w.send(get("/auth/login").method(Method::POST).json(
            json!({"username": user, "password": "wrong-password-xyz", "deviceId": "dev-x"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn only_administrators_read_the_log() {
    let w = world();
    let bob = w.login("bob").await;
    let r = w.send(get("/admin/activity").token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get("/admin/activity")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn sign_ins_and_admin_changes_become_lines_newest_first() {
    let w = world();
    let bob = w.login("bob").await;
    w.clock.fetch_add(1000, Ordering::SeqCst);
    bad_login(&w, "bob").await;
    w.clock.fetch_add(1000, Ordering::SeqCst);
    bad_login(&w, "nobody-here").await;
    w.clock.fetch_add(1000, Ordering::SeqCst);
    let root = w.login("root").await;
    w.clock.fetch_add(1000, Ordering::SeqCst);
    let r = w
        .send(
            get("/admin/users")
                .method(Method::POST)
                .token(&root)
                .json(json!({"name": "carol"})),
        )
        .await;
    assert!(r.status.is_success(), "{:?}", r.json());
    let _ = bob;

    let r = w.send(get("/admin/activity").token(&root)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    let types: Vec<&str> = v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        [
            "UserCreated",
            "AuthenticationSucceeded",
            "AuthenticationFailed",
            "AuthenticationFailed",
            "AuthenticationSucceeded"
        ]
    );
    assert_eq!(v["total"], 5);
    assert!(v["nextCursor"].is_null());
    let at: Vec<i64> = v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["at"].as_i64().unwrap())
        .collect();
    assert!(at.windows(2).all(|p| p[0] > p[1]), "newest first: {at:?}");
    // An unknown name has no person; a known one has.
    let failed: Vec<_> = v["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "AuthenticationFailed")
        .collect();
    assert!(failed[0]["userId"].is_null());
    assert!(failed[1]["userId"].is_string());
    assert_eq!(failed[0]["severity"], "warning");
    // A password never reaches the log.
    assert!(!v.to_string().contains("wrong-password-xyz"));
}

#[tokio::test]
async fn paging_and_filters() {
    let w = world();
    let root = w.login("root").await;
    for i in 0..5 {
        w.clock.fetch_add(1000, Ordering::SeqCst);
        bad_login(&w, &format!("ghost{i}")).await;
    }
    let first = w
        .send(get("/admin/activity?limit=2").token(&root))
        .await
        .json();
    assert_eq!(first["entries"].as_array().unwrap().len(), 2);
    assert_eq!(first["total"], 6);
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    assert_eq!(cursor, "o2");
    let second = w
        .send(get(&format!("/admin/activity?limit=2&cursor={cursor}")).token(&root))
        .await
        .json();
    assert!(
        first["entries"][1]["at"].as_i64().unwrap() >= second["entries"][0]["at"].as_i64().unwrap()
    );
    let last = w
        .send(get("/admin/activity?limit=2&cursor=o4").token(&root))
        .await
        .json();
    assert_eq!(last["entries"].as_array().unwrap().len(), 2);
    assert!(last["nextCursor"].is_null());
    let bad = w.send(get("/admin/activity?cursor=zz").token(&root)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // hasUser=false: the five failed sign-ins of unknown names; true: the one real sign-in.
    let none = w
        .send(get("/admin/activity?hasUser=false").token(&root))
        .await
        .json();
    assert_eq!(none["total"], 5);
    let some = w
        .send(get("/admin/activity?hasUser=true").token(&root))
        .await
        .json();
    assert_eq!(some["total"], 1);
    // since: only the newest two.
    let newest = first["entries"][1]["at"].as_i64().unwrap();
    let since = w
        .send(get(&format!("/admin/activity?since={newest}")).token(&root))
        .await
        .json();
    assert_eq!(since["total"], 2);
}

#[tokio::test]
async fn lines_older_than_90_days_are_pruned_by_the_sweep() {
    let w = world();
    let root = w.login("root").await;
    let s = w.session(&root);
    let t0 = w.clock.load(Ordering::SeqCst);
    // The login line is at t0. A day short of the limit nothing goes.
    w.clock.fetch_add(ACTIVITY_KEEP_MS - DAY, Ordering::SeqCst);
    w.core.sweep();
    let (rows, total) = w
        .core
        .activity(
            &s,
            ActivityQuery {
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!((rows.len(), total), (1, 1));
    // Two days later (past 90 days, and an hour after the last prune) it is gone, a fresh line stays.
    w.clock.fetch_add(2 * DAY, Ordering::SeqCst);
    ActivityRepo::add_activity(
        &w.repos,
        ActivityEntry {
            id: 0,
            at: w.clock.load(Ordering::SeqCst),
            kind: "Test".into(),
            name: "fresh".into(),
            overview: None,
            severity: "info".into(),
            user_id: None,
            item_id: None,
        },
    )
    .unwrap();
    w.core.sweep();
    let (rows, total) = w
        .core
        .activity(
            &s,
            ActivityQuery {
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows[0].name, "fresh");
    assert!(rows[0].at > t0 + ACTIVITY_KEEP_MS);
}
