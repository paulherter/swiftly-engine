//! A DVD folder (VIDEO_TS) is ONE source for a Jellyfin client: one MediaSource with the summed
//! duration that always converts, and a clear German answer when conversion is off.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::{DirRef, DirRepo, ItemKind, ItemRepo, SettingRepo};
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
use serde_json::json;

fn manager() -> TranscodeManager {
    let root = std::env::temp_dir().join(format!("engine-disc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    )
}

/// A disc movie with two VOBs of 60 s and 30 s (stand-in files; nothing here reads them).
fn disc_world() -> (World, engine_domain::Id) {
    let w = world_with(|c| c.with_transcoder(manager()));
    let ts = w.root.join("movies/Disc Test (2021)/VIDEO_TS");
    std::fs::create_dir_all(&ts).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: ts.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let files = [
        ("VTS_01_1.VOB", 1u32, 60_000i64),
        ("VTS_01_2.VOB", 2, 30_000),
    ]
    .into_iter()
    .map(|(name, no, ms)| {
        std::fs::write(ts.join(name), bytes_of(MOVIE_SIZE)).unwrap();
        let mut f = file(&dir, name, MOVIE_SIZE as u64);
        f.part_no = Some(no);
        let m = f.media.as_mut().unwrap();
        m.container = "mpeg".into();
        m.duration_ms = Some(ms);
        f
    })
    .collect();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Movie,
            "Disc Test",
            "movie:disc",
            None,
            None,
            files,
        )],
    )
    .unwrap();
    (w, ids[0])
}

async fn info(
    w: &World,
    token: &str,
    id: engine_domain::Id,
    body: serde_json::Value,
) -> serde_json::Value {
    let r = w
        .send(
            get(&format!("/Items/{id}/PlaybackInfo"))
                .method(Method::POST)
                .token(token)
                .json(body),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()
}

fn profile(uid: &str) -> serde_json::Value {
    json!({"UserId": uid, "EnableDirectPlay": true, "EnableTranscoding": true, "DeviceProfile": {
        "Name": "t",
        "DirectPlayProfiles": [{"Container": "mpeg", "Type": "Video"}],
        "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                 "VideoCodec": "h264", "AudioCodec": "aac"}]}})
}

#[tokio::test]
async fn a_disc_folder_is_one_source_with_the_summed_duration_that_always_converts() {
    let (w, id) = disc_world();
    let token = w.login("alice").await;
    let uid = w.alice.to_string();
    // A client that lists "mpeg" as direct play still gets a converted stream; so does one
    // that sends no profile at all.
    for body in [profile(&uid), json!({})] {
        let v = info(&w, &token, id, body).await;
        let sources = v["MediaSources"].as_array().unwrap();
        assert_eq!(sources.len(), 1, "one source, not one per VOB: {v}");
        let s = &sources[0];
        assert_eq!(s["RunTimeTicks"], 900_000_000i64, "60 s + 30 s: {s}");
        assert_eq!(s["SupportsDirectPlay"], false, "{s}");
        assert_eq!(s["SupportsDirectStream"], false, "{s}");
        let url = s["TranscodingUrl"].as_str().unwrap();
        assert!(url.contains("VideoCodec=h264"), "always an encode: {url}");
        assert!(url.contains("AudioCodec=aac"), "{url}");
    }
    // The item itself is as long as both VOBs together.
    let uid = w.alice.to_string();
    let r = w
        .send(get(&format!("/Users/{uid}/Items/{id}")).token(&token))
        .await;
    assert_eq!(r.json()["RunTimeTicks"], 900_000_000i64);
}

#[tokio::test]
async fn with_conversion_off_the_answer_names_dvd_folders_in_german() {
    let (w, id) = disc_world();
    let token = w.login("alice").await;
    SettingRepo::set(&w.repos, "transcoding.enabled", json!(false), 1).unwrap();
    let v = info(&w, &token, id, profile(&w.alice.to_string())).await;
    assert_eq!(v["ErrorCode"], "NoCompatibleStream", "{v}");
    let s = &v["MediaSources"][0];
    assert!(s["TranscodingUrl"].is_null() && s["SupportsTranscoding"] == false);
    // The stream routes say why, even when the client asks for a plain copy.
    let q = "PlaySessionId=disc-off&VideoCodec=copy&AudioCodec=aac";
    for p in [
        format!("/Videos/{id}/master.m3u8?{q}"),
        format!("/Videos/{id}/main.m3u8?{q}"),
        format!("/Videos/{id}/hls1/main/0.mp4?{q}"),
    ] {
        let r = w.send(get(&p).token(&token)).await;
        assert!(r.status.is_client_error(), "{p}: {}", r.status);
        assert!(
            String::from_utf8_lossy(&r.body).contains("DVD-Ordner werden umgewandelt"),
            "{p}: {}",
            String::from_utf8_lossy(&r.body)
        );
    }
}
