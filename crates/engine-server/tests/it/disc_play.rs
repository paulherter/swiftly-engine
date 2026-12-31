//! A DVD folder made by real ffmpeg (two MPEG-2 program-stream VOBs cut at a sector, as a disc
//! splits its title) is scanned as one movie and streams end to end: one source, the summed
//! duration, a start at 0, a seek straight into the second VOB, and the whole run decodes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot, default_scanner};
use serde_json::json;

use crate::transcode::{call, decodes, have_ffmpeg, js};

const SECONDS: u32 = 14;

/// One MPEG-2 + AC-3 program stream (`-f vob`: 2048-byte packs), cut in two at a pack border.
fn make_title_set(ts: &std::path::Path) {
    std::fs::create_dir_all(ts).unwrap();
    let whole = ts.join("whole.vob");
    let ok = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=duration={SECONDS}:size=352x288:rate=25"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "sine=frequency=440:sample_rate=48000:duration={SECONDS}"
        ))
        .args(["-c:v", "mpeg2video", "-b:v", "1500k", "-g", "12"])
        .args(["-c:a", "ac3", "-b:a", "192k", "-f", "vob"])
        .arg(&whole)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg could not make the VOB");
    let bytes = std::fs::read(&whole).unwrap();
    std::fs::remove_file(&whole).unwrap();
    let cut = bytes.len() / 2 / 2048 * 2048;
    std::fs::write(ts.join("VTS_01_1.VOB"), &bytes[..cut]).unwrap();
    std::fs::write(ts.join("VTS_01_2.VOB"), &bytes[cut..]).unwrap();
}

fn duration_of(f: &std::path::Path) -> f64 {
    probe(f, "format=duration")
}

fn probe(f: &std::path::Path, entry: &str) -> f64 {
    let o = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", entry, "-of", "csv=p=0"])
        .arg(f)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dvd_folder_streams_from_the_start_and_from_inside_the_second_vob() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg/ffprobe not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    make_title_set(&root.join("media/Movies/Disc Test (2021)/VIDEO_TS"));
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
    app.core
        .as_ref()
        .unwrap()
        .settings()
        .set_bool(engine_core::settings::Key::TranscodingEnabled, true, 1)
        .unwrap();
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
    let items = js(&b)["Items"].as_array().unwrap().clone();
    assert_eq!(items.len(), 1, "the folder is one movie: {items:?}");
    let id = items[0]["Id"].as_str().unwrap().to_owned();

    // One source with both VOBs' length, always converted.
    let (_, b) = call(
        r,
        Method::POST,
        &format!("/Items/{id}/PlaybackInfo"),
        &h,
        Some(json!({"DeviceProfile": {"Name": "t",
            "DirectPlayProfiles": [{"Container": "mpeg", "Type": "Video"}],
            "TranscodingProfiles": [{"Container": "mp4", "Type": "Video", "Protocol": "hls",
                "VideoCodec": "h264", "AudioCodec": "aac"}]}})),
    )
    .await;
    let v = js(&b);
    let sources = v["MediaSources"].as_array().unwrap();
    assert_eq!(sources.len(), 1, "{v}");
    let secs = sources[0]["RunTimeTicks"]
        .as_f64()
        .unwrap_or_else(|| panic!("no runtime: {v}"))
        / 1e7;
    assert!(
        (secs - f64::from(SECONDS)).abs() < 1.5,
        "the sum of both VOBs, got {secs} s"
    );
    assert_eq!(sources[0]["SupportsDirectPlay"], false);
    let url = sources[0]["TranscodingUrl"].as_str().unwrap().to_owned();
    assert!(url.contains("VideoCodec=h264"), "{url}");

    let (st, b) = call(r, Method::GET, &url, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let master = String::from_utf8(b).unwrap();
    let main_url = format!(
        "/videos/{id}/{}",
        master.lines().find(|l| l.starts_with("main.m3u8")).unwrap()
    );
    let (st, b) = call(r, Method::GET, &main_url, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    let pl = String::from_utf8(b).unwrap();
    let segs: Vec<&str> = pl
        .lines()
        .filter(|l| l.starts_with("hls1/main/") && !l.contains("-1.mp4"))
        .collect();
    assert_eq!(segs.len(), 7, "14 s in 2 s segments: {pl}");
    let init_uri = pl
        .lines()
        .find(|l| l.starts_with("#EXT-X-MAP"))
        .unwrap()
        .split('"')
        .nth(1)
        .unwrap()
        .to_owned();
    let get = |u: String| async move { call(r, Method::GET, &u, &[], None).await };
    let (st, init) = get(format!("/videos/{id}/{init_uri}")).await;
    assert_eq!(st, StatusCode::OK);

    // Start: segment 0. Seek: the LAST segment first (a fresh job started inside the second VOB),
    // then the ones between (6..8 s crosses the VOB border at about 7 s).
    let mut all = init.clone();
    let mut parts = Vec::new();
    for n in [0usize, 6, 3, 1, 2, 4, 5] {
        let (st, seg) = get(format!("/videos/{id}/{}", segs[n])).await;
        assert_eq!(st, StatusCode::OK, "segment {n}");
        assert!(!seg.is_empty(), "segment {n} is empty");
        let mut one = init.clone();
        one.extend(&seg);
        assert_eq!(decodes(&one, root, &format!("seg{n}.mp4")), "aac");
        // The job really started at the segment (the last one lies inside the second VOB).
        let start = probe(&root.join(format!("seg{n}.mp4")), "format=start_time");
        let want = 2.0 * n as f64;
        assert!(
            (start - want).abs() < 1.0,
            "segment {n} starts at {start} s, wanted about {want} s"
        );
        parts.push((n, seg));
    }
    parts.sort_by_key(|p| p.0);
    for (_, seg) in parts {
        all.extend(seg);
    }
    let whole = root.join("all.mp4");
    std::fs::write(&whole, &all).unwrap();
    let d = duration_of(&whole);
    assert!(
        (d - f64::from(SECONDS)).abs() < 1.5,
        "the segments of both VOBs together run {d} s"
    );
}
