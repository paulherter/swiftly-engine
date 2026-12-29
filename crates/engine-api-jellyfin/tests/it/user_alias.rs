//! An old user id kept from an import (Jellyfin GUID) keeps working on the Jellyfin routes, and
//! `AuthenticateByName` reports it as the user's id.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use engine_domain::{Id, UserRepo};

const OLD: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f9";

#[tokio::test]
async fn old_id_works_on_user_routes_and_is_what_login_reports() {
    let w = world();
    let old = Id::from_hex(OLD).unwrap();
    let (alice, bob) = (w.alice, w.bob);
    assert!(w.repos.add_alias(alice, old, "jellyfin", 1).unwrap());
    let ta = w.login("alice").await;
    let tb = w.login("bob").await;

    // The old id names alice on every /Users/{id}/... route.
    let r = w.send(get(&format!("/Users/{OLD}/Items")).token(&ta)).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(get(&format!("/Users/{OLD}/Views")).token(&ta)).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(get(&format!("/Users/{OLD}")).token(&ta)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["Name"], "alice");
    let r = w
        .send(get(&format!("/Users/{alice}/Items")).token(&ta))
        .await;
    assert_eq!(r.status, StatusCode::OK, "the engine id still works");

    // Someone else's alias is not yours.
    let r = w.send(get(&format!("/Users/{OLD}/Items")).token(&tb)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_ne!(alice, bob);

    // The sign-in answer and /Users/Me carry the old id, so apps that stored it recognise the user.
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(serde_json::json!({"Username": "alice", "Pw": "secret-pass"})),
        )
        .await;
    let j = r.json();
    assert_eq!(j["User"]["Id"].as_str().unwrap().replace('-', ""), OLD);
    assert_eq!(
        j["SessionInfo"]["UserId"]
            .as_str()
            .unwrap()
            .replace('-', ""),
        OLD
    );
    // Signing in again on the same device replaces the earlier session, so use the new token.
    let ta = j["AccessToken"].as_str().unwrap().to_owned();
    let me = w.send(get("/Users/Me").token(&ta)).await.json();
    assert_eq!(me["Id"].as_str().unwrap().replace('-', ""), OLD);
    // A user without an alias reports the engine id.
    let me = w.send(get("/Users/Me").token(&tb)).await.json();
    assert_eq!(me["Id"].as_str().unwrap().replace('-', ""), bob.to_string());
}

/// Apps name the person by the old id in `?userId=` too: what they save must land on the account.
#[tokio::test]
async fn settings_and_pin_are_saved_under_the_old_id() {
    let w = world();
    let old = Id::from_hex(OLD).unwrap();
    assert!(w.repos.add_alias(w.alice, old, "jellyfin", 1).unwrap());
    let ta = w.login("alice").await;
    let r = w
        .send(
            get(&format!("/Users/Configuration?userId={OLD}"))
                .method(Method::POST)
                .token(&ta)
                .json(serde_json::json!({"SubtitleMode": "Always"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let stored = |w: &common::World| UserRepo::get(&w.repos, w.alice).unwrap().unwrap();
    assert_eq!(stored(&w).config["SubtitleMode"], "Always");

    // The own PIN needs the password, whichever id names the person.
    let s = w.core.authenticate(&ta, None).unwrap();
    assert!(w.core.set_pin(&s, old, Some("1234"), None).is_err());
    w.core
        .set_pin(&s, old, Some("1234"), Some("secret-pass"))
        .unwrap();
    assert!(stored(&w).pin_hash.is_some());
}
