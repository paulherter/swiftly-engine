//! Start latency guard: everything a player asks for before the first frame must be answered
//! from the database, never from the media file. A 13 GB file with 40 subtitle tracks must
//! cost the same as a small one, so these calls have to work with the media file GONE.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use serde_json::json;

#[tokio::test]
async fn start_calls_never_read_the_media_file() {
    let w = world();
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    let ep1 = w.ep1;
    let profile = json!({"UserId": uid, "DeviceProfile": {"Name": "x", "DirectPlayProfiles": [
        {"Container": "mkv", "Type": "Video"}]}, "EnableDirectPlay": true, "EnableTranscoding": true});

    let before = w
        .send(
            get(&format!("/Items/{ep1}/PlaybackInfo"))
                .method(Method::POST)
                .token(&token)
                .json(profile.clone()),
        )
        .await;
    assert_eq!(before.status, StatusCode::OK);
    let sid = before.json()["MediaSources"][0]["Id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Remove every media file: a handler that opens, probes, hashes or extracts from it now fails.
    for dir in ["movies", "shows", "private"] {
        if let Ok(rd) = std::fs::read_dir(w.root.join(dir)) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x == "mkv") {
                    std::fs::remove_file(e.path()).unwrap();
                }
            }
        }
    }

    let after = w
        .send(
            get(&format!("/Items/{ep1}/PlaybackInfo"))
                .method(Method::POST)
                .token(&token)
                .json(profile),
        )
        .await;
    assert_eq!(
        after.status,
        StatusCode::OK,
        "PlaybackInfo must not touch the media file"
    );
    assert_eq!(
        before.json()["MediaSources"],
        after.json()["MediaSources"],
        "PlaybackInfo answer must come from the database alone"
    );
    for path in [
        format!("/Users/{uid}/Items/{ep1}?Fields=Trickplay"),
        format!("/Users/{uid}/Items/{ep1}?Fields=Chapters"),
        format!("/MediaSegments/{ep1}"),
    ] {
        let r = w.send(get(&path).token(&token)).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{path} must not touch the media file"
        );
    }
    let r = w
        .send(
            get("/Sessions/Playing")
                .method(Method::POST)
                .token(&token)
                .json(json!({
            "ItemId": ep1.to_string(), "MediaSourceId": sid, "PositionTicks": 0, "CanSeek": true})),
        )
        .await;
    assert!(
        r.status.is_success(),
        "Playing report must not touch the media file: {}",
        r.status
    );
}
