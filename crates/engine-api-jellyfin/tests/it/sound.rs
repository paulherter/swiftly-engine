//! Sound is converted for whoever may convert, also while the server's video conversion is off;
//! video is not. Sound jobs have a limit of their own and end with their client.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_domain::{ItemRepo, SettingRepo, UserRepo};
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

use crate::common::*;
use crate::music::{Music, have_ffmpeg, seed};

/// A world with music and a transcoder that runs `ffmpeg`, video conversion off.
fn off_world(tag: &str, ffmpeg: &Path) -> (World, Music, TranscodeManager) {
    let root = std::env::temp_dir().join(format!("engine-sound-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let mgr = TranscodeManager::new(
        ffmpeg.to_path_buf(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let m2 = mgr.clone();
    let w = world_with(move |c| c.with_transcoder(m2));
    SettingRepo::set(&w.repos, "transcoding.enabled", json!(false), 2).unwrap();
    let m = seed(&w);
    (w, m, mgr)
}

fn script(tag: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = std::env::temp_dir().join(format!("engine-sound-{tag}-{}.sh", std::process::id()));
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// `(codec_type, codec_name)` of every stream of `bytes`.
fn streams(bytes: &[u8], name: &str) -> Vec<(String, String)> {
    let p = std::env::temp_dir().join(format!("engine-sound-{}-{name}", std::process::id()));
    std::fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&p)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&p);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    v["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let word = |k: &str| s[k].as_str().unwrap_or("").to_owned();
            (word("codec_type"), word("codec_name"))
        })
        .collect()
}

fn has(s: &[(String, String)], codec: &str) -> bool {
    s.iter().any(|(t, c)| t == "audio" && c == codec)
}

/// Outside the house the person's cap holds for music as it does for films.
#[tokio::test]
async fn the_remote_cap_holds_for_music() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, _mgr) = off_world("cap", Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let mut p = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    p.remote_client_bitrate_limit = 96_000;
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
    let uri = format!(
        "/Audio/{}/universal?Container=flac,mp3&AudioCodec=mp3&TranscodingContainer=mp3",
        m.t_flac
    );
    let r = w.send(get(&uri).token(&t).peer("192.168.1.20")).await;
    assert_eq!(r.body, m.flac_bytes);
    let r = w.send(get(&uri).token(&t).peer("8.8.8.8")).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(has(&streams(&r.body, "cap.mp3"), "mp3"));
}

#[tokio::test]
async fn a_flac_becomes_opus_while_video_conversion_is_off() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m, _mgr) = off_world("opus", Path::new("ffmpeg"));
    let t = w.login("alice").await;
    let flac = m.t_flac;
    let opus = "Container=opus&AudioCodec=opus&MaxStreamingBitrate=96000";
    // A copy with a length (an offline download), and a live pipe from a position.
    let r = w
        .send(get(&format!("/Audio/{flac}/universal?{opus}")).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.headers.contains_key("content-length"));
    assert!(has(&streams(&r.body, "a.opus"), "opus"));
    let r = w
        .send(
            get(&format!(
                "/Audio/{flac}/universal?{opus}&StartTimeTicks=3000000"
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(has(&streams(&r.body, "b.opus"), "opus"));
    // The same over HLS: playlist, init and first segment.
    let r = w
        .send(
            get(&format!(
                "/Audio/{flac}/universal?Container=ogg&AudioCodec=aac&TranscodingProtocol=hls&PlaySessionId=off"
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.headers["content-type"], "application/vnd.apple.mpegurl");
    let q = "PlaySessionId=off&AudioCodec=aac";
    let mut file = Vec::new();
    for n in ["-1", "0"] {
        let r = w
            .send(get(&format!("/Audio/{flac}/hls1/main/{n}.mp4?{q}")).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "segment {n}");
        file.extend(r.body);
    }
    let s = streams(&file, "c.mp4");
    assert!(has(&s, "aac") && s.len() == 1, "{s:?}");
    // An app that asks PlaybackInfo first is offered a stream too.
    let r = w
        .send(
            get(&format!("/Items/{flac}/PlaybackInfo"))
                .method(Method::POST)
                .token(&t)
                .json(json!({"DeviceProfile": {
                    "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac"}],
                    "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                             "VideoCodec": "h264", "AudioCodec": "aac"}]}})),
        )
        .await
        .json();
    let url = r["MediaSources"][0]["TranscodingUrl"]
        .as_str()
        .unwrap_or_else(|| panic!("{r}"));
    let r = w.send(get(url).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK, "{url}");
    // A track of a cue sheet: its slice, in the format that was asked for.
    ItemRepo::set_cue_track(
        &w.repos,
        flac,
        Some(engine_domain::CueSlice {
            anchor: flac,
            offset_ms: 200,
            duration_ms: Some(400),
        }),
    )
    .unwrap();
    for (uri, codec) in [
        (format!("/Items/{flac}/Download"), "flac"),
        (format!("/Audio/{flac}/universal?{opus}"), "opus"),
    ] {
        let r = w.send(get(&uri).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert_ne!(r.body, m.flac_bytes, "{uri}");
        assert!(has(&streams(&r.body, "d.bin"), codec), "{uri}");
    }
}

/// The same settings and the same person as above: sound goes through, a picture never does.
#[tokio::test]
async fn video_still_never_converts_while_it_is_off() {
    let ff = script("video", "exec yes");
    let (w, m, mgr) = off_world("video", &ff);
    let t = w.login("alice").await;
    let id = w.movie;
    for codec in ["h264", "hevc"] {
        let params = format!("PlaySessionId=v&VideoCodec={codec}&AudioCodec=aac");
        for p in [
            format!("/Videos/{id}/master.m3u8?{params}"),
            format!("/Videos/{id}/main.m3u8?{params}&VideoBitrate=1000000&MaxHeight=360"),
            format!("/Videos/{id}/hls1/main/0.mp4?{params}"),
            // The sound routes are no way around the switch either.
            format!("/Audio/{id}/master.m3u8?{params}"),
            format!("/Audio/{id}/main.m3u8?{params}"),
            format!("/Audio/{id}/hls1/main/0.mp4?{params}"),
        ] {
            let r = w.send(get(&p).token(&t)).await;
            assert!(r.status.is_client_error(), "{p}: {}", r.status);
        }
    }
    let r = w
        .send(
            get(&format!(
                "/Audio/{id}/universal?Container=mp3&AudioCodec=mp3"
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "a film is no song");
    let info = w
        .send(
            get(&format!("/Items/{id}/PlaybackInfo"))
                .method(Method::POST)
                .token(&t)
                .json(json!({"DeviceProfile": {
                    "DirectPlayProfiles": [{"Container": "mp4", "Type": "Video", "VideoCodec": "hevc", "AudioCodec": "aac"}],
                    "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                                             "VideoCodec": "hevc", "AudioCodec": "aac"}]}})),
        )
        .await
        .json();
    assert_eq!(info["ErrorCode"], "NoCompatibleStream", "{info}");
    assert_eq!((mgr.session_count(), mgr.job_starts()), (0, 0));
    // With the same settings a song does start a conversion.
    let r = open(&w, &t, &pipe(m.t_flac)).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(w.core.sound_jobs(), 1);
    let _ = std::fs::remove_file(ff);
}

#[tokio::test]
async fn without_ffmpeg_a_song_plays_as_it_is() {
    let w = world();
    SettingRepo::set(&w.repos, "transcoding.enabled", json!(false), 2).unwrap();
    let m = seed(&w);
    let t = w.login("alice").await;
    for more in ["", "&TranscodingProtocol=hls"] {
        let r = w
            .send(
                get(&format!(
                    "/Audio/{}/universal?Container=opus&AudioCodec=opus{more}",
                    m.t_flac
                ))
                .token(&t),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.body, m.flac_bytes);
    }
}

/// A live conversion (from a position into the song).
fn pipe(id: engine_domain::Id) -> String {
    format!("/Audio/{id}/universal?Container=mp3&AudioCodec=mp3&StartTimeTicks=1000000")
}

/// The answer with its body unread: a client that is still connected.
async fn open(w: &World, token: &str, uri: &str) -> axum::response::Response {
    let req = Request::builder()
        .uri(uri)
        .header("x-emby-token", token)
        .header("authorization", &get(uri).headers[0].1)
        .body(Body::empty())
        .unwrap();
    w.app.clone().oneshot(req).await.unwrap()
}

async fn no_sound_jobs_within(w: &World, secs: u64) {
    for _ in 0..secs * 10 {
        if w.core.sound_jobs() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{} sound jobs outlive their clients", w.core.sound_jobs());
}

/// More conversions than a person may run: the next song waits, then comes as it is, and all end
/// when their clients go away.
#[tokio::test]
async fn sound_jobs_have_a_limit_and_end_with_their_client() {
    let ff = script("limit", "exec yes");
    let (w, m, mgr) = off_world("limit", &ff);
    let t = w.login("alice").await;
    let mut held = Vec::new();
    for _ in 0..engine_core::sound::PER_PERSON {
        let mut r = open(&w, &t, &pipe(m.t_flac)).await;
        assert_eq!(r.headers()["content-type"], "audio/mpeg");
        assert!(r.body_mut().frame().await.is_some());
        held.push(r);
    }
    assert_eq!(w.core.sound_jobs(), engine_core::sound::PER_PERSON);
    assert_eq!(mgr.session_count(), 0, "no place of a video is taken");
    let r = w.send(get(&pipe(m.t_flac)).token(&t)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, m.flac_bytes, "the original after the wait");
    drop(held);
    no_sound_jobs_within(&w, 5).await;
    let _ = std::fs::remove_file(ff);
}

/// An offline copy nobody waits for any more is not finished in the background.
#[tokio::test]
async fn a_copy_ends_when_its_client_is_gone() {
    let ff = script("gone", "exec sleep 300");
    let (w, m, _mgr) = off_world("gone", &ff);
    let t = w.login("alice").await;
    let uri = format!("/Audio/{}/universal?Container=mp3&AudioCodec=mp3", m.t_flac);
    let asked = tokio::time::timeout(Duration::from_secs(2), w.send(get(&uri).token(&t))).await;
    assert!(asked.is_err(), "the copy is still being made");
    assert_eq!(w.core.sound_jobs(), 1);
    no_sound_jobs_within(&w, 15).await;
    let _ = std::fs::remove_file(ff);
}
