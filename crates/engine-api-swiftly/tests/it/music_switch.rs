//! What is there of music from outside: requests with a connected Lidarr, Soulseek and Usenet with the music switch
//! (`SWIFTLY_MUSIC`). The rest answers 404 `music_not_set_up` and the own library stays; on but with nothing connected, nobody
//! can ask into the void.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_db::Store;
use engine_domain::{LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
use engine_requests::{MusicRequests, MusicRequestsConfig};
use serde_json::json;

use crate::common::{World, get, with_connected_lidarr, without_music, world};
use crate::music_api::add_music;

const MB: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const ID: &str = "00000000-0000-0000-0000-0000000000aa";

/// One call per route family that brings Soulseek, Usenet or AcoustID: only with the switch.
fn behind_the_switch() -> Vec<(Method, String)> {
    [
        (Method::GET, "/admin/music-slskd"),
        (Method::PUT, "/admin/music-slskd"),
        (Method::POST, "/admin/music-slskd/test"),
        (Method::POST, "/admin/music-slskd/run"),
        (Method::GET, "/admin/music-usenet"),
        (Method::PUT, "/admin/music-usenet"),
        (Method::POST, "/admin/music-usenet/run"),
        (Method::GET, "/admin/music-usenet/wanted"),
        (Method::GET, "/admin/music-usenet/quarantine"),
        (Method::GET, "/admin/music-wanted"),
        (Method::GET, "/admin/music-quarantine"),
        (Method::GET, "/admin/music/acoustid"),
    ]
    .map(|(m, p)| (m, p.to_owned()))
    .into()
}

/// One call per route family of the requests: there as soon as a service is connected and on.
fn behind_a_service() -> Vec<(Method, String)> {
    let mut all: Vec<_> = [
        (Method::GET, "/music/requests/rights"),
        (Method::GET, "/music/requests"),
        (Method::POST, "/music/requests"),
        (Method::GET, "/music-requests/search?q=radiohead"),
        (Method::GET, "/music-requests/charts"),
        (Method::GET, "/music-requests/suggestions"),
        (Method::GET, "/music-requests/songs?q=radiohead"),
        (Method::GET, "/music/discover/new-releases"),
    ]
    .map(|(m, p)| (m, p.to_owned()))
    .into();
    for (m, p) in [
        (Method::GET, format!("/music/requests/{ID}")),
        (Method::DELETE, format!("/music/requests/{ID}")),
        (Method::POST, format!("/music/requests/{ID}/approve")),
        (Method::POST, format!("/music/requests/{ID}/decline")),
        (Method::GET, format!("/music-requests/albums/{MB}")),
        (Method::GET, format!("/music-requests/artists/{MB}")),
        (Method::GET, format!("/music-requests/artists/{MB}/songs")),
        (Method::GET, format!("/music-requests/artists/{MB}/similar")),
        (Method::GET, format!("/music-requests/songs/{MB}")),
        (Method::GET, format!("/music-requests/people/{ID}")),
        (Method::GET, format!("/music/cover/release-group/{MB}")),
        (
            Method::GET,
            format!("/music/cover/release-group/{MB}?size=500"),
        ),
        (Method::GET, format!("/music/cover/release%2Dgroup/{MB}")),
        (Method::GET, format!("/music/artist-picture/{MB}")),
    ] {
        all.push((m, p));
    }
    all
}

fn features(j: &serde_json::Value) -> Vec<String> {
    serde_json::from_value(j["features"].clone()).unwrap()
}

async fn not_set_up(w: &World, calls: &[(Method, String)]) {
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    for (m, p) in calls {
        for token in [&root, &bob] {
            let r = w
                .send(get(p).method(m.clone()).token(token).json(json!({})))
                .await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {p}");
            let j = r.json();
            assert_eq!(j["code"], "music_not_set_up", "{m} {p}");
            assert_eq!(
                j["message"],
                "Musik-Anfragen sind auf diesem Server nicht eingerichtet."
            );
        }
        // Who is not signed in learns nothing, as on every other route.
        let r = w.send(get(p).method(m.clone()).json(json!({}))).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {p}");
        assert_eq!(r.json()["code"], "unauthorized", "{m} {p}");
    }
}

#[tokio::test]
async fn off_and_without_lidarr_everything_from_outside_says_that_it_is_not_set_up() {
    for connected in [None, Some(Lidarr::Missing), Some(Lidarr::Off)] {
        let mut w = world();
        w.app = match connected {
            None => without_music(&w),
            Some(l) => without_music(&w).layer(Extension(music_service(l).0)),
        };
        not_set_up(&w, &behind_the_switch()).await;
        not_set_up(&w, &behind_a_service()).await;
        let names = features(&w.send(get("/system")).await.json());
        assert!(
            !names
                .iter()
                .any(|n| n.starts_with("music-re") || n == "music-fetch"),
            "{names:?}"
        );
    }
}

/// Lidarr alone opens the requests for everybody; Soulseek, Usenet and what belongs to them stay away.
#[tokio::test]
async fn off_with_lidarr_the_requests_are_there_and_nothing_else() {
    let mut w = world();
    w.app = without_music(&w).layer(Extension(music_service(Lidarr::On).0));
    not_set_up(&w, &behind_the_switch()).await;
    let bob = w.login("bob").await;
    for (m, p) in behind_a_service() {
        let r = w
            .send(get(&p).method(m.clone()).token(&bob).json(json!({})))
            .await;
        assert_ne!(r.json()["code"], "music_not_set_up", "{m} {p}");
    }
    let names = features(&w.send(get("/system")).await.json());
    assert!(names.contains(&"music-requests".to_owned()), "{names:?}");
    assert!(!names.contains(&"music-fetch".to_owned()), "{names:?}");
    let r = w.send(get("/music/requests/rights").token(&bob)).await;
    let v = r.json();
    assert_eq!(
        (&v["request"], &v["autoApprove"], &v["manage"]),
        (&json!(true), &json!(false), &json!(false))
    );
}

/// Where Lidarr is connected is there before one is, for administrators only.
#[tokio::test]
async fn off_an_administrator_can_connect_lidarr() {
    let mut w = world();
    let (svc, _) = music_service(Lidarr::Missing);
    w.app = without_music(&w).layer(Extension(svc));
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    for p in [
        "/admin/music-lidarr",
        "/admin/music-request-rights",
        "/admin/music-request-quota",
    ] {
        let r = w.send(get(p).token(&root)).await;
        assert_eq!(r.status, StatusCode::OK, "{p}");
        let r = w.send(get(p).token(&bob)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{p}");
    }
    let save = |on: bool| {
        get("/admin/music-lidarr")
            .method(Method::PUT)
            .token(&root)
            .json(json!({"url": "http://192.168.1.5:8686", "apiKey": "0123456789abcdef0123456789abcdef",
                "qualityProfileId": 1, "metadataProfileId": 1, "rootFolder": "/music", "enabled": on}))
    };
    for on in [true, false, true] {
        assert_eq!(w.send(save(on)).await.status, StatusCode::OK);
        let names = features(&w.send(get("/system")).await.json());
        assert_eq!(
            names.contains(&"music-requests".to_owned()),
            on,
            "{names:?}"
        );
        let r = w.send(get("/music/requests").token(&bob)).await;
        assert_eq!(r.status == StatusCode::OK, on);
    }
    // "Requests: off" is for everybody and everything.
    for (source, on) in [("off", false), ("builtin", true)] {
        let r = w
            .send(
                get("/admin/requests")
                    .method(Method::PATCH)
                    .token(&root)
                    .json(json!({"source": source})),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{source}");
        let names = features(&w.send(get("/system")).await.json());
        assert_eq!(
            names.contains(&"music-requests".to_owned()),
            on,
            "{names:?}"
        );
        let r = w.send(get("/music/requests").token(&bob)).await;
        assert_eq!(r.status == StatusCode::OK, on);
    }
    let r = w
        .send(
            get("/admin/music-lidarr")
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(get("/music/requests").token(&bob)).await;
    assert_eq!(r.json()["code"], "music_not_set_up");
}

#[tokio::test]
async fn off_the_own_library_stays_as_it_is() {
    let mut w = world();
    let m = add_music(&w);
    let on = w.app.clone();
    let off = without_music(&w);
    let alice = w.login("alice").await;
    let artist = {
        let r = w.send(get("/music/artists").token(&alice)).await;
        assert_eq!(r.status, StatusCode::OK);
        let j = r.json();
        let list = j["items"].as_array().or(j["artists"].as_array()).unwrap();
        list[0]["id"].as_str().unwrap().to_owned()
    };
    for p in [
        "/music".to_owned(),
        "/music/home".to_owned(),
        "/music/artists".to_owned(),
        format!("/music/artists/{artist}"),
        "/music/albums".to_owned(),
        "/music/tracks".to_owned(),
        format!("/music/tracks/{}", m.t1),
        "/music/search?q=alpha".to_owned(),
        "/music/playlists".to_owned(),
        "/music/queue".to_owned(),
        "/music/discover/top-artists".to_owned(),
        format!("/images/{artist}/primary"),
    ] {
        w.app = on.clone();
        let before = w.send(get(&p).token(&alice)).await;
        w.app = off.clone();
        let after = w.send(get(&p).token(&alice)).await;
        assert_eq!(before.status, after.status, "{p}");
        assert!(
            !String::from_utf8_lossy(&after.body).contains("music_not_set_up"),
            "{p}"
        );
    }
    let r = w
        .send(get(&format!("/music/artists/{artist}")).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

/// The loudness of the own music and what sounds alike bring nothing from outside: they are there
/// without the switch, and on until an administrator says otherwise.
#[tokio::test]
async fn off_the_loudness_of_the_own_music_is_still_there() {
    the_switch_of_the_own_music("/admin/music-loudness").await;
}

#[tokio::test]
async fn off_the_songs_that_sound_alike_are_still_there() {
    the_switch_of_the_own_music("/admin/music-sound").await;
}

async fn the_switch_of_the_own_music(path: &str) {
    let mut w = world();
    w.app = without_music(&w);
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let r = w.send(get(path).token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get(path).token(&root)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["enabled"], true);
    let off = get(path).method(Method::PATCH).token(&root);
    let r = w.send(off.json(json!({"enabled": false}))).await;
    assert_eq!(r.status, StatusCode::OK);
    let r = w.send(get(path).token(&root)).await;
    assert_eq!(r.json()["enabled"], false);
}

#[derive(Clone, Copy, PartialEq)]
enum Lidarr {
    Missing,
    Off,
    On,
}

/// The service of a server with a music library.
fn music_service(lidarr: Lidarr) -> (MusicRequests, Store) {
    let store = Store::new();
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec!["/media/music".into()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    });
    let music = with_connected_lidarr(music, &store);
    let row = "music_requests.lidarr";
    if lidarr == Lidarr::Off {
        let mut v = SettingRepo::get(&store, row).unwrap().unwrap();
        v["enabled"] = json!(false);
        SettingRepo::set(&store, row, v, 1).unwrap();
    }
    if lidarr == Lidarr::Missing {
        SettingRepo::remove(&store, row).unwrap();
    }
    (music, store)
}

/// The switch on; `connected` puts a Lidarr into the settings.
fn requests_world(connected: bool) -> World {
    let state = if connected {
        Lidarr::On
    } else {
        Lidarr::Missing
    };
    let mut w = world();
    w.app = w.app.clone().layer(Extension(music_service(state).0));
    w
}

#[tokio::test]
async fn the_system_names_requests_with_a_service_and_the_rest_with_the_switch() {
    for connected in [true, false] {
        let mut w = requests_world(connected);
        let on = features(&w.send(get("/system")).await.json());
        assert_eq!(
            on.contains(&"music-requests".to_owned()),
            connected,
            "{on:?}"
        );
        assert!(on.contains(&"music-fetch".to_owned()), "{on:?}");
        w.app = without_music(&w);
        let off = features(&w.send(get("/system")).await.json());
        for n in ["music-requests", "music-fetch"] {
            assert!(!off.contains(&n.to_owned()), "{off:?}");
        }
        for n in ["music-api", "music-import", "music-pages"] {
            assert!(off.contains(&n.to_owned()), "{n} stays: {off:?}");
        }
    }
}

#[tokio::test]
async fn on_without_a_service_nobody_can_ask() {
    let ask = |token: &str| {
        get("/music/requests")
            .method(Method::POST)
            .token(token)
            .json(json!({"kind": "album", "mbid": MB, "title": "OK Computer"}))
    };
    let w = requests_world(false);
    for user in ["root", "bob"] {
        let t = w.login(user).await;
        let r = w.send(get("/music/requests/rights").token(&t)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.json()["request"], false, "{user}");
        assert_eq!(w.send(ask(&t)).await.status, StatusCode::FORBIDDEN);
        let r = w.send(get("/music/requests").token(&t)).await;
        assert_eq!(r.json()["requests"], json!([]), "{user}");
    }

    let w = requests_world(true);
    for user in ["root", "bob"] {
        let t = w.login(user).await;
        let r = w.send(get("/music/requests/rights").token(&t)).await;
        assert_eq!(r.json()["request"], true, "{user}");
    }
    let bob = w.login("bob").await;
    let r = w.send(ask(&bob)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["state"], "pending");
}
