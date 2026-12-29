//! M6 end to end: an MKV with AC-3 audio and a browser-like device profile gets a Transcode or
//! DirectStream plan, the HLS routes answer, and the first segment decodes (FF-18).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_server::{Config, boot, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

pub(crate) fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
        && Command::new("ffprobe").arg("-version").output().is_ok()
}

fn clip(path: &std::path::Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=14:size=320x240:rate=25",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=14",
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
            "ac3",
            "-b:a",
            "192k",
        ])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

pub(crate) async fn call(
    r: &Router,
    method: Method,
    uri: &str,
    h: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in h {
        b = b.header(*k, *v);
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

pub(crate) fn js(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or(Value::Null)
}

fn profile(transcode_audio: &str) -> Value {
    json!({
        "MaxStreamingBitrate": 120000000,
        "DirectPlayProfiles": [
            {"Container": "mp4,m4v", "Type": "Video", "VideoCodec": "h264", "AudioCodec": "aac,mp3"}
        ],
        "TranscodingProfiles": [
            {"Container": "mp4", "Type": "Video", "Protocol": "hls", "VideoCodec": "h264", "AudioCodec": transcode_audio}
        ]
    })
}

pub(crate) fn decodes(bytes: &[u8], dir: &std::path::Path, name: &str) -> String {
    let f = dir.join(name);
    std::fs::write(&f, bytes).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-xerror", "-i"])
        .arg(&f)
        .args(["-f", "null", "-"])
        .status()
        .unwrap()
        .success();
    assert!(ok, "{name} does not decode");
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(&f)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn mkv_with_ac3_is_converted_and_the_first_segment_decodes() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    clip(&root.join("media/Movies/Big Test (2020)/Big Test (2020).mkv"));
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
    let auth = r#"MediaBrowser Client="Test", Device="Mac", DeviceId="t1", Version="1""#;
    let (st, b) = call(
        r,
        Method::POST,
        "/Users/AuthenticateByName",
        &[("authorization", auth)],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let token = js(&b)["AccessToken"].as_str().unwrap().to_owned();
    let h = [("x-emby-token", token.as_str())];
    let (_, b) = call(
        r,
        Method::GET,
        "/Items?Recursive=true&IncludeItemTypes=Movie",
        &h,
        None,
    )
    .await;
    let id = js(&b)["Items"][0]["Id"].as_str().unwrap().to_owned();

    // No profile: Direct Play as before.
    let (_, b) = call(
        r,
        Method::POST,
        &format!("/Items/{id}/PlaybackInfo"),
        &h,
        Some(json!({})),
    )
    .await;
    assert_eq!(js(&b)["MediaSources"][0]["SupportsDirectPlay"], true);
    assert!(js(&b)["MediaSources"][0].get("TranscodingUrl").is_none());

    // Profile without AC-3: video copied, audio to AAC.
    let (st, b) = call(
        r,
        Method::POST,
        &format!("/Items/{id}/PlaybackInfo"),
        &h,
        Some(json!({"DeviceProfile": profile("aac")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let src = &js(&b)["MediaSources"][0];
    assert_eq!(src["SupportsDirectPlay"], false);
    assert_eq!(src["SupportsDirectStream"], false);
    assert_eq!(src["SupportsTranscoding"], true);
    let url = src["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with(&format!("/videos/{id}/master.m3u8?")),
        "{url}"
    );
    assert!(
        url.contains("VideoCodec=copy") && url.contains("AudioCodec=aac"),
        "{url}"
    );
    assert!(
        url.contains(&format!("api_key={token}")),
        "api_key as Jellyfin does: {url}"
    );

    // Without a token the segment route is closed.
    let (st, _) = call(
        r,
        Method::GET,
        &format!("/Videos/{id}/hls1/main/0.mp4?PlaySessionId=nope"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // master -> main -> init + segment 0 + last segment
    let (st, b) = call(r, Method::GET, &url, &[], None).await;
    assert_eq!(
        st,
        StatusCode::OK,
        "api_key in the URL is enough on /videos/"
    );
    let master = String::from_utf8(b).unwrap();
    let main_url = format!(
        "/videos/{id}/{}",
        master.lines().find(|l| l.starts_with("main.m3u8")).unwrap()
    );
    let (st, b) = call(r, Method::GET, &main_url, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let pl = String::from_utf8(b).unwrap();
    assert!(pl.contains("#EXT-X-MAP:URI=\"hls1/main/-1.mp4?"), "{pl}");
    assert!(pl.contains("#EXT-X-PLAYLIST-TYPE:VOD") && pl.contains("#EXT-X-ENDLIST"));
    let segs: Vec<&str> = pl
        .lines()
        .filter(|l| l.starts_with("hls1/main/") && !l.contains("-1.mp4"))
        .collect();
    assert_eq!(
        segs.len(),
        3,
        "14 s with a keyframe every 2 s: 6 + 6 + 2: {pl}"
    );
    let init_line = pl.lines().find(|l| l.starts_with("#EXT-X-MAP")).unwrap();
    let init_uri = init_line.split('"').nth(1).unwrap();
    let (st, init) = call(
        r,
        Method::GET,
        &format!("/videos/{id}/{init_uri}"),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, seg0) = call(
        r,
        Method::GET,
        &format!("/videos/{id}/{}", segs[0]),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, seg2) = call(
        r,
        Method::GET,
        &format!("/videos/{id}/{}", segs[2]),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut one = init.clone();
    one.extend(&seg0);
    assert_eq!(
        decodes(&one, root, "seg0.mp4"),
        "aac",
        "the AC-3 track left as AAC"
    );
    let mut last = init.clone();
    last.extend(&seg2);
    decodes(&last, root, "seg2.mp4");

    // Hostile values: ignored or refused, never reach ffmpeg.
    let bad = main_url.replace("PlaySessionId=", "PlaySessionId=a%2F..%2Fb&x=");
    let (st, _) = call(r, Method::GET, &bad, &[], None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let hostile =
        format!("{main_url}&VideoCodec=copy%3B-vf%20x&AudioCodec=aac%0Aevil&MaxHeight=%2Dvf");
    let (st, _) = call(r, Method::GET, &hostile, &[], None).await;
    assert!(
        st == StatusCode::OK || st == StatusCode::BAD_REQUEST,
        "{st}"
    );

    // Profile that takes AC-3: only the container changes.
    let (_, b) = call(
        r,
        Method::POST,
        &format!("/Items/{id}/PlaybackInfo"),
        &h,
        Some(json!({"DeviceProfile": profile("aac,ac3")})),
    )
    .await;
    let src = &js(&b)["MediaSources"][0];
    assert_eq!(src["SupportsDirectStream"], true);
    let url2 = src["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(url2.contains("AudioCodec=copy"), "{url2}");

    // Stop kills the session.
    let psid = url
        .split("PlaySessionId=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_owned();
    // Session dirs live at cache/transcodes/<user>/<id>; the old check looked at
    // cache/transcodes/<id>, which never exists, so it could not fail.
    let has_dir = |id: &str| {
        std::fs::read_dir(root.join("cache/transcodes"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|u| u.path().join(id).exists())
    };
    assert!(has_dir(&psid), "the session dir exists before the stop");
    let (st, _) = call(
        r,
        Method::DELETE,
        &format!("/Videos/ActiveEncodings?deviceId=t1&playSessionId={psid}"),
        &h,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!has_dir(&psid), "the session dir is gone");
}

/// Does a transcode session directory named `psid` exist anywhere under the cache?
fn session_dir_exists(root: &std::path::Path, psid: &str) -> bool {
    fn walk(d: &std::path::Path, psid: &str) -> bool {
        std::fs::read_dir(d).is_ok_and(|rd| {
            rd.flatten()
                .any(|e| e.path().is_dir() && (e.file_name() == psid || walk(&e.path(), psid)))
        })
    }
    walk(&root.join("cache"), psid)
}

/// The web player: v1 token only. Switching audio/version/subtitle ends the old encode over v1
/// and starts a new one; nobody else can end it; stopping the play session ends it too.
#[tokio::test(flavor = "multi_thread")]
async fn v1_ends_the_encode_of_a_play_session_for_a_switch() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    clip(&root.join("media/Movies/Big Test (2020)/Big Test (2020).mkv"));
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
    let login = |u: &'static str, p: &'static str, dev: &'static str| async move {
        let (st, b) = call(
            r,
            Method::POST,
            "/swiftly/v1/auth/login",
            &[],
            Some(json!({"username": u, "password": p, "deviceId": dev})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        js(&b)["token"].as_str().unwrap().to_owned()
    };
    let alice = login("alice", "correct horse", "web-1").await;
    // A second, non-admin user through the admin's Jellyfin token.
    let auth = r#"MediaBrowser Client="Test", Device="Mac", DeviceId="t1", Version="1""#;
    let (_, b) = call(
        r,
        Method::POST,
        "/Users/AuthenticateByName",
        &[("authorization", auth)],
        Some(json!({"Username": "alice", "Pw": "correct horse"})),
    )
    .await;
    let jf = js(&b)["AccessToken"].as_str().unwrap().to_owned();
    let (st, _) = call(
        r,
        Method::POST,
        "/Users/New",
        &[("x-emby-token", jf.as_str())],
        Some(json!({"Name": "eve", "Password": "pw-123456"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let eve = login("eve", "pw-123456", "web-2").await;

    let (pb, eb) = (format!("Bearer {alice}"), format!("Bearer {eve}"));
    let (ph, eh) = (
        [("authorization", pb.as_str())],
        [("authorization", eb.as_str())],
    );
    let (_, b) = call(
        r,
        Method::GET,
        "/Items?Recursive=true&IncludeItemTypes=Movie",
        &[("x-emby-token", jf.as_str())],
        None,
    )
    .await;
    let id = js(&b)["Items"][0]["Id"].as_str().unwrap().to_owned();
    let (_, b) = call(
        r,
        Method::GET,
        &format!("/swiftly/v1/items/{id}"),
        &ph,
        None,
    )
    .await;
    let file = js(&b)["files"][0]["id"].as_str().unwrap().to_owned();

    let prepare = || async {
        let (st, b) = call(
            r,
            Method::POST,
            "/swiftly/v1/playback/prepare",
            &ph,
            Some(json!({"itemId": id, "fileId": file})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&b));
        js(&b)["playSessionId"].as_str().unwrap().to_owned()
    };
    let hls = |psid: &str, audio: Option<u32>| {
        let a = audio
            .map(|i| format!("&AudioStreamIndex={i}"))
            .unwrap_or_default();
        format!(
            "/videos/{id}/master.m3u8?MediaSourceId={file}&PlaySessionId={psid}&api_key={alice}{a}"
        )
    };

    let first = prepare().await;
    let (st, _) = call(r, Method::GET, &hls(&first, None), &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(session_dir_exists(root, &first), "the first encode runs");

    // Another user cannot end it, and the answer does not tell whether it exists.
    let stop = |psid: &str| format!("/swiftly/v1/playback/{psid}/encoding");
    let (st, _) = call(r, Method::DELETE, &stop(&first), &eh, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(
        session_dir_exists(root, &first),
        "eve cannot stop alice's encode"
    );
    let (st, _) = call(r, Method::DELETE, &stop(&first), &[], None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // The switch: old encode ends over v1 with the web token, the new one starts without 429.
    let (st, _) = call(r, Method::DELETE, &stop(&first), &ph, None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!session_dir_exists(root, &first), "the old encode is gone");
    let second = prepare().await;
    let (st, _) = call(r, Method::GET, &hls(&second, Some(1)), &[], None).await;
    assert_eq!(st, StatusCode::OK, "the new encode starts");
    assert!(session_dir_exists(root, &second));

    // Stopping the play session ends its encode as well (Jellyfin: ReportPlaybackStopped).
    let (st, _) = call(
        r,
        Method::POST,
        &format!("/swiftly/v1/playback/{second}/stop"),
        &ph,
        Some(json!({"positionMs": 1000})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(!session_dir_exists(root, &second), "stop ends the encode");
}

/// 100 players ask for a segment that is never produced (ffmpeg is a stand-in that only
/// sleeps). At most 8 wait, the rest are told to retry, and the small blocking pool (4
/// threads) stays free for other requests.
#[test]
fn waiting_for_segments_never_holds_the_blocking_pool() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        clip(&root.join("media/Movies/Big Test (2020)/Big Test (2020).mkv"));
        let fake = root.join("fake-ffmpeg.sh");
        std::fs::write(
            &fake,
            "#!/bin/sh\ncase \"$*\" in *-version*) echo 'ffmpeg version fake'; exit 0;; *framecrc*) echo '#tb 0: 1/1000'; echo '0, 1, 2, 3, 4, 5'; exit 0;; *segment_start_number*) exec sleep 300;; esac\nexit 1\n",
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cfg = Config {
            config_dir: root.join("config"),
            cache_dir: root.join("cache"),
            media_dir: root.join("media"),
            ffprobe: "ffprobe".into(),
            ffmpeg: fake.clone(),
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
        let r = app.router.clone();
        let auth = r#"MediaBrowser Client="Test", Device="Mac", DeviceId="t1", Version="1""#;
        let (_, b) = call(
            &r,
            Method::POST,
            "/Users/AuthenticateByName",
            &[("authorization", auth)],
            Some(json!({"Username": "alice", "Pw": "correct horse"})),
        )
        .await;
        let token = js(&b)["AccessToken"].as_str().unwrap().to_owned();
        let h = [("x-emby-token", token.as_str())];
        let (_, b) = call(&r, Method::GET, "/Items?Recursive=true&IncludeItemTypes=Movie", &h, None).await;
        let id = js(&b)["Items"][0]["Id"].as_str().unwrap().to_owned();
        let (_, b) = call(
            &r,
            Method::POST,
            &format!("/Items/{id}/PlaybackInfo"),
            &h,
            Some(json!({"DeviceProfile": profile("aac")})),
        )
        .await;
        let url = js(&b)["MediaSources"][0]["TranscodingUrl"].as_str().unwrap().to_owned();
        let (st, _) = call(&r, Method::GET, &url, &[], None).await;
        assert_eq!(st, StatusCode::OK);
        let suffix = &url[url.find('?').unwrap()..];
        let seg = format!("/videos/{id}/hls1/main/0.mp4{suffix}");

        let mut set = tokio::task::JoinSet::new();
        for _ in 0..100 {
            let (r, seg) = (r.clone(), seg.clone());
            set.spawn(async move { call(&r, Method::GET, &seg, &[], None).await.0 });
        }
        let mut refused = 0;
        while refused < 92 {
            let st = tokio::time::timeout(Duration::from_secs(5), set.join_next())
                .await
                .expect("92 requests are refused at once")
                .unwrap()
                .unwrap();
            assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
            refused += 1;
        }
        // 8 still wait; other requests, blocking ones included, answer fast.
        let t = Instant::now();
        let (st, _) = call(&r, Method::GET, "/health", &[], None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call(&r, Method::GET, "/Items?Recursive=true", &h, None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
        assert_eq!(set.len(), 8);
        set.abort_all();
        let (st, _) = call(&r, Method::DELETE, &format!("/Videos/ActiveEncodings?deviceId=t1&playSessionId={}", suffix.split("PlaySessionId=").nth(1).unwrap().split('&').next().unwrap()), &h, None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
    });
}
