//! What a device token is worth: nothing after logout, after another device changed the password
//! or after 90 idle days; only the token itself (never its hash or a near miss) opens a session;
//! the login wall counts wrong passwords per address and refunds right ones; a cookie session
//! never mints or ends itself without the CSRF header.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::net::IpAddr;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::{Resp, World, get, world};
use engine_api_swiftly::TestPeer;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const DAY: i64 = 24 * 3600 * 1000;

async fn me(w: &World, token: &str) -> StatusCode {
    w.send(get("/me").token(token)).await.status
}

fn post(uri: &str) -> common::Req<'static> {
    get(uri).method(Method::POST)
}

/// A request as seen from `ip` (LOCAL or REMOTE).
async fn from(w: &World, ip: &str, uri: &str, body: Value) -> Resp {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut()
        .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
    let res = w.app.clone().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    Resp {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes().to_vec(),
    }
}

/// The value of `Set-Cookie: <name>=<value>; ...` of a response.
fn cookie(r: &Resp, name: &str) -> String {
    r.headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| c.strip_prefix(&format!("{name}=")))
        .and_then(|v| v.split(';').next())
        .unwrap_or_else(|| panic!("no cookie {name}"))
        .to_owned()
}

/// Signs alice in as the web UI does and returns the `Cookie` line and the CSRF value.
async fn web_login(w: &World, device: &str) -> (String, String) {
    let r = w
        .send(
            post("/auth/login")
                .header("x-swiftly-session", "cookie")
                .json(json!({"username": "alice", "password": "secret-pass", "deviceId": device})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let session = cookie(&r, "swiftly_session");
    let csrf = cookie(&r, "swiftly_csrf");
    (
        format!("swiftly_session={session}; swiftly_csrf={csrf}"),
        csrf,
    )
}

#[tokio::test]
async fn a_token_is_dead_after_logout_and_the_other_device_stays() {
    let w = world();
    let phone = w.login_on("alice", "phone").await;
    let tv = w.login_on("alice", "tv").await;
    let r = w.send(post("/auth/logout").token(&phone)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(me(&w, &phone).await, StatusCode::UNAUTHORIZED);
    // the dead token can not sign out again (nor anything else)
    assert_eq!(
        w.send(post("/auth/logout").token(&phone)).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(me(&w, &tv).await, StatusCode::OK);
    // the same device signs in again: a fresh token, the old one stays dead
    let phone2 = w.login_on("alice", "phone").await;
    assert_ne!(phone, phone2);
    assert_eq!(me(&w, &phone).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&w, &phone2).await, StatusCode::OK);
}

/// An API key is not a sign-in: `/auth/logout` with it answers like any logout and changes
/// nothing, the key keeps working until an administrator revokes it.
#[tokio::test]
async fn logout_with_an_api_key_is_a_no_op_and_the_key_stays_valid() {
    let w = world();
    let root = w.session(&w.login("root").await);
    let (_, key) = w.core.create_api_key(&root, "tool").unwrap();
    let key = key.expose().to_owned();
    assert_eq!(
        me(&w, &key).await,
        StatusCode::OK,
        "the key opens a session"
    );
    let r = w.send(post("/auth/logout").token(&key)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.body);
    assert_eq!(
        me(&w, &key).await,
        StatusCode::OK,
        "the key is not signed out"
    );
    assert_eq!(
        w.send(post("/auth/logout").token(&key)).await.status,
        StatusCode::NO_CONTENT,
        "and again, still a no-op"
    );
}

#[tokio::test]
async fn only_the_token_itself_opens_the_session() {
    let w = world();
    let t = w.login("alice").await;
    assert_eq!(t.len(), 64, "32 random bytes as hex");
    assert!(t.bytes().all(|b| b.is_ascii_hexdigit()));
    // what the store holds is not a token
    assert_eq!(
        me(&w, &engine_auth::hash_token(&t)).await,
        StatusCode::UNAUTHORIZED
    );
    // a near miss is a miss
    let mut near = t.clone();
    let last = near.pop().unwrap();
    near.push(if last == 'a' { 'b' } else { 'a' });
    assert_eq!(me(&w, &near).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&w, &t.to_uppercase()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&w, &t[..63]).await, StatusCode::UNAUTHORIZED);
    // header shapes that are not `Bearer <token>`
    for h in ["Bearer", "Bearer ", "Basic abc", t.as_str()] {
        let r = w.send(get("/me").header("authorization", h)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{h:?}");
    }
    let r = w
        .send(get("/me").header("authorization", &format!("bearer  {t} ")))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "scheme case and spaces are tolerated"
    );
    assert_eq!(me(&w, &t).await, StatusCode::OK);
}

#[tokio::test]
async fn an_idle_token_expires_after_ninety_days_but_use_keeps_it_alive() {
    let w = world();
    let t = w.login("alice").await;
    w.clock.fetch_add(89 * DAY, Ordering::SeqCst);
    assert_eq!(me(&w, &t).await, StatusCode::OK, "used within 90 days");
    w.clock.fetch_add(89 * DAY, Ordering::SeqCst);
    assert_eq!(
        me(&w, &t).await,
        StatusCode::OK,
        "each use starts the 90 days anew"
    );
    w.clock.fetch_add(90 * DAY + 1, Ordering::SeqCst);
    assert_eq!(
        me(&w, &t).await,
        StatusCode::UNAUTHORIZED,
        "idle for over 90 days"
    );
    // it stays dead even when the clock looks normal again (the row is gone)
    w.clock.fetch_sub(DAY, Ordering::SeqCst);
    assert_eq!(me(&w, &t).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_password_change_signs_out_every_other_device_of_the_person() {
    let w = world();
    let laptop = w.login_on("alice", "laptop").await;
    let phone = w.login_on("alice", "phone").await;
    let bob = w.login_on("bob", "phone").await;
    let r = w
        .send(
            post("/me/password")
                .token(&laptop)
                .json(json!({"current": "secret-pass", "new": "another long secret"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        me(&w, &laptop).await,
        StatusCode::OK,
        "the device that changed it stays"
    );
    assert_eq!(me(&w, &phone).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        me(&w, &bob).await,
        StatusCode::OK,
        "another person is untouched"
    );
}

#[tokio::test]
async fn an_admin_reset_signs_the_person_out_everywhere() {
    let w = world();
    let admin = w.login_on("root", "admin-pc").await;
    let phone = w.login_on("bob", "phone").await;
    let tv = w.login_on("bob", "tv").await;
    let s = w.session(&admin);
    w.core.change_password(&s, w.bob, None, "", true).unwrap();
    assert_eq!(me(&w, &phone).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&w, &tv).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&w, &admin).await, StatusCode::OK);
    // the old password is gone too (remote: no passwordless sign-in)
    let r = from(
        &w,
        "8.8.8.8",
        "/auth/login",
        json!({"username": "bob", "password": "secret-pass", "deviceId": "tv"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// A code approved right before the password changed must not open a new sign-in after it.
#[tokio::test]
async fn an_approved_code_dies_with_the_old_password() {
    let w = world();
    let admin = w.session(&w.login_on("root", "admin-pc").await);
    let bob = w.session(&w.login_on("bob", "phone").await);
    let tv = engine_auth::ClientAuth {
        client: "Swiftly".into(),
        device: "TV".into(),
        device_id: "tv".into(),
        version: String::new(),
        token: None,
    };
    let code = w.core.qc_initiate("10.0.0.9", true, &tv).unwrap();
    w.core.qc_authorize(&bob, &code.code).unwrap();
    w.core
        .admin_set_password(&admin, w.bob, "set-by-the-admin")
        .unwrap();
    assert!(
        w.core
            .qc_login("10.0.0.9", true, code.secret.expose(), &tv)
            .is_err()
    );
}

/// Two rights changed at the same moment: neither takes the other one back.
#[tokio::test]
async fn two_rights_changed_at_once_both_stay() {
    let w = world();
    let admin = w.session(&w.login_on("root", "admin-pc").await);
    let inside = std::sync::Barrier::new(2);
    std::thread::scope(|t| {
        t.spawn(|| {
            w.core
                .edit_policy(&admin, w.bob, |p| {
                    inside.wait();
                    // The other change has begun now and has to wait for this one.
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    p.enable_transcoding = false;
                    Ok(())
                })
                .unwrap();
        });
        t.spawn(|| {
            inside.wait();
            w.core
                .edit_policy(&admin, w.bob, |p| {
                    p.enable_content_downloading = false;
                    Ok(())
                })
                .unwrap();
        });
    });
    let p = w.core.user(&admin, w.bob).unwrap().policy;
    assert!(!p.enable_transcoding && !p.enable_content_downloading);
}

#[tokio::test]
async fn ten_wrong_passwords_from_one_address_meet_the_wall_and_right_ones_are_refunded() {
    let w = world();
    let body = |pw: &str| json!({"username": "alice", "password": pw, "deviceId": "x"});
    // right passwords never add up: far more than 10 in a minute pass
    for n in 0..15 {
        let r = from(&w, "8.8.8.8", "/auth/login", body("secret-pass")).await;
        assert_eq!(r.status, StatusCode::OK, "#{n}");
    }
    for n in 0..10 {
        let r = from(&w, "8.8.4.4", "/auth/login", body("wrong")).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "#{n}");
    }
    let over = from(&w, "8.8.4.4", "/auth/login", body("secret-pass")).await;
    assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(over.headers.contains_key("retry-after"));
    assert_eq!(over.json()["code"], "rate_limited");
    // another address is untouched
    let r = from(&w, "8.8.8.8", "/auth/login", body("secret-pass")).await;
    assert_eq!(r.status, StatusCode::OK);
    // the window passes (the account lock for that pair is a 401, never a 429)
    w.clock.fetch_add(60_001, Ordering::SeqCst);
    let r = from(&w, "8.8.4.4", "/auth/login", body("secret-pass")).await;
    assert_ne!(r.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_cookie_session_needs_the_csrf_header_to_mint_or_end_itself() {
    let w = world();
    let (cookie, csrf) = web_login(&w, "browser").await;
    // reads work
    let r = w.send(get("/me").header("cookie", &cookie)).await;
    assert_eq!(r.status, StatusCode::OK);
    // a cross-site POST can not turn the cookie into fresh cookies
    let r = w
        .send(post("/auth/session").header("cookie", &cookie))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // ...nor sign the person out
    let r = w.send(post("/auth/logout").header("cookie", &cookie)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // the CSRF value of ANOTHER session of the same person is refused
    let (_, other_csrf) = web_login(&w, "second-browser").await;
    assert_ne!(csrf, other_csrf);
    let r = w
        .send(
            post("/auth/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &other_csrf),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.send(get("/me").header("cookie", &cookie)).await.status,
        StatusCode::OK,
        "the session is untouched"
    );
    // the right header ends it, and the cookie is worthless afterwards
    let r = w
        .send(
            post("/auth/logout")
                .header("cookie", &cookie)
                .header("x-csrf-token", &csrf),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        w.send(get("/me").header("cookie", &cookie)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_bearer_header_decides_even_when_a_valid_cookie_rides_along() {
    let w = world();
    let (cookie, _) = web_login(&w, "browser").await;
    // a wrong bearer is not rescued by the cookie
    let r = w
        .send(
            get("/me")
                .header("cookie", &cookie)
                .header("authorization", "Bearer not-a-token"),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // the app's own bearer token and the cookie of another device: the bearer's device answers
    let tv = w.login_on("alice", "tv").await;
    let r = w
        .send(get("/me").header("cookie", &cookie).token(&tv))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["deviceId"], "tv");
    // a cookie session revoked from the app side (bearer logout) is dead for the browser too
    let r = w.send(post("/auth/logout").token(&tv)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(me(&w, &tv).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        w.send(get("/me").header("cookie", &cookie)).await.status,
        StatusCode::OK,
        "the browser's own device is still signed in"
    );
}
