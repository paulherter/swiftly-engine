//! Discover rows and the `discover` / `requests` fields of `/home` (Swiftly Wish, source builtin).
//! TMDB is a mock; the JSON of the fields is compared as a whole (golden).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_db::Store;
use engine_domain::requests::{ArrKind, DiscoverCard, RequestKind, TitleDetail};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource, PictureSize};
use engine_requests::{Actor, ArrInput, Requests, RequestsConfig};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::{World, world};

#[derive(Clone, Default)]
struct Mock {
    paths: Arc<Mutex<Vec<String>>>,
    delay_ms: u64,
    /// Fixed answers by TMDB path (the default answer is one movie).
    answers: Vec<(String, Value)>,
}

impl DiscoverSource for Mock {
    fn region(&self) -> String {
        "DE".into()
    }
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn detail(&self, _: RequestKind, _: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async { Err("unused".into()) })
    }
    fn picture(&self, path: &str, size: PictureSize) -> DFut<'_, Vec<u8>> {
        let mut paths = self.paths.lock().unwrap();
        paths.push(format!("picture {size:?} {path}"));
        Box::pin(async { Ok(vec![1]) })
    }
    fn raw(&self, path: &str, _: &[(String, String)]) -> DFut<'_, Value> {
        self.paths.lock().unwrap().push(path.to_owned());
        let delay = self.delay_ms;
        let fixed = self
            .answers
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, v)| v.clone());
        Box::pin(async move {
            if let Some(v) = fixed {
                return Ok(v);
            }
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            Ok(
                json!({"results": [{"id": 10, "media_type": "movie", "title": "Film A",
                "release_date": "2020-05-01", "poster_path": "/a.jpg", "backdrop_path": "/ab.jpg"}]}),
            )
        })
    }
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

/// A library that holds every title as one fixed item.
struct Holds(engine_domain::Id);
impl engine_domain::requests::AvailabilityRepo for Holds {
    fn movie_in_library(&self, _: i64) -> engine_domain::Result<bool> {
        Ok(true)
    }
    fn series_seasons(
        &self,
        _: Option<i64>,
        _: Option<i64>,
    ) -> engine_domain::Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        Ok(None)
    }
    fn library_item(
        &self,
        _: RequestKind,
        _: i64,
    ) -> engine_domain::Result<Option<engine_domain::Id>> {
        Ok(Some(self.0))
    }
}

fn service_with(mock: Mock, held: Option<engine_domain::Id>) -> (Requests, Mock) {
    service_at(mock, held, Arc::new(|| 1_764_633_600_000))
}

fn service_at(
    mock: Mock,
    held: Option<engine_domain::Id>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
) -> (Requests, Mock) {
    let store = Store::new();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: match held {
            Some(id) => Arc::new(Holds(id)),
            None => Arc::new(store.clone()),
        },
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock,
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(mock.clone())),
    });
    // Requests are on once a Radarr is there.
    svc.arr_create(
        &Actor {
            id: engine_domain::Id::from_bytes([1; 16]),
            admin: true,
        },
        ArrInput {
            kind: ArrKind::Radarr,
            name: "Radarr".into(),
            url: "http://127.0.0.1:9".into(),
            api_key: Some("test-key".into()),
            profile_id: None,
            root_folder: None,
            is_4k: false,
            is_default: true,
            tags: vec![],
            series_type: None,
            minimum_availability: None,
            extras: Default::default(),
        },
    )
    .unwrap();
    (svc, mock)
}

/// A world with requests connected (a Radarr, no Seerr proxy: the built-in answers).
fn rig() -> (World, Router, Mock) {
    rig_with(Mock::default(), false)
}

fn rig_with(mock: Mock, hold_secret: bool) -> (World, Router, Mock) {
    let w = world();
    let (svc, mock) = service_with(mock, hold_secret.then_some(w.secret_movie));
    let app = w.app.clone().layer(axum::Extension(svc));
    (w, app, mock)
}

async fn call(
    app: &Router,
    m: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(m)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let body = match body {
        Some(j) => {
            b = b.header("content-type", "application/json");
            Body::from(j.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let s = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn golden_rows(top_items: Value) -> Value {
    json!({
        "enabled": true,
        "rows": [
            {"id": "trending", "title": "Gerade beliebt", "titleKey": "trending", "kind": "trending", "items": top_items},
            {"id": "popular-movie", "title": "Beliebte Filme", "titleKey": "popular-movie", "kind": "popular", "media": "movie"},
            {"id": "popular-tv", "title": "Beliebte Serien", "titleKey": "popular-tv", "kind": "popular", "media": "tv"},
            {"id": "upcoming-movie", "title": "Bald im Kino", "titleKey": "upcoming-movie", "kind": "upcoming", "media": "movie"},
            {"id": "upcoming-tv", "title": "Bald neue Serien", "titleKey": "upcoming-tv", "kind": "upcoming", "media": "tv"},
            {"id": "recentlyRequested", "title": "Zuletzt angefragt", "titleKey": "recentlyRequested", "kind": "recentlyRequested"},
            {"id": "recentlyAdded", "title": "Neu hinzugefügt", "titleKey": "recentlyAdded", "kind": "recentlyAdded"},
        ]
    })
}

#[tokio::test]
async fn home_has_a_discover_row_on_top_by_default_when_requests_are_on() {
    let (w, app, mock) = rig();
    let alice = w.login("alice").await;
    let (s, v) = call(&app, Method::GET, "/home", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // The order: continue watching, next up, latest, then the additive fields.
    let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "continueWatching",
            "discover",
            "latest",
            "nextUp",
            "requests"
        ]
    );
    // Golden: the whole JSON of both fields.
    let top = json!([{"tmdbId": 10, "kind": "movie", "title": "Film A", "year": 2020, "releaseDate": "2020-05-01",
        "poster": "/a.jpg", "backdrop": "/ab.jpg", "status": "none"}]);
    assert_eq!(v["discover"], golden_rows(top));
    assert_eq!(v["requests"], json!({"canRequest": true, "pending": 0}));
    // The first three rows were asked, no more.
    let asked = mock.paths.lock().unwrap().clone();
    assert!(
        asked.contains(&"trending/all/week".to_owned()) && asked.len() <= 3,
        "{asked:?}"
    );
}

#[tokio::test]
async fn the_admin_switch_removes_only_the_discover_row() {
    let (w, app, _) = rig();
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    // A normal user may not touch it.
    let (s, _) = call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &alice,
        Some(json!({"home": false})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, v) = call(&app, Method::GET, "/admin/discover", &root, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["home"], true, "on by default");
    assert_eq!(v["sliders"].as_array().unwrap().len(), 9);
    let (s, v) = call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"home": false})),
    )
    .await;
    assert_eq!((s, &v["home"]), (StatusCode::OK, &json!(false)));
    let (_, h) = call(&app, Method::GET, "/home", &alice, None).await;
    assert!(h.get("discover").is_none());
    assert_eq!(h["requests"], json!({"canRequest": true, "pending": 0}));
    // Bad input is refused and changes nothing.
    let (s, _) = call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"sliders": [{"kind": "genre", "title": "x", "enabled": true}]})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn rows_follow_the_admin_order_and_switches() {
    let (w, app, _) = rig();
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let sliders = json!([
        {"kind": "popular", "media": "tv", "enabled": true},
        {"kind": "trending", "enabled": false},
        {"kind": "studio", "data": "420", "title": "Marvel", "enabled": true},
    ]);
    let (s, _) = call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"sliders": sliders})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert_eq!(
        v,
        json!({"rows": [
            {"id": "popular-tv", "title": "Beliebte Serien", "titleKey": "popular-tv", "kind": "popular", "media": "tv"},
            {"id": "studio-movie-420", "title": "Marvel", "kind": "studio", "media": "movie"},
        ]})
    );
    let (s, v) = call(
        &app,
        Method::GET,
        "/discover/rows/studio-movie-420",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["items"][0]["title"], "Film A");
    // Off or unknown: not found.
    for id in ["trending", "genre-movie-1"] {
        let (s, _) = call(
            &app,
            Method::GET,
            &format!("/discover/rows/{id}"),
            &alice,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{id}");
    }
    // The home shows the first row that has titles, in the admin's order.
    let (_, h) = call(&app, Method::GET, "/home", &alice, None).await;
    assert_eq!(h["discover"]["rows"][0]["id"], "popular-tv");
    assert!(h["discover"]["rows"][0]["items"].is_array());
    assert!(h["discover"]["rows"][1].get("items").is_none());
}

#[tokio::test]
async fn the_library_row_shows_what_was_added_and_is_available() {
    let (w, app, _) = rig();
    let alice = w.login("alice").await;
    let (s, v) = call(
        &app,
        Method::GET,
        "/discover/rows/recentlyAdded",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let items = v["items"].as_array().unwrap();
    assert!(!items.is_empty());
    for i in items {
        assert_eq!(i["status"], "available");
        assert!(i["inLibraryItemId"].is_string());
    }
}

#[tokio::test]
async fn no_discover_without_requests_without_the_service_or_while_seerr_answers() {
    // Requests off.
    let (w, app, _) = rig();
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let (s, _) = call(
        &app,
        Method::PATCH,
        "/admin/requests",
        &root,
        Some(json!({"enabled": false})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, h) = call(&app, Method::GET, "/home", &alice, None).await;
    assert!(h.get("discover").is_none() && h.get("requests").is_none());
    let (s, _) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // No request service at all: the home is what it was.
    let w2 = world();
    let t = w2.login("alice").await;
    let (_, h) = call(&w2.app, Method::GET, "/home", &t, None).await;
    assert!(h.get("discover").is_none() && h.get("requests").is_none());

    // Seerr holds the requests: the built-in rows stay out.
    let (w3, app3, _) = rig();
    let app3 = app3.layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    let t = w3.login("alice").await;
    let (_, h) = call(&app3, Method::GET, "/home", &t, None).await;
    assert!(h.get("discover").is_none() && h.get("requests").is_none());
}

#[tokio::test]
async fn paging_the_library_row_goes_on_and_ends() {
    let (w, app, _) = rig();
    let alice = w.login("alice").await;
    let (_, p1) = call(
        &app,
        Method::GET,
        "/discover/rows/recentlyAdded?page=1",
        &alice,
        None,
    )
    .await;
    let (s, p2) = call(
        &app,
        Method::GET,
        "/discover/rows/recentlyAdded?page=2",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(!p1["items"].as_array().unwrap().is_empty());
    assert!(
        p2["items"].as_array().unwrap().is_empty(),
        "the world has fewer than 21 titles"
    );
}

#[tokio::test]
async fn a_library_link_only_comes_with_items_the_user_may_open() {
    let (w, app, _) = rig_with(Mock::default(), true);
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let secret = w.secret_movie.to_string();
    let (_, a) = call(
        &app,
        Method::GET,
        "/discover/rows/popular-movie",
        &bob,
        None,
    )
    .await;
    assert_eq!(
        a["items"][0]["status"], "none",
        "bob may not see the private library"
    );
    assert!(a["items"][0].get("inLibraryItemId").is_none());
    let (_, r) = call(
        &app,
        Method::GET,
        "/discover/rows/popular-movie",
        &root,
        None,
    )
    .await;
    assert_eq!(r["items"][0]["inLibraryItemId"], secret);
    assert_eq!(r["items"][0]["status"], "available");
}

#[tokio::test]
async fn the_home_does_not_wait_for_a_slow_tmdb() {
    let (w, app, _) = rig_with(
        Mock {
            delay_ms: 6_000,
            ..Mock::default()
        },
        false,
    );
    let alice = w.login("bob").await;
    let t = std::time::Instant::now();
    let (s, h) = call(&app, Method::GET, "/home", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        t.elapsed() < std::time::Duration::from_secs(4),
        "{:?}",
        t.elapsed()
    );
    let rows = h["discover"]["rows"].as_array().unwrap();
    assert!(
        !rows.is_empty() && rows.iter().all(|r| r.get("items").is_none()),
        "rows without titles are fine"
    );
}

#[tokio::test]
async fn a_client_without_the_rows_never_waits_for_tmdb() {
    let slow = Mock {
        delay_ms: 6_000,
        ..Mock::default()
    };
    let (w, app, mock) = rig_with(slow, false);
    let bob = w.login("bob").await;
    let t = std::time::Instant::now();
    let (s, h) = call(&app, Method::GET, "/home?discover=false", &bob, None).await;
    assert_eq!(s, StatusCode::OK, "{h}");
    assert!(
        t.elapsed() < std::time::Duration::from_millis(1_500),
        "{:?}",
        t.elapsed()
    );
    assert!(h.get("discover").is_none());
    assert_eq!(h["requests"]["canRequest"], true, "the rest is there");
    assert!(mock.paths.lock().unwrap().is_empty(), "nobody was asked");
}

/// The tiles of the start page show an episode under its series: the answer brings it along.
#[tokio::test]
async fn the_home_names_the_series_of_its_episodes() {
    let (w, app, _) = rig();
    let alice = w.login("alice").await;
    let list = format!("/items?parentId={}&kind=episode&recursive=true", w.series);
    let (_, eps) = call(&app, Method::GET, &list, &alice, None).await;
    let first = eps["items"][0]["id"].as_str().unwrap().to_owned();
    let begun = Some(serde_json::json!({"positionMs": 600_000}));
    let (s, v) = call(
        &app,
        Method::PATCH,
        &format!("/user-data/{first}"),
        &alice,
        begun,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (_, h) = call(&app, Method::GET, "/home?discover=false", &alice, None).await;
    assert_eq!(h["continueWatching"][0]["id"], first.as_str(), "{h}");
    let one = format!("/items/{}", w.series);
    let (_, series) = call(&app, Method::GET, &one, &alice, None).await;
    let told = &h["series"][&first];
    for k in ["id", "title", "rev"] {
        assert_eq!(told[k], series[k], "{k}");
    }
    let pictures = |v: &Value| v.get("images").cloned().unwrap_or(serde_json::json!({}));
    assert_eq!(pictures(told), pictures(&series));
}

#[tokio::test]
async fn the_built_in_detail_hides_a_title_above_the_limit_like_an_unknown_one() {
    let (w, app, _) = rig();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    engine_domain::UserRepo::set_policy(
        &w.repos,
        w.alice,
        engine_domain::Policy {
            parental_rating: Some("6".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    // The mock knows no rating: hidden for the limited user, not hidden for the other one
    // (whose detail then fails on the mock, which is not a 404).
    let (s, _) = call(&app, Method::GET, "/discover/movie/10", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(&app, Method::GET, "/discover/movie/10", &bob, None).await;
    assert_ne!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_title_above_the_limit_cannot_be_requested() {
    let (w, app, _) = rig();
    let alice = w.login("alice").await;
    engine_domain::UserRepo::set_policy(
        &w.repos,
        w.alice,
        engine_domain::Policy {
            parental_rating: Some("6".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    // The mock knows no rating, so the limited user may not request the title.
    let body = serde_json::json!({"kind": "movie", "tmdbId": 10});
    let (s, _) = call(&app, Method::POST, "/requests", &alice, Some(body)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// Apps from before `titleKey` (already on devices) read `title`: every default row keeps a
/// readable title in the client's language, next to the key.
#[tokio::test]
async fn default_rows_keep_a_readable_title_for_older_apps() {
    let (w, app, _) = rig();
    let alice = w.login("alice").await;
    let get = |lang: Option<&'static str>| {
        let app = app.clone();
        let alice = alice.clone();
        async move {
            let mut b = Request::builder()
                .method(Method::GET)
                .uri("/discover/rows")
                .header("authorization", format!("Bearer {alice}"));
            if let Some(l) = lang {
                b = b.header("accept-language", l);
            }
            let res = app.oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let en = get(Some("en-US,en;q=0.9")).await;
    let de = get(Some("de-DE,de;q=0.9")).await;
    let none = get(None).await;
    for v in [&en, &de, &none] {
        for r in v["rows"].as_array().unwrap() {
            assert!(
                r["title"].as_str().is_some_and(|t| !t.is_empty()),
                "row without a title: {r}"
            );
            assert!(
                r["titleKey"].is_string(),
                "default row without its key: {r}"
            );
        }
    }
    let title = |v: &Value, id: &str| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["title"]
            .clone()
    };
    assert_eq!(title(&en, "popular-movie"), "Popular movies");
    assert_eq!(title(&de, "popular-movie"), "Beliebte Filme");
    assert_eq!(title(&none, "popular-movie"), "Beliebte Filme");
}

/// One album the library does not hold yet, for the music rows.
struct OneRelease;
impl engine_domain::music_requests::NewReleaseCatalog for OneRelease {
    fn recent(
        &self,
        artist_mbids: Vec<String>,
        _: String,
    ) -> engine_domain::music_requests::ReleasesFut<'_> {
        Box::pin(async move {
            Ok(vec![engine_domain::music_requests::MusicNewRelease {
                mbid: "bbbbbbbb-1111-1111-1111-111111111111".into(),
                title: "Fresh".into(),
                artist: Some("Alpha Band".into()),
                artist_mbid: artist_mbids[0].clone(),
                primary_type: Some("Album".into()),
                released_on: "2023-11-01".into(),
                cover_url:
                    "/swiftly/v1/music/cover/release-group/bbbbbbbb-1111-1111-1111-111111111111"
                        .into(),
            }])
        })
    }
}

/// Two chart artists; the second one has no cover and a name that needs trimming nowhere.
struct Charts;
impl engine_domain::music_requests::TopArtistCatalog for Charts {
    fn top(&self) -> engine_domain::music_requests::TopArtistsFut<'_> {
        Box::pin(async move {
            Ok(vec![
                engine_domain::music_requests::MusicTopArtist {
                    mbid: "cccccccc-1111-1111-1111-111111111111".into(),
                    name: "Chart Band".into(),
                    listen_count: 900,
                },
                engine_domain::music_requests::MusicTopArtist {
                    mbid: "dddddddd-1111-1111-1111-111111111111".into(),
                    name: "Second Act".into(),
                    listen_count: 800,
                },
            ])
        })
    }
}

/// A chart source that is down.
struct BrokenCharts;
impl engine_domain::music_requests::TopArtistCatalog for BrokenCharts {
    fn top(&self) -> engine_domain::music_requests::TopArtistsFut<'_> {
        Box::pin(async move {
            Err(engine_domain::EngineError::External {
                provider: "listenbrainz".into(),
            })
        })
    }
}

/// `rig()` plus the music side: `on` is the music switch, `catalog` the new-release source.
fn music_rig(on: bool) -> (World, Router, engine_requests::MusicRequests) {
    music_rig_with(on, Arc::new(Charts))
}

fn music_rig_with(
    on: bool,
    top: Arc<dyn engine_domain::music_requests::TopArtistCatalog>,
) -> (World, Router, engine_requests::MusicRequests) {
    let (w, app, _) = rig();
    let _ = crate::music_api::add_music(&w);
    let store = Store::new();
    if on {
        engine_domain::LibraryRepo::create(
            &store,
            engine_domain::NewLibrary {
                name: "Music".into(),
                kind: engine_domain::LibraryKind::Music,
                roots: vec![std::path::PathBuf::from("/media/music")],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap();
    }
    let music = engine_requests::MusicRequests::new(engine_requests::MusicRequestsConfig {
        repo: Arc::new(store.clone()),
        libraries: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        clock: Arc::new(|| 1_764_633_600_000),
    });
    let music = crate::common::with_connected_lidarr(music, &store);
    let cat: Arc<dyn engine_domain::music_requests::NewReleaseCatalog> = Arc::new(OneRelease);
    let app = app
        .layer(axum::Extension(music.clone()))
        .layer(axum::Extension(cat))
        .layer(axum::Extension(top));
    (w, app, music)
}

#[tokio::test]
async fn music_rows_show_only_with_music_requests_on_and_the_right_to_ask() {
    let ids = |v: &Value| -> Vec<String> {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_owned())
            .collect()
    };
    // Music requests off: no music row anywhere, the row's own address is unknown.
    let (w, app, _) = music_rig(false);
    let alice = w.login("alice").await;
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert!(!ids(&v).contains(&"newAlbums".to_owned()));
    let (s, _) = call(&app, Method::GET, "/discover/rows/newAlbums", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, home) = call(&app, Method::GET, "/home", &alice, None).await;
    assert!(!home["discover"]["rows"].to_string().contains("newAlbums"));

    // On: the row is listed (in the admin's order) and its cards can be requested by mbid.
    let (w, app, music) = music_rig(true);
    let alice = w.login("alice").await;
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert_eq!(ids(&v).last().map(String::as_str), Some("topArtists"));
    assert!(ids(&v).contains(&"newAlbums".to_owned()));
    let (s, row) = call(&app, Method::GET, "/discover/rows/newAlbums", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(row["title"], "Neue Alben");
    assert_eq!(row["kind"], "newAlbums");
    let card = &row["items"][0];
    assert_eq!(card["kind"], "album");
    assert_eq!(card["title"], "Fresh");
    assert_eq!(card["artist"], "Alpha Band");
    assert_eq!(card["mbid"], "bbbbbbbb-1111-1111-1111-111111111111");
    assert_eq!(card["year"], 2023);
    assert_eq!(card["status"], "none");
    assert!(card.get("tmdbId").is_none());

    // The admin switches the row off: gone for everybody.
    let root = w.login("root").await;
    let (_, cfg) = call(&app, Method::GET, "/admin/discover", &root, None).await;
    let mut sliders = cfg["sliders"].clone();
    for s in sliders.as_array_mut().unwrap() {
        if s["kind"] == "newAlbums" {
            s["enabled"] = json!(false);
        }
    }
    let (s, _) = call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"sliders": sliders})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert!(!ids(&v).contains(&"newAlbums".to_owned()));

    // A viewer without the music right sees no music row, though music is on.
    for s in sliders.as_array_mut().unwrap() {
        s["enabled"] = json!(true);
    }
    call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"sliders": sliders})),
    )
    .await;
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert!(ids(&v).contains(&"newAlbums".to_owned()));
    let view_only = engine_domain::music_requests::MusicRights {
        perm: engine_domain::music_requests::MusicRequestPerm::VIEW,
        ..engine_domain::music_requests::MusicRights::default()
    };
    let admin = engine_requests::Actor {
        id: engine_domain::Id::from_bytes([1; 16]),
        admin: true,
    };
    music.set_rights(&admin, None, &view_only).unwrap();
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert!(!ids(&v).contains(&"newAlbums".to_owned()));
    let (s, _) = call(&app, Method::GET, "/discover/rows/newAlbums", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn top_artists_row_lists_artists_and_follows_the_same_rules() {
    let (w, app, music) = music_rig(true);
    let alice = w.login("alice").await;
    let (s, row) = call(&app, Method::GET, "/discover/rows/topArtists", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(row["title"], "Beliebte Künstler");
    assert_eq!(row["kind"], "topArtists");
    let card = &row["items"][0];
    assert_eq!(card["kind"], "artist");
    assert_eq!(card["title"], "Chart Band");
    assert_eq!(card["mbid"], "cccccccc-1111-1111-1111-111111111111");
    assert_eq!(card["status"], "none");
    assert!(card.get("coverUrl").is_none() && card.get("tmdbId").is_none());
    assert_eq!(row["items"].as_array().unwrap().len(), 2);

    // The page's own address answers the same.
    let (s, web) = call(
        &app,
        Method::GET,
        "/music/discover/top-artists",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(web["available"], true);
    assert_eq!(web["items"][1]["name"], "Second Act");
    assert_eq!(web["items"][0]["inLibrary"], false);
    // Not in the library: the engine's own picture route, never an outside address; no library cover.
    assert_eq!(
        web["items"][0]["pictureUrl"],
        "/swiftly/v1/music/artist-picture/cccccccc-1111-1111-1111-111111111111"
    );
    assert!(web["items"][0].get("cover").is_none());

    // A request for the artist shows on its tile.
    let (s, _) = call(
        &app,
        Method::POST,
        "/music/requests",
        &alice,
        Some(json!({"kind": "artist", "mbid": "cccccccc-1111-1111-1111-111111111111", "title": "Chart Band"})),
    )
    .await;
    assert!(s.is_success(), "{s}");
    let (_, row) = call(&app, Method::GET, "/discover/rows/topArtists", &alice, None).await;
    assert_ne!(row["items"][0]["status"], "none");

    // The admin switch: off means no row and an empty, quiet page answer.
    let root = w.login("root").await;
    let (_, cfg) = call(&app, Method::GET, "/admin/discover", &root, None).await;
    let mut sliders = cfg["sliders"].clone();
    for s in sliders.as_array_mut().unwrap() {
        if s["kind"] == "topArtists" {
            s["enabled"] = json!(false);
        }
    }
    call(
        &app,
        Method::PATCH,
        "/admin/discover",
        &root,
        Some(json!({"sliders": sliders})),
    )
    .await;
    let (_, v) = call(&app, Method::GET, "/discover/rows", &alice, None).await;
    assert!(!v.to_string().contains("topArtists"));
    let (s, web) = call(
        &app,
        Method::GET,
        "/music/discover/top-artists",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(web["available"], false);
    assert_eq!(web["items"].as_array().unwrap().len(), 0);

    // No music right: no row, quiet page answer.
    let view_only = engine_domain::music_requests::MusicRights {
        perm: engine_domain::music_requests::MusicRequestPerm::VIEW,
        ..engine_domain::music_requests::MusicRights::default()
    };
    let admin = engine_requests::Actor {
        id: engine_domain::Id::from_bytes([1; 16]),
        admin: true,
    };
    music.set_rights(&admin, None, &view_only).unwrap();
    let (s, _) = call(&app, Method::GET, "/discover/rows/topArtists", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_broken_chart_source_leaves_the_row_empty_and_never_an_error() {
    let (w, app, _) = music_rig_with(true, Arc::new(BrokenCharts));
    let alice = w.login("alice").await;
    let (s, row) = call(&app, Method::GET, "/discover/rows/topArtists", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(row["items"].as_array().unwrap().len(), 0);
    let (s, web) = call(
        &app,
        Method::GET,
        "/music/discover/top-artists",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(web["items"].as_array().unwrap().len(), 0);
}

/// Typing a name finds the person beside the titles; one TMDB search, her films cost the one call of
/// whoever shows them.
#[tokio::test]
async fn a_search_names_the_person_that_was_typed() {
    let mut mock = browse_mock();
    mock.answers.push((
        "search/multi".into(),
        json!({"results": [
            {"id": 10, "media_type": "movie", "title": "Ada", "release_date": "2020-05-01"},
            {"id": 7, "media_type": "person", "name": "Ada Lake", "profile_path": "/ada.jpg", "known_for": [{"id": 1}]},
            {"id": 8, "media_type": "person", "name": "Adam Hill", "known_for": [{"id": 1}]}]}),
    ));
    let (w, app, mock) = rig_with(mock, false);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let (s, v) = call(&app, Method::GET, "/discover/search?q=Ada", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(v["results"][0]["title"], "Ada");
    assert_eq!(
        v["people"],
        json!([{"id": 7, "name": "Ada Lake", "profile": "/ada.jpg"}])
    );
    assert_eq!(*mock.paths.lock().unwrap(), ["search/multi"]);
    // The same words again, in other letters: from the cache.
    let (s, _) = call(&app, Method::GET, "/discover/search?q=ada", &bob, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(mock.paths.lock().unwrap().len(), 1);
    let (s, _) = call(&app, Method::GET, "/discover/search?q=%20", &alice, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // The age limit hides the titles, the mock knows no rating.
    engine_domain::UserRepo::set_policy(
        &w.repos,
        w.alice,
        engine_domain::Policy {
            parental_rating: Some("6".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    let (_, v) = call(&app, Method::GET, "/discover/search?q=Ada", &alice, None).await;
    assert!(v["results"].as_array().unwrap().is_empty(), "{v}");
}

/// A rule stores numbers of TMDB; the page that makes one looks for words and shows names.
#[tokio::test]
async fn keywords_for_a_rule_are_found_by_words_and_named_by_number() {
    let mut mock = browse_mock();
    mock.answers.push((
        "search/keyword".into(),
        json!({"results": [{"id": 210_024, "name": "anime"}, {"id": 9}]}),
    ));
    mock.answers.push((
        "keyword/210024".into(),
        json!({"id": 210_024, "name": "anime"}),
    ));
    mock.answers.push(("keyword/5".into(), json!({})));
    let (w, app, _) = rig_with(mock, false);
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let anime = json!({"keywords": [{"id": 210_024, "name": "anime"}]});
    let p = "/admin/request-overrides/keywords";
    let ask = |q: &str| format!("{p}?{q}");
    let (s, v) = call(&app, Method::GET, &ask("q=Anim"), &root, None).await;
    assert_eq!((s, &v), (StatusCode::OK, &anime));
    // One TMDB does not know is left out.
    let (s, v) = call(&app, Method::GET, &ask("ids=210024,5"), &root, None).await;
    assert_eq!((s, &v), (StatusCode::OK, &anime));
    for bad in ["q=%20", "ids=a", "ids=-1", "", "q=a&ids=1"] {
        let (s, _) = call(&app, Method::GET, &ask(bad), &root, None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    for q in ["q=anime", "ids=5"] {
        let (s, _) = call(&app, Method::GET, &ask(q), &alice, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{q}");
    }
}

#[tokio::test]
async fn a_picture_has_one_of_three_sizes() {
    let (w, app, mock) = rig_with(browse_mock(), false);
    let alice = w.login("alice").await;
    for (uri, status) in [
        ("/discover/poster?path=/a.jpg", StatusCode::OK),
        ("/discover/poster?path=/a.jpg&size=wide", StatusCode::OK),
        ("/discover/poster?path=/a.jpg&size=person", StatusCode::OK),
        (
            "/discover/poster?path=/a.jpg&size=original",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/discover/poster?path=/../a.jpg&size=wide",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut b = Request::builder().method(Method::GET).uri(uri);
        b = b.header("authorization", format!("Bearer {alice}"));
        let r = app.clone().oneshot(b.body(Body::empty()).unwrap()).await;
        assert_eq!(r.unwrap().status(), status, "{uri}");
    }
    assert_eq!(
        *mock.paths.lock().unwrap(),
        [
            "picture Poster /a.jpg",
            "picture Wide /a.jpg",
            "picture Person /a.jpg"
        ]
    );
}

fn browse_mock() -> Mock {
    let film = |id: i64, t: &str| json!({"id": id, "title": t, "release_date": "2001-02-03", "poster_path": "/p.jpg"});
    Mock {
        answers: vec![
            (
                "person/7".into(),
                json!({"id": 7, "name": "Ada", "biography": "Actor.", "profile_path": "/ada.jpg"}),
            ),
            (
                "person/7/combined_credits".into(),
                json!({
                    "cast": [
                        {"id": 1, "media_type": "movie", "title": "One", "release_date": "2001-02-03"},
                        {"id": 1, "media_type": "movie", "title": "One again"},
                        {"id": 2, "media_type": "tv", "name": "Two", "first_air_date": "2010-01-01"},
                        {"id": 3, "media_type": "person", "name": "Not a title"}
                    ],
                    "crew": [{"id": 4, "media_type": "movie", "title": "Four"}]
                }),
            ),
            (
                "collection/9".into(),
                json!({"id": 9, "name": "Saga", "parts": [film(11, "Part 1"), film(12, "Part 2")]}),
            ),
            (
                "tv/10/season/2".into(),
                json!({"episodes": [{"episode_number": 1, "name": "Start", "air_date": "2026-01-02", "runtime": 45, "still_path": "/s.jpg"}]}),
            ),
            (
                "movie/10/similar".into(),
                json!({"results": [film(21, "Like A")]}),
            ),
            (
                "tv/10/recommendations".into(),
                json!({"results": [{"id": 31, "name": "Like B"}]}),
            ),
        ],
        ..Mock::default()
    }
}

#[tokio::test]
async fn person_collection_and_related_pages_answer_with_marked_cards() {
    let (w, app, mock) = rig_with(browse_mock(), false);
    let alice = w.login("alice").await;
    let (s, v) = call(&app, Method::GET, "/discover/person/7", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["person"]["name"], "Ada");
    assert_eq!(v["person"]["profile"], "/ada.jpg");
    let cast = v["cast"].as_array().unwrap();
    // A title once, people left out.
    assert_eq!(cast.len(), 2, "{v}");
    assert_eq!(
        (cast[0]["title"].as_str(), cast[0]["kind"].as_str()),
        (Some("One"), Some("movie"))
    );
    assert_eq!(cast[0]["inLibrary"], false);
    assert_eq!(v["crew"].as_array().unwrap().len(), 1);

    let (s, v) = call(&app, Method::GET, "/discover/collection/9", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["collection"]["name"], "Saga");
    assert_eq!(v["parts"].as_array().unwrap().len(), 2);
    assert_eq!(v["parts"][1]["kind"], "movie");

    let (s, v) = call(
        &app,
        Method::GET,
        "/discover/movie/10/similar",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["results"][0]["title"], "Like A");
    let (s, v) = call(
        &app,
        Method::GET,
        "/discover/tv/10/recommended",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (
            v["results"][0]["title"].as_str(),
            v["results"][0]["kind"].as_str()
        ),
        (Some("Like B"), Some("tv"))
    );

    // Bad input.
    let (s, _) = call(&app, Method::GET, "/discover/person/0", &alice, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // A second round of the same calls makes no TMDB call (cached like rows).
    let before = mock.paths.lock().unwrap().len();
    for uri in [
        "/discover/person/7",
        "/discover/collection/9",
        "/discover/movie/10/similar",
        "/discover/tv/10/recommended",
    ] {
        let (s, _) = call(&app, Method::GET, uri, &alice, None).await;
        assert_eq!(s, StatusCode::OK, "{uri}");
    }
    assert_eq!(mock.paths.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_season_lists_its_episodes_for_who_may_see_the_series() {
    let (w, app, mock) = rig_with(browse_mock(), false);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let uri = "/discover/tv/10/season/2";
    let (s, v) = call(&app, Method::GET, uri, &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"season": 2, "episodes": [{"number": 1, "title": "Start", "airDate": "2026-01-02", "runtimeMinutes": 45, "still": "/s.jpg"}]})
    );
    // Asked again it comes out of the cache.
    let before = mock.paths.lock().unwrap().len();
    let (s, _) = call(&app, Method::GET, uri, &bob, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(mock.paths.lock().unwrap().len(), before);
    let (s, _) = call(&app, Method::GET, "/discover/tv/0/season/2", &alice, None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Above the age limit (the mock knows no rating) the series is "not found", and so is its season.
    engine_domain::UserRepo::set_policy(
        &w.repos,
        w.alice,
        engine_domain::Policy {
            parental_rating: Some("6".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    let (s, _) = call(&app, Method::GET, uri, &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_browse_pages_need_the_request_right_and_the_built_in_service() {
    let (w, _app, _) = rig_with(browse_mock(), false);
    let alice = w.login("alice").await;
    // No request right: 403 on every new page.
    let store = Store::new();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_764_633_600_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(browse_mock())),
    });
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    let alice_id = w.alice;
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, 'alice', ?2, '{}', 0)",
                    rusqlite::params![alice_id.as_bytes().to_vec(), policy],
                )
                .map(|_| ())
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
    let admin = engine_requests::Actor {
        id: w.root_user,
        admin: true,
    };
    let none = engine_domain::requests::RequestRights {
        perm: engine_domain::requests::RequestPerm::NONE,
        ..Default::default()
    };
    svc.set_rights(&admin, Some(w.alice), &none).unwrap();
    let app2 = w.app.clone().layer(axum::Extension(svc));
    for uri in [
        "/discover/person/7",
        "/discover/collection/9",
        "/discover/movie/10/similar",
        "/discover/tv/10/recommended",
        "/discover/tv/10/season/2",
    ] {
        let (s, _) = call(&app2, Method::GET, uri, &alice, None).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{uri}");
    }
    // Seerr answers: the built-in pages do not exist.
    let (w3, app3, _) = rig_with(browse_mock(), false);
    let up = Arc::new(
        engine_api_seerr::Upstream::new(
            "http://seerr.invalid",
            "key",
            Arc::new(Store::new()),
            Arc::new(|| 1_700_000_000_000),
        )
        .unwrap(),
    );
    let app3 = app3
        .layer(axum::Extension(up))
        .layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    let t = w3.login("alice").await;
    let (s, _) = call(&app3, Method::GET, "/discover/collection/9", &t, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_browse_pages_hide_what_the_age_limit_hides() {
    let (w, app, _) = rig_with(browse_mock(), false);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    engine_domain::UserRepo::set_policy(
        &w.repos,
        w.alice,
        engine_domain::Policy {
            parental_rating: Some("6".into()),
            ..engine_domain::Policy::default()
        },
    )
    .unwrap();
    // The mock knows no rating: every title is hidden for the limited user.
    let (s, v) = call(&app, Method::GET, "/discover/person/7", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["cast"].as_array().unwrap().is_empty() && v["crew"].as_array().unwrap().is_empty());
    // Every part hidden: the collection itself is "not found" (its name and pictures would show).
    let (s, _) = call(&app, Method::GET, "/discover/collection/9", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // The base title is "not found", so are its relatives.
    let (s, _) = call(
        &app,
        Method::GET,
        "/discover/movie/10/similar",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Another user sees everything.
    let (_, v) = call(&app, Method::GET, "/discover/collection/9", &bob, None).await;
    assert_eq!(v["parts"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn without_the_music_switch_the_rows_an_admin_sorts_name_no_music_and_keep_it_stored() {
    let w = world();
    let (svc, _) = service_with(Mock::default(), None);
    let on = w.app.clone().layer(axum::Extension(svc.clone()));
    let off = crate::common::without_music(&w).layer(axum::Extension(svc));
    let root = w.login("root").await;
    let at = "/admin/discover";
    let patch = |v: &Value| Some(json!({ "sliders": v }));
    let music = |v: &Value| -> Vec<(String, bool)> {
        v["sliders"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| ["newAlbums", "topArtists"].contains(&s["kind"].as_str().unwrap()))
            .map(|s| {
                let kind = s["kind"].as_str().unwrap().to_owned();
                (kind, s["enabled"].as_bool().unwrap())
            })
            .collect()
    };
    let (_, v) = call(&on, Method::GET, at, &root, None).await;
    let mut rows = v["sliders"].clone();
    for s in rows.as_array_mut().unwrap() {
        if s["kind"] == "topArtists" {
            s["enabled"] = json!(false);
        }
    }
    let (s, _) = call(&on, Method::PATCH, at, &root, patch(&rows)).await;
    assert_eq!(s, StatusCode::OK);
    let stored = vec![("newAlbums".to_owned(), true), ("topArtists".into(), false)];

    let (s, v) = call(&off, Method::GET, at, &root, None).await;
    assert_eq!((s, music(&v)), (StatusCode::OK, Vec::new()));
    let mut rows = v["sliders"].clone();
    rows.as_array_mut().unwrap().reverse();
    let (s, v) = call(&off, Method::PATCH, at, &root, patch(&rows)).await;
    assert_eq!((s, &v["sliders"]), (StatusCode::OK, &rows));

    let (_, v) = call(&on, Method::GET, at, &root, None).await;
    assert_eq!(music(&v), stored, "nothing stored is lost");
    assert_eq!(v["sliders"][0], rows[0], "the new order holds");
}

/// The rows of the start page are older than five minutes and TMDB takes 1.5 s: the page comes with
/// what was kept. (The time is printed: it is the before and after of the start page.)
#[tokio::test]
async fn the_home_comes_at_once_with_the_kept_row() {
    use std::sync::atomic::{AtomicI64, Ordering::SeqCst};
    let slow = Mock {
        delay_ms: 1_500,
        ..Mock::default()
    };
    let w = world();
    let now = Arc::new(AtomicI64::new(1_764_633_600_000));
    let clock = Arc::clone(&now);
    let (svc, mock) = service_at(slow, None, Arc::new(move || clock.load(SeqCst)));
    let app = w.app.clone().layer(axum::Extension(svc.clone()));
    let bob = w.login("bob").await;
    call(&app, Method::GET, "/home", &bob, None).await;
    // The three rows a start page asks for are there.
    while svc.tmdb_inflight() > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (_, first) = call(&app, Method::GET, "/home", &bob, None).await;
    let asked = || mock.paths.lock().unwrap().len();
    assert_eq!(asked(), 3);
    now.fetch_add(3_600_000, SeqCst);
    let mut took = Vec::new();
    for _ in 0..5 {
        let t = std::time::Instant::now();
        let (s, h) = call(&app, Method::GET, "/home", &bob, None).await;
        took.push(t.elapsed());
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            h["discover"], first["discover"],
            "the same shape and titles"
        );
        assert!(h["discover"]["rows"][0]["items"].is_array());
    }
    eprintln!("GET /home with an old copy, TMDB takes 1.5 s: {took:?}");
    assert!(took[0] < std::time::Duration::from_millis(700), "{took:?}");
    while svc.tmdb_inflight() > 0 || asked() < 6 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(asked(), 6, "each row was renewed once");
}

/// Nothing is kept yet and TMDB is slow or hangs: the start page comes without titles in its rows,
/// the calls go on behind it, and the next one has them.
#[tokio::test]
async fn the_first_home_does_not_wait_and_the_next_one_has_the_row() {
    use std::time::{Duration, Instant};
    for (delay_ms, comes) in [(1_500, true), (600_000, false)] {
        let slow = Mock {
            delay_ms,
            ..Mock::default()
        };
        let w = world();
        let (svc, mock) = service_with(slow, None);
        let app = w.app.clone().layer(axum::Extension(svc.clone()));
        let bob = w.login("bob").await;
        let t = Instant::now();
        let (s, h) = call(&app, Method::GET, "/home", &bob, None).await;
        let took = t.elapsed();
        assert_eq!(s, StatusCode::OK);
        assert!(took < Duration::from_millis(800), "{delay_ms}: {took:?}");
        // The same rows with their names, only the titles are missing.
        let mut want = golden_rows(Value::Null);
        want["rows"][0].as_object_mut().unwrap().remove("items");
        assert_eq!(h["discover"], want);
        assert_eq!(h["requests"], json!({"canRequest": true, "pending": 0}));
        if !comes {
            continue;
        }
        while svc.tmdb_inflight() > 0 {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "the calls never ended"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let t = Instant::now();
        let (_, h) = call(&app, Method::GET, "/home", &bob, None).await;
        assert!(t.elapsed() < Duration::from_millis(800));
        assert_eq!(h["discover"]["rows"][0]["items"][0]["tmdbId"], 10, "{h}");
        assert_eq!(mock.paths.lock().unwrap().len(), 3, "nobody asked twice");
    }
}

#[tokio::test]
async fn a_row_says_where_it_goes_on_and_a_service_narrows_it() {
    let services = json!({"results": [{"provider_id": 8, "provider_name": "Netflix", "logo_path": "/n.jpg", "display_priorities": {"DE": 0}}]});
    let page = json!({"total_pages": 3, "results": [{"id": 10, "title": "Film A"}]});
    let (w, app, _) = rig_with(
        Mock {
            answers: vec![
                ("watch/providers/movie".into(), services),
                ("watch/providers/tv".into(), json!({"results": []})),
                ("discover/movie".into(), page),
            ],
            ..Mock::default()
        },
        false,
    );
    let alice = w.login("alice").await;
    let get = |uri: &'static str| call(&app, Method::GET, uri, &alice, None);
    let (s, v) = get("/discover/services").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({"region": "DE", "services": [{"id": 8, "name": "Netflix", "logo": "/n.jpg"}]})
    );
    let (s, v) = get("/discover/rows/popular-movie?service=8").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["nextPage"], 2);
    assert_eq!(v["items"][0]["title"], "Film A");
    // The edition says what came before: Film A does not come again.
    let edition = v["edition"].as_i64().expect("an edition");
    let next = format!("/discover/rows/popular-movie?service=8&page=2&edition={edition}");
    let (s, v) = call(&app, Method::GET, &next, &alice, None).await;
    assert_eq!((s, &v["items"]), (StatusCode::OK, &json!([])), "{v}");
    assert_eq!(v["edition"], edition);
    let (_, v) = get("/discover/rows/popular-movie?service=8&page=2").await;
    assert_eq!(
        v["items"][0]["title"], "Film A",
        "nothing is known of before"
    );
    // The mock has nothing about the end of trending: then there is none to go to.
    let (_, v) = get("/discover/rows/trending").await;
    assert!(v.get("nextPage").is_none());
    for uri in [
        "/discover/rows/trending?service=8",
        "/discover/rows/recentlyAdded?service=8",
        "/discover/rows/popular-movie?service=0",
    ] {
        assert_eq!(get(uri).await.0, StatusCode::BAD_REQUEST, "{uri}");
    }
    let app = app
        .clone()
        .layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    let (s, _) = call(&app, Method::GET, "/discover/services", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a Seerr answers: no services");
}
