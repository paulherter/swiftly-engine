//! Music requests that really get fetched: the Lidarr client against recorded answers, and the
//! use cases (connection, sending, status sync) against a mock Lidarr and a real database.
//! No network anywhere.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::music_requests::{MusicRequestKind, MusicRequestPerm, MusicRights};
use engine_domain::requests::RequestState;
use engine_domain::{
    Confidence, DirRef, EngineError, Event, EventSink, FileKind, FileUpsert, Id, ItemKind,
    ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, ParentRef, Provider, SettingRepo,
};
use engine_requests::arr::{ArrError, ArrStatus, Fut, Named, RootFolder};
use engine_requests::crypto::Seal;
use engine_requests::lidarr::{AddAlbum, AddArtist, AlbumSent, AlbumStop, LidarrProgress};
use engine_requests::{
    Actor, LidarrApi, LidarrClient, LidarrConnector, LidarrInput, LidarrProbeInput, MusicRequests,
    MusicRequestsConfig, NewMusicRequest,
};
use serde_json::{Value, json};
use swiftly_net::{Method, MockTransport, Url};

const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const OTHER: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8eb3";
const NOW: i64 = 1_764_633_600_000;
const KEY: &str = "lidarr-key-1234567890";

// ---- the client ----

fn base() -> Url {
    Url::parse("http://192.168.1.5:8686/lidarr").unwrap()
}

fn body_of(r: &swiftly_net::Recorded) -> Value {
    serde_json::from_slice(r.body.as_deref().unwrap()).unwrap()
}

fn album_add() -> AddAlbum {
    AddAlbum {
        mbid: ALBUM.into(),
        quality_profile_id: 1,
        metadata_profile_id: 2,
        root_folder: "/music".into(),
        monitor_new_items: "none".into(),
    }
}

/// Shape recorded from Lidarr 3.1.6 `GET /album/lookup?term=lidarr:<mbid>`: an album Lidarr does
/// not have yet carries no `id`, `artistId` is 0 and the artist has no `id` either.
fn lookup_album(id: i64) -> String {
    let mut a = json!({
        "title": "OK Computer", "disambiguation": "", "artistId": 0,
        "foreignAlbumId": ALBUM, "monitored": false, "anyReleaseOk": true, "profileId": 0,
        "albumType": "Album", "secondaryTypes": [], "mediumCount": 1,
        "releaseDate": "1997-06-16T00:00:00Z",
        "artist": {
            "status": "continuing", "ended": false, "artistName": "Radiohead",
            "foreignArtistId": ARTIST, "artistType": "Group", "qualityProfileId": 0,
            "metadataProfileId": 0, "monitored": false, "monitorNewItems": "all",
            "tags": [], "added": "0001-01-01T00:00:00Z"
        }
    });
    if id > 0 {
        a["id"] = json!(id);
        a["artistId"] = json!(3);
        a["artist"]["id"] = json!(3);
    }
    json!([a]).to_string()
}

/// `GET /command` as Lidarr 3.1.6 answers it once the refresh after an add is done.
const COMMANDS_DONE: &str = r#"[{"name":"RefreshArtist","commandName":"Refresh Artist","status":"completed","id":5},{"name":"RescanFolders","status":"completed","id":6}]"#;
const COMMANDS_BUSY: &str =
    r#"[{"name":"RefreshArtist","commandName":"Refresh Artist","status":"started","id":5}]"#;

/// A Lidarr that has the album and keeps it monitored once asked.
fn lidarr_mock(id: i64) -> MockTransport {
    MockTransport::new()
        .route("/album/lookup", 200, &lookup_album(id))
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE)
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(
            Method::Get,
            &format!("/album/{}", if id > 0 { id } else { 77 }),
            200,
            r#"{"id":77,"title":"OK Computer","monitored":true}"#,
        )
}

#[tokio::test]
async fn client_reads_status_profiles_and_folders_and_only_lidarr_counts() {
    let t = MockTransport::new()
        .route(
            "/system/status",
            200,
            r#"{"appName":"Lidarr","version":"2.9.6"}"#,
        )
        .route("/qualityprofile", 200, r#"[{"id":1,"name":"Lossless"}]"#)
        .route("/metadataprofile", 200, r#"[{"id":2,"name":"Standard"}]"#)
        .route(
            "/rootfolder",
            200,
            r#"[{"id":1,"path":"/music","freeSpace":99}]"#,
        );
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.status().await.unwrap().app, "Lidarr");
    assert_eq!(c.quality_profiles().await.unwrap()[0].name, "Lossless");
    assert_eq!(c.metadata_profiles().await.unwrap()[0].id, 2);
    assert_eq!(c.root_folders().await.unwrap()[0].path, "/music");
    let r = c.transport().requests();
    assert!(
        r[0].url.path().starts_with("/lidarr/api/v1/"),
        "{}",
        r[0].url
    );
    assert_eq!(r[0].header("x-api-key"), Some(KEY));
    let radarr = MockTransport::new().route(
        "/system/status",
        200,
        r#"{"appName":"Radarr","version":"5.0"}"#,
    );
    assert_eq!(
        LidarrClient::new(radarr, base(), KEY).status().await,
        Err(ArrError::NotFound)
    );
}

#[tokio::test]
async fn client_adds_an_album_with_its_artist_and_searches() {
    let t = lidarr_mock(0).route_method(Method::Post, "/album", 201, r#"{"id":77}"#);
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.add_album(&album_add()).await.unwrap().id, 77);
    let reqs = c.transport().requests();
    let lookup = reqs[0]
        .url
        .query_pairs()
        .find(|(k, _)| k == "term")
        .unwrap()
        .1;
    assert_eq!(lookup, format!("lidarr:{ALBUM}"));
    let b = body_of(&reqs[1]);
    assert_eq!(b["monitored"], true);
    assert_eq!(b["addOptions"]["searchForNewAlbum"], false);
    assert_eq!(
        b["artist"]["addOptions"],
        json!({"monitor": "none", "searchForMissingAlbums": false})
    );
    assert_eq!(b["artist"]["qualityProfileId"], 1);
    assert_eq!(b["artist"]["metadataProfileId"], 2);
    assert_eq!(b["artist"]["rootFolderPath"], "/music");
    assert_eq!(b["artist"]["monitorNewItems"], "none");
    assert_eq!(
        b["artist"]["foreignArtistId"], ARTIST,
        "the lookup answer is kept"
    );
    // Lidarr's artist refresh resets every album to unmonitored: the album is monitored and
    // searched only after it, as separate calls.
    let rest: Vec<(Method, String)> = reqs[2..]
        .iter()
        .map(|r| (r.method, r.url.path().to_owned()))
        .collect();
    assert!(
        rest.iter()
            .any(|(m, p)| *m == Method::Put && p.ends_with("/album/monitor"))
    );
    let last = reqs.last().unwrap();
    assert_eq!(last.method, Method::Post);
    assert!(last.url.path().ends_with("/command"));
    assert_eq!(
        body_of(last),
        json!({"name": "AlbumSearch", "albumIds": [77]})
    );
}

#[tokio::test]
async fn client_waits_for_the_artist_refresh_before_it_monitors() {
    let t = MockTransport::new()
        .route("/album/lookup", 200, &lookup_album(0))
        .route_method(Method::Post, "/album", 201, r#"{"id":77}"#)
        .route_method(Method::Get, "/command", 200, COMMANDS_BUSY)
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE)
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(
            Method::Get,
            "/album/77",
            200,
            r#"{"id":77,"monitored":true}"#,
        );
    let c = LidarrClient::new(t, base(), KEY);
    c.add_album(&album_add()).await.unwrap();
    let reqs = c.transport().requests();
    let polls: Vec<usize> = reqs
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method == Method::Get && r.url.path().ends_with("/command"))
        .map(|(i, _)| i)
        .collect();
    let put = reqs.iter().position(|r| r.method == Method::Put).unwrap();
    assert_eq!(polls.len(), 2, "one busy answer, then done");
    assert!(polls[1] < put, "monitor only after the refresh is done");
}

#[tokio::test]
async fn client_monitors_again_when_the_refresh_reset_the_album() {
    let t = MockTransport::new()
        .route("/album/lookup", 200, &lookup_album(41))
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE)
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(
            Method::Get,
            "/album/41",
            200,
            r#"{"id":41,"monitored":false}"#,
        )
        .route_method(
            Method::Get,
            "/album/41",
            200,
            r#"{"id":41,"monitored":true}"#,
        );
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.add_album(&album_add()).await.unwrap().id, 41);
    let reqs = c.transport().requests();
    assert_eq!(reqs.iter().filter(|r| r.method == Method::Put).count(), 2);
    assert_eq!(body_of(reqs.last().unwrap())["name"], "AlbumSearch");
}

#[tokio::test]
async fn client_monitors_and_searches_an_album_lidarr_already_has() {
    let t = lidarr_mock(41);
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.add_album(&album_add()).await.unwrap().id, 41);
    let reqs = c.transport().requests();
    let put = reqs.iter().find(|r| r.method == Method::Put).unwrap();
    assert!(put.url.path().ends_with("/album/monitor"));
    assert_eq!(body_of(put), json!({"albumIds": [41], "monitored": true}));
    let last = reqs.last().unwrap();
    assert!(last.url.path().ends_with("/command"));
    assert_eq!(body_of(last)["name"], "AlbumSearch");
    assert!(
        reqs.iter()
            .all(|r| !(r.method == Method::Post && r.url.path().ends_with("/album")))
    );
}

#[tokio::test]
async fn client_adds_an_artist_and_refuses_what_lidarr_does_not_know() {
    let t = MockTransport::new()
        .route(
            "/artist/lookup",
            200,
            &json!([{"id": 0, "artistName": "Radiohead", "foreignArtistId": ARTIST}]).to_string(),
        )
        .route_method(Method::Post, "/artist", 201, r#"{"id":5}"#);
    let c = LidarrClient::new(t, base(), KEY);
    let add = AddArtist {
        mbid: ARTIST.into(),
        quality_profile_id: 1,
        metadata_profile_id: 2,
        root_folder: "/music".into(),
        monitor: "missing".into(),
        monitor_new_items: "all".into(),
    };
    assert_eq!(c.add_artist(&add).await.unwrap(), 5);
    let b = body_of(&c.transport().requests()[1]);
    assert_eq!(b["foreignArtistId"], ARTIST);
    assert_eq!(b["artistName"], "Radiohead");
    assert_eq!(b["addOptions"]["monitor"], "missing");
    assert_eq!(b["addOptions"]["searchForMissingAlbums"], true);

    let empty = LidarrClient::new(
        MockTransport::new().route("/album/lookup", 200, "[]"),
        base(),
        KEY,
    );
    assert!(matches!(
        empty.add_album(&album_add()).await,
        Err(ArrError::Invalid(_))
    ));
    let mut bad = album_add();
    bad.mbid = "../etc".into();
    assert!(matches!(
        empty.add_album(&bad).await,
        Err(ArrError::Invalid(_))
    ));
    assert!(
        empty.transport().requests().len() == 1,
        "a bad id never leaves"
    );
}

#[tokio::test]
async fn client_reads_progress_by_music_brainz_id() {
    let t = MockTransport::new()
        .route(
            "/album",
            200,
            r#"[{"id":9,"statistics":{"trackFileCount":10,"totalTrackCount":12}}]"#,
        )
        .route("/artist", 200, "[]");
    let c = LidarrClient::new(t, base(), KEY);
    let p = c.album_progress(ALBUM).await.unwrap().unwrap();
    assert_eq!(
        p,
        LidarrProgress {
            id: 9,
            files: 10,
            tracks: 12
        }
    );
    assert!(!p.complete());
    assert_eq!(c.artist_progress(ARTIST).await.unwrap(), None);
    let q = &c.transport().requests()[0];
    assert_eq!(
        q.url
            .query_pairs()
            .find(|(k, _)| k == "foreignAlbumId")
            .unwrap()
            .1,
        ALBUM
    );
}

// ---- the use cases ----

#[derive(Default)]
pub(super) struct Calls {
    pub(super) added_albums: Vec<AddAlbum>,
    pub(super) added_artists: Vec<AddArtist>,
    connects: Vec<(String, String)>,
    /// What every call answers: set per test.
    add_error: Option<ArrError>,
    pub(super) album: Option<Option<LidarrProgress>>,
    artist: Option<Option<LidarrProgress>>,
    progress_error: bool,
    /// The album's files, as Lidarr sees them.
    files: Vec<String>,
    /// Albums Lidarr answers 503 for while everything else works.
    broken: Vec<String>,
    /// Nothing of Lidarr answers.
    away: bool,
    /// What our search brought; `None`: it still runs.
    grabs: Option<Vec<String>>,
    /// Lidarr watched the album already.
    watched: bool,
    /// Lidarr lists the download only at the next look.
    unlisted: bool,
    stops: Vec<AlbumStop>,
    /// Like the real Lidarr: an add takes a moment, and an album it has got meanwhile is refused.
    slow_add: bool,
}

#[derive(Clone, Default)]
pub(super) struct MockLidarr(pub(super) Arc<Mutex<Calls>>);

impl LidarrConnector for MockLidarr {
    fn connect(&self, url: &str, key: &str) -> Result<Box<dyn LidarrApi>, ArrError> {
        self.0
            .lock()
            .unwrap()
            .connects
            .push((url.into(), key.into()));
        Ok(Box::new(self.clone()))
    }
}

impl LidarrApi for MockLidarr {
    fn status(&self) -> Fut<'_, ArrStatus> {
        let away = self.0.lock().unwrap().away;
        Box::pin(async move {
            if away {
                return Err(ArrError::Network("connection refused".into()));
            }
            Ok(ArrStatus {
                app: "Lidarr".into(),
                version: "2.9".into(),
            })
        })
    }
    fn quality_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async {
            Ok(vec![Named {
                id: 1,
                name: "Lossless".into(),
            }])
        })
    }
    fn metadata_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async {
            Ok(vec![Named {
                id: 2,
                name: "Standard".into(),
            }])
        })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        Box::pin(async {
            Ok(vec![RootFolder {
                id: 1,
                path: "/music".into(),
                free_space: None,
            }])
        })
    }
    fn add_album(&self, a: &AddAlbum) -> Fut<'_, AlbumSent> {
        let mut c = self.0.lock().unwrap();
        c.added_albums.push(a.clone());
        let again = c.added_albums.iter().filter(|x| x.mbid == a.mbid).count() > 1;
        let (slow, watched) = (c.slow_add, c.watched);
        let r = if slow && again {
            Err(ArrError::Http(
                400,
                "This album has already been added".into(),
            ))
        } else {
            c.add_error.clone().map_or(Ok(7), Err)
        };
        let r = if c.away {
            Err(ArrError::Network("connection refused".into()))
        } else if c.broken.contains(&a.mbid) {
            Err(ArrError::Http(503, "Search for the album failed".into()))
        } else {
            r
        };
        Box::pin(async move {
            if slow && !again {
                tokio::task::yield_now().await;
            }
            r.map(|id| AlbumSent {
                id,
                search: Some(90),
                switched_on: !watched,
            })
        })
    }
    fn own_grabs(&self, _: i64, search: i64) -> Fut<'_, Option<Vec<String>>> {
        assert_eq!(search, 90);
        let c = self.0.lock().unwrap();
        let r = if c.away {
            Err(ArrError::Network("connection refused".into()))
        } else {
            Ok(c.grabs.clone())
        };
        Box::pin(async move { r })
    }
    fn stop_album(&self, a: &AlbumStop) -> Fut<'_, bool> {
        let mut c = self.0.lock().unwrap();
        let r = if c.away {
            Err(ArrError::Network("connection refused".into()))
        } else {
            c.stops.push(a.clone());
            Ok(a.downloads.is_empty() || !c.unlisted)
        };
        Box::pin(async move { r })
    }
    fn add_artist(&self, a: &AddArtist) -> Fut<'_, i64> {
        let mut c = self.0.lock().unwrap();
        c.added_artists.push(a.clone());
        let r = c.add_error.clone().map_or(Ok(8), Err);
        Box::pin(async move { r })
    }
    fn album_progress(&self, _: &str) -> Fut<'_, Option<LidarrProgress>> {
        let c = self.0.lock().unwrap();
        let r = if c.progress_error {
            Err(ArrError::Network("down".into()))
        } else {
            Ok(c.album.unwrap_or(Some(LidarrProgress {
                id: 7,
                files: 0,
                tracks: 10,
            })))
        };
        Box::pin(async move { r })
    }
    fn artist_progress(&self, _: &str) -> Fut<'_, Option<LidarrProgress>> {
        let c = self.0.lock().unwrap();
        let r = if c.progress_error {
            Err(ArrError::Network("down".into()))
        } else {
            Ok(c.artist.unwrap_or(Some(LidarrProgress {
                id: 8,
                files: 0,
                tracks: 10,
            })))
        };
        Box::pin(async move { r })
    }
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>> {
        assert_eq!(album, 7);
        let r = Ok(self.0.lock().unwrap().files.clone());
        Box::pin(async move { r })
    }
}

#[derive(Default)]
struct Sink(Mutex<Vec<Id>>);
impl EventSink for Sink {
    fn emit(&self, e: Event) {
        if let Event::MusicRequestChanged { request } = e {
            self.0.lock().unwrap().push(request);
        }
    }
}

struct Rig {
    store: Store,
    music: MusicRequests,
    lidarr: MockLidarr,
    sink: Arc<Sink>,
    clock: Arc<std::sync::atomic::AtomicI64>,
    admin: Actor,
    lib: Id,
}

fn rig() -> Rig {
    let store = Store::new();
    let lib = store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/media/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap()
        .id;
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(NOW));
    let lidarr = MockLidarr::default();
    let sink = Arc::new(Sink::default());
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new({
            let c = Arc::clone(&clock);
            move || c.load(std::sync::atomic::Ordering::SeqCst)
        }),
    })
    .with_sink(Arc::clone(&sink) as Arc<dyn EventSink>)
    .with_lidarr(
        Arc::new(lidarr.clone()),
        Seal::new(b"test-master-key"),
        Arc::new(store.clone()),
    );
    Rig {
        store,
        music,
        lidarr,
        sink,
        clock,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
        lib,
    }
}

pub(super) fn input() -> LidarrInput {
    LidarrInput {
        url: "http://192.168.1.5:8686".into(),
        api_key: Some(KEY.into()),
        quality_profile_id: 1,
        metadata_profile_id: 2,
        root_folder: "/music".into(),
        monitor: None,
        monitor_new_items: None,
        enabled: None,
    }
}

fn connect(r: &Rig) {
    r.music.lidarr_save(&r.admin, input()).unwrap();
}

fn request(r: &Rig, kind: MusicRequestKind, mbid: &str) -> Id {
    r.music
        .create(
            &r.admin,
            NewMusicRequest {
                kind,
                mbid: mbid.into(),
                title: "OK Computer".into(),
                artist: None,
            },
        )
        .unwrap()
        .id
}

fn state(r: &Rig, id: Id) -> RequestState {
    r.music.get(&r.admin, id).unwrap().state
}

/// An artist with one album and one track file, all with the given MusicBrainz ids.
fn put_in_library(r: &Rig, artist: &str, album_group: &str) {
    put_tagged(
        r,
        vec![(Provider::MusicBrainzArtist, artist.into())],
        vec![(Provider::MusicBrainzReleaseGroup, album_group.into())],
    );
}

fn put_tagged(r: &Rig, artist: Vec<(Provider, String)>, album: Vec<(Provider, String)>) {
    let up = |kind, title: &str, parent, ids, files| ItemUpsert {
        library: r.lib,
        kind,
        parent,
        existing: None,
        logical_key: format!("{title}-lk"),
        content_key: format!("{title}-ck"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: ids,
        files,
    };
    let file = FileUpsert {
        dir: DirRef {
            library: r.lib,
            abs_path: PathBuf::from("/media/music/Radiohead/OK"),
        },
        name: "01.flac".into(),
        size: 10,
        mtime_ns: 20,
        created_ms: None,
        inode: Some(30),
        kind: FileKind::Audio,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    };
    r.store
        .upsert_batch(vec![
            up(ItemKind::Artist, "Radiohead", None, artist, vec![]),
            up(
                ItemKind::Album,
                "OK Computer",
                Some(ParentRef::InBatch(0)),
                album,
                vec![],
            ),
            up(
                ItemKind::Track,
                "Airbag",
                Some(ParentRef::InBatch(1)),
                vec![],
                vec![file],
            ),
        ])
        .unwrap();
}

#[test]
fn the_connection_is_admin_only_masked_sealed_and_validated() {
    let r = rig();
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    assert!(matches!(
        r.music.lidarr_get(&bob),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.music.lidarr_save(&bob, input()),
        Err(EngineError::Forbidden)
    ));
    assert_eq!(r.music.lidarr_get(&r.admin).unwrap(), None);

    let v = r.music.lidarr_save(&r.admin, input()).unwrap();
    assert_eq!(v.api_key, "****7890");
    assert_eq!(
        (v.monitor.as_str(), v.monitor_new_items.as_str(), v.enabled),
        ("all", "all", true)
    );
    let stored = serde_json::to_string(&r.store_setting()).unwrap();
    assert!(!stored.contains(KEY), "the key is sealed at rest");

    // Later saves keep the key for the same address; another address needs a key.
    let mut again = input();
    again.api_key = None;
    again.root_folder = "/music2".into();
    assert_eq!(
        r.music
            .lidarr_save(&r.admin, again.clone())
            .unwrap()
            .api_key,
        "****7890"
    );
    again.url = "http://10.0.0.9:8686".into();
    assert!(matches!(
        r.music.lidarr_save(&r.admin, again),
        Err(EngineError::Invalid { .. })
    ));

    let mut bad = input();
    bad.monitor = Some("everything".into());
    assert!(matches!(
        r.music.lidarr_save(&r.admin, bad),
        Err(EngineError::Invalid { .. })
    ));
    let mut bad = input();
    bad.url = "ftp://x".into();
    assert!(matches!(
        r.music.lidarr_save(&r.admin, bad),
        Err(EngineError::Invalid { .. })
    ));
    let mut bad = input();
    bad.quality_profile_id = 0;
    assert!(matches!(
        r.music.lidarr_save(&r.admin, bad),
        Err(EngineError::Invalid { .. })
    ));

    r.music.lidarr_delete(&r.admin).unwrap();
    assert_eq!(r.music.lidarr_get(&r.admin).unwrap(), None);
}

impl Rig {
    fn store_setting(&self) -> Value {
        SettingRepo::get(&self.store, "music_requests.lidarr")
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
async fn the_test_lists_what_lidarr_offers_and_a_key_never_goes_to_another_address() {
    let r = rig();
    let p = r
        .music
        .lidarr_probe(
            &r.admin,
            LidarrProbeInput {
                url: "http://192.168.1.5:8686".into(),
                api_key: Some("typed-key-123".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(p.status.app, "Lidarr");
    assert_eq!(p.quality_profiles[0].name, "Lossless");
    assert_eq!(p.metadata_profiles[0].id, 2);
    assert_eq!(p.root_folders[0].path, "/music");

    // No typed key and nothing saved: asks for one. Saved: used for the same address only.
    let same = LidarrProbeInput {
        url: "http://192.168.1.5:8686/".into(),
        api_key: None,
    };
    assert!(r.music.lidarr_probe(&r.admin, same.clone()).await.is_err());
    connect(&r);
    r.music.lidarr_probe(&r.admin, same).await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().connects.last().unwrap().1, KEY);
    let other = LidarrProbeInput {
        url: "http://10.0.0.9:8686".into(),
        api_key: None,
    };
    assert!(matches!(
        r.music.lidarr_probe(&r.admin, other).await,
        Err(EngineError::Invalid { .. })
    ));
}

#[tokio::test]
async fn an_approved_album_is_added_to_lidarr_and_turns_available_when_it_lands() {
    let r = rig();
    let mut i = input();
    i.monitor_new_items = Some("new".into());
    r.music.lidarr_save(&r.admin, i).unwrap();
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    assert_eq!(
        state(&r, id),
        RequestState::Approved,
        "an admin's request is approved at once"
    );

    let run = r.music.lidarr_run().await.unwrap();
    assert_eq!(run.sent, 1);
    assert_eq!(state(&r, id), RequestState::Processing);
    {
        let c = r.lidarr.0.lock().unwrap();
        assert_eq!(c.added_albums.len(), 1);
        let a = &c.added_albums[0];
        assert_eq!(
            (a.mbid.as_str(), a.quality_profile_id, a.metadata_profile_id),
            (ALBUM, 1, 2)
        );
        assert_eq!(
            (a.root_folder.as_str(), a.monitor_new_items.as_str()),
            ("/music", "new")
        );
        assert_eq!(
            c.connects[0],
            ("http://192.168.1.5:8686".to_string(), KEY.to_string())
        );
        drop(c);
    }
    // Lidarr has all files but the library has not seen them: still processing.
    r.lidarr.0.lock().unwrap().album = Some(Some(LidarrProgress {
        id: 7,
        files: 10,
        tracks: 10,
    }));
    assert_eq!(r.music.lidarr_run().await.unwrap().finished, 0);
    assert_eq!(state(&r, id), RequestState::Processing);
    // The album lands in the library: matched by MusicBrainz id, not by name.
    put_in_library(&r, ARTIST, ALBUM);
    assert_eq!(r.music.lidarr_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    assert_eq!(
        r.music.lidarr_run().await.unwrap(),
        Default::default(),
        "nothing left to do"
    );
    // Every change told the inbox: created+approved, sent, available.
    assert!(
        r.sink
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == id)
            .count()
            >= 3
    );
}

#[tokio::test]
async fn an_album_without_ids_in_its_files_is_known_by_lidarrs_own_paths() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    let files = |f: &[&str]| {
        let mut c = r.lidarr.0.lock().unwrap();
        c.album = Some(Some(LidarrProgress {
            id: 7,
            files: 1,
            tracks: 1,
        }));
        c.files = f.iter().map(|x| (*x).to_string()).collect();
    };
    // Lidarr is through, the library has not looked yet.
    files(&["/music/Radiohead/OK/01.flac"]);
    assert_eq!(r.music.lidarr_run().await.unwrap().finished, 0);
    put_tagged(&r, vec![], vec![]);
    // Another folder, a file too many, no file at all: not this album.
    for other in [
        &["/music/Radiohead/KO/01.flac"][..],
        &["/music/Muse/Radiohead/OK/01.flac"],
        &["/music/Radiohead/OK/01.flac", "/music/Radiohead/OK/02.flac"],
        &["/music/01.flac"],
        &[],
    ] {
        files(other);
        assert_eq!(r.music.lidarr_run().await.unwrap().finished, 0, "{other:?}");
        assert_eq!(state(&r, id), RequestState::Processing);
    }
    // Lidarr sees the folder at another place than the library does.
    files(&["/music/Radiohead/OK/01.flac"]);
    assert_eq!(r.music.lidarr_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
    // From now on the library knows the album by itself.
    assert!(
        engine_domain::music_requests::MusicAvailabilityRepo::album_in_library(&r.store, ALBUM)
            .unwrap()
    );
}

#[tokio::test]
async fn client_reads_the_files_of_an_album() {
    let t = MockTransport::new().route(
        "/trackfile",
        200,
        r#"[{"id":1,"path":"/music/A/B/01.flac"},{"id":2,"path":"/music/A/B/02.flac"}]"#,
    );
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(
        c.album_files(9).await.unwrap(),
        ["/music/A/B/01.flac", "/music/A/B/02.flac"]
    );
    let q = &c.transport().requests()[0];
    assert_eq!(q.url.query(), Some("albumId=9"));
}

#[tokio::test]
async fn two_rounds_at_once_add_an_album_once() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.lidarr.0.lock().unwrap().slow_add = true;
    let (a, b) = tokio::join!(r.music.lidarr_run(), r.music.lidarr_run_now(&r.admin));
    assert_eq!(a.unwrap().sent + b.unwrap().sent, 1);
    assert_eq!(r.lidarr.0.lock().unwrap().added_albums.len(), 1);
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!((got.state, got.error), (RequestState::Processing, None));
}

#[tokio::test]
async fn an_approved_request_asks_for_a_round_at_once_with_lidarr_alone() {
    let r = rig();
    connect(&r);
    assert!(!r.music.wants_round());
    request(&r, MusicRequestKind::Album, ALBUM);
    assert!(r.music.wants_round(), "approved: not at the next tick");
    r.music.lidarr_run().await.unwrap();
    assert!(!r.music.wants_round(), "sent: nothing is due");
}

#[tokio::test]
async fn an_album_the_library_has_never_goes_to_lidarr() {
    let r = rig();
    connect(&r);
    put_in_library(&r, ARTIST, ALBUM);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
    assert!(r.lidarr.0.lock().unwrap().added_albums.is_empty());
    // Another album with a different id is no match, whatever its title.
    let other = request(&r, MusicRequestKind::Album, OTHER);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, other), RequestState::Processing);
}

#[tokio::test]
async fn without_a_connection_the_request_waits_with_a_note_and_goes_on_later() {
    let r = rig();
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 0);
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!(got.state, RequestState::Approved);
    assert_eq!(
        got.error.as_deref(),
        Some("Es ist kein Lidarr verbunden. Ein Admin muss es in den Einstellungen eintragen.")
    );
    let told = r.sink.0.lock().unwrap().len();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        r.sink.0.lock().unwrap().len(),
        told,
        "the same note is not announced again"
    );
    connect(&r);
    r.music.lidarr_run().await.unwrap();
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!((got.state, got.error), (RequestState::Processing, None));
}

#[tokio::test]
async fn an_unreachable_lidarr_backs_off_and_a_refusal_fails_the_request() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.lidarr.0.lock().unwrap().add_error = Some(ArrError::Network("refused".into()));
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Approved);
    assert!(
        r.music
            .get(&r.admin, id)
            .unwrap()
            .error
            .unwrap()
            .ends_with("Lidarr ist nicht erreichbar. Es wird später noch mal versucht.")
    );
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        r.lidarr.0.lock().unwrap().added_albums.len(),
        1,
        "no second call inside the pause"
    );

    // A new save clears the pause; a refusal is final.
    connect(&r);
    r.lidarr.0.lock().unwrap().add_error =
        Some(ArrError::Invalid("Lidarr does not know this album.".into()));
    r.music.lidarr_run().await.unwrap();
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!(got.state, RequestState::Failed);
    assert_eq!(
        got.error.as_deref(),
        Some("Lidarr does not know this album.")
    );
}

#[tokio::test]
async fn with_nothing_connected_nobody_may_ask_and_what_is_there_waits() {
    let r = rig();
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let album = request(&r, MusicRequestKind::Album, ALBUM);
    let track = request(&r, MusicRequestKind::Track, OTHER);
    let artist = request(&r, MusicRequestKind::Artist, ARTIST);
    assert!(!r.music.connected());
    assert!(!r.music.may_ask(&r.admin).unwrap() && !r.music.may_ask(&bob).unwrap());
    for _ in 0..3 {
        r.music.backends_run().await.unwrap();
        r.clock
            .fetch_add(3_600_000, std::sync::atomic::Ordering::SeqCst);
    }
    for id in [album, track, artist] {
        assert_eq!(state(&r, id), RequestState::Approved, "waits, never fails");
    }
    assert!(r.lidarr.0.lock().unwrap().connects.is_empty());

    // One service is enough, and what waited goes on.
    connect(&r);
    assert!(r.music.connected());
    assert!(r.music.may_ask(&r.admin).unwrap() && r.music.may_ask(&bob).unwrap());
    r.music.backends_run().await.unwrap();
    for id in [album, artist] {
        assert_eq!(state(&r, id), RequestState::Processing);
    }

    // Trouble with the service is not "nothing connected".
    r.lidarr.0.lock().unwrap().away = true;
    r.music.backends_run().await.unwrap();
    assert!(r.music.may_ask(&bob).unwrap());
}

#[tokio::test]
async fn a_single_song_lidarr_can_not_fetch_says_so_to_the_person_who_asked() {
    // Lidarr takes whole albums only. (Usenet alone: downloads-fake.py, U7.)
    let r = rig();
    connect(&r);
    let rights = MusicRights {
        perm: MusicRequestPerm::REQUEST.union(MusicRequestPerm::AUTO_APPROVE),
        ..MusicRights::default()
    };
    r.music.set_rights(&r.admin, None, &rights).unwrap();
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let song = NewMusicRequest {
        kind: MusicRequestKind::Track,
        mbid: OTHER.into(),
        title: "Airbag".into(),
        artist: None,
    };
    let id = r.music.create(&bob, song).unwrap().id;
    r.music.backends_run().await.unwrap();
    for who in [&bob, &r.admin] {
        let got = r.music.get(who, id).unwrap();
        assert_eq!(got.state, RequestState::Failed);
        assert_eq!(
            got.error.as_deref(),
            Some("Einzelne Lieder kann dieser Server nicht holen. Frag das ganze Album an.")
        );
    }
    assert!(r.lidarr.0.lock().unwrap().added_albums.is_empty());
}

#[tokio::test]
async fn a_song_ends_at_once_nobody_has_to_free_it_and_it_costs_nothing_of_the_limit() {
    let r = rig();
    connect(&r);
    let rights = MusicRights {
        quota_albums: Some(1),
        quota_inherit: false,
        ..MusicRights::default()
    };
    r.music.set_rights(&r.admin, None, &rights).unwrap();
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let ask = |kind, mbid: &str| {
        r.music.create(
            &bob,
            NewMusicRequest {
                kind,
                mbid: mbid.into(),
                title: "Airbag".into(),
                artist: None,
            },
        )
    };
    let before = r.sink.0.lock().unwrap().len();
    let first = ask(MusicRequestKind::Track, OTHER).unwrap();
    let again = ask(MusicRequestKind::Track, OTHER).unwrap();
    assert_eq!(first.state, RequestState::Failed);
    assert_eq!(first.id, again.id, "one line in the list, however often");
    assert_eq!(
        r.music
            .error_codes(std::slice::from_ref(&first))
            .get(&first.id),
        Some(&"no_single_songs")
    );
    assert_eq!(
        r.sink.0.lock().unwrap().len(),
        before,
        "the answer says it, no notice"
    );
    // The one album of the limit is still there, and a used-up limit does not hide why a song ends.
    let album = ask(MusicRequestKind::Album, ALBUM).unwrap();
    assert_eq!(album.state, RequestState::Pending);
    assert!(ask(MusicRequestKind::Album, OTHER).is_err());
    let late = ask(MusicRequestKind::Track, ARTIST).unwrap();
    assert_eq!(late.state, RequestState::Failed);
}

#[tokio::test]
async fn an_album_lidarr_dropped_fails_but_a_silent_lidarr_changes_nothing() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
    r.lidarr.0.lock().unwrap().progress_error = true;
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        state(&r, id),
        RequestState::Processing,
        "no answer is not a no"
    );
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.progress_error = false;
        c.album = Some(None);
    }
    connect(&r); // clears the pause
    // Just sent: not called dropped yet.
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        state(&r, id),
        RequestState::Processing,
        "a grace time first"
    );
    r.clock
        .fetch_add(10 * 60_000, std::sync::atomic::Ordering::SeqCst);
    r.music.lidarr_run().await.unwrap();
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!(
        (got.state, got.error.as_deref()),
        (RequestState::Failed, Some("Lidarr no longer has it"))
    );
}

#[tokio::test]
async fn an_artist_is_partly_available_until_lidarr_has_every_track() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Artist, ARTIST);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().added_artists.len(), 1);
    assert_eq!(state(&r, id), RequestState::Processing);
    r.lidarr.0.lock().unwrap().artist = Some(Some(LidarrProgress {
        id: 8,
        files: 3,
        tracks: 12,
    }));
    put_in_library(&r, ARTIST, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::PartiallyAvailable);
    r.lidarr.0.lock().unwrap().artist = Some(Some(LidarrProgress {
        id: 8,
        files: 12,
        tracks: 12,
    }));
    assert_eq!(r.music.lidarr_run().await.unwrap().finished, 1);
    assert_eq!(state(&r, id), RequestState::Available);
}

#[tokio::test]
async fn nothing_is_sent_while_the_music_switch_is_off_or_to_a_switched_off_connection() {
    let r = rig();
    let mut i = input();
    i.enabled = Some(false);
    r.music.lidarr_save(&r.admin, i).unwrap();
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    let got = r.music.get(&r.admin, id).unwrap();
    assert_eq!(got.state, RequestState::Approved);
    assert_eq!(
        got.error.as_deref(),
        Some(
            "Die Lidarr-Verbindung ist ausgeschaltet. Ein Admin kann sie in den Einstellungen anschalten."
        )
    );
    assert!(r.lidarr.0.lock().unwrap().added_albums.is_empty());
}

fn user(r: &Rig, n: u8) -> Actor {
    let a = Actor {
        id: Id::from_bytes([n; 16]),
        admin: false,
    };
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, ?2, ?3, '{}', 0)",
                    rusqlite::params![a.id.as_bytes().to_vec(), format!("user-{}", a.id), policy],
                )
                .map(|_| ())
                .map_err(|e| EngineError::Io(e.to_string()))
        })
        .unwrap();
    a
}

#[test]
fn only_those_who_may_request_may_search() {
    let r = rig();
    let bob = user(&r, 2);
    assert!(
        r.music.may_search(&bob).is_ok(),
        "the default right is to request"
    );
    r.music
        .set_rights(
            &r.admin,
            Some(bob.id),
            &MusicRights {
                perm: MusicRequestPerm::VIEW,
                ..MusicRights::default()
            },
        )
        .unwrap();
    assert!(matches!(
        r.music.may_search(&bob),
        Err(EngineError::Forbidden)
    ));
    assert!(r.music.may_search(&r.admin).is_ok());
}

fn nth_album(n: usize) -> String {
    format!("0383dadf-2a4e-4d10-a46a-e9e041da8{n:03}")
}

fn added(r: &Rig, mbid: &str) -> usize {
    let c = r.lidarr.0.lock().unwrap();
    c.added_albums.iter().filter(|a| a.mbid == mbid).count()
}

#[tokio::test]
async fn an_album_lidarr_has_trouble_with_does_not_hold_back_the_others() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().broken = vec![ALBUM.into()];
    let bad = request(&r, MusicRequestKind::Album, ALBUM);
    let good = request(&r, MusicRequestKind::Album, OTHER);
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 1);
    assert_eq!(state(&r, good), RequestState::Processing);
    assert_eq!(state(&r, bad), RequestState::Approved);
    let note = r.music.get(&r.admin, bad).unwrap().error.unwrap();
    assert!(note.contains("503"), "{note}");
    // It waits longer each time, and a later one still goes at once.
    let later = request(&r, MusicRequestKind::Album, &nth_album(1));
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, later), RequestState::Processing);
    assert_eq!(added(&r, ALBUM), 1, "inside its own pause");
    r.clock
        .fetch_add(31_000, std::sync::atomic::Ordering::SeqCst);
    r.lidarr.0.lock().unwrap().broken.clear();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, bad), RequestState::Processing);
}

#[tokio::test]
async fn a_lidarr_that_answers_nothing_but_errors_is_not_called_for_every_album() {
    let r = rig();
    connect(&r);
    let all: Vec<String> = (0..9).map(nth_album).collect();
    for m in &all {
        request(&r, MusicRequestKind::Album, m);
    }
    r.lidarr.0.lock().unwrap().broken = all.clone();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().added_albums.len(), 3);
    // The next round goes on with the ones that were not asked for yet.
    r.lidarr.0.lock().unwrap().broken.truncate(3);
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 6);
}

#[tokio::test]
async fn a_lidarr_that_is_away_is_asked_once_for_all() {
    let r = rig();
    connect(&r);
    request(&r, MusicRequestKind::Album, ALBUM);
    request(&r, MusicRequestKind::Album, OTHER);
    r.lidarr.0.lock().unwrap().away = true;
    r.music.lidarr_run().await.unwrap();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().added_albums.len(), 1);
}

// ---- deleting a request ends only what is ours ----

/// Shapes from Lidarr's `CommandResource`, `HistoryResource` and `QueueResource`.
fn search_command(status: &str, album: i64) -> String {
    json!({
        "id": 90, "name": "AlbumSearch", "status": status, "body": {"albumIds": [album]},
        "started": "2026-12-25T10:00:00Z", "ended": "2026-12-25T10:00:20Z"
    })
    .to_string()
}

fn grabbed(album: i64, date: &str, download: &str) -> Value {
    json!({"albumId": album, "eventType": "grabbed", "date": date, "downloadId": download})
}

#[tokio::test]
async fn client_knows_its_own_downloads_by_its_own_search() {
    let history = json!({"records": [
        grabbed(77, "2026-12-25T10:04:00Z", "BY-HAND-LATER"),
        grabbed(77, "2026-12-25T10:00:20.5Z", "RIGHT-AFTER"),
        grabbed(77, "2026-12-25T10:00:07Z", "OURS"),
        grabbed(78, "2026-12-25T10:00:07Z", "OTHER-ALBUM"),
        grabbed(77, "2026-12-25T09:59:59Z", "BEFORE"),
        {"albumId": 77, "eventType": "downloadFailed", "date": "2026-12-25T10:00:08Z", "downloadId": "FAILED"},
    ]})
    .to_string();
    let client = |command: &str| {
        let t = MockTransport::new()
            .route("/command/90", 200, command)
            .route("/history", 200, &history);
        LidarrClient::new(t, base(), KEY)
    };
    let c = client(&search_command("completed", 77));
    assert_eq!(
        c.own_grabs(77, 90).await.unwrap(),
        Some(vec!["OURS".to_owned()])
    );
    let c = client(&search_command("started", 77));
    assert_eq!(c.own_grabs(77, 90).await.unwrap(), None, "still searching");
    // Lidarr was set up anew: the number names somebody else's search now.
    let c = client(&search_command("completed", 5));
    assert_eq!(c.own_grabs(77, 90).await.unwrap(), Some(vec![]));
}

fn album_now(mbid: &str) -> String {
    json!({"id": 77, "foreignAlbumId": mbid, "monitored": true}).to_string()
}

fn queued(id: i64, album: i64, download: &str, status: &str, state: &str) -> Value {
    json!({"id": id, "albumId": album, "downloadId": download, "status": status, "trackedDownloadState": state})
}

fn stop(downloads: &[&str]) -> AlbumStop {
    AlbumStop {
        id: 77,
        mbid: ALBUM.into(),
        downloads: downloads.iter().map(|d| (*d).to_owned()).collect(),
        unwatch: true,
    }
}

fn changes(c: &LidarrClient<MockTransport>) -> Vec<String> {
    c.transport()
        .requests()
        .iter()
        .filter(|r| r.method != Method::Get)
        .map(|r| r.url.path().rsplit("/v1").next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn client_ends_its_own_running_download_and_nothing_else() {
    let queue = json!({"records": [
        queued(1, 77, "BY-HAND", "downloading", "downloading"),
        queued(2, 77, "OURS", "downloading", "downloading"),
        queued(3, 77, "DONE", "completed", "importPending"),
        queued(4, 77, "BOX-SET", "downloading", "downloading"),
        queued(5, 78, "BOX-SET", "downloading", "downloading"),
    ]})
    .to_string();
    let t = MockTransport::new()
        .route_method(Method::Get, "/album/77", 200, &album_now(ALBUM))
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(Method::Get, "/queue", 200, &queue)
        .route_method(Method::Delete, "/queue/2", 200, "{}");
    let c = LidarrClient::new(t, base(), KEY);
    assert!(
        c.stop_album(&stop(&["OURS", "DONE", "BOX-SET"]))
            .await
            .unwrap()
    );
    assert_eq!(changes(&c), ["/album/monitor", "/queue/2"]);
    let last = c.transport().last_request().unwrap();
    let q: Vec<(String, String)> = last.url.query_pairs().into_owned().collect();
    assert!(q.contains(&("removeFromClient".into(), "true".into())));
    assert!(q.contains(&("skipRedownload".into(), "true".into())));
    assert!(q.contains(&("blocklist".into(), "false".into())));
    // Not in the queue (yet): the caller looks again.
    assert!(!c.stop_album(&stop(&["LATER"])).await.unwrap());
}

#[tokio::test]
async fn client_leaves_an_album_alone_whose_number_belongs_to_another_one_now() {
    let queue = json!({"records": [queued(2, 77, "OURS", "downloading", "downloading")]});
    let t = MockTransport::new()
        .route_method(Method::Get, "/album/77", 200, &album_now(OTHER))
        .route_method(Method::Get, "/queue", 200, &queue.to_string());
    let c = LidarrClient::new(t, base(), KEY);
    assert!(c.stop_album(&stop(&["OURS"])).await.unwrap());
    assert!(changes(&c).is_empty());
}

fn stops(r: &Rig) -> Vec<AlbumStop> {
    r.lidarr.0.lock().unwrap().stops.clone()
}

fn later(r: &Rig, ms: i64) {
    r.clock.fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test]
async fn deleting_a_request_ends_what_lidarr_downloads_for_it() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.lidarr.0.lock().unwrap().grabs = Some(vec!["OURS".into()]);
    r.music.lidarr_run().await.unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let got = stops(&r);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].id, got[0].mbid.as_str()), (7, ALBUM));
    assert_eq!(got[0].downloads, ["OURS"]);
    assert!(got[0].unwatch);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(stops(&r).len(), 1, "once");
}

#[tokio::test]
async fn a_delete_waits_for_our_search_the_queue_and_a_lidarr_that_is_away() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    r.lidarr.0.lock().unwrap().away = true;
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    assert!(r.music.get(&r.admin, id).is_err(), "gone at once");
    assert!(stops(&r).is_empty());
    // Back, but our search still runs: the album is no longer watched, its download is to come.
    r.lidarr.0.lock().unwrap().away = false;
    r.music.lidarr_run().await.unwrap();
    assert!(stops(&r)[0].unwatch && stops(&r)[0].downloads.is_empty());
    // The search is over, Lidarr does not list the download yet, then it does.
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.grabs = Some(vec!["OURS".into()]);
        c.unlisted = true;
    }
    r.music.lidarr_run().await.unwrap();
    r.lidarr.0.lock().unwrap().unlisted = false;
    later(&r, 60_000);
    r.music.lidarr_run().await.unwrap();
    let got = stops(&r);
    assert_eq!(got.len(), 3);
    assert_eq!(got[2].downloads, ["OURS"]);
    assert!(!got[2].unwatch, "only once");
    r.music.lidarr_run().await.unwrap();
    assert_eq!(stops(&r).len(), 3);
}

#[tokio::test]
async fn an_album_asked_for_again_is_not_ended_by_the_delete_before() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.lidarr.0.lock().unwrap().grabs = Some(vec!["OURS".into()]);
    r.music.lidarr_run().await.unwrap();
    r.lidarr.0.lock().unwrap().away = true;
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    let again = request(&r, MusicRequestKind::Album, ALBUM);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.away = false;
        c.watched = true; // from the first time
    }
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, again), RequestState::Processing);
    assert!(stops(&r).is_empty(), "the new request wants it");
    // Deleted as well: the album is no longer watched, we had switched it on.
    r.music.delete_and_stop(&r.admin, again).await.unwrap();
    let got = stops(&r);
    assert_eq!((got.len(), got[0].unwatch), (1, true));
}

#[tokio::test]
async fn an_available_album_another_lidarr_and_an_artist_are_left_alone() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().grabs = Some(vec!["OURS".into()]);
    // In the library: nothing to end.
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    put_in_library(&r, ARTIST, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Available);
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    // An artist: Lidarr searches by itself, nothing says which download is ours.
    let id = request(&r, MusicRequestKind::Artist, OTHER);
    r.music.lidarr_run().await.unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    // Another Lidarr is connected meanwhile: our numbers mean nothing there.
    let id = request(&r, MusicRequestKind::Album, &nth_album(5));
    r.music.lidarr_run().await.unwrap();
    let mut i = input();
    i.url = "http://192.168.1.9:8686".into();
    r.music.lidarr_save(&r.admin, i).unwrap();
    r.music.delete_and_stop(&r.admin, id).await.unwrap();
    r.music.lidarr_run().await.unwrap();
    assert!(stops(&r).is_empty());
}

#[tokio::test]
async fn a_request_deleted_while_it_is_sent_is_ended_in_the_same_round() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.slow_add = true;
        c.grabs = Some(vec!["OURS".into()]);
    }
    let (run, del) = tokio::join!(r.music.lidarr_run(), r.music.delete_and_stop(&r.admin, id));
    run.unwrap();
    del.unwrap();
    assert_eq!(stops(&r)[0].downloads, ["OURS"]);
}
