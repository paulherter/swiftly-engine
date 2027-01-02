//! Music requests that really get fetched: the Lidarr client against recorded answers, and the
//! use cases (connection, sending, status sync) against a mock Lidarr and a real database.
//! No network anywhere.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::music_requests::{
    CatalogAnswer, CatalogFut, MusicAlbumDetail, MusicAlbumHit, MusicArtistDetail, MusicArtistHit,
    MusicCatalog, MusicRequestKind, MusicRequestPerm, MusicRights, MusicSearchResult, SearchSoFar,
};
use engine_domain::requests::RequestState;
use engine_domain::{
    Confidence, DirRef, EngineError, Event, EventSink, FileKind, FileUpsert, Id, ItemKind,
    ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, ParentRef, Provider, SettingRepo,
};
use engine_requests::arr::{ArrError, ArrStatus, Fut, Named, RootFolder};
use engine_requests::crypto::Seal;
use engine_requests::lidarr::{
    AddAlbum, AddArtist, AlbumSent, AlbumStop, ArtistSent, ArtistStop, BUSY_TEXT, LidarrProgress,
    Opening, Opens, Queued, TakeSong,
};
use engine_requests::song::{SongFile, SongWanted};
use engine_requests::{
    Actor, LidarrApi, LidarrClient, LidarrConnector, LidarrInput, LidarrProbeInput, MusicRequests,
    MusicRequestsConfig, NewMusicRequest,
};
use serde_json::{Value, json};
use swiftly_net::{Method, MockTransport, Url};

pub(super) const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const OTHER: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8eb3";
pub(super) const NOW: i64 = 1_764_633_600_000;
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
        asked: vec![ALBUM.into()],
        begun: None,
        search: true,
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
const COMMANDS_BUSY: &str = r#"[{"name":"RefreshArtist","commandName":"Refresh Artist","status":"started","id":5,"body":{"artistIds":[3]}}]"#;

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
        json!({"monitor": "existing", "albumsToMonitor": [ALBUM], "searchForMissingAlbums": false})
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
        .route_method(Method::Post, "/album", 201, r#"{"id":77,"artistId":3}"#)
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

#[tokio::test(start_paused = true)]
async fn client_searches_only_once_lidarr_has_read_the_songs() {
    let search = |t: MockTransport| async {
        let c = LidarrClient::new(t, base(), KEY);
        c.add_album(&album_add()).await.unwrap();
        let reqs = c.transport().requests();
        let looks = |r: &&swiftly_net::HttpRequest| r.url.path().ends_with("/track");
        let sent = |r: &swiftly_net::HttpRequest| {
            r.method == Method::Post && r.url.path().ends_with("/command")
        };
        let at = reqs.iter().position(sent).expect("it searches");
        assert_eq!(reqs[at..].iter().filter(looks).count(), 0);
        reqs[..at].iter().filter(looks).count()
    };
    let read = r#"[{"id":1,"title":"Airbag"}]"#;
    let t = || lidarr_mock(41).route_method(Method::Post, "/command", 201, r#"{"id":9}"#);
    assert_eq!(search(t().route("/track", 200, read)).await, 1);
    let late = t().route("/track", 200, "[]").route("/track", 200, "[]");
    assert_eq!(search(late.route("/track", 200, read)).await, 3);
    // It does not wait for ever, and not at all when Lidarr does not say.
    assert_eq!(search(t().route("/track", 200, "[]")).await, 30);
    assert_eq!(search(t().route("/track", 500, "{}")).await, 1);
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
        begun: false,
    };
    assert_eq!(
        c.add_artist(&add, no_note()).await.unwrap(),
        ArtistSent {
            id: 5,
            albums: None
        }
    );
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
    pub(super) progress_error: bool,
    /// How often it was asked how far an album is.
    progress_calls: usize,
    /// The album's files, as Lidarr sees them.
    pub(super) files: Vec<String>,
    /// Albums Lidarr answers 503 for while everything else works.
    broken: Vec<String>,
    /// Nothing of Lidarr answers.
    away: bool,
    /// Something else answers at its address: a proxy whose Lidarr is away.
    proxy: bool,
    /// What our search brought; `None`: it still runs.
    pub(super) grabs: Option<Vec<String>>,
    /// Lidarr watched the album already.
    pub(super) watched: bool,
    /// Lidarr lists the download only at the next look.
    unlisted: bool,
    pub(super) stops: Vec<AlbumStop>,
    /// The albums an artist request switched on; `None`: the artist is new to Lidarr.
    artist_albums: Option<Vec<i64>>,
    artist_stops: Vec<ArtistStop>,
    artist_busy: bool,
    /// Ending an artist takes until this is told.
    hold: Option<Arc<tokio::sync::Notify>>,
    /// What its catalogue finds; `None`: it answers 503.
    found: Option<MusicSearchResult>,
    /// The artist as it keeps them itself.
    kept: Option<MusicArtistDetail>,
    searched: Vec<String>,
    /// How long its catalogue takes to answer.
    search_takes: std::time::Duration,
    /// What Lidarr's queue lists; `None`: it does not tell.
    pub(super) queue: Option<Vec<Queued>>,
    /// The album is not out yet.
    unreleased: bool,
    /// How often a search was started once more.
    pub(super) again: usize,
    /// How such a search ends when Lidarr does not answer it.
    search_fails: Option<ArrError>,
    /// Like the real Lidarr: an add takes a moment, and an album it has got meanwhile is refused.
    slow_add: bool,
    /// The song the album is, when it is a single.
    pub(super) single: Option<SongWanted>,
    /// The files of the download in its queue.
    pub(super) loaded: Vec<SongFile>,
    /// The songs of the artist it has already.
    pub(super) held: Vec<SongFile>,
    pub(super) taken: Vec<TakeSong>,
    /// (row, never again)
    pub(super) turned: Vec<(i64, bool)>,
    /// It is told to take a file and does not.
    pub(super) takes_none: bool,
    /// The call to take it fails.
    pub(super) take_fails: Option<ArrError>,
    /// How often it was asked which song a single is.
    pub(super) asked_song: usize,
    /// The file at the place of the song, and its recording.
    pub(super) at: Option<(String, String)>,
    /// The tags there are, and those each artist wears.
    pub(super) tags: Vec<Named>,
    pub(super) worn: std::collections::BTreeMap<i64, Vec<i64>>,
    /// Every tag put on (`true`) or taken off: (artist, tag, on).
    pub(super) tagged: Vec<(i64, i64, bool)>,
    /// Setting a tag fails.
    pub(super) no_tags: bool,
    /// Free bytes in the folder for new music; `None`: it does not say.
    pub(super) free: Option<i64>,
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
    fn artist_tags(&self, artist: i64) -> Fut<'_, Option<Vec<i64>>> {
        let worn = self.0.lock().unwrap().worn.get(&artist).cloned();
        Box::pin(async move { Ok(Some(worn.unwrap_or_default())) })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        let l = self.0.lock().unwrap().tags.clone();
        Box::pin(async move { Ok(l) })
    }
    fn make_tag<'a>(&'a self, label: &'a str) -> Fut<'a, i64> {
        let mut c = self.0.lock().unwrap();
        let id = 100 + c.tags.len() as i64;
        c.tags.push(Named {
            id,
            name: label.into(),
        });
        Box::pin(async move { Ok(id) })
    }
    fn tag_artist(&self, artist: i64, tag: i64, on: bool) -> Fut<'_, ()> {
        let mut c = self.0.lock().unwrap();
        let fails = c.no_tags;
        if !fails {
            c.tagged.push((artist, tag, on));
            let l = c.worn.entry(artist).or_default();
            l.retain(|t| *t != tag);
            if on {
                l.push(tag);
            }
        }
        Box::pin(async move {
            if fails {
                return Err(ArrError::Network("connection refused".into()));
            }
            Ok(())
        })
    }
    fn status(&self) -> Fut<'_, ArrStatus> {
        let (away, proxy) = {
            let c = self.0.lock().unwrap();
            (c.away, c.proxy)
        };
        Box::pin(async move {
            if away {
                return Err(ArrError::Network("connection refused".into()));
            }
            if proxy {
                return Err(ArrError::Parse);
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
        let free_space = self.0.lock().unwrap().free;
        Box::pin(async move {
            Ok(vec![RootFolder {
                id: 1,
                path: "/music".into(),
                free_space,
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
    fn add_artist(&self, a: &AddArtist, opens: Opens) -> Fut<'_, ArtistSent> {
        let mut c = self.0.lock().unwrap();
        c.added_artists.push(a.clone());
        if let Some(on) = c.artist_albums.as_ref().filter(|l| !l.is_empty()) {
            assert!(opens(&Opening {
                artist: 8,
                albums: on.clone(),
                ..Opening::default()
            }));
        }
        let sent = ArtistSent {
            id: 8,
            albums: c.artist_albums.clone(),
        };
        let r = c.add_error.clone().map_or(Ok(sent), Err);
        Box::pin(async move { r })
    }
    fn stop_artist(&self, a: &ArtistStop) -> Fut<'_, bool> {
        let mut c = self.0.lock().unwrap();
        let r = if c.away {
            Err(ArrError::Network("connection refused".into()))
        } else {
            c.artist_stops.push(a.clone());
            Ok(!c.artist_busy)
        };
        let hold = c.hold.clone();
        Box::pin(async move {
            if let Some(h) = hold {
                h.notified().await;
            }
            r
        })
    }
    fn search(&self, text: &str) -> Fut<'_, MusicSearchResult> {
        let mut c = self.0.lock().unwrap();
        c.searched.push(text.into());
        let r = c
            .found
            .clone()
            .ok_or_else(|| ArrError::Http(503, "down".into()));
        let takes = c.search_takes;
        Box::pin(async move {
            if !takes.is_zero() {
                tokio::time::sleep(takes).await;
            }
            r
        })
    }
    fn artist_kept(&self, _: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        let kept = self.0.lock().unwrap().kept.clone();
        Box::pin(async move { Ok(kept) })
    }
    fn artist_facts(&self, _: &str) -> Fut<'_, Option<MusicArtistDetail>> {
        let c = self.0.lock().unwrap();
        let (found, takes) = (c.found.clone(), c.search_takes);
        Box::pin(async move {
            tokio::time::sleep(takes).await;
            Ok(found.map(|f| MusicArtistDetail {
                artist: f.artists[0].clone(),
                albums: f.albums,
            }))
        })
    }
    fn album_facts(&self, _: &str) -> Fut<'_, Option<MusicAlbumHit>> {
        let found = self.0.lock().unwrap().found.clone();
        Box::pin(async move { Ok(found.and_then(|f| f.albums.first().cloned())) })
    }
    fn album_progress(&self, _: &str) -> Fut<'_, Option<LidarrProgress>> {
        let mut c = self.0.lock().unwrap();
        c.progress_calls += 1;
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
    fn queued(&self) -> Fut<'_, Vec<Queued>> {
        let r = self.0.lock().unwrap().queue.clone();
        Box::pin(async move { r.ok_or(ArrError::Unsupported) })
    }
    fn song_wanted(&self, _: i64) -> Fut<'_, Option<SongWanted>> {
        let mut c = self.0.lock().unwrap();
        c.asked_song += 1;
        let r = Ok(c.single.clone());
        Box::pin(async move { r })
    }
    fn song_there(&self, _: i64) -> Fut<'_, Option<String>> {
        let c = self.0.lock().unwrap();
        let r = c.single.as_ref().filter(|_| !c.files.is_empty());
        let r = Ok(r.and_then(|s| s.slots[0].recording.clone()));
        Box::pin(async move { r })
    }
    fn song_files(&self, _: &str) -> Fut<'_, Vec<SongFile>> {
        let r = Ok(self.0.lock().unwrap().loaded.clone());
        Box::pin(async move { r })
    }
    fn songs_held(&self, _: i64) -> Fut<'_, Vec<SongFile>> {
        let r = Ok(self.0.lock().unwrap().held.clone());
        Box::pin(async move { r })
    }
    fn song_at(&self, release: i64, track: i64) -> Fut<'_, Option<(String, String)>> {
        assert_eq!((release, track), (70, 700));
        let r = Ok(self.0.lock().unwrap().at.clone());
        Box::pin(async move { r })
    }
    fn take_song(&self, t: &TakeSong) -> Fut<'_, bool> {
        let mut c = self.0.lock().unwrap();
        c.taken.push(t.clone());
        let r = c.take_fails.clone().map_or(Ok(!c.takes_none), Err);
        Box::pin(async move { r })
    }
    fn turn_down(&self, row: i64, never: bool) -> Fut<'_, ()> {
        let mut c = self.0.lock().unwrap();
        c.turned.push((row, never));
        c.queue = Some(Vec::new());
        Box::pin(async { Ok(()) })
    }
    fn not_stuck(&self, album: i64, today: &str) -> Fut<'_, bool> {
        assert_eq!((album, today.len()), (7, 10));
        let r = Ok(self.0.lock().unwrap().unreleased);
        Box::pin(async move { r })
    }
    fn search_album(&self, album: i64, mbid: &str) -> Fut<'_, Option<i64>> {
        assert_eq!((album, mbid), (7, ALBUM));
        let mut c = self.0.lock().unwrap();
        c.again += 1;
        let r = c.search_fails.clone().map_or(Ok(Some(90)), Err);
        Box::pin(async move { r })
    }
    fn album_files(&self, album: i64) -> Fut<'_, Vec<String>> {
        assert_eq!(album, 7);
        let r = Ok(self.0.lock().unwrap().files.clone());
        Box::pin(async move { r })
    }
}

#[derive(Default)]
pub(super) struct Sink(Mutex<Vec<Id>>);
impl EventSink for Sink {
    fn emit(&self, e: Event) {
        if let Event::MusicRequestChanged { request } = e {
            self.0.lock().unwrap().push(request);
        }
    }
}

pub(super) struct Rig {
    pub(super) store: Store,
    pub(super) music: MusicRequests,
    pub(super) lidarr: MockLidarr,
    pub(super) sink: Arc<Sink>,
    pub(super) clock: Arc<std::sync::atomic::AtomicI64>,
    pub(super) admin: Actor,
    pub(super) lib: Id,
}

pub(super) fn rig() -> Rig {
    let lidarr = MockLidarr::default();
    let mut r = rig_on(Arc::new(lidarr.clone()));
    r.lidarr = lidarr;
    r
}

pub(super) fn rig_on(connector: Arc<dyn LidarrConnector>) -> Rig {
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
        connector,
        Seal::new(b"test-master-key"),
        Arc::new(store.clone()),
    );
    Rig {
        store,
        music,
        lidarr: MockLidarr::default(),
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
        tag_requests: None,
    }
}

pub(super) fn connect(r: &Rig) {
    r.music.lidarr_save(&r.admin, input()).unwrap();
}

pub(super) fn request(r: &Rig, kind: MusicRequestKind, mbid: &str) -> Id {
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

pub(super) fn state(r: &Rig, id: Id) -> RequestState {
    r.music.get(&r.admin, id).unwrap().state
}

/// An artist with one album and one track file, all with the given MusicBrainz ids.
pub(super) fn put_in_library(r: &Rig, artist: &str, album_group: &str) {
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
        assert_eq!(a.root_folder.as_str(), "/music");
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
    // A wish that comes in the pause says what it waits for.
    let late = request(&r, MusicRequestKind::Album, SECOND);
    r.music.lidarr_run().await.unwrap();
    let note = r.music.get(&r.admin, late).unwrap().error;
    assert!(note.is_some_and(|n| n.contains("nicht erreichbar")));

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

/// A proxy answers in the place of a Lidarr that is away, with a page or "404": the wish waits as it does for any Lidarr that
/// is away. With a Lidarr that is well the same answer is about this album.
#[tokio::test]
async fn a_proxy_in_front_of_a_lidarr_that_is_away_fails_nothing() {
    for answer in [ArrError::Parse, ArrError::NotFound, ArrError::Redirected] {
        let r = rig();
        connect(&r);
        let id = request(&r, MusicRequestKind::Album, ALBUM);
        let set = |error: Option<ArrError>, proxy| {
            let mut c = r.lidarr.0.lock().unwrap();
            (c.add_error, c.proxy) = (error, proxy);
        };
        set(Some(answer.clone()), true);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(state(&r, id), RequestState::Approved, "{answer:?}");
        let note = r.music.get(&r.admin, id).unwrap().error.unwrap();
        assert!(
            note.ends_with("Es wird später noch mal versucht."),
            "{note}"
        );
        set(None, false);
        later(&r, 60_000);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(state(&r, id), RequestState::Processing, "{answer:?}");

        let r = rig();
        connect(&r);
        let id = request(&r, MusicRequestKind::Album, ALBUM);
        r.lidarr.0.lock().unwrap().add_error = Some(answer.clone());
        r.music.lidarr_run().await.unwrap();
        assert_eq!(state(&r, id), RequestState::Failed, "{answer:?}");
    }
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
    // Who does not manage requests reads a sentence of ours, never the words of the service.
    let bob = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    assert_eq!(
        r.music.get(&bob, id).unwrap().error.as_deref(),
        Some("Das Album konnte nicht geholt werden. Ein Admin weiß Bescheid.")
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

pub(super) fn user(r: &Rig, n: u8) -> Actor {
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

#[tokio::test]
async fn a_moment_without_lidarr_is_a_short_pause_however_many_requests_are_open() {
    let r = rig();
    connect(&r);
    for n in 0..6 {
        later(&r, 1);
        request(&r, MusicRequestKind::Album, &nth_album(n));
    }
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 6);
    let calls = || r.lidarr.0.lock().unwrap().progress_calls;
    let was = calls();
    r.lidarr.0.lock().unwrap().progress_error = true;
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        calls() - was,
        1,
        "one that does not answer is not asked for the others"
    );
    // It is back: the next round but one asks it for all of them.
    r.lidarr.0.lock().unwrap().progress_error = false;
    later(&r, 31_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(calls() - was, 7);
}

#[tokio::test]
async fn a_key_lidarr_does_not_take_lets_music_wait_for_the_right_one() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().add_error = Some(ArrError::Unauthorized);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    let note = ArrError::Unauthorized.user_text();
    assert_eq!(said(&r, id), (RequestState::Approved, Some(note)));
    // The new key is saved: it goes out at once.
    r.lidarr.0.lock().unwrap().add_error = None;
    connect(&r);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
}

#[tokio::test]
async fn the_oldest_of_very_many_open_requests_is_sent_and_arrives() {
    let r = rig();
    connect(&r);
    let ids: Vec<Id> = (0..205)
        .map(|n| {
            later(&r, 1);
            request(&r, MusicRequestKind::Album, &nth_album(n))
        })
        .collect();
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 205);
    put_in_library(&r, ARTIST, &nth_album(0));
    // Lidarr has it, the library holds one song of it: that needs a word of Lidarr's.
    r.lidarr.0.lock().unwrap().album = Some(Some(LidarrProgress {
        id: 7,
        files: 1,
        tracks: 1,
    }));
    for _ in 0..2 {
        r.music.lidarr_run().await.unwrap();
    }
    assert_eq!(state(&r, ids[0]), RequestState::Available);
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
        artists: Vec::new(),
        unwatch: true,
        artist_off: None,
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

/// What goes on behind an answer comes to its end.
async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

async fn take_back(r: &Rig, who: &Actor, id: Id) {
    r.music.delete_and_stop(who, id).await.unwrap();
    settle().await;
}

fn no_note() -> Opens {
    Arc::new(|_| true)
}

fn stops(r: &Rig) -> Vec<AlbumStop> {
    r.lidarr.0.lock().unwrap().stops.clone()
}

pub(super) fn later(r: &Rig, ms: i64) {
    r.clock.fetch_add(ms, std::sync::atomic::Ordering::SeqCst);
}

#[tokio::test]
async fn deleting_a_request_ends_what_lidarr_downloads_for_it() {
    let r = rig();
    connect(&r);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.lidarr.0.lock().unwrap().grabs = Some(vec!["OURS".into()]);
    r.music.lidarr_run().await.unwrap();
    take_back(&r, &r.admin, id).await;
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
    take_back(&r, &r.admin, id).await;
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
    take_back(&r, &r.admin, id).await;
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
    take_back(&r, &r.admin, again).await;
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
    take_back(&r, &r.admin, id).await;
    // An artist: Lidarr searches by itself, nothing says which download is ours.
    let id = request(&r, MusicRequestKind::Artist, OTHER);
    r.music.lidarr_run().await.unwrap();
    take_back(&r, &r.admin, id).await;
    // Another Lidarr is connected meanwhile: our numbers mean nothing there.
    let id = request(&r, MusicRequestKind::Album, &nth_album(5));
    r.music.lidarr_run().await.unwrap();
    let mut i = input();
    i.url = "http://192.168.1.9:8686".into();
    r.music.lidarr_save(&r.admin, i).unwrap();
    take_back(&r, &r.admin, id).await;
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
    settle().await;
    assert_eq!(stops(&r)[0].downloads, ["OURS"]);
}

// ---- taking an own request back ----

#[tokio::test]
async fn the_owner_takes_back_what_is_on_its_way_and_lidarr_ends_it() {
    let r = rig();
    connect(&r);
    let bob = user(&r, 5);
    let rights = MusicRights {
        perm: MusicRequestPerm::REQUEST | MusicRequestPerm::AUTO_APPROVE,
        ..MusicRights::default()
    };
    r.music.set_rights(&r.admin, Some(bob.id), &rights).unwrap();
    let ask = |mbid: &str| {
        let q = NewMusicRequest {
            kind: MusicRequestKind::Album,
            mbid: mbid.into(),
            title: "OK Computer".into(),
            artist: None,
        };
        r.music.create(&bob, q).unwrap()
    };
    // Let through by itself, and not sent yet.
    let first = ask(ALBUM);
    assert_eq!(first.state, RequestState::Approved);
    take_back(&r, &bob, first.id).await;
    assert!(stops(&r).is_empty());
    // It loads already.
    let second = ask(ALBUM);
    r.lidarr.0.lock().unwrap().grabs = Some(vec!["OURS".into()]);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, second.id), RequestState::Processing);
    let eve = user(&r, 6);
    assert!(r.music.delete_and_stop(&eve, second.id).await.is_err());
    take_back(&r, &bob, second.id).await;
    assert_eq!(stops(&r)[0].downloads, ["OURS"]);
    // It is here: nothing to take back any more.
    let third = ask(ALBUM);
    r.music.lidarr_run().await.unwrap();
    put_in_library(&r, ARTIST, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, third.id), RequestState::Available);
    assert!(matches!(
        r.music.delete_and_stop(&bob, third.id).await,
        Err(EngineError::Forbidden)
    ));
}

#[tokio::test]
async fn an_album_goes_on_for_who_asked_for_the_whole_artist() {
    let r = rig();
    connect(&r);
    request(&r, MusicRequestKind::Artist, ARTIST);
    let album = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    take_back(&r, &r.admin, album).await;
    assert_eq!(stops(&r)[0].artists, [8]);
    // And the client then changes nothing.
    let c = LidarrClient::new(
        MockTransport::new().route(
            "/album/7",
            200,
            &json!({"id": 7, "foreignAlbumId": ALBUM, "artistId": 8}).to_string(),
        ),
        base(),
        KEY,
    );
    let mut s = stop(&["OURS"]);
    s.artists = vec![8];
    assert!(c.stop_album(&s).await.unwrap());
    assert!(changes(&c).is_empty());
}

// ---- what Lidarr does not find ----

const DAY: i64 = 86_400_000;
const EMPTY: &str = "Die Suche hat nichts Passendes gefunden.";

/// An album Lidarr looked for: `grabs` is what the search brought, `queue` what loads now.
pub(super) async fn searched(r: &Rig, grabs: &[&str], queue: &[i64]) -> Id {
    connect(r);
    let id = request(r, MusicRequestKind::Album, ALBUM);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.grabs = Some(grabs.iter().map(|g| (*g).to_owned()).collect());
        c.queue = Some(queue_of(queue));
    }
    r.music.lidarr_run().await.unwrap();
    id
}

fn queue_of(albums: &[i64]) -> Vec<Queued> {
    let row = |a: &i64| Queued {
        artist: 8,
        album: *a,
        ..Queued::default()
    };
    albums.iter().map(row).collect()
}

pub(super) fn said(r: &Rig, id: Id) -> (RequestState, Option<String>) {
    let q = r.music.get(&r.admin, id).unwrap();
    (q.state, q.error)
}

#[tokio::test]
async fn a_search_that_brought_nothing_is_said_and_can_be_started_again() {
    let r = rig();
    let id = searched(&r, &[], &[]).await;
    assert_eq!(
        said(&r, id),
        (RequestState::Processing, None),
        "give it time"
    );
    later(&r, 3 * 60_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, Some(EMPTY.into())));
    let row = r.music.get(&r.admin, id).unwrap();
    let code = r.music.error_codes(std::slice::from_ref(&row));
    assert_eq!(code.get(&id).copied(), Some("nobody_has_it"));
    // Only who manages starts it again; Lidarr is then asked once more.
    let bob = user(&r, 5);
    assert!(r.music.retry(&bob, id).is_err());
    r.music.retry(&r.admin, id).unwrap();
    assert_eq!(said(&r, id), (RequestState::Approved, None));
    r.lidarr.0.lock().unwrap().watched = true; // from the first time
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
    assert_eq!(added(&r, ALBUM), 2);
    // We had switched it on: taking it back still ends that.
    take_back(&r, &r.admin, id).await;
    assert!(stops(&r)[0].unwatch);
}

#[tokio::test]
async fn a_download_that_comes_later_takes_the_note_away() {
    let r = rig();
    let id = searched(&r, &[], &[]).await;
    later(&r, 3 * 60_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id).1.as_deref(), Some(EMPTY));
    r.lidarr.0.lock().unwrap().queue = Some(queue_of(&[7]));
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
}

#[tokio::test]
async fn after_the_days_of_the_setting_the_request_gives_up() {
    let r = rig();
    // The setting of films, not one of its own.
    let films = engine_requests::Requests::new(engine_requests::RequestsConfig {
        repo: Arc::new(r.store.clone()),
        arr: Arc::new(r.store.clone()),
        avail: Arc::new(r.store.clone()),
        settings: Arc::new(r.store.clone()),
        users: Arc::new(r.store.clone()),
        sink: Arc::clone(&r.sink) as Arc<dyn EventSink>,
        clock: Arc::new(|| NOW),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(engine_requests::arr::HttpConnector),
        discover: None,
    });
    films.set_stuck_days(&r.admin, 3).unwrap();
    let id = searched(&r, &["OURS"], &[7]).await;
    // It loads for five days: that is no reason to give up.
    for _ in 0..5 {
        later(&r, DAY);
        r.music.lidarr_run().await.unwrap();
    }
    assert_eq!(said(&r, id), (RequestState::Processing, None));
    r.lidarr.0.lock().unwrap().queue = Some(Vec::new());
    later(&r, 2 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
    later(&r, DAY);
    r.music.lidarr_run().await.unwrap();
    let gave_up = Some("Kein Download gefunden.".to_owned());
    assert_eq!(said(&r, id), (RequestState::Failed, gave_up));
    r.music.lidarr_run().await.unwrap();
    // A new try gets its full time.
    r.music.retry(&r.admin, id).unwrap();
    r.music.lidarr_run().await.unwrap();
    later(&r, DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn an_album_nobody_had_is_searched_for_again_and_ever_more_seldom() {
    let r = rig();
    let id = searched(&r, &[], &[]).await;
    let hour = 3_600_000;
    let again = async |hours: i64| {
        for _ in 0..hours {
            later(&r, hour);
            r.music.lidarr_run().await.unwrap();
        }
        r.lidarr.0.lock().unwrap().again
    };
    assert_eq!(again(5).await, 0);
    assert_eq!(again(1).await, 1);
    assert_eq!(said(&r, id), (RequestState::Processing, Some(EMPTY.into())));
    assert_eq!(again(11).await, 1);
    assert_eq!(again(1).await, 2);
    assert_eq!(again(23).await, 2);
    assert_eq!(again(1).await, 3);
    // Not while it loads.
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.grabs = Some(vec!["LATE".into()]);
        c.queue = Some(queue_of(&[7]));
    }
    assert_eq!(again(47).await, 3);
    assert_eq!(again(1).await, 3);
    assert_eq!(said(&r, id), (RequestState::Processing, None));
}

#[tokio::test]
async fn a_search_whose_answer_was_lost_counts_as_one() {
    let hours = async |fails: ArrError| {
        let r = rig();
        searched(&r, &[], &[]).await;
        r.lidarr.0.lock().unwrap().search_fails = Some(fails);
        for _ in 0..17 {
            later(&r, 3_600_000);
            r.music.lidarr_run().await.unwrap();
        }
        r.lidarr.0.lock().unwrap().again
    };
    // Lidarr may have begun: the next one is twelve hours later, as after an answer.
    assert_eq!(hours(ArrError::Network("timed out".into())).await, 1);
    assert_eq!(hours(ArrError::Http(504, String::new())).await, 1);
    assert_eq!(hours(ArrError::Parse).await, 1);
    // It said no, so nothing was searched.
    assert!(hours(ArrError::Unauthorized).await > 1);
}

#[tokio::test]
async fn an_album_that_is_not_out_is_not_searched_for_again() {
    let r = rig();
    searched(&r, &[], &[]).await;
    r.lidarr.0.lock().unwrap().unreleased = true;
    for _ in 0..40 {
        later(&r, 3_600_000);
        r.music.lidarr_run().await.unwrap();
    }
    assert_eq!(r.lidarr.0.lock().unwrap().again, 0);
}

#[tokio::test]
async fn client_searches_again_only_for_the_album_it_means() {
    let t = MockTransport::new()
        .route("/album/7", 200, &album_now(ALBUM))
        .route_method(Method::Post, "/command", 201, r#"{"id":91}"#);
    let c = LidarrClient::new(t, base(), KEY);
    assert_eq!(c.search_album(7, ALBUM).await, Ok(Some(91)));
    assert_eq!(
        body_of(c.transport().requests().last().unwrap()),
        json!({"name": "AlbumSearch", "albumIds": [7]})
    );
    assert_eq!(c.search_album(7, OTHER).await, Err(ArrError::NotFound));
    assert_eq!(c.transport().requests().len(), 3);
}

/// An album nobody had for so long that the request gave up.
async fn given_up(r: &Rig) -> Id {
    let id = searched(r, &[], &[]).await;
    later(r, 8 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(r, id), RequestState::Failed);
    id
}

#[tokio::test]
async fn an_album_that_comes_after_we_gave_up_is_here() {
    let r = rig();
    let id = given_up(&r).await;
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    put_in_library(&r, ARTIST, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Available, None));
}

#[tokio::test]
async fn an_album_that_loads_after_we_gave_up_is_on_its_way_again() {
    let r = rig();
    let id = given_up(&r).await;
    r.lidarr.0.lock().unwrap().queue = Some(queue_of(&[7]));
    later(&r, 11 * 60_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
    // It gets its full time once more.
    r.lidarr.0.lock().unwrap().queue = Some(Vec::new());
    later(&r, 3 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing);
}

#[tokio::test]
async fn nobody_gives_up_on_an_album_that_is_not_out_or_without_an_answer() {
    let r = rig();
    let id = searched(&r, &[], &[]).await;
    r.lidarr.0.lock().unwrap().unreleased = true;
    for _ in 0..3 {
        later(&r, 5 * DAY);
        r.music.lidarr_run().await.unwrap();
    }
    assert_eq!(said(&r, id), (RequestState::Processing, None));
    // Out by now, but Lidarr does not show its queue.
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.unreleased = false;
        c.queue = None;
    }
    later(&r, 9 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
}

#[tokio::test]
async fn an_artist_of_whom_nothing_comes_gives_up_too() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().queue = Some(queue_of(&[31]));
    let id = request(&r, MusicRequestKind::Artist, ARTIST);
    r.music.lidarr_run().await.unwrap();
    later(&r, 8 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Processing, "one album loads");
    r.lidarr.0.lock().unwrap().queue = Some(Vec::new());
    later(&r, 8 * DAY);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
}

#[tokio::test]
async fn client_reads_the_queue_and_whether_an_album_is_worth_waiting_for() {
    let album = |date: &str, files: u32| {
        json!({"id": 7, "releaseDate": date, "statistics": {"trackFileCount": files}}).to_string()
    };
    let t = MockTransport::new()
        .route(
            "/queue",
            200,
            &json!({"records": [{"id": 1, "artistId": 8, "albumId": 7}, {"id": 2}]}).to_string(),
        )
        .route("/album/1", 200, &album("2026-12-31T00:00:00Z", 0))
        .route("/album/2", 200, &album("2026-12-30T00:00:00Z", 0))
        .route("/album/3", 200, &album("2020-01-01T00:00:00Z", 1));
    let c = LidarrClient::new(t, base(), KEY);
    let rows = c.queued().await.unwrap();
    assert_eq!((rows[0].artist, rows[0].album), (8, 7));
    assert_eq!((rows[1].artist, rows[1].album), (0, 0));
    assert!(c.not_stuck(1, "2026-12-30").await.unwrap(), "out tomorrow");
    assert!(!c.not_stuck(2, "2026-12-30").await.unwrap(), "out today");
    assert!(c.not_stuck(3, "2026-12-30").await.unwrap(), "it has a file");
}

// ---- a whole artist, and what is not here ----

fn artist_now(mbid: &str) -> String {
    json!({"id": 8, "artistName": "Radiohead", "foreignArtistId": mbid}).to_string()
}

fn of_artist(id: i64, artist: i64, album: i64, download: &str, state: &str) -> Value {
    json!({"id": id, "artistId": artist, "albumId": album, "downloadId": download,
        "status": "downloading", "trackedDownloadState": state})
}

#[tokio::test]
async fn client_switches_on_every_album_of_an_artist_lidarr_has_for_one_album() {
    let t = MockTransport::new()
        .route(
            "/artist/lookup",
            200,
            &json!([{"id": 8, "artistName": "Radiohead", "foreignArtistId": ARTIST, "monitored": true}])
                .to_string(),
        )
        .route_method(
            Method::Get,
            "/album",
            200,
            r#"[{"id":1,"monitored":true},{"id":2,"monitored":false},{"id":3,"monitored":false}]"#,
        )
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE)
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(Method::Post, "/command", 201, r#"{"id":9}"#);
    let c = LidarrClient::new(t, base(), KEY);
    let mut add = AddArtist {
        mbid: ARTIST.into(),
        quality_profile_id: 1,
        metadata_profile_id: 1,
        root_folder: "/music".into(),
        monitor: "all".into(),
        monitor_new_items: "all".into(),
        begun: false,
    };
    let sent = c.add_artist(&add, no_note()).await.unwrap();
    assert_eq!((sent.id, sent.albums), (8, Some(vec![2, 3])));
    let seen = c.transport().requests();
    let put = seen.iter().find(|r| r.method == Method::Put).unwrap();
    assert_eq!(body_of(put), json!({"albumIds": [2, 3], "monitored": true}));
    assert_eq!(body_of(seen.last().unwrap())["name"], "ArtistSearch");
    // The admin wants only what comes out from now on: nothing is switched on.
    add.monitor = "future".into();
    let n = seen.len();
    assert_eq!(
        c.add_artist(&add, no_note()).await.unwrap().albums,
        Some(vec![])
    );
    assert!(
        c.transport().requests()[n..]
            .iter()
            .all(|r| r.method != Method::Put)
    );
}

#[tokio::test]
async fn client_ends_a_whole_artist_but_not_what_others_wait_for() {
    let queue = json!({"records": [
        of_artist(1, 8, 21, "MINE", "downloading"),
        of_artist(2, 8, 22, "KEPT", "downloading"),
        of_artist(3, 8, 23, "BOTH", "downloading"),
        of_artist(4, 8, 22, "BOTH", "downloading"),
        of_artist(5, 9, 31, "OTHER", "downloading"),
        of_artist(6, 8, 23, "DONE", "importPending"),
    ]})
    .to_string();
    let t = MockTransport::new()
        .route_method(Method::Get, "/artist/8", 200, &artist_now(ARTIST))
        .route_method(Method::Put, "/artist/editor", 202, "[]")
        .route_method(
            Method::Get,
            "/album",
            200,
            r#"[{"id":21,"monitored":true},{"id":22,"monitored":true},{"id":23,"monitored":true},{"id":24,"monitored":false}]"#,
        )
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(Method::Get, "/queue", 200, &queue)
        .route_method(Method::Delete, "/queue/1", 200, "{}")
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE);
    let c = LidarrClient::new(t, base(), KEY);
    let stop = ArtistStop {
        id: 8,
        mbid: ARTIST.into(),
        albums: None,
        keep: vec![22],
        artist_off: None,
    };
    assert!(
        !c.stop_artist(&stop).await.unwrap(),
        "it is looked at once more"
    );
    let seen = c.transport().requests();
    let puts: Vec<Value> = seen
        .iter()
        .filter(|r| r.method == Method::Put)
        .map(body_of)
        .collect();
    assert_eq!(
        puts,
        [
            json!({"artistIds": [8], "monitored": true, "monitorNewItems": "none"}),
            json!({"albumIds": [21, 23], "monitored": false}),
        ]
    );
    let gone: Vec<&str> = seen
        .iter()
        .filter(|r| r.method == Method::Delete)
        .map(|r| r.url.path())
        .collect();
    assert_eq!(gone.len(), 1);
    assert!(gone[0].ends_with("/queue/1"), "{gone:?}");
}

#[tokio::test]
async fn client_leaves_an_artist_alone_whose_number_belongs_to_another_one_now() {
    let t = MockTransport::new().route_method(Method::Get, "/artist/8", 200, &artist_now(OTHER));
    let c = LidarrClient::new(t, base(), KEY);
    let stop = ArtistStop {
        id: 8,
        mbid: ARTIST.into(),
        albums: None,
        keep: vec![],
        artist_off: None,
    };
    assert!(c.stop_artist(&stop).await.unwrap());
    assert_eq!(c.transport().requests().len(), 1);
}

#[tokio::test]
async fn withdrawing_a_whole_artist_ends_it_in_lidarr_until_it_is_quiet_there() {
    let r = rig();
    connect(&r);
    let artist = request(&r, MusicRequestKind::Artist, ARTIST);
    request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    r.lidarr.0.lock().unwrap().artist_busy = true;
    take_back(&r, &r.admin, artist).await;
    let got = r.lidarr.0.lock().unwrap().artist_stops.clone();
    assert_eq!(got.len(), 1, "at once");
    assert_eq!(
        (got[0].id, got[0].mbid.as_str(), &got[0].albums),
        (8, ARTIST, &None)
    );
    assert_eq!(got[0].keep, [7], "somebody still waits for this album");
    // It is told again until Lidarr is done with the artist and no late download came.
    later(&r, 60_000);
    r.music.lidarr_run().await.unwrap();
    r.lidarr.0.lock().unwrap().artist_busy = false;
    r.music.lidarr_run().await.unwrap();
    later(&r, 3 * 60_000);
    r.music.lidarr_run().await.unwrap();
    let n = r.lidarr.0.lock().unwrap().artist_stops.len();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        r.lidarr.0.lock().unwrap().artist_stops.len(),
        n,
        "then it is over"
    );
}

#[tokio::test]
async fn an_artist_that_is_partly_here_can_still_be_ended() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().artist_albums = Some(vec![2, 3]);
    let id = request(&r, MusicRequestKind::Artist, ARTIST);
    r.music.lidarr_run().await.unwrap();
    put_in_library(&r, ARTIST, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::PartiallyAvailable);
    r.music.lidarr_run().await.unwrap();
    take_back(&r, &r.admin, id).await;
    let c = r.lidarr.0.lock().unwrap();
    assert_eq!(c.artist_stops.len(), 1);
    assert_eq!(c.artist_stops[0].albums, Some(vec![2, 3]));
}

#[tokio::test]
async fn taking_an_artist_back_does_not_wait_for_lidarr() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().artist_albums = Some(vec![2, 3]);
    let id = request(&r, MusicRequestKind::Artist, ARTIST);
    r.music.lidarr_run().await.unwrap();
    let hold = Arc::new(tokio::sync::Notify::new());
    r.lidarr.0.lock().unwrap().hold = Some(Arc::clone(&hold));
    let left = || {
        let v = SettingRepo::get(&r.store, "music_requests.lidarr.state")
            .unwrap()
            .unwrap();
        v["stops"].as_object().unwrap().len()
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        r.music.delete_and_stop(&r.admin, id),
    )
    .await
    .expect("answered while Lidarr still works on it")
    .unwrap();
    assert!(r.music.get(&r.admin, id).is_err(), "gone at once");
    settle().await;
    // Lidarr was told, and until it is done the order stands where a restart finds it.
    assert_eq!(r.lidarr.0.lock().unwrap().artist_stops.len(), 1);
    assert_eq!(left(), 1);
    // It fails behind the answer: the next round tells Lidarr again, until it is over.
    r.lidarr.0.lock().unwrap().hold = None;
    r.music.lidarr_run().await.unwrap();
    later(&r, 3 * 60_000);
    r.music.lidarr_run().await.unwrap();
    assert!(r.lidarr.0.lock().unwrap().artist_stops.len() > 1);
    assert_eq!(left(), 0);
    hold.notify_waiters();
    settle().await;
    assert_eq!(left(), 0, "a late answer brings nothing back");
}

#[tokio::test]
async fn client_says_which_albums_it_opens_before_the_search_can_fail() {
    let t = MockTransport::new()
        .route(
            "/artist/lookup",
            200,
            &json!([{"id": 8, "artistName": "Radiohead", "foreignArtistId": ARTIST, "monitored": true}])
                .to_string(),
        )
        .route_method(Method::Get, "/album", 200, r#"[{"id":1,"monitored":true},{"id":2,"monitored":false}]"#)
        .route_method(Method::Get, "/command", 200, COMMANDS_DONE)
        .route_method(Method::Put, "/album/monitor", 202, "[]")
        .route_method(Method::Post, "/command", 503, "{}");
    let c = LidarrClient::new(t, base(), KEY);
    let add = AddArtist {
        mbid: ARTIST.into(),
        quality_profile_id: 1,
        metadata_profile_id: 1,
        root_folder: "/music".into(),
        monitor: "all".into(),
        monitor_new_items: "all".into(),
        begun: false,
    };
    let heard = Arc::new(Mutex::new(Vec::new()));
    let note = |ok: bool| -> Opens {
        let h = Arc::clone(&heard);
        Arc::new(move |o| {
            h.lock().unwrap().push((o.artist, o.albums.clone()));
            ok
        })
    };
    // Not written down: nothing is switched on.
    assert!(c.add_artist(&add, note(false)).await.is_err());
    assert!(changes(&c).is_empty());
    assert!(c.add_artist(&add, note(true)).await.is_err());
    assert_eq!(*heard.lock().unwrap(), [(8, vec![2]), (8, vec![2])]);
}

#[tokio::test]
async fn albums_switched_on_before_a_failed_search_are_switched_off_again() {
    for again in [false, true] {
        let r = rig();
        connect(&r);
        {
            let mut c = r.lidarr.0.lock().unwrap();
            c.artist_albums = Some(vec![2, 3]);
            c.add_error = Some(ArrError::Http(503, "the search did not start".into()));
        }
        let id = request(&r, MusicRequestKind::Artist, ARTIST);
        r.music.lidarr_run().await.unwrap();
        assert_eq!(state(&r, id), RequestState::Approved);
        if again {
            // The next try finds them on already.
            {
                let mut c = r.lidarr.0.lock().unwrap();
                c.artist_albums = Some(vec![]);
                c.add_error = None;
            }
            later(&r, 60 * 60_000);
            r.music.lidarr_run().await.unwrap();
            assert_eq!(state(&r, id), RequestState::Processing);
        }
        take_back(&r, &r.admin, id).await;
        let c = r.lidarr.0.lock().unwrap();
        assert_eq!(c.artist_stops.len(), 1, "again: {again}");
        assert_eq!(c.artist_stops[0].albums, Some(vec![2, 3]));
    }
}

#[tokio::test]
async fn client_reads_artists_and_albums_from_the_search_of_lidarr() {
    let album: Value = serde_json::from_str::<Value>(&lookup_album(0)).unwrap()[0].clone();
    let t = MockTransport::new().route(
        "/search",
        200,
        &json!([
            {"id": 1, "foreignId": ARTIST, "artist":
                {"artistName": "Radiohead", "foreignArtistId": ARTIST, "disambiguation": ""}},
            {"id": 2, "foreignId": ALBUM, "album": album},
            {"id": 3, "foreignId": "x", "artist": {"artistName": "No id", "foreignArtistId": "x"}},
        ])
        .to_string(),
    );
    let c = LidarrClient::new(t, base(), KEY);
    let r = c.search("radio head").await.unwrap();
    assert_eq!((r.artists.len(), r.albums.len()), (1, 1));
    assert_eq!(r.artists[0].name, "Radiohead");
    let a = &r.albums[0];
    assert_eq!((a.mbid.as_str(), a.year), (ALBUM, Some(1997)));
    assert_eq!(a.release_date.as_deref(), Some("1997-06-16"));
    assert_eq!(a.artist_mbid.as_deref(), Some(ARTIST));
    assert_eq!(a.primary_type.as_deref(), Some("Album"));
}

fn found() -> MusicSearchResult {
    MusicSearchResult {
        artists: vec![MusicArtistHit {
            mbid: ARTIST.into(),
            name: "Ariana Grande".into(),
            disambiguation: None,
            country: None,
        }],
        albums: vec![MusicAlbumHit {
            mbid: ALBUM.into(),
            title: "Sweetener".into(),
            artist: Some("Ariana Grande".into()),
            artist_mbid: Some(ARTIST.into()),
            primary_type: Some("Album".into()),
            secondary_types: vec![],
            year: Some(2018),
            release_date: None,
            cover_url: String::new(),
        }],
    }
}

/// MusicBrainz: `true` answers, `false` is overloaded.
struct Brainz(bool, Mutex<u32>);
impl Brainz {
    fn say<T>(&self, v: T) -> engine_domain::Result<T> {
        *self.1.lock().unwrap() += 1;
        if self.0 {
            Ok(v)
        } else {
            Err(EngineError::External {
                provider: "musicbrainz".into(),
            })
        }
    }
}
impl MusicCatalog for Brainz {
    fn search(&self, _: &str) -> CatalogFut<'_> {
        let r = self.say(found());
        Box::pin(async move { r })
    }
    fn album_detail(&self, _: &str) -> CatalogAnswer<'_, Option<MusicAlbumDetail>> {
        let r = self.say(None);
        Box::pin(async move { r })
    }
    fn artist_detail(&self, _: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        let f = found();
        let r = self.say(Some(MusicArtistDetail {
            artist: f.artists[0].clone(),
            albums: vec![],
        }));
        Box::pin(async move { r })
    }
}

#[tokio::test]
async fn the_search_asks_lidarr_and_holds_while_music_brainz_is_overloaded() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().found = Some(found());
    let down = Brainz(false, Mutex::default());
    for word in ["ariana", " Ariana "] {
        let got = r.music.search_outside(Some(&down), word).await.unwrap();
        assert_eq!(got.artists[0].name, "Ariana Grande");
    }
    assert_eq!(r.lidarr.0.lock().unwrap().searched, ["ariana"], "kept");
    assert_eq!(*down.1.lock().unwrap(), 0, "MusicBrainz is left alone");
    // The pages too, and the artist's says that these are not all albums.
    let page = r.music.artist_outside(Some(&down), ARTIST).await.unwrap();
    let now = page.unwrap();
    assert_eq!((now.detail.albums.len(), now.partial), (1, true));
    let album = r.music.album_outside(Some(&down), ALBUM).await.unwrap();
    assert_eq!(album.unwrap().album.title, "Sweetener");
}

#[tokio::test(start_paused = true)]
async fn a_lidarr_that_hangs_costs_a_search_a_moment_and_the_next_ones_nothing() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.found = Some(found());
        c.search_takes = Duration::from_secs(3600);
        c.away = true;
    }
    let up = Brainz(true, Mutex::default());
    let search = async |word: &str| {
        let from = tokio::time::Instant::now();
        let got = r.music.search_outside(Some(&up), word).await.unwrap();
        assert_eq!(got.albums.len(), 1);
        from.elapsed()
    };
    let took = search("ariana").await;
    assert!(took < Duration::from_secs(2), "{took:?}");
    // Seen to be gone, Lidarr gets its pause: the next word does not wait for it at all.
    tokio::time::sleep(Duration::from_secs(12)).await;
    assert_eq!(search("grande").await, Duration::ZERO);
    assert_eq!(r.lidarr.0.lock().unwrap().searched, ["ariana"]);
    later(&r, 31_000);
    search("sweetener").await;
    assert_eq!(
        r.lidarr.0.lock().unwrap().searched,
        ["ariana", "sweetener"],
        "asked again after the pause"
    );
}

#[tokio::test(start_paused = true)]
async fn a_catalogue_that_hangs_does_not_stop_a_lidarr_that_answers() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.found = Some(found());
        c.search_takes = Duration::from_secs(3600);
    }
    let up = Brainz(true, Mutex::default());
    r.music.search_outside(Some(&up), "ariana").await.unwrap();
    tokio::time::sleep(Duration::from_secs(12)).await;
    request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(r.lidarr.0.lock().unwrap().added_albums.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_slow_lidarr_still_answers_when_music_brainz_does_not_and_is_remembered() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.found = Some(found());
        c.search_takes = Duration::from_secs(4);
    }
    let down = Brainz(false, Mutex::default());
    let up = Brainz(true, Mutex::default());
    let got = r.music.search_outside(Some(&down), "ariana").await.unwrap();
    assert_eq!(got.albums.len(), 1);
    // MusicBrainz is faster here; what Lidarr says later is kept all the same.
    let from = tokio::time::Instant::now();
    r.music.search_outside(Some(&up), "grande").await.unwrap();
    assert!(from.elapsed() < Duration::from_secs(2));
    tokio::time::sleep(Duration::from_secs(5)).await;
    let from = tokio::time::Instant::now();
    r.music.search_outside(Some(&down), "grande").await.unwrap();
    assert_eq!(from.elapsed(), Duration::ZERO);
    assert_eq!(r.lidarr.0.lock().unwrap().searched, ["ariana", "grande"]);
}

#[tokio::test]
async fn music_brainz_stands_in_when_lidarr_does_not_answer_or_is_not_there() {
    let r = rig();
    let up = Brainz(true, Mutex::default());
    let got = r.music.search_outside(Some(&up), "ariana").await.unwrap();
    assert_eq!(got.albums.len(), 1, "no Lidarr at all");
    connect(&r);
    r.music.search_outside(Some(&up), "ariana").await.unwrap();
    assert_eq!(*up.1.lock().unwrap(), 2);
    let now = r
        .music
        .artist_outside(Some(&up), ARTIST)
        .await
        .unwrap()
        .unwrap();
    assert!(!now.partial, "MusicBrainz knows all albums");
    let down = Brainz(false, Mutex::default());
    assert!(r.music.search_outside(Some(&down), "ariana").await.is_err());
    assert!(r.music.search_outside(Some(&up), "a").await.is_err());
}

#[tokio::test]
async fn a_lidarr_that_finds_nothing_does_not_speak_for_a_music_brainz_that_failed() {
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().found = Some(Default::default());
    let down = Brainz(false, Mutex::default());
    assert!(r.music.search_outside(Some(&down), "ariana").await.is_err());
}

/// A MusicBrainz that takes the call and never answers.
struct Hangs;
impl MusicCatalog for Hangs {
    fn search(&self, _: &str) -> CatalogFut<'_> {
        Box::pin(std::future::pending())
    }
    fn artist_detail(&self, _: &str) -> CatalogAnswer<'_, Option<MusicArtistDetail>> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test(start_paused = true)]
async fn an_artist_does_not_wait_for_a_musicbrainz_that_hangs() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().found = Some(found());
    let from = tokio::time::Instant::now();
    let now = r
        .music
        .artist_outside(Some(&Hangs), ARTIST)
        .await
        .unwrap()
        .unwrap();
    assert!(
        from.elapsed() <= Duration::from_secs(2),
        "{:?}",
        from.elapsed()
    );
    assert_eq!((now.detail.albums.len(), now.partial), (1, true));
}

/// Opened by its address while every source is slow: what is known stands there at once.
#[tokio::test(start_paused = true)]
async fn an_artist_somebody_asked_for_opens_at_once_with_the_name() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    r.lidarr.0.lock().unwrap().search_takes = Duration::from_secs(5);
    let ann = user(&r, 5);
    let n = NewMusicRequest {
        kind: MusicRequestKind::Artist,
        mbid: ARTIST.into(),
        title: "Radiohead".into(),
        artist: None,
    };
    r.music.create(&ann, n).unwrap();
    let from = tokio::time::Instant::now();
    let now = r.music.artist_outside(Some(&Hangs), ARTIST).await;
    let now = now.unwrap().unwrap();
    let took = from.elapsed();
    assert!(took <= Duration::from_millis(300), "{took:?}");
    assert_eq!(now.detail.artist.name, "Radiohead");
    assert!(now.partial && now.again.is_some());
}

#[tokio::test(start_paused = true)]
async fn what_lidarr_keeps_of_an_artist_stands_first_and_its_catalogue_adds_the_rest() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    let f = found();
    let mut own = f.albums[0].clone();
    own.mbid = SECOND.into();
    own.title = "Own".into();
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.kept = Some(MusicArtistDetail {
            artist: f.artists[0].clone(),
            albums: vec![own],
        });
        c.found = Some(f);
        c.search_takes = Duration::from_secs(5);
    }
    let from = tokio::time::Instant::now();
    let now = r
        .music
        .artist_outside(Some(&Hangs), ARTIST)
        .await
        .unwrap()
        .unwrap();
    assert!(
        from.elapsed() <= Duration::from_secs(2),
        "{:?}",
        from.elapsed()
    );
    assert_eq!((now.detail.albums.len(), now.partial), (1, true));
    assert_eq!(
        now.again,
        Some(Duration::from_secs(2)),
        "the rest is on its way"
    );
    // The slow answer was kept: the next look has both.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let now = r
        .music
        .artist_outside(Some(&Hangs), ARTIST)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((now.detail.albums.len(), now.partial), (2, true));
    // Nobody knows anything: one patience, not one after the other.
    let r = rig();
    let from = tokio::time::Instant::now();
    assert!(r.music.artist_outside(Some(&Hangs), ARTIST).await.is_err());
    assert!(
        from.elapsed() <= Duration::from_secs(9),
        "{:?}",
        from.elapsed()
    );
}

/// A MusicBrainz that remembers what it found.
struct Remembers;
impl MusicCatalog for Remembers {
    fn search(&self, _: &str) -> CatalogFut<'_> {
        Box::pin(async { Ok(found()) })
    }
    fn search_kept(&self, _: &str) -> Option<SearchSoFar> {
        Some(SearchSoFar {
            found: found(),
            whole: true,
            reading: false,
        })
    }
}

#[tokio::test(start_paused = true)]
async fn a_search_asks_both_side_by_side_and_shows_the_first_one_until_the_other_is_there() {
    use std::time::Duration;
    let r = rig();
    connect(&r);
    let mut theirs = found();
    theirs.albums[0].mbid = SECOND.into();
    theirs.albums[0].title = "Sweetener World Tour".into();
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.found = Some(theirs);
        c.search_takes = Duration::from_secs(4);
    }
    let up = Remembers;
    let from = tokio::time::Instant::now();
    let now = r.music.search_now(Some(&up), "sweetener").await.unwrap();
    assert!(
        from.elapsed() < Duration::from_millis(300),
        "{:?}",
        from.elapsed()
    );
    assert_eq!((now.found.albums.len(), now.partial), (1, true));
    assert_eq!(now.again, Some(Duration::from_secs(2)));
    tokio::time::sleep(Duration::from_secs(4)).await;
    let now = r.music.search_now(Some(&up), "sweetener").await.unwrap();
    let titles: Vec<_> = now.found.albums.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Sweetener", "Sweetener World Tour"],
        "closest first"
    );
    assert_eq!(now.found.artists.len(), 1, "both know her");
    assert_eq!((now.partial, now.again), (false, None));
}

// ---- a Lidarr that does by itself what the real one does ----

/// (id, MusicBrainz id, watched)
type Rows = Vec<(i64, String, bool)>;

/// What Lidarr 3.1.6 did in the lab (`scripts/lab/lidarr-only.py`): `monitor: none` switches a new artist off
/// at once; the refresh and then the folder scan follow, and only that scan applies the `addOptions` to the albums.
#[derive(Default)]
struct House {
    /// id 3; `None`: Lidarr does not know the artist.
    artist: Option<Value>,
    /// (id, MusicBrainz id, watched)
    albums: Rows,
    /// `addOptions` of the artist, until the folder scan is over.
    orders: Option<Value>,
    /// Looks at `/command` since the artist came.
    looks: u32,
    /// Its own refresh does not end.
    stuck: bool,
    /// Somebody refreshes all artists, for hours.
    foreign: bool,
    /// What that refresh read when it began; it writes that back in the end.
    read: Option<(Option<Value>, Rows)>,
    asked: Vec<(Method, String, Value)>,
    /// What becomes of the next add: done but the answer gets lost, or refused.
    adds: Option<Adds>,
}

#[derive(Clone, Copy, PartialEq)]
enum Adds {
    Lost,
    Refused,
}

#[derive(Clone, Default)]
struct Real(Arc<Mutex<House>>);

const SECOND: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8001";
const THIRD: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8002";

impl House {
    fn all() -> Rows {
        vec![
            (77, ALBUM.into(), false),
            (78, SECOND.into(), false),
            (79, THIRD.into(), false),
        ]
    }

    fn album(&self, a: &(i64, String, bool)) -> Value {
        json!({"id": a.0, "title": "T", "foreignAlbumId": a.1, "artistId": 3, "monitored": a.2, "artist": self.artist})
    }

    fn comes_in(&mut self, artist: &Value) {
        let mut a = artist.clone();
        let orders = a["addOptions"].take();
        a["id"] = json!(3);
        a["monitored"] = json!(orders["monitor"] != "none");
        self.artist = Some(a);
        self.albums = Self::all();
        self.orders = Some(orders);
        self.looks = 0;
    }

    fn scan_is_over(&mut self) {
        let Some(o) = self.orders.take() else { return };
        let named = o["albumsToMonitor"].as_array().filter(|l| !l.is_empty());
        for a in &mut self.albums {
            a.2 = named.map_or(o["monitor"] == "all", |l| l.contains(&json!(a.1)));
        }
    }

    fn foreign_begins(&mut self) {
        self.foreign = true;
        self.read = Some((self.artist.clone(), self.albums.clone()));
    }

    fn foreign_ends(&mut self) {
        self.foreign = false;
        (self.artist, self.albums) = self.read.take().unwrap();
    }

    fn commands(&mut self) -> Value {
        self.looks += 1;
        let step = if self.stuck { 1 } else { self.looks };
        let row = |name: &str, on: bool, artists: Value| {
            let status = if on { "started" } else { "completed" };
            json!({"name": name, "status": status, "body": {"artistIds": artists}})
        };
        let mut l = vec![row(
            "RefreshArtist",
            self.orders.is_some() && step < 3,
            json!([3]),
        )];
        if step >= 3 {
            l.push(row(
                "RescanFolders",
                step < 5 && self.orders.is_some(),
                json!([3]),
            ));
        }
        if step >= 5 {
            self.scan_is_over();
        }
        if self.foreign {
            l.push(row("RefreshArtist", true, json!([])));
        }
        json!(l)
    }

    fn answer(&mut self, m: Method, path: &str, query: &str, b: &Value) -> (u16, Value) {
        let last = path.rsplit('/').next().unwrap().to_owned();
        let on = |b: &Value, k: &str| b[k].as_array().cloned().unwrap_or_default();
        match (m, path) {
            (_, "/system/status") => (200, json!({"appName": "Lidarr", "version": "3.1.6"})),
            (_, "/command") if m == Method::Get => (200, self.commands()),
            (_, "/command") => (201, json!({"id": 90})),
            (_, "/queue" | "/history") => (200, json!({"records": []})),
            (_, "/track") => (200, json!([{"id": 1}])),
            (_, "/artist/lookup") => {
                let new = json!({"artistName": "Radiohead", "foreignArtistId": ARTIST});
                (200, json!([self.artist.clone().unwrap_or(new)]))
            }
            (_, "/album/lookup") => {
                let hit = self.albums.iter().find(|a| query.contains(&a.1));
                let mut v = serde_json::from_str::<Value>(&lookup_album(0)).unwrap();
                match hit {
                    Some(a) => v[0] = self.album(a),
                    None => {
                        let all = Self::all();
                        let a = all.iter().find(|a| query.contains(&a.1)).unwrap();
                        v[0]["foreignAlbumId"] = json!(a.1);
                    }
                }
                (200, v)
            }
            (_, "/album") if m == Method::Post => {
                self.comes_in(&b["artist"]);
                let mine = b["foreignAlbumId"].as_str().unwrap();
                let a = self.albums.iter_mut().find(|a| a.1 == mine).unwrap();
                a.2 = true;
                let a = a.clone();
                (201, self.album(&a))
            }
            (_, "/album") => (200, self.albums.iter().map(|a| self.album(a)).collect()),
            (_, "/album/monitor") => {
                for a in &mut self.albums {
                    if on(b, "albumIds").contains(&json!(a.0)) {
                        a.2 = b["monitored"] == true;
                    }
                }
                (202, json!([]))
            }
            (_, "/artist/editor") => {
                let a = self.artist.as_mut().unwrap();
                for k in ["monitored", "monitorNewItems"] {
                    if !b[k].is_null() {
                        a[k] = b[k].clone();
                    }
                }
                (202, json!([]))
            }
            (_, "/artist") if m == Method::Post => {
                self.comes_in(b);
                (201, json!({"id": 3}))
            }
            (_, "/artist") => (200, json!([self.artist])),
            (_, p) if p.starts_with("/artist/") => (200, json!(self.artist)),
            (_, p) if p.starts_with("/album/") => {
                match self.albums.iter().find(|a| a.0.to_string() == last) {
                    Some(a) => (200, self.album(a)),
                    None => (404, json!({})),
                }
            }
            (_, p) if p.starts_with("/command/") => (404, json!({})),
            _ => panic!("{m:?} {path}"),
        }
    }
}

impl swiftly_net::HttpTransport for Real {
    async fn send(
        &self,
        r: swiftly_net::HttpRequest,
    ) -> Result<swiftly_net::HttpResponse, swiftly_net::ErrorKind> {
        let b = r
            .body
            .as_deref()
            .map_or(Value::Null, |b| serde_json::from_slice(b).unwrap());
        let path = r.url.path().rsplit("/api/v1").next().unwrap().to_owned();
        let mut h = self.0.lock().unwrap();
        h.asked.push((r.method, path.clone(), b.clone()));
        let add = r.method == Method::Post && (path == "/album" || path == "/artist");
        let adds = h.adds.take_if(|_| add);
        if adds == Some(Adds::Refused) {
            let why = r#"[{"errorMessage": "Root folder path is invalid"}]"#;
            return Ok(swiftly_net::HttpResponse::new(400, why));
        }
        let (code, v) = h.answer(r.method, &path, r.url.query().unwrap_or(""), &b);
        if adds == Some(Adds::Lost) {
            let why = swiftly_net::TransportReason::Other("connection reset".into());
            return Err(swiftly_net::ErrorKind::Transport(why));
        }
        let mut out = swiftly_net::HttpResponse::new(code, v.to_string());
        out.url = Some(r.url.clone());
        Ok(out)
    }
}

impl Real {
    fn client(&self) -> LidarrClient<Real> {
        LidarrClient::new(self.clone(), base(), KEY)
    }

    /// A Lidarr whose owner has the artist, with these albums watched.
    fn owned(on: bool, new_items: &str, watched: &[i64]) -> Self {
        let r = Real::default();
        {
            let mut h = r.0.lock().unwrap();
            h.artist = Some(
                json!({"id": 3, "artistName": "Radiohead", "foreignArtistId": ARTIST,
                "monitored": on, "monitorNewItems": new_items}),
            );
            h.albums = House::all();
            for a in &mut h.albums {
                a.2 = watched.contains(&a.0);
            }
        }
        r
    }

    /// (artist on, new albums, watched albums) once all of Lidarr's own work is over.
    fn stands(&self) -> (bool, String, Vec<i64>) {
        let mut h = self.0.lock().unwrap();
        h.scan_is_over();
        let a = h.artist.clone().unwrap();
        let on = h.albums.iter().filter(|a| a.2).map(|a| a.0).collect();
        (
            a["monitored"] == true,
            a["monitorNewItems"].as_str().unwrap().into(),
            on,
        )
    }

    fn looks_at_commands(&self) -> usize {
        let h = self.0.lock().unwrap();
        h.asked
            .iter()
            .filter(|a| a.0 == Method::Get && a.1 == "/command")
            .count()
    }
}

fn stand(on: bool, new_items: &str, watched: &[i64]) -> (bool, String, Vec<i64>) {
    (on, new_items.into(), watched.to_vec())
}

#[tokio::test(start_paused = true)]
async fn a_new_artist_and_the_album_stay_on_after_the_folder_scan() {
    let lidarr = Real::default();
    lidarr.client().add_album(&album_add()).await.unwrap();
    assert!(
        lidarr.0.lock().unwrap().orders.is_none(),
        "searched only after the scan"
    );
    assert_eq!(lidarr.stands(), stand(true, "none", &[77]));
}

#[tokio::test(start_paused = true)]
async fn somebody_elses_refresh_of_everything_holds_up_nothing() {
    let known = Real::owned(true, "none", &[]);
    known.0.lock().unwrap().foreign = true;
    known.client().add_album(&album_add()).await.unwrap();
    assert_eq!(known.stands(), stand(true, "none", &[77]));
    assert_eq!(
        known.looks_at_commands(),
        0,
        "an album Lidarr has needs no waiting"
    );
    let new = Real::default();
    new.0.lock().unwrap().foreign = true;
    new.client().add_album(&album_add()).await.unwrap();
    assert_eq!(new.stands(), stand(true, "none", &[77]));
}

impl LidarrConnector for Real {
    fn connect(&self, _: &str, _: &str) -> Result<Box<dyn LidarrApi>, ArrError> {
        Ok(Box::new(self.client()))
    }
}

/// Requests against that Lidarr; the admin wants new albums of whole artists, as the settings suggest.
fn real_rig(l: &Real) -> Rig {
    let r = rig_on(Arc::new(l.clone()));
    let mut i = input();
    i.monitor_new_items = Some("all".into());
    r.music.lidarr_save(&r.admin, i).unwrap();
    r
}

async fn sent(r: &Rig, kind: MusicRequestKind, mbid: &str) -> Id {
    let id = request(r, kind, mbid);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(r, id), RequestState::Processing);
    id
}

#[tokio::test(start_paused = true)]
async fn taking_back_switches_off_only_what_we_switched_on() {
    // The artist came with the request.
    let l = Real::default();
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    assert_eq!(l.stands(), stand(true, "none", &[77]));
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(false, "none", &[]));

    // The owner has the artist, switched off, with a choice of their own for new albums.
    let l = Real::owned(false, "all", &[]);
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    assert_eq!(l.stands(), stand(true, "none", &[77]));
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(false, "all", &[]));

    // By now the owner watches another album of an artist we brought: that goes on.
    let l = Real::default();
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    l.0.lock().unwrap().albums[1].2 = true;
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(true, "none", &[78]));

    // The artist and the album were on before anybody asked.
    let l = Real::owned(true, "all", &[77]);
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(true, "all", &[77]));
}

#[tokio::test(start_paused = true)]
async fn an_artist_goes_on_until_the_last_request_for_it_is_taken_back() {
    let l = Real::default();
    let r = real_rig(&l);
    let first = sent(&r, MusicRequestKind::Album, ALBUM).await;
    let second = sent(&r, MusicRequestKind::Album, SECOND).await;
    take_back(&r, &r.admin, first).await;
    assert_eq!(l.stands(), stand(true, "none", &[78]));
    take_back(&r, &r.admin, second).await;
    assert_eq!(l.stands(), stand(false, "none", &[]));

    // The whole artist on top of one album.
    let l = Real::default();
    let r = real_rig(&l);
    let album = sent(&r, MusicRequestKind::Album, ALBUM).await;
    let whole = sent(&r, MusicRequestKind::Artist, ARTIST).await;
    take_back(&r, &r.admin, album).await;
    assert_eq!(l.stands(), stand(true, "none", &[77, 78, 79]));
    take_back(&r, &r.admin, whole).await;
    assert_eq!(l.stands(), stand(false, "none", &[]));
}

/// As an older version left an album: the artist off, and nothing noted about it. `added`: since when Lidarr has the artist.
fn left_by_an_older_version(r: &Rig, l: &Real, id: Id, added: &str) {
    let key = "music_requests.lidarr.state";
    let mut v = SettingRepo::get(&r.store, key).unwrap().unwrap();
    let job = v["jobs"][id.to_string()].as_object_mut().unwrap();
    for k in ["of", "artist_on", "settled"] {
        assert!(job.remove(k).is_some(), "{k}");
    }
    SettingRepo::set(&r.store, key, v, NOW).unwrap();
    let mut h = l.0.lock().unwrap();
    let a = h.artist.as_mut().unwrap();
    a["monitored"] = json!(false);
    a["monitorNewItems"] = json!("all");
    if added.is_empty() {
        a.as_object_mut().unwrap().remove("added");
    } else {
        a["added"] = json!(added);
    }
}

/// The owner had the artist before anybody asked, and switched it off: only a request made now changes that, no update.
#[tokio::test(start_paused = true)]
async fn an_artist_the_owner_switched_off_stays_off_after_an_update() {
    for added in ["2025-11-30T12:00:00Z", ""] {
        let l = Real::owned(false, "all", &[]);
        let r = real_rig(&l);
        let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
        left_by_an_older_version(&r, &l, id, added);
        for _ in 0..3 {
            r.music.lidarr_run().await.unwrap();
            assert_eq!(l.stands(), stand(false, "all", &[77]), "{added}");
        }
        take_back(&r, &r.admin, id).await;
        assert_eq!(l.stands(), stand(false, "all", &[]), "{added}");
    }
}

/// Albums that are still marked as watched under a switched-off artist would start to load with it.
#[tokio::test(start_paused = true)]
async fn an_artist_with_watched_albums_nobody_asked_for_stays_off() {
    // A request made now.
    let l = Real::owned(false, "all", &[79]);
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    for _ in 0..3 {
        r.music.lidarr_run().await.unwrap();
        assert_eq!(l.stands(), stand(false, "all", &[77, 79]));
    }
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(false, "all", &[79]));

    // One from before the update, whose artist came with it; the owner marked another album since.
    let l = Real::default();
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    left_by_an_older_version(&r, &l, id, "2025-12-02T00:00:02Z");
    l.0.lock().unwrap().albums[2].2 = true;
    for _ in 0..3 {
        r.music.lidarr_run().await.unwrap();
        assert_eq!(l.stands(), stand(false, "all", &[77, 79]));
    }
}

#[tokio::test(start_paused = true)]
async fn albums_of_other_requests_do_not_keep_an_artist_off() {
    let l = Real::default();
    let r = real_rig(&l);
    let first = sent(&r, MusicRequestKind::Album, ALBUM).await;
    let second = sent(&r, MusicRequestKind::Album, SECOND).await;
    for id in [first, second] {
        left_by_an_older_version(&r, &l, id, "2025-12-02T00:00:02Z");
    }
    r.music.lidarr_run().await.unwrap();
    assert_eq!(l.stands(), stand(true, "none", &[77, 78]));
}

/// With "none" and its like an artist only comes in: nothing of it is switched on, now or later.
#[tokio::test(start_paused = true)]
async fn a_whole_artist_is_only_switched_on_when_the_setting_wants_its_albums() {
    let l = Real::owned(false, "all", &[]);
    let r = real_rig(&l);
    let mut i = input();
    i.monitor = Some("none".into());
    r.music.lidarr_save(&r.admin, i).unwrap();
    sent(&r, MusicRequestKind::Artist, ARTIST).await;
    for _ in 0..3 {
        r.music.lidarr_run().await.unwrap();
        assert_eq!(l.stands(), stand(false, "all", &[]));
    }
}

#[tokio::test(start_paused = true)]
async fn the_artist_of_an_open_request_from_before_is_switched_on_once() {
    let l = Real::default();
    let r = real_rig(&l);
    let id = sent(&r, MusicRequestKind::Album, ALBUM).await;
    // The artist came with the request, two seconds after somebody asked.
    left_by_an_older_version(&r, &l, id, "2025-12-02T00:00:02Z");
    let off = || l.0.lock().unwrap().artist.as_mut().unwrap()["monitored"] = json!(false);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(l.stands(), stand(true, "none", &[77]));
    r.music.lidarr_run().await.unwrap();
    // Whoever switches it off after that means it.
    off();
    r.music.lidarr_run().await.unwrap();
    assert_eq!(l.stands(), stand(false, "none", &[77]));
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(false, "all", &[]));
}

#[tokio::test(start_paused = true)]
async fn a_lidarr_that_is_only_busy_is_not_called_unreachable() {
    let l = Real::default();
    l.0.lock().unwrap().stuck = true;
    let r = real_rig(&l);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(
        said(&r, id),
        (RequestState::Approved, Some(BUSY_TEXT.into()))
    );
    // The next try finds the album there already, and still knows that we brought it.
    l.0.lock().unwrap().stuck = false;
    later(&r, 60_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(said(&r, id), (RequestState::Processing, None));
    assert_eq!(l.stands(), stand(true, "none", &[77]));
    take_back(&r, &r.admin, id).await;
    assert_eq!(l.stands(), stand(false, "none", &[]));
}

/// Somebody's refresh of everything takes hours, and in that time the owner switches the artist off.
#[tokio::test(start_paused = true)]
async fn an_artist_the_owner_switches_off_during_a_long_refresh_stays_off() {
    for l in [Real::default(), Real::owned(false, "all", &[])] {
        let r = real_rig(&l);
        l.0.lock().unwrap().foreign = true;
        sent(&r, MusicRequestKind::Album, ALBUM).await;
        // The second one finds the artist on.
        sent(&r, MusicRequestKind::Album, SECOND).await;
        assert_eq!(l.stands(), stand(true, "none", &[77, 78]));
        l.0.lock().unwrap().artist.as_mut().unwrap()["monitored"] = json!(false);
        l.0.lock().unwrap().foreign = false;
        for _ in 0..3 {
            r.music.lidarr_run().await.unwrap();
            assert_eq!(l.stands(), stand(false, "none", &[77, 78]));
        }
    }
}

/// Rounds until Lidarr is through with what came in, and has heard everything.
async fn rounds(r: &Rig) {
    for _ in 0..8 {
        later(r, 60_000);
        r.music.lidarr_run().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn what_came_in_by_an_add_whose_answer_got_lost_is_still_ours() {
    for (kind, mbid) in [
        (MusicRequestKind::Album, ALBUM),
        (MusicRequestKind::Artist, ARTIST),
    ] {
        // Taken back after the next try, or before it.
        for tried in [true, false] {
            let l = Real::default();
            l.0.lock().unwrap().adds = Some(Adds::Lost);
            let r = real_rig(&l);
            let id = request(&r, kind, mbid);
            r.music.lidarr_run().await.unwrap();
            assert_eq!(state(&r, id), RequestState::Approved);
            if tried {
                rounds(&r).await;
                assert_eq!(state(&r, id), RequestState::Processing);
                assert!(l.stands().0, "{kind:?}");
            }
            take_back(&r, &r.admin, id).await;
            rounds(&r).await;
            assert_eq!(l.stands(), stand(false, "none", &[]), "{kind:?} {tried}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn what_the_owner_adds_after_a_refusal_is_not_ours() {
    let l = Real::default();
    l.0.lock().unwrap().adds = Some(Adds::Refused);
    let r = real_rig(&l);
    let id = request(&r, MusicRequestKind::Album, ALBUM);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(state(&r, id), RequestState::Failed);
    {
        let owned = Real::owned(true, "all", &[77]);
        let owned = owned.0.lock().unwrap();
        let mut h = l.0.lock().unwrap();
        (h.artist, h.albums) = (owned.artist.clone(), owned.albums.clone());
    }
    r.music.retry(&r.admin, id).unwrap();
    rounds(&r).await;
    assert_eq!(state(&r, id), RequestState::Processing);
    take_back(&r, &r.admin, id).await;
    rounds(&r).await;
    assert_eq!(l.stands(), stand(true, "all", &[77]));
}

/// Seen in the lab: the refresh of all artists wrote its old copy over what was switched on meanwhile.
#[tokio::test(start_paused = true)]
async fn what_somebody_elses_refresh_undoes_is_done_once_more() {
    for kind in [MusicRequestKind::Album, MusicRequestKind::Artist] {
        // For one album an artist with other watched ones would stay off.
        let (mbid, had, ours): (_, &[i64], _) = match kind {
            MusicRequestKind::Album => (ALBUM, &[], stand(true, "none", &[77])),
            _ => (ARTIST, &[79], stand(true, "all", &[77, 78, 79])),
        };
        let l = Real::owned(false, "all", had);
        let r = real_rig(&l);
        l.0.lock().unwrap().foreign_begins();
        let id = sent(&r, kind, mbid).await;
        r.music.lidarr_run().await.unwrap();
        l.0.lock().unwrap().foreign_ends();
        assert_eq!(l.stands(), stand(false, "all", had), "undone");
        r.music.lidarr_run().await.unwrap();
        assert_eq!(l.stands(), ours, "{kind:?}");
        r.music.lidarr_run().await.unwrap();
        // The same while it is taken back.
        l.0.lock().unwrap().foreign_begins();
        take_back(&r, &r.admin, id).await;
        l.0.lock().unwrap().foreign_ends();
        assert!(l.stands().0, "undone");
        r.music.lidarr_run().await.unwrap();
        assert_eq!(l.stands(), stand(false, "all", had), "{kind:?}");
    }
}

// ---- who asked, as a tag ----

fn tagged(r: &Rig) -> Vec<(i64, i64, bool)> {
    r.lidarr.0.lock().unwrap().tagged.clone()
}

/// A rig that sets tags, with the artists of the requests known.
async fn tagging() -> Rig {
    let r = rig();
    let mut i = input();
    i.tag_requests = Some(true);
    assert!(r.music.lidarr_save(&r.admin, i).unwrap().tag_requests);
    // Left out, it stays as it was.
    assert!(r.music.lidarr_save(&r.admin, input()).unwrap().tag_requests);
    r
}

#[tokio::test]
async fn the_name_of_who_asked_goes_onto_the_artist_and_off_again() {
    let r = tagging().await;
    let (ann, bob) = (user(&r, 5), user(&r, 6));
    let ask = |a: &Actor, mbid: &str| {
        let n = NewMusicRequest {
            kind: MusicRequestKind::Artist,
            mbid: mbid.into(),
            title: "Radiohead".into(),
            artist: None,
        };
        let id = r.music.create(a, n).unwrap().id;
        let _ = r.music.approve(&r.admin, id);
        id
    };
    let one = ask(&ann, ARTIST);
    r.music.lidarr_run().await.unwrap();
    let first = tagged(&r);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].2);
    // Nothing is said twice.
    r.music.lidarr_run().await.unwrap();
    assert_eq!(tagged(&r).len(), 1);
    // The mock gives every artist the same number: a second person on the same artist.
    ask(&bob, OTHER);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(tagged(&r).len(), 2);
    take_back(&r, &r.admin, one).await;
    r.music.lidarr_run().await.unwrap();
    let all = tagged(&r);
    assert_eq!(
        all[2],
        (first[0].0, first[0].1, false),
        "only the first name goes"
    );
    assert_eq!(all.len(), 3);
}

#[tokio::test]
async fn a_tag_that_was_there_stays_and_a_failure_holds_up_nothing() {
    let r = tagging().await;
    let ann = user(&r, 5);
    let n = NewMusicRequest {
        kind: MusicRequestKind::Artist,
        mbid: ARTIST.into(),
        title: "Radiohead".into(),
        artist: None,
    };
    let id = r.music.create(&ann, n).unwrap().id;
    let _ = r.music.approve(&r.admin, id);
    r.lidarr.0.lock().unwrap().no_tags = true;
    assert_eq!(r.music.lidarr_run().await.unwrap().sent, 1);
    assert_eq!(state(&r, id), RequestState::Processing);
    {
        // Somebody put the same tag on by hand, while ours never arrived. It counts as ours then: it was announced.
        let mut c = r.lidarr.0.lock().unwrap();
        c.no_tags = false;
        assert_eq!(c.tags.len(), 1);
    }
    r.music.lidarr_run().await.unwrap();
    assert!(tagged(&r).is_empty(), "it rests after a failure");
    later(&r, 60_000);
    r.music.lidarr_run().await.unwrap();
    assert_eq!(tagged(&r).len(), 1);

    // There before anybody asked here: it is never taken off.
    let r = tagging().await;
    let bob = user(&r, 6);
    let name = engine_requests::arr::user_tag_label(&bob_name(&r, &bob));
    {
        let mut c = r.lidarr.0.lock().unwrap();
        c.tags.push(Named { id: 9, name });
        for a in 0..100 {
            c.worn.insert(a, vec![9]);
        }
    }
    let n = NewMusicRequest {
        kind: MusicRequestKind::Artist,
        mbid: ARTIST.into(),
        title: "Radiohead".into(),
        artist: None,
    };
    let id = r.music.create(&bob, n).unwrap().id;
    let _ = r.music.approve(&r.admin, id);
    r.music.lidarr_run().await.unwrap();
    take_back(&r, &r.admin, id).await;
    r.music.lidarr_run().await.unwrap();
    assert!(tagged(&r).is_empty());
}

fn bob_name(r: &Rig, a: &Actor) -> String {
    engine_domain::UserRepo::get(&r.store, a.id)
        .unwrap()
        .unwrap()
        .name
}

#[tokio::test]
async fn an_album_that_is_not_out_yet_says_the_day() {
    for (day, want) in [("2001-01-01", None), ("2999-03-04", Some("2999-03-04"))] {
        let r = rig();
        r.music.lidarr_save(&r.admin, input()).unwrap();
        let ann = user(&r, 5);
        let asked = NewMusicRequest {
            kind: MusicRequestKind::Album,
            mbid: ALBUM.into(),
            title: "OK Computer".into(),
            artist: None,
        };
        let id = r.music.create(&ann, asked).unwrap().id;
        r.music.approve(&r.admin, id).unwrap();
        let mut f = found();
        f.albums[0].mbid = ALBUM.into();
        f.albums[0].release_date = Some(day.into());
        r.lidarr.0.lock().unwrap().found = Some(f);
        let rows = vec![r.music.get(&r.admin, id).unwrap()];
        r.music.learn_types(None, &rows).await;
        assert_eq!(
            r.music.release_days(&rows).get(&id).map(String::as_str),
            want
        );
    }
}
