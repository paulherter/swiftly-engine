//! Deleting a request with its files and the cleanup rule over the HTTP routes: rights, input
//! checks and the dry list. The rule itself is covered in engine-requests.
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
use engine_requests::{Actor, RELEASED, Released, Requests, RequestsConfig};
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
                    release_date: None,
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
                        episodes: 4,
                        total: 4,
                        air_date: None,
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

/// Every way of deleting files released.
pub(crate) const OPEN: Released = Released {
    after_watching: true,
    with_files: true,
    delete_title: true,
};

/// A Radarr is connected.
pub(crate) fn connect(store: &Store) {
    let id = Id::from_bytes([42; 16]);
    let set = "INSERT INTO arr_service(id, kind, name, url) VALUES (?1, 'radarr', 'Radarr', 'http://radarr.invalid')";
    let put = store.db().write_blocking(move |tx| {
        tx.conn().execute(set, [id.as_bytes().to_vec()]).unwrap();
        Ok(())
    });
    put.unwrap();
}

/// The switch for deleting a title opens nothing else: the older way refuses, and nobody offers it.
#[tokio::test]
async fn the_switch_for_deleting_a_title_leaves_the_older_way_shut() {
    let (w, store) = rig_with(Released {
        delete_title: true,
        ..RELEASED
    });
    connect(&store);
    let root = w.login("root").await;
    let system = w.send(get("/system")).await.json();
    let names = system["features"].as_array().unwrap();
    assert!(names.iter().any(|f| f == "delete-title"), "{system}");
    assert_eq!(
        offered(&w, &root).await,
        [false; 2],
        "wish-cleanup is not offered"
    );
    let made = w
        .send(call(
            Method::POST,
            "/requests",
            &root,
            Some(json!({"kind": "movie", "tmdbId": 603})),
        ))
        .await
        .json();
    let url = format!("/requests/{}/delete-files", made["id"].as_str().unwrap());
    let r = w.send(call(Method::POST, &url, &root, None)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let said = r.json()["message"].as_str().unwrap().to_owned();
    assert!(said.contains("noch nicht freigegeben"), "{said}");
}

/// The sign is there only where somebody could delete: a service is connected, and the requests are ours.
#[tokio::test]
async fn deleting_a_title_is_not_named_without_a_service() {
    let (w, store) = rig_with(OPEN);
    let named = async || {
        let system = w.send(get("/system")).await.json();
        let names = system["features"].as_array().unwrap();
        names.iter().any(|f| f == "delete-title")
    };
    assert!(!named().await, "nothing is connected");
    connect(&store);
    assert!(named().await);
}

fn rig() -> (World, Store) {
    rig_with(OPEN)
}

/// Deletes only with a service (the position the older tests describe). [`rig_own`] is the one that also deletes what no service knows.
pub(crate) fn rig_with(released: Released) -> (World, Store) {
    rig_of(released, false)
}

pub(crate) fn rig_own(released: Released) -> (World, Store) {
    rig_of(released, true)
}

fn rig_of(released: Released, own_way: bool) -> (World, Store) {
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
        discover: Some(Arc::new(Tmdb)),
    })
    .with_blocklist(Arc::new(store.clone()))
    .with_watchlist(Arc::new(store.clone()))
    .with_cleanup(Arc::new(store.clone()))
    .with_delete_asks(Arc::new(store.clone()))
    .with_released(released)
    .with_own_way(own_way);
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
    w.app = w.app.clone().layer(axum::Extension(svc));
    (w, store)
}

pub(crate) fn call<'a>(
    m: Method,
    uri: &str,
    t: &str,
    body: Option<Value>,
) -> crate::common::Req<'a> {
    let r = get(uri).method(m).token(t);
    match body {
        Some(b) => r.json(b),
        None => r,
    }
}

#[tokio::test]
async fn only_an_admin_reads_and_sets_the_cleanup_rule() {
    let (w, _svc) = rig();
    let (root, bob, alice) = (
        w.login("root").await,
        w.login("bob").await,
        w.login("alice").await,
    );
    let r = w
        .send(call(Method::GET, "/admin/request-cleanup", &root, None))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.json(),
        json!({"movie": {"enabled": false, "days": 30}, "tv": {"enabled": false, "days": 30}})
    );
    let on = json!({"movie": {"enabled": true, "days": 14}, "tv": {"enabled": false, "days": 30}});
    for t in [&bob, &alice] {
        for (m, u, b) in [
            (Method::GET, "/admin/request-cleanup", None),
            (Method::PUT, "/admin/request-cleanup", Some(on.clone())),
            (Method::GET, "/admin/request-cleanup/due", None),
        ] {
            assert_eq!(
                w.send(call(m, u, t, b)).await.status,
                StatusCode::FORBIDDEN,
                "{u}"
            );
        }
    }
    let r = w
        .send(call(
            Method::PUT,
            "/admin/request-cleanup",
            &root,
            Some(on.clone()),
        ))
        .await;
    assert_eq!((r.status, r.json()), (StatusCode::OK, on.clone()));
    let r = w
        .send(call(Method::GET, "/admin/request-cleanup", &root, None))
        .await;
    assert_eq!(r.json(), on);
    // Nothing watched: the dry list is empty.
    let r = w
        .send(call(Method::GET, "/admin/request-cleanup/due", &root, None))
        .await;
    assert_eq!(r.json(), json!({"titles": []}));
    // Days out of range, unknown fields and a missing login are refused.
    for bad in [
        json!({"movie": {"enabled": true, "days": 0}}),
        json!({"movie": {"enabled": true, "days": 99999}}),
        json!({"movie": {"enabled": true, "days": 3, "x": 1}}),
    ] {
        let r = w
            .send(call(
                Method::PUT,
                "/admin/request-cleanup",
                &root,
                Some(bad),
            ))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        w.send(get("/admin/request-cleanup")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn deleting_with_files_is_for_admins_and_checks_its_input() {
    let (w, _svc) = rig();
    let (root, bob, alice) = (
        w.login("root").await,
        w.login("bob").await,
        w.login("alice").await,
    );
    let made = w
        .send(call(
            Method::PUT,
            "/requests/watchlist/movie/603",
            &bob,
            None,
        ))
        .await
        .json();
    let id = made["auto"]["request"]["id"].as_str().unwrap().to_owned();
    let url = format!("/requests/{id}/delete-files");
    // The owner and a plain user may not; the request stays.
    for t in [&bob, &alice] {
        let r = w.send(call(Method::POST, &url, t, None)).await;
        assert!(
            r.status == StatusCode::FORBIDDEN || r.status == StatusCode::NOT_FOUND,
            "{:?}",
            r.status
        );
    }
    assert_eq!(
        w.send(get("/requests?mine=true").token(&bob)).await.json()["requests"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Bad body, seasons of a movie, unknown id.
    let r = w
        .send(call(Method::POST, &url, &root, Some(json!({"nope": 1}))))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(call(
            Method::POST,
            &url,
            &root,
            Some(json!({"seasons": [1]})),
        ))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(call(
            Method::POST,
            "/requests/nope/delete-files",
            &root,
            None,
        ))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // The admin removes it. It was never sent to a service, so no file was deleted, and the answer says so.
    let r = w.send(call(Method::POST, &url, &root, None)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(
        r.json(),
        json!({"deleted": false, "kept": 0, "requestRemoved": true})
    );
    assert_eq!(
        w.send(get("/requests?mine=true").token(&bob)).await.json()["requests"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        w.send(call(Method::POST, &url, &root, None)).await.status,
        StatusCode::NOT_FOUND
    );
}

/// The names under `features` of `GET /system` and of the hidden switch.
async fn offered(w: &World, root: &str) -> [bool; 2] {
    let mut out = [false; 2];
    for (o, p) in out.iter_mut().zip(["/system", "/admin/advanced"]) {
        let v = w.send(get(p).token(root)).await.json();
        let l = v["features"].as_array().unwrap();
        assert!(l.contains(&json!("wish-overrides")), "{p}: {v}");
        *o = l.contains(&json!("wish-cleanup"));
    }
    out
}

#[tokio::test]
async fn a_rule_that_is_not_released_does_not_exist_and_what_was_stored_stays() {
    use engine_domain::SettingRepo;
    let (w, store) = rig_with(Released {
        after_watching: false,
        with_files: true,
        delete_title: true,
    });
    let was = json!({"movie": {"enabled": true, "days": 1}, "tv": {"enabled": true, "days": 1}});
    store.set("requests.cleanup", was.clone(), 1).unwrap();
    let off = json!({"movie": {"enabled": false, "days": 9}});
    // The answer to an unknown path, but for the number of the request.
    let body = |r: crate::common::Resp| {
        let mut v = r.json();
        v["requestId"].take();
        v
    };
    let root = w.login("root").await;
    let missing = body(w.send(get("/admin/no-such-route").token(&root)).await);
    for who in ["root", "bob"] {
        let t = w.login(who).await;
        for (m, u, b) in [
            (Method::GET, "/admin/request-cleanup", None),
            (Method::PUT, "/admin/request-cleanup", Some(off.clone())),
            (
                Method::PUT,
                "/admin/request-cleanup",
                Some(json!({"no": 1})),
            ),
            (Method::GET, "/admin/request-cleanup/due", None),
        ] {
            let r = w.send(call(m, u, &t, b)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{who} {u}");
            assert_eq!(body(r), missing, "{who} {u}");
        }
    }
    assert_eq!(store.get("requests.cleanup").unwrap(), Some(was));
}

#[tokio::test]
async fn deleting_with_files_is_offered_only_once_it_is_released() {
    for (released, offer) in [(OPEN, true), (RELEASED, RELEASED.with_files)] {
        let (w, store) = rig_with(released);
        connect(&store);
        let root = w.login("root").await;
        assert_eq!(offered(&w, &root).await, [offer; 2], "{released:?}");
        // The name an app looks for before it offers to delete a title.
        let system = w.send(get("/system")).await.json();
        let names = system["features"].as_array().unwrap();
        let named = |n: &str| names.iter().any(|f| f == n);
        assert_eq!(
            named("delete-title"),
            released.delete_title,
            "{released:?}: {system}"
        );
        assert!(!named("wish-delete-files"), "{released:?}: {system}");
    }
    assert_eq!(
        [RELEASED.with_files, RELEASED.delete_title],
        [false, true],
        "deleting a title is released, deleting a request with its files is not"
    );
}

#[tokio::test]
async fn a_delete_with_files_that_is_not_released_says_so_and_only_the_request_can_go() {
    let (w, _store) = rig_with(Released {
        after_watching: true,
        with_files: false,
        delete_title: true,
    });
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let made = w
        .send(call(
            Method::PUT,
            "/requests/watchlist/movie/603",
            &bob,
            None,
        ))
        .await
        .json();
    let id = made["auto"]["request"]["id"].as_str().unwrap().to_owned();
    let url = format!("/requests/{id}/delete-files");
    assert_eq!(
        w.send(call(Method::POST, &url, &bob, None)).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(call(Method::POST, &url, &root, None)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let said = r.json().to_string();
    assert!(said.contains("Es wurde nichts gelöscht."), "{said}");
    let one = format!("/requests/{id}");
    assert_eq!(w.send(get(&one).token(&root)).await.status, StatusCode::OK);
    let r = w.send(call(Method::DELETE, &one, &root, None)).await;
    assert!(r.status.is_success(), "{:?}", r.status);
    assert_eq!(
        w.send(get(&one).token(&root)).await.status,
        StatusCode::NOT_FOUND
    );
}

/// A title that came with the move from a Seerr is news only when it surely arrived here: its number in Radarr is known.
#[tokio::test]
async fn a_moved_request_says_so_until_it_is_sure_that_its_title_arrived_here() {
    use engine_domain::requests::{RequestRepo, RequestState};
    let (w, store) = rig_with(RELEASED);
    connect(&store);
    let root = w.login("root").await;
    let made = w
        .send(call(
            Method::POST,
            "/requests",
            &root,
            Some(json!({"kind": "movie", "tmdbId": 603})),
        ))
        .await
        .json();
    let id: Id = made["id"].as_str().unwrap().parse().unwrap();
    let mut here = RequestRepo::get(&store, id).unwrap();
    here.state = RequestState::Available;
    here.arr_id = None;
    RequestRepo::update(&store, &here).unwrap();
    for (n, tmdb, number) in [(1, 604, None), (2, 605, Some(9))] {
        let mut r = here.clone();
        r.id = engine_requests::seerr_id("request", n);
        r.tmdb_id = Some(tmdb);
        r.arr_id = number;
        RequestRepo::insert(&store, &r).unwrap();
    }
    let l = w.send(get("/requests").token(&root)).await.json();
    let rows = l["requests"].as_array().unwrap();
    let says = |tmdb: i64| {
        let r = rows.iter().find(|r| r["tmdbId"] == tmdb).unwrap();
        r.get("imported").cloned()
    };
    assert_eq!(says(603), None, "asked for here");
    assert_eq!(
        says(604),
        Some(json!(true)),
        "it may have been there long ago"
    );
    assert_eq!(says(605), None, "it was missing after the move");
}
