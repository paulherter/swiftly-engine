//! Discover rows: every category answers from a mock TMDB (never the real one), the cache and the
//! shared TMDB budget behave, and the admin's order and switches decide what a user sees.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_db::Store;
use engine_domain::requests::{DiscoverCard, RequestKind, RequestState, TitleDetail};
use engine_domain::{EngineError, Event, EventSink, Id, Policy};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{
    Actor, ItemStatus, NewRequest, Requests, RequestsConfig, RowKind, Slider, status_of,
    validate_sliders,
};
use serde_json::{Value, json};

type Calls = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

#[derive(Clone, Default)]
struct Mock {
    calls: Calls,
    /// Every call fails like TMDB answering 429.
    fail: Arc<Mutex<bool>>,
    delay_ms: u64,
    /// The language the server is set to.
    language: Arc<Mutex<String>>,
    /// The words of the failure instead of "429 Too Many Requests".
    words: Option<&'static str>,
    /// What the ready-made lists (trending, popular, upcoming) hold; empty: they fail.
    films: Arc<Mutex<Vec<i64>>>,
}

impl Mock {
    /// One of the ready-made lists: counted like every call, slow and failing like the raw ones.
    fn list(&self, name: String) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push((name, Vec::new()));
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            let films = self.films.lock().unwrap().clone();
            if films.is_empty() || *self.fail.lock().unwrap() {
                return Err("unused".into());
            }
            Ok(films.into_iter().map(film).collect())
        })
    }
    /// How many calls went to a path that starts like this.
    fn asked(&self, start: &str) -> usize {
        let calls = self.calls.lock().unwrap();
        calls.iter().filter(|(p, _)| p.starts_with(start)).count()
    }
}

fn film(id: i64) -> DiscoverCard {
    DiscoverCard {
        kind: RequestKind::Movie,
        tmdb_id: id,
        title: format!("Film {id}"),
        year: None,
        poster: None,
        overview: None,
        rating: None,
        release_date: None,
    }
}

impl DiscoverSource for Mock {
    fn language(&self) -> String {
        self.language.lock().unwrap().clone()
    }
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("unused".into()) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        self.list("trending".into())
    }
    fn popular(&self, k: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        self.list(format!("popular-{}", k.as_str()))
    }
    fn upcoming(&self, k: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        self.list(format!("upcoming-{}", k.as_str()))
    }
    fn detail(&self, _: RequestKind, _: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async { Err("server error 500".into()) })
    }
    fn raw(&self, path: &str, query: &[(String, String)]) -> DFut<'_, Value> {
        let (path, query) = (path.to_owned(), query.to_vec());
        Box::pin(async move {
            self.calls.lock().unwrap().push((path.clone(), query));
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            if *self.fail.lock().unwrap() {
                return Err(self.words.unwrap_or("429 Too Many Requests").into());
            }
            if let Some(id) = path.strip_prefix("movie/") {
                // Film 10 is rated 16, film 12 has no rating at all.
                let cert = if id == "10" {
                    json!([{"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]}])
                } else {
                    json!([])
                };
                return Ok(json!({"release_dates": {"results": cert}}));
            }
            if path.starts_with("tv/") {
                return Ok(
                    json!({"content_ratings": {"results": [{"iso_3166_1": "DE", "rating": "6"}]}}),
                );
            }
            let tv = path.ends_with("/tv");
            let mixed = path.starts_with("trending");
            let mut a = if tv {
                json!({"id": 11, "name": "Show A", "first_air_date": "2021-03-04", "poster_path": "/a.jpg", "backdrop_path": "/ab.jpg"})
            } else {
                json!({"id": 10, "title": "Film A", "release_date": "2020-05-01", "poster_path": "/a.jpg", "backdrop_path": "/ab.jpg"})
            };
            if mixed {
                a["media_type"] = json!("movie");
            }
            Ok(
                json!({"results": [a, {"id": 99, "media_type": "person", "name": "Someone"}, {"id": 5}]}),
            )
        })
    }
}

struct Sink;
impl EventSink for Sink {
    fn emit(&self, _: Event) {}
}

struct Rig {
    svc: Requests,
    store: Store,
    mock: Mock,
    now: Arc<Mutex<i64>>,
    admin: Actor,
}

fn rig_with(mock: Mock) -> Rig {
    let store = Store::new();
    let now = Arc::new(Mutex::new(1_764_633_600_000_i64));
    let clock = Arc::clone(&now);
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(Sink),
        clock: Arc::new(move || *clock.lock().unwrap()),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(mock.clone())),
    });
    Rig {
        svc,
        store,
        mock,
        now,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
    }
}

fn rig() -> Rig {
    rig_with(Mock::default())
}

fn slider(kind: RowKind, media: Option<RequestKind>, data: Option<&str>) -> Slider {
    Slider {
        kind,
        media,
        data: data.map(str::to_owned),
        title: Some("Row".into()),
        enabled: true,
    }
}

fn q(c: &(String, Vec<(String, String)>), key: &str) -> Option<String> {
    c.1.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

#[tokio::test]
async fn every_category_asks_tmdb_the_way_seerr_does_and_answers() {
    use RequestKind::{Movie, Tv};
    let r = rig();
    let cases = [
        (
            slider(RowKind::Trending, None, None),
            "trending/all/week",
            None,
        ),
        (
            slider(RowKind::Popular, Some(Movie), None),
            "discover/movie",
            Some(("sort_by", "popularity.desc")),
        ),
        (
            slider(RowKind::Popular, Some(Tv), None),
            "discover/tv",
            Some(("sort_by", "popularity.desc")),
        ),
        (
            slider(RowKind::Upcoming, Some(Movie), None),
            "discover/movie",
            Some(("primary_release_date.gte", "2025-12-02")),
        ),
        (
            slider(RowKind::Upcoming, Some(Tv), None),
            "discover/tv",
            Some(("first_air_date.gte", "2025-12-02")),
        ),
        (
            slider(RowKind::Genre, Some(Movie), Some("28")),
            "discover/movie",
            Some(("with_genres", "28")),
        ),
        (
            slider(RowKind::Genre, Some(Tv), Some("18")),
            "discover/tv",
            Some(("with_genres", "18")),
        ),
        (
            slider(RowKind::Studio, None, Some("420")),
            "discover/movie",
            Some(("with_companies", "420")),
        ),
        (
            slider(RowKind::Network, None, Some("213")),
            "discover/tv",
            Some(("with_networks", "213")),
        ),
        (
            slider(RowKind::Keyword, None, Some("9715")),
            "discover/movie",
            Some(("with_keywords", "9715")),
        ),
        (
            slider(RowKind::Language, Some(Movie), Some("ja")),
            "discover/movie",
            Some(("with_original_language", "ja")),
        ),
        (
            slider(RowKind::Language, Some(Tv), Some("ko")),
            "discover/tv",
            Some(("with_original_language", "ko")),
        ),
    ];
    let list = validate_sliders(cases.iter().map(|c| c.0.clone()).collect()).unwrap();
    r.svc
        .set_discover_settings(&r.admin, None, Some(list.clone()))
        .unwrap();
    for (s, (_, path, param)) in list.iter().zip(&cases) {
        let before = r.mock.calls.lock().unwrap().len();
        let items = r
            .svc
            .row_items(&r.admin, &Policy::default(), s, 1)
            .await
            .unwrap();
        assert_eq!(
            items.len(),
            1,
            "{}: people and id-only entries are dropped",
            s.id()
        );
        assert_eq!(items[0].status, ItemStatus::None);
        assert_eq!(items[0].backdrop.as_deref(), Some("/ab.jpg"));
        let calls = r.mock.calls.lock().unwrap();
        let c = &calls[before];
        assert_eq!(c.0, *path, "{}", s.id());
        if let Some((k, v)) = param {
            assert_eq!(q(c, k).as_deref(), Some(*v), "{}", s.id());
        }
    }
    // TV rows give shows, the others films.
    let tv = r
        .svc
        .row_items(&r.admin, &Policy::default(), &list[2], 1)
        .await
        .unwrap();
    assert_eq!(
        (tv[0].kind, tv[0].title.as_str(), tv[0].year),
        (Tv, "Show A", Some(2021))
    );
}

#[tokio::test]
async fn recently_requested_lists_requests_and_marks_their_state() {
    let r = rig();
    let u = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    let opolicy = policy.clone();
    let uid = u.id;
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, 'u2', ?2, '{}', 0)",
                    rusqlite::params![uid.as_bytes().to_vec(), policy],
                )
                .map(|_| ())
                .map_err(|e| EngineError::Io(e.to_string()))
        })
        .unwrap();
    r.svc
        .set_rights(
            &r.admin,
            Some(u.id),
            // The default rights include the plain request right.
            &engine_domain::requests::RequestRights::default(),
        )
        .unwrap();
    let made = r
        .svc
        .create(
            &u,
            NewRequest {
                kind: Some(RequestKind::Movie),
                tmdb_id: 603,
                title: "The Matrix".into(),
                year: Some(1999),
                ..NewRequest::default()
            },
        )
        .unwrap();
    let row = slider(RowKind::RecentlyRequested, None, None);
    let items = r
        .svc
        .row_items(&u, &Policy::default(), &row, 1)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].tmdb_id, 603);
    assert_eq!(items[0].status, status_of(false, Some(made.state)));
    // Normal users see the requests of others by default; without the view right
    // another user sees none of it; the admin sees it.
    let other = Actor {
        id: Id::from_bytes([3; 16]),
        admin: false,
    };
    assert_eq!(
        r.svc
            .row_items(&other, &Policy::default(), &row, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    let oid = other.id;
    r.store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, 'u3', ?2, '{}', 0)",
                    rusqlite::params![oid.as_bytes().to_vec(), opolicy],
                )
                .map(|_| ())
                .map_err(|e| EngineError::Io(e.to_string()))
        })
        .unwrap();
    let mut no_view = engine_domain::requests::RequestRights::default();
    no_view.revoke(engine_domain::requests::RequestPerm::REQUEST_VIEW);
    r.svc
        .set_rights(&r.admin, Some(other.id), &no_view)
        .unwrap();
    assert!(
        r.svc
            .row_items(&other, &Policy::default(), &row, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &row, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        r.mock.calls.lock().unwrap().len(),
        0,
        "no TMDB call for this row"
    );
    // The library row is filled by the server layer, not here.
    let lib = slider(RowKind::RecentlyAdded, None, None);
    assert!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &lib, 1)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_second_call_comes_from_the_cache_and_is_counted() {
    let r = rig();
    let s = slider(RowKind::Trending, None, None);
    r.svc
        .row_items(&r.admin, &Policy::default(), &s, 1)
        .await
        .unwrap();
    r.svc
        .row_items(&r.admin, &Policy::default(), &s, 1)
        .await
        .unwrap();
    r.svc
        .row_items(&r.admin, &Policy::default(), &s, 1)
        .await
        .unwrap();
    let st = r.svc.tmdb_stats();
    assert_eq!((st.fetches, st.hits, st.stale), (1, 2, 0));
    assert_eq!(r.mock.calls.lock().unwrap().len(), 1);
    // Another page is another call; after the cache time the row is fetched again.
    r.svc
        .row_items(&r.admin, &Policy::default(), &s, 2)
        .await
        .unwrap();
    assert_eq!(r.svc.tmdb_stats().fetches, 2);
    *r.now.lock().unwrap() += 301_000;
    r.svc
        .row_items(&r.admin, &Policy::default(), &s, 1)
        .await
        .unwrap();
    until(|| r.svc.tmdb_stats().fetches == 3).await;
}

#[tokio::test]
async fn another_language_of_the_server_is_not_answered_from_the_cache() {
    let r = rig();
    let s = slider(RowKind::Trending, None, None);
    let row = || async {
        r.svc
            .row_items(&r.admin, &Policy::default(), &s, 1)
            .await
            .unwrap()
    };
    row().await;
    "en".clone_into(&mut r.mock.language.lock().unwrap());
    row().await;
    assert_eq!(r.svc.tmdb_stats().fetches, 2);
    row().await;
    assert_eq!(
        r.svc.tmdb_stats().fetches,
        2,
        "the new language is kept too"
    );
}

#[tokio::test]
async fn equal_calls_at_the_same_time_share_one_tmdb_call() {
    let r = rig_with(Mock {
        delay_ms: 60,
        ..Mock::default()
    });
    let s = slider(RowKind::Popular, Some(RequestKind::Movie), None);
    let rows = futures_join(&r, &s).await;
    assert!(rows.iter().all(|n| *n == 1));
    let st = r.svc.tmdb_stats();
    assert_eq!(st.fetches, 1);
    assert_eq!(r.mock.calls.lock().unwrap().len(), 1);
}

async fn futures_join(r: &Rig, s: &Slider) -> Vec<usize> {
    let mut tasks = Vec::new();
    for _ in 0..6 {
        let (svc, s, a) = (r.svc.clone(), s.clone(), r.admin);
        tasks.push(tokio::spawn(async move {
            svc.row_items(&a, &Policy::default(), &s, 1)
                .await
                .unwrap()
                .len()
        }));
    }
    let mut out = Vec::new();
    for t in tasks {
        out.push(t.await.unwrap());
    }
    out
}

#[tokio::test]
async fn a_failing_tmdb_falls_back_to_the_old_list() {
    let r = rig();
    let s = slider(RowKind::Trending, None, None);
    assert_eq!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &s, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    *r.now.lock().unwrap() += 400_000;
    *r.mock.fail.lock().unwrap() = true;
    let again = r
        .svc
        .row_items(&r.admin, &Policy::default(), &s, 1)
        .await
        .unwrap();
    assert_eq!(again.len(), 1, "the old copy answers while TMDB says 429");
    assert_eq!(r.svc.tmdb_stats().stale, 1);
    // A row never fetched has no old copy: that is an error, not an empty row.
    let other = slider(RowKind::Popular, Some(RequestKind::Tv), None);
    assert!(matches!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &other, 1)
            .await,
        Err(EngineError::External { .. })
    ));
}

#[tokio::test]
async fn the_shared_budget_stops_calls_over_150_in_ten_seconds() {
    let r = rig();
    // 150 different rows in a row are fine (one admin, so the per-user minute is lifted by
    // using several actors), the 151st is held back.
    let mut busy = 0;
    for i in 0..155u32 {
        let who = Actor {
            id: Id::from_bytes([10 + (i / 20) as u8; 16]),
            admin: true,
        };
        let s = slider(
            RowKind::Genre,
            Some(RequestKind::Movie),
            Some(&format!("{}", 100 + i)),
        );
        match r.svc.row_items(&who, &Policy::default(), &s, 1).await {
            Ok(_) => {}
            Err(EngineError::Busy { .. }) => busy += 1,
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(r.svc.tmdb_stats().fetches, 150);
    assert_eq!(busy, 5);
    // Ten seconds later the budget is back.
    *r.now.lock().unwrap() += 10_001;
    let s = slider(RowKind::Genre, Some(RequestKind::Movie), Some("999"));
    assert!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &s, 1)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn the_admin_decides_which_rows_show_and_in_what_order() {
    use RequestKind::Movie;
    let r = rig();
    let user = Actor {
        id: Id::from_bytes([4; 16]),
        admin: false,
    };
    // Default: nine rows, the home row is on.
    let d = r.svc.discover_settings(&r.admin).unwrap();
    assert!(d.home);
    assert_eq!(d.sliders.len(), 9);
    assert_eq!(d.sliders[0].id(), "trending");
    // Only an admin reads and writes it.
    assert!(matches!(
        r.svc.discover_settings(&user),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(
        r.svc.set_discover_settings(&user, Some(false), None),
        Err(EngineError::Forbidden)
    ));
    // Reorder, switch one off, add a studio row.
    let mut list = d.sliders.clone();
    list.reverse();
    list[2].enabled = false;
    list.push(Slider {
        kind: RowKind::Studio,
        media: None,
        data: Some("420".into()),
        title: Some("Marvel".into()),
        enabled: true,
    });
    let saved = r
        .svc
        .set_discover_settings(&r.admin, Some(false), Some(list))
        .unwrap();
    assert!(!saved.home);
    assert_eq!(
        saved.sliders.last().unwrap().media,
        Some(Movie),
        "a studio is a movie row"
    );
    let shown: Vec<String> = r
        .svc
        .enabled_sliders(&r.admin)
        .unwrap()
        .iter()
        .map(Slider::id)
        .collect();
    assert_eq!(shown[0], "topArtists");
    assert_eq!(shown[1], "newAlbums");
    assert!(!shown.contains(&"recentlyAdded".to_owned()));
    assert_eq!(shown.last().unwrap(), "studio-movie-420");
    // A row that is off, or does not exist, is "not found"; no free-form TMDB queries.
    assert!(matches!(
        r.svc.slider(&r.admin, "recentlyAdded"),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.svc.slider(&r.admin, "genre-movie-1"),
        Err(EngineError::NotFound)
    ));
    assert!(r.svc.slider(&r.admin, "studio-movie-420").is_ok());
}

#[test]
fn bad_row_lists_are_refused() {
    let ok = slider(RowKind::Trending, None, None);
    let mut bad = vec![
        slider(RowKind::Popular, None, None),
        slider(RowKind::Genre, Some(RequestKind::Tv), Some("abc")),
        slider(RowKind::Language, Some(RequestKind::Tv), Some("JA")),
        slider(RowKind::Trending, Some(RequestKind::Tv), None),
        slider(RowKind::Studio, Some(RequestKind::Tv), Some("1")),
        slider(RowKind::Network, None, Some("12345678901")),
    ];
    for s in bad.drain(..) {
        assert!(validate_sliders(vec![s.clone()]).is_err(), "{}", s.id());
    }
    assert!(
        validate_sliders(vec![ok.clone(), ok.clone()]).is_err(),
        "twice"
    );
    let mut t = ok.clone();
    t.title = Some(" ".into());
    assert!(validate_sliders(vec![t]).is_err());
    assert!(validate_sliders(vec![ok; 1]).is_ok());
    let many: Vec<Slider> = (0..31)
        .map(|i| slider(RowKind::Keyword, None, Some(&i.to_string())))
        .collect();
    assert!(validate_sliders(many).is_err());
}

#[test]
fn the_mark_of_a_tile_follows_one_rule() {
    use RequestState::*;
    let cases = [
        (false, None, ItemStatus::None),
        (true, None, ItemStatus::Available),
        (false, Some(Pending), ItemStatus::Pending),
        (false, Some(Approved), ItemStatus::Requested),
        (false, Some(Processing), ItemStatus::Requested),
        (false, Some(PartiallyAvailable), ItemStatus::Partial),
        (true, Some(PartiallyAvailable), ItemStatus::Partial),
        (false, Some(Available), ItemStatus::Available),
        (true, Some(Processing), ItemStatus::Available),
        (false, Some(Declined), ItemStatus::None),
        (false, Some(Failed), ItemStatus::None),
    ];
    for (lib, st, want) in cases {
        assert_eq!(status_of(lib, st), want, "{lib} {st:?}");
    }
}

fn limited(age: &str) -> Policy {
    Policy {
        parental_rating: Some(age.to_owned()),
        ..Policy::default()
    }
}

#[tokio::test]
async fn an_age_limit_hides_rows_titles_above_it_and_titles_without_a_rating() {
    let r = rig();
    let movies = slider(RowKind::Popular, Some(RequestKind::Movie), None);
    let shows = slider(RowKind::Popular, Some(RequestKind::Tv), None);
    // Film 10 is rated 16: hidden for a limit of 12, shown for 16 and for nobody limited.
    assert!(
        r.svc
            .row_items(&r.admin, &limited("12"), &movies, 1)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        r.svc
            .row_items(&r.admin, &limited("16"), &movies, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        r.svc
            .row_items(&r.admin, &Policy::default(), &movies, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    // The show is rated 6.
    assert_eq!(
        r.svc
            .row_items(&r.admin, &limited("12"), &shows, 1)
            .await
            .unwrap()
            .len(),
        1
    );
    // The same rule for the lists of search, trending and the rest.
    let marked = |id: i64| engine_requests::Marked {
        card: DiscoverCard {
            kind: RequestKind::Movie,
            tmdb_id: id,
            title: "x".into(),
            year: None,
            poster: None,
            overview: None,
            rating: None,
            release_date: None,
        },
        in_library: false,
        on_watchlist: false,
        request: None,
    };
    let kept = r
        .svc
        .filter_marked(&limited("12"), vec![marked(10), marked(12)])
        .await;
    assert!(
        kept.is_empty(),
        "above the limit and unknown are both hidden"
    );
    assert_eq!(
        r.svc
            .filter_marked(&Policy::default(), vec![marked(10), marked(12)])
            .await
            .len(),
        2
    );
}

#[tokio::test]
async fn a_failed_call_is_not_repeated_at_once_and_a_dropped_call_leaves_nothing_behind() {
    let r = rig_with(Mock {
        delay_ms: 200,
        ..Mock::default()
    });
    let s = slider(RowKind::Trending, None, None);
    // A caller that gives up leaves no entry in the in-flight table.
    let gone = tokio::time::timeout(
        Duration::from_millis(20),
        r.svc.row_items(&r.admin, &Policy::default(), &s, 1),
    )
    .await;
    assert!(gone.is_err());
    assert_eq!(r.svc.tmdb_inflight(), 0);
    // After a failure without an old copy the next calls within the wait do not reach TMDB.
    let r = rig();
    *r.mock.fail.lock().unwrap() = true;
    let p = Policy::default();
    assert!(r.svc.row_items(&r.admin, &p, &s, 1).await.is_err());
    assert!(r.svc.row_items(&r.admin, &p, &s, 1).await.is_err());
    assert_eq!(r.mock.calls.lock().unwrap().len(), 1);
    *r.now.lock().unwrap() += 61_000;
    assert!(r.svc.row_items(&r.admin, &p, &s, 1).await.is_err());
    assert_eq!(r.mock.calls.lock().unwrap().len(), 2);
}

#[test]
fn default_rows_have_no_stored_title_and_custom_rows_need_one() {
    let r = rig();
    let d = r.svc.discover_settings(&r.admin).unwrap();
    assert!(d.sliders.iter().all(|s| s.title.is_none()));
    let mut g = slider(RowKind::Genre, Some(RequestKind::Tv), Some("18"));
    g.title = None;
    assert!(validate_sliders(vec![g]).is_err());
}

/// Everything logged on this thread while it lives.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn the_log_says_why_a_tmdb_call_failed() {
    let log = Log::default();
    let out = log.clone();
    let _on = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || out.clone())
            .finish(),
    );
    let said = || String::from_utf8(std::mem::take(&mut *log.0.lock().unwrap())).unwrap();
    let r = rig();
    for (kind, title) in [
        (RequestKind::Movie, "movie/779"),
        (RequestKind::Tv, "tv/779"),
    ] {
        assert!(r.svc.detail(&r.admin, kind, 779).await.is_err());
        let line = said();
        assert!(line.contains(title), "{line}");
        assert!(line.contains("server error 500"), "{line}");
    }
    assert!(r.svc.popular(&r.admin, RequestKind::Movie).await.is_err());
    assert!(said().contains("unused"));

    // A rating that could not be read hides the title, also from a person who may see unrated ones.
    *r.mock.fail.lock().unwrap() = true;
    let limited = Policy {
        parental_rating: Some("FSK 12".into()),
        unrated_by_list: true,
        ..Policy::default()
    };
    let open = r
        .svc
        .allowed_flags(&limited, &[(RequestKind::Movie, 779)])
        .await;
    assert_eq!(open, [false]);
    assert!(said().contains("429 Too Many Requests"));
}

/// Lets the work behind an answer run until `done` holds (the clock of the test stands still).
async fn until(done: impl Fn() -> bool) {
    for _ in 0..2_000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("it never came");
}

fn with_ratings(r: &Rig, known: impl IntoIterator<Item = (i64, &'static str)>) -> Requests {
    use engine_domain::requests::TitleRatingRepo;
    for (id, rating) in known {
        TitleRatingRepo::set_rating(&r.store, RequestKind::Movie, id, rating).unwrap();
    }
    r.svc.clone().with_ratings(Arc::new(r.store.clone()))
}

#[tokio::test]
async fn known_age_ratings_answer_without_tmdb_and_only_unknown_ones_are_asked() {
    let r = rig_with(Mock {
        delay_ms: 50,
        ..Mock::default()
    });
    // Three rows of twenty, all known: 2000 is above the limit, the others are within it.
    let svc = with_ratings(
        &r,
        (2_000..2_060).map(|id| (id, if id == 2_000 { "18" } else { "6" })),
    );
    let mut ids: Vec<_> = (2_000..2_060).map(|id| (RequestKind::Movie, id)).collect();
    let open = svc.allowed_flags(&limited("16"), &ids).await;
    assert!(!open[0]);
    assert!(open[1..].iter().all(|o| *o), "{open:?}");
    assert_eq!(r.mock.asked("movie/"), 0, "nobody waited for TMDB");
    // Two unknown ones behind them: 10 is rated 16, for 12 TMDB names no rating.
    ids.extend([(RequestKind::Movie, 10), (RequestKind::Movie, 12)]);
    let open = svc.allowed_flags(&limited("16"), &ids).await;
    assert_eq!(open[60..], [true, false], "unknown stays hidden");
    assert!(!open[0] && open[1..60].iter().all(|o| *o));
    // What was learned is known from now on, also for a stricter limit.
    let one = [(RequestKind::Movie, 10)];
    assert_eq!(svc.allowed_flags(&limited("12"), &one).await, [false]);
    assert_eq!(r.mock.asked("movie/10"), 1);
}

#[tokio::test(start_paused = true)]
async fn when_the_time_is_over_the_answered_age_ratings_count() {
    let r = rig_with(Mock {
        delay_ms: 3_000,
        ..Mock::default()
    });
    let svc = with_ratings(&r, [(1_000, "6")]);
    // Every show is rated 6; two answers fit into the eight seconds. The known film stands last.
    let mut ids: Vec<_> = (1..=5).map(|id| (RequestKind::Tv, id)).collect();
    ids.push((RequestKind::Movie, 1_000));
    let open = svc.allowed_flags(&limited("12"), &ids).await;
    assert_eq!(open, [true, true, false, false, false, true]);
}

#[tokio::test]
async fn a_stored_age_rating_is_renewed_behind_the_answer_once_a_day() {
    let r = rig();
    // TMDB has raised film 10 to 16 since it was stored.
    let svc = with_ratings(&r, [(10, "6")]);
    let one = [(RequestKind::Movie, 10)];
    let kid = limited("12");
    assert_eq!(svc.allowed_flags(&kid, &one).await, [true], "as stored");
    until(|| {
        use engine_domain::requests::TitleRatingRepo;
        let now = TitleRatingRepo::rating(&r.store, RequestKind::Movie, 10).unwrap();
        now.as_deref() == Some("16")
    })
    .await;
    assert_eq!(svc.allowed_flags(&kid, &one).await, [false]);
    // The same day nobody asks again, the day after once.
    *r.now.lock().unwrap() += 23 * 3_600_000;
    assert_eq!(svc.allowed_flags(&kid, &one).await, [false]);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(r.mock.asked("movie/10"), 1);
    *r.now.lock().unwrap() += 2 * 3_600_000;
    for _ in 0..3 {
        assert_eq!(svc.allowed_flags(&kid, &one).await, [false]);
    }
    until(|| r.mock.asked("movie/10") == 2).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(r.mock.asked("movie/10"), 2);
}

#[tokio::test]
async fn after_a_429_the_same_call_rests_for_a_minute() {
    // The second one is how the TMDB client puts it.
    for words in ["429 Too Many Requests", "rate limited or overloaded"] {
        let r = rig_with(Mock {
            words: Some(words),
            ..Mock::default()
        });
        *r.mock.fail.lock().unwrap() = true;
        let s = slider(RowKind::Trending, None, None);
        let p = Policy::default();
        for (later, asked) in [(0, 1), (59_000, 1), (2_000, 2)] {
            *r.now.lock().unwrap() += later;
            assert!(r.svc.row_items(&r.admin, &p, &s, 1).await.is_err());
            assert_eq!(r.mock.asked("trending"), asked, "{words}");
        }
    }
}

/// Trending, popular and upcoming as the page of the requests asks for them.
async fn ready_list(svc: &Requests, a: &Actor, n: usize) -> Result<Vec<i64>, EngineError> {
    let found = match n {
        0 => svc.trending(a).await,
        1 => svc.popular(a, RequestKind::Movie).await,
        _ => svc.upcoming(a, RequestKind::Movie).await,
    };
    Ok(found?.iter().map(|m| m.card.tmdb_id).collect())
}

#[tokio::test]
async fn the_ready_lists_are_kept_like_the_rows_and_survive_a_failing_tmdb() {
    let r = rig();
    *r.mock.films.lock().unwrap() = vec![10, 20];
    for (n, name) in ["trending", "popular-movie", "upcoming-movie"]
        .into_iter()
        .enumerate()
    {
        let list = || ready_list(&r.svc, &r.admin, n);
        assert_eq!(list().await.unwrap(), [10, 20]);
        // Four minutes later nobody asks again, six minutes later somebody does.
        *r.now.lock().unwrap() += 240_000;
        assert_eq!(list().await.unwrap(), [10, 20]);
        assert_eq!(r.mock.asked(name), 1, "{name}");
        *r.now.lock().unwrap() += 120_000;
        *r.mock.fail.lock().unwrap() = true;
        assert_eq!(list().await.unwrap(), [10, 20], "{name}: the last list");
        until(|| r.mock.asked(name) == 2).await;
        until(|| r.svc.tmdb_inflight() == 0).await;
        *r.mock.fail.lock().unwrap() = false;
        // Another language is another list.
        "en".clone_into(&mut r.mock.language.lock().unwrap());
        assert_eq!(list().await.unwrap(), [10, 20]);
        assert_eq!(r.mock.asked(name), 3, "{name}");
        r.mock.language.lock().unwrap().clear();
    }
}

#[tokio::test]
async fn nobody_waits_for_a_ready_list_that_was_there_before() {
    let r = rig_with(Mock {
        delay_ms: 60,
        films: Arc::new(Mutex::new(vec![10])),
        ..Mock::default()
    });
    let list = || ready_list(&r.svc, &r.admin, 0);
    assert_eq!(list().await.unwrap(), [10]);
    *r.mock.films.lock().unwrap() = vec![30];
    *r.now.lock().unwrap() += 360_000;
    assert_eq!(list().await.unwrap(), [10], "the last one, at once");
    until(|| r.mock.asked("trending") == 2 && r.svc.tmdb_inflight() == 0).await;
    assert_eq!(list().await.unwrap(), [30], "renewed behind the answer");
}

#[tokio::test]
async fn the_same_ready_list_at_the_same_time_is_one_call() {
    let r = rig_with(Mock {
        delay_ms: 60,
        films: Arc::new(Mutex::new(vec![10])),
        ..Mock::default()
    });
    let list = || ready_list(&r.svc, &r.admin, 0);
    let (a, b, c) = tokio::join!(list(), list(), list());
    for got in [a, b, c] {
        assert_eq!(got.unwrap(), [10]);
    }
    assert_eq!(r.mock.asked("trending"), 1);
}

#[tokio::test]
async fn nobody_gets_the_list_another_persons_age_limit_left() {
    let r = rig();
    let svc = with_ratings(&r, [(20, "6"), (30, "18")]);
    *r.mock.films.lock().unwrap() = vec![20, 30];
    let seen = |p: Policy| {
        let (svc, a) = (svc.clone(), r.admin);
        async move {
            let all = svc.trending(&a).await.unwrap();
            let left = svc.filter_marked(&p, all).await;
            left.iter().map(|m| m.card.tmdb_id).collect::<Vec<_>>()
        }
    };
    assert_eq!(seen(limited("12")).await, [20]);
    assert_eq!(seen(Policy::default()).await, [20, 30]);
    assert_eq!(seen(limited("12")).await, [20]);
    assert_eq!(r.mock.asked("trending"), 1, "one list for all of them");
}

#[tokio::test(start_paused = true)]
async fn an_old_row_answers_at_once_and_is_renewed_once_behind_it() {
    let r = rig_with(Mock {
        delay_ms: 1_500,
        ..Mock::default()
    });
    let s = slider(RowKind::Trending, None, None);
    let look = |p: Policy| {
        let (svc, a, s) = (r.svc.clone(), r.admin, s.clone());
        async move {
            let t = tokio::time::Instant::now();
            let n = svc.row_items(&a, &p, &s, 1).await.unwrap().len();
            (n, t.elapsed())
        }
    };
    let at_once = Duration::ZERO;
    assert_eq!(look(Policy::default()).await.0, 1, "nothing kept: it waits");
    *r.now.lock().unwrap() += 3_600_000;
    for _ in 0..5 {
        assert_eq!(look(Policy::default()).await, (1, at_once));
    }
    until(|| r.mock.asked("trending") == 2 && r.svc.tmdb_inflight() == 0).await;
    // The renewed copy is a fresh one: nobody asks again.
    assert_eq!(look(Policy::default()).await, (1, at_once));
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(r.mock.asked("trending"), 2);
    // A failing renewal costs the row nothing, and the next look after the rest tries again.
    *r.mock.fail.lock().unwrap() = true;
    for asked in [3, 4] {
        *r.now.lock().unwrap() += 3_600_000;
        assert_eq!(look(Policy::default()).await, (1, at_once));
        until(|| r.mock.asked("trending") == asked && r.svc.tmdb_inflight() == 0).await;
    }
    // With an age limit the titles are looked up once (no store of ratings here), then remembered.
    *r.mock.fail.lock().unwrap() = false;
    assert_eq!(look(limited("16")).await.0, 1);
    *r.now.lock().unwrap() += 3_600_000;
    assert_eq!(look(limited("16")).await, (1, at_once));
    assert_eq!(look(limited("12")).await, (0, at_once));
}
