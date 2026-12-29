//! Bookmarks and internet radio stations: what an app keeps on the server.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;

use engine_domain::{Id, UserRepo};
use serde_json::Value;

fn code(v: &Value) -> i64 {
    v["error"]["code"].as_i64().unwrap_or(-1)
}

fn make_admin(w: &World, user: Id) {
    let mut policy = UserRepo::get(&w.store, user).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.store, user, policy).unwrap();
}

#[tokio::test]
async fn a_bookmark_is_kept_per_person_and_written_over() {
    let w = world();
    let (one, two) = (w.song1, w.song2);
    let r = w
        .call(
            "alice",
            &format!("createBookmark?id={one}&position=61000&comment=The%20%3Csolo%3E"),
        )
        .await;
    assert_eq!(r["status"], "ok", "{r}");
    w.call("alice", &format!("createBookmark?id={two}&position=0"))
        .await;
    let r = w
        .call("alice", &format!("createBookmark?id={one}&position=62000"))
        .await;
    assert_eq!(r["status"], "ok", "{r}");
    let r = w.call("alice", "getBookmarks").await;
    let list = r["bookmarks"]["bookmark"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{r}");
    let b = list
        .iter()
        .find(|b| b["entry"]["id"] == one.to_string())
        .unwrap();
    assert_eq!(b["position"], 62000, "{b}");
    assert_eq!(b["username"], "alice");
    assert_eq!(b["comment"], "");
    assert_eq!(b["entry"]["title"], "Song One");
    assert!(b["created"].is_string() && b["changed"].is_string(), "{b}");
    // Nobody else sees them.
    let r = w.call("bob", "getBookmarks").await;
    assert!(r["bookmarks"].get("bookmark").is_none(), "{r}");
    // As XML the song is an element inside the bookmark.
    let x = w
        .get("/rest/getBookmarks?u=alice&p=secret-pass")
        .await
        .text();
    assert!(x.contains("<bookmark ") && x.contains("<entry "), "{x}");

    let r = w.call("alice", &format!("deleteBookmark?id={one}")).await;
    assert_eq!(r["status"], "ok", "{r}");
    let r = w.call("alice", &format!("deleteBookmark?id={one}")).await;
    assert_eq!(code(&r), 70, "{r}");
    let r = w.call("alice", "getBookmarks").await;
    assert_eq!(r["bookmarks"]["bookmark"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_bookmark_needs_a_song_the_person_may_hear() {
    let w = world();
    for (user, call, want) in [
        ("alice", "createBookmark?position=1".to_owned(), 10),
        ("alice", format!("createBookmark?id={}", w.song1), 10),
        (
            "alice",
            format!("createBookmark?id={}&position=-5", w.song1),
            10,
        ),
        (
            "alice",
            format!("createBookmark?id={}&position=1", w.artist),
            70,
        ),
        (
            "bob",
            format!("createBookmark?id={}&position=1", w.secret_song),
            70,
        ),
        ("alice", "deleteBookmark".to_owned(), 10),
    ] {
        let r = w.call(user, &call).await;
        assert_eq!(code(&r), want, "{call}: {r}");
    }
    // A song that is hidden later is not shown any more.
    make_admin(&w, w.alice);
    let r = w
        .call(
            "alice",
            &format!("createBookmark?id={}&position=1", w.secret_song),
        )
        .await;
    assert_eq!(r["status"], "ok", "{r}");
    let r = w.call("bob", "getBookmarks").await;
    assert!(r["bookmarks"].get("bookmark").is_none(), "{r}");
}

#[tokio::test]
async fn administrators_keep_the_radio_stations_for_everybody() {
    let w = world();
    let add = "createInternetRadioStation?name=Night%20%26%20Day&streamUrl=https%3A%2F%2Fradio.example%2Flive.mp3%3Fq%3D1";
    let r = w.call("bob", add).await;
    assert_eq!(code(&r), 50, "{r}");
    make_admin(&w, w.alice);
    let r = w.call("alice", add).await;
    assert_eq!(r["status"], "ok", "{r}");
    let list = |r: &Value| {
        r["internetRadioStations"]["internetRadioStation"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let r = w.call("bob", "getInternetRadioStations").await;
    let [one] = &list(&r)[..] else {
        panic!("{r}");
    };
    assert_eq!(one["name"], "Night & Day");
    assert_eq!(one["streamUrl"], "https://radio.example/live.mp3?q=1");
    assert!(one.get("homePageUrl").is_none(), "{one}");
    let id = one["id"].as_str().unwrap().to_owned();
    let edit = format!(
        "updateInternetRadioStation?id={id}&name=Day&streamUrl=http%3A%2F%2Fradio.example%2Fday&homepageUrl=http%3A%2F%2Fradio.example"
    );
    assert_eq!(code(&w.call("bob", &edit).await), 50);
    assert_eq!(w.call("alice", &edit).await["status"], "ok");
    let r = w.call("bob", "getInternetRadioStations").await;
    let one = &list(&r)[0];
    assert_eq!((&one["id"], &one["name"]), (&id.into(), &"Day".into()));
    assert_eq!(one["homePageUrl"], "http://radio.example");
    for (call, want) in [
        ("createInternetRadioStation?name=X", 10),
        ("createInternetRadioStation?streamUrl=http%3A%2F%2Fx", 10),
        // An app opens the address: only web addresses.
        (
            "createInternetRadioStation?name=X&streamUrl=file%3A%2F%2F%2Fetc%2Fpasswd",
            10,
        ),
        (
            "createInternetRadioStation?name=X&streamUrl=javascript%3Aalert(1)",
            10,
        ),
        (
            "updateInternetRadioStation?id=0123456789abcdef0123456789abcdef&name=X&streamUrl=http%3A%2F%2Fx",
            70,
        ),
        (
            "deleteInternetRadioStation?id=0123456789abcdef0123456789abcdef",
            70,
        ),
    ] {
        let r = w.call("alice", call).await;
        assert_eq!(code(&r), want, "{call}: {r}");
    }
    let del = format!(
        "deleteInternetRadioStation?id={}",
        one["id"].as_str().unwrap()
    );
    assert_eq!(code(&w.call("bob", &del).await), 50);
    assert_eq!(w.call("alice", &del).await["status"], "ok");
    let r = w.call("bob", "getInternetRadioStations").await;
    assert!(list(&r).is_empty() && r["status"] == "ok", "{r}");
}

/// The server has no podcasts, so no episode is found: the specification's error 70.
#[tokio::test]
async fn there_is_no_podcast_episode_to_delete() {
    let w = world();
    let r = w.call("alice", "deletePodcastEpisode?id=1").await;
    assert_eq!(code(&r), 70, "{r}");
}
