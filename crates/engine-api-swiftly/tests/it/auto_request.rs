//! The watchlist's auto-request and the show-request switches over the HTTP routes (Seerr parity).
//! TMDB is a mock; users are bob (auto-request right), alice (plain) and root (admin).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use engine_core::settings::Key;
use engine_db::Store;
use engine_domain::Id;
use engine_domain::requests::{
    DiscoverCard, RequestKind, RequestPerm, RequestRights, SeasonInfo, TitleDetail,
};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, Requests, RequestsConfig};
use serde_json::{Value, json};

use crate::common::{World, get, world};

struct Tmdb;
impl DiscoverSource for Tmdb {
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
    fn detail(&self, kind: RequestKind, id: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async move {
            Ok(TitleDetail {
                card: DiscoverCard {
                    kind,
                    tmdb_id: id,
                    title: format!("Title {id}"),
                    year: Some(2020),
                    poster: Some("/p.jpg".into()),
                    overview: None,
                    rating: None,
                    // The titles 777 are not out yet: the film, and season 2 of the show.
                    release_date: (id == 777).then(|| "2026-03-04".into()),
                },
                tvdb_id: (kind == RequestKind::Tv).then_some(77),
                anime: false,
                facts: Default::default(),
                page: Default::default(),
                specials: None,
                seasons: [0, 1, 2]
                    .into_iter()
                    .map(|number| SeasonInfo {
                        number,
                        episodes: if id == 777 && number == 2 { 0 } else { 4 },
                        total: 4,
                        air_date: (id == 777 && number == 2).then(|| "2026-04-05".into()),
                    })
                    .collect(),
            })
        })
    }
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

fn user_row(store: &Store, id: Id) {
    let policy = serde_json::to_string(&engine_domain::Policy::default()).unwrap();
    store
        .db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT OR IGNORE INTO user(id, name, policy, config, created_at) VALUES (?1, ?2, ?3, '{}', 0)",
                    rusqlite::params![id.as_bytes().to_vec(), format!("user-{id}"), policy],
                )
                .map(|_| ())
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
}

/// The films that are here by now.
#[derive(Default)]
struct Come(std::sync::Mutex<Vec<(i64, Id)>>);
impl engine_domain::requests::AvailabilityRepo for Come {
    fn movie_in_library(&self, tmdb: i64) -> engine_domain::Result<bool> {
        Ok(self.library_item(RequestKind::Movie, tmdb)?.is_some())
    }
    fn series_seasons(
        &self,
        _: Option<i64>,
        _: Option<i64>,
    ) -> engine_domain::Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        Ok(None)
    }
    fn library_item(&self, _: RequestKind, tmdb: i64) -> engine_domain::Result<Option<Id>> {
        let l = self.0.lock().unwrap();
        Ok(l.iter().find(|x| x.0 == tmdb).map(|x| x.1))
    }
}

fn rig() -> (World, Requests) {
    rig_with(None)
}

fn rig_with(come: Option<Arc<Come>>) -> (World, Requests) {
    let store = Store::new();
    let svc = Requests::new(RequestsConfig {
        repo: Arc::new(store.clone()),
        arr: Arc::new(store.clone()),
        avail: match come {
            Some(c) => c,
            None => Arc::new(store.clone()),
        },
        settings: Arc::new(store.clone()),
        users: Arc::new(store.clone()),
        sink: Arc::new(NoSink),
        clock: Arc::new(|| 1_764_633_600_000),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(HttpConnector),
        discover: Some(Arc::new(Tmdb)),
    })
    .with_blocklist(Arc::new(store.clone()))
    .with_watchlist(Arc::new(store.clone()));
    let mut w = world();
    // A saved Seerr address without a proxy: the built-in service answers.
    w.core
        .settings()
        .set_string(Key::SeerrUrl, "http://wish.invalid", 1)
        .unwrap();
    for u in [w.alice, w.bob, w.root_user] {
        user_row(&store, u);
    }
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    let mut r = RequestRights::default();
    r.grant(RequestPerm::AUTO_REQUEST);
    svc.set_rights(&admin, Some(w.bob), &r).unwrap();
    w.app = w.app.clone().layer(axum::Extension(svc.clone()));
    (w, svc)
}

fn call<'a>(m: Method, uri: &str, t: &str, body: Option<Value>) -> crate::common::Req<'a> {
    let r = get(uri).method(m).token(t);
    match body {
        Some(b) => r.json(b),
        None => r,
    }
}

#[tokio::test]
async fn putting_a_title_on_the_watchlist_requests_it_for_a_user_with_the_right() {
    let (w, _svc) = rig();
    let (bob, alice) = (w.login("bob").await, w.login("alice").await);
    let put = |t: &str, kind: &str, id: i64| {
        call(
            Method::PUT,
            &format!("/requests/watchlist/{kind}/{id}"),
            t,
            None,
        )
    };
    let r = w.send(put(&bob, "movie", 603)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let v = r.json();
    assert_eq!(
        (v["added"].clone(), v["auto"]["result"].clone()),
        (json!(true), json!("requested"))
    );
    assert_eq!(v["auto"]["request"]["state"], "pending");
    assert_eq!(v["auto"]["request"]["tmdbId"], 603);
    // The list shows the title with its request; asking again makes no second request.
    let r = w.send(put(&bob, "movie", 603)).await;
    assert_eq!(r.json()["added"], false);
    let list = w.send(get("/requests/watchlist").token(&bob)).await.json();
    assert_eq!(list["titles"].as_array().unwrap().len(), 1);
    assert_eq!(list["titles"][0]["title"], "Title 603");
    assert_eq!(list["titles"][0]["request"]["state"], "pending");
    let mine = w.send(get("/requests?mine=true").token(&bob)).await.json();
    assert_eq!(mine["requests"].as_array().unwrap().len(), 1);
    // A show: every season but the specials.
    let v = w.send(put(&bob, "tv", 1399)).await.json();
    let seasons: Vec<u64> = v["auto"]["request"]["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["season"].as_u64().unwrap())
        .collect();
    assert_eq!(seasons, [1, 2]);
    // A plain user: on the list, no request. Lists are private.
    let v = w.send(put(&alice, "movie", 604)).await.json();
    assert_eq!(v["auto"]["result"], "off");
    let list = w
        .send(get("/requests/watchlist").token(&alice))
        .await
        .json();
    assert_eq!(list["titles"].as_array().unwrap().len(), 1);
    // Taking a title off the list: once, then 404. Bad ids are 400.
    let del = |t: &str, id: i64| {
        call(
            Method::DELETE,
            &format!("/requests/watchlist/movie/{id}"),
            t,
            None,
        )
    };
    assert_eq!(w.send(del(&alice, 604)).await.status, StatusCode::OK);
    assert_eq!(w.send(del(&alice, 604)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        w.send(put(&alice, "movie", 0)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.send(put(&alice, "music", 5)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.send(get("/requests/watchlist")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn the_user_can_opt_out_and_the_blocklist_and_limits_still_hold() {
    let (w, svc) = rig();
    let (bob, alice, root) = (
        w.login("bob").await,
        w.login("alice").await,
        w.login("root").await,
    );
    let own = |t: &str| get("/requests/auto").token(t);
    assert_eq!(
        w.send(own(&bob)).await.json(),
        json!({"available": true, "enabled": true})
    );
    assert_eq!(w.send(own(&alice)).await.json()["available"], false);
    assert_eq!(
        w.send(call(
            Method::PUT,
            "/requests/auto",
            &alice,
            Some(json!({"enabled": false}))
        ))
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(call(
            Method::PUT,
            "/requests/auto",
            &bob,
            Some(json!({"enabled": false, "x": 1}))
        ))
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    let r = w
        .send(call(
            Method::PUT,
            "/requests/auto",
            &bob,
            Some(json!({"enabled": false})),
        ))
        .await;
    assert_eq!(r.json(), json!({"available": true, "enabled": false}));
    let v = w
        .send(call(Method::PUT, "/requests/watchlist/movie/1", &bob, None))
        .await
        .json();
    assert_eq!(v["auto"]["result"], "off");
    w.send(call(
        Method::PUT,
        "/requests/auto",
        &bob,
        Some(json!({"enabled": true})),
    ))
    .await;
    // Blocked: 200 with the reason, the title stays on the list.
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    svc.block_add(
        &admin,
        engine_requests::NewBlock {
            kind: RequestKind::Movie,
            tmdb_id: Some(2),
            tvdb_id: None,
            title: "Bad".into(),
            reason: None,
        },
    )
    .unwrap();
    let v = w
        .send(call(Method::PUT, "/requests/watchlist/movie/2", &bob, None))
        .await
        .json();
    assert_eq!(v["auto"]["result"], "blocked");
    // The movie limit: the second title only lands on the list.
    let rights = json!({"userId": w.bob.to_string(), "rights": {"perm": 32 | 262_144 | 524_288 | 16_384 | 8_388_608, "quotaMovies": 1, "quotaSeries": null, "quotaSeasons": null, "quotaDays": 7}});
    assert_eq!(
        w.send(call(
            Method::PUT,
            "/admin/request-rights",
            &root,
            Some(rights)
        ))
        .await
        .status,
        StatusCode::OK
    );
    let ok = w
        .send(call(Method::PUT, "/requests/watchlist/movie/3", &bob, None))
        .await
        .json();
    assert_eq!(ok["auto"]["result"], "requested");
    let v = w
        .send(call(Method::PUT, "/requests/watchlist/movie/4", &bob, None))
        .await
        .json();
    assert_eq!(v["auto"]["result"], "limit");
    assert!(v["auto"]["message"].as_str().unwrap().contains("Limit"));
    let list = w.send(get("/requests/watchlist").token(&bob)).await.json();
    assert_eq!(list["titles"].as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn the_rights_sheet_bit_switches_the_auto_request_per_user() {
    let (w, _svc) = rig();
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let perm = 32 | 262_144 | 524_288 | 16_384 | 8_388_608;
    let body = json!({"userId": w.alice.to_string(), "rights": {"perm": perm}});
    assert_eq!(
        w.send(call(
            Method::PUT,
            "/admin/request-rights",
            &root,
            Some(body)
        ))
        .await
        .status,
        StatusCode::OK
    );
    let v = w
        .send(call(
            Method::PUT,
            "/requests/watchlist/movie/9",
            &alice,
            None,
        ))
        .await
        .json();
    assert_eq!(v["auto"]["result"], "requested");
}

#[tokio::test]
async fn the_show_switches_are_admin_only_and_the_server_enforces_them() {
    let (w, _svc) = rig();
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let sw = "/admin/request-options";
    assert_eq!(
        w.send(get(sw).token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(call(
            Method::PUT,
            sw,
            &alice,
            Some(json!({"specials": false}))
        ))
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(get(sw).token(&root)).await.json(),
        json!({"partialSeasons": true, "specials": true})
    );
    assert_eq!(
        w.send(call(Method::PUT, sw, &root, Some(json!({"nope": 1}))))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    let ask = |seasons: Value| {
        call(
            Method::POST,
            "/requests",
            &alice,
            Some(json!({"kind": "tv", "tmdbId": 1399, "seasons": seasons})),
        )
    };
    w.send(call(
        Method::PUT,
        sw,
        &root,
        Some(json!({"partialSeasons": true, "specials": false})),
    ))
    .await;
    let d = w.send(get("/discover/tv/1399").token(&alice)).await.json();
    assert_eq!(
        d["options"],
        json!({"partialSeasons": true, "specials": false})
    );
    let r = w.send(ask(json!([0, 1]))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.json());
    let r = w.send(ask(json!([1]))).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["seasons"].as_array().unwrap().len(), 1);
    // One list per season: no specials while the option is off; season 1 now carries the request.
    let d = w.send(get("/discover/tv/1399").token(&alice)).await.json();
    let rows = d["seasonStatus"].as_array().unwrap();
    let nums: Vec<u64> = rows.iter().map(|r| r["season"].as_u64().unwrap()).collect();
    assert_eq!(nums, [1, 2]);
    assert_ne!(rows[0]["status"], "none", "{rows:?}");
    assert_eq!(rows[1]["status"], "none");
    assert_eq!(
        (rows[1]["episodes"].as_u64(), rows[1]["aired"].as_u64()),
        (Some(4), Some(4))
    );
    assert_eq!(rows[1]["have"], 0);
    w.send(call(
        Method::PUT,
        sw,
        &root,
        Some(json!({"partialSeasons": false, "specials": true})),
    ))
    .await;
    let d = w.send(get("/discover/tv/1399").token(&alice)).await.json();
    assert_eq!(d["options"]["partialSeasons"], false);
    assert_eq!(
        d["seasonStatus"].as_array().unwrap().len(),
        3,
        "specials are back"
    );
    let body = json!({"kind": "tv", "tmdbId": 555, "seasons": [2]});
    let r = w
        .send(call(Method::POST, "/requests", &alice, Some(body)))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    let n: Vec<u64> = r.json()["seasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["season"].as_u64().unwrap())
        .collect();
    assert_eq!(n, [0, 1, 2]);
    // What the watchlist asks for follows it as well.
    let bob = w.login("bob").await;
    let v = w
        .send(call(Method::PUT, "/requests/watchlist/tv/556", &bob, None))
        .await
        .json();
    assert_eq!(
        v["auto"]["request"]["seasons"].as_array().unwrap().len(),
        3,
        "{v}"
    );
}

/// What is not out yet says so with its day, wherever the request is shown.
#[tokio::test]
async fn a_request_says_that_its_title_is_not_out_yet() {
    let (w, _svc) = rig();
    let alice = w.login("alice").await;
    let ask = |body: Value| call(Method::POST, "/requests", &alice, Some(body));
    let film = w
        .send(ask(json!({"kind": "movie", "tmdbId": 777})))
        .await
        .json();
    assert_eq!(film["notOut"], json!({"on": "2026-03-04"}), "{film}");
    let show = w
        .send(ask(json!({"kind": "tv", "tmdbId": 777, "seasons": [2]})))
        .await
        .json();
    assert_eq!(show["notOut"], json!({"on": "2026-04-05"}), "{show}");
    assert_eq!(show["seasons"][0]["notOut"], json!({"on": "2026-04-05"}));
    // In the list, and beside the title.
    let mine = w.send(get("/requests?mine=true").token(&alice)).await;
    let mine = mine.json();
    for r in mine["requests"].as_array().unwrap() {
        assert!(r["notOut"]["on"].is_string(), "{r}");
    }
    let d = w.send(get("/discover/tv/777").token(&alice)).await.json();
    assert_eq!(d["request"]["notOut"], json!({"on": "2026-04-05"}));
    // With a season that is out only that other one says it.
    let more = w
        .send(ask(json!({"kind": "tv", "tmdbId": 777, "seasons": [1]})))
        .await
        .json();
    assert!(more["notOut"].is_null(), "{more}");
    assert!(more["seasons"][0]["notOut"].is_null(), "{more}");
    let old = w
        .send(ask(json!({"kind": "movie", "tmdbId": 603})))
        .await
        .json();
    assert!(old["notOut"].is_null(), "{old}");
}

/// A library somebody may not open says nothing of what is in it: the title reads as one that is not here. Asking for it ends
/// like asking for a blocked one, with no reason that tells it apart.
#[tokio::test]
async fn a_title_in_a_closed_library_reads_as_not_here_and_can_not_be_asked_for() {
    let come = Arc::new(Come::default());
    let (w, svc) = rig_with(Some(Arc::clone(&come)));
    // Keeping something for later asks for nothing here: the request below is somebody else's.
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    svc.set_rights(&admin, Some(w.bob), &RequestRights::default())
        .unwrap();
    let (bob, root) = (w.login("bob").await, w.login("root").await);
    let kept = call(Method::PUT, "/requests/watchlist/movie/604", &bob, None);
    assert_eq!(w.send(kept).await.status, StatusCode::OK);
    *come.0.lock().unwrap() = vec![(603, w.movie), (604, w.secret_movie)];
    let body = json!({"kind": "movie", "tmdbId": 604});
    let asked = w
        .send(call(Method::POST, "/requests", &root, Some(body)))
        .await;
    svc.evaluate_open().unwrap();
    let at = format!("/requests/{}", asked.json()["id"].as_str().unwrap());
    let asked = w.send(get(&at).token(&root)).await.json();
    assert_eq!(asked["state"], "available", "{asked}");
    assert_eq!(asked["userId"], w.root_user.to_string());
    let read = async |id: i64, who: &str| {
        let r = w
            .send(get(&format!("/discover/movie/{id}")).token(who))
            .await;
        let v = r.json();
        (v["inLibrary"].clone(), v["itemId"].is_string())
    };
    assert_eq!(read(604, &bob).await, (json!(false), false));
    assert_eq!(read(603, &bob).await, (json!(true), true));
    assert_eq!(read(604, &root).await, (json!(true), true));
    // Somebody else's fulfilled request does not tell it either, in the list of what was kept for later.
    let done = w.send(get("/requests/watchlist").token(&bob)).await.json();
    assert_eq!(done["titles"][0]["tmdbId"], 604, "{done}");
    assert_eq!(done["titles"][0]["itemId"], Value::Null);
    assert_eq!(done["titles"][0]["request"], Value::Null, "{done}");
    let ask = async |id: i64, who: &str| {
        let body = json!({"kind": "movie", "tmdbId": id});
        w.send(call(Method::POST, "/requests", who, Some(body)))
            .await
    };
    let no = ask(604, &bob).await;
    assert_eq!(no.status, StatusCode::FORBIDDEN);
    assert_eq!(no.json()["code"], "request_blocked");
    assert_eq!(ask(603, &bob).await.status, StatusCode::OK);
}

/// Who may not ask for anything still finds what is here: the number in the catalogue leads to its page, and to nothing else.
#[tokio::test]
async fn without_the_right_to_ask_a_title_that_is_here_still_names_its_page() {
    let come = Arc::new(Come::default());
    let (w, svc) = rig_with(Some(Arc::clone(&come)));
    *come.0.lock().unwrap() = vec![(603, w.movie), (604, w.secret_movie)];
    let admin = Actor {
        id: w.root_user,
        admin: true,
    };
    let none = RequestRights {
        perm: RequestPerm::NONE,
        ..Default::default()
    };
    svc.set_rights(&admin, Some(w.bob), &none).unwrap();
    let bob = w.login("bob").await;
    let read = async |id: i64| {
        w.send(get(&format!("/discover/movie/{id}")).token(&bob))
            .await
    };
    let here = read(603).await;
    assert_eq!(here.status, StatusCode::OK);
    let v = here.json();
    assert_eq!(v["itemId"], w.movie.to_string());
    assert_eq!(v["inLibrary"], true);
    assert_eq!(v["card"]["tmdbId"], 603);
    for closed in [604, 605] {
        assert_eq!(read(closed).await.status, StatusCode::FORBIDDEN, "{closed}");
    }
}

/// What was kept for later and came is marked like every title of the library; what came into a closed library is not here.
#[tokio::test]
async fn a_title_that_came_moves_from_the_outside_list_to_the_favourites() {
    let come = Arc::new(Come::default());
    let (w, _svc) = rig_with(Some(Arc::clone(&come)));
    let bob = w.login("bob").await;
    for id in [603, 604, 605] {
        let uri = format!("/requests/watchlist/movie/{id}");
        let r = w.send(call(Method::PUT, &uri, &bob, None)).await;
        assert_eq!(r.status, StatusCode::OK);
    }
    *come.0.lock().unwrap() = vec![(603, w.movie), (604, w.secret_movie)];
    let list = async || {
        let v = w.send(get("/requests/watchlist").token(&bob)).await.json();
        let of = |t: &Value| (t["tmdbId"].as_i64().unwrap(), t["itemId"].clone());
        let mut l: Vec<_> = v["titles"].as_array().unwrap().iter().map(of).collect();
        l.sort_by_key(|x| x.0);
        l
    };
    let left = [(604, Value::Null), (605, Value::Null)];
    let first = list().await;
    assert_eq!(first[0], (603, json!(w.movie.to_string())));
    assert_eq!(first[1..], left);
    let marked = w.send(get("/items?favorite=true").token(&bob)).await.json();
    let marked = marked["items"].as_array().unwrap();
    assert_eq!(marked.len(), 1);
    assert_eq!(marked[0]["id"], w.movie.to_string());
    assert_eq!(list().await, left);
}
