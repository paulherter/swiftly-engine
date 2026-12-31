//! The wide picture of an artist: only of the connected Lidarr, only from its own folder. No network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use engine_db::Store;
use engine_domain::{EngineError, Id, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::arr::ArrError;
use engine_requests::crypto::Seal;
use engine_requests::{
    Actor, LidarrApi, LidarrClient, LidarrConnector, MusicRequests, MusicRequestsConfig,
};
use serde_json::json;
use swiftly_net::{MockTransport, Url};

const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const OTHER: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8eb3";
const KEY: &str = "lidarr-key-1234567890";

fn base() -> Url {
    Url::parse("http://192.168.1.5:8686/lidarr").unwrap()
}

/// A Lidarr that has the artist under this number, and names pictures of other hosts.
fn has(id: i64) -> MockTransport {
    MockTransport::new().route(
        "/artist",
        200,
        &json!([{"id": id, "artistName": "Radiohead", "foreignArtistId": ARTIST, "images": [
            {"coverType": "fanart", "url": "https://elsewhere.example/fanart.jpg", "remoteUrl": "https://elsewhere.example/fanart.jpg"}
        ]}])
        .to_string(),
    )
}

fn paths(c: &LidarrClient<MockTransport>) -> Vec<String> {
    let all = c.transport().requests();
    assert!(all.iter().all(|r| r.header("X-Api-Key") == Some(KEY)));
    assert!(
        all.iter()
            .all(|r| r.url.host_str() == Some("192.168.1.5") && !r.url.as_str().contains(KEY))
    );
    all.iter().map(|r| r.url.path().to_owned()).collect()
}

#[tokio::test]
async fn the_wide_picture_comes_from_lidarr_itself() {
    let t = has(8).route("/mediacover/artist/8/fanart.jpg", 200, "WIDE");
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.artist_wide(ARTIST).await, Ok(Some(b"WIDE".to_vec())));
    assert_eq!(
        paths(&c),
        [
            "/lidarr/api/v1/artist",
            "/lidarr/api/v1/mediacover/artist/8/fanart.jpg"
        ]
    );
}

#[tokio::test]
async fn without_one_the_banner_and_without_that_nothing() {
    for (status, answer) in [(200, Some(b"BANNER".to_vec())), (404, None)] {
        let t = has(8).route("/fanart.jpg", 404, "").route(
            "/mediacover/artist/8/banner.jpg",
            status,
            "BANNER",
        );
        let c = LidarrClient::new(t, base(), KEY);
        assert_eq!(c.artist_wide(ARTIST).await, Ok(answer));
        assert_eq!(paths(&c).len(), 3);
    }
}

#[tokio::test]
async fn an_artist_lidarr_does_not_have_has_none() {
    // The number 0 is one Lidarr only knows from its catalogue; the last answers with somebody else.
    for (t, who) in [
        (has(0), ARTIST),
        (MockTransport::new().route("/artist", 200, "[]"), ARTIST),
        (has(8), OTHER),
    ] {
        let c = LidarrClient::new(t, base(), KEY);
        assert_eq!(c.artist_wide(who).await, Ok(None));
        assert_eq!(paths(&c).len(), 1, "no picture is asked for");
    }
}

#[tokio::test]
async fn a_picture_that_moved_or_fails_is_not_followed() {
    for (status, e) in [
        (302, ArrError::Redirected),
        (401, ArrError::Unauthorized),
        (503, ArrError::Http(503, String::new())),
    ] {
        let c = LidarrClient::new(has(8).route("/fanart.jpg", status, "x"), base(), KEY);
        assert_eq!(c.artist_wide(ARTIST).await, Err(e));
        assert_eq!(paths(&c).len(), 2);
    }
}

struct One {
    up: Arc<AtomicBool>,
}
impl LidarrConnector for One {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn LidarrApi>, ArrError> {
        assert_eq!((url, key), ("http://192.168.1.5:8686", KEY));
        let status = if self.up.load(Ordering::SeqCst) {
            200
        } else {
            502
        };
        let t = has(8).route("/fanart.jpg", status, "WIDE");
        Ok(Box::new(LidarrClient::new(t, base(), key)))
    }
}

#[tokio::test]
async fn only_a_connected_lidarr_that_is_on_is_asked() {
    let store = Store::new();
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
    let up = Arc::new(AtomicBool::new(true));
    let bare = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    });
    assert_eq!(bare.artist_wide(ARTIST).await, Ok(None));
    let music = bare.with_lidarr(
        Arc::new(One {
            up: Arc::clone(&up),
        }),
        Seal::new(b"test-master-key"),
        Arc::new(store),
    );
    assert_eq!(music.artist_wide(ARTIST).await, Ok(None));
    let admin = Actor {
        id: Id::from_bytes([1; 16]),
        admin: true,
    };
    let mut i = super::lidarr::input();
    music.lidarr_save(&admin, i.clone()).unwrap();
    assert_eq!(music.artist_wide(ARTIST).await, Ok(Some(b"WIDE".to_vec())));
    up.store(false, Ordering::SeqCst);
    let e = music.artist_wide(ARTIST).await.unwrap_err();
    assert!(matches!(e, EngineError::External { .. }));
    assert!(!format!("{e:?}").contains(KEY));
    up.store(true, Ordering::SeqCst);
    i.enabled = Some(false);
    music.lidarr_save(&admin, i).unwrap();
    assert_eq!(music.artist_wide(ARTIST).await, Ok(None));
}

#[tokio::test]
async fn the_albums_lidarr_keeps_are_read_without_its_catalogue() {
    let album = |id: &str, title: &str, day: &str| {
        json!({"id": 1, "artistId": 8, "foreignAlbumId": id, "title": title, "albumType": "Single",
               "releaseDate": format!("{day}T00:00:00Z")})
    };
    let t = has(8).route(
        "/album",
        200,
        &json!([
            album(OTHER, "Old", "1993-02-22"),
            album("0383dadf-2a4e-4d10-a46a-e9e041da8eb4", "New", "2016-05-03"),
        ])
        .to_string(),
    );
    let c = LidarrClient::new(t, base(), KEY);
    let d = c.artist_kept(ARTIST).await.unwrap().unwrap();
    let titles: Vec<_> = d.albums.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, ["New", "Old"]);
    assert_eq!(d.albums[0].artist.as_deref(), Some("Radiohead"));
    assert_eq!(d.albums[0].artist_mbid.as_deref(), Some(ARTIST));
    assert_eq!(paths(&c), ["/lidarr/api/v1/artist", "/lidarr/api/v1/album"]);
    // Only known from the catalogue: not in this Lidarr.
    let c = LidarrClient::new(has(0), base(), KEY);
    assert_eq!(c.artist_kept(ARTIST).await, Ok(None));
}
