//! While a Seerr is connected its requests are THE requests: `/requests` goes to Seerr as the
//! user's account, the built-in service stays out, and the age limit holds.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request as AxReq, State};
use axum::http::{Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use engine_api_seerr::Upstream;
use engine_db::Store;
use engine_domain::requests::{AvailabilityRepo, RequestKind, SeasonHave};
use engine_domain::{Id, Policy, UserRepo};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::{Requests, RequestsConfig};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::common::world;

const KEY: &str = "seerr-key-123456";

type Seen = Arc<Mutex<Vec<(String, String)>>>;

fn movie(us: &str) -> Value {
    json!({"title": "Some Film", "releaseDate": "1994-10-14", "posterPath": "/p.jpg",
        "releases": {"results": [{"iso_3166_1": "US", "release_dates": [{"certification": us}]}]}})
}

async fn fake(State(seen): State<Seen>, req: AxReq) -> Response {
    let (parts, body) = req.into_parts();
    let (m, p) = (parts.method.to_string(), parts.uri.path().to_owned());
    let wide = parts.uri.query().is_some_and(|q| q.contains("take=100"));
    seen.lock().unwrap().push((m.clone(), p.clone()));
    if m == "POST" && p == "/api/v1/request" {
        let b = body.collect().await.unwrap().to_bytes();
        let b = String::from_utf8(b.to_vec()).unwrap();
        seen.lock().unwrap().push(("BODY".into(), b));
    }
    let j = |s: StatusCode, v: Value| (s, axum::Json(v)).into_response();
    let request = json!({"id": 7, "status": 1, "type": "movie", "is4k": false,
        "createdAt": "2026-12-02T10:00:00.000Z", "updatedAt": "2026-12-02T10:00:00.000Z",
        "media": {"tmdbId": 862, "status": 2},
        "requestedBy": {"id": 2, "displayName": "Alice A."}});
    match (m.as_str(), p.as_str()) {
        ("GET", "/api/v1/user") => j(
            StatusCode::OK,
            json!({"results": [{"id": 1, "email": "root@x"}]}),
        ),
        ("POST", "/api/v1/user/import-from-jellyfin") => j(StatusCode::BAD_REQUEST, json!({})),
        ("POST", "/api/v1/user") => j(StatusCode::CREATED, json!({"id": 2})),
        ("GET", "/api/v1/movie/862") => {
            let mut m = movie("G");
            m["mediaInfo"] = json!({"status": 3});
            j(StatusCode::OK, m)
        }
        // Its own switch: only whole shows.
        ("GET", "/api/v1/settings/public") => {
            j(StatusCode::OK, json!({"partialRequestsEnabled": false}))
        }
        ("GET", "/api/v1/tv/1396") => j(
            StatusCode::OK,
            json!({"name": "Some Show", "seasons": [{"seasonNumber": 1, "episodeCount": 3}, {"seasonNumber": 2, "episodeCount": 3}]}),
        ),
        ("GET", "/api/v1/movie/680") => j(StatusCode::OK, movie("R")),
        ("POST", "/api/v1/request") => j(StatusCode::CREATED, request),
        ("GET", "/api/v1/request") if wide => {
            let declined = |id: i64| {
                json!({"id": id, "status": 3, "type": "movie", "media": {"tmdbId": 862, "status": 1},
                    "requestedBy": {"id": 2}})
            };
            j(
                StatusCode::OK,
                json!({"results": [request, declined(8), declined(9)]}),
            )
        }
        ("GET", "/api/v1/request") => j(
            StatusCode::OK,
            json!({"pageInfo": {"results": 1}, "results": [request]}),
        ),
        ("GET", "/api/v1/request/7") => j(StatusCode::OK, request),
        ("GET", "/api/v1/request/10") => j(
            StatusCode::OK,
            json!({"id": 10, "status": 2, "type": "movie", "media": {"tmdbId": 680, "status": 3},
                "requestedBy": {"id": 1}}),
        ),
        ("POST", "/api/v1/request/7/approve") => {
            let mut r = request;
            r["status"] = json!(2);
            j(StatusCode::OK, r)
        }
        ("GET", "/api/v1/search") => j(
            StatusCode::OK,
            json!({"results": [
                {"id": 862, "mediaType": "movie", "title": "Some Film", "mediaInfo": {"status": 2}},
                {"id": 680, "mediaType": "movie", "title": "Adult Film"},
            ]}),
        ),
        _ => j(StatusCode::NOT_FOUND, json!({})),
    }
}

async fn start() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .fallback(any(fake))
        .with_state(Arc::clone(&seen));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, seen)
}

/// The mapping table of the test: the engine users live in FakeRepos, not in the Store.
#[derive(Default)]
struct Mapping(Mutex<std::collections::HashMap<(engine_domain::Id, String), i64>>);

impl engine_domain::requests::SeerrUserRepo for Mapping {
    fn get(&self, user: engine_domain::Id, hash: &str) -> engine_domain::Result<Option<i64>> {
        Ok(self.0.lock().unwrap().get(&(user, hash.into())).copied())
    }
    fn set(
        &self,
        user: engine_domain::Id,
        hash: &str,
        id: i64,
        _: i64,
    ) -> engine_domain::Result<()> {
        self.0.lock().unwrap().insert((user, hash.into()), id);
        Ok(())
    }
    fn delete(&self, user: engine_domain::Id, hash: &str) -> engine_domain::Result<()> {
        self.0.lock().unwrap().remove(&(user, hash.into()));
        Ok(())
    }
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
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

async fn rig() -> (crate::common::World, Router, Seen) {
    rig_with(world(), |store| Arc::new(store.clone())).await
}

async fn rig_with(
    w: crate::common::World,
    avail: impl FnOnce(&Store) -> Arc<dyn AvailabilityRepo>,
) -> (crate::common::World, Router, Seen) {
    let (url, seen) = start().await;
    let store = Store::new();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: avail(&store),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: None,
    });
    let up = Arc::new(
        Upstream::new(
            &url,
            KEY,
            Arc::new(Mapping::default()),
            Arc::new(|| 1_700_000_000_000),
        )
        .unwrap(),
    );
    let app = w
        .app
        .clone()
        .layer(axum::Extension(svc))
        .layer(axum::Extension(up))
        .layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    (w, app, seen)
}

#[tokio::test]
async fn a_state_filter_fills_the_page_and_every_request_route_goes_to_seerr() {
    let (w, app, _seen) = rig().await;
    let alice = w.login("alice").await;
    // Seerr has no filter for "declined": the pages are read until the page is full.
    let (s, v) = send(
        &app,
        Method::GET,
        "/requests?state=declined&limit=2",
        &alice,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let ids: Vec<_> = v["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!("8"), json!("9")]);
    let (_, v) = send(
        &app,
        Method::GET,
        "/requests?state=declined&limit=1&offset=1",
        &alice,
        None,
    )
    .await;
    assert_eq!(v["requests"][0]["id"], "9");
    assert_eq!(v["requests"].as_array().unwrap().len(), 1);

    // The other routes follow the same decision.
    let (s, v) = send(&app, Method::POST, "/requests/7/approve", &alice, None).await;
    assert_eq!((s, v["state"].clone()), (StatusCode::OK, json!("approved")));
    let (s, v) = send(&app, Method::GET, "/discover/search?q=film", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["results"].as_array().unwrap().len(), 2);
    assert_eq!(v["results"][0]["tmdbId"], 862);
    // What Seerr knows about a title shows on it, whoever asked.
    assert_eq!(v["results"][0]["request"]["state"], "pending");
    assert!(v["results"][1]["request"].is_null());
    let (s, v) = send(&app, Method::GET, "/discover/movie/862", &alice, None).await;
    assert_eq!(
        (s, v["title"].clone()),
        (StatusCode::OK, json!("Some Film"))
    );
    assert_eq!(v["request"]["state"], "processing");
}

#[tokio::test]
async fn a_seerr_that_takes_whole_shows_only_gets_whole_shows() {
    let (w, app, seen) = rig().await;
    let alice = w.login("alice").await;
    let (s, v) = send(&app, Method::GET, "/discover/tv/1396", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["options"]["partialSeasons"], false, "{v}");
    for seasons in [json!([2]), Value::Null] {
        let body = json!({"kind": "tv", "tmdbId": 1396, "seasons": seasons});
        let (s, v) = send(&app, Method::POST, "/requests", &alice, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent.0, "BODY");
        let sent: Value = serde_json::from_str(&sent.1).unwrap();
        assert_eq!(sent["seasons"], "all");
    }
}

/// The library is this server's, whoever holds the requests.
struct Here(Id);
impl AvailabilityRepo for Here {
    fn movie_in_library(&self, _: i64) -> engine_domain::Result<bool> {
        Ok(true)
    }
    fn series_seasons(
        &self,
        _: Option<i64>,
        _: Option<i64>,
    ) -> engine_domain::Result<Option<Vec<SeasonHave>>> {
        Ok(None)
    }
    fn library_item(&self, _: RequestKind, _: i64) -> engine_domain::Result<Option<Id>> {
        Ok(Some(self.0))
    }
}

#[tokio::test]
async fn a_title_from_seerr_names_its_page_here_to_who_may_open_it() {
    let w = world();
    let secret = w.secret_movie;
    let (w, app, _seen) = rig_with(w, move |_| Arc::new(Here(secret))).await;
    for (user, item) in [("alice", Some(json!(secret.to_string()))), ("bob", None)] {
        let t = w.login(user).await;
        let (s, v) = send(&app, Method::GET, "/discover/movie/862", &t, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v.get("itemId"), item.as_ref(), "{user}: {v}");
    }
}

/// Seerr says who asked; only an administrator reads it here. Without a name in Seerr's answer there is no field.
#[tokio::test]
async fn the_name_seerr_sends_is_for_administrators() {
    let (w, app, _seen) = rig().await;
    let name = Some(json!("Alice A."));
    for (user, want) in [("root", &name), ("alice", &None)] {
        let t = w.login(user).await;
        let (_, v) = send(&app, Method::GET, "/requests", &t, None).await;
        assert_eq!(v["requests"][0]["id"], "7");
        assert_eq!(v["requests"][0].get("userName"), want.as_ref(), "{v}");
        for (m, uri) in [
            (Method::GET, "/requests/7"),
            (Method::POST, "/requests/7/approve"),
        ] {
            let (_, v) = send(&app, m, uri, &t, None).await;
            assert_eq!(v["id"], "7");
            assert_eq!(v.get("userName"), want.as_ref(), "{v}");
        }
        let (_, v) = send(&app, Method::GET, "/requests/10", &t, None).await;
        assert_eq!(v["id"], "10");
        assert!(v.get("userName").is_none(), "{v}");
    }
}

#[tokio::test]
async fn discover_and_details_through_seerr_leave_out_titles_above_the_limit() {
    let (w, app, _seen) = rig().await;
    let alice = w.login("alice").await;
    let (s, v) = send(&app, Method::GET, "/requests/10", &alice, None).await;
    assert_eq!((s, v["tmdbId"].clone()), (StatusCode::OK, json!(680)));
    UserRepo::set_policy(
        &w.repos,
        w.alice,
        Policy {
            parental_rating: Some("6".into()),
            ..Policy::default()
        },
    )
    .unwrap();
    let (_, v) = send(&app, Method::GET, "/discover/search?q=film", &alice, None).await;
    let ids: Vec<_> = v["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["tmdbId"].clone())
        .collect();
    assert_eq!(ids, vec![json!(862)]);
    let (s, _) = send(&app, Method::GET, "/discover/movie/680", &alice, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // A single request follows the same rule as the list.
    let (s, _) = send(&app, Method::GET, "/requests/10", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = send(&app, Method::GET, "/requests/7", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn with_seerr_on_create_and_list_go_to_seerr_and_the_age_limit_holds() {
    let (w, app, seen) = rig().await;
    let alice = w.login("alice").await;
    let root = w.login("root").await;

    // The switch page answers with the proxy on.
    let (s, v) = send(&app, Method::GET, "/admin/requests", &root, None).await;
    assert_eq!((s, v["connected"].clone()), (StatusCode::OK, json!(true)));

    let (s, v) = send(
        &app,
        Method::POST,
        "/requests",
        &alice,
        Some(json!({"kind": "movie", "tmdbId": 862})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        (v["id"].clone(), v["state"].clone()),
        (json!("7"), json!("pending"))
    );
    assert_eq!(v["title"], "Some Film");
    assert!(
        seen.lock()
            .unwrap()
            .contains(&("POST".into(), "/api/v1/request".into())),
        "the request reached Seerr"
    );

    let (s, v) = send(&app, Method::GET, "/requests", &alice, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["requests"].as_array().unwrap().len(), 1);
    assert_eq!(v["requests"][0]["id"], "7");

    // An age limit: the R rated title is refused, nothing more goes to Seerr.
    UserRepo::set_policy(
        &w.repos,
        w.alice,
        Policy {
            parental_rating: Some("6".into()),
            ..Policy::default()
        },
    )
    .unwrap();
    let before = seen.lock().unwrap().len();
    let (s, v) = send(
        &app,
        Method::POST,
        "/requests",
        &alice,
        Some(json!({"kind": "movie", "tmdbId": 680})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(v["message"].as_str().unwrap().contains("age limit"));
    let posts = seen
        .lock()
        .unwrap()
        .iter()
        .skip(before)
        .filter(|(m, _)| m == "POST")
        .count();
    assert_eq!(posts, 0);
}

/// The admin switch moves requests between Seerr, the built-in service (Swiftly Wish) and off
/// while the server runs: the live link is rebuilt on each change, no restart.
#[tokio::test]
async fn the_source_switch_moves_between_seerr_built_in_and_off_without_a_restart() {
    let (url, seen) = start().await;
    let w = world();
    let store = Store::new();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: Arc::new(store.clone()),
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_700_000_000_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: None,
    });
    let can_build = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let link = engine_api_seerr::SeerrLink::new({
        let (core, url, can) = (w.core.clone(), url.clone(), Arc::clone(&can_build));
        move || {
            (core.seerr_proxy_allowed() && can.load(std::sync::atomic::Ordering::SeqCst)).then(
                || {
                    Arc::new(
                        Upstream::new(
                            &url,
                            KEY,
                            Arc::new(Mapping::default()),
                            Arc::new(|| 1_700_000_000_000),
                        )
                        .unwrap(),
                    )
                },
            )
        }
    });
    let app = w
        .app
        .clone()
        .layer(axum::Extension(svc))
        .layer(axum::middleware::from_fn(engine_api_swiftly::inject_link))
        .layer(axum::Extension(link));
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let patch = |src: &'static str| {
        let (app, root) = (app.clone(), root.clone());
        async move {
            send(
                &app,
                Method::PATCH,
                "/admin/requests",
                &root,
                Some(json!({"source": src})),
            )
            .await
        }
    };
    let calls = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p == "/api/v1/request")
            .count()
    };

    // Seerr: the list goes to the fake Seerr.
    let (s, v) = patch("seerr").await;
    assert_eq!(
        (s, v["source"].clone()),
        (StatusCode::OK, json!("seerr")),
        "{v}"
    );
    let (s, _) = send(&app, Method::GET, "/requests", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    let after_seerr = calls();
    assert!(after_seerr > 0, "Seerr was not asked");

    // Built-in: answered here, Seerr is not asked again.
    let (s, v) = patch("builtin").await;
    assert_eq!(
        (s, v["source"].clone()),
        (StatusCode::OK, json!("builtin")),
        "{v}"
    );
    assert_eq!(v["sources"][1]["label"], "Swiftly Wish");
    let (s, _) = send(&app, Method::GET, "/requests", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(calls(), after_seerr);

    // Off: every request route is "not found".
    let (s, v) = patch("off").await;
    assert_eq!(
        (s, v["source"].clone()),
        (StatusCode::OK, json!("off")),
        "{v}"
    );
    let (s, _) = send(&app, Method::GET, "/requests", &alice, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Back to Seerr: asked again. A Seerr that can not be built refuses and changes nothing.
    let (s, _) = patch("seerr").await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = send(&app, Method::GET, "/requests", &alice, None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(calls() > after_seerr);
    patch("builtin").await;
    can_build.store(false, std::sync::atomic::Ordering::SeqCst);
    let (s, _) = patch("seerr").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, v) = send(&app, Method::GET, "/admin/requests", &root, None).await;
    assert_eq!(v["source"], "builtin");

    // Only an administrator, and only a known source.
    let (s, _) = send(
        &app,
        Method::PATCH,
        "/admin/requests",
        &alice,
        Some(json!({"source": "off"})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = patch("nope").await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}
