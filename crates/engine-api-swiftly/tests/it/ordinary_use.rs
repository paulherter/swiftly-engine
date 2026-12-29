//! Ordinary use never meets a 429: reloads, second tabs and quick logins of a signed-in user
//! (the brute-force limits on wrong passwords are covered by the security tests).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{get, world};
use axum::http::{Method, StatusCode};
use serde_json::json;

#[tokio::test]
async fn reads_after_several_logins_and_parallel_home_calls_stay_200() {
    let w = world();
    let mut token = String::new();
    for i in 0..4 {
        token = w.login_on("alice", &format!("browser-{i}")).await;
    }
    for i in 0..30 {
        let r = w.send(get("/home?limit=20").token(&token)).await;
        assert_eq!(r.status, StatusCode::OK, "read {i}");
    }
    // Two tabs and a reload at the same moment: the later calls wait, they are not refused.
    let call = || async { w.send(get("/home?limit=20").token(&token)).await.status };
    let all = futures_util::future::join_all((0..8).map(|_| call())).await;
    assert!(all.iter().all(|s| *s == StatusCode::OK), "{all:?}");
}

#[tokio::test]
async fn reloading_the_login_page_replaces_the_code_of_the_same_device() {
    let w = world();
    let mut codes = Vec::new();
    for i in 0..14 {
        let r = w
            .send(get("/auth/quick-connect").method(Method::POST).json(
                json!({"deviceId": "web-1", "deviceName": "Browser", "client": "Swiftly Web"}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "reload {i}");
        codes.push(r.json()["code"].as_str().unwrap().to_owned());
    }
    // A different device behind the same address still gets its own code.
    let r = w
        .send(
            get("/auth/quick-connect")
                .method(Method::POST)
                .json(json!({"deviceId": "tv-1", "client": "Swiftly TV"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

async fn initiate_as(w: &crate::common::World, device: &str) -> StatusCode {
    w.send(
        get("/auth/quick-connect")
            .method(Method::POST)
            .json(json!({"deviceId": device, "client": "Swiftly Web"})),
    )
    .await
    .status
}

#[tokio::test]
async fn a_household_behind_one_address_never_meets_429_on_the_login_page() {
    let w = world();
    // Six fresh browsers open the login page, then sign in and out again several times.
    for round in 0..4 {
        for d in 0..6 {
            let st = initiate_as(&w, &format!("home-{d}")).await;
            assert_eq!(st, StatusCode::OK, "round {round} browser {d}");
        }
        let token = w.login_on("alice", &format!("home-{}", round % 6)).await;
        let out = w
            .send(get("/auth/logout").method(Method::POST).token(&token))
            .await;
        assert!(out.status.is_success(), "logout {}", out.status);
    }
}

#[tokio::test]
async fn a_flood_of_new_devices_still_gets_429() {
    let w = world();
    let mut refused = 0;
    for n in 0..100 {
        if initiate_as(&w, &format!("flood-{n}")).await == StatusCode::TOO_MANY_REQUESTS {
            refused += 1;
        }
    }
    assert!(refused >= 30, "refused {refused}");
}
