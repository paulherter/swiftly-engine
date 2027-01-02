//! User rights on the Swiftly v1 API: the admin patch shows and sets them, sign-in and playback
//! obey them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{World, get, world};
use engine_api_swiftly::TestPeer;
use engine_domain::{EngineError, Id, UserRepo};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn login(w: &World, user: &str, device: &str, pw: &str) -> common::Resp {
    w.send(
        get("/auth/login")
            .method(Method::POST)
            .json(json!({"username": user, "password": pw, "deviceId": device})),
    )
    .await
}

async fn patch(w: &World, root: &str, body: Value) -> StatusCode {
    w.send(
        get(&format!("/admin/users/{}", w.bob))
            .method(Method::PATCH)
            .token(root)
            .json(body),
    )
    .await
    .status
}

async fn bob_row(w: &World, root: &str) -> Value {
    let v = w.send(get("/admin/users").token(root)).await.json();
    v["users"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["name"] == "bob")
        .unwrap()
        .clone()
}

#[tokio::test]
async fn the_admin_patch_sets_and_shows_every_right() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let body = json!({
        "enableContentDeletion": true,
        "contentDeletionLibraries": [w.lib_movies],
        "maxActiveSessions": 2,
        "loginAttemptsBeforeLockout": 4,
        "blockedTags": ["kids", " kids ", ""],
        "allowedTags": ["family"],
        "accessSchedules": [{"day": "Weekend", "startMinute": 600, "endMinute": 1200}],
        "enableAllDevices": false,
        "enabledDevices": ["tv"],
    });
    // bypass: a person cannot patch their own rights
    assert_eq!(patch(&w, &bob, body.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(patch(&w, &root, body).await, StatusCode::OK);
    let u = bob_row(&w, &root).await;
    assert_eq!(u["enableContentDeletion"], true);
    assert_eq!(u["maxActiveSessions"], 2);
    assert_eq!(u["loginAttemptsBeforeLockout"], 4);
    assert_eq!(u["blockedTags"], json!(["kids"]));
    assert_eq!(u["allowedTags"], json!(["family"]));
    assert_eq!(u["enableAllDevices"], false);
    assert_eq!(u["enabledDevices"], json!(["tv"]));
    assert_eq!(u["accessSchedules"][0]["day"], "Weekend");
    assert_eq!(u["contentDeletionLibraries"][0], json!(w.lib_movies));
    let bad = json!({"accessSchedules": [{"day": "Someday", "startMinute": 0, "endMinute": 5}]});
    assert_eq!(patch(&w, &root, bad).await, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn v1_sign_in_obeys_devices_sessions_and_lockout() {
    let w = world();
    let root = w.login("root").await;
    assert_eq!(
        patch(
            &w,
            &root,
            json!({"enableAllDevices": false, "enabledDevices": ["tv"]})
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        login(&w, "bob", "phone", "secret-pass").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        login(&w, "bob", "tv", "secret-pass").await.status,
        StatusCode::OK
    );
    patch(
        &w,
        &root,
        json!({"enableAllDevices": true, "maxActiveSessions": 1}),
    )
    .await;
    assert_eq!(
        login(&w, "bob", "phone", "secret-pass").await.status,
        StatusCode::FORBIDDEN
    );
    patch(
        &w,
        &root,
        json!({"maxActiveSessions": 0, "loginAttemptsBeforeLockout": 2}),
    )
    .await;
    for _ in 0..2 {
        assert_eq!(
            login(&w, "bob", "x", "nope").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        login(&w, "bob", "x", "secret-pass").await.status,
        StatusCode::UNAUTHORIZED
    );
    // an administrator is never locked out of the patch route by this: root signs in fine
    assert_eq!(
        login(&w, "root", "x", "secret-pass").await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn v1_blocks_playback_outside_the_schedule_and_hides_tagged_items() {
    let w = world();
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    // 2023-11-14 22:13 UTC = Tuesday 23:13 in Berlin: a Monday-only schedule is closed
    patch(
        &w,
        &root,
        json!({"accessSchedules": [{"day": "Monday", "startMinute": 0, "endMinute": 1440}]}),
    )
    .await;
    let r = w
        .send(get("/playback/plan").method(Method::POST).token(&bob).json(
            json!({"itemId": w.movie.to_string(), "capabilities": {
                "containers": ["matroska"], "videoCodecs": ["h264"],
                "audioCodecs": ["aac"], "subtitles": [], "maxHeight": 1080
            }}),
        ))
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        String::from_utf8_lossy(&r.body)
    );
    patch(&w, &root, json!({"accessSchedules": []})).await;
    // tags
    w.repos.set_tags(w.movie, &["Kids"]);
    patch(&w, &root, json!({"blockedTags": ["KIDS"]})).await;
    let r = w
        .send(get(&format!("/items/{}", w.movie)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let list = w.send(get("/items?kind=movie").token(&bob)).await.json();
    assert!(!list.to_string().contains(&w.movie.to_string()));
    // the administrator still sees it
    let r = w
        .send(get(&format!("/items/{}", w.movie)).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

/// The names a device at home is offered on the sign-in page.
async fn household(w: &World) -> Vec<String> {
    let mut req = Request::get("/auth/users").body(Body::empty()).unwrap();
    req.extensions_mut()
        .insert(TestPeer([192, 168, 1, 20].into()));
    let res = w.app.clone().oneshot(req).await.unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&body).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn an_administrator_shows_and_hides_a_person_on_the_sign_in_page() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(bob_row(&w, &root).await["isHidden"], false);
    assert!(household(&w).await.contains(&"bob".to_owned()));
    assert_eq!(
        patch(&w, &bob, json!({"isHidden": true})).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&w, &root, json!({"isHidden": true})).await,
        StatusCode::OK
    );
    assert_eq!(bob_row(&w, &root).await["isHidden"], true);
    assert!(!household(&w).await.contains(&"bob".to_owned()));
    // Hidden is not locked: the name still signs in, and another change leaves it alone.
    assert_eq!(
        login(&w, "bob", "sofa", "secret-pass").await.status,
        StatusCode::OK
    );
    assert_eq!(
        patch(&w, &root, json!({"enableTranscoding": false})).await,
        StatusCode::OK
    );
    assert!(!household(&w).await.contains(&"bob".to_owned()));
    assert_eq!(
        patch(&w, &root, json!({"isHidden": false})).await,
        StatusCode::OK
    );
    assert!(household(&w).await.contains(&"bob".to_owned()));
}

async fn set_role(w: &World, token: &str, person: Id, administrator: bool) -> StatusCode {
    w.send(
        get(&format!("/admin/users/{person}/role"))
            .method(Method::PUT)
            .token(token)
            .json(json!({"administrator": administrator})),
    )
    .await
    .status
}

async fn overview(w: &World, token: &str) -> StatusCode {
    w.send(get("/admin/overview").token(token)).await.status
}

#[tokio::test]
async fn an_administrator_makes_another_one_and_takes_it_back() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(
        set_role(&w, &bob, w.bob, true).await,
        StatusCode::FORBIDDEN,
        "nobody gives it to themselves"
    );
    assert_eq!(
        set_role(&w, &root, Id::from_bytes([5; 16]), true).await,
        StatusCode::NOT_FOUND
    );
    // The change of the limits never touches the role.
    let sneaky = json!({"isAdmin": true, "administrator": true, "isAdministrator": true});
    assert_eq!(patch(&w, &root, sneaky).await, StatusCode::OK);
    assert_eq!(bob_row(&w, &root).await["isAdmin"], false);

    assert_eq!(
        set_role(&w, &root, w.bob, true).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(bob_row(&w, &root).await["isAdmin"], true);
    assert_eq!(overview(&w, &bob).await, StatusCode::OK);

    assert_eq!(
        set_role(&w, &root, w.bob, false).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(bob_row(&w, &root).await["isAdmin"], false);
    assert_eq!(
        overview(&w, &bob).await,
        StatusCode::FORBIDDEN,
        "the sign-in from before has no old rights"
    );
    assert_eq!(
        w.send(get("/me").token(&bob)).await.status,
        StatusCode::OK,
        "and stays a sign-in"
    );
}

#[tokio::test]
async fn the_last_administrator_keeps_the_role() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(
        set_role(&w, &root, w.root_user, false).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        set_role(&w, &root, w.bob, true).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        set_role(&w, &root, w.root_user, false).await,
        StatusCode::FORBIDDEN,
        "nobody takes it from themselves, only another administrator does"
    );
    assert_eq!(
        set_role(&w, &bob, w.root_user, false).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(overview(&w, &root).await, StatusCode::FORBIDDEN);
    assert_eq!(
        set_role(&w, &root, w.bob, false).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        set_role(&w, &bob, w.bob, false).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(overview(&w, &bob).await, StatusCode::OK);
}

#[tokio::test]
async fn who_has_no_password_or_is_locked_becomes_no_administrator() {
    let w = world();
    let root = w.login("root").await;
    assert_eq!(
        patch(&w, &root, json!({"isDisabled": true})).await,
        StatusCode::OK
    );
    assert_eq!(
        set_role(&w, &root, w.bob, true).await,
        StatusCode::BAD_REQUEST
    );
    UserRepo::set_password_hash(&w.repos, w.alice, None).unwrap();
    assert_eq!(
        set_role(&w, &root, w.alice, true).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(bob_row(&w, &root).await["isAdmin"], false);
}

/// A request that was let in while its person still had the role and comes to its turn later.
#[tokio::test]
async fn a_request_from_before_the_role_was_taken_changes_no_rights() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(
        set_role(&w, &root, w.bob, true).await,
        StatusCode::NO_CONTENT
    );
    let (early, boss) = (w.session(&bob), w.session(&root));
    assert!(early.is_admin());
    assert_eq!(
        set_role(&w, &root, w.bob, false).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.core.set_administrator(&early, w.alice, true),
        Err(EngineError::Forbidden)
    );
    assert_eq!(
        w.core.edit_policy(&early, w.bob, |p| {
            p.is_administrator = true;
            Ok(())
        }),
        Err(EngineError::Forbidden)
    );
    assert!(!w.core.user(&boss, w.alice).unwrap().policy.is_administrator);
    assert!(!w.core.user(&boss, w.bob).unwrap().policy.is_administrator);

    // The same for a device that was signed out meanwhile, whoever it belongs to.
    let gone = w.session(&w.login_on("root", "lost-phone").await);
    w.core
        .sign_out_device(&boss, w.root_user, gone.device.id)
        .unwrap();
    assert_eq!(
        w.core.set_administrator(&gone, w.alice, true),
        Err(EngineError::Unauthenticated)
    );
    assert!(!w.core.user(&boss, w.alice).unwrap().policy.is_administrator);
}

/// Two administrators take the role from each other at the same moment: one of them keeps it.
#[tokio::test]
async fn two_administrators_who_take_it_from_each_other_leave_one() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(
        set_role(&w, &root, w.bob, true).await,
        StatusCode::NO_CONTENT
    );
    let (root, bob) = (w.session(&root), w.session(&bob));
    let start = std::sync::Barrier::new(2);
    let take = |s: &engine_core::Session, from: Id| {
        start.wait();
        w.core.set_administrator(s, from, false)
    };
    let done = std::thread::scope(|t| {
        let a = t.spawn(|| take(&root, w.bob));
        let b = t.spawn(|| take(&bob, w.root_user));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(done.iter().filter(|r| r.is_ok()).count(), 1, "{done:?}");
    let left = UserRepo::list(&w.repos).unwrap();
    let left = left.iter().filter(|u| u.policy.is_administrator).count();
    assert_eq!(left, 1);
}

#[tokio::test]
async fn the_admin_patch_sets_the_syncplay_right() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    assert_eq!(
        bob_row(&w, &root).await["syncPlayAccess"],
        "CreateAndJoinGroups"
    );
    for v in ["JoinGroups", "None", "CreateAndJoinGroups"] {
        assert_eq!(
            patch(&w, &root, json!({"syncPlayAccess": v})).await,
            StatusCode::OK
        );
        assert_eq!(bob_row(&w, &root).await["syncPlayAccess"], v);
    }
    assert_eq!(
        patch(&w, &root, json!({"syncPlayAccess": "Everyone"})).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        patch(&w, &bob, json!({"syncPlayAccess": "None"})).await,
        StatusCode::FORBIDDEN
    );
}
