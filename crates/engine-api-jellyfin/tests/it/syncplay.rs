//! SyncPlay is not offered: every route answers like a Jellyfin server whose user lacks the right,
//! the user policy says `None` whatever is stored or sent, and the clock route stays.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{self, get};

use axum::http::{Method, StatusCode};
use engine_domain::UserRepo;
use serde_json::json;

#[tokio::test]
async fn every_syncplay_route_refuses_everybody_like_an_account_without_the_right() {
    let w = common::world();
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let (admin, bob) = (w.login("alice").await, w.login("bob").await);
    let mut seen = 0;
    for (path, methods) in engine_api_jellyfin::route_table() {
        if !path.starts_with("/syncplay/") {
            continue;
        }
        let uri = path.replace("{id}", &w.movie.to_string());
        for m in methods {
            seen += 1;
            let method: Method = m.parse().unwrap();
            // No body, or a full one: the answer never depends on it.
            for token in [&admin, &bob] {
                let r = w.send(get(&uri).method(method.clone()).token(token)).await;
                assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {path}");
                if *m == "POST" {
                    let r = w
                        .send(
                            get(&uri)
                                .method(method.clone())
                                .token(token)
                                .json(json!({"GroupName": "Abend", "Ping": 20})),
                        )
                        .await;
                    assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {path}");
                }
            }
        }
    }
    assert_eq!(seen, 22, "all SyncPlay routes of Jellyfin are registered");
}

#[tokio::test]
async fn the_user_policy_says_none_so_that_apps_hide_it() {
    let w = common::world();
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let t = w.login("alice").await;
    let me = w.send(get("/Users/Me").token(&t)).await.json();
    assert_eq!(me["Policy"]["SyncPlayAccess"], "None");
    // A client that sends the right back with the whole policy changes nothing.
    let bob = w.bob.to_string();
    let r = w
        .send(
            get(&format!("/Users/{bob}/Policy"))
                .method(Method::POST)
                .token(&t)
                .json(json!({"SyncPlayAccess": "CreateAndJoinGroups"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w.send(get(&format!("/Users/{bob}")).token(&t)).await;
    assert_eq!(r.json()["Policy"]["SyncPlayAccess"], "None");
}

#[tokio::test]
async fn the_clock_route_answers_the_time() {
    let w = common::world();
    let j = w.send(get("/GetUtcTime")).await.json();
    assert!(j["RequestReceptionTime"].as_str().unwrap().ends_with('Z'));
    assert!(
        j["ResponseTransmissionTime"].as_str().unwrap()
            >= j["RequestReceptionTime"].as_str().unwrap()
    );
}
