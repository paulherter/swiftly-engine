//! LIVE-3: Live TV for people through the Swiftly v1 API on a real server. Two local "tuners" and
//! a guide file: the line-up collapses the duplicate, groups filter, favourites stick per
//! person, the guide pages by channels, a plan opens a signed pass-through (TS and HLS), a dead
//! stream falls back to its alternate, and a person with an age limit sees nothing.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::Router;
use axum::http::{Method, StatusCode};
use engine_server::{Config, boot_with_key, default_scanner};
use serde_json::{Value, json};

use super::livetv::{call, login, now_ms, raw, upstream_on, wait_for, xmltv_stamp};

const TS: &[u8] = b"\x47fake-transport-stream-bytes\x47";

async fn get(app: &Router, uri: &str, t: &str) -> (StatusCode, Value) {
    call(
        app,
        Method::GET,
        &format!("/swiftly/v1{uri}"),
        Some(t),
        None,
    )
    .await
}

async fn send(
    app: &Router,
    m: Method,
    uri: &str,
    t: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call(app, m, &format!("/swiftly/v1{uri}"), Some(t), body).await
}

#[tokio::test(flavor = "multi_thread")]
async fn live_tv_for_people_on_the_v1_api() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe.local_addr().unwrap().port();
    let base = format!("http://127.0.0.1:{port}");
    let m3u_a = format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"eins.de\" tvg-chno=\"1\" group-title=\"Vollprogramm;News\",Das Erste\n{base}/live1.ts\n\
         #EXTINF:-1 tvg-id=\"zwei.de\" tvg-chno=\"2\" group-title=\"News\",ZDF\n{base}/hls/z.m3u8\n\
         #EXTINF:-1 tvg-id=\"kids.de\" tvg-chno=\"3\" group-title=\"Kinder\",KiKA\n{base}/live1.ts\n\
         #EXTINF:-1 tvg-chno=\"4\",Ohne Guide\n{base}/live1.ts\n"
    );
    let m3u_b = format!(
        "#EXTM3U\n#EXTINF:-1 tvg-id=\"eins.de\" tvg-chno=\"11\" group-title=\"HD\",Das Erste HD\n{base}/live2.ts\n"
    );
    let hls = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
    let up = upstream_on(
        probe,
        vec![
            ("/a.m3u".into(), "audio/x-mpegurl", m3u_a.into_bytes()),
            ("/b.m3u".into(), "audio/x-mpegurl", m3u_b.into_bytes()),
            ("/live1.ts".into(), "video/mp2t", TS.to_vec()),
            ("/live2.ts".into(), "video/mp2t", b"second-stream".to_vec()),
            (
                "/hls/z.m3u8".into(),
                "application/vnd.apple.mpegurl",
                hls.as_bytes().to_vec(),
            ),
            (
                "/hls/seg0.ts".into(),
                "video/mp2t",
                b"segment-zero".to_vec(),
            ),
        ],
    )
    .await;
    assert_eq!(up, port);

    let now = now_ms();
    let first = now - now % 3_600_000 - 3 * 3_600_000;
    let mut g = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><tv>");
    for (id, cat) in [
        ("eins.de", "News"),
        ("zwei.de", "News"),
        ("kids.de", "Kinder"),
    ] {
        g.push_str(&format!(
            "<channel id=\"{id}\"><display-name>{id}</display-name></channel>"
        ));
        for h in 0..(2 * 24) {
            let (s, e) = (first + h * 3_600_000, first + (h + 1) * 3_600_000);
            g.push_str(&format!(
                "<programme start=\"{}\" stop=\"{}\" channel=\"{id}\"><title>Sendung {h}</title><sub-title>Folge {h}</sub-title><desc>Beschreibung {h}</desc><category>{cat}</category></programme>",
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
    let (_, t) = login(rt).await;

    // Off until a tuner exists; no token, no answer.
    let (st, v) = get(rt, "/livetv", &t).await;
    assert_eq!((st, &v["enabled"]), (StatusCode::OK, &json!(false)), "{v}");
    let (st, _) = call(rt, Method::GET, "/swiftly/v1/livetv/channels", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    for (name, path) in [("A", "a.m3u"), ("B", "b.m3u")] {
        let (st, b) = send(
            rt,
            Method::POST,
            "/admin/livetv/tuners",
            &t,
            Some(json!({"name": name, "source": format!("{base}/{path}")})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{b}");
        // Tuner A first: its channels come first in the stored order on equal numbers.
        wait_for(rt, "/swiftly/v1/admin/livetv", &t, |v| {
            v["tuners"].as_array().is_some_and(|ts| {
                ts.iter()
                    .any(|x| x["name"] == name && x["channels"].as_i64().unwrap_or(0) > 0)
            })
        })
        .await;
    }
    let guide_path = r.join("config/guide.xml").canonicalize().unwrap();
    let (st, _) = send(
        rt,
        Method::POST,
        "/admin/livetv/guides",
        &t,
        Some(json!({"name": "Guide", "source": guide_path.to_string_lossy()})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    wait_for(rt, "/swiftly/v1/admin/livetv", &t, |v| {
        v["guides"][0]["programs"].as_i64().unwrap_or(0) >= 3 * 48
    })
    .await;

    // The line-up: five stored channels, four people-channels (the HD feed is an alternate).
    let info = wait_for(rt, "/swiftly/v1/livetv", &t, |v| v["channels"] == 4).await;
    assert_eq!(info["enabled"], true);
    assert_eq!(info["groups"], 4, "{info}");
    assert!(info["guideToMs"].as_i64().unwrap() > info["guideFromMs"].as_i64().unwrap());
    let (_, page) = get(rt, "/livetv/channels", &t).await;
    assert_eq!(page["total"], 4);
    assert!(page.get("nextCursor").is_none());
    let items = page["items"].as_array().unwrap();
    let names: Vec<&str> = items.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Das Erste", "ZDF", "KiKA", "Ohne Guide"]);
    let erste = &items[0];
    assert_eq!(erste["number"], "1");
    assert_eq!(erste["groups"], json!(["Vollprogramm", "News", "HD"]));
    assert_eq!(erste["favorite"], false);
    assert_eq!(erste["alternates"].as_array().unwrap().len(), 1);
    assert_eq!(erste["alternates"][0]["name"], "Das Erste HD");
    let erste_id = erste["id"].as_str().unwrap().to_owned();
    let alt_id = erste["alternates"][0]["id"].as_str().unwrap().to_owned();
    // On now and next: back to back, the first one has started.
    let (n, x) = (&erste["now"], &erste["next"]);
    let now2 = now_ms();
    assert!(
        n["startMs"].as_i64().unwrap() <= now2 && n["endMs"].as_i64().unwrap() > now2 - 5_000,
        "{n}"
    );
    assert_eq!(n["endMs"], x["startMs"]);
    assert_eq!(n["channelId"], erste["id"]);
    assert_eq!(n["kind"], "news");
    assert!(n.get("overview").is_none(), "lists stay light");
    assert!(
        items[3].get("now").is_none(),
        "a channel without a guide id has no programme"
    );
    let (_, lean) = get(rt, "/livetv/channels?now=false", &t).await;
    assert!(lean["items"][0].get("now").is_none());

    // Filters and paging.
    let (_, news) = get(rt, "/livetv/channels?group=NEWS", &t).await;
    assert_eq!(news["total"], 2);
    let (_, q) = get(rt, "/livetv/channels?q=z-d-f", &t).await;
    assert_eq!(q["items"][0]["name"], "ZDF");
    let (_, p1) = get(rt, "/livetv/channels?limit=3", &t).await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 3);
    let cursor = p1["nextCursor"].as_str().unwrap();
    let (_, p2) = get(rt, &format!("/livetv/channels?limit=3&cursor={cursor}"), &t).await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert!(p2.get("nextCursor").is_none());
    let (_, groups) = get(rt, "/livetv/groups", &t).await;
    let gs: Vec<(&str, i64)> = groups["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| (g["name"].as_str().unwrap(), g["channels"].as_i64().unwrap()))
        .collect();
    assert_eq!(
        gs,
        [("HD", 1), ("Kinder", 1), ("News", 2), ("Vollprogramm", 1)]
    );
    assert_eq!(groups["total"], 4);

    // One channel, asked by an alternate's id too.
    let (st, one) = get(rt, &format!("/livetv/channels/{alt_id}"), &t).await;
    assert_eq!((st, &one["id"]), (StatusCode::OK, &json!(erste_id)));

    // Favourites: per person, set on an alternate's id they land on the channel; cleared on all.
    let (st, fav) = send(
        rt,
        Method::PUT,
        &format!("/livetv/channels/{alt_id}/favorite"),
        &t,
        None,
    )
    .await;
    assert_eq!(
        (st, &fav["favorite"]),
        (StatusCode::OK, &json!(true)),
        "{fav}"
    );
    assert_eq!(fav["id"], json!(erste_id));
    let (_, only) = get(rt, "/livetv/channels?favorite=true", &t).await;
    assert_eq!(only["total"], 1);
    assert_eq!(get(rt, "/livetv", &t).await.1["favorites"], 1);
    let (st, off) = send(
        rt,
        Method::DELETE,
        &format!("/livetv/channels/{erste_id}/favorite"),
        &t,
        None,
    )
    .await;
    assert_eq!((st, &off["favorite"]), (StatusCode::OK, &json!(false)));
    assert_eq!(
        get(rt, "/livetv/channels?favorite=true", &t).await.1["total"],
        0
    );

    // The guide: a window, paged by channels, programmes by start, no overview.
    let from = first + 3_600_000;
    let to = from + 4 * 3_600_000;
    let (st, gd) = get(
        rt,
        &format!("/livetv/guide?from={from}&to={to}&limit=2"),
        &t,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gd}");
    assert_eq!(
        (gd["fromMs"].as_i64(), gd["toMs"].as_i64()),
        (Some(from), Some(to))
    );
    assert_eq!(gd["total"], 4);
    assert_eq!(gd["nextCursor"], "o2");
    let rows = gd["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let progs = rows[0]["programs"].as_array().unwrap();
    assert_eq!(progs.len(), 4);
    assert!(progs.windows(2).all(|w| w[0]["endMs"] == w[1]["startMs"]));
    assert!(progs[0].get("overview").is_none());
    assert_eq!(progs[0]["channelId"], json!(erste_id));
    let (_, g2) = get(
        rt,
        &format!("/livetv/guide?from={from}&to={to}&limit=2&cursor=o2"),
        &t,
    )
    .await;
    assert_eq!(g2["rows"].as_array().unwrap().len(), 2);
    assert!(g2.get("nextCursor").is_none());
    assert!(
        g2["rows"][1]["programs"].as_array().unwrap().is_empty(),
        "no guide, empty row"
    );
    let (st, _) = get(
        rt,
        &format!("/livetv/guide?from={from}&to={}", from + 49 * 3_600_000),
        &t,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // One programme with its text.
    let pid = erste["now"]["id"].as_str().unwrap();
    let (st, det) = get(rt, &format!("/livetv/programs/{pid}"), &t).await;
    assert_eq!(st, StatusCode::OK, "{det}");
    assert_eq!(det["onAir"], true);
    assert!(
        det["program"]["overview"]
            .as_str()
            .unwrap()
            .starts_with("Beschreibung")
    );
    assert_eq!(det["channel"]["id"], json!(erste_id));
    let (st, _) = get(rt, &format!("/livetv/programs/{}", "0".repeat(32)), &t).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // A plan: signed pass-through, no token needed for the bytes, the token is not in the URL.
    let (st, plan) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": erste_id})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{plan}");
    assert_eq!(
        (
            plan["method"].as_str(),
            plan["container"].as_str(),
            plan["isLive"].as_bool()
        ),
        (Some("direct_stream"), Some("mpegts"), Some(true))
    );
    assert_eq!(plan["sourceId"], json!(erste_id));
    let url = plan["url"].as_str().unwrap().to_owned();
    assert!(!url.contains(&t), "no device token in the address");
    assert!(plan["expiresAt"].as_i64().unwrap() > now_ms());
    let (st, bytes) = raw(rt, Method::GET, &url, None, None).await;
    assert_eq!((st, bytes.as_slice()), (StatusCode::OK, TS));
    // A forged signature, and a stream of nobody, are 401.
    let bad = url.replace("sig=", "sig=00");
    assert_eq!(
        raw(rt, Method::GET, &bad, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let sid = plan["streamId"].as_str().unwrap().to_owned();
    // The administrator sees one device watching, and nobody once it closed.
    assert_eq!(get(rt, "/admin/livetv", &t).await.1["openStreams"], 1);
    assert_eq!(get(rt, "/admin/overview", &t).await.1["liveTv"], 1);
    let (st, _) = send(
        rt,
        Method::DELETE,
        &format!("/livetv/streams/{sid}"),
        &t,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        raw(rt, Method::GET, &url, None, None).await.0,
        StatusCode::UNAUTHORIZED,
        "closed"
    );
    assert_eq!(get(rt, "/admin/livetv", &t).await.1["openStreams"], 0);
    // The alternate on request; a stranger's source id is refused.
    let (_, alt) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": erste_id, "sourceId": alt_id})),
    )
    .await;
    assert_eq!(alt["sourceId"], json!(alt_id));
    let (_, b2) = raw_json(rt, alt["url"].as_str().unwrap()).await;
    assert_eq!(b2, b"second-stream");
    let zdf_id = items[1]["id"].as_str().unwrap();
    let (st, _) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": erste_id, "sourceId": zdf_id})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // HLS: the playlist comes back with every line on our own signed segment route.
    let (_, hp) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": zdf_id})),
    )
    .await;
    assert_eq!(hp["container"], "hls");
    let (st, pl) = raw(rt, Method::GET, hp["url"].as_str().unwrap(), None, None).await;
    assert_eq!(st, StatusCode::OK);
    let text = String::from_utf8(pl).unwrap();
    let seg = text
        .lines()
        .find(|l| l.contains("/seg.ts?u="))
        .unwrap()
        .to_owned();
    assert!(
        seg.starts_with("/swiftly/v1/livetv/streams/") && seg.contains("&sig="),
        "{seg}"
    );
    assert!(
        text.lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .all(|l| l.starts_with("/swiftly/v1/livetv/streams/")),
        "every line goes back through our route: {text}"
    );
    // The addresses in it are sealed.
    assert!(
        !text.contains("127.0.0.1") && !text.contains("seg0"),
        "{text}"
    );
    let (st, bytes) = raw(rt, Method::GET, &seg, None, None).await;
    assert_eq!(
        (st, bytes.as_slice()),
        (StatusCode::OK, &b"segment-zero"[..])
    );
    // A segment address off the station's host is refused.
    let off_host = seg.split("?u=").next().unwrap().to_owned()
        + "?u=http%3A%2F%2F127.0.0.2%3A1%2Fx.ts&sig="
        + seg.rsplit("sig=").next().unwrap();
    assert_eq!(
        raw(rt, Method::GET, &off_host, None, None).await.0,
        StatusCode::FORBIDDEN
    );

    // Health: a dead first stream falls back to its alternate; the id stays; both dead shows on the channel.
    let core = engine_core::Core::clone(app.core.as_ref().unwrap());
    let store = std::sync::Arc::clone(core.livetv_store().unwrap());
    let (ida, idb) = (
        engine_domain::Id::from_hex(&erste_id).unwrap(),
        engine_domain::Id::from_hex(&alt_id).unwrap(),
    );
    store
        .set_channel_health(ida, Some("dead"), now_ms())
        .unwrap();
    let (_, one) = get(rt, &format!("/livetv/channels/{erste_id}"), &t).await;
    assert!(one.get("health").is_none(), "the alternate may still work");
    assert_eq!(one["alternates"][0]["health"].as_str(), None);
    let (_, plan) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": erste_id})),
    )
    .await;
    assert_eq!(plan["sourceId"], json!(alt_id), "dead stream skipped");
    assert_eq!(plan["channel"]["id"], json!(erste_id));
    store
        .set_channel_health(idb, Some("geo"), now_ms())
        .unwrap();
    let (_, one) = get(rt, &format!("/livetv/channels/{erste_id}"), &t).await;
    assert_eq!(one["health"], "geo");
    assert_eq!(one["alternates"][0]["health"], "geo");
    store
        .set_channel_health(idb, Some("dead"), now_ms())
        .unwrap();
    let (_, one) = get(rt, &format!("/livetv/channels/{erste_id}"), &t).await;
    assert_eq!(one["health"], "dead");
    let (st, _) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": erste_id})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "all dead: still tried, it may be back");

    // A person with an age limit sees no channels (they carry no rating) and cannot play.
    let (st, made) = send(
        rt,
        Method::POST,
        "/admin/users",
        &t,
        Some(json!({"name": "kid", "password": "kid-password-1"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{made}");
    let kid_id = made["id"].as_str().unwrap().to_owned();
    let (st, _) = send(
        rt,
        Method::PATCH,
        &format!("/admin/users/{kid_id}"),
        &t,
        Some(json!({"parentalRating": "PG"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, kid) = call(
        rt,
        Method::POST,
        "/swiftly/v1/auth/login",
        None,
        Some(json!({"username": "kid", "password": "kid-password-1", "deviceId": "kid-dev"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{kid}");
    let kt = kid["token"].as_str().unwrap().to_owned();
    let (_, ki) = get(rt, "/livetv", &kt).await;
    assert_eq!(
        (ki["enabled"].clone(), ki["channels"].clone()),
        (json!(false), json!(0))
    );
    assert_eq!(get(rt, "/livetv/channels", &kt).await.1["total"], 0);
    assert_eq!(
        get(rt, &format!("/livetv/channels/{erste_id}"), &kt)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(rt, &format!("/livetv/programs/{pid}"), &kt).await.0,
        StatusCode::NOT_FOUND
    );
    let (st, _) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &kt,
        Some(json!({"channelId": erste_id})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // And a stream that was open before the limit still dies: the signature alone is not a right.
    let (st, _) = send(
        rt,
        Method::PATCH,
        &format!("/admin/users/{kid_id}"),
        &t,
        Some(json!({"parentalRating": ""})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, kplan) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &kt,
        Some(json!({"channelId": erste_id})),
    )
    .await;
    let kurl = kplan["url"].as_str().unwrap().to_owned();
    assert_eq!(
        raw(rt, Method::GET, &kurl, None, None).await.0,
        StatusCode::OK
    );
    send(
        rt,
        Method::PATCH,
        &format!("/admin/users/{kid_id}"),
        &t,
        Some(json!({"parentalRating": "PG"})),
    )
    .await;
    assert_eq!(
        raw(rt, Method::GET, &kurl, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    // The first person's favourites are not the kid's, and were never shared.
    send(
        rt,
        Method::PUT,
        &format!("/livetv/channels/{erste_id}/favorite"),
        &t,
        None,
    )
    .await;
    assert_eq!(get(rt, "/livetv", &t).await.1["favorites"], 1);

    // Removing both tuners empties the line-up.
    let (_, ov) = get(rt, "/admin/livetv", &t).await;
    for tn in ov["tuners"].as_array().unwrap() {
        send(
            rt,
            Method::DELETE,
            &format!("/admin/livetv/tuners/{}", tn["id"].as_str().unwrap()),
            &t,
            None,
        )
        .await;
    }
    let (_, v) = get(rt, "/livetv", &t).await;
    assert_eq!(
        (v["enabled"].clone(), v["channels"].clone()),
        (json!(false), json!(0))
    );
    app.close();
}

/// A provider leaves a channel out of one playlist: no address reaches it, and when it is back it is
/// still a favourite.
#[tokio::test(flavor = "multi_thread")]
async fn a_favourite_survives_a_channel_that_is_missing_for_a_while() {
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let list = r.join("config/list.m3u");
    let eins = "#EXTM3U\n#EXTINF:-1,Eins\nhttp://tv.example/1.ts\n";
    let both = format!("{eins}#EXTINF:-1,Zwei\nhttp://tv.example/2.ts\n");
    std::fs::write(&list, &both).unwrap();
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
    let (jf, t) = login(rt).await;
    let source = list.canonicalize().unwrap();
    let (st, b) = send(
        rt,
        Method::POST,
        "/admin/livetv/tuners",
        &t,
        Some(json!({"name": "A", "source": source.to_string_lossy()})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let two = wait_for(rt, "/swiftly/v1/livetv/channels", &t, |v| v["total"] == 2).await;
    let zwei = two["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Zwei")
        .and_then(|c| c["id"].as_str())
        .unwrap()
        .to_owned();
    let favorite = format!("/livetv/channels/{zwei}/favorite");
    let (st, _) = send(rt, Method::PUT, &favorite, &t, None).await;
    assert!(st.is_success());
    let (_, ov) = get(rt, "/admin/livetv", &t).await;
    let tuner = ov["tuners"][0]["id"].as_str().unwrap();
    let refresh = format!("/admin/livetv/tuners/{tuner}/refresh");

    std::fs::write(&list, eins).unwrap();
    send(rt, Method::POST, &refresh, &t, None).await;
    wait_for(rt, "/swiftly/v1/livetv/channels", &t, |v| v["total"] == 1).await;
    assert_eq!(get(rt, "/livetv", &t).await.1["favorites"], 0);
    let (st, _) = send(rt, Method::PUT, &favorite, &t, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let play = json!({"DeviceProfile": {}, "AutoOpenLiveStream": true, "IsPlayback": true});
    for (m, uri, body) in [
        (Method::GET, format!("/LiveTv/Channels/{zwei}"), None),
        (
            Method::POST,
            format!("/Items/{zwei}/PlaybackInfo"),
            Some(play),
        ),
    ] {
        let (st, v) = call(rt, m, &uri, Some(&jf), body).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri} {v}");
    }

    std::fs::write(&list, &both).unwrap();
    send(rt, Method::POST, &refresh, &t, None).await;
    wait_for(rt, "/swiftly/v1/livetv/channels", &t, |v| v["total"] == 2).await;
    let (_, fav) = get(rt, "/livetv/channels?favorite=true", &t).await;
    assert_eq!(fav["total"], 1, "{fav}");
    assert_eq!(fav["items"][0]["id"].as_str(), Some(zwei.as_str()));
    app.close();
}

/// A GET without a token; the status must be 200.
async fn raw_json(app: &Router, url: &str) -> (StatusCode, Vec<u8>) {
    let (st, b) = raw(app, Method::GET, url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    (st, b)
}

/// A station whose playlist fails for a moment: a player gives up at the first refusal, so the
/// last playlist goes on. A refusal (403) is passed on at once.
#[tokio::test]
async fn a_station_that_fails_for_a_moment_keeps_its_playlist() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, Ordering};
    let tmp = tempfile::tempdir().unwrap();
    let r = tmp.path();
    std::fs::create_dir_all(r.join("media")).unwrap();
    std::fs::create_dir_all(r.join("config")).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let says = Arc::new(AtomicU16::new(200));
    let (s2, list) = (
        Arc::clone(&says),
        format!("#EXTM3U\n#EXTINF:-1 tvg-chno=\"1\",Eins\n{base}/z.m3u8\n"),
    );
    let up = Router::new()
        .route(
            "/a.m3u",
            axum::routing::get(move || std::future::ready(list.clone())),
        )
        .route(
            "/z.m3u8",
            axum::routing::get(move || {
                let st = StatusCode::from_u16(s2.load(Ordering::SeqCst)).unwrap();
                std::future::ready((
                    st,
                    "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg7.ts\n",
                ))
            }),
        );
    tokio::spawn(async move { axum::serve(l, up).await });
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
    let (_, t) = login(rt).await;
    let (st, v) = send(
        rt,
        Method::POST,
        "/admin/livetv/tuners",
        &t,
        Some(json!({"name": "A", "source": format!("{base}/a.m3u")})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let ch = wait_for(rt, "/swiftly/v1/livetv/channels", &t, |v| {
        v["items"].as_array().is_some_and(|a| a.len() == 1)
    })
    .await;
    let (st, plan) = send(
        rt,
        Method::POST,
        "/livetv/plan",
        &t,
        Some(json!({"channelId": ch["items"][0]["id"]})),
    )
    .await;
    assert!(st.is_success(), "{plan}");
    let url = plan["url"].as_str().unwrap().to_owned();
    says.store(503, Ordering::SeqCst);
    let (st, _) = raw(rt, Method::GET, &url, None, None).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "nothing to go on with yet");
    says.store(200, Ordering::SeqCst);
    let (st, good) = raw(rt, Method::GET, &url, None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&good).contains("seg.ts"));
    says.store(503, Ordering::SeqCst);
    let (st, during) = raw(rt, Method::GET, &url, None, None).await;
    assert_eq!(st, StatusCode::OK, "the player must not give up");
    assert_eq!(
        String::from_utf8_lossy(&during).lines().count(),
        String::from_utf8_lossy(&good).lines().count()
    );
    says.store(403, Ordering::SeqCst);
    let (st, _) = raw(rt, Method::GET, &url, None, None).await;
    assert_ne!(st, StatusCode::OK, "a no is a no");
    app.close();
}
