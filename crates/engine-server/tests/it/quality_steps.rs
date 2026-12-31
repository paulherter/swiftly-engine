//! The quality steps of the web player against a real server: a limit below the film converts it and the stream keeps to that limit, the
//! question "would a step work" leaves the running session as it was, and without the switch or the right nothing is converted.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_core::settings::Key;
use engine_server::{Config, boot, default_scanner};
use serde_json::{Value, json};

use super::transcode::{call, have_ffmpeg, js};

const SECS: u64 = 12;

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_step_converts_within_its_limit_and_the_original_comes_back() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let film = root.join("media/Movies/Step Test (2022)/Step Test (2022).mp4");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!(
            "testsrc2=duration={SECS}:size=1280x720:rate=25,noise=alls=40:allf=t"
        ))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:sample_rate=48000:duration={SECS}"))
        .args("-c:v libx264 -preset ultrafast -pix_fmt yuv420p -b:v 12M -maxrate 12M -bufsize 12M -g 50 -c:a aac".split(' '))
        .arg(&film)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let source_kbps = std::fs::metadata(&film).unwrap().len() * 8 / 1000 / SECS;
    assert!(source_kbps > 8000, "{source_kbps}");
    let cfg = Config {
        config_dir: root.join("config"),
        cache_dir: root.join("cache"),
        media_dir: root.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot(&cfg, default_scanner());
    let t = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(t.elapsed() < Duration::from_secs(60));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = &app.router;
    let switch = |on: bool| {
        app.core
            .as_ref()
            .unwrap()
            .settings()
            .set_bool(Key::TranscodingEnabled, on, 0)
            .unwrap();
    };
    switch(true);
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "web-1"})),
    )
    .await;
    let token = js(&b)["token"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {token}");
    let h = [("authorization", bearer.as_str())];
    let (_, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/items?recursive=true&kind=movie&limit=5",
        &h,
        None,
    )
    .await;
    let item = js(&b)["items"][0]["id"].as_str().unwrap().to_owned();
    let plan = async |limit: Option<u32>, session: Option<&str>| -> Value {
        let mut body = json!({"itemId": item, "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": ["vtt"], "hdr": false, "dv": false}});
        if let Some(k) = limit {
            body["maxBitrateKbps"] = json!(k);
        }
        if let Some(s) = session {
            body["playSessionId"] = json!(s);
        }
        let (st, b) = call(r, Method::POST, "/swiftly/v1/playback/plan", &h, Some(body)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        js(&b)
    };

    // The original runs; asking within its session what a step would do opens no other one.
    let first = plan(None, None).await;
    assert_eq!(first["method"], "direct_play", "{first}");
    let session = first["playSessionId"].as_str().unwrap();
    let asked = plan(Some(4000), Some(session)).await;
    assert_eq!(asked["method"], "transcode", "{asked}");
    assert_eq!(asked["playSessionId"], first["playSessionId"]);
    let back = plan(None, Some(session)).await;
    assert_eq!(back["method"], "direct_play");
    assert_eq!(back["playSessionId"], first["playSessionId"]);

    // Asking only (`probe`) says the same, and nothing of it is kept: not in the admin's list, not as what the session plays.
    let list = async || -> Value {
        let (_, b) = call(r, Method::GET, "/swiftly/v1/admin/transcoding", &h, None).await;
        js(&b)["playDecisions"].clone()
    };
    let before = list().await;
    assert_eq!(before[0]["method"], "original", "{before}");
    let ask = json!({"itemId": item, "probe": true, "playSessionId": session, "maxBitrateKbps": 4000, "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": ["vtt"], "hdr": false, "dv": false}});
    let (st, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        &h,
        Some(ask.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(js(&b)["method"], "transcode");
    assert_eq!(js(&b)["playSessionId"], first["playSessionId"]);
    assert_eq!(list().await, before);
    // The film goes on as it is, and that is nothing the app was not told to do.
    let (st, _) = call(r, Method::GET, first["url"].as_str().unwrap(), &h, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list().await, before);
    // Without a session it would open one, and that can push out one that runs.
    let mut alone = ask;
    alone.as_object_mut().unwrap().remove("playSessionId");
    let (st, _) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        &h,
        Some(alone),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // The step: the plan names the limit, and what the server sends keeps to it.
    let step = plan(Some(4000), None).await;
    assert_eq!(step["reasons"], json!(["bitrate_too_high"]));
    assert!(
        step["url"].as_str().unwrap().contains("maxKbps=4000"),
        "{step}"
    );
    let dir = format!("/videos/{item}/");
    let master = format!(
        "{dir}master.m3u8?MediaSourceId={}&PlaySessionId={}&VideoCodec=h264&VideoBitrate=3808000&StartMs=0&api_key={token}",
        step["fileId"].as_str().unwrap(),
        step["playSessionId"].as_str().unwrap()
    );
    let lines = async |uri: &str| -> Vec<String> {
        let (st, b) = call(r, Method::GET, uri, &h, None).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        String::from_utf8(b)
            .unwrap()
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                if l.starts_with('/') {
                    l.to_owned()
                } else {
                    format!("{dir}{l}")
                }
            })
            .collect()
    };
    let list = lines(&master).await.remove(0);
    let mut bytes = 0;
    for part in lines(&list).await {
        let (st, b) = call(r, Method::GET, &part, &h, None).await;
        assert_eq!(st, StatusCode::OK, "{part}");
        bytes += b.len() as u64;
    }
    let kbps = bytes * 8 / 1000 / SECS;
    assert!(
        (1000..=4600).contains(&kbps),
        "{kbps} kbit/s for a limit of 4000, the film has {source_kbps}"
    );

    // Switched off, and for a person without the right: the film as it is, and the plan says that no step works.
    switch(false);
    let off = plan(Some(4000), None).await;
    assert_eq!(off["method"], "direct_play");
    assert_eq!(
        off["reasons"],
        json!(["bitrate_too_high", "transcoding_off"])
    );
    switch(true);
    let (_, b) = call(r, Method::GET, "/swiftly/v1/admin/users", &h, None).await;
    let alice = js(&b)["users"][0]["id"].as_str().unwrap().to_owned();
    let (st, _) = call(
        r,
        Method::PATCH,
        &format!("/swiftly/v1/admin/users/{alice}"),
        &h,
        Some(json!({"enableTranscoding": false})),
    )
    .await;
    assert!(st.is_success(), "{st}");
    let no_right = plan(Some(4000), None).await;
    assert_eq!(no_right["method"], "direct_play", "{no_right}");
    assert_eq!(no_right["reasons"][0], "bitrate_too_high");
}
