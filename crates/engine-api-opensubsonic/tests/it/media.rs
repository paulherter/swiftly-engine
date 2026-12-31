//! Pictures and audio bytes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};

use crate::common::*;
use engine_domain::*;

const AUTH: &str = "u=alice&p=secret-pass";

#[tokio::test]
async fn stream_sends_the_original_with_range_support() {
    let w = world();
    let uri = format!("/rest/stream.view?id={}&{AUTH}", w.song1);
    let r = w.get(&uri).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, w.flac);
    assert_eq!(r.headers["content-type"], "audio/flac");
    assert_eq!(r.headers["accept-ranges"], "bytes");
    let r = w.get(&format!("{uri}&maxBitRate=128&format=mp3")).await;
    assert_eq!(r.body, w.flac);
    let r = w
        .send(Method::GET, &uri, &[("range", "bytes=100-199")], None)
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, w.flac[100..200]);
    assert_eq!(r.headers["content-range"], "bytes 100-199/4000");
    let r = w
        .send(Method::GET, &uri, &[("range", "bytes=9999-")], None)
        .await;
    assert_eq!(r.status, StatusCode::RANGE_NOT_SATISFIABLE);
    let first = w.get(&uri).await;
    let etag = first.headers["etag"].to_str().unwrap().to_owned();
    let r = w
        .send(Method::GET, &uri, &[("if-none-match", &etag)], None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
}

#[tokio::test]
async fn download_names_the_file_and_streaming_a_folder_is_not_found() {
    let w = world();
    let r = w
        .get(&format!("/rest/download?id={}&{AUTH}", w.song1))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, w.flac);
    let d = r.headers["content-disposition"].to_str().unwrap();
    assert!(
        d.starts_with("attachment") && d.contains("01 Song One.flac"),
        "{d}"
    );
    let r = w
        .get(&format!("/rest/stream?id={}&{AUTH}&f=json", w.safe))
        .await;
    assert_eq!(r.json()["error"]["code"], 70);
}

/// Without the download right the file is not handed out, playing stays as it is, and the app is told not to offer it.
#[tokio::test]
async fn download_needs_the_download_right_and_playing_does_not() {
    let w = world();
    let role = async || w.call("alice", "getUser").await["user"]["downloadRole"] == true;
    assert!(role().await);
    let mut p = UserRepo::get(&w.store, w.alice).unwrap().unwrap().policy;
    p.enable_content_downloading = false;
    UserRepo::set_policy(&w.store, w.alice, p).unwrap();
    let r = w
        .get(&format!("/rest/download?id={}&{AUTH}&f=json", w.song1))
        .await;
    assert_ne!(r.body, w.flac, "the file went out");
    assert_eq!(r.json()["error"]["code"], 50);
    assert!(!role().await);
    let r = w.get(&format!("/rest/stream?id={}&{AUTH}", w.song1)).await;
    assert_eq!((r.status, &r.body), (StatusCode::OK, &w.flac));
}

#[tokio::test]
async fn cover_art_of_an_album_and_of_its_song() {
    let w = world();
    for id in [w.safe, w.song1] {
        let r = w
            .get(&format!("/rest/getCoverArt?id={id}&size=300&{AUTH}"))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{id}");
        assert_eq!(r.body, [0xff, 0xd8, 0xff, 0xd9]);
    }
    let r = w
        .get(&format!("/rest/getCoverArt?id={}&{AUTH}", w.hidden))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.get(&format!("/rest/getCoverArt?id={}", w.safe)).await;
    assert_ne!(
        r.body,
        [0xff, 0xd8, 0xff, 0xd9],
        "no picture without a login"
    );
}

#[tokio::test]
async fn lyrics_come_from_the_lrc_next_to_the_song() {
    let w = world();
    let j = w
        .call("alice", &format!("getLyricsBySongId?id={}", w.song1))
        .await;
    let l = &j["lyricsList"]["structuredLyrics"][0];
    assert_eq!(l["synced"], true);
    assert_eq!(l["line"][0]["start"], 500);
    assert_eq!(l["line"][0]["value"], "World");
    assert_eq!(l["line"][1]["start"], 1500);
    assert_eq!(l["displayTitle"], "Song One");
    let j = w
        .call("alice", &format!("getLyricsBySongId?id={}", w.song2))
        .await;
    assert_eq!(j["status"], "ok");
    assert!(j["lyricsList"]["structuredLyrics"].is_null());
    let xml = w
        .get(&format!("/rest/getLyricsBySongId?id={}&{AUTH}", w.song1))
        .await
        .text();
    assert!(xml.contains("<line start=\"500\">World</line>"), "{xml}");
}

#[tokio::test]
async fn cover_art_of_an_artist_falls_back_to_its_own_picture_then_an_album() {
    let w = world();
    // No picture of its own: the cover of one of its albums.
    let r = w
        .get(&format!("/rest/getCoverArt?id={}&{AUTH}", w.artist))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, [0xff, 0xd8, 0xff, 0xd9]);
    // Its own picture wins.
    let own = w.root.join("artist.jpg");
    std::fs::write(&own, [0xff, 0xd8, 0xff, 0xff, 0xd9]).unwrap();
    ImageRepo::set(
        &w.store,
        ImageRow {
            id: Id::from_bytes([8; 16]),
            owner: ImageOwner::Item,
            owner_id: w.artist,
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: own.to_string_lossy().into_owned(),
            width: Some(2),
            height: Some(3),
            blurhash: None,
            dominant_rgb: None,
            tag: "artist1".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let r = w
        .get(&format!("/rest/getCoverArt?id={}&{AUTH}", w.artist))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, [0xff, 0xd8, 0xff, 0xff, 0xd9]);
}

#[tokio::test]
async fn cover_art_of_an_artist_without_any_picture_is_not_found() {
    let w = world();
    // Bob may not see the R-rated album; the only album with a picture is the safe one, so use an
    // artist that has neither a picture nor an album with one.
    let lone = ItemRepo::upsert_batch(
        &w.store,
        vec![ItemUpsert {
            library: w.lib,
            kind: ItemKind::Artist,
            parent: None,
            existing: None,
            logical_key: "Artist:Lone".into(),
            content_key: "Artist:Lone".into(),
            title: "Lone".into(),
            original_title: None,
            sort_title: "lone".into(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Optimistic,
            provider_ids: vec![],
            files: vec![],
        }],
    )
    .unwrap()[0];
    let r = w.get(&format!("/rest/getCoverArt?id={lone}&{AUTH}")).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok()
    })
}

/// A world with a transcoder and a real (decodable) FLAC as the file of song one.
fn converting_world() -> World {
    use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let cache = std::env::temp_dir().join(format!("engine-osub-tc-{}", std::process::id()));
    let mgr = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        cache,
        HwInfo::none("test"),
        l,
    );
    let w = world_with(move |c| c.with_transcoder(mgr));
    let file = w.root.join("Band/Safe Album/01 Song One.flac");
    let ok = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
        ])
        .args(["-ar", "44100", "-ac", "2"])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    w
}

fn switch(w: &World, on: bool) {
    engine_domain::SettingRepo::set(&w.store, "transcoding.enabled", serde_json::json!(on), 9)
        .unwrap();
}

/// Sound is converted also while video conversion is off. `stream?maxBitRate&format` asks only for the person's
/// right: the server switch (video) does not matter, and without the right the original comes.
#[tokio::test]
async fn stream_converts_by_the_right_alone_whatever_the_video_switch_says() {
    // A transcoder exists in every case below, so only the right decides.
    if !have_ffmpeg() {
        return;
    }
    let w = converting_world();
    let original = std::fs::read(w.root.join("Band/Safe Album/01 Song One.flac")).unwrap();
    let uri = format!(
        "/rest/stream?id={}&{AUTH}&maxBitRate=64&format=mp3",
        w.song1
    );
    // Video conversion off, right on.
    switch(&w, false);
    let r = w.get(&uri).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "audio/mpeg");
    assert!(!r.body.is_empty() && r.body != original);
    // Right off, with the switch off and on.
    let p = Policy {
        enable_transcoding: false,
        ..Policy::default()
    };
    UserRepo::set_policy(&w.store, w.alice, p).unwrap();
    for on in [false, true] {
        switch(&w, on);
        let r = w.get(&uri).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, original);
        assert_eq!(r.headers["content-type"], "audio/flac");
    }
}

/// A track of a cue sheet is a slice of its album file: converted when asked, else FLAC, and never
/// an error when nothing was asked for.
#[tokio::test]
async fn a_cue_track_streams_its_slice_in_the_wanted_format() {
    if !have_ffmpeg() {
        return;
    }
    let w = converting_world();
    switch(&w, false);
    let original = std::fs::read(w.root.join("Band/Safe Album/01 Song One.flac")).unwrap();
    ItemRepo::set_cue_track(
        &w.store,
        w.song1,
        Some(CueSlice {
            anchor: w.song1,
            offset_ms: 500,
            duration_ms: Some(1000),
        }),
    )
    .unwrap();
    for (more, mime) in [
        ("", "audio/flac"),
        ("&format=raw", "audio/flac"),
        ("&maxBitRate=128", "audio/mpeg"),
        ("&format=opus", "audio/ogg"),
    ] {
        let r = w
            .get(&format!("/rest/stream?id={}&{AUTH}{more}", w.song1))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{more}");
        assert_eq!(r.headers["content-type"], mime, "{more}");
        assert!(!r.body.is_empty() && r.body != original, "{more}");
    }
}

/// With the switch and the right on, the same request is an mp3 copy, and `format=raw` or
/// `download` still give the original.
#[tokio::test]
async fn stream_converts_when_it_is_allowed_and_asked() {
    if !have_ffmpeg() {
        return;
    }
    let w = converting_world();
    let original = std::fs::read(w.root.join("Band/Safe Album/01 Song One.flac")).unwrap();
    switch(&w, true);
    let r = w
        .get(&format!(
            "/rest/stream?id={}&{AUTH}&maxBitRate=64&format=mp3",
            w.song1
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers["content-type"], "audio/mpeg");
    assert!(!r.body.is_empty() && r.body != original);
    let r = w
        .get(&format!(
            "/rest/stream?id={}&{AUTH}&maxBitRate=64&format=raw",
            w.song1
        ))
        .await;
    assert_eq!(r.body, original);
    let r = w
        .get(&format!(
            "/rest/download?id={}&{AUTH}&maxBitRate=64&format=mp3",
            w.song1
        ))
        .await;
    assert_eq!(r.body, original);
}

// `getAvatar?username=` is the call the player's own-picture URL makes.
#[tokio::test]
async fn avatar_of_the_signed_in_person_only() {
    let dir = std::env::temp_dir().join(format!("engine-osub-avatar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let w = world_with({
        let dir = dir.clone();
        move |c| c.with_avatar_dir(dir)
    });
    let r = w
        .get(&format!("/rest/getAvatar?username=alice&{AUTH}"))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "no picture set yet");
    // a minimal PNG header is enough for the store's sniffing
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
    engine_auth::avatar::AvatarStore::new(dir.clone())
        .put(w.alice, &png)
        .unwrap();
    let r = w
        .get(&format!("/rest/getAvatar?username=alice&{AUTH}"))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, png);
    // another person's picture is not handed out
    let r = w
        .get(&format!("/rest/getAvatar?username=bob&f=json&{AUTH}"))
        .await;
    assert_eq!(r.json()["error"]["code"], 50);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Outside the house the person's cap holds, also for an app that asks for nothing; `raw` stays
/// the file, and at home nothing changes.
#[tokio::test]
async fn the_remote_cap_converts_what_is_heavier() {
    if !have_ffmpeg() {
        return;
    }
    let w = converting_world();
    let original = std::fs::read(w.root.join("Band/Safe Album/01 Song One.flac")).unwrap();
    let p = Policy {
        remote_client_bitrate_limit: 96_000,
        ..Policy::default()
    };
    UserRepo::set_policy(&w.store, w.alice, p).unwrap();
    let uri = format!("/rest/stream?id={}&{AUTH}", w.song1);
    for (ip, more, whole) in [
        ("192.168.1.20", "", true),
        ("8.8.8.8", "", false),
        ("8.8.8.8", "&maxBitRate=320", false),
        ("8.8.8.8", "&format=raw", true),
    ] {
        let r = w
            .send_from(ip, Method::GET, &format!("{uri}{more}"), &[], None)
            .await;
        assert_eq!(r.status, StatusCode::OK, "{ip} {more}");
        assert_eq!(r.body == original, whole, "{ip} {more}");
        if !whole {
            assert_eq!(r.headers["content-type"], "audio/mpeg", "{ip} {more}");
            assert!(r.body.len() < 60_000, "{ip} {more}: {}", r.body.len());
        }
    }
}

/// What is announced is what is sent.
#[tokio::test]
async fn the_type_of_a_song_is_the_same_in_the_list_and_on_the_wire() {
    for (name, want) in [
        ("a.wav", "audio/wav"),
        ("a.aac", "audio/aac"),
        ("a.opus", "audio/ogg"),
        ("a.ogg", "audio/ogg"),
        ("a.m4a", "audio/mp4"),
        ("a.mp3", "audio/mpeg"),
        ("a.flac", "audio/flac"),
    ] {
        let w = world();
        std::fs::write(w.root.join("Band/Safe Album").join(name), b"sound").unwrap();
        let id = w.add_songs("Types", 1990, &["One"], name)[1];
        let song = w.call("alice", &format!("getSong?id={id}")).await;
        assert_eq!(song["song"]["contentType"], want, "{name}");
        let r = w
            .get(&format!("/rest/stream?id={id}&format=raw&{AUTH}"))
            .await;
        assert_eq!(r.headers["content-type"], want, "{name}");
    }
}
