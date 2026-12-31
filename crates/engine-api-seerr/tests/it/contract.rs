//! Contract of the Seerr-compatible routes: every route the player's `swiftly-seerr` crate calls,
//! with the JSON fields it reads (types.rs, titles.rs, requests.rs, discover.rs, client.rs), over a
//! real database and a faked TMDB. Also the anonymous set (SEC-60 for this adapter).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use engine_api_seerr::{TestPeer, perm};
use engine_core::{Core, CoreConfig, Repos};
use engine_db::Store;
use engine_domain::requests::{ArrKind, DiscoverCard, RequestKind, TitleDetail};
use engine_domain::{Event, EventSink, Id};
use engine_requests::arr::{
    AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, ArrStatus, Fut, Named, QueueItem,
    RootFolder, Tracked,
};
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, ArrInput, Requests, RequestsConfig};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

struct NoSink;
impl EventSink for NoSink {
    fn emit(&self, _: Event) {}
}

/// TMDB answers in TMDB's own snake_case, by path.
struct Tmdb;
impl DiscoverSource for Tmdb {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Ok(vec![]) })
    }
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            Ok(TitleDetail {
                card: DiscoverCard {
                    kind,
                    tmdb_id: id,
                    title: format!("Title {id}"),
                    year: Some(1999),
                    poster: None,
                    overview: None,
                    rating: None,
                    release_date: None,
                },
                tvdb_id: Some(81189),
                anime: false,
                facts: Default::default(),
                page: Default::default(),
                specials: None,
                // The show 1400 has two seasons.
                seasons: (1..=if id == 1400 { 2 } else { 1 })
                    .map(|number| engine_domain::requests::SeasonInfo {
                        number,
                        episodes: 3,
                        total: 3,
                        air_date: None,
                    })
                    .collect(),
            })
        })
    }
    fn raw(&self, path: &str, _: &[(String, String)]) -> DFut<'_, Value> {
        let path = path.to_owned();
        Box::pin(async move {
            let page = |items: Value| json!({"page": 1, "total_pages": 1, "total_results": 2, "results": items});
            let movie = |id: i64| {
                json!({"id": id, "title": format!("Movie {id}"), "release_date": "1999-03-30",
                "poster_path": "/p.jpg", "backdrop_path": "/b.jpg", "overview": "o", "vote_average": 8.1})
            };
            let rated = |age: &str| json!({"results": [{"iso_3166_1": "DE", "release_dates": [{"certification": age}]}]});
            let show = |id: i64| {
                json!({"id": id, "name": format!("Show {id}"), "first_air_date": "2008-01-20",
                "poster_path": "/p.jpg", "overview": "o", "vote_average": 8.9})
            };
            Ok(match path.as_str() {
                "search/multi" => page(json!([
                    {"media_type": "movie", "id": 603, "title": "The Matrix", "release_date": "1999-03-30", "poster_path": "/p.jpg"},
                    {"media_type": "tv", "id": 1399, "name": "Show", "first_air_date": "2008-01-20"},
                    {"media_type": "person", "id": 6384, "name": "Keanu", "profile_path": "/k.jpg", "known_for_department": "Acting"},
                ])),
                "trending/all/week" => {
                    page(json!([{"media_type": "movie", "id": 603, "title": "The Matrix"}]))
                }
                "discover/movie"
                | "movie/upcoming"
                | "movie/603/recommendations"
                | "movie/603/similar" => page(json!([movie(603), movie(604)])),
                "discover/tv" | "tv/on_the_air" | "tv/1399/recommendations" | "tv/1399/similar" => {
                    page(json!([show(1399)]))
                }
                "genre/movie/list" | "genre/tv/list" => {
                    json!({"genres": [{"id": 28, "name": "Action"}]})
                }
                "movie/603" => {
                    json!({"id": 603, "title": "The Matrix", "tagline": "t", "overview": "o",
                    "release_date": "1999-03-30", "genres": [{"id": 28, "name": "Action"}], "runtime": 136,
                    "vote_average": 8.2, "poster_path": "/p.jpg", "backdrop_path": "/b.jpg", "status": "Released",
                    "belongs_to_collection": {"id": 2344, "name": "Matrix Collection", "poster_path": "/c.jpg"},
                    "credits": {"cast": [{"id": 6384, "name": "Keanu", "character": "Neo", "profile_path": "/k.jpg"}]},
                    "external_ids": {"imdb_id": "tt0133093"}, "release_dates": rated("16")})
                }
                "movie/604" => {
                    json!({"id": 604, "title": "Movie 604", "release_dates": rated("6")})
                }
                "tv/1399" => {
                    json!({"id": 1399, "name": "Show", "first_air_date": "2008-01-20", "genres": [],
                    "episode_run_time": [47], "seasons": [
                        {"season_number": 0, "episode_count": 1, "name": "Specials"},
                        {"season_number": 1, "episode_count": 3, "name": "Season 1", "air_date": "2008-01-20"}],
                    "credits": {"cast": []}, "external_ids": {"tvdb_id": 81189}})
                }
                "tv/1399/season/1" => json!({"air_date": "2008-01-20", "episodes": [
                    {"episode_number": 1, "name": "Pilot", "overview": "o", "air_date": "2008-01-20", "runtime": 58, "still_path": "/s.jpg"}]}),
                "person/6384" => {
                    json!({"id": 6384, "name": "Keanu", "biography": "b", "birthday": "1964-09-02",
                    "place_of_birth": "Beirut", "profile_path": "/k.jpg", "known_for_department": "Acting"})
                }
                "person/6384/combined_credits" => json!({"cast": [
                    {"media_type": "movie", "id": 603, "title": "The Matrix", "release_date": "1999-03-30"}], "crew": []}),
                "collection/2344" => {
                    json!({"id": 2344, "name": "Matrix Collection", "overview": "o",
                    "poster_path": "/c.jpg", "backdrop_path": "/b.jpg", "parts": [movie(603)]})
                }
                other => return Err(format!("no fake for {other}")),
            })
        })
    }
}

/// How Radarr takes a film: "ok", "refuse" (400) or "silent" (no answer ever).
type Mode = Arc<std::sync::Mutex<&'static str>>;

struct FakeArr(Mode);
struct Api(Mode);
impl ArrApi for Api {
    fn status(&self) -> Fut<'_, ArrStatus> {
        Box::pin(async {
            Ok(ArrStatus {
                app: "Radarr".into(),
                version: "5".into(),
            })
        })
    }
    fn profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async {
            Ok(vec![Named {
                id: 4,
                name: "HD".into(),
            }])
        })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        Box::pin(async {
            Ok(vec![RootFolder {
                id: 1,
                path: "/media".into(),
                free_space: None,
            }])
        })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async {
            Ok(vec![Named {
                id: 2,
                name: "kids".into(),
            }])
        })
    }
    fn add_movie(&self, _: &AddMovie) -> Fut<'_, i64> {
        let mode = *self.0.lock().unwrap();
        Box::pin(async move {
            match mode {
                "refuse" => Err(ArrError::Http(400, "Path is invalid".into())),
                "silent" => std::future::pending().await,
                _ => Ok(42),
            }
        })
    }
    fn add_series(&self, _: &AddSeries) -> Fut<'_, i64> {
        Box::pin(async { Ok(9) })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueItem>> {
        Box::pin(async { Ok(QUEUE.lock().unwrap().clone()) })
    }
}
/// What the fake service's queue holds; only `download_status_*` tests fill it (one at a time).
static QUEUE: std::sync::Mutex<Vec<QueueItem>> = std::sync::Mutex::new(Vec::new());
impl ArrConnector for FakeArr {
    fn connect(
        &self,
        _: &engine_domain::requests::ArrService,
        _: &str,
    ) -> Result<Box<dyn ArrApi>, ArrError> {
        Ok(Box::new(Api(Arc::clone(&self.0))))
    }
}

pub(crate) struct Rig {
    svc: Requests,
    pub(crate) app: Router,
    store: Store,
    core: Core,
    radarr: Mode,
}

pub(crate) fn rig() -> Rig {
    let radarr = Mode::new(std::sync::Mutex::new("ok"));
    let store = Store::new();
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    core.create_first_admin("admin", "password-1").unwrap();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(FakeArr(Arc::clone(&radarr))),
        discover: Some(Arc::new(Tmdb)),
    })
    .with_issues(Arc::new(store.clone()))
    .with_ratings(Arc::new(store.clone()));
    let admin = Actor {
        id: store_admin(&core),
        admin: true,
    };
    svc.arr_create(
        &admin,
        ArrInput {
            kind: ArrKind::Radarr,
            name: "Radarr".into(),
            url: "http://192.168.1.5:7878".into(),
            api_key: Some("radarr-key-123456".into()),
            profile_id: Some(4),
            root_folder: Some("/media".into()),
            is_4k: false,
            is_default: true,
            tags: vec![],
            series_type: None,
            minimum_availability: None,
            extras: Default::default(),
        },
    )
    .unwrap();
    Rig {
        app: engine_api_seerr::router(core.clone(), svc.clone()),
        svc,
        store,
        core,
        radarr,
    }
}

fn store_admin(core: &Core) -> Id {
    core.public_users(true)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .id
}

pub(crate) async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let req = if let Some(j) = body {
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(j.to_string()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let mut req = req;
    req.extensions_mut()
        .insert(TestPeer(IpAddr::from([127, 0, 0, 1])));
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub(crate) async fn login(app: &Router, name: &str, pw: &str) -> String {
    let (s, h, _) = call(
        app,
        "POST",
        "/auth/jellyfin",
        None,
        Some(json!({"username": name, "password": pw})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let sc = h.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    // The player's `cookie_from_header`: a name with "sid", a value, cut at ';'.
    let first = sc.split(';').next().unwrap();
    assert!(
        first.starts_with("connect.sid=") && !first.ends_with('='),
        "{sc}"
    );
    assert!(sc.contains("HttpOnly") && sc.contains("SameSite=Lax"));
    first.to_owned()
}

fn is_page(v: &Value) {
    for k in ["page", "totalPages", "totalResults"] {
        assert!(v[k].is_i64() || v[k].is_u64(), "{k} in {v}");
    }
    assert!(v["results"].is_array());
}

#[tokio::test]
async fn anonymous_set_is_the_fixed_list() {
    const ANON: &[&str] = &[
        "/auth/jellyfin",
        "/auth/local",
        "/settings/public",
        "/status",
    ];
    let r = rig();
    for (path, methods) in engine_api_seerr::route_table() {
        let uri = path
            .replace("{id}", "1")
            .replace("{season}", "1")
            .replace("{lang}", "en");
        for m in methods {
            let body = (*m == "POST" || *m == "PUT").then(|| json!({}));
            let (s, _, _) = call(&r.app, m, &uri, None, body).await;
            if ANON.contains(&path) {
                assert_ne!(s, StatusCode::FORBIDDEN, "{m} {path}");
            } else {
                assert_eq!(s, StatusCode::FORBIDDEN, "{m} {path} must need a session");
            }
        }
    }
    // A forged cookie is not a session.
    let (s, _, _) = call(&r.app, "GET", "/auth/me", Some("connect.sid=nope"), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn login_me_logout_and_permissions() {
    let r = rig();
    let (s, _, _) = call(
        &r.app,
        "POST",
        "/auth/jellyfin",
        None,
        Some(json!({"username": "admin", "password": "wrong"})),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let c = login(&r.app, "admin", "password-1").await;
    let (s, _, me) = call(&r.app, "GET", "/auth/me", Some(&c), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(me["id"].as_i64().unwrap() > 0);
    assert_eq!(me["displayName"], "admin");
    assert_eq!(me["username"], "admin");
    assert_eq!(
        me["permissions"].as_i64().unwrap() & perm::ADMIN,
        perm::ADMIN
    );
    assert!(me["requestCount"].is_i64());
    // auth/local takes the same account.
    let (s, _, _) = call(
        &r.app,
        "POST",
        "/auth/local",
        None,
        Some(json!({"email": "admin", "password": "password-1"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = call(&r.app, "POST", "/auth/logout", Some(&c), None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _, _) = call(&r.app, "GET", "/auth/me", Some(&c), None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "the session is gone after logout");
}

#[tokio::test]
async fn every_route_the_player_calls_with_the_fields_it_reads() {
    let r = rig();
    let c = login(&r.app, "admin", "password-1").await;
    let g = |p: &'static str| {
        let (app, c) = (r.app.clone(), c.clone());
        async move { call(&app, "GET", p, Some(&c), None).await }
    };

    // `GET status` is how the player learns a Seerr answers here: anonymous, with a `version`
    let (s, _, v) = call(&r.app, "GET", "/status", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["version"].as_str().is_some_and(|t| !t.is_empty()), "{v}");

    // settings
    let (s, _, v) = call(&r.app, "GET", "/settings/public", None, None).await;
    assert_eq!(s, StatusCode::OK);
    for k in [
        "applicationTitle",
        "movie4kEnabled",
        "series4kEnabled",
        "partialRequestsEnabled",
        "mediaServerType",
    ] {
        assert!(!v[k].is_null(), "{k}");
    }
    let (_, _, v) = g("/settings/discover").await;
    let rows = v.as_array().unwrap();
    assert!(rows.iter().all(|x| x["id"].is_i64()
        && x["type"].is_i64()
        && x["enabled"] == true
        && x["title"].is_string()));

    // search: titles and people
    let (s, _, v) = g("/search?query=matrix&page=1").await;
    assert_eq!(s, StatusCode::OK);
    is_page(&v);
    assert_eq!(v["results"][0]["mediaType"], "movie");
    assert_eq!(v["results"][0]["title"], "The Matrix");
    assert_eq!(v["results"][0]["posterPath"], "/p.jpg");
    assert_eq!(v["results"][0]["releaseDate"], "1999-03-30");
    assert_eq!(v["results"][1]["firstAirDate"], "2008-01-20");
    assert_eq!(v["results"][2]["profilePath"], "/k.jpg");
    assert_eq!(v["results"][2]["knownForDepartment"], "Acting");
    assert_eq!(g("/search?query=").await.0, StatusCode::BAD_REQUEST);

    // discover
    for p in [
        "/discover/trending",
        "/discover/movies",
        "/discover/tv",
        "/discover/movies/upcoming",
        "/discover/tv/upcoming",
        "/discover/movies/genre/28",
        "/discover/tv/genre/18",
        "/discover/movies/studio/420",
        "/discover/tv/network/49",
        "/discover/movies/language/ja",
        "/discover/tv/language/ko",
        "/discover/keyword/9715/movies",
    ] {
        let p: &'static str = Box::leak(format!("{p}?page=1").into_boxed_str());
        let (s, _, v) = g(p).await;
        // The fake only knows the plain lists; filtered ones may be refused by the fake, never 403/404.
        assert!(
            s == StatusCode::OK || s == StatusCode::BAD_GATEWAY,
            "{p} -> {s}"
        );
        if s == StatusCode::OK {
            is_page(&v);
        }
    }
    let (s, _, v) = g("/discover/genreslider/movie").await;
    assert_eq!(s, StatusCode::OK);
    assert!(v[0]["id"].is_i64() && v[0]["name"].is_string() && v[0]["backdrops"].is_array());
    assert_eq!(
        g("/discover/movies/language/EN").await.0,
        StatusCode::BAD_REQUEST
    );

    // titles
    let (s, _, v) = g("/movie/603").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["title"], "The Matrix");
    assert_eq!(v["genres"][0]["name"], "Action");
    assert_eq!(v["credits"]["cast"][0]["profilePath"], "/k.jpg");
    assert_eq!(v["belongsToCollection"]["id"], 2344);
    assert_eq!(v["voteAverage"], 8.2);
    let (_, _, v) = g("/tv/1399").await;
    assert_eq!(v["seasons"][1]["seasonNumber"], 1);
    assert_eq!(v["seasons"][1]["episodeCount"], 3);
    assert_eq!(v["episodeRunTime"][0], 47);
    let (_, _, v) = g("/tv/1399/season/1").await;
    assert_eq!(v["airDate"], "2008-01-20");
    assert_eq!(v["episodes"][0]["episodeNumber"], 1);
    assert_eq!(v["episodes"][0]["stillPath"], "/s.jpg");
    for p in [
        "/movie/603/recommendations",
        "/movie/603/similar",
        "/tv/1399/recommendations",
        "/tv/1399/similar",
    ] {
        let (s, _, v) = g(p).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        is_page(&v);
        assert!(v["results"][0]["mediaType"].is_string());
    }
    let (_, _, v) = g("/person/6384").await;
    assert_eq!(v["placeOfBirth"], "Beirut");
    assert_eq!(v["knownForDepartment"], "Acting");
    let (_, _, v) = g("/person/6384/combined_credits").await;
    assert_eq!(v["cast"][0]["mediaType"], "movie");
    assert!(v["crew"].is_array());
    let (_, _, v) = g("/collection/2344").await;
    assert_eq!(v["parts"][0]["id"], 603);
    assert_eq!(v["parts"][0]["mediaType"], "movie");
    assert_eq!(g("/movie/0").await.0, StatusCode::NOT_FOUND);
    // The key is never in an answer.
    assert!(!v.to_string().contains("api_key"));

    // services (admin)
    let (s, _, v) = g("/service/radarr").await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        v[0]["id"].is_i64()
            && v[0]["name"] == "Radarr"
            && v[0]["isDefault"] == true
            && v[0]["is4k"] == false
    );
    let sid = v[0]["id"].as_i64().unwrap();
    let p: &'static str = Box::leak(format!("/service/radarr/{sid}").into_boxed_str());
    let (s, _, v) = g(p).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["profiles"][0]["name"], "HD");
    assert_eq!(v["rootFolders"][0]["path"], "/media");
    assert_eq!(v["tags"][0]["label"], "kids");
    assert_eq!(g("/service/sonarr").await.0, StatusCode::OK);

    // issues: empty
    let (_, _, v) = g("/issue?take=20&skip=0").await;
    assert_eq!(v["results"].as_array().unwrap().len(), 0);
    let (_, _, v) = g("/issue/count").await;
    assert_eq!(v["total"], 0);
    assert_eq!(g("/issue/1").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        call(&r.app, "POST", "/issue", Some(&c), Some(json!({})))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(g("/nothing/here").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn requests_flow_status_quota_and_rights() {
    let r = rig();
    let admin = login(&r.app, "admin", "password-1").await;
    // Library: The Matrix (603) is in the library.
    let item = Id::from_bytes(rand::random());
    r.store.db().write_blocking(move |tx| {
        let c = tx.conn();
        let (ib, lb, db) = (item.as_bytes().to_vec(), Id::from_bytes([200; 16]).as_bytes().to_vec(), Id::from_bytes([201; 16]).as_bytes().to_vec());
        c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies','[]',0,'idle')", rusqlite::params![lb]).unwrap();
        c.execute("INSERT INTO dir(id,library_id,path,seen_at) VALUES (?1,?2,'/d',0)", rusqlite::params![db, lb]).unwrap();
        c.execute("INSERT INTO item(id,library_id,kind,parent_id,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) VALUES (?1,?2,'movie',NULL,'m603','m603','m603','m603','high',0,0)", rusqlite::params![ib, lb]).unwrap();
        c.execute("INSERT INTO provider_ref(item_id,provider,external_id) VALUES (?1,'tmdb','603')", rusqlite::params![ib]).unwrap();
        c.execute("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) VALUES (?1,?2,'m603',1,1,'video',?3)", rusqlite::params![Id::from_bytes(rand::random()).as_bytes().to_vec(), db, ib]).unwrap();
        Ok(())
    }).unwrap();
    let (_, _, v) = call(&r.app, "GET", "/movie/603", Some(&admin), None).await;
    assert_eq!(v["mediaInfo"]["status"], 5, "in the library = available");
    assert_eq!(v["mediaInfo"]["tmdbId"], 603);
    assert!(v["mediaInfo"]["id"].as_i64().unwrap() > 0);
    let (_, _, v) = call(&r.app, "GET", "/search?query=matrix", Some(&admin), None).await;
    assert_eq!(v["results"][0]["mediaInfo"]["status"], 5);
    assert!(
        v["results"][1]["mediaInfo"].is_null(),
        "unknown show carries no mediaInfo"
    );

    // Create a series request (admin = auto-approved), as the player sends it.
    let (s, _, row) = call(
        &r.app,
        "POST",
        "/request",
        Some(&admin),
        Some(json!({"mediaType": "tv", "mediaId": 1399, "seasons": "all"})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let rid = row["id"].as_i64().unwrap();
    assert!(rid > 0);
    assert!([1, 2].contains(&row["status"].as_i64().unwrap()));
    assert_eq!(row["type"], "tv");
    assert_eq!(row["media"]["tmdbId"], 1399);
    assert_eq!(row["media"]["mediaType"], "tv");
    assert!(row["media"]["status"].as_i64().unwrap() >= 2);
    assert_eq!(row["seasons"][0]["seasonNumber"], 1);
    assert!(row["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(row["requestedBy"]["displayName"], "admin");

    // The title page now shows the request.
    let (_, _, v) = call(&r.app, "GET", "/tv/1399", Some(&admin), None).await;
    assert!(v["mediaInfo"]["status"].as_i64().unwrap() >= 2);
    assert_eq!(v["mediaInfo"]["requests"][0]["id"], rid);

    // list, count, get
    let (_, _, v) = call(
        &r.app,
        "GET",
        "/request?take=20&skip=0&filter=all&sort=added&sortDirection=desc",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(v["pageInfo"]["results"], 1);
    assert_eq!(v["pageInfo"]["page"], 1);
    assert_eq!(v["results"][0]["id"], rid);
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["total"], 1);
    assert_eq!(v["tv"], 1);
    assert_eq!(v["movie"], 0);
    let p = format!("/request/{rid}");
    let (s, _, v) = call(&r.app, "GET", &p, Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["id"], rid);

    // quota
    let (_, _, me) = call(&r.app, "GET", "/auth/me", Some(&admin), None).await;
    let uid = me["id"].as_i64().unwrap();
    let (s, _, q) = call(
        &r.app,
        "GET",
        &format!("/user/{uid}/quota"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(q["tv"]["used"], 1);
    assert!(q["movie"]["limit"].is_null(), "the admin has no limit");
    assert_eq!(q["movie"]["restricted"], false);
    assert_eq!(
        call(&r.app, "GET", "/user/999/quota", Some(&admin), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    // decline, approve (state moves), withdraw
    let (s, _, v) = call(&r.app, "POST", &format!("{p}/decline"), Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["status"], 3);
    assert_eq!(
        call(&r.app, "DELETE", &p, Some(&admin), None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&r.app, "GET", &p, Some(&admin), None).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, _, v) = call(
        &r.app,
        "POST",
        "/request",
        Some(&admin),
        Some(json!({"mediaType": "movie", "mediaId": 700})),
    )
    .await;
    let mid = v["media"]["id"].as_i64().unwrap();
    assert_eq!(
        call(
            &r.app,
            "DELETE",
            &format!("/media/{mid}"),
            Some(&admin),
            None
        )
        .await
        .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(
            &r.app,
            "DELETE",
            &format!("/media/{mid}/file"),
            Some(&admin),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["total"], 0);
    // Bad input is a 400, not a crash.
    assert_eq!(
        call(
            &r.app,
            "POST",
            "/request",
            Some(&admin),
            Some(json!({"mediaType": "radio", "mediaId": 1}))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn plain_user_is_pending_sees_only_own_and_cannot_manage() {
    use engine_domain::{NewUser, Policy, UserRepo};
    let r = rig();
    let hash = engine_auth::hash_password("kid-pass-123").unwrap();
    UserRepo::create(
        &r.store,
        NewUser {
            name: "kid".into(),
            password_hash: Some(hash),
            policy: Policy::default(),
            now: 0,
        },
    )
    .unwrap();
    let admin = login(&r.app, "admin", "password-1").await;
    let kid = login(&r.app, "kid", "kid-pass-123").await;
    let (_, _, me) = call(&r.app, "GET", "/auth/me", Some(&kid), None).await;
    let p = me["permissions"].as_i64().unwrap();
    assert_eq!(p & perm::ADMIN, 0);
    assert_eq!(p & perm::MANAGE_REQUESTS, 0);
    assert_eq!(p & perm::REQUEST, perm::REQUEST);
    assert_eq!(
        p & perm::AUTO_APPROVE,
        0,
        "no auto-approve unless the rights say so"
    );

    let (s, _, row) = call(
        &r.app,
        "POST",
        "/request",
        Some(&kid),
        Some(json!({"mediaType": "movie", "mediaId": 603})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(row["status"], 1, "pending");
    assert_eq!(row["media"]["status"], 2);
    let rid = row["id"].as_i64().unwrap();
    let uri = format!("/request/{rid}");

    // The kid may not approve; the admin sees it and approves.
    assert_eq!(
        call(&r.app, "POST", &format!("{uri}/approve"), Some(&kid), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &r.app,
            "POST",
            "/request",
            Some(&kid),
            Some(json!({"mediaType": "movie", "mediaId": 604, "profileId": 4}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN,
        "advanced choices need the advanced right"
    );
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["pending"], 1);
    let (s, _, v) = call(
        &r.app,
        "POST",
        &format!("{uri}/approve"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["status"], 2);

    // The admin's request is visible to the kid (the default rights include "view requests"),
    // read only: it is not the kid's to approve.
    let (_, _, v) = call(
        &r.app,
        "POST",
        "/request",
        Some(&admin),
        Some(json!({"mediaType": "movie", "mediaId": 700})),
    )
    .await;
    let other = v["id"].as_i64().unwrap();
    assert_eq!(
        call(
            &r.app,
            "GET",
            &format!("/request/{other}"),
            Some(&kid),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, _, v) = call(&r.app, "GET", "/request", Some(&kid), None).await;
    assert_eq!(v["pageInfo"]["results"], 2);
    // Quota of the kid: the limit an admin set for everybody; of someone else: refused.
    r.svc
        .set_quota_defaults(
            &Actor {
                id: store_admin(&r.core),
                admin: true,
            },
            engine_domain::requests::QuotaDefaults {
                movies: Some(10),
                ..Default::default()
            },
        )
        .unwrap();
    let (_, _, q) = call(
        &r.app,
        "GET",
        &format!("/user/{}/quota", me["id"]),
        Some(&kid),
        None,
    )
    .await;
    assert_eq!(q["movie"]["limit"], 10);
    assert_eq!(q["movie"]["used"], 1);
    assert_eq!(q["movie"]["remaining"], 9);
    let (_, _, am) = call(&r.app, "GET", "/auth/me", Some(&admin), None).await;
    assert_eq!(
        call(
            &r.app,
            "GET",
            &format!("/user/{}/quota", am["id"]),
            Some(&kid),
            None
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // No service list for a user without the advanced right.
    assert_eq!(
        call(&r.app, "GET", "/service/radarr", Some(&kid), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

async fn login_from(rig: &Rig, peer: [u8; 4], proto: Option<&str>) -> axum::http::HeaderMap {
    let mut b = Request::builder()
        .method("POST")
        .uri("/auth/jellyfin")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(p) = proto {
        b = b.header("x-forwarded-proto", p);
    }
    let mut req = b
        .body(Body::from(
            json!({"username": "admin", "password": "password-1"}).to_string(),
        ))
        .unwrap();
    req.extensions_mut().insert(TestPeer(IpAddr::from(peer)));
    let res = rig.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    res.headers().clone()
}

#[tokio::test]
async fn secure_cookie_flag_follows_x_forwarded_proto_only_from_a_trusted_proxy() {
    let r = rig();
    let cookie = |h: &axum::http::HeaderMap| h[header::SET_COOKIE].to_str().unwrap().to_owned();
    // Loopback is a trusted proxy: its header counts.
    assert!(cookie(&login_from(&r, [127, 0, 0, 1], Some("https")).await).contains("; Secure"));
    assert!(!cookie(&login_from(&r, [127, 0, 0, 1], Some("http")).await).contains("Secure"));
    assert!(!cookie(&login_from(&r, [127, 0, 0, 1], None).await).contains("Secure"));
    // A LAN client (not in trusted_proxies) can write the header, and it is ignored.
    assert!(!cookie(&login_from(&r, [192, 168, 1, 50], Some("https")).await).contains("Secure"));
    assert!(!cookie(&login_from(&r, [203, 0, 113, 9], Some("https")).await).contains("Secure"));
}

#[tokio::test]
async fn seerr_cookie_session_does_not_open_the_other_apis() {
    let r = rig();
    let h = login_from(&r, [127, 0, 0, 1], None).await;
    let sc = h[header::SET_COOKIE].to_str().unwrap();
    let first = sc.split(';').next().unwrap();
    let token = first.strip_prefix("connect.sid=").unwrap();
    // It is a session of the Seerr routes...
    let (s, _, _) = call(&r.app, "GET", "/auth/me", Some(first), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(r.core.authenticate_seerr(token, None).is_ok());
    // ...and of nothing else: the Jellyfin and v1 APIs (core.authenticate) refuse it.
    assert!(matches!(
        r.core.authenticate(token, None),
        Err(engine_domain::EngineError::Unauthenticated)
    ));
    // A normal client token still works there.
    let ok = r
        .core
        .login(engine_core::LoginRequest {
            username: "admin".into(),
            password: Some(swiftly_proto::auth::RedactedString::new("password-1")),
            client: engine_auth::ClientAuth {
                client: "Swiftly".into(),
                device: "Phone".into(),
                device_id: "phone-1".into(),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap();
    assert!(r.core.authenticate(ok.token.expose(), None).is_ok());
}

/// The Swiftly Player sends its Jellyfin access token of an Engine account as `connect.sid`
/// on the built-in `/api/v1` (since app e9946fa18): that must stay a session.
#[tokio::test]
async fn a_jellyfin_access_token_works_as_connect_sid_on_search() {
    let r = rig();
    let ok = r
        .core
        .login(engine_core::LoginRequest {
            username: "admin".into(),
            password: Some(swiftly_proto::auth::RedactedString::new("password-1")),
            client: engine_auth::ClientAuth {
                client: "Swiftly".into(),
                device: "iPhone".into(),
                device_id: "iphone-1".into(),
                version: String::new(),
                token: None,
            },
            ip: "127.0.0.1".into(),
            local: true,
        })
        .unwrap();
    let cookie = format!("connect.sid={}", ok.token.expose());
    let (s, _, me) = call(&r.app, "GET", "/auth/me", Some(&cookie), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(me["id"].as_i64().unwrap() > 0);
    let (s, _, v) = call(
        &r.app,
        "GET",
        "/search?query=matrix&page=1",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    is_page(&v);
}

#[tokio::test]
async fn switched_off_every_route_answers_like_a_server_that_is_not_set_up() {
    let r = rig();
    r.core
        .settings()
        .set_string(engine_core::settings::Key::RequestsSource, "off", 1)
        .unwrap();
    let (s, _, v) = call(&r.app, "GET", "/settings/public", None, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["initialized"], false);
    for (m, p) in [
        ("GET", "/request"),
        ("GET", "/auth/me"),
        ("GET", "/request/count"),
    ] {
        let (s, _, _) = call(&r.app, m, p, None, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{p}");
    }
}

fn requests_over(store: &Store) -> Requests {
    Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(FakeArr(Mode::new(std::sync::Mutex::new("ok")))),
        discover: Some(Arc::new(Tmdb)),
    })
    .with_issues(Arc::new(store.clone()))
}

/// Without a Radarr or Sonarr an app hears "not set up"; what people asked for stays readable.
#[tokio::test]
async fn with_nothing_connected_the_public_settings_say_not_set_up() {
    let r = rig();
    let admin = login(&r.app, "admin", "password-1").await;
    let (_, _, v) = call(&r.app, "GET", "/settings/public", None, None).await;
    assert_eq!(v["initialized"], true);
    for a in engine_domain::requests::ArrRepo::list(&r.store).unwrap() {
        engine_domain::requests::ArrRepo::delete(&r.store, a.id).unwrap();
    }
    let (s, _, v) = call(&r.app, "GET", "/settings/public", None, None).await;
    assert_eq!((s, &v["initialized"]), (StatusCode::OK, &json!(false)));
    let (s, _, _) = call(&r.app, "GET", "/request", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_configured_radarr_or_sonarr_alone_counts_as_a_request_backend() {
    // The rig saved one Radarr; a fresh store has none.
    let r = rig();
    assert!(requests_over(&r.store).has_any_arr());
    assert!(!requests_over(&Store::new()).has_any_arr());
}

async fn call_from(app: &Router, peer: [u8; 4], uri: &str, cookie: &str) -> StatusCode {
    let mut req = Request::builder()
        .uri(uri)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(TestPeer(IpAddr::from(peer)));
    app.clone().oneshot(req).await.unwrap().status()
}

#[tokio::test]
async fn seerr_cookie_obeys_remote_access_the_device_list_and_the_schedule() {
    use engine_domain::{AccessSchedule, ScheduleDay, UserRepo};
    let r = rig();
    let h = login_from(&r, [192, 168, 1, 50], None).await;
    let cookie = h[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let admin = store_admin(&r.core);
    let set = |f: &dyn Fn(&mut engine_domain::Policy)| {
        let mut p = UserRepo::get(&r.store, admin).unwrap().unwrap().policy;
        f(&mut p);
        UserRepo::set_policy(&r.store, admin, p).unwrap();
    };
    let (lan, wan) = ([192, 168, 1, 50], [8, 8, 8, 8]);
    assert_eq!(
        call_from(&r.app, wan, "/auth/me", &cookie).await,
        StatusCode::OK
    );
    // remote access off: the old cookie is refused from outside, fine on the LAN
    set(&|p| p.enable_remote_access = false);
    assert_eq!(
        call_from(&r.app, wan, "/auth/me", &cookie).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call_from(&r.app, lan, "/auth/me", &cookie).await,
        StatusCode::OK
    );
    // device list (administrators are exempt, so the user stops being one)
    set(&|p| {
        p.enable_remote_access = true;
        p.is_administrator = false;
        p.enable_all_devices = false;
        p.enabled_devices = vec!["nothing".into()];
    });
    assert_eq!(
        call_from(&r.app, lan, "/auth/me", &cookie).await,
        StatusCode::FORBIDDEN
    );
    // schedule: sign-in is refused outside the hours
    set(&|p| {
        p.enable_all_devices = true;
        p.access_schedules = vec![AccessSchedule {
            day_of_week: ScheduleDay::Everyday,
            start_minute: 0,
            end_minute: 0,
        }];
    });
    let mut req = Request::builder()
        .method("POST")
        .uri("/auth/jellyfin")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"username": "admin", "password": "password-1"}).to_string(),
        ))
        .unwrap();
    req.extensions_mut().insert(TestPeer(IpAddr::from(lan)));
    let res = r.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // and so is the old cookie, except to see who is signed in
    for (uri, status) in [
        ("/request", StatusCode::FORBIDDEN),
        ("/auth/me", StatusCode::OK),
    ] {
        assert_eq!(call_from(&r.app, lan, uri, &cookie).await, status, "{uri}");
    }
}

/// Music requests are their own area: they never show up in the Seerr-compatible request routes,
/// and a request of the Seerr area is no music request either.
#[tokio::test]
async fn a_music_request_never_appears_in_the_seerr_api() {
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary};
    use engine_requests::{MusicRequests, MusicRequestsConfig, NewMusicRequest};

    let r = rig();
    let admin = login(&r.app, "admin", "password-1").await;
    r.store
        .create(NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![std::path::PathBuf::from("/media/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        })
        .unwrap();
    let music = MusicRequests::new(MusicRequestsConfig {
        repo: Arc::new(r.store.clone()),
        libraries: Arc::new(r.store.clone()),
        settings: Arc::new(r.store.clone()),
        users: Arc::new(r.store.clone()),
        clock: Arc::new(|| 1_700_000_000_000),
    });
    let who = Actor {
        id: store_admin(&r.core),
        admin: true,
    };
    let m = music
        .create(
            &who,
            NewMusicRequest {
                kind: engine_domain::music_requests::MusicRequestKind::Album,
                mbid: "5b11f4ce-a62d-471e-81fc-a69a8278c7da".into(),
                title: "OK Computer".into(),
                artist: Some("Radiohead".into()),
            },
        )
        .unwrap();

    let (s, _, v) = call(&r.app, "GET", "/request?take=50", Some(&admin), None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["results"].as_array().unwrap().len(), 0, "{v}");
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["total"], 0, "{v}");

    // And back: a video request is not in the music list.
    let (s, _, _) = call(
        &r.app,
        "POST",
        "/request",
        Some(&admin),
        Some(json!({"mediaType": "movie", "mediaId": 603})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let rows = music
        .list(
            &who,
            engine_domain::music_requests::MusicRequestFilter::default(),
        )
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, m.id);
}

// WISH download status: the Seerr `downloadStatus` rows carry what Radarr's queue says (bytes,
// status word, time left, ETA, release title) and say when the download hangs.
#[tokio::test]
async fn download_status_follows_the_queue_with_time_left_and_a_stalled_flag() {
    let r = rig();
    let admin = login(&r.app, "admin", "password-1").await;
    let (s, _, row) = call(
        &r.app,
        "POST",
        "/request",
        Some(&admin),
        Some(json!({"mediaType": "movie", "mediaId": 603})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{row}");
    let item = |progress: u8, tracked, status: &str, left: Option<&str>| QueueItem {
        arr_id: 42,
        tmdb_id: Some(603),
        tvdb_id: None,
        season: None,
        progress,
        tracked,
        message: (tracked != Tracked::Ok)
            .then(|| "The download is stalled with no connections".into()),
        size: 1_000_000,
        size_left: 1_000_000 * u64::from(100 - progress) / 100,
        time_left: left.map(str::to_owned),
        eta: left.map(|_| "2026-12-21T10:00:00Z".to_owned()),
        status: status.into(),
        release: Some("The.Matrix.1999.1080p".into()),
        download_id: Some("ABC123".into()),
    };
    let ds = || async {
        let (_, _, v) = call(&r.app, "GET", "/movie/603", Some(&admin), None).await;
        v["mediaInfo"]["downloadStatus"].clone()
    };

    // The request went out behind the answer; this waits until it is sent.
    r.svc.dispatch_approved().await.unwrap();
    *QUEUE.lock().unwrap() = vec![item(40, Tracked::Ok, "downloading", Some("00:03:20"))];
    r.svc.poll_queue().await.unwrap();
    let d = ds().await;
    assert_eq!(d.as_array().unwrap().len(), 1, "{d}");
    let d = &d[0];
    assert_eq!(d["externalId"], 42);
    assert_eq!(d["mediaType"], "movie");
    assert_eq!(
        (d["size"].as_u64(), d["sizeLeft"].as_u64()),
        (Some(1_000_000), Some(600_000))
    );
    assert_eq!(d["status"], "downloading");
    assert_eq!(d["timeLeft"], "00:03:20");
    assert_eq!(d["estimatedCompletionTime"], "2026-12-21T10:00:00Z");
    assert_eq!(d["title"], "The.Matrix.1999.1080p");
    assert_eq!(
        (d["progress"].as_u64(), d["stalled"].as_bool()),
        (Some(40), Some(false))
    );

    *QUEUE.lock().unwrap() = vec![item(40, Tracked::Warning, "warning", None)];
    r.svc.poll_queue().await.unwrap();
    let d = ds().await;
    assert_eq!(d[0]["status"], "warning");
    assert_eq!(d[0]["stalled"], true);
    assert!(d[0]["timeLeft"].is_null());
    assert!(d[0]["message"].as_str().unwrap().contains("stalled"));

    // Done and gone from the queue: nothing to show.
    *QUEUE.lock().unwrap() = vec![];
    r.svc.poll_queue().await.unwrap();
    assert!(ds().await.as_array().unwrap().is_empty());
}

// The own routes leave out what is above an age limit; the Seerr routes without a Seerr behind them do the same.
fn person(r: &Rig, name: &str, age: Option<&str>) -> Id {
    use engine_domain::{NewUser, Policy, UserRepo};
    UserRepo::create(
        &r.store,
        NewUser {
            name: name.into(),
            password_hash: Some(engine_auth::hash_password("kid-pass-123").unwrap()),
            policy: Policy {
                parental_rating: age.map(Into::into),
                ..Policy::default()
            },
            now: 0,
        },
    )
    .unwrap()
    .id
}

#[tokio::test]
async fn an_age_limit_holds_on_the_built_in_seerr_routes() {
    let r = rig();
    person(&r, "kid", Some("12"));
    let admin = login(&r.app, "admin", "password-1").await;
    let kid = login(&r.app, "kid", "kid-pass-123").await;
    let get = async |who: &str, uri: &str| call(&r.app, "GET", uri, Some(who), None).await;
    let wish = |id: i64| Some(json!({"mediaType": "movie", "mediaId": id}));

    for uri in [
        "/movie/603",
        "/movie/603/similar",
        "/movie/603/recommendations",
        "/collection/2344",
    ] {
        assert_eq!(get(&admin, uri).await.0, StatusCode::OK, "{uri}");
        assert_eq!(get(&kid, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(get(&kid, "/movie/604").await.0, StatusCode::OK);
    let (s, _, v) = get(&kid, "/discover/movies").await;
    assert_eq!(s, StatusCode::OK);
    let ids: Vec<_> = v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| &x["id"])
        .collect();
    assert_eq!(ids, [604]);

    let (s, ..) = call(&r.app, "POST", "/request", Some(&kid), wish(603)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // What others asked for is not listed either; one's own is.
    let (s, _, row) = call(&r.app, "POST", "/request", Some(&admin), wish(603)).await;
    assert_eq!(s, StatusCode::CREATED);
    let theirs = format!("/request/{}", row["id"]);
    assert_eq!(get(&kid, &theirs).await.0, StatusCode::NOT_FOUND);
    let (s, ..) = call(&r.app, "POST", "/request", Some(&kid), wish(604)).await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, _, v) = get(&kid, "/request").await;
    assert_eq!(v["results"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["results"][0]["media"]["tmdbId"], 604);
}

// The limit came after the request: the list, its page number and the counts leave it out for the
// person; the administrator still sees it, and without the limit it is back.
#[tokio::test]
async fn an_older_request_above_the_age_limit_is_hidden_and_comes_back() {
    use engine_domain::{Policy, UserRepo};
    let r = rig();
    let kid_id = person(&r, "kid", None);
    let admin = login(&r.app, "admin", "password-1").await;
    let kid = login(&r.app, "kid", "kid-pass-123").await;
    let mut hidden = String::new();
    for id in [604, 603] {
        let wish = Some(json!({"mediaType": "movie", "mediaId": id}));
        let (s, _, row) = call(&r.app, "POST", "/request", Some(&kid), wish).await;
        assert_eq!(s, StatusCode::CREATED);
        hidden = format!("/request/{}", row["id"]);
        // Somebody looked at both, so their ratings are known.
        let uri = format!("/movie/{id}");
        person(&r, &format!("watcher{id}"), Some("12"));
        let w = login(&r.app, &format!("watcher{id}"), "kid-pass-123").await;
        call(&r.app, "GET", &uri, Some(&w), None).await;
    }
    let numbers = async |who: &str| {
        let (_, _, list) = call(&r.app, "GET", "/request?take=1", Some(who), None).await;
        let (_, _, count) = call(&r.app, "GET", "/request/count", Some(who), None).await;
        let (one, ..) = call(&r.app, "GET", &hidden, Some(who), None).await;
        let page = &list["pageInfo"];
        (
            page["results"].as_u64(),
            page["pages"].as_u64(),
            count["total"].as_u64(),
            one,
        )
    };
    let all = (Some(2), Some(2), Some(2), StatusCode::OK);
    assert_eq!(numbers(&kid).await, all);
    let limit = |age: Option<&str>| {
        let p = Policy {
            parental_rating: age.map(Into::into),
            ..Policy::default()
        };
        UserRepo::set_policy(&r.store, kid_id, p).unwrap();
    };
    limit(Some("12"));
    assert_eq!(
        numbers(&kid).await,
        (Some(1), Some(1), Some(1), StatusCode::NOT_FOUND)
    );
    assert_eq!(numbers(&admin).await, all);
    limit(None);
    assert_eq!(numbers(&kid).await, all);
}

#[tokio::test]
async fn a_request_above_the_age_limit_is_not_taken() {
    let r = rig();
    person(&r, "kid", Some("12"));
    let kid = login(&r.app, "kid", "kid-pass-123").await;
    let wish = |id: i64| Some(json!({"mediaType": "movie", "mediaId": id}));
    let (s, ..) = call(&r.app, "POST", "/request", Some(&kid), wish(603)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let admin = login(&r.app, "admin", "password-1").await;
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["total"], 0, "{v}");
    let (s, ..) = call(&r.app, "POST", "/request", Some(&kid), wish(604)).await;
    assert_eq!(s, StatusCode::CREATED);
}

#[tokio::test]
async fn request_approve_and_retry_answer_while_radarr_is_silent() {
    use engine_domain::requests::RequestState;
    let r = rig();
    let admin = Actor {
        id: store_admin(&r.core),
        admin: true,
    };
    let plain = Actor {
        id: person(&r, "plain", None),
        admin: false,
    };
    let wish = |tmdb: i64| {
        let n = engine_requests::NewRequest {
            kind: Some(RequestKind::Movie),
            tmdb_id: tmdb,
            title: format!("Movie {tmdb}"),
            ..Default::default()
        };
        r.svc.create(&plain, n).unwrap().id
    };
    let (fresh, failed) = (wish(604), wish(605));
    *r.radarr.lock().unwrap() = "refuse";
    r.svc.approve(&admin, failed).unwrap();
    let was = r.svc.dispatch(failed).await.unwrap().state;
    assert_eq!(was, RequestState::Failed);

    *r.radarr.lock().unwrap() = "silent";
    let cookie = login(&r.app, "admin", "password-1").await;
    let (_, _, list) = call(&r.app, "GET", "/request", Some(&cookie), None).await;
    let mut waiting = Vec::new();
    for (tmdb, id, what) in [(604, fresh, "approve"), (605, failed, "retry")] {
        let rows = list["results"].as_array().unwrap();
        let row = rows.iter().find(|x| x["media"]["tmdbId"] == tmdb).unwrap();
        let uri = format!("/request/{}/{what}", row["id"]);
        let answer = call(&r.app, "POST", &uri, Some(&cookie), None);
        let limit = std::time::Duration::from_secs(5);
        let Ok((s, _, v)) = tokio::time::timeout(limit, answer).await else {
            waiting.push(what);
            continue;
        };
        assert_eq!((s, &v["status"]), (StatusCode::OK, &json!(2)), "{v}");
        let now = r.svc.get(&admin, id).unwrap().state;
        assert_eq!(now, RequestState::Approved, "{what}");
    }
    assert!(waiting.is_empty(), "these wait for Radarr: {waiting:?}");
}

#[tokio::test]
async fn requests_beyond_the_first_page_of_the_store_are_there_too() {
    use engine_domain::requests::RequestRepo;
    let r = rig();
    let who = Actor {
        id: store_admin(&r.core),
        admin: true,
    };
    let oldest = r
        .svc
        .create(
            &who,
            engine_requests::NewRequest {
                kind: Some(RequestKind::Movie),
                tmdb_id: 603,
                title: "The Matrix".into(),
                ..Default::default()
            },
        )
        .unwrap();
    for i in 1..=250_u8 {
        let mut q = oldest.clone();
        q.id = Id::from_bytes([i; 16]);
        q.tmdb_id = Some(10_000 + i64::from(i));
        q.created_at += i64::from(i);
        assert!(r.store.insert_unique(&q).unwrap().is_none());
    }
    let admin = login(&r.app, "admin", "password-1").await;
    let (_, _, v) = call(&r.app, "GET", "/request/count", Some(&admin), None).await;
    assert_eq!(v["total"], 251, "{v}");
    let uri = "/request?take=1&sortDirection=asc";
    let (_, _, v) = call(&r.app, "GET", uri, Some(&admin), None).await;
    assert_eq!(v["results"][0]["media"]["tmdbId"], 603, "{v}");
    let uri = format!("/request/{}", v["results"][0]["id"]);
    let (s, ..) = call(&r.app, "DELETE", &uri, Some(&admin), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

// Season 1 and season 2 were asked for one after the other: both read as requested.
#[tokio::test]
async fn every_request_of_a_show_counts_in_its_media_info() {
    let r = rig();
    let who = Actor {
        id: store_admin(&r.core),
        admin: true,
    };
    for season in [(1, 3), (2, 5)] {
        r.svc
            .create(
                &who,
                engine_requests::NewRequest {
                    kind: Some(RequestKind::Tv),
                    tmdb_id: 1399,
                    tvdb_id: Some(81189),
                    title: "Show".into(),
                    seasons: vec![season],
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let admin = login(&r.app, "admin", "password-1").await;
    let (_, _, v) = call(&r.app, "GET", "/tv/1399", Some(&admin), None).await;
    let m = &v["mediaInfo"];
    assert_eq!(m["status"], 3, "{m}");
    assert_eq!(m["requests"].as_array().unwrap().len(), 2, "{m}");
    let seasons: Vec<_> = m["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["seasonNumber"].as_u64(), s["status"].as_u64()))
        .collect();
    assert_eq!(seasons, [(Some(1), Some(3)), (Some(2), Some(3))]);
}

// Apps for Seerr show the choice of seasons by this answer; the request itself follows the switch whatever they send.
#[tokio::test]
async fn single_seasons_follow_the_switch_of_the_server() {
    let r = rig();
    let c = login(&r.app, "admin", "password-1").await;
    let admin = Actor {
        id: store_admin(&r.core),
        admin: true,
    };
    for (partial, want) in [(false, vec![1, 2]), (true, vec![2])] {
        let o = engine_domain::requests::RequestOptions {
            partial_seasons: partial,
            specials: true,
        };
        r.svc.set_request_options(&admin, o).unwrap();
        let (_, _, v) = call(&r.app, "GET", "/settings/public", None, None).await;
        assert_eq!(v["partialRequestsEnabled"], partial);
        let body = json!({"mediaType": "tv", "mediaId": 1400, "seasons": [2]});
        let (s, _, v) = call(&r.app, "POST", "/request", Some(&c), Some(body)).await;
        assert_eq!(s, StatusCode::CREATED, "{v}");
        let got: Vec<u64> = v["seasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["seasonNumber"].as_u64().unwrap())
            .collect();
        assert_eq!(got, want, "partial {partial}");
        let id = v["id"].as_i64().unwrap();
        let (s, ..) = call(&r.app, "DELETE", &format!("/request/{id}"), Some(&c), None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
    }
}
