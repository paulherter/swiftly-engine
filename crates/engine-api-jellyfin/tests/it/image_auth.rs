//! SEC-S1: item images need a token (header, cookie or `api_key`) unless the compatibility switch
//! `anonymous_images` is on (the default). Avatars on the login screen stay anonymous in both modes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{get, world_with};

const KINDS: [&str; 2] = ["/Items/{}/Images/Primary", "/Items/{}/Images/Primary/0"];

#[tokio::test]
async fn anonymous_images_on_is_the_compatible_default() {
    let w = world_with(|c| c);
    for k in KINDS {
        let uri = k.replace("{}", &w.series.to_string());
        // no token: not refused for auth (the file is simply not there)
        assert_ne!(
            w.send(get(&uri)).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    // a token that is wrong is still refused, also in this mode
    let bad = w
        .send(get(&format!("/Items/{}/Images/Primary", w.series)).token("nope"))
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn images_with_the_switch_off_need_a_token() {
    let w = world_with(|c| c.with_anonymous_images(false));
    let tok = w.login("alice").await;
    for k in KINDS {
        let uri = k.replace("{}", &w.series.to_string());
        assert_eq!(
            w.send(get(&uri)).await.status,
            StatusCode::UNAUTHORIZED,
            "anonymous {uri}"
        );
        assert_ne!(
            w.send(get(&uri).token(&tok)).await.status,
            StatusCode::UNAUTHORIZED,
            "header {uri}"
        );
        let q = w.send(get(&format!("{uri}?api_key={tok}"))).await;
        assert_ne!(q.status, StatusCode::UNAUTHORIZED, "api_key {uri}");
        let c = w
            .send(get(&uri).header("cookie", &format!("swiftly_session={tok}")))
            .await;
        assert_ne!(c.status, StatusCode::UNAUTHORIZED, "cookie {uri}");
        let bad = w.send(get(&format!("{uri}?api_key=wrong"))).await;
        assert_eq!(bad.status, StatusCode::UNAUTHORIZED, "bad key {uri}");
    }
}

#[tokio::test]
async fn avatars_stay_anonymous_with_the_switch_off() {
    let w = world_with(|c| c.with_anonymous_images(false));
    let r = w
        .send(get(&format!("/Users/{}/Images/Primary", w.alice)))
        .await;
    assert_ne!(r.status, StatusCode::UNAUTHORIZED);
    let public = w.send(get("/Users/Public").peer("192.168.1.20")).await;
    assert_eq!(public.status, StatusCode::OK);
}

#[tokio::test]
async fn a_cookie_never_authorizes_other_routes() {
    let w = world_with(|c| c);
    let tok = w.login("alice").await;
    let r = w
        .send(get("/Users/Me").header("cookie", &format!("swiftly_session={tok}")))
        .await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "the cookie opens streams and pictures only"
    );
}

/// Decision S1: whatever the switch says, a signed-in restricted account gets 404 for the picture
/// of an item outside its libraries (bob sees only Movies; the private movie is outside).
#[tokio::test]
async fn restricted_account_gets_404_for_an_item_outside_its_libraries() {
    use engine_domain::*;
    for anon in [true, false] {
        let w = world_with(|c| c.with_anonymous_images(anon));
        let root = LibraryRepo::get(&w.repos, w.lib_private).unwrap().roots[0].clone();
        let file = root.join("poster.jpg");
        std::fs::write(&file, [0xff, 0xd8, 0xff, 0xd9]).unwrap();
        ImageRepo::set(
            &w.repos,
            ImageRow {
                id: Id::from_bytes([77; 16]),
                owner: ImageOwner::Item,
                owner_id: w.secret_movie,
                kind: "primary".into(),
                idx: 0,
                source: "local".into(),
                path: file.to_string_lossy().into_owned(),
                width: Some(2),
                height: Some(3),
                blurhash: None,
                dominant_rgb: None,
                tag: "t1".into(),
                fetched_at: 1,
            },
        )
        .unwrap();
        let uri = format!("/Items/{}/Images/Primary", w.secret_movie);
        let (alice, bob) = (w.login("alice").await, w.login("bob").await);
        assert_eq!(
            w.send(get(&uri).token(&alice)).await.status,
            StatusCode::OK,
            "anon={anon}"
        );
        assert_eq!(
            w.send(get(&uri).token(&bob)).await.status,
            StatusCode::NOT_FOUND,
            "anon={anon}"
        );
    }
}
