//! Bound grant for token-less players (ExoPlayer in Findroid): a media request without a token runs
//! only when the same address just made a signed-in request for that item (6 h, memory only).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::StatusCode;
use common::*;

const IP: &str = "192.168.1.20";

fn bare(uri: &str, ip: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri).peer(ip)
    }
}

async fn playback_info(w: &World, t: &str, item: engine_domain::Id, ip: &str) {
    let r = w
        .send(
            get(&format!("/Items/{item}/PlaybackInfo"))
                .token(t)
                .peer(ip),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn granted_after_playback_info_from_same_address() {
    let w = world();
    let t = w.login("alice").await;
    let uri = format!("/Videos/{}/stream?static=true", w.movie);
    assert_eq!(
        w.send(bare(&uri, IP)).await.status,
        StatusCode::UNAUTHORIZED
    );
    playback_info(&w, &t, w.movie, IP).await;
    let r = w.send(bare(&uri, IP)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE));
    // Range requests keep working, also with a named media source.
    let uri = format!(
        "/Videos/{}/stream?static=true&mediaSourceId={}",
        w.movie, w.movie_file
    );
    let r = w
        .send(Req {
            headers: vec![("range", "bytes=10-19".into())],
            ..bare(&uri, IP)
        })
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[10..20]);
}

#[tokio::test]
async fn refused_from_another_address_and_for_another_item() {
    let w = world();
    let t = w.login("alice").await;
    playback_info(&w, &t, w.movie, IP).await;
    let uri = format!("/Videos/{}/stream?static=true", w.movie);
    assert_eq!(
        w.send(bare(&uri, "192.168.1.21")).await.status,
        StatusCode::UNAUTHORIZED
    );
    let other = format!("/Videos/{}/stream?static=true", w.ep1);
    assert_eq!(
        w.send(bare(&other, IP)).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A named media source that is not the granted one is refused too.
    playback_info(&w, &t, w.ep1, IP).await;
    let wrong = format!(
        "/Videos/{}/stream?static=true&mediaSourceId={}",
        w.ep1, w.movie_file
    );
    assert_ne!(w.send(bare(&wrong, IP)).await.status, StatusCode::OK);
    // Only plain GET media routes: nothing else opens.
    assert_eq!(
        w.send(bare(&format!("/Items/{}", w.movie), IP))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(bare(&format!("/Items/{}/PlaybackInfo", w.movie), IP))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn grant_expires_after_six_hours() {
    let w = world();
    let t = w.login("alice").await;
    playback_info(&w, &t, w.movie, IP).await;
    let uri = format!("/Videos/{}/stream?static=true", w.movie);
    let h = 60 * 60 * 1000;
    w.clock
        .fetch_add(5 * h, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(w.send(bare(&uri, IP)).await.status, StatusCode::OK);
    w.clock
        .fetch_add(h + 60_000, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        w.send(bare(&uri, IP)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_grant_follows_its_session_and_the_users_rules() {
    let w = world();
    let t = w.login("alice").await;
    playback_info(&w, &t, w.movie, IP).await;
    let uri = format!("/Videos/{}/stream?static=true", w.movie);
    // Signing out ends the token, so the grant ends with it.
    let r = w
        .send(
            get("/Sessions/Logout")
                .method(axum::http::Method::POST)
                .token(&t),
        )
        .await;
    assert!(r.status.is_success());
    assert_eq!(
        w.send(bare(&uri, IP)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn grants_are_bounded() {
    let w = world();
    for i in 0..(engine_core::GRANT_CAP as u32 + 50) {
        let mut b = [0u8; 16];
        b[..4].copy_from_slice(&i.to_be_bytes());
        w.core.stream_grant_add(
            &format!("10.0.0.{}", i % 250),
            "t",
            engine_domain::Id::from_bytes(b),
            None,
        );
    }
    assert!(w.core.stream_grant_count() <= engine_core::GRANT_CAP);
}
