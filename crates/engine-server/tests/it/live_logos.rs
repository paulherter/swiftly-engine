//! LIVE-1 logos: a channel's logo is an address in the playlist. A fake logo server on 127.0.0.1
//! serves a good PNG, a page labelled as an image, an SVG, a too large file and a 404; the
//! Jellyfin image route and the Swiftly v1 route hand out the cached good one and refuse the rest.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login, raw, upstream_on};

const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xFC, 0xCF, 0xC0, 0x50,
    0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[tokio::test(flavor = "multi_thread")]
async fn channel_logos_are_fetched_checked_cached_and_served() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe.local_addr().unwrap().port();
    let m3u = format!(
        "#EXTM3U\n\
         #EXTINF:-1 tvg-chno=\"1\" tvg-logo=\"http://127.0.0.1:{port}/good.png\",Gut\nhttp://127.0.0.1:{port}/s1.ts\n\
         #EXTINF:-1 tvg-chno=\"2\" tvg-logo=\"http://127.0.0.1:{port}/page.png\",Seite\nhttp://127.0.0.1:{port}/s2.ts\n\
         #EXTINF:-1 tvg-chno=\"3\" tvg-logo=\"http://127.0.0.1:{port}/vector.png\",Vektor\nhttp://127.0.0.1:{port}/s3.ts\n\
         #EXTINF:-1 tvg-chno=\"4\" tvg-logo=\"http://127.0.0.1:{port}/huge.png\",Riesig\nhttp://127.0.0.1:{port}/s4.ts\n\
         #EXTINF:-1 tvg-chno=\"5\" tvg-logo=\"http://127.0.0.1:{port}/gone.png\",Weg\nhttp://127.0.0.1:{port}/s5.ts\n\
         #EXTINF:-1 tvg-chno=\"6\" tvg-logo=\"http://127.0.0.2:{port}/good.png\",Fremd\nhttp://127.0.0.1:{port}/s6.ts\n\
         #EXTINF:-1 tvg-chno=\"7\" tvg-logo=\"file:///etc/passwd\",Datei\nhttp://127.0.0.1:{port}/s7.ts\n\
         #EXTINF:-1 tvg-chno=\"8\",Ohne\nhttp://127.0.0.1:{port}/s8.ts\n"
    );
    let routes = vec![
        (
            "/lineup.m3u".to_owned(),
            "audio/x-mpegurl",
            m3u.into_bytes(),
        ),
        ("/good.png".to_owned(), "image/png", PNG.to_vec()),
        (
            "/page.png".to_owned(),
            "text/html",
            b"<html>no</html>".to_vec(),
        ),
        (
            "/vector.png".to_owned(),
            "image/svg+xml",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>1</script></svg>".to_vec(),
        ),
        ("/huge.png".to_owned(), "image/png", {
            let mut v = PNG.to_vec();
            v.resize(3 * 1024 * 1024, 0);
            v
        }),
    ];
    assert_eq!(upstream_on(probe, routes).await, port);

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
    let (st, _) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/livetv/tuners",
        Some(&v1),
        Some(json!({"name": "Antenne", "source": format!("http://127.0.0.1:{port}/lineup.m3u")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let start = std::time::Instant::now();
    let chans = loop {
        let (_, v) = call(rt, Method::GET, "/LiveTv/Channels", Some(&t), None).await;
        if v["TotalRecordCount"] == 8 {
            break v;
        }
        assert!(start.elapsed().as_secs() < 30, "channels never came: {v}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let items = chans["Items"].as_array().unwrap();
    let by = |name: &str| -> &Value { items.iter().find(|c| c["Name"] == name).unwrap() };
    let id = |name: &str| by(name)["Id"].as_str().unwrap().to_owned();

    // Tags only where an address is usable; none for no logo or a non-http address.
    assert!(by("Gut")["ImageTags"]["Primary"].is_string());
    assert!(by("Ohne")["ImageTags"].get("Primary").is_none());
    assert!(by("Datei")["ImageTags"].get("Primary").is_none());
    let tag = by("Gut")["ImageTags"]["Primary"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(tag, by("Seite")["ImageTags"]["Primary"].as_str().unwrap());

    // The good logo: Jellyfin route (twice: the second answer comes from the cache), v1 route, resized.
    let gut = id("Gut");
    for _ in 0..2 {
        let (st, b) = raw(
            rt,
            Method::GET,
            &format!("/Items/{gut}/Images/Primary?tag={tag}"),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(b, PNG);
    }
    let cached: Vec<_> = std::fs::read_dir(r.join("cache/livelogos"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        cached,
        vec![format!("{tag}.png")],
        "one cached file, no leftovers"
    );
    let (st, b) = raw(
        rt,
        Method::GET,
        &format!("/swiftly/v1/images/{gut}/primary?tag={tag}"),
        Some(&v1),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b, PNG);
    let (st, _) = raw(
        rt,
        Method::GET,
        &format!("/Items/{gut}/Images/Primary?maxWidth=8"),
        Some(&t),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Other picture kinds and indexes do not exist for a channel.
    for u in [
        format!("/Items/{gut}/Images/Backdrop"),
        format!("/Items/{gut}/Images/Primary/1"),
    ] {
        let (st, _) = raw(rt, Method::GET, &u, Some(&t), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{u}");
    }

    // Everything that is not a good picture on an allowed host gives 404, nothing is stored.
    for name in ["Seite", "Vektor", "Riesig", "Weg", "Fremd", "Datei", "Ohne"] {
        let (st, _) = raw(
            rt,
            Method::GET,
            &format!("/Items/{}/Images/Primary", id(name)),
            Some(&t),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{name}");
    }
    assert_eq!(
        std::fs::read_dir(r.join("cache/livelogos"))
            .unwrap()
            .count(),
        1
    );

    // Without a token nobody says who asks: the logo comes only with the tag from the channel list.
    // Posters stay open to everybody.
    for (u, want) in [
        (
            format!("/Items/{gut}/Images/Primary?tag={tag}"),
            StatusCode::OK,
        ),
        (
            format!("/swiftly/v1/images/{gut}/primary?tag={tag}"),
            StatusCode::OK,
        ),
        (
            format!("/Items/{gut}/Images/Primary"),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/Items/{gut}/Images/Primary?tag=abc&maxWidth=8"),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/swiftly/v1/images/{gut}/primary"),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, _) = raw(rt, Method::GET, &u, None, None).await;
        assert_eq!(st, want, "{u}");
    }

    // A person who may see no channels gets no logo either, by the id somebody told them.
    let (st, kid) = call(
        rt,
        Method::POST,
        "/swiftly/v1/admin/users",
        Some(&v1),
        Some(json!({"name": "kid", "password": "kid-password-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{kid}");
    let (_, signed_in) = call(
        rt,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(json!({"username": "kid", "password": "kid-password-1", "deviceId": "k1"})),
    )
    .await;
    let kid_token = signed_in["token"].as_str().unwrap();
    let logos = [
        format!("/Items/{gut}/Images/Primary?tag={tag}"),
        format!("/Items/{gut}/Images/Primary?maxWidth=8"),
        format!("/swiftly/v1/images/{gut}/primary?tag={tag}"),
    ];
    for u in &logos {
        let (st, _) = raw(rt, Method::GET, u, Some(kid_token), None).await;
        assert_eq!(st, StatusCode::OK, "{u}");
    }
    let user = format!("/swiftly/v1/admin/users/{}", kid["id"].as_str().unwrap());
    for limit in [
        json!({"parentalRating": "PG"}),
        json!({"parentalRating": "", "blockUnratedItems": [], "enableLiveTvAccess": false}),
    ] {
        let (st, b) = call(rt, Method::PATCH, &user, Some(&v1), Some(limit.clone())).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        for u in &logos {
            let (st, _) = raw(rt, Method::GET, u, Some(kid_token), None).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{limit}: {u}");
        }
    }
    let (st, _) = raw(rt, Method::GET, &logos[0], Some(&t), None).await;
    assert_eq!(st, StatusCode::OK, "the parents keep it");
    app.close();
}
