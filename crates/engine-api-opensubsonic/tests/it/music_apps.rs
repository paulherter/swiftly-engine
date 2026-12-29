//! What music apps do with a real collection: many calls at once, big lists, open year ends, the
//! page of a guest, plays kept while offline.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_api_opensubsonic::{TestPeer, token_for};
use engine_domain::*;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::*;

const WAN: &str = "8.8.8.8";

fn code(v: &Value) -> i64 {
    v["error"]["code"].as_i64().unwrap_or(0)
}

fn boss(w: &World) -> engine_core::Session {
    let u = UserRepo::create(
        &w.store,
        NewUser {
            name: "boss".into(),
            // An administrator without a password signs in nowhere; what it is does not matter here.
            password_hash: Some("x".into()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    w.core.app_accept(u, "test", "127.0.0.1", true).unwrap()
}

/// The answers to `n` calls sent at the same time from outside.
async fn at_once(w: &World, n: usize, uri: &str) -> Vec<Value> {
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..n {
        let mut req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        req.extensions_mut().insert(TestPeer(WAN.parse().unwrap()));
        set.spawn(w.app.clone().oneshot(req));
    }
    let mut out = Vec::new();
    while let Some(r) = set.join_next().await {
        let body = r.unwrap().unwrap().into_body();
        let bytes = body.collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        out.push(v["subsonic-response"].clone());
    }
    out
}

/// A page of covers is dozens of calls at once, each with the sign-in.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_calls_with_the_right_password_is_never_too_many() {
    let w = world();
    let all = at_once(&w, 40, "/rest/ping?u=alice&p=secret-pass&f=json").await;
    assert!(all.iter().all(|r| r["status"] == "ok"), "{all:?}");
    let t = token_for(&w.app_password(w.alice), "salt");
    let all = at_once(&w, 40, &format!("/rest/ping?u=alice&t={t}&s=salt&f=json")).await;
    assert!(all.iter().all(|r| r["status"] == "ok"), "{all:?}");
}

/// Sent at once, wrong passwords and tokens still run into the limit, and past it the right one
/// is not told apart.
#[tokio::test(flavor = "multi_thread")]
async fn guessing_at_once_still_runs_into_the_limit() {
    for wrong in ["p=wrong", "t=00000000000000000000000000000000&s=x"] {
        let w = world();
        at_once(&w, 14, &format!("/rest/ping?u=alice&{wrong}&f=json")).await;
        let r = at_once(&w, 1, "/rest/ping?u=alice&p=secret-pass&f=json").await;
        assert_eq!(r[0]["status"], "failed", "{wrong}: {r:?}");
        assert_ne!(code(&r[0]), 40, "{wrong}: {r:?}");
    }
}

/// A burst of wrong passwords is refused by the walls, not checked one by one: most answers say
/// "too many", only the first few say "wrong".
#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_wrong_passwords_is_not_checked_one_by_one() {
    let w = world();
    let all = at_once(&w, 60, "/rest/ping?u=alice&p=wrong&f=json").await;
    let checked = all.iter().filter(|r| code(r) == 40).count();
    assert!(checked < 30, "{checked} of 60 were checked");
}

/// A password that was right once stops with the change of the password.
#[tokio::test]
async fn a_changed_password_is_not_remembered() {
    let w = world();
    assert_eq!(w.call("alice", "ping").await["status"], "ok");
    assert_eq!(w.call("alice", "ping").await["status"], "ok");
    let new = engine_auth::hash_password("another-pass").unwrap();
    UserRepo::set_password_hash(&w.store, w.alice, Some(new)).unwrap();
    assert_eq!(code(&w.call("alice", "ping").await), 40);
}

/// A new person may start with a music app: the token works before any other sign-in.
#[tokio::test]
async fn a_new_person_signs_in_with_a_token_first() {
    let w = world();
    w.core.set_password_vault(Arc::new(w.apps.clone()));
    let boss = boss(&w);
    w.core
        .create_user(&boss, "dora", Some("doras-password"))
        .unwrap();
    let t = token_for("doras-password", "salt");
    let r = w
        .get(&format!("/rest/ping?u=dora&t={t}&s=salt&f=json"))
        .await
        .json();
    assert_eq!(r["status"], "ok", "{r}");
}

/// Files name the year of the album: its songs carry it. An album without genres has its songs'.
#[tokio::test]
async fn a_song_has_the_year_of_its_album_and_the_album_the_genre_of_its_songs() {
    let w = world();
    let ids = w.add_songs("Old Album", 1979, &["Old One", "Old Two"], "more.flac");
    for id in &ids[1..] {
        let patch = MetaPatch {
            genres: Some(vec!["Punk".into()]),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&w.store, *id, patch, 1).unwrap();
    }
    let r = w.call("alice", &format!("getSong?id={}", ids[1])).await;
    assert_eq!(r["song"]["year"], 1979, "{r}");
    let r = w.call("alice", &format!("getAlbum?id={}", ids[0])).await;
    assert_eq!(r["album"]["genre"], "Punk", "{r}");
    let r = w
        .call("alice", "getRandomSongs?size=50&fromYear=1970&toYear=1980")
        .await;
    let mut got = names(&r["randomSongs"]["song"]);
    got.sort();
    assert_eq!(got, ["Old One", "Old Two"]);
    let r = w.call("alice", "getGenres").await;
    let punk = r["genres"]["genre"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["value"] == "Punk")
        .unwrap()
        .clone();
    assert_eq!(
        (&punk["songCount"], &punk["albumCount"]),
        (&json!(2), &json!(1))
    );
}

/// Apps leave an end of the years open with 0 or 3000.
#[tokio::test]
async fn albums_by_year_take_open_ends_in_both_directions() {
    let w = world();
    w.add_songs("Old Album", 1979, &["Old One"], "more.flac");
    for (from, to, want) in [
        (0, 3000, ["Old Album", "Hidden Album", "Safe Album"]),
        (3000, 0, ["Hidden Album", "Safe Album", "Old Album"]),
    ] {
        let r = w
            .call(
                "alice",
                &format!("getAlbumList2?type=byYear&fromYear={from}&toYear={to}&size=50"),
            )
            .await;
        assert_eq!(names(&r["albumList2"]["album"]), want, "{from} to {to}");
    }
}

/// The whole library in one search, a list and a queue of more than two thousand songs.
#[tokio::test]
async fn a_big_library_a_long_list_and_a_long_queue_arrive_whole() {
    let w = world();
    let titles: Vec<String> = (0..2100).map(|n| format!("Long {n:04}")).collect();
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let ids = w.add_songs("Long Album", 2001, &titles, "more.flac");
    let songs: Vec<String> = ids[1..].iter().map(Id::to_string).collect();
    let r = w
        .call(
            "alice",
            "search3?query=&songCount=5000&albumCount=0&artistCount=0",
        )
        .await;
    assert_eq!(r["searchResult3"]["song"].as_array().unwrap().len(), 2103);
    let r = w.call("alice", "getRandomSongs?size=500").await;
    let mut random: Vec<String> = r["randomSongs"]["song"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].to_string())
        .collect();
    random.sort();
    random.dedup();
    assert_eq!(random.len(), 500);
    let form = [("content-type", "application/x-www-form-urlencoded")];
    let auth = "u=alice&p=secret-pass&f=json";
    let body = |key: &str| {
        let list: Vec<String> = songs.iter().map(|s| format!("&{key}={s}")).collect();
        list.concat()
    };
    let r = w
        .send(
            Method::POST,
            "/rest/createPlaylist",
            &form,
            Some(format!("{auth}&name=Long{}", body("songId"))),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let list = r.json()["playlist"].clone();
    assert_eq!(list["songCount"], 2100);
    let got: Vec<&str> = list["entry"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert_eq!(got, songs);
    // Of the queue the part around the current song stays.
    let current = &songs[2050];
    let r = w
        .send(
            Method::POST,
            "/rest/savePlayQueue",
            &form,
            Some(format!(
                "{auth}&current={current}&position=7000{}",
                body("id")
            )),
        )
        .await;
    assert_eq!(r.json()["status"], "ok");
    let q = w.call("alice", "getPlayQueue").await["playQueue"].clone();
    assert_eq!(q["current"], current.as_str());
    assert_eq!(q["position"], 7000);
    assert_eq!(q["entry"].as_array().unwrap().len(), 2000);
}

/// Songs that do not exist never empty a list.
#[tokio::test]
async fn a_list_stays_when_none_of_its_new_songs_exists() {
    let w = world();
    let r = w
        .call(
            "alice",
            &format!("createPlaylist?name=Mine&songId={}", w.song1),
        )
        .await;
    let id = r["playlist"]["id"].as_str().unwrap().to_owned();
    let gone = Id::from_bytes([0x77; 16]);
    let r = w
        .call(
            "alice",
            &format!("createPlaylist?playlistId={id}&songId={gone}"),
        )
        .await;
    assert_eq!(code(&r), 70, "{r}");
    let r = w.call("alice", &format!("getPlaylist?id={id}")).await;
    assert_eq!(names(&r["playlist"]["entry"]), ["Song One"]);
    let r = w
        .call(
            "alice",
            &format!("createPlaylist?playlistId={id}&songId={}", w.song2),
        )
        .await;
    assert_eq!(names(&r["playlist"]["entry"]), ["Song Two"]);
}

/// The plays of a day without a connection come later, each with its time, in any order.
#[tokio::test]
async fn plays_sent_later_keep_their_time_and_all_count() {
    let w = world();
    for time in [1_700_000_000_000i64, 1_600_000_000_000] {
        w.call("alice", &format!("scrobble?id={}&time={time}", w.song1))
            .await;
    }
    let d = UserItemDataRepo::get(&w.store, w.alice, "Track:Song One")
        .unwrap()
        .unwrap();
    assert_eq!(d.play_count, 2);
    assert_eq!(d.last_played_at, Some(1_700_000_000_000));
}

/// Somebody who is only named on a song has an id apps can open, for whoever sees that song.
#[tokio::test]
async fn a_guest_has_a_page_with_the_albums_they_are_on() {
    let w = world();
    w.tag_artist(w.song1, "Band feat. Guest One");
    w.tag_artist(w.secret_song, "Secret Guest");
    let r = w.call("alice", &format!("getSong?id={}", w.song1)).await;
    let who = &r["song"]["artists"];
    assert_eq!(who[0]["id"], w.artist.to_string());
    assert_eq!(who[1]["name"], "Guest One");
    let id = who[1]["id"].as_str().unwrap().to_owned();
    let r = w.call("alice", &format!("getArtist?id={id}")).await;
    assert_eq!(r["artist"]["name"], "Guest One", "{r}");
    assert_eq!(r["artist"]["id"], id.as_str());
    assert_eq!(names(&r["artist"]["album"]), ["Safe Album"]);
    let r = w.call("alice", &format!("getMusicDirectory?id={id}")).await;
    assert_eq!(names(&r["directory"]["child"]), ["Safe Album"]);
    for call in ["getArtistInfo2", "getArtistInfo", "getSimilarSongs2"] {
        let r = w.call("alice", &format!("{call}?id={id}")).await;
        assert_eq!(r["status"], "ok", "{call}: {r}");
    }
    // Not for a person without the library, nor for one the album is hidden from.
    // Without any music library the answer is no before the id is looked at.
    let r = w.call("carl", &format!("getArtist?id={id}")).await;
    assert_eq!(r["status"], "failed", "{r}");
    assert!(!r.to_string().contains("Guest One"), "{r}");
    let r = w
        .call("alice", &format!("getSong?id={}", w.secret_song))
        .await;
    let secret = r["song"]["artists"][0]["id"].as_str().unwrap().to_owned();
    for (user, want) in [("alice", 0), ("bob", 70)] {
        let r = w.call(user, &format!("getArtist?id={secret}")).await;
        assert_eq!(code(&r), want, "{user}: {r}");
    }
}

/// Jellyfin apps delete a playlist as an item. Only one's own.
#[tokio::test]
async fn a_jellyfin_app_deletes_its_playlist() {
    let w = world();
    let r = w
        .call(
            "alice",
            &format!("createPlaylist?name=Mine&songId={}", w.song1),
        )
        .await;
    let id = r["playlist"]["id"].as_str().unwrap().to_owned();
    let app = engine_api_jellyfin::router(w.core.clone());
    let send = |who: &str, method: Method, uri: String, token: String, body: Option<Value>| {
        let head = format!(
            "MediaBrowser Client=\"T\", Device=\"T\", DeviceId=\"{who}\", Version=\"1\", Token=\"{token}\""
        );
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", head)
            .header("content-type", "application/json")
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        req.extensions_mut()
            .insert(TestPeer("192.168.1.20".parse().unwrap()));
        app.clone().oneshot(req)
    };
    let mut tokens = Vec::new();
    for name in ["bob", "alice"] {
        let body = json!({"Username": name, "Pw": PASSWORD});
        let r = send(
            name,
            Method::POST,
            "/Users/AuthenticateByName".into(),
            String::new(),
            Some(body),
        )
        .await
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{name}");
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        tokens.push(v["AccessToken"].as_str().unwrap().to_owned());
    }
    let uri = format!("/Items/{id}");
    let r = send("bob", Method::DELETE, uri.clone(), tokens[0].clone(), None).await;
    assert_ne!(r.unwrap().status(), StatusCode::NO_CONTENT);
    let r = w.call("alice", &format!("getPlaylist?id={id}")).await;
    assert_eq!(r["status"], "ok");
    let r = send("alice", Method::DELETE, uri, tokens[1].clone(), None).await;
    assert_eq!(r.unwrap().status(), StatusCode::NO_CONTENT);
    let r = w.call("alice", &format!("getPlaylist?id={id}")).await;
    assert_eq!(code(&r), 70);
}
