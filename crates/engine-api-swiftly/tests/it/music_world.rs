//! Music outside the library: charts, popular songs, the search for songs, similar artists,
//! suggestions. A made source; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_db::Store;
use engine_domain::music_requests::{
    CatalogAnswer, ChartRange, KnownBy, MusicArtistHit, MusicAvailabilityRepo, OutPerson, OutSong,
    SongCatalog, SongRelease, SongsSoFar,
};
use engine_domain::{EngineError, Id, LibraryKind, LibraryRepo, NewLibrary};
use engine_requests::{MusicRequests, MusicRequestsConfig};
use serde_json::{Value, json};

use crate::common::{World, get, world};
use crate::music_api::{Music, add_music, limit_alice};

/// In the library (`add_music`), with this id in its tags.
const ALPHA: &str = "11111111-1111-1111-1111-111111111111";
const STAR: &str = "22222222-2222-2222-2222-222222222222";
const HIT: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
const OPENER: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d70";
const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d091";
/// "First" of the library.
const FIRST: &str = "aaaaaaaa-1111-1111-1111-111111111111";
const SINGLE: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";

#[derive(Clone, Copy, PartialEq)]
enum Sky {
    Clear,
    Busy,
    Away,
}

/// `.1` stands in for [`songs`] in the charts.
struct Outside(Sky, Vec<OutSong>);

fn person(mbid: Option<&str>, name: &str) -> OutPerson {
    OutPerson {
        mbid: mbid.map(Into::into),
        name: name.into(),
    }
}

/// A song of an artist the library has, under another spelling, and one nobody has.
fn songs() -> Vec<OutSong> {
    vec![
        OutSong {
            mbid: OPENER.into(),
            title: "OPENER (feat. Star)".into(),
            artists: vec![
                person(Some(ALPHA), "Alpha Band"),
                person(Some(STAR), "Star"),
            ],
            duration_ms: Some(200_000),
            on: None,
            also: vec![],
            album: None,
            cover: Some(ALBUM.into()),
        },
        OutSong {
            mbid: HIT.into(),
            title: "Hit".into(),
            artists: vec![person(Some(STAR), "Star"), person(None, "Somebody")],
            duration_ms: Some(180_000),
            on: Some(SongRelease {
                mbid: SINGLE.into(),
                title: "Hit".into(),
                primary_type: Some("Single".into()),
                year: Some(2026),
                grade: 0,
            }),
            also: vec![SINGLE.into(), ALBUM.into()],
            album: None,
            cover: None,
        },
    ]
}

impl Outside {
    fn say<T: Send + 'static>(&self, v: T) -> CatalogAnswer<'_, T> {
        let sky = self.0;
        Box::pin(async move {
            match sky {
                Sky::Clear => Ok(v),
                Sky::Busy => Err(EngineError::Busy {
                    retry_after: Duration::from_secs(7),
                }),
                Sky::Away => Err(EngineError::External {
                    provider: "listenbrainz".into(),
                }),
            }
        })
    }
}

impl SongCatalog for Outside {
    fn charts(&self, range: ChartRange) -> CatalogAnswer<'_, Vec<OutSong>> {
        let mut all = if self.1.is_empty() {
            songs()
        } else {
            self.1.clone()
        };
        if range == ChartRange::Year {
            all.reverse();
        }
        self.say(all)
    }
    fn popular(&self, artist: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        self.say(if artist == STAR { songs() } else { vec![] })
    }
    fn find(&self, text: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        if text.len() < 2 {
            return Box::pin(async { Err(EngineError::invalid("q", "2 to 100 characters")) });
        }
        self.say(songs())
    }
    fn song(&self, recording: &str) -> CatalogAnswer<'_, Option<OutSong>> {
        self.say(songs().into_iter().find(|s| s.mbid == recording))
    }
    fn similar(&self, artist: &str) -> CatalogAnswer<'_, Vec<MusicArtistHit>> {
        let hit = |mbid: &str, name: &str| MusicArtistHit {
            mbid: mbid.into(),
            name: name.into(),
            country: None,
            disambiguation: None,
        };
        let alpha = artist == ALPHA;
        self.say(if alpha {
            vec![hit(ALPHA, "Alpha Band"), hit(STAR, "Star")]
        } else {
            vec![hit(ALPHA, "Alpha Band")]
        })
    }
    fn person(&self, name: &str, by: KnownBy) -> CatalogAnswer<'_, Option<String>> {
        let song = ("Old Windows".to_owned(), Some(10_000));
        let known = name == "Beta Choir" && by.songs == [song] && by.albums == ["Hidden"];
        self.say(known.then(|| STAR.to_owned()))
    }
}

/// The library knows no recording id; what is here is found by artist and name.
struct Have;
impl MusicAvailabilityRepo for Have {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_in_library(&self, _: &str) -> engine_domain::Result<bool> {
        Ok(false)
    }
    fn artist_in_library(&self, a: &str) -> engine_domain::Result<bool> {
        Ok(a == ALPHA)
    }
}

/// As [`Have`], and "First" is there as a whole, whoever asks.
struct Whole(Id);
impl MusicAvailabilityRepo for Whole {
    fn songs_missed(&self) -> engine_domain::Result<Vec<(String, Option<String>)>> {
        Ok(Vec::new())
    }
    fn album_in_library(&self, a: &str) -> engine_domain::Result<bool> {
        Ok(a == FIRST)
    }
    fn artist_in_library(&self, a: &str) -> engine_domain::Result<bool> {
        Ok(a == ALPHA)
    }
    fn album_item(&self, a: &str) -> engine_domain::Result<Option<Id>> {
        Ok((a == FIRST).then_some(self.0))
    }
}

/// `single_songs`: slskd is connected beside Lidarr. `None` as the sky: no source at all.
fn rig(sky: Option<Sky>, single_songs: bool) -> World {
    built(sky, single_songs, vec![], false).0
}

/// A chart of these songs.
fn with_chart(chart: Vec<OutSong>) -> (World, Music) {
    built(Some(Sky::Clear), false, chart, true)
}

fn built(sky: Option<Sky>, single_songs: bool, chart: Vec<OutSong>, whole: bool) -> (World, Music) {
    let mut w = world();
    let m = add_music(&w);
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
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    })
    .with_availability(if whole {
        Arc::new(Whole(m.first))
    } else {
        Arc::new(Have)
    });
    let mut music = crate::common::with_connected_lidarr(music, &store);
    if single_songs {
        music = crate::common::with_connected_slskd(music, &store, Arc::new(Have));
    }
    w.app = w.app.clone().layer(Extension(music));
    if let Some(sky) = sky {
        let source: Arc<dyn SongCatalog> = Arc::new(Outside(sky, chart));
        w.app = w.app.clone().layer(Extension(source));
    }
    (w, m)
}

fn song(title: &str, by: OutPerson, seconds: u64, on: Option<(&str, &str)>) -> OutSong {
    OutSong {
        mbid: HIT.into(),
        title: title.into(),
        artists: vec![by],
        duration_ms: Some(seconds * 1000),
        on: on.map(|(mbid, title)| SongRelease {
            mbid: mbid.into(),
            title: title.into(),
            primary_type: Some("Album".into()),
            year: None,
            grade: 0,
        }),
        also: vec![],
        album: None,
        cover: None,
    }
}

async fn read(w: &World, token: &str, path: &str) -> Value {
    let r = w.send(get(path).token(token)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}");
    r.json()
}

#[tokio::test]
async fn a_chart_plays_what_is_here_and_offers_the_single_of_the_rest() {
    let w = rig(Some(Sky::Clear), false);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, "/music-requests/charts").await;
    assert_eq!(j["available"], true);
    let (here, missing) = (&j["items"][0], &j["items"][1]);
    assert_eq!(here["track"]["title"], "Opener", "the song of the library");
    assert!(here.get("ask").is_none());
    assert_eq!(
        here["coverUrl"],
        format!("/swiftly/v1/music/cover/release/{ALBUM}"),
        "the cover the statistics name"
    );
    assert_eq!(
        here["artists"][0]["libraryArtistId"], here["track"]["artist"]["id"],
        "a name leads to the page here"
    );
    assert_eq!(here["artists"][1]["mbid"], STAR);
    assert!(here["artists"][1].get("libraryArtistId").is_none());
    assert!(missing.get("track").is_none());
    assert_eq!(
        missing["ask"],
        json!({"kind": "album", "mbid": SINGLE, "title": "Hit", "artist": "Star", "type": "Single", "year": 2026})
    );
    assert_eq!(
        missing["coverUrl"],
        format!("/swiftly/v1/music/cover/release-group/{SINGLE}")
    );
    let year = read(&w, &alice, "/music-requests/charts?range=year&limit=1").await;
    assert_eq!(year["items"].as_array().unwrap().len(), 1);
    assert_eq!(year["items"][0]["mbid"], HIT);
    let bad = w
        .send(get("/music-requests/charts?range=decade").token(&alice))
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn where_somebody_brings_single_songs_the_song_itself_is_asked_for() {
    let w = rig(Some(Sky::Clear), true);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, &format!("/music-requests/artists/{STAR}/songs")).await;
    assert_eq!(
        j["items"][1]["ask"],
        json!({"kind": "track", "mbid": HIT, "title": "Hit", "artist": "Star"})
    );
}

#[tokio::test]
async fn a_song_says_that_its_single_was_asked_for() {
    let w = rig(Some(Sky::Clear), false);
    let alice = w.login("alice").await;
    let ask = read(&w, &alice, &format!("/music-requests/songs/{HIT}")).await["ask"].clone();
    let r = w
        .send(
            get("/music/requests")
                .method(Method::POST)
                .token(&alice)
                .json(json!({"kind": ask["kind"], "mbid": ask["mbid"], "title": ask["title"], "artist": ask["artist"]})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = read(&w, &alice, "/music-requests/songs?q=hit").await;
    assert_eq!(j["items"][1]["requested"]["state"], "pending");
    assert_eq!(j["items"][1]["requested"]["id"], r.json()["id"]);
    assert!(j["items"][0].get("requested").is_none());
    for (path, status) in [
        (
            "/music-requests/songs?q=x".to_owned(),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("/music-requests/songs/{ALPHA}"),
            StatusCode::NOT_FOUND,
        ),
        (
            "/music-requests/songs/nope".to_owned(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let r = w.send(get(&path).token(&alice)).await;
        assert_eq!(r.status, status, "{path}");
    }
}

#[tokio::test]
async fn similar_artists_open_the_page_that_is_right_for_them() {
    let w = rig(Some(Sky::Clear), false);
    let alice = w.login("alice").await;
    let j = read(
        &w,
        &alice,
        &format!("/music-requests/artists/{ALPHA}/similar"),
    )
    .await;
    let (here, away) = (&j["items"][0], &j["items"][1]);
    assert_eq!(here["inLibrary"], true);
    assert!(here["libraryArtistId"].is_string());
    assert!(here.get("pictureUrl").is_none());
    assert_eq!(away["inLibrary"], false);
    assert_eq!(
        away["pictureUrl"],
        format!("/swiftly/v1/music/artist-picture/{STAR}")
    );
}

#[tokio::test]
async fn suggestions_name_only_what_is_not_here_and_why() {
    let w = rig(Some(Sky::Clear), false);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, "/music-requests/suggestions").await;
    let items = j["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["mbid"], STAR);
    assert_eq!(items[0]["because"]["name"], "Alpha Band");
}

#[tokio::test]
async fn an_artist_without_an_id_is_known_by_one_of_their_songs() {
    let w = rig(Some(Sky::Clear), false);
    let alice = w.login("alice").await;
    let artists = read(&w, &alice, "/music/artists").await;
    let id = |name: &str| {
        let all = artists["items"].as_array().unwrap();
        let one = all.iter().find(|a| a["name"] == name).unwrap();
        one["id"].as_str().unwrap().to_owned()
    };
    for (name, mbid) in [("Alpha Band", ALPHA), ("Beta Choir", STAR)] {
        let j = read(&w, &alice, &format!("/music-requests/people/{}", id(name))).await;
        assert_eq!(j["mbid"], mbid, "{name}");
    }
}

#[tokio::test]
async fn a_source_that_is_away_or_busy_leaves_an_empty_row() {
    let rows = [
        "/music-requests/charts".to_owned(),
        "/music-requests/songs?q=hit".to_owned(),
        format!("/music-requests/artists/{STAR}/songs"),
        format!("/music-requests/artists/{ALPHA}/similar"),
        "/music-requests/suggestions".to_owned(),
    ];
    for sky in [Some(Sky::Away), Some(Sky::Busy), None] {
        let w = rig(sky, false);
        let alice = w.login("alice").await;
        for p in &rows {
            let mut j = read(&w, &alice, p).await;
            assert_eq!(j["items"], json!([]), "{p}");
            j.as_object_mut().unwrap().remove("items");
            let how = match sky {
                Some(Sky::Away) => json!({"available": true, "away": true}),
                Some(_) => json!({"available": true, "retryAfterSecs": 7}),
                None => json!({"available": false}),
            };
            assert_eq!(j, how, "{p}");
        }
    }
}

/// The server waits after a failed call: the person who opens a song did nothing too often.
#[tokio::test]
async fn a_song_whose_source_is_paused_blames_the_source() {
    for sky in [Sky::Away, Sky::Busy] {
        let w = rig(Some(sky), false);
        let alice = w.login("alice").await;
        let at = get(&format!("/music-requests/songs/{HIT}")).token(&alice);
        let r = w.send(at).await;
        assert_eq!(r.status, StatusCode::BAD_GATEWAY);
        assert_eq!(r.json()["code"], "external_failed");
    }
}

#[tokio::test]
async fn who_may_not_request_sees_nothing_from_outside() {
    let w = rig(Some(Sky::Clear), false);
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let put = get("/admin/music-request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(json!({"rights": {"perm": 0}}));
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    for p in [
        "/music-requests/charts".to_owned(),
        "/music-requests/suggestions".to_owned(),
        "/music-requests/songs?q=hit".to_owned(),
        format!("/music-requests/songs/{HIT}"),
        format!("/music-requests/artists/{STAR}/songs"),
        format!("/music-requests/artists/{STAR}/similar"),
        format!("/music-requests/people/{STAR}"),
    ] {
        assert_eq!(
            w.send(get(&p)).await.status,
            StatusCode::UNAUTHORIZED,
            "{p}"
        );
        let r = w.send(get(&p).token(&alice)).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{p}");
    }
}

#[tokio::test]
async fn who_does_not_see_the_library_learns_nothing_about_it() {
    let w = rig(Some(Sky::Clear), false);
    let bob = w.login("bob").await;
    for path in [
        "/music-requests/charts".to_owned(),
        format!("/music-requests/artists/{STAR}/songs"),
        format!("/music-requests/artists/{ALPHA}/similar"),
    ] {
        let text = read(&w, &bob, &path).await.to_string();
        assert!(!text.contains("libraryArtistId"), "{path}: {text}");
        assert!(!text.contains("\"track\""), "{path}: {text}");
        assert!(!text.contains("\"inLibrary\":true"), "{path}: {text}");
    }
}

/// An id is the artist: an entry of the library without one is not taken for it by its name alone,
/// it may be another of that name (LISA, LiSA). Who comes without an id is found by the name.
#[tokio::test]
async fn an_artist_without_an_id_is_matched_by_name_only_to_one_without_an_id() {
    let (w, m) = with_chart(vec![
        song("Old Windows", person(Some(STAR), "Beta Choir"), 10, None),
        song("Old Windows", person(None, "Beta Choir"), 10, None),
    ]);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, "/music-requests/charts").await;
    let (with, without) = (&j["items"][0], &j["items"][1]);
    assert!(with["track"].is_null(), "{with}");
    assert!(with["artists"][0]["libraryArtistId"].is_null(), "{with}");
    assert_eq!(without["track"]["id"], m.wma.to_string());
    assert_eq!(
        without["artists"][0]["libraryArtistId"],
        m.artist_b.to_string()
    );
}

#[tokio::test]
async fn another_song_of_the_same_name_does_not_play_in_its_place() {
    let alpha = || person(Some(ALPHA), "Alpha Band");
    // "Opener" of the library is 200 seconds long and on "First".
    let (w, m) = with_chart(vec![
        song("Opener", alpha(), 420, None),
        song("Opener", alpha(), 185, None),
        song("Opener (feat. Star) [Remix]", alpha(), 200, None),
        song("Opener (2011 Remaster)", alpha(), 201, None),
    ]);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, "/music-requests/charts").await;
    let plays: Vec<bool> = (0..4).map(|i| j["items"][i]["track"].is_object()).collect();
    assert_eq!(plays, [false, true, false, true]);
    assert_eq!(j["items"][1]["track"]["id"], m.t1.to_string());
}

#[tokio::test]
async fn an_album_somebody_may_not_see_is_not_named_to_them() {
    let star = || person(Some(STAR), "Star");
    let (w, m) = with_chart(vec![song("Elsewhere", star(), 99, Some((FIRST, "First")))]);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let id = |j: &Value| j["items"][0]["libraryAlbumId"].clone();
    let path = "/music-requests/charts";
    assert_eq!(id(&read(&w, &alice, path).await), m.first.to_string());
    assert_eq!(id(&read(&w, &bob, path).await), Value::Null);
}

#[tokio::test]
async fn an_account_with_an_age_limit_gets_no_charts_and_no_suggestions() {
    let (w, m) = with_chart(vec![]);
    limit_alice(&w, &m).await;
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    for path in ["/music-requests/charts", "/music-requests/suggestions"] {
        let j = read(&w, &alice, path).await;
        assert_eq!(j, json!({"available": false, "items": []}), "{path}");
        assert_eq!(read(&w, &root, path).await["available"], true, "{path}");
    }
}

#[tokio::test]
async fn a_song_says_that_it_comes_with_an_album_somebody_asked_for() {
    let w = rig(Some(Sky::Clear), false);
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let ask = get("/music/requests").method(Method::POST).token(&root);
    let ask = ask.json(json!({"kind": "album", "mbid": ALBUM, "title": "Long One"}));
    assert_eq!(w.send(ask).await.status, StatusCode::OK);
    let j = read(&w, &alice, &format!("/music-requests/songs/{HIT}")).await;
    assert_eq!(j["coming"]["title"], "Long One");
    assert!(j["coming"]["state"].is_string());
    assert_eq!(j["ask"]["mbid"], SINGLE, "it can still be asked for");
}

/// Nobody outside tells which songs are heard most: `Err(None)` for good, `Err(Some)` in a moment, `Ok` never.
struct Mute(Result<(), Option<u64>>);
impl SongCatalog for Mute {
    fn charts(&self, _: ChartRange) -> CatalogAnswer<'_, Vec<OutSong>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn popular(&self, _: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        let Err(how) = self.0 else {
            return Box::pin(std::future::pending());
        };
        Box::pin(async move {
            Err(match how {
                Some(s) => EngineError::Busy {
                    retry_after: std::time::Duration::from_secs(s),
                },
                None => EngineError::External {
                    provider: "listenbrainz".into(),
                },
            })
        })
    }
    fn find(&self, _: &str) -> CatalogAnswer<'_, Vec<OutSong>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn find_so_far(&self, _: &str) -> CatalogAnswer<'_, SongsSoFar> {
        let busy = EngineError::Busy {
            retry_after: std::time::Duration::from_secs(7),
        };
        let first = SongsSoFar {
            songs: songs(),
            whole: false,
        };
        let r = self.0.map(|()| first).map_err(|_| busy);
        Box::pin(async { r })
    }
    fn song(&self, _: &str) -> CatalogAnswer<'_, Option<OutSong>> {
        Box::pin(async { Ok(None) })
    }
    fn similar(&self, _: &str) -> CatalogAnswer<'_, Vec<MusicArtistHit>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn person(&self, _: &str, _: KnownBy) -> CatalogAnswer<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
}

#[tokio::test]
async fn the_first_songs_of_a_search_say_that_more_follow_and_a_busy_source_when_to_ask_again() {
    let look = |mute: Mute| async move {
        let mut w = rig(None, false);
        let source: Arc<dyn SongCatalog> = Arc::new(mute);
        w.app = w.app.clone().layer(Extension(source));
        let alice = w.login("alice").await;
        read(&w, &alice, "/music-requests/songs?q=hit&parts=true").await
    };
    let j = look(Mute(Ok(()))).await;
    assert!(!j["items"].as_array().unwrap().is_empty(), "{j}");
    assert_eq!(
        (&j["partial"], &j["retryAfterSecs"]),
        (&json!(true), &json!(2))
    );
    let j = look(Mute(Err(None))).await;
    assert_eq!((&j["items"], &j["retryAfterSecs"]), (&json!([]), &json!(7)));
}

#[tokio::test]
async fn the_songs_of_the_library_stand_in_when_nobody_outside_tells() {
    let songs = |mute: Mute, query: &'static str| async move {
        let mut w = rig(None, false);
        let source: Arc<dyn SongCatalog> = Arc::new(mute);
        w.app = w.app.clone().layer(Extension(source));
        let alice = w.login("alice").await;
        let from = std::time::Instant::now();
        let path = format!("/music-requests/artists/{ALPHA}/songs{query}");
        (read(&w, &alice, &path).await, from.elapsed())
    };
    let plays = |j: &Value| {
        let all = j["items"].as_array().unwrap();
        assert!(all.iter().all(|i| i["track"]["id"].is_string()), "{j}");
        all.len()
    };
    // Refused or away: calm, no error.
    let (j, _) = songs(Mute(Err(None)), "").await;
    assert!(plays(&j) > 0 && j.get("away").is_none(), "{j}");
    // On its way: an app that does not know of parts asks again as before.
    let (j, _) = songs(Mute(Err(Some(7))), "").await;
    assert_eq!((plays(&j), &j["retryAfterSecs"]), (0, &json!(7)));
    let (j, _) = songs(Mute(Err(Some(7))), "?parts=true").await;
    assert!(plays(&j) > 0);
    assert_eq!(
        (&j["partial"], &j["retryAfterSecs"]),
        (&json!(true), &json!(7))
    );
    // A source that never answers holds nobody up.
    let (j, took) = songs(Mute(Ok(())), "?parts=true").await;
    assert!(plays(&j) > 0 && j["partial"] == true, "{j}");
    assert!(took < std::time::Duration::from_millis(1000), "{took:?}");
}

#[tokio::test]
async fn the_cover_is_the_one_of_the_album_and_a_sampler_only_stands_in() {
    let by = || OutPerson {
        mbid: Some(STAR.into()),
        name: "Star".into(),
    };
    let mut known = song("Hit", by(), 180, Some((SINGLE, "Hit")));
    known.cover = Some(HIT.into());
    let mut album = known.clone();
    album.album = Some(FIRST.into());
    let (w, _) = with_chart(vec![known, album]);
    let alice = w.login("alice").await;
    let j = read(&w, &alice, "/music-requests/charts").await;
    let group = |g: &str| json!(format!("/swiftly/v1/music/cover/release-group/{g}"));
    assert_eq!(j["items"][0]["coverUrl"], group(SINGLE));
    assert_eq!(j["items"][1]["coverUrl"], group(FIRST));
    assert_eq!(
        j["items"][1]["coverFallbackUrl"],
        format!("/swiftly/v1/music/cover/release/{HIT}")
    );
}
