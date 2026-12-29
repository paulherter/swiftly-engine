//! `setRating`: stars of a song, an album and an artist, per person, seen by the other APIs too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{ItemRepo, UserItemDataRepo};

use crate::common::*;

#[tokio::test]
async fn stars_are_kept_per_person_and_shown_everywhere() {
    let w = world();
    for (id, n) in [(w.song1, 4), (w.safe, 3), (w.artist, 5)] {
        let j = w
            .call("alice", &format!("setRating?id={id}&rating={n}"))
            .await;
        assert_eq!(j["status"], "ok", "{j}");
    }
    let song = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert_eq!(song["song"]["userRating"], 4);
    let album = w.call("alice", &format!("getAlbum?id={}", w.safe)).await;
    assert_eq!(album["album"]["userRating"], 3, "{album}");
    assert_eq!(album["album"]["song"][0]["userRating"], 4);
    let artist = w.call("alice", &format!("getArtist?id={}", w.artist)).await;
    assert_eq!(artist["artist"]["userRating"], 5, "{artist}");
    // The other APIs keep 0 to 10; nobody else sees the stars.
    let key = ItemRepo::by_id(&w.store, w.song1)
        .unwrap()
        .unwrap()
        .content_key;
    let data = UserItemDataRepo::get(&w.store, w.alice, &key)
        .unwrap()
        .unwrap();
    assert_eq!(data.rating, Some(8.0));
    let bob = w.call("bob", &format!("getSong?id={}", w.song1)).await;
    assert!(bob["song"].get("userRating").is_none());

    // 0 takes them away.
    w.call("alice", &format!("setRating?id={}&rating=0", w.song1))
        .await;
    let song = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert!(song["song"].get("userRating").is_none(), "{song}");
}

#[tokio::test]
async fn a_wrong_rating_or_a_hidden_song_changes_nothing() {
    let w = world();
    for (q, code) in [
        (format!("id={}", w.song1), 10),
        ("rating=3".to_owned(), 10),
        (format!("id={}&rating=6", w.song1), 10),
        (format!("id={}&rating=-1", w.song1), 10),
        (format!("id={}&rating=x", w.song1), 10),
    ] {
        let j = w.call("alice", &format!("setRating?{q}")).await;
        assert_eq!(j["error"]["code"], code, "{q}: {j}");
    }
    let j = w
        .call("bob", &format!("setRating?id={}&rating=5", w.secret_song))
        .await;
    assert_eq!(j["error"]["code"], 70);
    let song = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    assert!(song["song"].get("userRating").is_none());
}

#[tokio::test]
async fn the_highest_list_starts_with_the_persons_own_stars() {
    let w = world();
    let list = || async {
        let j = w.call("alice", "getAlbumList2?type=highest").await;
        names(&j["albumList2"]["album"])
    };
    assert_eq!(list().await, ["Hidden Album", "Safe Album"]);
    w.call("alice", &format!("setRating?id={}&rating=2", w.safe))
        .await;
    assert_eq!(list().await, ["Safe Album", "Hidden Album"]);
    w.call("alice", &format!("setRating?id={}&rating=5", w.hidden))
        .await;
    assert_eq!(list().await, ["Hidden Album", "Safe Album"]);
}
