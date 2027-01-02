//! `/music/requests*` and the admin routes for the music rights and quota: an area of its own,
//! 404 while music is off, never mixed with the video requests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_db::Store;
use engine_domain::music_requests::{AlbumFut, MusicAlbumInfo, MusicRequestRepo};
use engine_domain::requests::RequestState;
use engine_domain::{LibraryKind, LibraryRepo, NewLibrary, SettingRepo};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::prowlarr::HttpProwlarrConnector;
use engine_requests::sabnzbd::HttpSabConnector;
use engine_requests::{
    Actor, ImportTrigger, MusicRequests, MusicRequestsConfig, Requests, RequestsConfig, UsenetInput,
};
use serde_json::json;

use crate::common::{World, get, with_connected_lidarr, world};

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

const MB1: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const MB2: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";

/// A world with the video and the music service over one store; `on` switches music on.
fn music_world(on: bool) -> (World, Store) {
    let store = Store::new();
    let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 1_764_633_600_000);
    let video = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::clone(&clock),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: None,
    });
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock,
    });
    let music = with_connected_lidarr(music, &store);
    if on {
        switch_music(&store, true);
    }
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(video))
        .layer(Extension(music));
    (w, store)
}

fn switch_music(store: &Store, on: bool) {
    store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/media/music")],
            language: None,
            country: None,
            music_enabled: on,
            now: 1,
        })
        .unwrap();
}

fn post_req(token: &str, mbid: &str) -> crate::common::Req<'static> {
    get("/music/requests")
        .method(Method::POST)
        .token(token)
        .json(json!({"kind": "album", "mbid": mbid, "title": "OK Computer", "artist": "Radiohead"}))
}

#[tokio::test]
async fn every_music_route_is_not_found_while_music_is_off() {
    let (w, _) = music_world(false);
    let root = w.login("root").await;
    let id = "00000000-0000-0000-0000-0000000000aa";
    let create = json!({"kind": "album", "mbid": MB1, "title": "T"});
    for (m, p, body) in [
        (Method::GET, "/music/requests".to_owned(), None),
        (Method::POST, "/music/requests".to_owned(), Some(create)),
        (Method::GET, "/music/requests/rights".to_owned(), None),
        (Method::GET, format!("/music/requests/{id}"), None),
        (Method::DELETE, format!("/music/requests/{id}"), None),
        (
            Method::POST,
            format!("/music/requests/{id}/approve"),
            Some(json!({})),
        ),
        (
            Method::POST,
            format!("/music/requests/{id}/decline"),
            Some(json!({})),
        ),
        (Method::POST, format!("/music/requests/{id}/retry"), None),
        (Method::GET, "/admin/music-request-rights".to_owned(), None),
        (
            Method::PUT,
            "/admin/music-request-rights".to_owned(),
            Some(json!({"rights": {}})),
        ),
        (Method::GET, "/admin/music-request-quota".to_owned(), None),
        (
            Method::PUT,
            "/admin/music-request-quota".to_owned(),
            Some(json!({"albums": 1, "days": 7})),
        ),
        (
            Method::GET,
            "/music-requests/search?q=radiohead".to_owned(),
            None,
        ),
        (Method::GET, "/admin/music-lidarr".to_owned(), None),
        (Method::DELETE, "/admin/music-lidarr".to_owned(), None),
        (
            Method::POST,
            "/admin/music-lidarr/test".to_owned(),
            Some(json!({"url": "http://192.168.1.5:8686", "apiKey": "k"})),
        ),
        (
            Method::POST,
            "/admin/music-lidarr/run".to_owned(),
            Some(json!({})),
        ),
    ] {
        let mut req = get(&p).method(m.clone()).token(&root);
        if let Some(b) = body {
            req = req.json(b);
        }
        let r = w.send(req).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {p}");
    }
}

#[tokio::test]
async fn without_the_service_the_routes_are_not_found_too() {
    let w = world();
    let root = w.login("root").await;
    let r = w.send(get("/music/requests").token(&root)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ask_list_approve_decline_and_withdraw() {
    let (w, _) = music_world(true);
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    let r = w.send(post_req(&bob, MB1)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let j = r.json();
    assert_eq!(
        (j["state"].clone(), j["kind"].clone()),
        (json!("pending"), json!("album"))
    );
    assert_eq!(j["area"], "music");
    let id = j["id"].as_str().unwrap().to_owned();

    // Bob sees his own; a bad body is refused.
    let r = w.send(get("/music/requests").token(&bob)).await;
    assert_eq!(r.json()["requests"].as_array().unwrap().len(), 1);
    let r = w.send(post_req(&bob, "nope")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Bob may not approve; the admin may, then decline another one with a reason.
    let ap = |t: &str| {
        get(&format!("/music/requests/{id}/approve"))
            .method(Method::POST)
            .token(t)
    };
    assert_eq!(w.send(ap(&bob)).await.status, StatusCode::FORBIDDEN);
    let r = w.send(ap(&root)).await;
    assert_eq!(r.json()["state"], "approved");

    let r = w.send(post_req(&bob, MB2)).await;
    let id2 = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .send(
            get(&format!("/music/requests/{id2}/decline"))
                .method(Method::POST)
                .token(&root)
                .json(json!({"reason": "already have it"})),
        )
        .await;
    assert_eq!(r.json()["state"], "declined");
    assert_eq!(r.json()["error"], "already have it");
    let r = w
        .send(get(&format!("/music/requests/{id2}")).token(&bob))
        .await;
    assert_eq!(r.json()["error"], "already have it");

    // Bob takes back what is not here yet, also when it was let through or declined.
    let del = |t: &str, i: &str| {
        get(&format!("/music/requests/{i}"))
            .method(Method::DELETE)
            .token(t)
    };
    assert_eq!(w.send(del(&bob, &id)).await.status, StatusCode::OK);
    assert_eq!(w.send(del(&bob, &id2)).await.status, StatusCode::OK);
    let r = w
        .send(post_req(&bob, "0383dadf-2a4e-4d10-a46a-e9e041da8eb3"))
        .await;
    let id3 = r.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(w.send(del(&bob, &id3)).await.status, StatusCode::OK);
    assert_eq!(
        w.send(get(&format!("/music/requests/{id3}")).token(&bob))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn only_who_manages_reads_the_name_behind_a_request() {
    let (w, store) = music_world(true);
    let bob_id = w.bob;
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO user(id, name, policy, config, created_at) VALUES (?1, 'Bob B.', ?2, '{}', 0)",
                    rusqlite::params![
                        bob_id.as_bytes().to_vec(),
                        serde_json::to_string(&engine_domain::Policy::default()).unwrap()
                    ],
                )
                .map(|_| ())
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
    let (root, bob, alice) = (
        w.login("root").await,
        w.login("bob").await,
        w.login("alice").await,
    );
    let mine = w.send(post_req(&bob, MB1)).await.json();
    assert!(mine.get("userName").is_none(), "{mine}");
    let one = format!("/music/requests/{}", mine["id"].as_str().unwrap());
    let name = |j: &serde_json::Value| j.get("userName").cloned();
    for (token, want) in [(&root, Some(json!("Bob B."))), (&bob, None), (&alice, None)] {
        let list = w.send(get("/music/requests").token(token)).await.json();
        assert_eq!(list["requests"].as_array().unwrap().len(), 1);
        assert_eq!(name(&list["requests"][0]), want);
        assert_eq!(name(&w.send(get(&one).token(token)).await.json()), want);
    }
}

#[tokio::test]
async fn a_foreign_id_is_not_found_and_the_admin_sees_everything() {
    let (w, _) = music_world(true);
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    // Bob may ask but not see everybody's (the default has view on).
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 1}}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    let r = w.send(post_req(&root, MB1)).await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let uri = format!("/music/requests/{id}");
    assert_eq!(
        w.send(get(&uri).token(&bob)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(get(&uri).method(Method::DELETE).token(&bob))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.send(
            get(&format!("{uri}/approve"))
                .method(Method::POST)
                .token(&bob)
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert!(
        w.send(get("/music/requests").token(&bob)).await.json()["requests"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(w.send(get(&uri).token(&root)).await.status, StatusCode::OK);
    // Not a valid id at all.
    assert_eq!(
        w.send(get("/music/requests/nope").token(&bob)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn a_music_request_never_appears_in_the_video_routes_and_back() {
    let (w, _) = music_world(true);
    let root = w.login("root").await;
    let r = w.send(post_req(&root, MB1)).await;
    let id = r.json()["id"].as_str().unwrap().to_owned();
    let v = w.send(get("/requests").token(&root)).await;
    assert_eq!(v.status, StatusCode::OK, "{:?}", v.json());
    assert!(v.json()["requests"].as_array().unwrap().is_empty());
    assert_eq!(
        w.send(get(&format!("/requests/{id}")).token(&root))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    // The video id space is not the music one either.
    let m = w.send(get("/music/requests").token(&root)).await;
    assert_eq!(m.json()["requests"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn rights_and_quota_are_separate_from_the_video_ones_and_admin_only() {
    let (w, _) = music_world(true);
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    // Defaults: no limit; normal users may ask and see everybody's.
    let q = w.send(get("/admin/music-request-quota").token(&root)).await;
    assert_eq!(
        (q.json()["albums"].clone(), q.json()["days"].clone()),
        (json!(null), json!(7))
    );
    assert_eq!(
        w.send(get("/admin/music-request-quota").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(get("/admin/music-request-rights").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let own = w.send(get("/music/requests/rights").token(&bob)).await;
    assert_eq!(own.json()["request"], true);
    assert_eq!(own.json()["view"], true);

    // The quota route: save 1 per 3 days; the second request is refused with 429.
    let put = get("/admin/music-request-quota")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"albums": 1, "days": 3}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    assert_eq!(w.send(post_req(&bob, MB1)).await.status, StatusCode::OK);
    let r = w.send(post_req(&bob, MB2)).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // Its own code: "too fast" is `rate_limited`, the used-up limit is not.
    assert_eq!(r.json()["code"], "request_quota_exceeded");

    // The default row: ask forbidden for everybody.
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 0}}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    let r = w
        .send(get("/admin/music-request-rights").token(&root))
        .await;
    assert_eq!(r.json()["request"], false);
    assert_eq!(
        w.send(post_req(&bob, MB2)).await.status,
        StatusCode::FORBIDDEN
    );
    // The video rights row did not change.
    let v = w.send(get("/admin/request-rights").token(&root)).await;
    assert_eq!(v.json()["request"], true);

    // And the other way: a video row of "no request" leaves music as it is.
    let put = get("/admin/request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 0}}));
    w.send(put).await;
    let r = w
        .send(get("/admin/music-request-rights").token(&root))
        .await;
    assert_eq!(r.json()["request"], false);
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 1}}));
    w.send(put).await;
    // The quota of 1 is used up; with no limit the request goes through.
    assert_eq!(
        w.send(post_req(&bob, MB2)).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    let put = get("/admin/music-request-quota")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"albums": null, "days": 7}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    assert_eq!(w.send(post_req(&bob, MB2)).await.status, StatusCode::OK);
}

// ---- search and the Lidarr connection ----

struct FakeCatalog;
impl engine_domain::music_requests::MusicCatalog for FakeCatalog {
    fn search(&self, text: &str) -> engine_domain::music_requests::CatalogFut<'_> {
        let text = text.to_owned();
        Box::pin(async move {
            if text.chars().count() < 2 {
                return Err(engine_domain::EngineError::invalid(
                    "q",
                    "2 to 100 characters",
                ));
            }
            Ok(engine_domain::music_requests::MusicSearchResult {
                artists: vec![engine_domain::music_requests::MusicArtistHit {
                    mbid: MB1.into(),
                    name: text,
                    disambiguation: None,
                    country: Some("GB".into()),
                }],
                albums: vec![],
            })
        })
    }
}

struct FakeLidarr;
impl engine_requests::LidarrConnector for FakeLidarr {
    fn connect(
        &self,
        _: &str,
        key: &str,
    ) -> Result<Box<dyn engine_requests::LidarrApi>, engine_requests::arr::ArrError> {
        if key == "wrong" {
            return Err(engine_requests::arr::ArrError::Unauthorized);
        }
        Ok(Box::new(FakeLidarr))
    }
}
const SONG_SINGLE: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8f01";

impl engine_requests::LidarrApi for FakeLidarr {
    fn album_facts(
        &self,
        mbid: &str,
    ) -> engine_requests::arr::Fut<'_, Option<engine_domain::music_requests::MusicAlbumHit>> {
        let hit = (mbid == SONG_SINGLE).then(|| engine_domain::music_requests::MusicAlbumHit {
            mbid: mbid.into(),
            title: "7 rings".into(),
            artist: None,
            artist_mbid: None,
            primary_type: Some("Single".into()),
            secondary_types: vec![],
            year: None,
            release_date: None,
            cover_url: String::new(),
        });
        Box::pin(async move { Ok(hit) })
    }
    fn status(&self) -> engine_requests::arr::Fut<'_, engine_requests::arr::ArrStatus> {
        Box::pin(async {
            Ok(engine_requests::arr::ArrStatus {
                app: "Lidarr".into(),
                version: "2.9".into(),
            })
        })
    }
    fn quality_profiles(&self) -> engine_requests::arr::Fut<'_, Vec<engine_requests::arr::Named>> {
        Box::pin(async {
            Ok(vec![engine_requests::arr::Named {
                id: 1,
                name: "Lossless".into(),
            }])
        })
    }
    fn metadata_profiles(&self) -> engine_requests::arr::Fut<'_, Vec<engine_requests::arr::Named>> {
        Box::pin(async {
            Ok(vec![engine_requests::arr::Named {
                id: 2,
                name: "Standard".into(),
            }])
        })
    }
    fn root_folders(&self) -> engine_requests::arr::Fut<'_, Vec<engine_requests::arr::RootFolder>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn add_album(
        &self,
        _: &engine_requests::lidarr::AddAlbum,
    ) -> engine_requests::arr::Fut<'_, engine_requests::lidarr::AlbumSent> {
        Box::pin(async {
            Ok(engine_requests::lidarr::AlbumSent {
                id: 1,
                search: None,
                switched_on: true,
            })
        })
    }
    fn own_grabs(&self, _: i64, _: i64) -> engine_requests::arr::Fut<'_, Option<Vec<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn stop_album(
        &self,
        _: &engine_requests::lidarr::AlbumStop,
    ) -> engine_requests::arr::Fut<'_, bool> {
        Box::pin(async { Ok(true) })
    }
    fn add_artist(
        &self,
        _: &engine_requests::lidarr::AddArtist,
        _: engine_requests::lidarr::Opens,
    ) -> engine_requests::arr::Fut<'_, engine_requests::lidarr::ArtistSent> {
        Box::pin(async {
            Ok(engine_requests::lidarr::ArtistSent {
                id: 1,
                albums: None,
            })
        })
    }
    fn stop_artist(
        &self,
        _: &engine_requests::lidarr::ArtistStop,
    ) -> engine_requests::arr::Fut<'_, bool> {
        Box::pin(async { Ok(true) })
    }
    fn album_progress(
        &self,
        _: &str,
    ) -> engine_requests::arr::Fut<'_, Option<engine_requests::lidarr::LidarrProgress>> {
        Box::pin(async { Ok(None) })
    }
    fn artist_progress(
        &self,
        _: &str,
    ) -> engine_requests::arr::Fut<'_, Option<engine_requests::lidarr::LidarrProgress>> {
        Box::pin(async { Ok(None) })
    }
    fn album_files(&self, _: i64) -> engine_requests::arr::Fut<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn lidarr_world() -> World {
    lidarr_world_on().0
}

struct NoScan;
impl engine_requests::ImportTrigger for NoScan {
    fn scan(&self, _: std::path::PathBuf) {}
}

fn lidarr_world_on() -> (World, Store) {
    let store = Store::new();
    switch_music(&store, true);
    let mut w = world();
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    })
    .with_lidarr(
        Arc::new(FakeLidarr),
        Seal::new(b"test-master-key"),
        Arc::new(store.clone()),
    )
    .with_songs(Arc::new(NoAlbums), Arc::new(NoScan));
    let catalog: Arc<dyn engine_domain::music_requests::MusicCatalog> = Arc::new(FakeCatalog);
    w.app = w
        .app
        .clone()
        .layer(Extension(music))
        .layer(Extension(catalog));
    (w, store)
}

/// A song is a song in the list, also when it comes with an album, and it has the cover of the release it comes from.
#[tokio::test]
async fn a_requested_song_says_where_it_comes_from_and_what_comes_with_it() {
    use engine_domain::SettingRepo;
    let (w, store) = lidarr_world_on();
    let root = w.login("root").await;
    let connect = get("/admin/music-lidarr")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"url": "http://192.168.1.5:8686", "apiKey": "k1234567890", "qualityProfileId": 1, "metadataProfileId": 1, "rootFolder": "/music"}));
    assert_eq!(w.send(connect).await.status, StatusCode::OK);
    let ask = get("/music/requests").method(Method::POST).token(&root).json(
        json!({"kind": "track", "mbid": SONG_SINGLE, "title": "Lurk", "artist": "The Neighbourhood"}),
    );
    let r = w.send(ask).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    assert_eq!(w.send(post_req(&root, MB1)).await.status, StatusCode::OK);
    let list = w.send(get("/music/requests").token(&root)).await.json();
    let of = |list: &serde_json::Value, kind: &str| {
        let all = list["requests"].as_array().unwrap();
        all.iter().find(|x| x["kind"] == kind).unwrap().clone()
    };
    assert!(
        of(&list, "track").get("songFrom").is_none(),
        "nobody knows yet"
    );
    let id = of(&list, "track")["id"].as_str().unwrap().to_owned();
    let from = json!({id: {"releaseGroup": MB1, "releaseTitle": "I Love You.", "primaryType": "Album", "otherSongs": 10}});
    store.set("music_requests.song_from", from, 1).unwrap();
    let list = w.send(get("/music/requests").token(&root)).await.json();
    assert_eq!(
        of(&list, "track")["songFrom"],
        json!({"releaseGroup": MB1, "releaseTitle": "I Love You.", "primaryType": "Album", "otherSongs": 10,
               "coverUrl": format!("/swiftly/v1/music/cover/release-group/{MB1}")})
    );
    assert!(of(&list, "album").get("songFrom").is_none());
}

#[tokio::test]
async fn a_requested_single_is_listed_as_one() {
    let w = lidarr_world();
    let root = w.login("root").await;
    let connect = get("/admin/music-lidarr")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"url": "http://192.168.1.5:8686", "apiKey": "k1234567890", "qualityProfileId": 1, "metadataProfileId": 1, "rootFolder": "/music"}));
    let r = w.send(connect).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json());
    for mbid in [SONG_SINGLE, MB1] {
        assert_eq!(w.send(post_req(&root, mbid)).await.status, StatusCode::OK);
    }
    let r = w.send(get("/music/requests").token(&root)).await.json();
    let of = |mbid: &str| {
        let all = r["requests"].as_array().unwrap();
        all.iter().find(|x| x["mbid"] == mbid).unwrap()["primaryType"].clone()
    };
    assert_eq!(of(SONG_SINGLE), "Single");
    assert!(of(MB1).is_null(), "nobody could tell");
}

#[tokio::test]
async fn search_answers_signed_in_users_who_may_request() {
    let w = lidarr_world();
    let bob = w.login("bob").await;
    assert_eq!(
        w.send(get("/music-requests/search?q=radiohead"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let r = w
        .send(get("/music-requests/search?q=radiohead").token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["artists"][0]["mbid"], MB1);
    assert_eq!(r.json()["artists"][0]["name"], "radiohead");
    assert!(r.json()["albums"].as_array().unwrap().is_empty());
    let bad = w.send(get("/music-requests/search?q=a").token(&bob)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let none = w.send(get("/music-requests/search").token(&bob)).await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST);
    // Without the right to request there is no search.
    let root = w.login("root").await;
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 8}}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    assert_eq!(
        w.send(get("/music-requests/search?q=radiohead").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn the_lidarr_connection_is_admin_only_and_never_shows_the_key() {
    let w = lidarr_world();
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    for (m, p) in [
        (Method::GET, "/admin/music-lidarr"),
        (Method::DELETE, "/admin/music-lidarr"),
        (Method::POST, "/admin/music-lidarr/run"),
    ] {
        let r = w
            .send(get(p).method(m.clone()).token(&bob).json(json!({})))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {p}");
    }
    let none = w.send(get("/admin/music-lidarr").token(&root)).await;
    assert_eq!(none.json()["lidarr"], json!(null));

    let test = |key: &str| {
        get("/admin/music-lidarr/test")
            .method(Method::POST)
            .token(&root)
            .json(json!({"url": "http://192.168.1.5:8686", "apiKey": key}))
    };
    let t = w.send(test("secret-key-1234")).await;
    assert_eq!(t.status, StatusCode::OK);
    assert_eq!(t.json()["status"]["app"], "Lidarr");
    assert_eq!(t.json()["qualityProfiles"][0]["name"], "Lossless");
    assert_eq!(t.json()["metadataProfiles"][0]["id"], 2);
    assert_eq!(w.send(test("wrong")).await.status, StatusCode::BAD_REQUEST);

    let save = |body| {
        get("/admin/music-lidarr")
            .method(Method::PUT)
            .token(&root)
            .json(body)
    };
    let body = json!({"url": "http://192.168.1.5:8686", "apiKey": "secret-key-1234",
        "qualityProfileId": 1, "metadataProfileId": 2, "rootFolder": "/music", "monitor": "missing"});
    let saved = w.send(save(body)).await;
    assert_eq!(saved.status, StatusCode::OK);
    assert_eq!(saved.json()["apiKey"], "****1234");
    assert_eq!(saved.json()["monitor"], "missing");
    let got = w.send(get("/admin/music-lidarr").token(&root)).await;
    assert!(!String::from_utf8_lossy(&got.body).contains("secret-key"));
    assert_eq!(got.json()["lidarr"]["rootFolder"], "/music");
    let unknown = w
        .send(save(
            json!({"url": "http://192.168.1.5:8686", "qualityProfileId": 1,
            "metadataProfileId": 2, "rootFolder": "/m", "extra": 1}),
        ))
        .await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);

    let run = w
        .send(
            get("/admin/music-lidarr/run")
                .method(Method::POST)
                .token(&root)
                .json(json!({})),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK);
    assert_eq!(run.json()["sent"], 0);
    let del = w
        .send(
            get("/admin/music-lidarr")
                .method(Method::DELETE)
                .token(&root),
        )
        .await;
    assert_eq!(del.status, StatusCode::OK);
    let after = w.send(get("/admin/music-lidarr").token(&root)).await;
    assert_eq!(after.json()["lidarr"], json!(null));
}

struct NoAlbums;
impl MusicAlbumInfo for NoAlbums {
    fn tracks(&self, _: &str) -> AlbumFut<'_> {
        Box::pin(async { Ok(None) })
    }
}

struct NoImport;
impl ImportTrigger for NoImport {
    fn scan(&self, _: PathBuf) {}
}

/// The whole request as a normal person's app reads it: while it loads, and when nobody has it.
#[tokio::test]
async fn a_request_says_how_far_it_is_and_why_nothing_comes() {
    const NOW: i64 = 1_764_633_600_000;
    let store = Store::new();
    switch_music(&store, true);
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| NOW),
    })
    .with_usenet(
        Arc::new(HttpProwlarrConnector),
        Arc::new(HttpSabConnector),
        Seal::new(b"test-master-key"),
        Arc::new(store.clone()),
        Arc::new(NoAlbums),
        Arc::new(NoImport),
    );
    let mut w = world();
    let root = Actor {
        id: w.root_user,
        admin: true,
    };
    let usenet = UsenetInput {
        prowlarr_url: "http://192.168.1.5:9696".into(),
        prowlarr_api_key: Some("prowlarr-key".into()),
        sab_url: "http://192.168.1.5:8080".into(),
        sab_api_key: Some("sab-key".into()),
        complete_dir: std::env::temp_dir().to_string_lossy().into_owned(),
        category: None,
        formats: None,
        after_tries: None,
        enabled: None,
    };
    music.usenet_save(&root, usenet).unwrap();
    w.app = w.app.clone().layer(Extension(music));
    let bob = w.login("bob").await;

    let made = w.send(post_req(&bob, MB1)).await;
    assert_eq!(made.status, StatusCode::OK);
    let id = made.json()["id"].as_str().unwrap().to_owned();
    let plain = |v: &serde_json::Value| v.get("percent").is_none() && v.get("errorCode").is_none();
    assert!(plain(&made.json()), "nothing loads, nobody has looked");

    let mut r = MusicRequestRepo::get(&store, id.parse().unwrap()).unwrap();
    r.state = RequestState::Processing;
    r.error = Some("No Usenet release found for this album (try 1)".into());
    assert!(store.update_if_state(&r, RequestState::Pending).unwrap());
    let read = async || {
        let one = w
            .send(get(&format!("/music/requests/{id}")).token(&bob))
            .await
            .json();
        let list = w.send(get("/music/requests").token(&bob)).await.json();
        assert_eq!(list["requests"], json!([one]), "the list says the same");
        one
    };
    assert!(plain(&read().await));

    let set = |key: &str, v| SettingRepo::set(&store, key, v, 1).unwrap();
    let job = json!({"stage": "downloading", "attempts": 1, "next_at": 0, "reason": "downloading",
        "note": "", "pct": 42, "created_at": NOW});
    set(
        "music_requests.usenet.state",
        json!({"jobs": {&id: job}, "bad_releases": {}, "quarantine": {}}),
    );
    let request = json!({
        "area": "music",
        "id": id,
        "kind": "album",
        "mbid": MB1,
        "title": "OK Computer",
        "artist": "Radiohead",
        "state": "processing",
        "userId": w.bob.to_string(),
        "approvedBy": null,
        "error": "Es wartet auf den Server. Das dauert etwas.",
        "createdAt": NOW,
        "updatedAt": NOW,
    });
    let mut loading = request.clone();
    loading["percent"] = json!(42);
    assert_eq!(read().await, loading);

    set(
        "music_requests.usenet.state",
        json!({"jobs": {}, "bad_releases": {}, "quarantine": {}}),
    );
    set("music_requests.looks", json!({&id: ["usenet"]}));
    let mut nobody = request;
    nobody["errorCode"] = json!("nobody_has_it");
    assert_eq!(read().await, nobody);
}

#[tokio::test]
async fn the_chart_to_keep_is_off_first_and_an_administrators_choice() {
    let w = lidarr_world();
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let path = "/admin/music-charts";
    let now = w.send(get(path).token(&root)).await.json();
    assert_eq!(
        now,
        json!({"range": null, "count": 25, "qualityProfileId": null, "brought": 0})
    );
    let put = |t: &str, b| get(path).method(Method::PUT).token(t).json(b);
    let wish = json!({"range": "month", "count": 10, "qualityProfileId": 3});
    let r = w.send(put(&alice, wish.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(put(&root, wish)).await.json();
    assert_eq!((&r["range"], &r["count"]), (&json!("month"), &json!(10)));
    let r = w
        .send(put(&root, json!({"range": "month", "count": 500})))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
}
