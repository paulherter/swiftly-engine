//! The three ways to sign in, and what each refuses.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_api_opensubsonic::token_for;
use engine_domain::UserRepo;

use crate::common::*;

fn code(v: &serde_json::Value) -> i64 {
    v["error"]["code"].as_i64().unwrap_or(-1)
}

#[tokio::test]
async fn plain_password_and_enc_hex_both_work() {
    let w = world();
    let r = w.get("/rest/ping?u=alice&p=secret-pass&f=json").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["status"], "ok");
    assert_eq!(r.json()["openSubsonic"], true);
    assert_eq!(r.json()["version"], "1.16.1");
    // "secret-pass" in hex.
    let hex: String = PASSWORD.bytes().map(|b| format!("{b:02x}")).collect();
    let r = w
        .get(&format!("/rest/ping.view?u=alice&p=enc:{hex}&f=json"))
        .await;
    assert_eq!(r.json()["status"], "ok");
}

/// An account without a password gets in with an app password at home only; where nobody can tell who is at
/// home, only on the server itself.
#[tokio::test]
async fn an_account_without_a_password_needs_a_sure_home() {
    for sure in [true, false] {
        let near = engine_auth::Neighbours::judge(&engine_auth::Seen {
            kubernetes: !sure,
            links: Some(Vec::new()),
            ..engine_auth::Seen::default()
        });
        let w = world_with(|c| c.with_neighbours(engine_auth::NeighbourWatch::fixed(near)));
        let secret = w.app_password(w.alice);
        let ping = async |ip: &str| {
            let uri = format!("/rest/ping?u=alice&p={secret}&f=json");
            let r = w.send_from(ip, Method::GET, &uri, &[], None).await.json();
            r["status"] == "ok"
        };
        assert!(ping("192.168.1.20").await, "with a password");
        UserRepo::set_password_hash(&w.store, w.alice, None).unwrap();
        assert_eq!(ping("192.168.1.20").await, sure);
        assert!(ping("127.0.0.1").await);
        assert!(!ping("203.0.113.7").await);
    }
}

#[tokio::test]
async fn wrong_password_unknown_user_and_missing_user_are_refused() {
    let w = world();
    let r = w.get("/rest/ping?u=alice&p=nope&f=json").await.json();
    assert_eq!((r["status"].as_str(), code(&r)), (Some("failed"), 40));
    let r = w
        .get("/rest/ping?u=ghost&p=secret-pass&f=json")
        .await
        .json();
    assert_eq!(code(&r), 40);
    let r = w.get("/rest/ping?p=secret-pass&f=json").await.json();
    assert_eq!(code(&r), 10);
    let r = w.get("/rest/ping?u=alice&f=json").await.json();
    assert_eq!(code(&r), 10);
}

#[tokio::test]
async fn token_login_works_with_an_app_password_only() {
    let w = world();
    let secret = w.app_password(w.alice);
    let t = token_for(&secret, "salty");
    let ok = w
        .get(&format!("/rest/ping?u=alice&t={t}&s=salty&f=json"))
        .await
        .json();
    assert_eq!(ok["status"], "ok");
    // Upper-case hex is the same token.
    let up = w
        .get(&format!(
            "/rest/ping?u=alice&t={}&s=salty&f=json",
            t.to_uppercase()
        ))
        .await
        .json();
    assert_eq!(up["status"], "ok");
    // Another salt, another person, and the real password as the secret: all answered with 41,
    // so clients fall back to `p` (the engine cannot check a token made from a hashed password).
    let bad = w
        .get(&format!("/rest/ping?u=alice&t={t}&s=other&f=json"))
        .await
        .json();
    assert_eq!(code(&bad), 41);
    let bob = w
        .get(&format!("/rest/ping?u=bob&t={t}&s=salty&f=json"))
        .await
        .json();
    assert_eq!(code(&bob), 41);
    let real = token_for(PASSWORD, "salty");
    let r = w
        .get(&format!("/rest/ping?u=alice&t={real}&s=salty&f=json"))
        .await
        .json();
    assert_eq!(
        code(&r),
        41,
        "the user's real password never works as a token secret"
    );
    let r = w.get("/rest/ping?u=alice&t=abc&f=json").await.json();
    assert_eq!(code(&r), 10);
}

#[tokio::test]
async fn api_key_works_and_never_mixes_with_other_logins() {
    let w = world();
    let key = w.app_password(w.bob);
    let r = w
        .get(&format!("/rest/getUser?apiKey={key}&f=json"))
        .await
        .json();
    assert_eq!(r["status"], "ok");
    assert_eq!(r["user"]["username"], "bob");
    let r = w
        .get(&format!(
            "/rest/ping?apiKey={key}&u=bob&p=secret-pass&f=json"
        ))
        .await
        .json();
    assert_eq!(code(&r), 43);
    let r = w.get("/rest/ping?apiKey=0000&f=json").await.json();
    assert_eq!(code(&r), 44);
    // The app password also works as `p`.
    let r = w
        .get(&format!("/rest/ping?u=bob&p={key}&f=json"))
        .await
        .json();
    assert_eq!(r["status"], "ok");
}

#[tokio::test]
async fn password_and_token_together_are_refused() {
    let w = world();
    let r = w
        .get("/rest/ping?u=alice&p=secret-pass&t=aa&s=bb&f=json")
        .await
        .json();
    assert_eq!(code(&r), 43);
}

#[tokio::test]
async fn extensions_need_no_login_and_a_form_post_works() {
    let w = world();
    let r = w.get("/rest/getOpenSubsonicExtensions?f=json").await.json();
    assert_eq!(r["status"], "ok");
    let names: Vec<&str> = r["openSubsonicExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["name"].as_str())
        .collect();
    assert!(names.contains(&"apiKeyAuthentication") && names.contains(&"formPost"));
    let r = w
        .send(
            Method::POST,
            "/rest/ping.view",
            &[("content-type", "application/x-www-form-urlencoded")],
            Some("u=alice&p=secret-pass&f=json".into()),
        )
        .await;
    assert_eq!(r.json()["status"], "ok");
}

#[tokio::test]
async fn too_many_wrong_passwords_are_slowed_down() {
    let w = world();
    let mut last = 0;
    for _ in 0..15 {
        let r = w.get("/rest/ping?u=alice&p=wrong&f=json").await.json();
        last = code(&r);
    }
    // After the limit the answer is the "too many tries" error (0), not a quiet 40 forever.
    assert_eq!(last, 0);
}

#[tokio::test]
async fn a_disabled_person_is_refused() {
    let w = world();
    let mut u = UserRepo::get(&w.store, w.alice).unwrap().unwrap();
    u.policy.is_disabled = true;
    UserRepo::set_policy(&w.store, w.alice, u.policy).unwrap();
    let r = w
        .get("/rest/ping?u=alice&p=secret-pass&f=json")
        .await
        .json();
    assert_eq!(r["status"], "failed");
}

/// Tries of strangers for one name do not stop an app at an address the person used before.
#[tokio::test]
async fn an_address_used_before_works_while_strangers_guess() {
    let w = world();
    let ping = async |ip: &str, pw: &str| {
        let uri = format!("/rest/ping?u=alice&p={pw}&f=json");
        let r = w.send_from(ip, Method::GET, &uri, &[], None).await.json();
        r["status"] == "ok"
    };
    assert!(ping("198.51.100.4", PASSWORD).await);
    for i in 1..=25 {
        assert!(!ping(&format!("203.0.113.{i}"), "wrong").await);
    }
    assert!(!ping("203.0.113.77", PASSWORD).await, "a stranger waits");
    assert!(ping("198.51.100.4", PASSWORD).await);
    for _ in 0..5 {
        assert!(!ping("198.51.100.4", "wrong").await);
    }
    assert!(!ping("198.51.100.4", PASSWORD).await, "no place to guess");
}
