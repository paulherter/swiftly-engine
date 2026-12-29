//! IMP-4: invite links. Create (admin) -> claim -> second claim 410 -> expired after 7 days (the
//! test clock moves) -> never-claimed people stay out of the user pickers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::net::IpAddr;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use common::{Resp, get, world};
use engine_api_swiftly::TestPeer;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const DAY_MS: i64 = 24 * 3600 * 1000;

async fn from(w: &common::World, method: Method, uri: &str, body: Option<Value>) -> Resp {
    let mut b = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body).unwrap();
    req.extensions_mut()
        .insert(TestPeer("192.168.1.20".parse::<IpAddr>().unwrap()));
    let res = w.app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    Resp {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

async fn names(w: &common::World) -> Vec<String> {
    from(w, Method::GET, "/auth/users", None)
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn invite_for(w: &common::World, root: &str, who: engine_domain::Id) -> Value {
    let r = w
        .send(
            get("/admin/invites")
                .method(Method::POST)
                .json(json!({"userIds": [who.to_string()]}))
                .token(root),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.json()["invites"][0].clone()
}

#[tokio::test]
async fn create_claim_once_then_410() {
    let w = world();
    let root = w.login("root").await;
    let inv = invite_for(&w, &root, w.bob).await;
    let token = inv["token"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);
    assert_eq!(inv["link"], format!("/web/#/claim?token={token}"));
    assert_eq!(inv["qr"], format!("swiftly://claim?token={token}"));
    let now = w.clock.load(Ordering::SeqCst);
    assert_eq!(inv["expiresAt"].as_i64().unwrap(), now + 7 * DAY_MS);

    let shown = from(&w, Method::GET, &format!("/invites/{token}"), None).await;
    assert_eq!(shown.status, StatusCode::OK);
    assert_eq!(shown.json()["userName"], "bob");

    let uri = format!("/invites/{token}/claim");
    // A too-short password does not burn the link.
    let weak = from(&w, Method::POST, &uri, Some(json!({"password": "x"}))).await;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST);
    let ok = from(
        &w,
        Method::POST,
        &uri,
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(ok.json()["userName"], "bob");
    let again = from(
        &w,
        Method::POST,
        &uri,
        Some(json!({"password": "another-long-pass"})),
    )
    .await;
    assert_eq!(again.status, StatusCode::GONE);
    assert_eq!(again.json()["code"], "invite_gone");
    let shown = from(&w, Method::GET, &format!("/invites/{token}"), None).await;
    assert_eq!(shown.status, StatusCode::GONE);
    // The password works.
    let login = from(
        &w,
        Method::POST,
        "/auth/login",
        Some(json!({"username": "bob", "password": "a-long-enough-pass", "deviceId": "d9", "deviceName": "t", "client": "t"})),
    )
    .await;
    assert_eq!(
        login.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&login.body)
    );
}

#[tokio::test]
async fn unknown_link_is_404_and_only_admins_create() {
    let w = world();
    let r = from(
        &w,
        Method::GET,
        &format!("/invites/{}", "0".repeat(64)),
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = from(&w, Method::GET, "/invites/short", None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let alice = w.login("alice").await;
    let r = w
        .send(
            get("/admin/invites")
                .method(Method::POST)
                .json(json!({"userIds": [w.bob.to_string()]}))
                .token(&alice),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w
        .send(
            get("/admin/invites")
                .method(Method::POST)
                .json(json!({"userIds": [w.bob.to_string()]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expires_after_seven_days() {
    let w = world();
    let root = w.login("root").await;
    let inv = invite_for(&w, &root, w.bob).await;
    let token = inv["token"].as_str().unwrap().to_owned();
    w.clock.fetch_add(7 * DAY_MS - 1, Ordering::SeqCst);
    let r = from(&w, Method::GET, &format!("/invites/{token}"), None).await;
    assert_eq!(r.status, StatusCode::OK, "still open one ms before the end");
    w.clock.fetch_add(1, Ordering::SeqCst);
    let r = from(
        &w,
        Method::POST,
        &format!("/invites/{token}/claim"),
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::GONE);
}

#[tokio::test]
async fn people_who_never_claimed_stay_out_of_the_pickers() {
    let w = world();
    assert!(names(&w).await.contains(&"bob".to_owned()));
    let root = w.login("root").await;
    let inv = invite_for(&w, &root, w.bob).await;
    let list = names(&w).await;
    assert!(!list.contains(&"bob".to_owned()), "{list:?}");
    assert!(list.contains(&"alice".to_owned()));
    // Expiry does not bring them back; claiming does.
    w.clock.fetch_add(8 * DAY_MS, Ordering::SeqCst);
    assert!(!names(&w).await.contains(&"bob".to_owned()));
    let inv2 = invite_for(&w, &root, w.bob).await;
    assert_ne!(
        inv["token"], inv2["token"],
        "a new link replaces the old one"
    );
    let uri = format!("/invites/{}/claim", inv2["token"].as_str().unwrap());
    let r = from(
        &w,
        Method::POST,
        &uri,
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(names(&w).await.contains(&"bob".to_owned()));
    // The Jellyfin picker uses the same filter.
    let old = format!("/invites/{}", inv["token"].as_str().unwrap());
    assert_eq!(
        from(&w, Method::GET, &old, None).await.status,
        StatusCode::NOT_FOUND
    );
}

/// Contract gap 5: a claim that names a device signs it in at once (the `LoginResponse`), so the
/// app needs no second call with the password it just set.
#[tokio::test]
async fn claim_with_a_device_answers_the_login() {
    let w = world();
    let root = w.login("root").await;
    let inv = invite_for(&w, &root, w.bob).await;
    let token = inv["token"].as_str().unwrap().to_owned();
    let r = from(
        &w,
        Method::POST,
        &format!("/invites/{token}/claim"),
        Some(json!({"password": "a-long-enough-pass", "deviceId": "tv-1", "deviceName": "TV", "client": "Swiftly", "clientVersion": "1"})),
    )
    .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let v = r.json();
    assert_eq!(v["user"]["name"], "bob");
    assert_eq!(v["serverId"], w.core.config().server_id.to_string());
    let t = v["token"].as_str().unwrap().to_owned();
    let me = w.send(get("/me").token(&t)).await.json();
    assert_eq!(me["user"]["name"], "bob");
    assert_eq!(me["deviceId"], "tv-1");
    // The link is used up either way.
    let again = from(
        &w,
        Method::POST,
        &format!("/invites/{token}/claim"),
        Some(json!({"password": "another-long-pass", "deviceId": "tv-2"})),
    )
    .await;
    assert_eq!(again.status, StatusCode::GONE);
    // A weak password with a device is still 400 and burns nothing.
    let inv2 = invite_for(&w, &root, w.alice).await;
    let t2 = inv2["token"].as_str().unwrap();
    let weak = from(
        &w,
        Method::POST,
        &format!("/invites/{t2}/claim"),
        Some(json!({"password": "x", "deviceId": "tv-3"})),
    )
    .await;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        from(&w, Method::GET, &format!("/invites/{t2}"), None)
            .await
            .status,
        StatusCode::OK
    );
}

/// A link hands out a new password, so whoever was signed in before is out, like after a reset.
#[tokio::test]
async fn a_claim_signs_out_every_old_device_of_that_person_only() {
    let w = world();
    let root = w.login("root").await;
    let phone = w.login_on("bob", "phone").await;
    let alice = w.login("alice").await;
    let inv = invite_for(&w, &root, w.bob).await;
    let uri = format!("/invites/{}/claim", inv["token"].as_str().unwrap());
    // Making the link and a refused password change nothing.
    let weak = from(&w, Method::POST, &uri, Some(json!({"password": "x"}))).await;
    assert_eq!(weak.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        w.send(get("/me").token(&phone)).await.status,
        StatusCode::OK
    );
    let ok = from(
        &w,
        Method::POST,
        &uri,
        Some(json!({"password": "a-long-enough-pass", "deviceId": "tv-1"})),
    )
    .await;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(
        w.send(get("/me").token(&phone)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let new = ok.json()["token"].as_str().unwrap().to_owned();
    for t in [&new, &alice, &root] {
        assert_eq!(w.send(get("/me").token(t)).await.status, StatusCode::OK);
    }
}

/// An administrator who has a password is never opened by a link, also not when the person
/// became one after the link went out.
#[tokio::test]
async fn an_administrator_with_a_password_gets_no_link() {
    let w = world();
    let root = w.login("root").await;
    let boss = w.session(&root).user.id;
    let r = w
        .send(
            get("/admin/invites")
                .method(Method::POST)
                .json(json!({"userIds": [boss.to_string()]}))
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let inv = invite_for(&w, &root, w.bob).await;
    let token = inv["token"].as_str().unwrap().to_owned();
    let mut policy = w.core.user(&w.session(&root), w.bob).unwrap().policy;
    policy.is_administrator = true;
    w.core.set_policy(&w.session(&root), w.bob, policy).unwrap();
    let shown = from(&w, Method::GET, &format!("/invites/{token}"), None).await;
    assert_eq!(shown.status, StatusCode::GONE);
    let claim = from(
        &w,
        Method::POST,
        &format!("/invites/{token}/claim"),
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(claim.status, StatusCode::GONE);
}

/// An administrator imported without a password has no other way in.
#[tokio::test]
async fn an_administrator_without_a_password_can_claim() {
    let w = world();
    let root = w.login("root").await;
    let s = w.session(&root);
    w.core.change_password(&s, w.bob, None, "", true).unwrap();
    let mut policy = w.core.user(&s, w.bob).unwrap().policy;
    policy.is_administrator = true;
    // Straight into the store, as the import does: `Core::set_policy` refuses this state.
    engine_domain::UserRepo::set_policy(&w.repos, w.bob, policy).unwrap();
    let inv = invite_for(&w, &root, w.bob).await;
    let r = from(
        &w,
        Method::POST,
        &format!("/invites/{}/claim", inv["token"].as_str().unwrap()),
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn a_new_password_kills_the_open_link() {
    let w = world();
    let root = w.login("root").await;
    let token = invite_for(&w, &root, w.bob).await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let admin = w.session(&root);
    let link = format!("/invites/{token}");

    // Reset to no password: the link is how the person gets back in.
    w.core
        .change_password(&admin, w.bob, None, "", true)
        .unwrap();
    let open = from(&w, Method::GET, &link, None).await;
    assert_eq!(open.status, StatusCode::OK);

    w.core
        .change_password(&admin, w.bob, None, "set-by-the-admin", false)
        .unwrap();
    let claim = from(
        &w,
        Method::POST,
        &format!("{link}/claim"),
        Some(json!({"password": "a-long-enough-pass"})),
    )
    .await;
    assert_eq!(claim.status, StatusCode::GONE);
    assert!(names(&w).await.contains(&"bob".to_owned()));
}
