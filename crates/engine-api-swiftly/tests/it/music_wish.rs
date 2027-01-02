//! Swiftly Wish for music: the track search, the `inLibrary` and `requested` flags and the album
//! and artist pages. A fake catalog and a fake library; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_db::Store;
use engine_domain::music_requests::{
    AlbumTrackLine, CatalogAnswer, CatalogFut, MusicAlbumDetail, MusicAlbumHit, MusicArtistDetail,
    MusicArtistHit, MusicAvailabilityRepo, MusicCatalog, MusicSearchResult, MusicTrackHit,
    SearchSoFar,
};
use engine_domain::{Id, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::{MusicRequests, MusicRequestsConfig};
use serde_json::json;

use crate::common::{World, get, world};

const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const SONG_A: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
const SONG_B: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d70";

fn album_hit() -> MusicAlbumHit {
    MusicAlbumHit {
        mbid: ALBUM.into(),
        title: "OK Computer".into(),
        artist: Some("Radiohead".into()),
        artist_mbid: Some(ARTIST.into()),
        primary_type: Some("Album".into()),
        year: Some(1997),
        release_date: Some("1997-05-21".into()),
        cover_url: format!("/swiftly/v1/music/cover/release-group/{ALBUM}"),
        secondary_types: Vec::new(),
    }
}

fn artist_hit() -> MusicArtistHit {
    MusicArtistHit {
        mbid: ARTIST.into(),
        name: "Radiohead".into(),
        disambiguation: None,
        country: Some("GB".into()),
    }
}

struct Catalog;
impl MusicCatalog for Catalog {
    fn search(&self, _: &str) -> CatalogFut<'_> {
        Box::pin(async {
            Ok(MusicSearchResult {
                artists: vec![artist_hit()],
                albums: vec![album_hit()],
            })
        })
    }
    /// Half of it, and the other half is on its way.
    fn search_so_far(&self, _: &str) -> CatalogAnswer<'_, SearchSoFar> {
        let mut other = artist_hit();
        other.mbid = SONG_B.into();
        Box::pin(async {
            Ok(SearchSoFar {
                found: MusicSearchResult {
                    artists: vec![other, artist_hit()],
                    albums: vec![],
                },
                whole: false,
                reading: true,
            })
        })
    }
    fn search_tracks(&self, _: &str) -> CatalogAnswer<'_, Vec<MusicTrackHit>> {
        Box::pin(async {
            Ok(vec![MusicTrackHit {
                mbid: SONG_A.into(),
                title: "Karma Police".into(),
                artist: Some("Radiohead".into()),
                artist_mbid: Some(ARTIST.into()),
                album_mbid: Some(ALBUM.into()),
                album_title: Some("OK Computer".into()),
                duration_ms: Some(264_000),
                cover_url: None,
            }])
        })
    }
    fn album_detail(&self, id: &str) -> CatalogAnswer<'_, Option<MusicAlbumDetail>> {
        let known = id == ALBUM;
        Box::pin(async move {
            Ok(known.then(|| MusicAlbumDetail {
                album: album_hit(),
                tracks: vec![
                    AlbumTrackLine {
                        mbid: Some(SONG_A.into()),
                        disc: 1,
                        number: 1,
                        title: "Karma Police".into(),
                        duration_ms: Some(264_000),
                    },
                    AlbumTrackLine {
                        mbid: Some(SONG_B.into()),
                        disc: 1,
                        number: 2,
                        title: "Lucky".into(),
                        duration_ms: None,
                    },
                    AlbumTrackLine {
                        mbid: None,
                        disc: 1,
                        number: 3,
                        title: "Without id".into(),
                        duration_ms: None,
                    },
                ],
            }))
        })
    }
    fn artist_detail(&self, id: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        let known = id == ARTIST;
        Box::pin(async move {
            Ok(known.then(|| MusicArtistDetail {
                artist: artist_hit(),
                albums: vec![album_hit()],
            }))
        })
    }
}

/// The library holds the first song and the artist (the album as a whole is not there).
struct Have(Id);
impl MusicAvailabilityRepo for Have {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn artist_in_library(&self, a: &str) -> engine_domain::Result<bool> {
        Ok(a == ARTIST)
    }
    fn track_in_library(&self, r: &str) -> engine_domain::Result<bool> {
        Ok(r == SONG_A)
    }
    fn artist_item(&self, a: &str) -> engine_domain::Result<Option<Id>> {
        Ok((a == ARTIST).then_some(self.0))
    }
}

fn wish_world(on: bool) -> World {
    wish_world_with(on, false)
}

/// `songs`: slskd is connected too, the one that brings single songs.
fn wish_world_with(on: bool, songs: bool) -> World {
    let mut w = world();
    let artist = crate::music_api::add_music(&w).artist_a;
    let store = Store::new();
    if on {
        store
            .create(NewLibrary {
                name: "Music".into(),
                kind: LibraryKind::Music,
                roots: vec![PathBuf::from("/media/music")],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            })
            .unwrap();
    }
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    })
    .with_availability(Arc::new(Have(artist)));
    let music = crate::common::with_connected_lidarr(music, &store);
    let music = if songs {
        crate::common::with_connected_slskd(music, &store, Arc::new(Have(artist)))
    } else {
        music
    };
    let catalog: Arc<dyn MusicCatalog> = Arc::new(Catalog);
    w.app = w
        .app
        .clone()
        .layer(Extension(music))
        .layer(Extension(catalog));
    w
}

#[tokio::test]
async fn who_asks_for_parts_gets_the_first_half_and_when_to_ask_again() {
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let read = async |q: &str| {
        let path = format!("/music-requests/search?q=radiohead{q}");
        w.send(get(&path).token(&bob)).await.json()
    };
    let now = read("&parts=true").await;
    assert_eq!(
        (&now["partial"], &now["retryAfterSecs"]),
        (&json!(true), &json!(2))
    );
    assert_eq!(
        now["artists"][0]["mbid"], ARTIST,
        "the one in the library first"
    );
    assert_eq!(now["artists"][1]["inLibrary"], false);
    let all = read("").await;
    assert!(all.get("partial").is_none() && all.get("retryAfterSecs").is_none());
    assert_eq!(
        all["albums"][0]["mbid"], ALBUM,
        "and everybody else everything"
    );
}

#[tokio::test]
async fn tracks_come_only_when_asked_for() {
    let w = wish_world_with(true, true);
    let bob = w.login("bob").await;
    let plain = w
        .send(get("/music-requests/search?q=radiohead").token(&bob))
        .await;
    assert_eq!(plain.status, StatusCode::OK);
    assert!(
        plain.json().get("tracks").is_none(),
        "the default answer has no tracks"
    );
    assert_eq!(plain.json()["albums"][0]["mbid"], ALBUM);

    let all = w
        .send(get("/music-requests/search?q=karma&kinds=artist,album,track").token(&bob))
        .await;
    assert_eq!(all.status, StatusCode::OK);
    let t = &all.json()["tracks"][0];
    assert_eq!(t["mbid"], SONG_A);
    assert_eq!(t["title"], "Karma Police");
    assert_eq!(t["durationMs"], 264_000);
    assert_eq!(t["albumMbid"], ALBUM);
    assert_eq!(all.json()["artists"].as_array().unwrap().len(), 1);

    let only = w
        .send(get("/music-requests/search?q=karma&kinds=track").token(&bob))
        .await;
    assert!(only.json()["artists"].as_array().unwrap().is_empty());
    assert!(only.json()["albums"].as_array().unwrap().is_empty());
    assert_eq!(only.json()["tracks"].as_array().unwrap().len(), 1);

    for bad in ["kinds=song", "kinds=", "kinds=,"] {
        let r = w
            .send(get(&format!("/music-requests/search?q=karma&{bad}")).token(&bob))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn without_a_service_for_single_songs_none_is_offered() {
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let r = w
        .send(get("/music-requests/search?q=karma&kinds=artist,album,track").token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["tracks"], json!([]), "an app reads an empty list");
    assert_eq!(r.json()["albums"][0]["mbid"], ALBUM);
}

#[tokio::test]
async fn hits_say_what_the_library_holds_and_what_was_requested() {
    let w = wish_world_with(true, true);
    let bob = w.login("bob").await;
    let r = w
        .send(get("/music-requests/search?q=radiohead&kinds=artist,album,track").token(&bob))
        .await;
    assert_eq!(r.json()["artists"][0]["inLibrary"], true);
    assert_eq!(r.json()["albums"][0]["inLibrary"], false);
    assert_eq!(r.json()["tracks"][0]["inLibrary"], true);
    assert!(r.json()["albums"][0]["requested"].is_null());
    // Bob asks for the album: his search names the request, and so does a manager's.
    let post = get("/music/requests")
        .method(Method::POST)
        .token(&bob)
        .json(json!({"kind": "album", "mbid": ALBUM, "title": "OK Computer"}));
    let made = w.send(post).await;
    assert_eq!(made.status, StatusCode::OK);
    let id = made.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .send(get("/music-requests/search?q=radiohead").token(&bob))
        .await;
    assert_eq!(r.json()["albums"][0]["requested"]["id"], id.as_str());
    assert_eq!(r.json()["albums"][0]["requested"]["state"], "pending");
    let root = w.login("root").await;
    let r = w
        .send(get("/music-requests/search?q=radiohead").token(&root))
        .await;
    assert_eq!(r.json()["albums"][0]["requested"]["id"], id.as_str());
}

#[tokio::test]
async fn the_album_page_lists_tracks_with_flags() {
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let r = w
        .send(get(&format!("/music-requests/albums/{ALBUM}")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["album"]["title"], "OK Computer");
    assert_eq!(j["inLibrary"], false);
    assert!(j["lossless"].is_null());
    let t = j["tracks"].as_array().unwrap();
    assert_eq!(t.len(), 3);
    assert_eq!(t[0]["inLibrary"], true);
    assert_eq!(t[1]["inLibrary"], false);
    assert_eq!(t[0]["number"], 1);
    assert!(
        t[2]["mbid"].is_null(),
        "a line without a recording id can not be requested"
    );
    // Unknown album and a text that is no id are 404; upper case ids are fine.
    for p in [
        "/music-requests/albums/9c9f1380-2516-4fc9-a3e6-f9f61941d099".to_owned(),
        "/music-requests/albums/nope".to_owned(),
        "/music-requests/artists/9c9f1380-2516-4fc9-a3e6-f9f61941d099".to_owned(),
    ] {
        let r = w.send(get(&p).token(&bob)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{p}");
    }
    let up = w
        .send(get(&format!("/music-requests/albums/{}", ALBUM.to_uppercase())).token(&bob))
        .await;
    assert_eq!(up.status, StatusCode::OK);
}

#[tokio::test]
async fn the_artist_page_lists_albums() {
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let r = w
        .send(get(&format!("/music-requests/artists/{ARTIST}")).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["artist"]["name"], "Radiohead");
    assert_eq!(r.json()["artist"]["inLibrary"], true);
    assert_eq!(r.json()["albums"][0]["mbid"], ALBUM);
    assert_eq!(r.json()["albums"][0]["releaseDate"], "1997-05-21");
    // Bob has no right to the music library: the page does not lead him into it. Alice has.
    assert!(r.json()["artist"].get("libraryArtistId").is_none());
    let alice = w.login("alice").await;
    let hers = w
        .send(get(&format!("/music-requests/artists/{ARTIST}")).token(&alice))
        .await;
    assert!(hers.json()["artist"]["libraryArtistId"].is_string());
    // The album is not in the library: no library id, so the page shows "Album holen".
    assert!(r.json()["albums"][0].get("libraryAlbumId").is_none());
}

#[tokio::test]
async fn album_holen_from_the_artist_page_data() {
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let page = w
        .send(get(&format!("/music-requests/artists/{ARTIST}")).token(&bob))
        .await;
    let a = page.json()["albums"][0].clone();
    assert!(a["requested"].is_null());
    // The call a client makes: the release group id of the tile is the request's mbid.
    let made = w
        .send(
            get("/music/requests")
                .method(Method::POST)
                .token(&bob)
                .json(
                    json!({"kind": "album", "mbid": a["mbid"], "title": a["title"],
                             "artist": a["artist"]}),
                ),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.json());
    let again = w
        .send(get(&format!("/music-requests/artists/{ARTIST}")).token(&bob))
        .await;
    assert!(again.json()["albums"][0]["requested"]["id"].is_string());
}

#[tokio::test]
async fn the_pages_need_the_right_and_music_on() {
    let off = wish_world(false);
    let root = off.login("root").await;
    for p in [
        format!("/music-requests/albums/{ALBUM}"),
        format!("/music-requests/artists/{ARTIST}"),
    ] {
        assert_eq!(
            off.send(get(&p).token(&root)).await.status,
            StatusCode::NOT_FOUND,
            "{p} while music is off"
        );
    }
    let w = wish_world(true);
    let bob = w.login("bob").await;
    let root = w.login("root").await;
    assert_eq!(
        w.send(get(&format!("/music-requests/albums/{ALBUM}")))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 8}}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    for p in [
        format!("/music-requests/albums/{ALBUM}"),
        format!("/music-requests/artists/{ARTIST}"),
    ] {
        assert_eq!(
            w.send(get(&p).token(&bob)).await.status,
            StatusCode::FORBIDDEN,
            "{p} without the right to request"
        );
    }
}
