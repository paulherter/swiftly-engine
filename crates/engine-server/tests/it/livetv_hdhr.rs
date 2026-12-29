//! LIVE-7: an HDHomeRun tuner on a real server. A fake device answers `discover.json`,
//! `lineup.json` and the streams (one channel answers 503 like a device with every tuner in
//! use). The admin adds it with its address, no playlist; the channels come through the line-up;
//! both the Swiftly and the Jellyfin routes play one and say "Alle Tuner belegt" for the busy one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::livetv::{call, login, raw, wait_for};

const TS: &[u8] = b"\x47hdhomerun-stream-bytes\x47";

/// A fake HDHomeRun: path -> (status, content type, body).
async fn device(l: tokio::net::TcpListener, port: u16) {
    let discover = json!({
        "FriendlyName": "HDHomeRun TEST", "ModelNumber": "HDHR5-4US", "DeviceID": "1234ABCD",
        "BaseURL": format!("http://127.0.0.1:{port}"),
        "LineupURL": format!("http://127.0.0.1:{port}/lineup.json"), "TunerCount": 2,
    })
    .to_string();
    let lineup = json!([
        {"GuideNumber": "2.1", "GuideName": "Eins", "HD": 1, "URL": format!("http://127.0.0.1:{port}/auto/v2.1")},
        {"GuideNumber": "3.1", "GuideName": "Zwei", "HD": 1, "URL": format!("http://127.0.0.1:{port}/auto/v3.1")},
        {"GuideNumber": "9.1", "GuideName": "Bezahl", "DRM": 1, "URL": format!("http://127.0.0.1:{port}/auto/v9.1")},
    ])
    .to_string();
    loop {
        let Ok((mut s, _)) = l.accept().await else {
            return;
        };
        let (discover, lineup) = (discover.clone(), lineup.clone());
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let (status, ctype, body): (&str, &str, Vec<u8>) = match path.as_str() {
                "/discover.json" => ("200 OK", "application/json", discover.into_bytes()),
                "/lineup.json" => ("200 OK", "application/json", lineup.into_bytes()),
                "/auto/v2.1" => ("200 OK", "video/mpeg", TS.to_vec()),
                "/auto/v3.1" => (
                    "503 Service Unavailable",
                    "text/plain",
                    b"all tuners in use".to_vec(),
                ),
                _ => ("404 Not Found", "text/plain", b"no".to_vec()),
            };
            let extra = if status.starts_with("503") {
                "X-HDHomeRun-Error: 805 - All tuners in use\r\n"
            } else {
                ""
            };
            let h = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(h.as_bytes()).await;
            let _ = s.write_all(&body).await;
            let _ = s.shutdown().await;
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_hdhomerun_tuner_plays_and_says_when_all_tuners_are_busy() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(device(l, port));

    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        media_dir: r.join("media"),
        ffprobe: "ffprobe".into(),
        ffmpeg: "ffmpeg".into(),
        admin_user: Some("alice".into()),
        admin_password: Some("correct horse".into()),
        ..Config::default()
    };
    let app = boot_with_key(&cfg, default_scanner(), None);
    let rt = &app.router;
    let (jf, v1) = login(rt).await;
    let v1get = |p: &str| format!("/swiftly/v1{p}");

    // Ask for the device by its address (the broadcast needs a real network).
    let (st, found) = call(
        rt,
        Method::GET,
        &v1get(&format!(
            "/admin/livetv/hdhomerun/discover?address=127.0.0.1:{port}"
        )),
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{found}");
    let d = &found["devices"][0];
    assert_eq!(
        (d["name"].clone(), d["tunerCount"].clone(), d["id"].clone()),
        (json!("HDHomeRun TEST"), json!(2), json!("1234ABCD"))
    );
    let source = d["source"].as_str().unwrap().to_owned();
    assert_eq!(source, format!("hdhomerun:127.0.0.1:{port}"));
    // Nonsense and metadata addresses are refused.
    for bad in ["169.254.169.254", "a/b"] {
        let (st, _) = call(
            rt,
            Method::GET,
            &v1get(&format!("/admin/livetv/hdhomerun/discover?address={bad}")),
            Some(&v1),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Add it like any tuner; no playlist anywhere.
    let (st, t) = call(
        rt,
        Method::POST,
        &v1get("/admin/livetv/tuners"),
        Some(&v1),
        Some(json!({"name": "Wohnzimmer", "source": source})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    wait_for(rt, &v1get("/admin/livetv"), &v1, |v| {
        v["tuners"][0]["channels"] == 2
    })
    .await;

    // The line-up has the two free channels (the DRM one is left out), with the device's numbers.
    let (_, page) = call(rt, Method::GET, &v1get("/livetv/channels"), Some(&v1), None).await;
    let names: Vec<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Eins", "Zwei"]);
    assert_eq!(page["items"][0]["number"], "2.1");
    let eins = page["items"][0]["id"].as_str().unwrap().to_owned();
    let zwei = page["items"][1]["id"].as_str().unwrap().to_owned();

    // Swiftly v1: channel 1 plays, channel 2 says all tuners are busy (503, not a hang).
    let (_, plan) = call(
        rt,
        Method::POST,
        &v1get("/livetv/plan"),
        Some(&v1),
        Some(json!({"channelId": eins})),
    )
    .await;
    let (st, bytes) = raw(rt, Method::GET, plan["url"].as_str().unwrap(), None, None).await;
    assert_eq!((st, bytes.as_slice()), (StatusCode::OK, TS));
    let (_, plan) = call(
        rt,
        Method::POST,
        &v1get("/livetv/plan"),
        Some(&v1),
        Some(json!({"channelId": zwei})),
    )
    .await;
    let (st, bytes) = raw(rt, Method::GET, plan["url"].as_str().unwrap(), None, None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    let e: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        (e["code"].as_str(), e["message"].as_str()),
        (Some("tuner_busy"), Some("Alle Tuner belegt"))
    );

    // Jellyfin: the same two channels; the busy one answers 503 with the text.
    let (_, info) = call(rt, Method::GET, "/LiveTv/Info", Some(&jf), None).await;
    assert_eq!(info["Services"][0]["Tuners"][0]["Type"], "hdhomerun");
    let (_, chans) = call(rt, Method::GET, "/LiveTv/Channels", Some(&jf), None).await;
    assert_eq!(chans["Items"].as_array().unwrap().len(), 2);
    let body = json!({"DeviceProfile": {}, "AutoOpenLiveStream": true, "EnableDirectPlay": false, "EnableDirectStream": false, "EnableTranscoding": true, "IsPlayback": true});
    for (i, (want, text)) in [
        (StatusCode::OK, ""),
        (StatusCode::SERVICE_UNAVAILABLE, "Alle Tuner belegt"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = chans["Items"][i]["Id"].as_str().unwrap();
        let (_, info) = call(
            rt,
            Method::POST,
            &format!("/Items/{id}/PlaybackInfo"),
            Some(&jf),
            Some(body.clone()),
        )
        .await;
        let url = info["MediaSources"][0]["TranscodingUrl"]
            .as_str()
            .unwrap()
            .to_owned();
        let (st, bytes) = raw(rt, Method::GET, &url, None, None).await;
        assert_eq!(st, want, "channel {i}");
        if !text.is_empty() {
            assert_eq!(String::from_utf8_lossy(&bytes), text);
        }
    }

    // Jellyfin tuner-host routes: types, discover (empty without a network answer, still a list),
    // add by address (the same device is the same tuner), remove.
    let (st, types) = call(rt, Method::GET, "/LiveTv/TunerHosts/Types", Some(&jf), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        types
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["Value"] == "hdhomerun")
    );
    for p in [
        "/LiveTv/Tuners/Discover?newDevicesOnly=true",
        "/LiveTv/Tuners/Discvover",
    ] {
        let (st, v) = call(rt, Method::GET, p, Some(&jf), None).await;
        assert_eq!(st, StatusCode::OK, "{p}");
        assert!(v.is_array(), "{p}");
    }
    let (st, host) = call(
        rt,
        Method::POST,
        "/LiveTv/TunerHosts",
        Some(&jf),
        Some(json!({"Type": "hdhomerun", "Url": format!("http://127.0.0.1:{port}")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{host}");
    assert_eq!(host["Type"], "hdhomerun");
    assert_eq!(host["Url"], format!("http://127.0.0.1:{port}"));
    assert_eq!(
        host["FriendlyName"], "Wohnzimmer",
        "the tuner keeps its name"
    );
    let (_, all) = call(rt, Method::GET, &v1get("/admin/livetv"), Some(&v1), None).await;
    assert_eq!(
        all["tuners"].as_array().unwrap().len(),
        1,
        "same device, same tuner"
    );
    let (st, _) = call(
        rt,
        Method::POST,
        "/LiveTv/TunerHosts",
        Some(&jf),
        Some(json!({"Type": "satellite", "Url": "x"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let id = host["Id"].as_str().unwrap();
    let (st, _) = call(
        rt,
        Method::DELETE,
        &format!("/LiveTv/TunerHosts?id={id}"),
        Some(&jf),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (_, all) = call(rt, Method::GET, &v1get("/admin/livetv"), Some(&v1), None).await;
    assert!(all["tuners"].as_array().unwrap().is_empty());
}
