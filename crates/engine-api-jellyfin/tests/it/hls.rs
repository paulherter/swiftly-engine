//! HLS routes: play sessions belong to the user who opened them, and every route checks that
//! the item is visible to the caller.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use axum::http::StatusCode;
use common::*;
use engine_ffmpeg::{HwInfo, Limits, TranscodeManager};

fn have_ffmpeg() -> bool {
    ["ffmpeg", "ffprobe"].iter().all(|p| {
        std::process::Command::new(p)
            .arg("-version")
            .output()
            .is_ok()
    })
}

fn real_world() -> (World, TranscodeManager) {
    real_world_of(6)
}

/// With a film of `secs` seconds.
fn real_world_of(secs: u32) -> (World, TranscodeManager) {
    let root = std::env::temp_dir().join(format!("engine-hls-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut l = Limits::auto(false);
    l.min_free_bytes = 0;
    let m = TranscodeManager::new(
        "ffmpeg".into(),
        "ffprobe".into(),
        root.join("cache"),
        HwInfo::none("test"),
        l,
    );
    let m2 = m.clone();
    let w = world_with(move |c| c.with_transcoder(m2));
    let file = w.root.join("movies/Movie (2020).mkv");
    let ok = std::process::Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size=320x180:rate=25"))
        .args([
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:sample_rate=48000:duration={secs}"),
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
        ])
        .args([
            "-x264-params",
            "keyint=50:min-keyint=50:scenecut=0",
            "-c:a",
            "aac",
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    (w, m)
}

/// After a long pause the session is gone. The next part opened it again at the place where the film
/// had once begun, and only then went to the part: two ffmpegs, one for nothing.
#[tokio::test]
async fn a_film_that_goes_on_after_a_long_pause_starts_ffmpeg_once() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = real_world_of(90);
    let alice = w.login("alice").await;
    let id = w.movie;
    let q = "PlaySessionId=nap&VideoCodec=copy&AudioCodec=aac&StartMs=0";
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let part = |n: u32| get(&format!("/Videos/{id}/hls1/main/{n}.mp4?{q}")).token(&alice);
    assert_eq!(w.send(part(0)).await.status, StatusCode::OK);
    assert_eq!(m.job_starts(), 1);
    // The film stands for an hour.
    m.advance_clock(std::time::Duration::from_secs(3600));
    m.tick();
    assert_eq!(m.session_count(), 0, "nothing stays behind");
    assert_eq!(w.send(part(12)).await.status, StatusCode::OK);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(m.job_starts(), 2, "one more start, where the film goes on");
}

/// Jellyfin Web signs the old quality off while its request for the next part is still on the way.
/// That late request opened the stream again, started ffmpeg and held the place the new one needs.
#[tokio::test]
async fn a_late_part_does_not_bring_back_a_stream_its_player_signed_off() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = real_world_of(90);
    let alice = w.login("alice").await;
    let id = w.movie;
    let q = "PlaySessionId=old&VideoCodec=copy&AudioCodec=aac";
    let list = || get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&alice);
    let part = |n: u32| get(&format!("/Videos/{id}/hls1/main/{n}.mp4?{q}")).token(&alice);
    assert_eq!(w.send(list()).await.status, StatusCode::OK);
    assert_eq!(w.send(part(0)).await.status, StatusCode::OK);
    let starts = m.job_starts();
    let stop = get("/Videos/ActiveEncodings?deviceId=dev-1&playSessionId=old")
        .method(axum::http::Method::DELETE)
        .token(&alice);
    assert_eq!(w.send(stop).await.status, StatusCode::NO_CONTENT);
    assert_eq!(w.send(part(12)).await.status, StatusCode::NOT_FOUND);
    assert_eq!((m.session_count(), m.job_starts()), (0, starts));
    // Asked for from the start again it plays, and so do its parts.
    assert_eq!(w.send(list()).await.status, StatusCode::OK);
    assert_eq!(w.send(part(12)).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_play_session_belongs_to_its_user() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = real_world();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let id = w.movie;
    let q = "PlaySessionId=ps1&VideoCodec=copy&AudioCodec=aac";
    let r = w
        .send(get(&format!("/Videos/{id}/master.m3u8?{q}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(m.session_count(), 1);
    // Bob using the same id gets a session of his own; it never reaches Alice's.
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(m.session_count(), 2, "one session per (user, id)");
    // Bob's stop ends only Bob's session; Alice still reaches hers.
    let stop = get("/Videos/ActiveEncodings?playSessionId=ps1")
        .method(axum::http::Method::DELETE)
        .token(&bob);
    w.send(stop).await;
    assert_eq!(m.session_count(), 1, "Bob did not kill Alice's session");
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn items_the_user_cannot_see_have_no_hls() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = real_world();
    let bob = w.login("bob").await;
    let sid = w.secret_movie;
    let q = "PlaySessionId=ps2&VideoCodec=copy&AudioCodec=aac";
    for p in [
        format!("/Videos/{sid}/master.m3u8?{q}"),
        format!("/Videos/{sid}/main.m3u8?{q}"),
        format!("/Videos/{sid}/hls1/main/0.mp4?{q}"),
        format!("/Videos/{sid}/hls1/main/-1.mp4?{q}"),
    ] {
        let r = w.send(get(&p).token(&bob)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{p}");
    }
    assert_eq!(m.session_count(), 0);
}

#[tokio::test]
async fn signing_out_one_device_keeps_the_other_devices_transcodes() {
    if !have_ffmpeg() {
        return;
    }
    let (w, m) = real_world();
    // two logins of one user are two devices
    let login = |dev: &'static str| {
        let w = &w;
        async move {
            let mut rq = get("/Users/AuthenticateByName");
            rq.headers.clear(); // no default device id
            let r = w
                .send(
                    rq.method(axum::http::Method::POST)
                        .header(
                            "authorization",
                            &format!(
                                "MediaBrowser Client=\"t\", Device=\"t\", DeviceId=\"{dev}\", Version=\"1\""
                            ),
                        )
                        .json(serde_json::json!({"Username": "alice", "Pw": "secret-pass"})),
                )
                .await;
            assert_eq!(r.status, StatusCode::OK);
            r.json()["AccessToken"].as_str().unwrap().to_owned()
        }
    };
    let (phone, tv) = (login("phone").await, login("tv").await);
    let id = w.movie;
    for (t, ps) in [(&phone, "psphone"), (&tv, "pstv")] {
        let params = format!("PlaySessionId={ps}&VideoCodec=copy&AudioCodec=aac");
        let r = w
            .send(get(&format!("/Videos/{id}/main.m3u8?{params}")).token(t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{ps}");
    }
    assert_eq!(m.session_count(), 2);
    let r = w
        .send(
            get("/Sessions/Logout")
                .method(axum::http::Method::POST)
                .token(&phone),
        )
        .await;
    assert!(r.status.is_success(), "{}", r.status);
    assert_eq!(m.session_count(), 1, "only the phone's session is gone");
    let q = "PlaySessionId=pstv&VideoCodec=copy&AudioCodec=aac";
    let r = w
        .send(get(&format!("/Videos/{id}/main.m3u8?{q}")).token(&tv))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(m.session_count(), 1);
}

/// A player that wants the words in the picture says so once, at the master playlist.
#[tokio::test]
async fn the_wish_for_words_in_the_picture_reaches_the_playlist_below() {
    if !have_ffmpeg() {
        return;
    }
    let (w, _m) = real_world();
    let alice = w.login("alice").await;
    let id = w.movie;
    for (asked, kept) in [
        ("&SubtitleMethod=Encode", true),
        ("&SubtitleMethod=Hls", false),
        ("", false),
    ] {
        let words = format!(
            "PlaySessionId=words{}&VideoCodec=h264&AudioCodec=aac{asked}",
            asked.len()
        );
        let r = w
            .send(get(&format!("/Videos/{id}/master.m3u8?{words}")).token(&alice))
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let text = String::from_utf8_lossy(&r.body);
        assert_eq!(text.contains("SubtitleMethod=Encode"), kept, "{text}");
    }
}
