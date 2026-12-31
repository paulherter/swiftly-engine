//! SCAN-2: the Swiftly API lists a season's episodes with the specials that air in it, and a
//! movie with two files is one item whose versions the plan can pick by `fileId`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::json;

#[tokio::test]
async fn season_list_has_the_specials_that_air_in_it() {
    let w = world();
    let l = w.lib_shows;
    let nums = |season, ep, bs, be, af| {
        Some(Numbers {
            season: Some(season),
            episode: ep,
            airs_before_season: bs,
            airs_before_episode: be,
            airs_after_season: af,
            ..Numbers::default()
        })
    };
    let mk = |title: &str, kind, parent, numbers| {
        item(
            l,
            kind,
            title,
            &format!("scan2:{title}"),
            parent,
            numbers,
            vec![],
        )
    };
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            mk("Airs", ItemKind::Series, None, None),
            mk(
                "Specials",
                ItemKind::Season,
                Some(ParentRef::InBatch(0)),
                nums(0, None, None, None, None),
            ),
            mk(
                "Season 1",
                ItemKind::Season,
                Some(ParentRef::InBatch(0)),
                nums(1, None, None, None, None),
            ),
            mk(
                "E1",
                ItemKind::Episode,
                Some(ParentRef::InBatch(2)),
                nums(1, Some(1), None, None, None),
            ),
            mk(
                "E2",
                ItemKind::Episode,
                Some(ParentRef::InBatch(2)),
                nums(1, Some(2), None, None, None),
            ),
            mk(
                "Before E2",
                ItemKind::Episode,
                Some(ParentRef::InBatch(1)),
                nums(0, Some(1), Some(1), Some(2), None),
            ),
            mk(
                "After S1",
                ItemKind::Episode,
                Some(ParentRef::InBatch(1)),
                nums(0, Some(2), None, None, Some(1)),
            ),
            mk(
                "Loose",
                ItemKind::Episode,
                Some(ParentRef::InBatch(1)),
                nums(0, Some(3), None, None, None),
            ),
        ],
    )
    .unwrap();
    let t = w.login("alice").await;
    let titles = |v: serde_json::Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["title"].as_str().unwrap().to_owned())
            .collect()
    };
    let s1 = w
        .send(get(&format!("/items?parentId={}&kind=episode", ids[2])).token(&t))
        .await;
    assert_eq!(s1.status, StatusCode::OK);
    let v = s1.json();
    assert_eq!(v["total"], 4);
    assert_eq!(titles(v), ["E1", "Before E2", "E2", "After S1"]);
    let s0 = w
        .send(get(&format!("/items?parentId={}&kind=episode", ids[1])).token(&t))
        .await;
    assert_eq!(titles(s0.json()), ["Before E2", "After S1", "Loose"]);
}

const EDITIONS: [&str; 2] = [
    "Edition (2020) - 1080p.mkv",
    "Edition (2020) - Director's Cut.mkv",
];

/// One film with two versions.
fn edition(w: &World) -> Id {
    let dir_path = w.root.join("movies").join("Edition (2020)");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: dir_path.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let files: Vec<_> = EDITIONS
        .iter()
        .map(|n| {
            std::fs::write(dir_path.join(n), bytes_of(MOVIE_SIZE)).unwrap();
            let mut f = file(&dir, n, MOVIE_SIZE as u64);
            f.version_label = Some(
                n.rsplit(" - ")
                    .next()
                    .unwrap()
                    .trim_end_matches(".mkv")
                    .to_owned(),
            );
            f
        })
        .collect();
    let mut film = item(
        w.lib_movies,
        ItemKind::Movie,
        "Edition",
        "scan2:edition",
        None,
        None,
        files,
    );
    // Another film than the one of the world, so another number.
    film.provider_ids = vec![(engine_domain::Provider::Tmdb, "604".into())];
    ItemRepo::upsert_batch(&w.repos, vec![film]).unwrap()[0]
}

/// The longer cut is not over where the short version ends.
#[tokio::test]
async fn each_version_is_watched_by_its_own_length() {
    let w = world();
    let id = edition(&w);
    let film = ItemRepo::by_id(&w.repos, id).unwrap().unwrap();
    let min = 60_000;
    let file = |name: &str, length: i64| {
        let f = film.files.iter().find(|f| f.name == name).unwrap().id;
        let mut i = FileRepo::media_info(&w.repos, f)
            .unwrap()
            .unwrap_or_default();
        i.duration_ms = Some(length);
        FileRepo::set_probe(&w.repos, f, i).unwrap();
        f
    };
    let short = file(EDITIONS[0], 90 * min);
    let long = file(EDITIONS[1], 150 * min);
    let t = w.login("alice").await;
    let caps = json!({"containers": ["matroska"], "videoCodecs": ["h264"], "audioCodecs": ["aac"],
        "subtitles": ["subrip"], "maxHeight": 2160, "hdr": true, "dv": false});
    let stop = async |file: Id, at: i64| {
        w.clock
            .fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
        let ask =
            json!({"itemId": id.to_string(), "fileId": file.to_string(), "capabilities": caps});
        let plan = get("/playback/plan").method(Method::POST).token(&t);
        let p = w.send(plan.json(ask)).await.json();
        let session = p["playSessionId"].as_str().unwrap().to_owned();
        let r = get(&format!("/playback/{session}/stop"))
            .method(Method::POST)
            .token(&t);
        let r = w.send(r.json(json!({"positionMs": at}))).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
        let d = UserItemDataRepo::get(&w.repos, w.alice, &film.content_key).unwrap();
        let d = d.unwrap();
        (d.played, d.position_ms)
    };
    assert_eq!(stop(long, 100 * min).await, (false, 100 * min));
    // Going on without a named file goes on in the cut, not behind the end of the short one.
    let data = || async {
        w.send(get(&format!("/user-data/{id}")).token(&t))
            .await
            .json()
    };
    assert_eq!(data().await["positionFileId"], long.to_string());
    let from = async |at: i64| {
        let ask = json!({"itemId": id.to_string(), "startMs": at, "capabilities": caps});
        let plan = get("/playback/plan").method(Method::POST).token(&t);
        w.send(plan.json(ask)).await.json()["fileId"].clone()
    };
    assert_eq!(from(100 * min).await, long.to_string());
    assert_eq!(from(0).await, short.to_string(), "from the start as ever");
    assert_eq!(stop(short, 40 * min).await, (false, 40 * min));
    assert!(data().await.get("positionFileId").is_none());
    assert_eq!(from(40 * min).await, short.to_string());
    assert_eq!(stop(short, 85 * min).await, (true, 0));
}

#[tokio::test]
async fn one_movie_two_files_and_the_plan_picks_one_by_file_id() {
    let w = world();
    let id = edition(&w);
    let t = w.login("alice").await;
    let all = w
        .send(get("/items?kind=movie&search=Edition").token(&t))
        .await
        .json();
    let hits: Vec<_> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["id"] == id.to_string())
        .collect();
    assert_eq!(hits.len(), 1, "one item: {all}");
    let fl = hits[0]["files"].as_array().unwrap();
    let fnames: Vec<&str> = fl.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(fnames, EDITIONS);
    let caps = json!({"containers": ["matroska", "mp4"], "videoCodecs": ["h264"], "audioCodecs": ["aac", "eac3"],
        "subtitles": ["subrip"], "maxHeight": 2160, "hdr": true, "dv": false});
    for f in fl {
        let r = w
            .send(
                get("/playback/plan").method(Method::POST).token(&t).json(
                    json!({"itemId": id.to_string(), "fileId": f["id"], "capabilities": caps}),
                ),
            )
            .await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(
            r.json()["fileId"],
            f["id"],
            "the plan plays the version asked for"
        );
    }
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(&t)
                .json(json!({"itemId": id.to_string(), "capabilities": caps})),
        )
        .await;
    assert_eq!(
        r.json()["fileId"],
        fl[0]["id"],
        "no choice: the first version"
    );
}

/// A version in a folder of its own names its entry: that is the one to match again.
#[tokio::test]
async fn a_version_of_another_entry_names_it() {
    let w = world();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: w.root.join("movies").join("Movie 4K"),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let other = item(
        w.lib_movies,
        ItemKind::Movie,
        "Movie 4K",
        "scan2:4k",
        None,
        None,
        vec![file(&dir, "Movie 4K.mkv", MOVIE_SIZE as u64)],
    );
    let other = ItemRepo::upsert_batch(&w.repos, vec![other]).unwrap()[0];
    let t = w.login("alice").await;
    let r = w.send(get(&format!("/items/{}", w.movie)).token(&t)).await;
    let of = |name: &str| {
        let v = r.json();
        let files = v["files"].as_array().unwrap().clone();
        files.into_iter().find(|f| f["name"] == name).unwrap()
    };
    assert_eq!(of("Movie 4K.mkv")["itemId"], other.to_string());
    let there = w.send(get(&format!("/items/{other}")).token(&t)).await;
    assert_eq!(there.json()["id"], other.to_string());
    assert!(of("Movie (2020).mkv").get("itemId").is_none());
}
