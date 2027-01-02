//! Music requests are an area of their own: separate rights, quota and rows from the video
//! requests, and the whole area is gone while the music switch is off.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use engine_db::Store;
use engine_domain::music_requests::{
    MusicQuotaDefaults, MusicRequestFilter, MusicRequestKind, MusicRequestPerm, MusicRights,
};
use engine_domain::requests::{
    RequestFilter, RequestKind, RequestPerm, RequestRights, RequestState,
};
use engine_domain::{EngineError, EventSink, Id, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::{
    Actor, MusicRequests, MusicRequestsConfig, NewMusicRequest, NewRequest, Requests,
    RequestsConfig,
};

struct NoSink;
impl EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

struct Rig {
    store: Store,
    video: Requests,
    music: MusicRequests,
    admin: Actor,
}

const MB1: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const MB2: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
const MB3: &str = "0383dadf-2a4e-4d10-a46a-e9e041da8eb3";

fn rig() -> Rig {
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
    Rig {
        store,
        video,
        music,
        admin: Actor {
            id: id(1),
            admin: true,
        },
    }
}

fn id(n: u8) -> Id {
    Id::from_bytes([n; 16])
}

fn user(r: &Rig, n: u8) -> Actor {
    let a = Actor {
        id: id(n),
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

fn music_on(r: &Rig) {
    r.store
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

fn album(mbid: &str) -> NewMusicRequest {
    NewMusicRequest {
        kind: MusicRequestKind::Album,
        mbid: mbid.into(),
        title: "OK Computer".into(),
        artist: Some("Radiohead".into()),
    }
}

fn movie(tmdb: i64) -> NewRequest {
    NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: tmdb,
        title: format!("Title {tmdb}"),
        ..NewRequest::default()
    }
}

fn music_rights(r: &Rig, a: &Actor, perm: MusicRequestPerm) {
    let rights = MusicRights {
        perm,
        ..MusicRights::default()
    };
    r.music.set_rights(&r.admin, Some(a.id), &rights).unwrap();
}

/// Nobody set anything for music: who may ask for films may ask for music, waits like there and gets nothing on top.
#[test]
fn without_music_rights_of_their_own_nobody_gets_more_than_with_films() {
    let r = rig();
    music_on(&r);
    let seen = |a: &Actor| {
        let m = r.music.rights(a).unwrap();
        (m.can_request(), m.view_all(), m.auto_approves(), m.manage())
    };
    let bob = user(&r, 2);
    assert_eq!(seen(&bob), (true, true, false, false), "as new accounts");
    for (films, music) in [
        (RequestPerm::NONE, (false, false, false, false)),
        (RequestPerm::REQUEST_VIEW, (false, true, false, false)),
        (RequestPerm::REQUEST_TV, (true, false, false, false)),
        (RequestPerm::REQUEST_4K, (false, false, false, false)),
        // Deciding about films, or not having to wait there, is no right for music.
        (
            RequestPerm::MANAGE_REQUESTS | RequestPerm::REQUEST | RequestPerm::AUTO_APPROVE,
            (true, true, false, false),
        ),
    ] {
        video_rights(&r, &bob, films);
        assert_eq!(seen(&bob), music, "{films:?}");
    }
    // A default for music does not open it to somebody the films are closed to; an own entry does.
    video_rights(&r, &bob, RequestPerm::NONE);
    r.music
        .set_rights(&r.admin, None, &MusicRights::default())
        .unwrap();
    assert_eq!(seen(&bob), (false, false, false, false));
    music_rights(&r, &bob, MusicRequestPerm::REQUEST);
    assert_eq!(seen(&bob), (true, false, false, false));
    // It does go before the film default: somebody set it for music.
    let nobody = RequestRights {
        perm: RequestPerm::NONE,
        ..RequestRights::default()
    };
    r.video.set_rights(&r.admin, None, &nobody).unwrap();
    assert_eq!(seen(&user(&r, 3)), (true, true, false, false));
}

fn video_rights(r: &Rig, a: &Actor, perm: RequestPerm) {
    let rights = RequestRights {
        perm,
        ..RequestRights::default()
    };
    r.video.set_rights(&r.admin, Some(a.id), &rights).unwrap();
}

#[test]
fn the_area_does_not_exist_while_music_is_off() {
    let r = rig();
    let bob = user(&r, 2);
    assert!(!r.music.enabled());
    assert!(matches!(
        r.music.create(&bob, album(MB1)),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.music.list(&r.admin, MusicRequestFilter::default()),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.music.rights(&r.admin),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.music
            .set_quota_defaults(&r.admin, MusicQuotaDefaults::default()),
        Err(EngineError::NotFound)
    ));
    // A music library with music switched off still counts as off.
    r.store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/media/music")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        })
        .unwrap();
    assert!(!r.music.enabled());
    music_on_second_library(&r);
    assert!(r.music.enabled());
    assert!(r.music.create(&bob, album(MB1)).is_ok());
}

fn music_on_second_library(r: &Rig) {
    r.store
        .create(NewLibrary {
            name: "Music 2".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/media/music2")],
            language: None,
            country: None,
            music_enabled: true,
            now: 2,
        })
        .unwrap();
}

#[test]
fn a_video_right_never_allows_music_and_back() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);

    // Full video rights, including manage: music stays closed.
    video_rights(
        &r,
        &bob,
        RequestPerm::REQUEST_ALL | RequestPerm::AUTO_APPROVE_ALL | RequestPerm::MANAGE_REQUESTS,
    );
    music_rights(&r, &bob, MusicRequestPerm::NONE);
    assert!(r.video.create(&bob, movie(10)).is_ok());
    assert!(matches!(
        r.music.create(&bob, album(MB1)),
        Err(EngineError::Forbidden)
    ));

    // The other way: music rights (all of them) do not open video.
    video_rights(&r, &bob, RequestPerm::NONE);
    music_rights(&r, &bob, MusicRequestPerm::ALL);
    assert!(matches!(
        r.video.create(&bob, movie(11)),
        Err(EngineError::Forbidden)
    ));
    let m = r.music.create(&bob, album(MB1)).unwrap();
    // A music manager is no video manager.
    let eve = user(&r, 3);
    let pending = r.video.create(&r.admin, movie(12)).unwrap();
    music_rights(&r, &eve, MusicRequestPerm::ALL);
    assert!(matches!(
        r.video.approve(&eve, pending.id),
        Err(EngineError::NotFound | EngineError::Forbidden)
    ));
    // A video manager is no music manager.
    video_rights(
        &r,
        &eve,
        RequestPerm::MANAGE_REQUESTS | RequestPerm::REQUEST_VIEW,
    );
    music_rights(&r, &eve, MusicRequestPerm::REQUEST);
    assert!(matches!(
        r.music.approve(&eve, m.id),
        Err(EngineError::NotFound | EngineError::Forbidden)
    ));
    // Auto-approve is per area too.
    video_rights(
        &r,
        &bob,
        RequestPerm::REQUEST_ALL | RequestPerm::AUTO_APPROVE_ALL,
    );
    music_rights(&r, &bob, MusicRequestPerm::REQUEST);
    let m2 = r.music.create(&bob, album(MB2)).unwrap();
    assert_eq!(m2.state, RequestState::Pending);
}

#[test]
fn video_and_music_quota_count_separately() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);
    r.video
        .set_rights(
            &r.admin,
            Some(bob.id),
            &RequestRights {
                quota_movies: Some(1),
                quota_inherit: false,
                ..RequestRights::default()
            },
        )
        .unwrap();
    r.music
        .set_rights(
            &r.admin,
            Some(bob.id),
            &MusicRights {
                quota_albums: Some(2),
                quota_days: 7,
                quota_inherit: false,
                ..MusicRights::default()
            },
        )
        .unwrap();

    // The video quota (1) is used up; music is untouched and has its own two.
    r.video.create(&bob, movie(1)).unwrap();
    assert!(matches!(
        r.video.create(&bob, movie(2)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            ..
        })
    ));
    assert_eq!(r.music.quota_left(&bob).unwrap(), Some(2));
    assert_eq!(r.music.quota_left(&r.admin).unwrap(), None);
    r.music.create(&bob, album(MB1)).unwrap();
    r.music.create(&bob, album(MB2)).unwrap();
    assert_eq!(r.music.quota_left(&bob).unwrap(), Some(0));
    assert!(matches!(
        r.music.create(&bob, album(MB3)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            retry_after: Some(_),
            ..
        })
    ));
    // Deleting an own request does not hand the music slot back.
    let first = r
        .music
        .list(&bob, MusicRequestFilter::default())
        .unwrap()
        .pop()
        .unwrap();
    r.music.delete(&bob, first.id).unwrap();
    assert!(matches!(
        r.music.create(&bob, album(MB3)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            retry_after: Some(_),
            ..
        })
    ));
}

#[test]
fn music_requests_have_no_limit_until_an_admin_sets_one() {
    let r = rig();
    music_on(&r);
    assert_eq!(
        r.music.quota_defaults(&r.admin).unwrap(),
        MusicQuotaDefaults {
            albums: None,
            days: 7
        }
    );
    let bob = user(&r, 2);
    assert_eq!(r.music.rights(&bob).unwrap().quota_albums, None);
    // A row that was stored without a limit of its own follows the server.
    let row = MusicRights::default();
    r.music.set_rights(&r.admin, Some(bob.id), &row).unwrap();
    assert_eq!(r.music.rights(&bob).unwrap().quota_albums, None);
    r.music
        .set_quota_defaults(
            &r.admin,
            MusicQuotaDefaults {
                albums: Some(1),
                days: 3,
            },
        )
        .unwrap();
    assert_eq!(r.music.rights(&bob).unwrap().quota_albums, Some(1));
    r.music.create(&bob, album(MB1)).unwrap();
    assert!(matches!(
        r.music.create(&bob, album(MB2)),
        Err(EngineError::Refused {
            code: "request_quota_exceeded",
            retry_after: Some(_),
            ..
        })
    ));
    // Not an admin: no access to the defaults.
    assert!(matches!(
        r.music.quota_defaults(&bob),
        Err(EngineError::Forbidden)
    ));
}

#[test]
fn music_and_video_requests_live_in_different_tables() {
    let r = rig();
    music_on(&r);
    r.video.create(&r.admin, movie(1)).unwrap();
    let m = r.music.create(&r.admin, album(MB1)).unwrap();
    let video = r.video.list(&r.admin, RequestFilter::default()).unwrap();
    assert_eq!(video.len(), 1);
    assert!(video.iter().all(|v| v.id != m.id));
    let music = r
        .music
        .list(&r.admin, MusicRequestFilter::default())
        .unwrap();
    assert_eq!(music.len(), 1);
    assert_eq!(music[0].id, m.id);
    // A music id is no video id and back.
    assert!(r.video.get(&r.admin, m.id).is_err());
    assert!(r.music.get(&r.admin, video[0].id).is_err());
}

#[test]
fn own_requests_foreign_ids_and_the_manager_flow() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);
    let eve = user(&r, 3);
    let mgr = user(&r, 4);
    // Eve may ask but not see everybody's (the default has view on).
    music_rights(&r, &eve, MusicRequestPerm::REQUEST);
    music_rights(
        &r,
        &mgr,
        MusicRequestPerm::REQUEST | MusicRequestPerm::MANAGE,
    );

    let b = r.music.create(&bob, album(MB1)).unwrap();
    assert_eq!(b.state, RequestState::Pending);
    // A twin request does not make a second row.
    assert_eq!(r.music.create(&bob, album(MB1)).unwrap().id, b.id);

    // Eve (no view right) sees nothing of Bob's; the manager sees all.
    assert!(matches!(
        r.music.get(&eve, b.id),
        Err(EngineError::NotFound)
    ));
    assert!(
        r.music
            .list(&eve, MusicRequestFilter::default())
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        r.music.delete(&eve, b.id),
        Err(EngineError::NotFound)
    ));
    assert_eq!(
        r.music
            .list(&mgr, MusicRequestFilter::default())
            .unwrap()
            .len(),
        1
    );

    // Only a manager approves or declines.
    assert!(matches!(
        r.music.approve(&bob, b.id),
        Err(EngineError::Forbidden)
    ));
    let d = r.music.decline(&mgr, b.id, Some("not now".into())).unwrap();
    assert_eq!(
        (d.state, d.error.as_deref()),
        (RequestState::Declined, Some("not now"))
    );
    assert_eq!(
        r.music.approve(&mgr, b.id).unwrap().state,
        RequestState::Approved
    );

    // The owner takes it back although it was let through: nothing of it is here yet.
    r.music.delete(&bob, b.id).unwrap();
    assert!(r.music.get(&mgr, b.id).is_err());
    let c = r.music.create(&bob, album(MB2)).unwrap();
    r.music.delete(&bob, c.id).unwrap();
    assert!(matches!(
        r.music.get(&bob, c.id),
        Err(EngineError::NotFound)
    ));
}

#[test]
fn bad_input_is_refused() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);
    let mut n = album("not-a-uuid");
    assert!(matches!(
        r.music.create(&bob, n.clone()),
        Err(EngineError::Invalid { .. })
    ));
    n.mbid = MB1.into();
    n.title = "  ".into();
    assert!(matches!(
        r.music.create(&bob, n),
        Err(EngineError::Invalid { .. })
    ));
    // Auto-approve right: approved at once.
    music_rights(
        &r,
        &bob,
        MusicRequestPerm::REQUEST | MusicRequestPerm::AUTO_APPROVE,
    );
    let ok = r.music.create(&bob, album(MB1)).unwrap();
    assert_eq!(ok.state, RequestState::Approved);
    assert_eq!(ok.approved_by, Some(bob.id));
}

/// The library holds the album MB1 and the recording MB3.
struct Shelf;
impl engine_domain::music_requests::MusicAvailabilityRepo for Shelf {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_in_library(&self, g: &str) -> engine_domain::Result<bool> {
        Ok(g == MB1)
    }
    fn artist_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn track_in_library(&self, r: &str) -> engine_domain::Result<bool> {
        Ok(r == MB3)
    }
}

#[test]
fn a_hit_the_library_holds_says_in_library_and_names_the_visible_request() {
    use engine_domain::music_requests::{MusicAlbumHit, MusicSearchResult, MusicTrackHit};
    let r = rig();
    music_on(&r);
    let music = r.music.clone().with_availability(Arc::new(Shelf));
    let (bob, eve) = (user(&r, 2), user(&r, 3));
    let hit = |mbid: &str| MusicAlbumHit {
        mbid: mbid.into(),
        title: "OK Computer".into(),
        artist: None,
        artist_mbid: None,
        primary_type: None,
        year: None,
        release_date: None,
        cover_url: String::new(),
        secondary_types: Vec::new(),
    };
    let track = MusicTrackHit {
        mbid: MB3.into(),
        title: "Karma Police".into(),
        artist: None,
        artist_mbid: None,
        album_mbid: None,
        album_title: None,
        duration_ms: None,
        cover_url: None,
    };
    let found = || MusicSearchResult {
        artists: vec![],
        albums: vec![hit(MB1), hit(MB2)],
    };
    let made = music.create(&bob, album(MB2)).unwrap();
    let seen = music.flag_search(&bob, found(), Some(vec![track.clone()]));
    assert!(seen.albums[0].in_library, "the library holds MB1");
    assert!(seen.albums[0].requested.is_none());
    assert!(!seen.albums[1].in_library);
    let req = seen.albums[1].requested.as_ref().unwrap();
    assert_eq!(
        (req.id.clone(), req.state),
        (Some(made.id.to_string()), "pending")
    );
    assert!(seen.tracks.unwrap()[0].in_library);
    // Somebody without the view right learns that it was asked for, but not which request it is.
    music_rights(&r, &eve, MusicRequestPerm::REQUEST);
    let hers = music.flag_search(&eve, found(), None).albums.remove(1);
    let hers = hers.requested.unwrap();
    assert_eq!((hers.id, hers.state), (None, "pending"));
    assert!(
        music.flag_search(&r.admin, found(), None).albums[1]
            .requested
            .is_some()
    );
    // A declined request no longer counts as "requested".
    music.decline(&r.admin, made.id, None).unwrap();
    assert!(
        music.flag_search(&bob, found(), None).albums[1]
            .requested
            .is_none()
    );
    // Without a library wired nothing is claimed to be in it.
    assert!(!r.music.flag_search(&bob, found(), None).albums[0].in_library);
}

/// Somebody was faster: the album page says how it stands, without a number or a name, and asking
/// anyway answers as with a film instead of "that is gone".
#[test]
fn what_somebody_else_asked_for_shows_its_state_and_nothing_else() {
    use engine_domain::music_requests::{MusicAlbumDetail, MusicAlbumHit};
    let r = rig();
    music_on(&r);
    let (bob, eve) = (user(&r, 2), user(&r, 3));
    music_rights(&r, &eve, MusicRequestPerm::REQUEST);
    let made = r.music.create(&bob, album(MB1)).unwrap();
    let page = |a: &Actor| {
        let d = MusicAlbumDetail {
            album: MusicAlbumHit {
                mbid: MB1.into(),
                title: "OK Computer".into(),
                artist: None,
                artist_mbid: None,
                primary_type: None,
                year: None,
                release_date: None,
                cover_url: String::new(),
                secondary_types: Vec::new(),
            },
            tracks: Vec::new(),
        };
        serde_json::to_value(r.music.flag_album_page(a, d).request).unwrap()
    };
    assert_eq!(page(&eve), serde_json::json!({"state": "pending"}));
    r.music.approve(&r.admin, made.id).unwrap();
    assert_eq!(page(&eve), serde_json::json!({"state": "approved"}));
    assert_eq!(page(&bob)["id"], made.id.to_string());
    let e = r.music.create(&eve, album(MB1)).unwrap_err();
    assert!(matches!(e, EngineError::Invalid { .. }), "{e}");
    assert!(e.to_string().contains("already requested"), "{e}");
}

/// A whole artist came and albums are missing again: "here" would be the last word for ever.
#[test]
fn an_artist_with_open_albums_can_be_asked_for_again() {
    use engine_domain::music_requests::{
        MusicAlbumHit, MusicArtistDetail, MusicArtistHit, MusicRequestRepo,
    };
    let r = rig();
    music_on(&r);
    let music = r.music.clone().with_availability(Arc::new(Shelf));
    let bob = user(&r, 2);
    let ask = || NewMusicRequest {
        kind: MusicRequestKind::Artist,
        mbid: MB2.into(),
        title: "Radiohead".into(),
        artist: None,
    };
    let page = |albums: &[&str]| {
        let album = |mbid: &&str| MusicAlbumHit {
            mbid: (*mbid).into(),
            title: "OK Computer".into(),
            artist: None,
            artist_mbid: None,
            primary_type: None,
            year: None,
            release_date: None,
            cover_url: String::new(),
            secondary_types: Vec::new(),
        };
        let artist = MusicArtistHit {
            mbid: MB2.into(),
            name: "Radiohead".into(),
            disambiguation: None,
            country: None,
        };
        let d = MusicArtistDetail {
            artist,
            albums: albums.iter().map(album).collect(),
        };
        let p = music.flag_artist_page(
            &bob,
            engine_requests::ArtistNow {
                detail: d,
                partial: false,
                again: None,
            },
        );
        p.artist.requested.map(|q| q.state)
    };
    let first = music.create(&bob, ask()).unwrap();
    assert_eq!(page(&[MB1, MB3]), Some("pending"));
    // While it runs there is no second one.
    assert_eq!(music.create(&bob, ask()).unwrap().id, first.id);
    let mut done = first.clone();
    done.state = RequestState::Available;
    assert!(MusicRequestRepo::update_if_state(&r.store, &done, RequestState::Pending).unwrap());
    // MB1 is in the library, MB3 is not.
    assert_eq!(page(&[MB1, MB3]), None);
    let second = music.create(&bob, ask()).unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(page(&[MB1, MB3]), Some("pending"));
}

/// Settings that approve the request the moment its owner's rights are read: an admin who was
/// faster than the withdrawal by a blink.
struct ApprovesMeanwhile(Store, Id);
impl engine_domain::SettingRepo for ApprovesMeanwhile {
    fn get(&self, key: &str) -> engine_domain::Result<Option<serde_json::Value>> {
        use engine_domain::music_requests::MusicRequestRepo;
        if key.starts_with("music_requests.rights.")
            && let Ok(mut r) = MusicRequestRepo::get(&self.0, self.1)
        {
            r.state = RequestState::Approved;
            MusicRequestRepo::update_if_state(&self.0, &r, RequestState::Pending)?;
        }
        engine_domain::SettingRepo::get(&self.0, key)
    }
    fn set(&self, key: &str, value: serde_json::Value, now: i64) -> engine_domain::Result<()> {
        engine_domain::SettingRepo::set(&self.0, key, value, now)
    }
    fn list(&self) -> engine_domain::Result<Vec<(String, serde_json::Value)>> {
        engine_domain::SettingRepo::list(&self.0)
    }
    fn remove(&self, key: &str) -> engine_domain::Result<()> {
        engine_domain::SettingRepo::remove(&self.0, key)
    }
}

#[test]
fn a_withdrawal_does_not_take_an_album_approved_in_the_same_moment() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);
    music_rights(&r, &bob, MusicRequestPerm::REQUEST);
    let q = r.music.create(&bob, album(MB1)).unwrap();
    assert_eq!(q.state, RequestState::Pending);
    let racing = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(r.store.clone()),
        libraries: Arc::new(r.store.clone()),
        settings: Arc::new(ApprovesMeanwhile(r.store.clone(), q.id)),
        users: Arc::new(r.store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    });
    assert!(matches!(
        racing.delete(&bob, q.id),
        Err(EngineError::Forbidden)
    ));
    assert_eq!(
        r.music.get(&r.admin, q.id).unwrap().state,
        RequestState::Approved
    );
}

/// Declined, asked for again, and then the declined one is approved after all: the album would load
/// twice.
#[test]
fn a_declined_request_does_not_come_back_beside_a_newer_one_for_the_same_album() {
    let r = rig();
    music_on(&r);
    let bob = user(&r, 2);
    music_rights(&r, &bob, MusicRequestPerm::REQUEST);
    let first = r.music.create(&bob, album(MB1)).unwrap();
    r.music.decline(&r.admin, first.id, None).unwrap();
    let second = r.music.create(&bob, album(MB1)).unwrap();
    assert_ne!(first.id, second.id);
    let e = r.music.approve(&r.admin, first.id).unwrap_err();
    assert!(e.to_string().contains("already requested"), "{e}");
    let state = |id| r.music.get(&r.admin, id).unwrap().state;
    assert_eq!(state(first.id), RequestState::Declined);
    r.music.approve(&r.admin, second.id).unwrap();
    // The newer one is declined too: now the older one may come back.
    r.music.decline(&r.admin, second.id, None).unwrap();
    r.music.approve(&r.admin, first.id).unwrap();
    assert_eq!(state(first.id), RequestState::Approved);
}
