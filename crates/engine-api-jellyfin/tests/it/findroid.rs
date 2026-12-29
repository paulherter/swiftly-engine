//! Findroid (Jellyfin Android client, Kotlin SDK + Media3/ExoPlayer): its calls in the order it makes
//! them when a person signs in and plays one movie with an external subtitle file. Read from Findroid's
//! `JellyfinRepositoryImpl` (getMediaSources, getStreamUrl, postPlayback*, getSegments) and the SDK's
//! `AuthorizationHeaderBuilder` (logic only, nothing copied):
//!
//! - every API call carries `Authorization: MediaBrowser Client="..", Version="..", DeviceId="..",
//!   Device="..", Token=".."` (values percent-encoded, no token before sign-in); no `api_key`.
//! - the stream address is `getVideoStreamUrl(id, static=true, mediaSourceId=..)`: the SDK adds no
//!   credentials, and ExoPlayer sends none. An external subtitle's `DeliveryUrl` carries the key itself.
//! - `PlaybackInfo` is posted with a "Direct play all" profile (no DirectPlayProfiles, srt + ass External).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::*;
use serde_json::json;

const PEER: &str = "192.168.1.30";
const UA: &str = "Findroid/0.14.0";
const SRT: &str =
    "1\n00:00:01,500 --> 00:00:03,000\nHello\n\n2\n00:00:04,000 --> 00:00:05,000\nBye\n";

fn dashed(id: engine_domain::Id) -> String {
    let h = id.to_string().replace('-', "");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

fn sdk_header(token: Option<&str>) -> String {
    let mut h = String::from(
        r#"MediaBrowser Client="Findroid", Version="0.14.0", DeviceId="3f9a1c2b7d", Device="Pixel%208""#,
    );
    if let Some(t) = token {
        h.push_str(&format!(r#", Token="{t}""#));
    }
    h
}

/// A request as the SDK sends it (signed in) or as ExoPlayer sends it (`signed` = None, no auth at all).
fn call(
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> Req<'static> {
    let mut headers = vec![("user-agent", UA.to_owned())];
    if let Some(t) = token {
        headers.push(("authorization", sdk_header(Some(t))));
    }
    let body = body.map(|b| {
        headers.push(("content-type", "application/json".to_owned()));
        serde_json::to_vec(&b).unwrap()
    });
    Req {
        method,
        uri: uri.into(),
        headers,
        body,
        peer: Some(PEER.parse().unwrap()),
    }
}

fn exo(uri: &str, range: Option<&str>) -> Req<'static> {
    let mut r = call(Method::GET, uri, None, None);
    r.headers = vec![(
        "user-agent",
        "Findroid/0.14.0 (Linux;Android 14) ExoPlayerLib/1.5.0".into(),
    )];
    if let Some(range) = range {
        r.headers.push(("range", range.into()));
    }
    r
}

#[tokio::test]
async fn findroid_signs_in_and_plays_a_movie_with_a_subtitle_file() {
    let w = world();
    std::fs::write(w.root.join("movies").join("Movie (2020).en.srt"), SRT).unwrap();

    // 1. server check and sign-in (header without Token).
    let r = w
        .send(Req {
            headers: vec![
                ("user-agent", UA.into()),
                ("authorization", sdk_header(None)),
            ],
            ..call(Method::GET, "/System/Info/Public", None, None)
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mut login = call(
        Method::POST,
        "/Users/AuthenticateByName",
        None,
        Some(json!({"Username": "alice", "Pw": "secret-pass"})),
    );
    login.headers.push(("authorization", sdk_header(None)));
    let r = w.send(login).await;
    assert_eq!(r.status, StatusCode::OK);
    let t = r.json()["AccessToken"].as_str().unwrap().to_owned();

    // 2. browse (all with the Authorization header only).
    let me = w.send(call(Method::GET, "/Users/Me", Some(&t), None)).await;
    assert_eq!(
        (me.status, me.json()["Name"].clone()),
        (StatusCode::OK, json!("alice"))
    );
    let uid = dashed(w.alice);
    for p in [
        format!("/UserViews?userId={uid}"),
        format!("/Items/{}?userId={uid}", dashed(w.movie)),
    ] {
        let r = w.send(call(Method::GET, &p, Some(&t), None)).await;
        assert_eq!(r.status, StatusCode::OK, "{p}");
    }

    // 3. PlaybackInfo with the "Direct play all" profile.
    let r = w
        .send(call(
            Method::POST,
            &format!("/Items/{}/PlaybackInfo", dashed(w.movie)),
            Some(&t),
            Some(json!({
                "UserId": uid,
                "MaxStreamingBitrate": 1_000_000_000,
                "DeviceProfile": {
                    "Name": "Direct play all", "MaxStaticBitrate": 1_000_000_000,
                    "MaxStreamingBitrate": 1_000_000_000,
                    "CodecProfiles": [], "ContainerProfiles": [],
                    "DirectPlayProfiles": [], "TranscodingProfiles": [],
                    "SubtitleProfiles": [
                        {"Format": "srt", "Method": "External"},
                        {"Format": "ass", "Method": "External"}
                    ]
                }
            })),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let src = &j["MediaSources"][0];
    assert_eq!(src["SupportsDirectPlay"], true);
    let sid = src["Id"].as_str().unwrap().to_owned();
    let sub = src["MediaStreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["IsExternal"] == true)
        .expect("the subtitle file is listed")
        .clone();
    let sub_url = sub["DeliveryUrl"].as_str().unwrap().to_owned();
    assert!(sub_url.ends_with(&format!("/Stream.srt?ApiKey={t}")));

    // 4. ExoPlayer: the SDK stream address, no credentials, ranges (start, then a seek).
    let url = format!(
        "/Videos/{}/stream?static=true&mediaSourceId={sid}",
        dashed(w.movie)
    );
    let r = w.send(exo(&url, Some("bytes=0-"))).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE));
    let r = w.send(exo(&url, Some("bytes=500-"))).await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[500..]);

    // 5. the subtitle file, also without credentials.
    let r = w.send(exo(&sub_url, None)).await;
    assert_eq!(r.status, StatusCode::OK, "{sub_url}");
    let body = String::from_utf8(r.body).unwrap();
    assert!(
        body.contains("00:00:01,500 --> 00:00:03,000\nHello"),
        "{body}"
    );

    // 6. progress reports and segments, with the header.
    for (p, b) in [
        (
            "/Sessions/Playing",
            json!({"ItemId": dashed(w.movie), "CanSeek": true, "IsPaused": false, "IsMuted": false, "PlayMethod": "DirectPlay", "RepeatMode": "RepeatNone", "PlaybackOrder": "Default"}),
        ),
        (
            "/Sessions/Playing/Progress",
            json!({"ItemId": dashed(w.movie), "PositionTicks": 300_000_000i64, "IsPaused": false, "PlayMethod": "DirectPlay"}),
        ),
        (
            "/Sessions/Playing/Stopped",
            json!({"ItemId": dashed(w.movie), "PositionTicks": 300_000_000i64, "Failed": false}),
        ),
    ] {
        let r = w.send(call(Method::POST, p, Some(&t), Some(b))).await;
        assert!(r.status.is_success(), "{p}: {}", r.status);
    }
    let r = w
        .send(call(
            Method::GET,
            &format!("/MediaSegments/{}", dashed(w.movie)),
            Some(&t),
            None,
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);

    // 7. what must stay closed: another address, another item, a write, an API route.
    let mut other = exo(&url, None);
    other.peer = Some("192.168.1.31".parse().unwrap());
    assert_eq!(w.send(other).await.status, StatusCode::UNAUTHORIZED);
    // (the subtitle address without its key; with it, it opens like the address of a conversion)
    let mut other = exo(sub_url.split('?').next().unwrap(), None);
    other.peer = Some("192.168.1.31".parse().unwrap());
    assert_eq!(w.send(other).await.status, StatusCode::UNAUTHORIZED);
    let ep = format!("/Videos/{}/{}/Subtitles/3/0/Stream.srt", dashed(w.ep1), sid);
    assert_eq!(
        w.send(exo(&ep, None)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let mut post = exo(&sub_url, None);
    post.method = Method::POST;
    assert_ne!(w.send(post).await.status, StatusCode::OK);
    assert_eq!(
        w.send(exo(&format!("/Items/{}", dashed(w.movie)), None))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}
