//! Music apart from films in the Swiftly API: the video home has no Music row, a film list asked
//! for movies and shows holds no track, album or artist, and the music pages hold no movie.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{get, world};
use crate::music_api::add_music;
use serde_json::Value;

fn ids_in(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_video_home_and_film_lists_hold_no_music_and_the_music_pages_no_films() {
    let w = world();
    let m = add_music(&w);
    let films = w.add_movies(&["Film Alpha".to_owned(), "Film Beta".to_owned()]);
    let alice = w.login("alice").await;

    // Home: rows per library, never the music library, and none of its items anywhere.
    let home = w.send(get("/home").token(&alice)).await.json();
    let rows = home["latest"].as_array().unwrap();
    assert!(!rows.is_empty(), "{home}");
    for row in rows {
        assert_ne!(
            row["libraryId"],
            m.lib.to_string(),
            "music row on the video home"
        );
        for it in row["items"].as_array().unwrap() {
            let kind = it["kind"].as_str().unwrap();
            assert!(
                !["track", "album", "artist"].contains(&kind),
                "{kind} on the video home: {it}"
            );
        }
    }
    let text = home.to_string();
    for music in [m.t1, m.t2, m.t3, m.first, m.second, m.artist_a] {
        assert!(
            !text.contains(&music.to_string()),
            "music item {music} in the home"
        );
    }

    // Latest (no library named) and the film lists.
    for uri in [
        "/items/latest?limit=50",
        "/items/latest?limit=50&groupItems=false",
    ] {
        let v = w.send(get(uri).token(&alice)).await.json();
        let kinds: Vec<String> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap().to_owned())
            .collect();
        assert!(!kinds.is_empty(), "{uri}");
        assert!(
            kinds
                .iter()
                .all(|k| k == "movie" || k == "episode" || k == "series"),
            "{uri}: {kinds:?}"
        );
    }
    let v = w
        .send(get("/items?kind=movie,series&recursive=true").token(&alice))
        .await
        .json();
    let got = ids_in(&v, "items");
    for f in &films {
        assert!(got.contains(&f.to_string()));
    }
    assert!(got.iter().all(|i| {
        ![m.t1, m.first, m.artist_a]
            .iter()
            .any(|x| &x.to_string() == i)
    }));

    // The other way: no movie in any music list or search.
    for uri in [
        "/music/tracks?limit=200",
        "/music/albums?limit=200",
        "/music/artists?limit=200",
        "/music/search?q=Film",
        "/music/radio",
    ] {
        let r = w.send(get(uri).token(&alice)).await;
        let text = r.json().to_string();
        assert!(
            !text.contains("Film Alpha") && !text.contains("Film Beta"),
            "{uri}: {text}"
        );
    }
}
