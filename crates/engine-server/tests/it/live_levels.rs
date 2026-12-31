//! The master of a live transcode against a real server: several qualities in one play session, the same cuts in each, and the
//! part of another one switches the conversion without a new plan and without a second place.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_core::settings::Key;
use engine_server::{Config, boot, default_scanner};
use serde_json::json;

use super::transcode::{call, have_ffmpeg, js};

const SECS: u64 = 15;

/// The height ffprobe reads from an init part and one media part.
fn height(dir: &std::path::Path, init: &[u8], part: &[u8]) -> u32 {
    let f = dir.join("part.mp4");
    std::fs::write(&f, [init, part].concat()).unwrap();
    let o = Command::new("ffprobe")
        .args("-v error -select_streams v:0 -show_entries stream=height -of csv=p=0".split(' '))
        .arg(&f)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_player_moves_between_the_qualities_of_a_live_transcode() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let film = root.join("media/Movies/Level Test (2022)/Level Test (2022).mp4");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=duration={SECS}:size=1280x720:rate=25,noise=alls=40:allf=t"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:sample_rate=48000:duration={SECS}"))
        .args("-c:v libx264 -preset ultrafast -pix_fmt yuv420p -b:v 12M -maxrate 12M -bufsize 12M -g 50 -c:a aac".split(' '))
        .arg(&film)
        .status()
        .unwrap()
        .success();
    assert!(ok);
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
    app.core
        .as_ref()
        .unwrap()
        .settings()
        .set_bool(Key::TranscodingEnabled, true, 0)
        .unwrap();
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "web-1"})),
    )
    .await;
    let bearer = format!("Bearer {}", js(&b)["token"].as_str().unwrap());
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
    let (st, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        &h,
        Some(json!({"itemId": item, "maxBitrateKbps": 8000, "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": ["vtt"], "hdr": false, "dv": false}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let url = js(&b)["url"].as_str().unwrap().to_owned();
    assert!(url.contains("/transcode/main.m3u8?"), "{url}");

    // No token from here on: the address carries its own proof.
    let get = async |uri: String| -> Vec<u8> {
        let (st, b) = call(r, Method::GET, &uri, &[], None).await;
        assert_eq!(st, StatusCode::OK, "{uri}: {}", String::from_utf8_lossy(&b));
        b
    };
    let base = url.split("main.m3u8").next().unwrap().to_owned();
    let master = String::from_utf8(get(url.replace("main.m3u8", "master.m3u8")).await).unwrap();
    let levels: Vec<String> = master
        .lines()
        .filter(|l| l.starts_with("main.m3u8?"))
        .map(|l| format!("{base}{l}"))
        .collect();
    assert_eq!(levels.len(), 4, "8, 4, 2 and 1 Mbit/s: {master}");
    assert!(
        master.contains("RESOLUTION=1280x720") && master.contains("RESOLUTION=852x480"),
        "{master}"
    );

    let parts = async |level: &String| -> (String, Vec<String>) {
        let text = String::from_utf8(get(level.clone()).await).unwrap();
        let init = text
            .lines()
            .find_map(|l| l.strip_prefix("#EXT-X-MAP:URI=\"")?.strip_suffix('"'))
            .unwrap();
        (
            format!("{base}{init}"),
            text.lines()
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(|l| format!("{base}{l}"))
                .collect(),
        )
    };
    let (best, small) = (parts(&levels[0]).await, parts(&levels[3]).await);
    assert_eq!(
        best.1.len(),
        small.1.len(),
        "every quality is cut at the same places"
    );
    let one = |init: Vec<u8>, part: Vec<u8>| height(root, &init, &part);
    assert_eq!(
        one(get(best.0.clone()).await, get(best.1[0].clone()).await),
        720
    );
    // The playlist of another quality alone changes nothing: the next part still comes from the first one.
    let _ = parts(&levels[1]).await;
    assert_eq!(
        one(get(best.0.clone()).await, get(best.1[1].clone()).await),
        720
    );
    // Down in the running film, both parts asked for at once as players do, and up again.
    let (init, part) = tokio::join!(get(small.0.clone()), get(small.1[2].clone()));
    assert_eq!(one(init, part), 480);
    assert_eq!(
        one(get(small.0.clone()).await, get(small.1[3].clone()).await),
        480
    );
    assert_eq!(
        one(get(best.0.clone()).await, get(best.1[4].clone()).await),
        720
    );

    // An address that names no rate is the usual one, 8 Mbit/s: moving on to the same rate by its number goes on playing.
    let plain = parts(&url.replace("maxKbps=8000", "x=1")).await;
    assert_eq!(
        one(get(plain.0.clone()).await, get(plain.1[0].clone()).await),
        720
    );
    assert_eq!(
        one(get(best.0.clone()).await, get(best.1[1].clone()).await),
        720
    );

    let (st, _) = call(
        r,
        Method::GET,
        &url.replace("main.m3u8", "master.m3u8")
            .replace("sig=", "sig=x"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "the list needs the proof too");
}
