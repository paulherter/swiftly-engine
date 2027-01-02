//! The files of a film as levels of one list: the same film in another size is one, another language or a longer cut never is.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_core::settings::Key;
use engine_server::{Config, boot, default_scanner};
use serde_json::{Value, json};

use super::transcode::{call, have_ffmpeg, js};

const SECS: u32 = 120;

/// A film with a sound that changes all the time, like speech: `seed` is the language.
fn film(at: &Path, size: &str, rate: &str, language: &str, seed: u32, secs: u32) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2=duration={secs}:size={size}:rate=10"))
        .args(["-f", "lavfi", "-i"])
        // Syllables of their own length and loudness, about five in a second.
        .arg(format!(
            "aevalsrc='0.5*sin(1400*t)*abs(sin(({seed}+floor(t*5.3))*({seed}+floor(t*5.3))*12.9898))*abs(sin(16.65*t))':s=48000:d={secs}"
        ))
        .args("-c:v libx264 -preset ultrafast -pix_fmt yuv420p -g 20 -c:a aac -b:a 96k".split(' '))
        .args(["-b:v", rate, "-minrate", rate, "-maxrate", rate, "-bufsize", rate])
        .args(["-x264-params", "nal-hrd=cbr", "-metadata:s:a:0"])
        .arg(format!("language={language}"))
        .arg(at)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_same_film_in_another_size_is_a_level() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (title, small, language, seed, secs) in [
        ("Same", "720p", "eng", 1, SECS),
        ("Dubbed", "720p", "ger", 7, SECS),
        ("Longer", "Extended 720p", "eng", 1, SECS + 20),
    ] {
        let dir = root.join(format!("media/Movies/{title} (2020)"));
        film(
            &dir.join(format!("{title} (2020) - 1080p.mp4")),
            "1920x1080",
            "6M",
            "eng",
            1,
            SECS,
        );
        film(
            &dir.join(format!("{title} (2020) - {small}.mp4")),
            "1280x720",
            "1M",
            language,
            seed,
            secs,
        );
    }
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
    // Only what lies there: what would be converted has its own tests.
    app.core
        .as_ref()
        .unwrap()
        .settings()
        .set_bool(Key::TranscodingEnabled, false, 0)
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
    let items = js(&b)["items"].as_array().unwrap().clone();
    let id = |title: &str| {
        let i = items.iter().find(|i| i["title"] == title).unwrap();
        i["id"].as_str().unwrap().to_owned()
    };
    let plan = async |title: &str, line: u32| -> Value {
        let (st, b) = call(
            r,
            Method::POST,
            "/swiftly/v1/playback/plan",
            &h,
            Some(json!({"itemId": id(title), "maxBitrateKbps": line, "levels": true, "automatic": true, "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": ["vtt"], "hdr": false, "dv": false}})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        js(&b)
    };
    let kinds = |p: &Value| -> Vec<String> {
        p["levels"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| {
                format!(
                    "{} {}",
                    l["kind"].as_str().unwrap(),
                    l["name"].as_str().unwrap()
                )
            })
            .collect()
    };

    // The files are compared when somebody looks at the title. Until that is done the second one is a version.
    let t = Instant::now();
    while kinds(&plan("Same", 20_000).await) != ["original 1080p", "file 720p"] {
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "{:?}",
            kinds(&plan("Same", 20_000).await)
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for title in ["Dubbed", "Longer"] {
        for _ in 0..10 {
            // A slow line changes nothing about it.
            assert_eq!(
                kinds(&plan(title, 2_000).await),
                ["original 1080p"],
                "{title}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    // The list needs no token, begins with what the line carries, and its pieces are the other file as it is.
    let p = plan("Same", 3_000).await;
    assert_eq!(p["followLine"], true);
    let get = async |uri: String| -> Vec<u8> {
        let (st, b) = call(r, Method::GET, &uri, &[], None).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        b.to_vec()
    };
    let list = String::from_utf8(get(p["levelsUrl"].as_str().unwrap().to_owned()).await).unwrap();
    let urls: Vec<_> = list.lines().filter(|l| l.starts_with('/')).collect();
    assert_eq!(urls.len(), 2, "{list}");
    let small = p["levels"][1]["fileId"].as_str().unwrap();
    assert!(
        urls[0].contains(&format!("/levels/{small}/main.m3u8")),
        "{list}"
    );
    let media = String::from_utf8(get(urls[0].to_owned()).await).unwrap();
    let part = media.lines().find(|l| l.starts_with("hls1/")).unwrap();
    let bytes = get(format!(
        "{}{part}",
        urls[0].split("main.m3u8").next().unwrap()
    ))
    .await;
    assert!(bytes.len() > 100_000);

    // An app that does not ask gets what it always got.
    let (_, b) = call(r, Method::POST, "/swiftly/v1/playback/plan", &h, Some(json!({"itemId": id("Same"), "capabilities": {"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"]}}))).await;
    assert!(js(&b).get("levels").is_none());
    assert!(js(&b).get("followLine").is_none());
}
