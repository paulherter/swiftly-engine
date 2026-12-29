//! JellyCon/Kodi: the first media source has the id of its item, the media source id works as the
//! path id of a stream, and the old file id keeps working. Stream routes stay behind a token
//! (or the bound grant); a token-less transcode never starts.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use crate::multi_version::two_versions;
use axum::http::StatusCode;
use common::*;
use engine_domain::{Id, ItemRepo};

fn bare(uri: &str, ip: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri).peer(ip)
    }
}

#[tokio::test]
async fn first_source_id_is_the_item_id_in_every_dto() {
    let w = world();
    let t = w.login("alice").await;
    let item = w
        .send(get(&format!("/Items/{}", w.movie)).token(&t))
        .await
        .json();
    assert_eq!(item["MediaSources"][0]["Id"], w.movie.to_string());
    let list = w
        .send(get("/Items?Recursive=true&IncludeItemTypes=Movie&Fields=MediaSources").token(&t))
        .await
        .json();
    let hit = list["Items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["Id"] == w.movie.to_string())
        .unwrap();
    assert_eq!(hit["MediaSources"][0]["Id"], w.movie.to_string());
    let pb = w
        .send(
            get(&format!("/Items/{}/PlaybackInfo", w.movie))
                .token(&t)
                .method(axum::http::Method::POST)
                .json(serde_json::json!({})),
        )
        .await
        .json();
    assert_eq!(pb["MediaSources"][0]["Id"], w.movie.to_string());
}

#[tokio::test]
async fn other_versions_keep_their_own_id_and_all_ids_play() {
    let w = world();
    let id = two_versions(&w);
    let t = w.login("alice").await;
    let item = w.send(get(&format!("/Items/{id}")).token(&t)).await.json();
    let ids: Vec<String> = item["MediaSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["Id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], id.to_string());
    assert_ne!(ids[1], id.to_string());
    // PlaybackInfo for the second id returns only that one source.
    let pb = w
        .send(
            get(&format!(
                "/Items/{id}/PlaybackInfo?MediaSourceId={}",
                ids[1]
            ))
            .token(&t)
            .method(axum::http::Method::POST)
            .json(serde_json::json!({})),
        )
        .await
        .json();
    let got: Vec<&str> = pb["MediaSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["Id"].as_str().unwrap())
        .collect();
    assert_eq!(got, [ids[1].as_str()]);
    // Item id and the second source id both reach a file (the files do not exist on disk in this
    // fixture, so anything but 404 for an unknown id is enough: resolve must find the item).
    for path_id in [id.to_string(), ids[1].clone()] {
        let r = w
            .send(get(&format!("/Videos/{path_id}/stream?static=true")).token(&t))
            .await;
        assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{path_id}");
        let unknown = w
            .send(get(&format!("/Videos/{}/stream?static=true", "0".repeat(32))).token(&t))
            .await;
        assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn stream_accepts_item_id_source_id_and_old_file_id() {
    let w = world();
    let t = w.login("alice").await;
    let item = w.movie.to_string();
    let file = w.movie_file.to_string();
    for uri in [
        format!("/Videos/{item}/stream?static=true"),
        format!("/Videos/{item}/stream?static=true&MediaSourceId={item}"),
        format!("/Videos/{item}/stream?static=true&MediaSourceId={file}"),
        // The old source id as the path id (file id) still works.
        format!("/Videos/{file}/stream?static=true&MediaSourceId={file}"),
        format!("/Videos/{file}/stream.mkv?static=true"),
    ] {
        let r = w
            .send(Req {
                headers: vec![("range", "bytes=10-19".into()), ("x-emby-token", t.clone())],
                ..get(&uri)
            })
            .await;
        assert_eq!(r.status, StatusCode::PARTIAL_CONTENT, "{uri}");
        assert_eq!(r.body, bytes_of(MOVIE_SIZE)[10..20], "{uri}");
    }
}

/// After a move an app still holds the ids of the old server (its home page, a download, a film
/// somebody was in the middle of): the plan names the source by the item's id of today, and the
/// stream has to be found with the old id in the path and any of them as the source.
#[tokio::test]
async fn an_id_of_the_old_server_plans_and_streams() {
    let w = world();
    let old = Id::from_bytes([0x5a; 16]);
    w.repos
        .add_redirect(old, w.movie, "jellyfin-import", 1)
        .unwrap();
    let t = w.login("alice").await;
    let (item, file) = (w.movie, w.movie_file);
    for named in [
        String::new(),
        format!("?MediaSourceId={old}"),
        format!("?MediaSourceId={item}"),
    ] {
        let pb = w
            .send(
                get(&format!("/Items/{old}/PlaybackInfo{named}"))
                    .token(&t)
                    .method(axum::http::Method::POST)
                    .json(serde_json::json!({})),
            )
            .await
            .json();
        assert_eq!(pb["MediaSources"][0]["Id"], item.to_string(), "{named}");
    }
    for uri in [
        format!("/Videos/{old}/stream?static=true"),
        format!("/Videos/{old}/stream?static=true&MediaSourceId={old}"),
        format!("/Videos/{old}/stream?static=true&MediaSourceId={item}"),
        format!("/Videos/{old}/stream.mkv?static=true&MediaSourceId={file}"),
        format!("/Videos/{item}/stream?static=true&MediaSourceId={old}"),
        format!("/Items/{old}/Download?MediaSourceId={item}"),
    ] {
        let r = w
            .send(Req {
                headers: vec![("range", "bytes=10-19".into()), ("x-emby-token", t.clone())],
                ..get(&uri)
            })
            .await;
        assert_eq!(r.status, StatusCode::PARTIAL_CONTENT, "{uri}");
        assert_eq!(r.body, bytes_of(MOVIE_SIZE)[10..20], "{uri}");
    }
    // A source of another title stays refused.
    let r = w
        .send(
            get(&format!(
                "/Videos/{old}/stream?static=true&MediaSourceId={}",
                w.series
            ))
            .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn kodi_flow_item_detail_then_tokenless_stream_by_source_id() {
    let w = world();
    let t = w.login("alice").await;
    let ip = "192.168.1.30";
    let item = w
        .send(get(&format!("/Items/{}", w.movie)).token(&t).peer(ip))
        .await
        .json();
    let src = item["MediaSources"][0]["Id"].as_str().unwrap().to_owned();
    let uri = format!("/Videos/{src}/stream?static=True&MediaSourceId={src}");
    assert_eq!(w.send(bare(&uri, ip)).await.status, StatusCode::OK);
    // The old file id as the path id is covered by the same grant.
    let old = format!(
        "/Videos/{}/stream?static=True&MediaSourceId={}",
        w.movie_file, w.movie_file
    );
    assert_eq!(w.send(bare(&old, ip)).await.status, StatusCode::OK);
}

#[tokio::test]
async fn tokenless_requests_stay_refused_without_a_grant() {
    let w = world();
    let uri = format!("/Videos/{}/stream?static=true", w.movie);
    for ip in ["192.168.1.31", "8.8.8.8"] {
        assert_eq!(
            w.send(bare(&uri, ip)).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    // A request for a transcode, other routes and unknown ids: 401 too.
    for uri in [
        format!("/Videos/{}/stream?VideoCodec=h264", w.movie),
        format!("/Videos/{}/master.m3u8", w.movie),
        format!("/Items/{}/Download", w.movie),
        format!("/Items/{}", w.movie),
        format!("/Audio/{}/stream", w.movie),
    ] {
        assert_eq!(
            w.send(bare(&uri, "192.168.1.31")).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
}
