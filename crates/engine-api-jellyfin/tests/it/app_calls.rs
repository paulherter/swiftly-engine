//! What Swiftly Player and Swiftly Music ask for besides searching, in their own words: long
//! pages, playlists, a title by its TMDB number, lists of names, music genres, watching again.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::Method;
use engine_domain::*;
use serde_json::Value;

use crate::common::*;
use crate::music::seed;

async fn ask(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, 200, "{uri}");
    r.json()
}

fn names(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

fn song(lib: Id, album: Id, n: usize) -> ItemUpsert {
    let title = format!("Song {n:04}");
    let mut up = item(
        lib,
        ItemKind::Track,
        &title,
        &format!("track:{title}"),
        Some(ParentRef::Existing(album)),
        None,
        vec![],
    );
    up.provider_ids.clear();
    up
}

/// Music pages an artist's songs by 1500 and goes on 1500 further: a shorter page is a gap.
#[tokio::test]
async fn a_page_is_as_long_as_the_app_asked() {
    let w = world();
    let m = seed(&w);
    let batch = (0..1600).map(|n| song(m.lib, m.album1, n)).collect();
    let ids = ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let t = w.login("alice").await;
    let base = "/Items?Recursive=true&IncludeItemTypes=Audio&SortBy=SortName&Limit=1500";
    let first = ask(&w, &t, base).await;
    assert_eq!(names(&first).len(), 1500);
    let rest = ask(&w, &t, &format!("{base}&StartIndex=1500")).await;
    let mut all = names(&first);
    all.extend(names(&rest));
    assert_eq!(
        all.len() as i64,
        first["TotalRecordCount"].as_i64().unwrap()
    );
    let mut once = all.clone();
    once.dedup();
    assert_eq!(once.len(), all.len(), "nothing twice");

    let list = TreePlaylist {
        rel_path: "All.m3u".into(),
        name: "All".into(),
        tracks: ids[..1300].to_vec(),
        missing: 0,
    };
    ItemRepo::set_tree_playlists(&w.repos, m.lib, vec![list], false, 1).unwrap();
    let v = ask(&w, &t, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    let id = v["Items"][0]["Id"].as_str().unwrap().to_owned();
    let v = ask(&w, &t, &format!("/Playlists/{id}/Items?Limit=2000")).await;
    assert_eq!(names(&v).len(), 1300);
    assert_eq!(v["Items"][1299]["Name"], "Song 1299");
}

fn road(w: &World, m: &crate::music::Music) {
    let list = TreePlaylist {
        rel_path: "Road.m3u".into(),
        name: "Road".into(),
        tracks: vec![m.t_mp3, m.t_flac],
        missing: 0,
    };
    ItemRepo::set_tree_playlists(&w.repos, m.lib, vec![list], false, 1).unwrap();
}

/// The songs of a playlist say what file they are, as the songs of an album do.
#[tokio::test]
async fn songs_of_a_playlist_carry_the_sources_that_were_asked_for() {
    let w = world();
    let m = seed(&w);
    road(&w, &m);
    let t = w.login("alice").await;
    let v = ask(&w, &t, "/Items?IncludeItemTypes=Playlist&Recursive=true").await;
    let id = v["Items"][0]["Id"].as_str().unwrap().to_owned();
    for uri in [
        format!("/Playlists/{id}/Items?Fields=MediaSources"),
        format!("/Items?ParentId={id}&Fields=MediaSources"),
    ] {
        let v = ask(&w, &t, &uri).await;
        assert_eq!(names(&v), ["Song Two", "Song One"]);
        for (i, want) in ["mp3", "flac"].iter().enumerate() {
            let src = &v["Items"][i]["MediaSources"][0];
            assert_eq!(src["Container"], *want, "{uri}: {v}");
        }
    }
    let v = ask(&w, &t, &format!("/Playlists/{id}/Items")).await;
    assert!(v["Items"][0].get("MediaSources").is_none(), "{v}");
}

#[tokio::test]
async fn playlists_of_the_media_type_asked_for() {
    let w = world();
    let m = seed(&w);
    road(&w, &m);
    let t = w.login("alice").await;
    let base = "/Items?IncludeItemTypes=Playlist&Recursive=true";
    let of = |v: Value| (names(&v).len(), v["TotalRecordCount"].as_i64().unwrap());
    assert_eq!(
        of(ask(&w, &t, &format!("{base}&MediaTypes=Audio")).await),
        (1, 1)
    );
    assert_eq!(
        of(ask(&w, &t, &format!("{base}&MediaTypes=Video")).await),
        (0, 0)
    );
    assert_eq!(of(ask(&w, &t, base).await), (1, 1));
}

/// Asked for together with other kinds, playlists were left out. They stand behind the titles, read on as one list.
#[tokio::test]
async fn playlists_among_other_kinds() {
    let w = world();
    let m = seed(&w);
    road(&w, &m);
    let t = w.login("alice").await;
    let albums = ask(&w, &t, "/Items?IncludeItemTypes=MusicAlbum&Recursive=true").await;
    let mut want = names(&albums);
    assert!(want.len() > 1);
    want.push("Road".into());
    let base = "/Items?IncludeItemTypes=MusicAlbum,Playlist&Recursive=true";
    let v = ask(&w, &t, base).await;
    assert_eq!(names(&v), want);
    assert_eq!(v["TotalRecordCount"], want.len());
    let mut read = Vec::new();
    for start in 0..=want.len() {
        let v = ask(&w, &t, &format!("{base}&StartIndex={start}&Limit=1")).await;
        assert_eq!(v["TotalRecordCount"], want.len());
        read.extend(names(&v));
    }
    assert_eq!(read, want);
    let v = ask(
        &w,
        &t,
        &format!("{base}&StartIndex=90&EnableTotalRecordCount=false"),
    )
    .await;
    assert!(names(&v).is_empty(), "{v}");
    // What is asked about titles only is no question for a playlist.
    let v = ask(&w, &t, &format!("{base}&Filters=IsFavorite")).await;
    assert!(!names(&v).contains(&"Road".into()), "{v}");
}

#[tokio::test]
async fn a_title_by_its_number_at_a_provider() {
    let w = world();
    let mut up = item(
        w.lib_movies,
        ItemKind::Movie,
        "Zulu",
        "movie:zulu",
        None,
        None,
        vec![],
    );
    up.provider_ids = vec![
        (Provider::Tmdb, "14433".into()),
        (Provider::Imdb, "tt0058777".into()),
    ];
    ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap();
    let t = w.login("bob").await;
    let base = "/Items?Recursive=true&IncludeItemTypes=Movie&AnyProviderIdEquals=";
    for q in [
        "tmdb.14433",
        "Tmdb.14433",
        "imdb.tt0058777",
        "tmdb.1,imdb.tt0058777",
    ] {
        let v = ask(&w, &t, &format!("{base}{q}")).await;
        assert_eq!(names(&v), ["Zulu"], "{q}");
        assert_eq!(v["TotalRecordCount"], 1, "{q}");
    }
    for q in ["tmdb.1", "imdb.14433", "nobody.14433", "14433"] {
        let v = ask(&w, &t, &format!("{base}{q}")).await;
        assert_eq!(v["TotalRecordCount"], 0, "{q}");
    }
    // Still only what the person may see: "Secret" has the same number as "Movie".
    let v = ask(&w, &t, &format!("{base}tmdb.603")).await;
    assert_eq!(names(&v), ["Movie"]);
}

/// A list of names for the letters or for counting: no pictures, no state.
#[tokio::test]
async fn a_list_without_pictures_and_state_has_neither() {
    let w = world();
    let t = w.login("alice").await;
    let base = "/Items?Recursive=true&IncludeItemTypes=Movie,Series,Episode&SortBy=SortName";
    let full = ask(&w, &t, base).await;
    let film = |v: &Value| -> Value {
        let list = v["Items"].as_array().unwrap();
        list.iter().find(|i| i["Name"] == "Movie").unwrap().clone()
    };
    assert_eq!(film(&full)["ImageTags"]["Primary"], "tag123");
    assert!(film(&full)["UserData"].is_object());
    let lean = ask(
        &w,
        &t,
        &format!("{base}&EnableImages=false&EnableUserData=false"),
    )
    .await;
    assert_eq!(names(&lean), names(&full));
    for i in lean["Items"].as_array().unwrap() {
        assert_eq!(i["ImageTags"], serde_json::json!({}), "{i}");
        assert!(i.get("UserData").is_none(), "{i}");
    }
    // Each switch on its own.
    let v = ask(&w, &t, &format!("{base}&EnableImages=false")).await;
    assert!(film(&v)["UserData"].is_object());
    assert_eq!(film(&v)["ImageTags"], serde_json::json!({}));
    let v = ask(&w, &t, &format!("{base}&EnableUserData=false")).await;
    assert_eq!(film(&v)["ImageTags"]["Primary"], "tag123");
    assert!(film(&v).get("UserData").is_none());
}

#[tokio::test]
async fn music_genres_with_their_numbers_from_the_library_asked_for() {
    let w = world();
    let m = seed(&w);
    w.repos.set_genres(m.album1, &["Rock"]);
    w.repos.set_genres(m.album2, &["Jazz"]);
    let t = w.login("alice").await;
    let v = ask(&w, &t, "/MusicGenres?Fields=ItemCounts").await;
    assert_eq!(names(&v), ["Jazz", "Rock"]);
    let counts = |i: usize| {
        let g = &v["Items"][i];
        (g["AlbumCount"].as_i64(), g["SongCount"].as_i64())
    };
    assert_eq!(counts(0), (Some(1), Some(1)));
    assert_eq!(counts(1), (Some(1), Some(2)));
    let v = ask(&w, &t, &format!("/MusicGenres?parentId={}", m.lib)).await;
    assert_eq!(names(&v), ["Jazz", "Rock"]);
    assert!(v["Items"][0].get("AlbumCount").is_none(), "only when asked");
    let v = ask(&w, &t, &format!("/MusicGenres?parentId={}", w.lib_movies)).await;
    assert_eq!(v["TotalRecordCount"], 0);
}

/// "Watch again" of the Player: a finished series goes on behind the episode seen last.
#[tokio::test]
async fn a_long_page_reads_its_list_once() {
    let w = world();
    let films: Vec<ItemUpsert> = (0..2_200)
        .map(|n| {
            let title = format!("Reel {n:04}");
            let key = format!("movie:{title}");
            let mut up = item(
                w.lib_movies,
                ItemKind::Movie,
                &title,
                &key,
                None,
                None,
                vec![],
            );
            up.provider_ids.clear();
            up
        })
        .collect();
    ItemRepo::upsert_batch(&w.repos, films).unwrap();
    let t = w.login("alice").await;
    let base = "/Items?Recursive=true&IncludeItemTypes=Movie&SortBy=SortName&Limit=2000";
    let before = w.repos.rows_listed();
    let v = ask(&w, &t, base).await;
    assert_eq!(names(&v).len(), 2_000);
    let read = w.repos.rows_listed() - before;
    assert!(read <= 2_100, "{read} rows were read for a page of 2000");
    let v = ask(&w, &t, &format!("{base}&StartIndex=2000")).await;
    assert_eq!(names(&v)[..2], names(&ask(&w, &t, "/Items?Recursive=true&IncludeItemTypes=Movie&SortBy=SortName&Limit=2&StartIndex=2000").await)[..]);
}

/// Three seasons are seen, a fourth is new; somebody begins again from the start.
#[tokio::test]
async fn watching_again_goes_on_after_the_episode_seen_last() {
    let w = world();
    let mut batch = vec![item(
        w.lib_shows,
        ItemKind::Series,
        "Again",
        "series:again",
        None,
        None,
        vec![],
    )];
    let mut eps = Vec::new();
    for season in 1..=4u32 {
        let at = batch.len();
        let n = |episode| Numbers {
            season: Some(season),
            episode,
            ..Numbers::default()
        };
        batch.push(item(
            w.lib_shows,
            ItemKind::Season,
            &format!("Again {season}"),
            &format!("season:again:{season}"),
            Some(ParentRef::InBatch(0)),
            Some(n(None)),
            vec![],
        ));
        for e in 1..=4u32 {
            eps.push(batch.len());
            batch.push(item(
                w.lib_shows,
                ItemKind::Episode,
                &format!("S{season}E{e}"),
                &format!("episode:again:{season}:{e}"),
                Some(ParentRef::InBatch(at)),
                Some(n(Some(e))),
                vec![],
            ));
        }
    }
    for u in &mut batch {
        u.provider_ids.clear();
    }
    let ids = ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let show = ids[0];
    let eps: Vec<Id> = eps.into_iter().map(|i| ids[i]).collect();
    let t = w.login("alice").await;
    // Seasons 1 to 3, then the first three episodes once more.
    for ep in eps[..12].iter().chain(&eps[..3]) {
        let uri = format!("/UserPlayedItems/{ep}?userId={}", w.alice);
        let r = w.send(get(&uri).method(Method::POST).token(&t)).await;
        assert_eq!(r.status, 200);
        w.clock
            .fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
    }
    let base = format!("/Shows/NextUp?userId={}&SeriesId={show}", w.alice);
    let v = ask(&w, &t, &format!("{base}&EnableRewatching=true")).await;
    assert_eq!(names(&v), ["S1E4"]);
}

#[tokio::test]
async fn next_up_goes_on_in_a_finished_series_when_asked() {
    let w = world();
    let t = w.login("alice").await;
    for ep in [w.ep2, w.ep1] {
        let r = w
            .send(
                get(&format!("/UserPlayedItems/{ep}?userId={}", w.alice))
                    .method(Method::POST)
                    .token(&t),
            )
            .await;
        assert_eq!(r.status, 200);
        w.clock
            .fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
    }
    let base = format!("/Shows/NextUp?userId={}", w.alice);
    assert!(names(&ask(&w, &t, &base).await).is_empty());
    let v = ask(&w, &t, &format!("{base}&EnableRewatching=false")).await;
    assert!(names(&v).is_empty());
    let v = ask(&w, &t, &format!("{base}&EnableRewatching=true")).await;
    assert_eq!(names(&v), ["Second"]);
}
