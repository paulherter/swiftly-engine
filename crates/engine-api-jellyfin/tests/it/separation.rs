//! Music stays apart from films: a client that asks for movies and shows (a film app, Infuse,
//! the web home) never gets a song, an album or an artist, and the music library is only a view.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use crate::music::seed;
use axum::http::StatusCode;
use engine_domain::*;
use serde_json::Value;

async fn ok(w: &World, t: &str, uri: &str) -> Value {
    let r = w.send(get(uri).token(t)).await;
    assert_eq!(r.status, StatusCode::OK, "{uri}");
    r.json()
}

/// The `Type` of every item of a plain list or a `{Items: [...]}` answer.
fn types(v: &Value) -> Vec<String> {
    let list = v.get("Items").unwrap_or(v);
    list.as_array()
        .unwrap()
        .iter()
        .map(|i| i["Type"].as_str().unwrap().to_owned())
        .collect()
}

const MUSIC_TYPES: [&str; 4] = ["Audio", "MusicAlbum", "MusicArtist", "Playlist"];

fn assert_video_only(what: &str, v: &Value) {
    for t in types(v) {
        assert!(
            !MUSIC_TYPES.contains(&t.as_str()),
            "{what}: {t} leaked: {v}"
        );
    }
}

#[tokio::test]
async fn film_clients_see_no_music_in_home_latest_lists_search_and_views() {
    let w = world();
    let m = seed(&w);
    let films = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Films".into(),
            kind: LibraryKind::Movies,
            roots: vec![w.root.join("films")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    ItemRepo::upsert_batch(
        &w.repos,
        vec![
            item(
                films.id,
                ItemKind::Movie,
                "Matrix Film",
                "mv:1",
                None,
                None,
                vec![],
            ),
            item(
                films.id,
                ItemKind::Series,
                "Show",
                "se:1",
                None,
                None,
                vec![],
            ),
            item(
                films.id,
                ItemKind::Season,
                "Season 1",
                "sn:1",
                Some(ParentRef::InBatch(1)),
                Some(Numbers {
                    season: Some(1),
                    ..Numbers::default()
                }),
                vec![],
            ),
            item(
                films.id,
                ItemKind::Episode,
                "Song Of The Show",
                "ep:1",
                Some(ParentRef::InBatch(2)),
                Some(Numbers {
                    season: Some(1),
                    episode: Some(1),
                    ..Numbers::default()
                }),
                vec![],
            ),
        ],
    )
    .unwrap();
    let t = w.login("alice").await;
    let uid = ok(&w, &t, "/Users/Me").await["Id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Latest with no library named: films and episodes only, with and without grouping.
    for q in [
        "",
        "?GroupItems=false",
        "?IncludeItemTypes=Movie,Episode&Limit=50",
    ] {
        let v = ok(&w, &t, &format!("/Users/{uid}/Items/Latest{q}")).await;
        assert!(!types(&v).is_empty(), "{q}: {v}");
        assert_video_only(&format!("latest{q}"), &v);
    }
    // Latest inside the film library.
    let v = ok(
        &w,
        &t,
        &format!("/Users/{uid}/Items/Latest?ParentId={}", films.id),
    )
    .await;
    assert_video_only("latest in films", &v);

    // The film and show lists, with and without a recursive walk of the film library.
    for q in [
        "Recursive=true&IncludeItemTypes=Movie,Series,Episode".to_owned(),
        format!("Recursive=true&ParentId={}", films.id),
        "Recursive=true&IncludeItemTypes=Movie,Series&SortBy=DateCreated&SortOrder=Descending"
            .to_owned(),
    ] {
        let v = ok(&w, &t, &format!("/Users/{uid}/Items?{q}")).await;
        assert!(!types(&v).is_empty(), "{q}: {v}");
        assert_video_only(&q, &v);
    }

    // A search for a word that is a song title and an episode title: the film kinds find only the episode.
    let v = ok(
        &w,
        &t,
        &format!("/Users/{uid}/Items?Recursive=true&SearchTerm=Song&IncludeItemTypes=Movie,Series,Episode"),
    )
    .await;
    assert_video_only("search", &v);
    assert_eq!(v["Items"].as_array().unwrap().len(), 1, "{v}");

    // Resume and next up come from watching, never from a song that was played.
    for path in [
        format!("/Users/{uid}/Items/Resume?MediaTypes=Video"),
        "/Shows/NextUp".to_owned(),
    ] {
        assert_video_only(&path, &ok(&w, &t, &path).await);
    }

    // The views: the music library is a view of its own (CollectionType music) next to the films.
    let v = ok(&w, &t, &format!("/Users/{uid}/Views")).await;
    let kinds: Vec<(String, String)> = v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["Id"].as_str().unwrap().replace('-', ""),
                i["CollectionType"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    let kind_of = |id: Id| {
        kinds
            .iter()
            .find(|(i, _)| *i == id.to_string().replace('-', ""))
            .map(|(_, k)| k.clone())
    };
    assert_eq!(kind_of(m.lib).as_deref(), Some("music"), "{v}");
    assert_eq!(kind_of(films.id).as_deref(), Some("movies"), "{v}");
}
