//! LIVE-3: Live TV for people on a server without Live TV set up: every route answers in the v1
//! form, nothing is shown, nothing is made up. The full flow with tuners is in
//! `engine-server/tests/it/livetv_v1.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::json;

#[tokio::test]
async fn without_live_tv_the_tab_is_off_and_lists_are_empty() {
    let w = world();
    let t = w.login("alice").await;
    let info = w.send(get("/livetv").token(&t)).await;
    assert_eq!(info.status, StatusCode::OK);
    assert_eq!(info.json()["enabled"], false);
    assert_eq!(info.json()["channels"], 0);
    let ch = w.send(get("/livetv/channels").token(&t)).await;
    assert_eq!(ch.json()["total"], 0);
    assert!(ch.json()["items"].as_array().unwrap().is_empty());
    let g = w.send(get("/livetv/groups").token(&t)).await;
    assert_eq!(g.json()["total"], 0);
    let guide = w.send(get("/livetv/guide").token(&t)).await;
    assert_eq!(guide.status, StatusCode::OK);
    assert!(guide.json()["rows"].as_array().unwrap().is_empty());
    let id = "0123456789abcdef0123456789abcdef";
    for uri in [
        format!("/livetv/channels/{id}"),
        format!("/livetv/programs/{id}"),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(r.json()["code"], "not_found");
    }
    let fav = w
        .send(
            get(&format!("/livetv/channels/{id}/favorite"))
                .method(Method::PUT)
                .token(&t),
        )
        .await;
    assert_eq!(fav.status, StatusCode::NOT_FOUND);
    let plan = w
        .send(
            get("/livetv/plan")
                .method(Method::POST)
                .token(&t)
                .json(json!({"channelId": id})),
        )
        .await;
    assert_eq!(plan.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn bad_input_is_refused_in_the_v1_form() {
    let w = world();
    let t = w.login("alice").await;
    for uri in [
        "/livetv/guide?from=5&to=5",
        "/livetv/guide?from=0&to=999999999999",
        "/livetv/channels?cursor=zzz",
    ] {
        let r = w.send(get(uri).token(&t)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(r.json()["code"], "invalid_request", "{uri}");
    }
    let r = w
        .send(
            get("/livetv/plan")
                .method(Method::POST)
                .token(&t)
                .json(json!({"channelId": "nope"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_stream_address_needs_its_signature() {
    let w = world();
    let stream = "a".repeat(32);
    for uri in [
        format!("/livetv/streams/{stream}/stream.ts"),
        format!("/livetv/streams/{stream}/stream.ts?sig=00"),
        format!(
            "/livetv/streams/{stream}/seg?u=http%3A%2F%2Fx%2Fy.ts&sig={}",
            "0".repeat(64)
        ),
    ] {
        let r = w.send(get(&uri)).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let r = w
        .send(get("/livetv/streams/not-an-id/stream.ts?sig=00"))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(get(&format!("/livetv/streams/{stream}/other.bin?sig=00")))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}
