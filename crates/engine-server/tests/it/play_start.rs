//! The start of a film as the browser goes it: plan, master, main, init part, first part.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot, default_scanner};
use serde_json::{Value, json};

use crate::transcode::{call, have_ffmpeg};

fn js(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

fn clip(path: &Path, secs: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={secs}:size=320x240:rate=25"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=440:sample_rate=48000:duration={secs}"
        ))
        .args(["-map", "0", "-map", "1", "-map", "1"])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
        .args(["yuv420p", "-g", "50", "-c:a", "aac"])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

fn entries(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.flatten().count())
}

/// A film that plays as it is was read from end to end beside its own start, for a list of keyframes
/// that only a stream in parts needs. And a stream that goes on has its first part without a detour.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_plays_as_it_is_is_not_scanned_and_a_stream_goes_on_at_its_place() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    clip(
        &root.join("media/Movies/Big Test (2020)/Big Test (2020).mp4"),
        600,
    );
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
    let (st, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "web"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token = js(&b)["token"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {token}");
    let h = [("authorization", bearer.as_str())];
    let (_, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/items?kind=movie&recursive=true",
        &h,
        None,
    )
    .await;
    let id = js(&b)["items"][0]["id"].as_str().unwrap().to_owned();

    // The background work may have made the list already: it goes, and is not made a second time there.
    let list = root.join("cache/keyframes");
    let t = Instant::now();
    while entries(&list) == 0 && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::fs::remove_dir_all(&list);

    let (id, h) = (&id, &h);
    let plan = |body: Value| async move {
        let mut b = json!({"itemId": id, "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": ["vtt"]}});
        for (k, v) in body.as_object().unwrap() {
            b[k] = v.clone();
        }
        let (st, b) = call(r, Method::POST, "/swiftly/v1/playback/plan", h, Some(b)).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        js(&b)
    };
    let p = plan(json!({})).await;
    assert_eq!(p["method"], "direct_play", "{p}");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(
        entries(&list),
        0,
        "a file that plays as it is needs no list"
    );

    // Another sound track comes as a stream in parts: now it is made ahead.
    let audio = p["streams"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|s| s["kind"] == "audio")
        .unwrap()["index"]
        .clone();
    let at = 400_000;
    let p = plan(json!({"audioIndex": audio, "startMs": at})).await;
    let t = Instant::now();
    while entries(&list) == 0 {
        assert!(t.elapsed() < Duration::from_secs(20), "the list is made");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let url = format!(
        "/videos/{id}/master.m3u8?MediaSourceId={}&PlaySessionId={}&AudioStreamIndex={audio}&VideoCodec=copy&AudioCodec=copy&StartMs={at}&api_key={token}",
        p["fileId"].as_str().unwrap(),
        p["playSessionId"].as_str().unwrap(),
    );
    let get = |u: String| async move {
        let (st, b) = call(r, Method::GET, &u, h, None).await;
        assert_eq!(st, StatusCode::OK, "{u}");
        b
    };
    let t = Instant::now();
    let master = String::from_utf8(get(url).await).unwrap();
    let main = master.lines().find(|l| l.starts_with("main.m3u8")).unwrap();
    assert!(main.contains("StartMs=400000"), "{main}");
    let list = String::from_utf8(get(format!("/videos/{id}/{main}")).await).unwrap();
    // The part that holds the place, by the lengths in the list.
    let (mut from, mut len, mut part) = (0.0, 0.0, "");
    for l in list.lines() {
        if let Some(d) = l.strip_prefix("#EXTINF:") {
            len = d.trim_end_matches(',').parse::<f64>().unwrap();
        } else if l.starts_with("hls1/") {
            part = l;
            if from + len > 400.0 {
                break;
            }
            from += len;
        }
    }
    assert!(from <= 400.0 && from + len > 400.0);
    let init = part.replacen(part.split('?').next().unwrap(), "hls1/main/-1.mp4", 1);
    let mut bytes = get(format!("/videos/{id}/{init}")).await;
    bytes.extend(get(format!("/videos/{id}/{part}")).await);
    eprintln!("open to first part: {:?}", t.elapsed());
    let f = root.join("first.mp4");
    std::fs::write(&f, bytes).unwrap();
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
        .args(["packet=pts_time", "-of", "csv=p=0"])
        .arg(&f)
        .output()
        .unwrap();
    let first: f64 = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap()
        .trim_end_matches(',')
        .parse()
        .unwrap();
    assert!((first - from).abs() < 0.05, "{first} for {from}");
}
