//! A playlist longer than one page: every song comes, and the queue keeps all of them.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::{Value, json};

use crate::common::{World, get, world};
use crate::music_api::add_music;

const N: usize = 5_300;

fn row(lib: Id, kind: ItemKind, title: String, parent: Option<ParentRef>) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("{kind:?}:{title}"),
        sort_title: title.to_lowercase(),
        title,
        original_title: None,
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

/// The playlist of alice and its songs in order.
fn long_list(w: &World, lib: Id, alice: &str) -> (Id, Vec<String>) {
    let mut rows = vec![
        row(lib, ItemKind::Artist, "Long".into(), None),
        row(
            lib,
            ItemKind::Album,
            "Longer".into(),
            Some(ParentRef::InBatch(0)),
        ),
    ];
    rows.extend((0..N).map(|n| {
        let parent = Some(ParentRef::InBatch(1));
        row(lib, ItemKind::Track, format!("Song {n:05}"), parent)
    }));
    let songs = ItemRepo::upsert_batch(&w.repos, rows).unwrap().split_off(2);
    let s = w.session(alice);
    let list = w
        .core
        .create_playlist(&s, "All", Some(PlaylistMedia::Audio), &[]);
    let list = list.unwrap().id;
    for some in songs.chunks(500) {
        w.core.add_to_playlist(&s, list, some, None).unwrap();
    }
    (list, songs.iter().map(Id::to_string).collect())
}

async fn read(w: &World, token: &str, path: &str) -> Value {
    let r = w.send(get(path).token(token)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}");
    r.json()
}

fn ids(v: &Value) -> Vec<String> {
    let all = v["tracks"].as_array().unwrap().iter();
    all.map(|t| t["id"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn a_playlist_of_5300_songs_comes_whole_in_pages_and_into_the_queue() {
    let w = world();
    let m = add_music(&w);
    let alice = w.login("alice").await;
    let (list, songs) = long_list(&w, m.lib, &alice);
    let path = format!("/music/playlists/{list}");

    let whole = read(&w, &alice, &path).await;
    assert_eq!(whole["playlist"]["trackCount"], N);
    assert!(ids(&whole) == songs, "all of them, in order");
    assert!(whole.get("nextAfter").is_none());

    let (mut got, mut after) = (Vec::new(), String::new());
    loop {
        let page = read(&w, &alice, &format!("{path}?limit=1500{after}")).await;
        assert_eq!(page["playlist"]["trackCount"], N, "the card is about all");
        got.extend(ids(&page));
        match page["nextAfter"].as_str() {
            Some(e) => after = format!("&after={e}"),
            None => break,
        }
    }
    assert!(got == songs, "the pages are the list");
    // What follows the first page in one go, as "play all" asks for it.
    let first = read(&w, &alice, &format!("{path}?limit=1500")).await;
    let rest = first["nextAfter"].as_str().unwrap();
    let rest = read(&w, &alice, &format!("{path}?after={rest}")).await;
    assert!(ids(&rest) == songs[1500..]);

    for (bad, status) in [
        (format!("{path}?limit=0"), StatusCode::BAD_REQUEST),
        (format!("{path}?after={list}"), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            w.send(get(&bad).token(&alice)).await.status,
            status,
            "{bad}"
        );
    }

    let put = get("/music/queue?tracks=false")
        .method(Method::PUT)
        .token(&alice);
    let r = w
        .send(put.json(json!({"trackIds": songs, "index": N - 1})))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["tracks"], json!([]), "a save needs no songs back");
    let patch = get("/music/queue?tracks=false")
        .method(Method::PATCH)
        .token(&alice);
    let r = w.send(patch.json(json!({"positionMs": 1234}))).await;
    assert_eq!(r.status, StatusCode::OK);
    let q = read(&w, &alice, "/music/queue").await;
    assert!(ids(&q) == songs, "the queue holds the whole playlist");
    assert_eq!(
        (&q["index"], &q["positionMs"]),
        (&json!(N - 1), &json!(1234))
    );
}
