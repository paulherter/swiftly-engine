//! OPT-1 end to end: a real server on a temp dir with a 6 s lavfi film. The admin presses "run
//! now" (the test runs at any hour), the optimize job makes the ladder with the real ffmpeg, the
//! catalog lists it, a slow-line plan hands out the master playlist, the master and a segment play
//! through the API, a wrong signature is refused, and deleting the version removes it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_db::{DbOptions, Store};
use engine_domain::{JobKind, JobRepo};
use engine_server::{Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

async fn call(
    r: &Router,
    m: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder().method(m).uri(uri);
    if let Some(t) = token {
        b = match t.strip_prefix("jf:") {
            Some(jf) => b.header("x-emby-token", jf),
            None => b.header("authorization", format!("Bearer {t}")),
        };
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = r.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    (
        st,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

fn js(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_job_makes_a_ladder_and_the_plan_serves_it_to_a_slow_line() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let film = root.join("media/Movies/Opt Test (2021)/Opt Test (2021).mkv");
    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=6:size=1280x720:rate=25",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "ac3",
        ])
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
    let app = boot_with_key(&cfg, default_scanner(), None);
    super::arr1::advanced_on(&app);
    let t = Instant::now();
    while !app
        .initial_scan_done
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        assert!(t.elapsed() < Duration::from_secs(60), "scan");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let r = &app.router;
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(json!({"username": "alice", "password": "correct horse", "deviceId": "d1"})),
    )
    .await;
    let token = js(&b)["token"].as_str().unwrap().to_owned();
    let tk = Some(token.as_str());

    // Defaults (beta): off, 10 % cap, nothing made yet.
    let (st, b) = call(r, Method::GET, "/swiftly/v1/admin/optimized", tk, None).await;
    assert_eq!(st, StatusCode::OK);
    let v = js(&b);
    assert_eq!(
        (v["enabled"].clone(), v["capPercent"].clone()),
        (json!(false), json!(10))
    );
    assert_eq!(v["versions"].as_array().unwrap().len(), 0);
    // The admin switches it on, and "convert video" is on too (the copies need both).
    let (st, _) = call(
        r,
        Method::PATCH,
        "/swiftly/v1/admin/optimized",
        tk,
        Some(json!({"enabled": true})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    app.core
        .as_ref()
        .unwrap()
        .settings()
        .set_bool(engine_core::settings::Key::TranscodingEnabled, true, 0)
        .unwrap();

    // The film goes on the watchlist (a favourite movie).
    let (_, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/items?recursive=true&kind=movie&limit=50",
        tk,
        None,
    )
    .await;
    let item = js(&b)["items"][0]["id"].as_str().unwrap().to_owned();
    let (st, _) = call(
        r,
        Method::PATCH,
        &format!("/swiftly/v1/user-data/{item}"),
        tk,
        Some(json!({"isFavorite": true})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // A non-admin or unknown value is refused; a good change applies live.
    let (st, _) = call(
        r,
        Method::PATCH,
        "/swiftly/v1/admin/optimized",
        tk,
        Some(json!({"capPercent": 0})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, b) = call(
        r,
        Method::PATCH,
        "/swiftly/v1/admin/optimized",
        tk,
        Some(json!({"capPercent": 20})),
    )
    .await;
    assert_eq!(
        (st, js(&b)["capPercent"].clone()),
        (StatusCode::OK, json!(20))
    );
    let (_, _) = call(
        r,
        Method::PATCH,
        "/swiftly/v1/admin/optimized",
        tk,
        Some(json!({"capPercent": 10})),
    )
    .await;

    // Nobody is chosen: nothing is prepared, not even for a person whose line was seen to be slow.
    let core = app.core.as_ref().unwrap();
    let store = Store::open(&cfg.config_dir.join("engine.db"), DbOptions::default()).unwrap();
    let alice = js(&call(r, Method::GET, "/swiftly/v1/admin/users", tk, None)
        .await
        .1)["users"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    core.bandwidth_record(alice.parse().unwrap(), 4_000_000, 16_000_000);
    assert!(core.seen_slow(alice.parse().unwrap()));
    let opt = engine_server::optimize::Optimizer::new(core.clone(), store.clone(), &cfg);
    opt.enqueue_pass();
    let job = JobRepo::claim(&store, JobKind::Optimize, i64::MAX / 2, 1).unwrap();
    assert!(job.is_none(), "nobody chosen, but a copy was queued");
    let (st, _) = call(
        r,
        Method::PATCH,
        "/swiftly/v1/admin/optimized",
        tk,
        Some(json!({"slowUsers": [alice]})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Run now: the worker takes the file outside the night window.
    let (st, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/admin/optimized/run-now",
        tk,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(js(&b)["runNowUntil"].as_i64().is_some());
    let t = Instant::now();
    let version = loop {
        let (_, b) = call(r, Method::GET, "/swiftly/v1/admin/optimized", tk, None).await;
        let v = js(&b);
        if let Some(x) = v["versions"].as_array().and_then(|a| a.first()).cloned() {
            break x;
        }
        assert!(
            t.elapsed() < Duration::from_secs(150),
            "no optimized version after 150 s"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(version["state"], "ready");
    assert_eq!(version["levels"], json!([720]));
    assert!(version["bytes"].as_u64().unwrap() > 10_000);
    let file_id = version["fileId"].as_str().unwrap().to_owned();
    assert!(
        root.join("cache/optimized")
            .join(&file_id)
            .join("master.m3u8")
            .is_file()
    );

    // A fast line keeps the original file; a slow line gets the master playlist.
    let caps = json!({"containers": ["mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": [], "maxHeight": 1080, "mse": true});
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        tk,
        Some(json!({"itemId": item, "capabilities": caps})),
    )
    .await;
    let fast = js(&b);
    assert!(
        fast["url"].as_str().unwrap().contains("/file?sig="),
        "{fast}"
    );
    assert!(fast.get("optimized").is_none());
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        tk,
        Some(json!({"itemId": item, "capabilities": caps, "maxBitrateKbps": 3000})),
    )
    .await;
    let slow = js(&b);
    assert_eq!(slow["optimized"], true, "{slow}");
    let url = slow["url"].as_str().unwrap().to_owned();
    assert!(url.contains("/optimized/master.m3u8?sig="), "{url}");

    // The master and everything under it plays with the signature only (no token).
    let rel = url.trim_start_matches("/swiftly/v1").to_owned();
    let (st, b) = call(r, Method::GET, &format!("/swiftly/v1{rel}"), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let master = String::from_utf8(b).unwrap();
    let variant = master
        .lines()
        .find(|l| {
            l.ends_with(&format!(
                "index.m3u8?sig={}",
                url.rsplit("sig=").next().unwrap()
            ))
        })
        .expect("variant line")
        .to_owned();
    let base = url.split("/optimized/").next().unwrap();
    let (st, b) = call(
        r,
        Method::GET,
        &format!("{base}/optimized/{variant}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let media = String::from_utf8(b).unwrap();
    let seg = media
        .lines()
        .find(|l| l.contains(".m4s?sig="))
        .expect("segment line")
        .to_owned();
    let (st, b) = call(
        r,
        Method::GET,
        &format!("{base}/optimized/720p/{seg}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(b.len() > 1000);
    // A bad signature and a path that is not part of the ladder are refused.
    let (st, _) = call(
        r,
        Method::GET,
        &format!("{base}/optimized/master.m3u8?sig=AAAA"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(
        r,
        Method::GET,
        &format!(
            "{base}/optimized/..%2Fmaster.m3u8?sig={}",
            url.rsplit("sig=").next().unwrap()
        ),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // OPT-2: under 30 Mbit the plan lists the versions and hands out one ladder master that holds
    // the pre-made level and the original (copy remux), while `url` stays the plain file.
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        tk,
        Some(json!({"itemId": item, "capabilities": caps, "maxBitrateKbps": 20000})),
    )
    .await;
    let abr = js(&b);
    assert!(abr["url"].as_str().unwrap().contains("/file?sig="), "{abr}");
    let ids: Vec<&str> = abr["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["original", "720p"], "{abr}");
    assert_eq!(abr["versions"][1]["bitrateKbps"], 2128, "{abr}");
    let ladder = abr["ladderUrl"].as_str().unwrap().to_owned();
    let (st, b) = call(r, Method::GET, &ladder, None, None).await;
    assert_eq!(st, StatusCode::OK);
    let text = String::from_utf8(b).unwrap();
    assert!(text.contains("720p/index.m3u8?sig="), "{text}");
    let orig = text
        .lines()
        .find(|l| l.contains("/original/main.m3u8?sig="))
        .unwrap_or_else(|| panic!("no signed original level: {text}"))
        .to_owned();
    assert!(!text.contains("/Videos/"), "{text}");
    // Bearer-only and cookie-less: the original level is reached with the signature alone.
    let (st, b) = call(r, Method::GET, &orig, None, None).await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let pl = String::from_utf8(b).unwrap();
    assert!(pl.contains("hls1/main/0.mp4?sig="), "{pl}");
    let sig = orig.split("sig=").nth(1).unwrap();
    let base = orig.split("main.m3u8").next().unwrap();
    let (st, b) = call(
        r,
        Method::GET,
        &format!("{base}hls1/main/-1.mp4?sig={sig}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!b.is_empty());
    let (st, _) = call(
        r,
        Method::GET,
        &format!("{base}hls1/main/0.mp4?sig=bad"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = call(
        r,
        Method::GET,
        &format!("{base}hls1/main/x.mp4?sig={sig}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(text.matches("#EXT-X-STREAM-INF").count(), 2, "{text}");
    // A fast line gets no ladder.
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        tk,
        Some(json!({"itemId": item, "capabilities": caps, "maxBitrateKbps": 80000})),
    )
    .await;
    assert!(js(&b).get("ladderUrl").is_none());

    // The bandwidth test: exact size, bounded, and the speed it measured is kept.
    let (st, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/playback/bandwidth?size=1000000",
        tk,
        None,
    )
    .await;
    assert_eq!((st, b.len()), (StatusCode::OK, 1_000_000));
    let (st, _) = call(
        r,
        Method::GET,
        "/swiftly/v1/playback/bandwidth?size=100000001",
        tk,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        r,
        Method::GET,
        "/swiftly/v1/playback/bandwidth?size=0",
        tk,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (_, b) = call(
        r,
        Method::GET,
        "/swiftly/v1/playback/bandwidth/last",
        tk,
        None,
    )
    .await;
    assert!(js(&b)["kbps"].as_u64().unwrap() > 0);
    // Jellyfin's route: default size 102400, same bounds.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header("content-type", "application/json")
        .header(
            "authorization",
            r#"MediaBrowser Client="Test", Device="Mac", DeviceId="t1", Version="1""#,
        )
        .body(Body::from(
            json!({"Username": "alice", "Pw": "correct horse"}).to_string(),
        ))
        .unwrap();
    let res = r.clone().oneshot(req).await.unwrap();
    let st = res.status();
    let b = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let jf = format!("jf:{}", js(&b)["AccessToken"].as_str().unwrap());
    let (st, b) = call(r, Method::GET, "/Playback/BitrateTest", Some(&jf), None).await;
    assert_eq!((st, b.len()), (StatusCode::OK, 102_400));
    let (st, _) = call(
        r,
        Method::GET,
        "/Playback/BitrateTest?size=0",
        Some(&jf),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Jellyfin PlaybackInfo with a low MaxStreamingBitrate: the pre-made version is a direct
    // stream, not a live transcode.
    let profile = json!({
        "MaxStreamingBitrate": 100000,
        "DirectPlayProfiles": [{"Container": "mp4,m4v", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac"}],
        "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls", "VideoCodec": "h264", "AudioCodec": "aac"}]
    });
    let (st, b) = call(
        r,
        Method::POST,
        &format!("/Items/{item}/PlaybackInfo"),
        Some(&jf),
        Some(json!({"DeviceProfile": profile})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
    let src = js(&b)["MediaSources"][0].clone();
    let direct = src["DirectStreamUrl"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(direct.contains("/optimized/master.m3u8?sig="), "{src}");
    assert_eq!(src["SupportsDirectStream"], true);
    assert_eq!(src["SupportsDirectPlay"], false);
    let (st, _) = call(r, Method::GET, &direct, None, None).await;
    assert_eq!(st, StatusCode::OK);

    // Delete: row and files go, the plan falls back to the original.
    let (st, _) = call(
        r,
        Method::DELETE,
        &format!("/swiftly/v1/admin/optimized/{file_id}"),
        tk,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!root.join("cache/optimized").join(&file_id).exists());
    let (_, b) = call(
        r,
        Method::POST,
        "/swiftly/v1/playback/plan",
        tk,
        Some(json!({"itemId": item, "capabilities": caps, "maxBitrateKbps": 3000})),
    )
    .await;
    assert!(js(&b).get("optimized").is_none());
}
