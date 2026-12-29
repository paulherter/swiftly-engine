//! A token sign-in (`u` + `t` + `s`) with the person's own password, as Feishin sends it: works
//! through the sealed copy kept after a normal sign-in, and only while the admin switch is on.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use engine_api_opensubsonic::token_for;
use engine_core::PasswordVault;
use engine_domain::{NewUser, Policy, SettingRepo, UserRepo};

use crate::common::*;

async fn token_call(w: &World, user: &str, password: &str) -> serde_json::Value {
    let t = token_for(password, "salty");
    w.get(&format!("/rest/ping?u={user}&t={t}&s=salty&f=json"))
        .await
        .json()
}

fn code(v: &serde_json::Value) -> i64 {
    v["error"]["code"].as_i64().unwrap_or(0)
}

fn wired() -> World {
    let w = world();
    w.core.set_password_vault(Arc::new(w.apps.clone()));
    w
}

fn admin(w: &World) -> engine_core::Session {
    let u = UserRepo::create(
        &w.store,
        NewUser {
            name: "boss".into(),
            // An administrator without a password signs in nowhere; what it is does not matter here.
            password_hash: Some("x".into()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    w.core.app_accept(u, "test", "127.0.0.1", true).unwrap()
}

#[tokio::test]
async fn a_token_from_the_account_password_works_after_one_normal_sign_in() {
    let w = wired();
    // Never signed in since the update: 41, the client is asked for `p`.
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
    // One normal sign-in (`p`), then the token works; a wrong password's token still does not.
    w.call("alice", "ping").await;
    assert_eq!(token_call(&w, "alice", PASSWORD).await["status"], "ok");
    assert_eq!(code(&token_call(&w, "alice", "wrong-password").await), 41);
    // Another person's copy is not alice's.
    assert_eq!(code(&token_call(&w, "bob", PASSWORD).await), 41);
    // At rest only sealed bytes: the password itself is nowhere in the settings.
    let stored = SettingRepo::get(&w.store, "subsonic.account_passwords")
        .unwrap()
        .unwrap()
        .to_string();
    assert!(!stored.contains(PASSWORD));
}

#[tokio::test]
async fn switching_it_off_deletes_every_copy_and_answers_41() {
    let w = wired();
    w.call("alice", "ping").await;
    assert_eq!(token_call(&w, "alice", PASSWORD).await["status"], "ok");
    let boss = admin(&w);
    assert!(w.core.music_apps_password(&boss).unwrap());
    w.core.set_music_apps_password(&boss, false).unwrap();
    assert!(!w.core.music_apps_password(&boss).unwrap());
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
    // A sign-in while it is off keeps nothing; the copies are really gone, also after switching on.
    w.call("alice", "ping").await;
    let stored = SettingRepo::get(&w.store, "subsonic.account_passwords")
        .unwrap()
        .unwrap();
    assert_eq!(stored, serde_json::json!({}));
    w.core.set_music_apps_password(&boss, true).unwrap();
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
    // A person who is no administrator cannot switch it.
    let alice = w.core.app_user("alice").unwrap().unwrap();
    let s = w.core.app_accept(alice, "test", "127.0.0.1", true).unwrap();
    assert!(w.core.set_music_apps_password(&s, false).is_err());
}

#[tokio::test]
async fn a_new_password_replaces_the_copy_and_a_deleted_person_loses_it() {
    let w = wired();
    w.call("alice", "ping").await;
    w.call("bob", "ping").await;
    let alice = w.core.app_user("alice").unwrap().unwrap();
    let s = w.core.app_accept(alice, "test", "127.0.0.1", true).unwrap();
    let fresh = "a-brand-new-password-42";
    w.core
        .change_password(&s, w.alice, Some(PASSWORD), fresh, false)
        .unwrap();
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
    assert_eq!(token_call(&w, "alice", fresh).await["status"], "ok");
    // An administrator clears bob's password (reset) or deletes him: his copy goes.
    let boss = admin(&w);
    w.core
        .change_password(&boss, w.bob, None, "", true)
        .unwrap();
    assert_eq!(code(&token_call(&w, "bob", PASSWORD).await), 41);
    w.apps.forget(w.alice);
    assert_eq!(code(&token_call(&w, "alice", fresh).await), 41);
}

#[tokio::test]
async fn a_hash_change_past_the_vault_makes_the_old_copy_useless() {
    let w = wired();
    w.call("alice", "ping").await;
    assert_eq!(token_call(&w, "alice", PASSWORD).await["status"], "ok");
    let old_hash = w
        .core
        .app_user("alice")
        .unwrap()
        .unwrap()
        .password_hash
        .unwrap();
    // A command-line reset: the hash changes straight in the database.
    let new_hash = engine_auth::hash_password("another-password-77").unwrap();
    UserRepo::set_password_hash(&w.store, w.alice, Some(new_hash)).unwrap();
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
    // The race: a sign-in that checked the old password writes its copy after the change.
    PasswordVault::remember(&w.apps, w.alice, PASSWORD, &old_hash);
    assert_eq!(code(&token_call(&w, "alice", PASSWORD).await), 41);
}

/// A new password from an administrator puts the music apps out too: the app passwords the person
/// made, and the song that plays right now.
#[tokio::test]
async fn a_password_from_an_administrator_signs_the_music_apps_out() {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let w = wired();
    // Long enough that no buffer holds all of it.
    let file = w.root.join("Band/Safe Album/01 Song One.flac");
    std::fs::write(file, bytes_of(8 << 20)).unwrap();
    let app = w.app_password(w.bob);
    let other = w.app_password(w.alice);
    assert_eq!(token_call(&w, "bob", &app).await["status"], "ok");
    let song = |user: &str| {
        let uri = format!("/rest/stream?id={}&u={user}&p={PASSWORD}&c=test", w.song1);
        let mut req = axum::http::Request::get(uri)
            .body(axum::body::Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(engine_api_opensubsonic::TestPeer(
                "192.168.1.20".parse::<std::net::IpAddr>().unwrap(),
            ));
        let app = w.app.clone();
        async move { app.oneshot(req).await.unwrap().into_body() }
    };
    let (mut his, mut hers) = (song("bob").await, song("alice").await);
    for body in [&mut his, &mut hers] {
        assert!(matches!(body.frame().await, Some(Ok(_))), "it starts");
    }
    let boss = admin(&w);
    w.core
        .admin_set_password(&boss, w.bob, "fresh-from-dad-1")
        .unwrap();
    assert!(matches!(his.frame().await, Some(Err(_))), "the song ran on");
    assert!(matches!(hers.frame().await, Some(Ok(_))), "not hers");
    assert_ne!(token_call(&w, "bob", &app).await["status"], "ok");
    let key = |k: &str| format!("/rest/ping?apiKey={k}&f=json");
    assert_ne!(w.get(&key(&app)).await.json()["status"], "ok");
    assert_eq!(w.get(&key(&other)).await.json()["status"], "ok");
    // The new password opens the app again.
    assert_eq!(
        token_call(&w, "bob", "fresh-from-dad-1").await["status"],
        "ok"
    );
}
