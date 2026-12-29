//! Several sign-ins of one person: one session per device, never one per person.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::json;

async fn me_status(w: &common::World, token: &str) -> StatusCode {
    w.send(get("/me").token(token)).await.status
}

#[tokio::test]
async fn two_devices_of_one_person_stay_signed_in_and_the_same_device_replaces_itself() {
    let w = world();
    let a = w.login_on("alice", "browser-a").await;
    let b = w.login_on("alice", "browser-b").await;
    assert_eq!(me_status(&w, &a).await, StatusCode::OK);
    assert_eq!(me_status(&w, &b).await, StatusCode::OK);
    // the same device signs in again: its old session ends, the other device is untouched
    let a2 = w.login_on("alice", "browser-a").await;
    assert_eq!(me_status(&w, &a).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me_status(&w, &a2).await, StatusCode::OK);
    assert_eq!(me_status(&w, &b).await, StatusCode::OK);
}

#[tokio::test]
async fn clients_without_a_device_id_never_replace_each_other() {
    let w = world();
    let login = || async {
        let r = w
            .send(
                get("/auth/login")
                    .method(Method::POST)
                    .json(json!({"username": "alice", "password": "secret-pass"})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        r.json()["token"].as_str().unwrap().to_owned()
    };
    let first = login().await;
    let second = login().await;
    let blank = w.login_on("alice", "").await;
    for t in [&first, &second, &blank] {
        assert_eq!(me_status(&w, t).await, StatusCode::OK);
    }
}
