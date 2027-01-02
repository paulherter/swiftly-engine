//! One rule set: what the Jellyfin and Swiftly APIs hide, this API hides too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::StatusCode;
use engine_domain::{MetaPatch, MetaRepo, UserRepo};

use crate::common::*;

/// Bob is kept from the hidden album by its age rating, by a tag of its NFO file, or because nobody
/// read that file yet.
fn both_ways() -> [World; 3] {
    let tagged = world();
    let free = MetaPatch {
        official_rating: Some("G".into()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&tagged.store, tagged.hidden, free, 1).unwrap();
    MetaRepo::file_tags(&tagged.store, tagged.hidden, &["Explicit".into()]).unwrap();
    let mut p = UserRepo::get(&tagged.store, tagged.bob)
        .unwrap()
        .unwrap()
        .policy;
    p.parental_rating = None;
    p.blocked_tags = vec!["explicit".into()];
    UserRepo::set_policy(&tagged.store, tagged.bob, p).unwrap();
    [world(), tagged, unread()]
}

fn unread() -> World {
    let w = world();
    let free = MetaPatch {
        official_rating: Some("G".into()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&w.store, w.hidden, free, 1).unwrap();
    let id = w.hidden.as_bytes().to_vec();
    w.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute("INSERT INTO item_unread(item_id) VALUES (?1)", [id])
                .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    w
}

#[tokio::test]
async fn a_hidden_album_and_its_songs_are_absent_everywhere() {
    for w in both_ways() {
        absent_everywhere(&w).await;
    }
}

async fn absent_everywhere(w: &World) {
    let hidden = [
        "Hidden Album",
        "Secret Song",
        &w.hidden.to_string(),
        &w.secret_song.to_string(),
    ];
    let everywhere = [
        "getArtists",
        "getIndexes",
        "getAlbumList2?type=newest",
        "getAlbumList2?type=alphabeticalByName",
        "getAlbumList2?type=alphabeticalByArtist",
        "getAlbumList2?type=random",
        "getAlbumList2?type=byYear&fromYear=2000&toYear=2030",
        "getAlbumList?type=newest",
        "getRandomSongs?size=50",
        "search3?query=",
        "search3?query=secret",
        "search3?query=hidden",
        "getStarred2",
    ];
    let a = w.call("alice", "getAlbumList2?type=newest").await;
    assert_eq!(a["albumList2"]["album"].as_array().unwrap().len(), 2);
    for e in everywhere {
        let j = w.call("bob", e).await;
        assert_eq!(j["status"], "ok", "{e}");
        let t = j.to_string();
        for h in &hidden {
            assert!(!t.contains(h), "{e} leaks {h}: {t}");
        }
    }
    let j = w.call("bob", "getAlbumList2?type=newest").await;
    assert_eq!(names(&j["albumList2"]["album"]), ["Safe Album"]);
    let j = w.call("bob", &format!("getArtist?id={}", w.artist)).await;
    assert_eq!(names(&j["artist"]["album"]), ["Safe Album"]);
    let j = w
        .call("bob", &format!("getMusicDirectory?id={}", w.artist))
        .await;
    assert_eq!(names(&j["directory"]["child"]), ["Safe Album"]);
    let j = w.call("bob", "search3?query=song").await;
    assert_eq!(names(&j["searchResult3"]["song"]), ["Song One", "Song Two"]);
}

#[tokio::test]
async fn hidden_items_are_not_found_by_id_in_any_endpoint() {
    for w in both_ways() {
        not_found_by_id(&w).await;
    }
}

async fn not_found_by_id(w: &World) {
    for e in [
        format!("getAlbum?id={}", w.hidden),
        format!("getSong?id={}", w.secret_song),
        format!("getMusicDirectory?id={}", w.hidden),
        format!("getCoverArt?id={}", w.secret_song),
        format!("stream?id={}", w.secret_song),
        format!("download?id={}", w.secret_song),
        format!("getLyricsBySongId?id={}", w.secret_song),
        format!("scrobble?id={}", w.secret_song),
        format!("star?id={}", w.secret_song),
        format!("star?albumId={}", w.hidden),
    ] {
        let r = w
            .get(&format!("/rest/{e}&u=bob&p=secret-pass&f=json"))
            .await;
        let j = r.json();
        assert_eq!(j["status"], "failed", "{e}: {}", r.text());
        assert_eq!(j["error"]["code"], 70, "{e}");
    }
    let j = w
        .call("alice", &format!("getSong?id={}", w.secret_song))
        .await;
    assert_eq!(j["song"]["playCount"].as_i64().unwrap_or(0), 0);
    assert!(j["song"]["starred"].is_null());
}

#[tokio::test]
async fn a_hidden_song_stays_out_of_a_playlist_and_can_not_be_added() {
    let w = world();
    let j = w
        .call(
            "bob",
            &format!(
                "createPlaylist?name=Mix&songId={}&songId={}",
                w.song1, w.secret_song
            ),
        )
        .await;
    assert_eq!(j["status"], "ok");
    assert_eq!(names(&j["playlist"]["entry"]), ["Song One"]);
    let j = w
        .call(
            "alice",
            &format!("createPlaylist?name=Mine&songId={}", w.secret_song),
        )
        .await;
    let pid = j["playlist"]["id"].as_str().unwrap().to_owned();
    assert_eq!(names(&j["playlist"]["entry"]), ["Secret Song"]);
    assert_eq!(
        w.call("bob", &format!("getPlaylist?id={pid}")).await["error"]["code"],
        70
    );
    assert_eq!(
        w.call("bob", &format!("deletePlaylist?id={pid}")).await["error"]["code"],
        70
    );
    let lists = w.call("bob", "getPlaylists").await;
    assert_eq!(names(&lists["playlists"]["playlist"]), ["Mix"]);
}

#[tokio::test]
async fn a_person_without_the_music_library_gets_nothing() {
    let w = world();
    let j = w.call("carl", "getArtists").await;
    assert_eq!(j["status"], "failed");
    assert_eq!(j["error"]["code"], 0);
    let r = w
        .get(&format!(
            "/rest/stream?id={}&u=carl&p=secret-pass&f=json",
            w.song1
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_ne!(r.body, w.flac, "no audio for a person without the library");
    assert_eq!(r.json()["status"], "failed");
}
