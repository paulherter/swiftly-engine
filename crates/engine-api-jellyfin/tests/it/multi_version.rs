//! SCAN-2: `Movie (2020) - 1080p.mkv` and `Movie (2020) - Director's Cut.mkv` are ONE item with
//! two MediaSources in every list a Jellyfin client reads (Items, Latest, Resume).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::Method;
use common::*;
use engine_domain::*;
use serde_json::{Value, json};

pub(crate) fn two_versions(w: &World) -> Id {
    two_versions_rated(w, None)
}

/// The same item with a probed bit rate (bit/s) per file: first the 1080p, then the cut.
pub(crate) fn two_versions_rated(w: &World, rates: Option<(i64, i64)>) -> Id {
    let lib = w.lib_movies;
    let dir = DirRef {
        library: lib,
        abs_path: w.root.join("movies").join("Edition (2020)"),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let media = |bps: i64| Tier1Info {
        container: "matroska".into(),
        duration_ms: Some(600_000),
        bitrate: Some(bps),
        streams: vec![
            StreamRow {
                idx: 0,
                kind: Some(StreamKind::Video),
                codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                bit_depth: Some(8),
                ..StreamRow::default()
            },
            StreamRow {
                idx: 1,
                kind: Some(StreamKind::Audio),
                codec: Some("aac".into()),
                channels: Some(2),
                ..StreamRow::default()
            },
        ],
        tags: None,
    };
    let f = |name: &str, label: &str, bps: Option<i64>| FileUpsert {
        dir: dir.clone(),
        name: name.into(),
        size: 10,
        mtime_ns: 5,
        created_ms: Some(1),
        inode: None,
        kind: FileKind::Video,
        part_no: None,
        version_label: Some(label.into()),
        probe_tier: 0,
        media: bps.map(media),
        existing_file: None,
    };
    let up = ItemUpsert {
        library: lib,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: "scan2:edition".into(),
        content_key: "scan2:edition".into(),
        title: "Edition".into(),
        original_title: None,
        sort_title: "edition".into(),
        year: Some(2020),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![
            f("Edition (2020) - 1080p.mkv", "1080p", rates.map(|r| r.0)),
            f(
                "Edition (2020) - Director's Cut.mkv",
                "Director's Cut",
                rates.map(|r| r.1),
            ),
        ],
    };
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap()[0]
}

fn check(list: &[Value], id: Id, what: &str) {
    let hits: Vec<_> = list.iter().filter(|i| i["Id"] == id.to_string()).collect();
    assert_eq!(hits.len(), 1, "{what}: the movie is listed once: {list:?}");
    let src = hits[0]["MediaSources"]
        .as_array()
        .unwrap_or_else(|| panic!("{what}: no MediaSources"));
    let names: Vec<&str> = src.iter().map(|s| s["Name"].as_str().unwrap()).collect();
    assert_eq!(names, ["1080p", "Director's Cut"], "{what}");
}

async fn list(w: &World, t: &str, path: &str) -> Vec<Value> {
    let v = w.send(get(path).token(t)).await.json();
    v["Items"].as_array().or(v.as_array()).unwrap().clone()
}

#[tokio::test]
async fn items_latest_and_resume_show_one_item_with_two_sources() {
    let w = world();
    let id = two_versions(&w);
    let t = w.login("alice").await;
    let items = list(
        &w,
        &t,
        "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=MediaSources&SearchTerm=Edition",
    )
    .await;
    check(&items, id, "Items");
    let latest = list(&w, &t, "/Items/Latest?Fields=MediaSources&Limit=20").await;
    check(&latest, id, "Latest");
    let r = w
        .send(
            get("/Sessions/Playing/Progress")
                .method(Method::POST)
                .token(&t)
                .json(
                    json!({"ItemId": id.to_string(), "PositionTicks": 600_000_000i64,
                    "IsPaused": false, "PlayMethod": "DirectPlay", "CanSeek": true}),
                ),
        )
        .await;
    assert_eq!(r.status.as_u16(), 204);
    let resume = list(&w, &t, "/UserItems/Resume?Fields=MediaSources").await;
    check(&resume, id, "Resume");
}

pub(crate) async fn source_ids(w: &World, t: &str, id: Id, max_bps: i64) -> Vec<String> {
    let pb = w
        .send(
            get(&format!("/Items/{id}/PlaybackInfo"))
                .token(t)
                .method(Method::POST)
                .json(json!({"MaxStreamingBitrate": max_bps})),
        )
        .await
        .json();
    pb["MediaSources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["Name"].as_str().unwrap().to_owned())
        .collect()
}

/// WP-U4: under a low `MaxStreamingBitrate` the smaller file of the item comes first.
#[tokio::test]
async fn a_low_limit_puts_the_file_that_fits_first() {
    let w = world();
    let id = two_versions_rated(&w, Some((10_900_000, 2_500_000)));
    let t = w.login("alice").await;
    assert_eq!(
        source_ids(&w, &t, id, 3_000_000).await,
        ["Director's Cut", "1080p"]
    );
    // A high limit changes nothing: the first file stays first.
    assert_eq!(
        source_ids(&w, &t, id, 1_000_000_000).await,
        ["1080p", "Director's Cut"]
    );
    // The item itself still lists the files in their own order.
    let item = w.send(get(&format!("/Items/{id}")).token(&t)).await.json();
    assert_eq!(item["MediaSources"][0]["Name"], "1080p");
}

/// A stop names the version that played: the longer cut is not over where the short one ends.
#[tokio::test]
async fn a_stop_counts_by_the_length_of_the_version_that_played() {
    let w = world();
    let id = two_versions_rated(&w, Some((8_000_000, 9_000_000)));
    let row = ItemRepo::by_id(&w.repos, id).unwrap().unwrap();
    let min = 60_000;
    let file = |label: &str, length: i64| {
        let of = |f: &&FileRow| f.version_label.as_deref() == Some(label);
        let f = row.files.iter().find(of).unwrap().id;
        let mut i = FileRepo::media_info(&w.repos, f).unwrap().unwrap();
        i.duration_ms = Some(length);
        FileRepo::set_probe(&w.repos, f, i).unwrap();
        f
    };
    let short = file("1080p", 90 * min);
    let cut = file("Director's Cut", 150 * min);
    let t = w.login("alice").await;
    let r = w
        .send(
            get("/Sessions/Playing/Stopped")
                .method(Method::POST)
                .token(&t)
                .json(
                    json!({"ItemId": id.to_string(), "MediaSourceId": cut.to_string(),
                    "PositionTicks": 100 * min * 10_000}),
                ),
        )
        .await;
    assert_eq!(r.status.as_u16(), 204);
    let d = UserItemDataRepo::get(&w.repos, w.alice, &row.content_key)
        .unwrap()
        .unwrap();
    assert_eq!((d.played, d.position_ms), (false, 100 * min));
    // An app that goes on takes the first source: the cut, with its own id and its own length.
    let item = w.send(get(&format!("/Items/{id}")).token(&t)).await.json();
    assert_eq!(item["MediaSources"][0]["Id"], cut.to_string());
    assert_eq!(item["MediaSources"][1]["Id"], id.to_string());
    let pct = item["UserData"]["PlayedPercentage"].as_f64().unwrap();
    assert!((pct - 100.0 * 100.0 / 150.0).abs() < 0.01, "{pct}");
    // A place in the first file leaves the order alone.
    let r = w
        .send(
            get("/Sessions/Playing/Stopped")
                .method(Method::POST)
                .token(&t)
                .json(
                    json!({"ItemId": id.to_string(), "MediaSourceId": short.to_string(),
                    "PositionTicks": 40 * min * 10_000}),
                ),
        )
        .await;
    assert_eq!(r.status.as_u16(), 204);
    let item = w.send(get(&format!("/Items/{id}")).token(&t)).await.json();
    assert_eq!(item["MediaSources"][0]["Name"], "1080p");
}

/// A film in a folder of its own with one file that is really there.
fn film_in(w: &World, folder: &str, tmdb: Option<&str>, imdb: Option<&str>) -> Id {
    let path = w.root.join("movies").join(folder);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join(format!("{folder}.mkv")), b"a film").unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: path,
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let ids = [(Provider::Tmdb, tmdb), (Provider::Imdb, imdb)];
    let up = ItemUpsert {
        library: w.lib_movies,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: folder.into(),
        content_key: format!("name:movie:{folder}"),
        title: folder.into(),
        original_title: None,
        sort_title: folder.to_lowercase(),
        year: Some(2009),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: (ids.into_iter())
            .filter_map(|(p, id)| id.map(|i| (p, i.to_owned())))
            .collect(),
        files: vec![FileUpsert {
            dir,
            name: format!("{folder}.mkv"),
            size: 6,
            mtime_ns: 5,
            created_ms: Some(1),
            inode: None,
            kind: FileKind::Video,
            part_no: None,
            version_label: None,
            probe_tier: 0,
            media: None,
            existing_file: None,
        }],
    };
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap()[0]
}

async fn sources(w: &World, t: &str, id: Id) -> Vec<String> {
    let v = w.send(get(&format!("/Items/{id}")).token(t)).await.json();
    let all = v["MediaSources"].as_array().unwrap().iter();
    all.map(|s| s["Path"].as_str().unwrap_or_default().to_owned())
        .map(|p| p.rsplit('/').next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn two_folders_with_one_number_are_one_film_with_two_versions() {
    let w = world_that_deletes();
    let a = film_in(&w, "Der Film", Some("4711"), None);
    let b = film_in(&w, "The Film", Some("4711"), Some("tt5"));
    let c = film_in(&w, "Film by IMDb", None, Some("tt5"));
    let other = film_in(&w, "Another Film", Some("4712"), None);
    set_admin(&w);
    let t = w.login("alice").await;
    // The same versions in the same order, whichever entry is opened.
    for id in [a, b, c] {
        let all = sources(&w, &t, id).await;
        assert_eq!(all, ["Der Film.mkv", "Film by IMDb.mkv", "The Film.mkv"]);
    }
    assert_eq!(sources(&w, &t, other).await, ["Another Film.mkv"]);
    let all = list(
        &w,
        &t,
        "/Items?Recursive=true&IncludeItemTypes=Movie&Fields=MediaSources",
    )
    .await;
    let shown = |id: Id| all.iter().filter(|i| i["Id"] == id.to_string()).count();
    assert_eq!(shown(a) + shown(b) + shown(c), 1, "{all:?}");
    assert_eq!(shown(other), 1);
    // The file of the other entry plays under this one.
    let of_b = ItemRepo::by_id(&w.repos, b).unwrap().unwrap().files[0].id;
    let uri = |id: Id| format!("/Videos/{a}/stream?static=true&MediaSourceId={id}");
    let r = w.send(get(&uri(of_b)).token(&t)).await;
    assert_eq!(r.status, axum::http::StatusCode::OK);
    let of_other = ItemRepo::by_id(&w.repos, other).unwrap().unwrap().files[0].id;
    let r = w.send(get(&uri(of_other)).token(&t)).await;
    assert_ne!(
        r.status,
        axum::http::StatusCode::OK,
        "another film is no version"
    );
    // Deleting one entry takes its own file only.
    let r = w
        .send(get(&format!("/Items/{a}")).method(Method::DELETE).token(&t))
        .await;
    assert_eq!(r.status, axum::http::StatusCode::NO_CONTENT);
    let movies = w.root.join("movies");
    assert!(!movies.join("Der Film/Der Film.mkv").exists());
    assert!(movies.join("The Film/The Film.mkv").exists());
    assert_eq!(
        sources(&w, &t, b).await,
        ["Film by IMDb.mkv", "The Film.mkv"]
    );
}

fn set_admin(w: &World) {
    let mut p = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    p.is_administrator = true;
    p.enable_content_deletion = true;
    UserRepo::set_policy(&w.repos, w.alice, p).unwrap();
}
