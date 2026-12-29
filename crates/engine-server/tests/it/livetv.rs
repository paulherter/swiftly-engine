//! LIVE-1: Live TV on a real server. A local HTTP "tuner" serves an M3U, a TS file made by
//! ffmpeg and an HLS playlist; the admin adds the tuner and a guide file; the Jellyfin routes the
//! Swiftly Player uses list channels and programmes and open a channel as a pass-through.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok()
}

pub(super) async fn raw(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = if uri.starts_with("/swiftly") {
            b.header("authorization", format!("Bearer {t}"))
        } else {
            b.header("x-emby-token", t)
        };
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let st = res.status();
    (
        st,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

pub(super) async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (st, b) = raw(app, method, uri, token, body).await;
    (st, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

pub(super) async fn login(app: &Router) -> (String, String) {
    let auth = r#"MediaBrowser Client="T", Device="M", DeviceId="d-alice", Version="1""#;
    let req = Request::builder()
        .method(Method::POST)
        .uri("/Users/AuthenticateByName")
        .header("authorization", auth)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"Username": "alice", "Pw": "correct horse"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let v: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/swiftly/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"username": "alice", "password": "correct horse", "deviceId": "v1"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let w: Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    (
        v["AccessToken"].as_str().unwrap().to_owned(),
        w["token"].as_str().unwrap().to_owned(),
    )
}

pub(super) fn xmltv_stamp(ms: i64) -> String {
    let secs = ms / 1000;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}{:02}{:02}{:02} +0000",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

pub(super) async fn wait_for<F: Fn(&Value) -> bool>(
    app: &Router,
    uri: &str,
    t: &str,
    ok: F,
) -> Value {
    let start = Instant::now();
    loop {
        let (_, v) = call(app, Method::GET, uri, Some(t), None).await;
        if ok(&v) {
            return v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timeout waiting on {uri}: {v}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn live_tv_lists_guides_and_passes_a_channel_through() {
    if !have_ffmpeg() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let ts = r.join("live.ts");
    let ok = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=2:size=160x120:rate=10",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
            "-f",
            "mpegts",
        ])
        .arg(&ts)
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let ts_bytes = std::fs::read(&ts).unwrap();
    let hls = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n".to_owned();
    // Port first (the playlist names it), then the routes.
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe.local_addr().unwrap().port();
    let m3u = format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"eins.de\" tvg-chno=\"1\" group-title=\"Vollprogramm\",Das Erste Süd\nhttp://127.0.0.1:{port}/live1.ts\n\
         #EXTINF:-1 tvg-id=\"zwei.de\" tvg-chno=\"2\",ZDF Östlich\nhttp://127.0.0.1:{port}/hls/a.m3u8\n\
         #EXTINF:-1 tvg-chno=\"3\",Fremd\nhttp://127.0.0.2:{port}/live1.ts\n\
         #EXTINF:-1 tvg-chno=\"4\",Metadata\nhttp://169.254.169.254/latest\n"
    );
    // The probe stays bound and becomes the real upstream: dropping and rebinding the port let a
    // parallel test take it in between (flaky AddrInUse).
    let routes = vec![
        (
            "/lineup.m3u".to_owned(),
            "audio/x-mpegurl",
            m3u.into_bytes(),
        ),
        ("/live1.ts".to_owned(), "video/mp2t", ts_bytes.clone()),
        (
            "/hls/a.m3u8".to_owned(),
            "application/vnd.apple.mpegurl",
            hls.into_bytes(),
        ),
        ("/hls/seg0.ts".to_owned(), "video/mp2t", ts_bytes.clone()),
    ];
    let up_port = upstream_on(probe, routes).await;
    assert_eq!(up_port, port);

    // The guide: three hours back, seven days ahead, hourly, for the two guide ids.
    let now = now_ms();
    let mut g = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><tv>");
    for id in ["eins.de", "zwei.de"] {
        g.push_str(&format!(
            "<channel id=\"{id}\"><display-name>{id}</display-name></channel>"
        ));
        let first = now - now % 3_600_000 - 3 * 3_600_000;
        for h in 0..(7 * 24) {
            let (s, e) = (first + h * 3_600_000, first + (h + 1) * 3_600_000);
            g.push_str(&format!(
                "<programme start=\"{}\" stop=\"{}\" channel=\"{id}\"><title>Sendung {h} Überraschung</title><sub-title>Folge {h}</sub-title><desc>Äpfel &amp; Öl</desc><category>News</category></programme>",
                xmltv_stamp(s), xmltv_stamp(e)
            ));
        }
    }
    g.push_str("</tv>");
    std::fs::write(r.join("config/guide.xml"), g).unwrap();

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
    let (t, v1) = login(rt).await;

    // Off until a tuner exists; anonymous is refused.
    let (_, b) = call(rt, Method::GET, "/LiveTv/Info", Some(&t), None).await;
    assert_eq!(b["IsEnabled"], false);
    let (st, _) = call(rt, Method::GET, "/LiveTv/Channels", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // The admin adds a tuner address and a guide FILE. A path outside the folders is refused.
    let (st, _) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/livetv/guides",
        Some(&v1),
        Some(json!({"name": "x", "source": "/etc/passwd"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/livetv/tuners",
        Some(&v1),
        Some(json!({"name": "x", "source": "http://169.254.169.254/a.m3u"})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, tuner) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/livetv/tuners",
        Some(&v1),
        Some(json!({"name": "Antenne", "source": format!("http://127.0.0.1:{port}/lineup.m3u")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tuner}");
    let guide_path = r.join("config/guide.xml").canonicalize().unwrap();
    let (st, _) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/livetv/guides",
        Some(&v1),
        Some(json!({"name": "Guide", "source": guide_path.to_string_lossy()})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let chans = wait_for(
        rt,
        "/LiveTv/Channels?startIndex=0&limit=75&addCurrentProgram=false&enableImages=true",
        &t,
        |v| v["TotalRecordCount"] == 4,
    )
    .await;
    let ov = wait_for(rt, "/swiftly/v1/admin/livetv", &v1, |v| {
        v["guides"][0]["programs"].as_i64().unwrap_or(0) > 0
    })
    .await;
    assert_eq!(ov["guides"][0]["programs"], 2 * 7 * 24, "{ov}");
    let items = chans["Items"].as_array().unwrap();
    assert_eq!(items[0]["Name"], "Das Erste Süd");
    assert_eq!(items[0]["Type"], "TvChannel");
    assert_eq!(items[0]["Number"], "1");
    let (c1, c2, c_lan, c_meta) = (
        items[0]["Id"].as_str().unwrap().to_owned(),
        items[1]["Id"].as_str().unwrap().to_owned(),
        items[2]["Id"].as_str().unwrap().to_owned(),
        items[3]["Id"].as_str().unwrap().to_owned(),
    );

    let (_, b) = call(rt, Method::GET, "/LiveTv/Info", Some(&t), None).await;
    assert_eq!(b["IsEnabled"], true);
    assert!(b["EnabledUsers"].as_array().unwrap().len() == 1);
    let (_, gi) = call(rt, Method::GET, "/LiveTv/GuideInfo", Some(&t), None).await;
    assert!(gi["EndDate"].as_str().unwrap() > gi["StartDate"].as_str().unwrap());

    // Programmes: GET, POST, on now, one programme, one channel.
    let (_, p) = call(
        rt,
        Method::GET,
        &format!("/LiveTv/Programs?channelIds={c1},{c2}&limit=5000&sortBy=StartDate"),
        Some(&t),
        None,
    )
    .await;
    let n_get = p["Items"].as_array().unwrap().len();
    assert!(n_get >= 48, "got {n_get}");
    let min_end = "2020-01-01T00:00:00.0000000Z";
    let max_start = "2099-01-01T00:00:00.0000000Z";
    let (_, p2) = call(rt, Method::POST, "/LiveTv/Programs", Some(&t), Some(json!({"ChannelIds": [c1, c2], "MinEndDate": min_end, "MaxStartDate": max_start, "Limit": 5000, "SortBy": ["StartDate"]}))).await;
    assert_eq!(p2["Items"].as_array().unwrap().len(), 2 * 7 * 24);
    let first = &p2["Items"][0];
    assert_eq!(first["Type"], "Program");
    assert!(first["Name"].as_str().unwrap().contains("Überraschung"));
    assert_eq!(first["IsNews"], true);
    let (_, rec) = call(
        rt,
        Method::GET,
        "/LiveTv/Programs/Recommended?isAiring=true&limit=10",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(
        rec["Items"].as_array().unwrap().len(),
        2,
        "one on-air programme per channel"
    );
    let pid = rec["Items"][0]["Id"].as_str().unwrap();
    let (st, one) = call(
        rt,
        Method::GET,
        &format!("/LiveTv/Programs/{pid}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(one["Id"], rec["Items"][0]["Id"]);
    let (st, _) = call(rt, Method::GET, "/LiveTv/Programs/nope", Some(&t), None).await;
    assert!(st.is_client_error(), "a malformed id is refused");
    let (st, ch) = call(
        rt,
        Method::GET,
        &format!("/LiveTv/Channels/{c1}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(
        (st, ch["Name"].as_str()),
        (StatusCode::OK, Some("Das Erste Süd"))
    );
    // Favourites: marked per person, kept across reads, listed with the filter and sorted first on request.
    let (st, _) = call(
        rt,
        Method::POST,
        &format!("/UserFavoriteItems/{c1}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, one) = call(
        rt,
        Method::GET,
        &format!("/LiveTv/Channels/{c1}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(one["UserData"]["IsFavorite"], true, "{one}");
    let (_, only) = call(
        rt,
        Method::GET,
        "/LiveTv/Channels?isFavorite=true",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(only["TotalRecordCount"], 1, "{only}");
    assert_eq!(only["Items"][0]["Id"], one["Id"]);
    let (st, _) = call(
        rt,
        Method::GET,
        "/LiveTv/Channels?isFavorite=true",
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, all) = call(
        rt,
        Method::GET,
        "/LiveTv/Channels?enableFavoriteSorting=true",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(all["Items"][0]["Id"], one["Id"]);
    let (st, _) = call(
        rt,
        Method::DELETE,
        &format!("/UserFavoriteItems/{c1}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, none) = call(
        rt,
        Method::GET,
        "/LiveTv/Channels?isFavorite=true",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(none["TotalRecordCount"], 0, "{none}");
    let (_, withp) = call(
        rt,
        Method::GET,
        "/LiveTv/Channels?addCurrentProgram=true",
        Some(&t),
        None,
    )
    .await;
    assert_eq!(withp["Items"][0]["CurrentProgram"]["Type"], "Program");

    // Read the sources again: ids stay, nothing changes.
    let tid = tuner["id"].as_str().unwrap().to_owned();
    call(
        rt,
        Method::POST,
        &format!("/swiftly/v1/admin/livetv/tuners/{tid}/refresh"),
        Some(&v1),
        None,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (_, again) = call(rt, Method::GET, "/LiveTv/Channels", Some(&t), None).await;
    assert_eq!(again["Items"], chans["Items"]);

    // Open channel 1 the way the Player does and read the bytes.
    let body = json!({"DeviceProfile": {}, "AutoOpenLiveStream": true, "EnableDirectPlay": false, "EnableDirectStream": false, "EnableTranscoding": true, "IsPlayback": true});
    let (st, info) = call(
        rt,
        Method::POST,
        &format!("/Items/{c1}/PlaybackInfo"),
        Some(&t),
        Some(body.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{info}");
    let src = &info["MediaSources"][0];
    let sid = src["LiveStreamId"].as_str().unwrap().to_owned();
    let url = src["TranscodingUrl"].as_str().unwrap();
    assert!(url.contains(&sid) && url.contains("api_key="), "{url}");
    let (st, bytes) = raw(rt, Method::GET, url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bytes, ts_bytes, "the bytes pass through unchanged");
    std::fs::write(r.join("out.ts"), &bytes).unwrap();
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
        ])
        .arg(r.join("out.ts"))
        .output()
        .unwrap();
    let codecs = String::from_utf8_lossy(&probe.stdout).into_owned();
    assert!(codecs.contains("h264"), "ffprobe: {codecs}");
    // Play reports for a channel are accepted and ignored.
    let (st, _) = call(
        rt,
        Method::POST,
        "/Sessions/Playing",
        Some(&t),
        Some(json!({"ItemId": c1, "LiveStreamId": sid})),
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // Another person's stream id does not work; closing makes it vanish; closing twice is fine.
    let (st, _) = call(
        rt,
        Method::POST,
        &format!("/LiveStreams/Close?liveStreamId={sid}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = raw(rt, Method::GET, url, None, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(
        rt,
        Method::POST,
        &format!("/LiveStreams/Close?liveStreamId={sid}"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    // HLS channel: the playlist comes back with our own segment route; the segment follows.
    let (_, info) = call(
        rt,
        Method::POST,
        &format!("/Items/{c2}/PlaybackInfo"),
        Some(&t),
        Some(body.clone()),
    )
    .await;
    let url = info["MediaSources"][0]["TranscodingUrl"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(url.contains("stream.m3u8"), "{url}");
    let (st, pl) = raw(rt, Method::GET, &url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    let pl = String::from_utf8(pl).unwrap();
    let seg = pl
        .lines()
        .find(|l| l.contains("/seg.ts?u="))
        .expect("a rewritten segment line");
    assert!(seg.contains("api_key="), "{seg}");
    assert!(!pl.contains("127.0.0.1"), "{pl}");
    let (st, bytes) = raw(rt, Method::GET, seg, None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bytes, ts_bytes);
    // A segment address on another host is refused.
    let evil = url
        .replace("stream.m3u8", "seg")
        .split('?')
        .next()
        .unwrap()
        .to_owned()
        + "?u=http%3A%2F%2F127.0.0.2%3A1%2Fx&api_key="
        + url.split("api_key=").nth(1).unwrap();
    let (st, _) = raw(rt, Method::GET, &evil, None, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // A stream address in the own network on ANOTHER host than the tuner, and the metadata address, never open.
    for bad in [&c_lan, &c_meta] {
        let (_, info) = call(
            rt,
            Method::POST,
            &format!("/Items/{bad}/PlaybackInfo"),
            Some(&t),
            Some(body.clone()),
        )
        .await;
        let url = info["MediaSources"][0]["TranscodingUrl"]
            .as_str()
            .unwrap()
            .to_owned();
        let (st, _) = raw(rt, Method::GET, &url, None, None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{bad}");
    }

    // Removing the tuner removes its channels.
    call(
        rt,
        Method::DELETE,
        &format!("/swiftly/v1/admin/livetv/tuners/{tid}"),
        Some(&v1),
        None,
    )
    .await;
    let (_, b) = call(rt, Method::GET, "/LiveTv/Channels", Some(&t), None).await;
    assert_eq!(b["TotalRecordCount"], 0);
    app.close();
}

/// Serves `routes` on an already bound listener; returns its port.
pub(super) async fn upstream_on(
    l: tokio::net::TcpListener,
    routes: Vec<(String, &'static str, Vec<u8>)>,
) -> u16 {
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let (status, ctype, body) = match routes.iter().find(|(p, _, _)| *p == path) {
                    Some((_, c, b)) => ("200 OK", *c, b.clone()),
                    None => ("404 Not Found", "text/plain", b"no".to_vec()),
                };
                let h = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(h.as_bytes()).await;
                let _ = s.write_all(&body).await;
                let _ = s.shutdown().await;
            });
        }
    });
    port
}
