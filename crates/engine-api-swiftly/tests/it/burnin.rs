//! BURN-1: the v1 play plan names what happens to the chosen subtitle. Bitmap tracks are listed,
//! a client that cannot draw them gets a burn-in (never WebVTT), and where the server cannot
//! convert video the plan says so with a field and a text instead of dropping the track.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::{DirRef, Id, ItemKind, ItemRepo, Provider, StreamKind, StreamRow, Tier1Info};
use serde_json::{Value, json};

use crate::common::{World, file, get, item, world, world_converting};

fn track(idx: u32, kind: StreamKind, codec: &str) -> StreamRow {
    StreamRow {
        idx,
        kind: Some(kind),
        codec: Some(codec.into()),
        language: Some("eng".into()),
        is_default: idx < 2,
        is_forced: idx == 3,
        ..StreamRow::default()
    }
}

/// A movie with an SRT track (2), a PGS track (3), a VobSub track (4) and a DVB track (5).
fn movie_with_tracks(w: &World) -> Id {
    std::fs::write(w.root.join("movies/Tracks (2021).mkv"), b"x").unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: w.root.join("movies"),
    };
    let mut f = file(&dir, "Tracks (2021).mkv", 1);
    f.media = Some(Tier1Info {
        container: "matroska,webm".into(),
        duration_ms: Some(100_000),
        bitrate: Some(8_000_000),
        streams: vec![
            track(0, StreamKind::Video, "h264"),
            track(1, StreamKind::Audio, "aac"),
            track(2, StreamKind::Subtitle, "subrip"),
            track(3, StreamKind::Subtitle, "hdmv_pgs_subtitle"),
            track(4, StreamKind::Subtitle, "dvd_subtitle"),
            track(5, StreamKind::Subtitle, "dvb_subtitle"),
        ],
        tags: None,
    });
    let mut up = item(
        w.lib_movies,
        ItemKind::Movie,
        "Tracks",
        "movie:tracks",
        None,
        None,
        vec![f],
    );
    up.provider_ids = vec![(Provider::Tmdb, "777".into())];
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap()[0]
}

async fn plan(w: &World, token: &str, item: Id, subtitles: &[&str], extra: Value) -> Value {
    let mut body = json!({
        "itemId": item.to_string(),
        "capabilities": {
            "containers": ["mkv"], "videoCodecs": ["h264"], "audioCodecs": ["aac"],
            "subtitles": subtitles, "maxHeight": 2160,
        },
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(token)
                .json(body),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    r.json()
}

#[tokio::test]
async fn bitmap_tracks_are_listed_and_marked_for_a_client_that_cannot_draw_them() {
    let w = world();
    let t = w.login("alice").await;
    let id = movie_with_tracks(&w);
    let v = plan(&w, &t, id, &["vtt"], json!({})).await;
    assert!(
        v.get("subtitle").is_none(),
        "no track chosen, no answer: {v}"
    );
    let streams = v["streams"].as_array().unwrap();
    let by = |i: u64| streams.iter().find(|s| s["index"] == i).unwrap().clone();
    // The text track is shown as WebVTT; every bitmap track is offered and needs a burn-in.
    assert!(by(2).get("bitmap").is_none() && by(2).get("burnIn").is_none());
    // `isForced` is sent only for a track the file flags as forced.
    assert!(by(2).get("isForced").is_none());
    assert_eq!(by(3)["isForced"], true);
    for i in [3, 4, 5] {
        assert_eq!(by(i)["bitmap"], true, "{i}");
        assert_eq!(by(i)["burnIn"], true, "{i}");
    }
    // A client that draws PGS itself needs no burn-in for that track only.
    let v = plan(&w, &t, id, &["vtt", "pgs"], json!({})).await;
    let streams = v["streams"].as_array().unwrap();
    let by = |i: u64| streams.iter().find(|s| s["index"] == i).unwrap().clone();
    assert!(by(3).get("burnIn").is_none() && by(4)["burnIn"] == true);
}

#[tokio::test]
async fn a_bitmap_choice_without_a_transcoder_says_so_and_never_becomes_text() {
    let w = world();
    let t = w.login("alice").await;
    let id = movie_with_tracks(&w);
    for idx in [3, 4, 5] {
        let v = plan(&w, &t, id, &["vtt"], json!({"subtitleIndex": idx})).await;
        assert_eq!(v["subtitle"]["delivery"], "needs_transcode", "{v}");
        assert_eq!(v["subtitle"]["bitmap"], true);
        assert_eq!(v["subtitle"]["index"], idx);
        let msg = v["message"].as_str().unwrap();
        assert!(
            msg.contains("ins Bild eingebrannt") && msg.contains("fehlt ffmpeg"),
            "{msg}"
        );
        // The plan still plays the file (without the track): no silent failure, no fake method.
        assert_eq!(v["method"], "direct_play");
    }
    // The signed subtitle route never turns a bitmap track into WebVTT.
    let v = plan(&w, &t, id, &["vtt"], json!({"subtitleIndex": 3})).await;
    let url = v["url"].as_str().unwrap().replacen("/swiftly/v1", "", 1);
    let sig = url.split_once("?sig=").unwrap().1;
    let sid = v["playSessionId"].as_str().unwrap();
    for idx in [3, 4, 5] {
        let r = w
            .send(get(&format!("/play/{sid}/subs/{idx}.vtt?sig={sig}")))
            .await;
        assert!(r.status.is_client_error(), "{idx}: {}", r.status);
    }
}

#[tokio::test]
async fn a_client_that_draws_the_bitmap_track_gets_it_as_it_is() {
    let w = world();
    let t = w.login("alice").await;
    let id = movie_with_tracks(&w);
    let v = plan(&w, &t, id, &["vtt", "pgs"], json!({"subtitleIndex": 3})).await;
    assert_eq!(v["subtitle"]["delivery"], "bitmap", "{v}");
    assert_eq!(v["method"], "direct_play");
    assert!(v.get("message").is_none() || v["message"].is_null());
}

#[tokio::test]
async fn the_client_can_ask_for_a_text_track_to_be_burned_in() {
    let w = world();
    let t = w.login("alice").await;
    let id = movie_with_tracks(&w);
    let v = plan(&w, &t, id, &["vtt", "srt"], json!({"subtitleIndex": 2})).await;
    assert_eq!(v["subtitle"]["delivery"], "text", "{v}");
    assert_eq!(v["subtitle"]["bitmap"], false);
    let v = plan(
        &w,
        &t,
        id,
        &["vtt", "srt"],
        json!({"subtitleIndex": 2, "burnSubtitle": true}),
    )
    .await;
    assert_eq!(v["subtitle"]["delivery"], "needs_transcode", "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("ins Bild eingebrannt")
    );
}

/// What the administrator's overview says about the one film that plays.
async fn shown_method(w: &World, root: &str) -> Value {
    let v = w.send(get("/admin/overview").token(root)).await.json();
    assert_eq!(v["playing"].as_array().unwrap().len(), 1, "{v}");
    v["playing"][0]["method"].clone()
}

#[tokio::test]
async fn the_overview_names_how_the_film_really_plays() {
    let w = world_converting();
    let t = w.login("alice").await;
    let root = w.login("root").await;
    let id = movie_with_tracks(&w);
    let caps = |container: &str, video: &str, audio: &str| {
        json!({"capabilities": {
            "containers": [container], "videoCodecs": [video], "audioCodecs": [audio],
            "subtitles": ["vtt"], "maxHeight": 2160,
        }})
    };
    for (caps, method, shown) in [
        (caps("mkv", "h264", "aac"), "direct_play", "DirectPlay"),
        (caps("mp4", "h264", "aac"), "direct_stream", "DirectStream"),
        (caps("mp4", "h264", "opus"), "remux_audio", "Transcode"),
        (caps("mp4", "vp9", "aac"), "transcode", "Transcode"),
    ] {
        let v = plan(&w, &t, id, &["vtt"], caps).await;
        assert_eq!(v["method"], method, "{v}");
        let sid = v["playSessionId"].as_str().unwrap();
        let r = w
            .send(
                get(&format!("/playback/{sid}/progress"))
                    .method(Method::POST)
                    .token(&t)
                    .json(json!({"positionMs": 1000, "paused": false})),
            )
            .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        assert_eq!(shown_method(&w, &root).await, shown, "{method}");
    }
}

#[tokio::test]
async fn a_new_plan_on_the_same_session_changes_what_the_overview_says() {
    let w = world_converting();
    let t = w.login("alice").await;
    let root = w.login("root").await;
    let id = movie_with_tracks(&w);
    let v = plan(&w, &t, id, &["vtt"], json!({})).await;
    let sid = v["playSessionId"].as_str().unwrap().to_owned();
    let report = async || {
        w.send(
            get(&format!("/playback/{sid}/progress"))
                .method(Method::POST)
                .token(&t)
                .json(json!({"positionMs": 1000, "paused": false})),
        )
        .await
    };
    assert_eq!(report().await.status, StatusCode::NO_CONTENT);
    assert_eq!(shown_method(&w, &root).await, "DirectPlay");
    // The viewer picks a picture subtitle: from now on it is burned in.
    let v = plan(
        &w,
        &t,
        id,
        &["vtt"],
        json!({"subtitleIndex": 3, "playSessionId": sid}),
    )
    .await;
    assert_eq!(v["method"], "transcode", "{v}");
    assert_eq!(report().await.status, StatusCode::NO_CONTENT);
    assert_eq!(shown_method(&w, &root).await, "Transcode");
}
