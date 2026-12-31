//! The Swiftly Player flow against the in-process router (research/15): probe, login, views,
//! items, series, seasons, episodes, PlaybackInfo, stream with Range, progress.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::{FileRepo, Id, ItemRepo};
use serde_json::json;

#[tokio::test]
async fn full_player_flow() {
    let w = world();
    // 1. probe, anonymous
    let r = w
        .send(Req {
            headers: vec![],
            ..get("/System/Info/Public")
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["ProductName"], "Jellyfin Server");
    assert_eq!(j["Version"], "10.11.3");
    assert_eq!(j["Id"].as_str().unwrap().len(), 32);
    // same through the prefix and in other case
    let r = w
        .send(Req {
            headers: vec![],
            ..get("/jellyfin/system/info/PUBLIC")
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // 2. login
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"username": "ALICE", "PW": "secret-pass"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let token = j["AccessToken"].as_str().unwrap().to_owned();
    assert_eq!(token.len(), 64);
    assert_eq!(j["User"]["Name"], "alice");
    let uid = j["User"]["Id"].as_str().unwrap().to_owned();
    assert_eq!(uid, w.alice.to_string());
    // session check and public users
    assert_eq!(
        w.send(get(&format!("/Users/{uid}")).token(&token))
            .await
            .status,
        StatusCode::OK
    );
    let r = w
        .send(Req {
            headers: vec![],
            ..get("/Users/Public")
        })
        .await;
    assert!(
        r.json()
            .as_array()
            .unwrap()
            .iter()
            .all(|u| u["Id"].is_string() && u["Name"].is_string())
    );
    // 3. views
    let r = w
        .send(get(&format!("/UserViews?userId={uid}")).token(&token))
        .await;
    let views = r.json();
    assert_eq!(views["TotalRecordCount"], 3);
    assert_eq!(views["Items"][0]["Type"], "CollectionFolder");
    let r = w
        .send(get(&format!("/Users/{uid}/Views")).token(&token))
        .await;
    assert_eq!(r.json()["Items"].as_array().unwrap().len(), 3);
    // items of the shows view
    let shows_view = w.lib_shows.to_string();
    let r = w.send(get(&format!("/Items?userId={uid}&ParentId={shows_view}&IncludeItemTypes=Series&Recursive=false&SortBy=SortName&Fields=PrimaryImageAspectRatio&Limit=50&StartIndex=0")).token(&token)).await;
    let j = r.json();
    assert_eq!(j["Items"][0]["Name"], "Show");
    assert_eq!(j["Items"][0]["Type"], "Series");
    let series = j["Items"][0]["Id"].as_str().unwrap().to_owned();
    // old route + lower-case query keys
    let r = w
        .send(
            get(&format!(
                "/Users/{uid}/Items?parentid={shows_view}&includeitemtypes=series"
            ))
            .token(&token),
        )
        .await;
    assert_eq!(r.json()["Items"][0]["Id"], series.as_str());
    // 4. seasons, episodes
    let r = w
        .send(get(&format!("/Shows/{series}/Seasons?userId={uid}")).token(&token))
        .await;
    let seasons = r.json();
    assert_eq!(seasons["Items"][0]["Type"], "Season");
    assert_eq!(seasons["Items"][0]["SeriesName"], "Show");
    let season = seasons["Items"][0]["Id"].as_str().unwrap().to_owned();
    let r = w
        .send(
            get(&format!(
                "/Shows/{series}/Episodes?userId={uid}&seasonId={season}"
            ))
            .token(&token),
        )
        .await;
    let eps = r.json();
    assert_eq!(eps["Items"].as_array().unwrap().len(), 2);
    assert_eq!(eps["Items"][0]["IndexNumber"], 1);
    assert_eq!(eps["Items"][0]["ParentIndexNumber"], 1);
    assert_eq!(eps["Items"][1]["Name"], "Second");
    let ep1 = eps["Items"][0]["Id"].as_str().unwrap().to_owned();
    // detail
    let r = w
        .send(get(&format!("/Items/{ep1}?userId={uid}")).token(&token))
        .await;
    let d = r.json();
    assert_eq!(d["SeasonName"], "Season 1");
    assert_eq!(d["MediaSources"].as_array().unwrap().len(), 1);
    assert!(
        d["MediaSources"][0]["MediaStreams"]
            .as_array()
            .unwrap()
            .len()
            >= 3
    );
    // 5. PlaybackInfo (POST with a device profile, and GET)
    let r = w.send(get(&format!("/Items/{ep1}/PlaybackInfo")).method(Method::POST).token(&token).json(json!({"UserId": uid, "DeviceProfile": {"Name": "x"}, "EnableDirectPlay": true, "enabletranscoding": true}))).await;
    assert_eq!(r.status, StatusCode::OK);
    let pi = r.json();
    let src = &pi["MediaSources"][0];
    assert_eq!(src["SupportsDirectPlay"], true);
    // The first source has the id of its item (Jellyfin; JellyCon uses it as path id).
    assert_eq!(src["Id"], ep1.to_string().as_str());
    assert_eq!(src["Container"], "matroska,webm");
    assert!(pi["PlaySessionId"].is_string());
    assert_eq!(
        w.send(get(&format!("/Items/{ep1}/PlaybackInfo?userId={uid}")).token(&token))
            .await
            .status,
        StatusCode::OK
    );
    // 6. stream with the token in the query
    let sid = src["Id"].as_str().unwrap();
    let base = format!("/Videos/{ep1}/stream?static=true&mediaSourceId={sid}&ApiKey={token}");
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&base)
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE));
    assert_eq!(r.headers["accept-ranges"], "bytes");
    let etag = r.headers["etag"].to_str().unwrap().to_owned();
    let r = w
        .send(Req {
            headers: vec![("range", "bytes=10-19".into())],
            ..get(&base)
        })
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(MOVIE_SIZE)[10..20]);
    assert_eq!(r.headers["content-range"], "bytes 10-19/1000");
    let r = w
        .send(Req {
            headers: vec![("range", "bytes=990-".into())],
            ..get(&base)
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::PARTIAL_CONTENT, 10));
    let r = w
        .send(Req {
            headers: vec![("range", "bytes=5000-".into())],
            ..get(&base)
        })
        .await;
    assert_eq!(r.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(r.headers["content-range"], "bytes */1000");
    let r = w
        .send(Req {
            headers: vec![("if-none-match", etag)],
            ..get(&base)
        })
        .await;
    assert_eq!(r.status, StatusCode::NOT_MODIFIED);
    let r = w
        .send(Req {
            method: Method::HEAD,
            headers: vec![],
            ..get(&base)
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::OK, 0));
    assert_eq!(r.headers["content-length"], "1000");
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!(
                "/Videos/{ep1}/stream.mkv?static=true&api_key={token}"
            ))
        })
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // no token from an address that asked for nothing: 401, empty body (the bound grant for the
    // address that did is in anon_stream.rs)
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&format!("/Videos/{ep1}/stream?static=true")).peer("192.168.1.99")
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::UNAUTHORIZED, 0));
    // 7. progress (a 40 min episode: Jellyfin counts items under 5 min as played at once)
    {
        let id: Id = ep1.parse().unwrap();
        let file = ItemRepo::by_id(&w.repos, id).unwrap().unwrap().files[0].id;
        let mut i = FileRepo::media_info(&w.repos, file).unwrap().unwrap();
        i.duration_ms = Some(40 * 60_000);
        FileRepo::set_probe(&w.repos, file, i).unwrap();
    }
    let body = |pos: i64| json!({"ItemId": ep1, "PositionTicks": pos, "IsPaused": false, "PlayMethod": "DirectPlay", "CanSeek": true, "MediaSourceId": sid});
    let r = w
        .send(
            get("/Sessions/Playing")
                .method(Method::POST)
                .token(&token)
                .json(body(0)),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(
            get("/Sessions/Playing/Progress")
                .method(Method::POST)
                .token(&token)
                .json(body(3_000_000_000)),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    // resume list shows it with the position (5 min of 40 min)
    let r = w
        .send(get(&format!("/UserItems/Resume?userId={uid}")).token(&token))
        .await;
    let j = r.json();
    assert_eq!(j["Items"][0]["Id"], ep1.as_str());
    assert_eq!(
        j["Items"][0]["UserData"]["PlaybackPositionTicks"],
        3_000_000_000i64
    );
    assert_eq!(
        w.send(get(&format!("/Users/{uid}/Items/Resume")).token(&token))
            .await
            .status,
        StatusCode::OK
    );
    // stopped near the end: played, no longer resumable, next up is episode 2
    let r = w
        .send(
            get("/Sessions/Playing/Stopped")
                .method(Method::POST)
                .token(&token)
                .json(body(38 * 60 * 10_000_000)),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(get(&format!("/Items/{ep1}?userId={uid}")).token(&token))
        .await;
    assert_eq!(r.json()["UserData"]["Played"], true);
    assert_eq!(r.json()["UserData"]["PlayCount"], 1);
    let r = w
        .send(get(&format!("/UserItems/Resume?userId={uid}")).token(&token))
        .await;
    assert!(r.json()["Items"].as_array().unwrap().is_empty());
    let r = w
        .send(get(&format!("/Shows/NextUp?userId={uid}")).token(&token))
        .await;
    assert_eq!(r.json()["Items"][0]["Name"], "Second");
    // latest (array), active encodings, logout
    let r = w
        .send(
            get(&format!(
                "/Items/Latest?userId={uid}&ParentId={}",
                w.lib_movies
            ))
            .token(&token),
        )
        .await;
    assert_eq!(r.json()[0]["Name"], "Movie");
    let r = w
        .send(get(&format!("/Users/{uid}/Items/Latest")).token(&token))
        .await;
    assert!(r.json().is_array());
    assert_eq!(
        w.send(
            get("/Videos/ActiveEncodings?deviceId=dev-1&playSessionId=x")
                .method(Method::DELETE)
                .token(&token)
        )
        .await
        .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get("/Sessions/Logout").method(Method::POST).token(&token))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        w.send(get(&format!("/Users/{uid}")).token(&token))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn required_fields_and_images() {
    let w = world();
    let t = w.login("alice").await;
    let r = w
        .send(
            get(&format!(
                "/Items?ParentId={}&IncludeItemTypes=Movie",
                w.lib_movies
            ))
            .token(&t),
        )
        .await;
    let j = r.json();
    assert!(j["Items"].is_array() && j["TotalRecordCount"].is_number());
    let m = &j["Items"][0];
    for f in [
        "Id",
        "Name",
        "Type",
        "ServerId",
        "UserData",
        "ImageTags",
        "MediaType",
    ] {
        assert!(!m[f].is_null(), "missing {f}");
    }
    assert_eq!(m["Id"].as_str().unwrap().len(), 32);
    assert_eq!(m["ImageTags"]["Primary"], "tag123");
    // a movie without image has no Primary tag
    let r = w.send(get(&format!("/Items/{}", w.ep1)).token(&t)).await;
    assert!(r.json()["ImageTags"].get("Primary").is_none());
    // image served and 404 when none
    let img = |id: &str| format!("/Items/{id}/Images/Primary?tag=tag123&maxHeight=300&quality=90");
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&img(&w.movie.to_string()))
        })
        .await;
    assert_eq!(
        (r.status, r.body.clone()),
        (StatusCode::OK, vec![0xff, 0xd8, 0xff, 0xd9])
    );
    assert_eq!(r.headers["content-type"], "image/jpeg");
    let r = w
        .send(Req {
            headers: vec![],
            ..get(&img(&w.ep1.to_string()))
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::NOT_FOUND, 0));
    // MediaSources in a list with Fields, streams carry what Seerr and the player read
    let r = w.send(get(&format!("/Items?ParentId={}&Recursive=true&IncludeItemTypes=Episode&Fields=MediaSources,MediaStreams", w.lib_shows)).token(&t)).await;
    let ms = &r.json()["Items"][0]["MediaSources"][0]["MediaStreams"];
    assert_eq!(ms[0]["Type"], "Video");
    assert_eq!(ms[0]["Width"], 1920);
    assert_eq!(ms[1]["Type"], "Audio");
    assert_eq!(ms[2]["Type"], "Subtitle");
    assert_eq!(ms[2]["IsTextSubtitleStream"], true);
    // empty lists
    for p in ["Similar", "Ancestors", "SpecialFeatures", "LocalTrailers"] {
        let r = w
            .send(get(&format!("/Items/{}/{p}", w.movie)).token(&t))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{p}");
    }
}

#[tokio::test]
async fn kotlin_sdk_gets_12x_and_unknown_routes_404() {
    let w = world();
    let r = w
        .send(Req {
            headers: vec![(
                "user-agent",
                "Findroid/1.2 via jellyfin-sdk-kotlin (OkHttp/5)".into(),
            )],
            ..get("/System/Info/Public")
        })
        .await;
    assert_eq!(r.json()["Version"], "12.4.0");
    let r = w
        .send(Req {
            headers: vec![],
            ..get("/Nope/Not/There")
        })
        .await;
    assert_eq!((r.status, r.body.len()), (StatusCode::NOT_FOUND, 0));
    assert_eq!(
        w.send(Req {
            headers: vec![],
            ..get("/health")
        })
        .await
        .status,
        StatusCode::OK
    );
}

/// Jellyfin Web starts a film from its page with the chosen tracks as text (`"1"`, `"-1"`), and its
/// play reports may carry them the same way. Jellyfin reads both; a 400 here means nothing plays.
#[tokio::test]
async fn whole_numbers_sent_as_text_are_numbers() {
    let w = world();
    let token = w.login("alice").await;
    let post = |uri: String, body: serde_json::Value| {
        w.send(get(&uri).method(Method::POST).token(&token).json(body))
    };
    let info = format!("/Items/{}/PlaybackInfo", w.movie);
    let with = |audio: serde_json::Value, sub: serde_json::Value, start: serde_json::Value| {
        json!({"UserId": w.alice.to_string(), "AudioStreamIndex": audio,
               "SubtitleStreamIndex": sub, "StartTimeTicks": start,
               "MaxStreamingBitrate": "120000000", "maxAudioChannels": "2"})
    };
    let text = post(info.clone(), with(json!("1"), json!("-1"), json!("0"))).await;
    assert_eq!(text.status, StatusCode::OK);
    let number = post(info.clone(), with(json!(1), json!(-1), json!(0))).await;
    let streams = |r: &Resp| {
        let s = &r.json()["MediaSources"][0];
        (
            s["DefaultAudioStreamIndex"].clone(),
            s["DefaultSubtitleStreamIndex"].clone(),
        )
    };
    assert_eq!(streams(&text), streams(&number), "the same choice");
    // Empty is "not set"; a word is still refused.
    let empty = post(info.clone(), with(json!(""), json!(""), json!(""))).await;
    assert_eq!(empty.status, StatusCode::OK);
    let word = post(info, with(json!("one"), json!(-1), json!(0))).await;
    assert_eq!(word.status, StatusCode::BAD_REQUEST);

    for uri in ["", "/Progress", "/Stopped"] {
        let r = post(
            format!("/Sessions/Playing{uri}"),
            json!({"ItemId": w.movie.to_string(), "PositionTicks": "300000000",
                   "AudioStreamIndex": "1", "SubtitleStreamIndex": "-1", "VolumeLevel": "100"}),
        )
        .await;
        assert_eq!(r.status, StatusCode::NO_CONTENT, "{uri}");
    }
}
