//! Swiftly Wish on the settings page: the TMDB key route (the key never comes back) and the
//! read side of the rights row. Only administrators.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_api_swiftly::TmdbKeyStore;
use engine_domain::Result;
use serde_json::json;

use crate::common::{get, world};

#[derive(Default)]
struct Keys(Mutex<Option<String>>);

impl TmdbKeyStore for Keys {
    fn is_set(&self) -> Result<bool> {
        Ok(self.0.lock().unwrap().is_some())
    }
    fn set(&self, key: &str) -> Result<()> {
        *self.0.lock().unwrap() = Some(key.to_owned());
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}

/// A server running on the key built into the release: no key of its own saved.
struct BuiltIn;

impl TmdbKeyStore for BuiltIn {
    fn is_set(&self) -> Result<bool> {
        Ok(false)
    }
    fn built_in(&self) -> bool {
        true
    }
    fn set(&self, _key: &str) -> Result<()> {
        Ok(())
    }
    fn clear(&self) -> Result<()> {
        Ok(())
    }
}

/// A server that started on its own key while the release has a built-in one as well.
struct OwnOverBuiltIn(Keys);

impl TmdbKeyStore for OwnOverBuiltIn {
    fn is_set(&self) -> Result<bool> {
        self.0.is_set()
    }
    fn built_in(&self) -> bool {
        true
    }
    fn set(&self, key: &str) -> Result<()> {
        self.0.set(key)
    }
    fn clear(&self) -> Result<()> {
        self.0.clear()
    }
}

#[tokio::test]
async fn without_the_own_key_the_built_in_one_is_next() {
    let store = OwnOverBuiltIn(Keys(Mutex::new(Some("eyJown".into()))));
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::new(store) as Arc<dyn TmdbKeyStore>));
    let root = w.login("root").await;
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.json()["set"], true);
    assert_eq!(r.json()["builtIn"], false);
    let forget = get("/admin/metadata/tmdb")
        .method(Method::DELETE)
        .token(&root);
    let r = w.send(forget).await;
    assert_eq!(r.json()["set"], false);
    assert_eq!(r.json()["builtIn"], true);
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.json()["builtIn"], true);
}

#[tokio::test]
async fn the_admin_page_says_when_tmdb_runs_on_the_built_in_key() {
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::new(BuiltIn) as Arc<dyn TmdbKeyStore>));
    let root = w.login("root").await;
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.json()["set"], false);
    assert_eq!(r.json()["builtIn"], true);
    // Saving an own key of the person's replaces it: the answer no longer says built-in.
    let r = w
        .send(
            get("/admin/metadata/tmdb")
                .method(Method::PUT)
                .token(&root)
                .json(json!({ "key": "eyJabc" })),
        )
        .await;
    assert_eq!(r.json()["set"], true);
    assert_eq!(r.json()["builtIn"], false);
}

#[tokio::test]
async fn the_tmdb_key_goes_in_and_never_comes_back() {
    let keys = Arc::new(Keys::default());
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::clone(&keys) as Arc<dyn TmdbKeyStore>));
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let put = |t: &str, key: &str| {
        get("/admin/metadata/tmdb")
            .method(Method::PUT)
            .token(t)
            .json(json!({ "key": key }))
    };

    // Nothing set yet; only an administrator may ask or save.
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["set"], false);
    assert_eq!(
        w.send(get("/admin/metadata/tmdb").token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.send(put(&bob, "eyJabc")).await.status,
        StatusCode::FORBIDDEN
    );
    assert!(keys.0.lock().unwrap().is_none());

    // The same check as the wizard: empty, blanks and control characters are refused.
    for bad in ["", "   ", "two words", "tab\there"] {
        let r = w.send(put(&root, bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}");
    }
    assert!(keys.0.lock().unwrap().is_none());

    // A good key is stored trimmed, and the answer says only that one is set.
    let r = w.send(put(&root, "  eyJsecretvalue  ")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["set"], true);
    assert_eq!(r.json()["appliesAtNextStart"], true);
    assert_eq!(keys.0.lock().unwrap().as_deref(), Some("eyJsecretvalue"));
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.json()["set"], true);
    assert!(!String::from_utf8_lossy(&r.body).contains("secretvalue"));

    // It can be forgotten again, twice does no harm, and only by an administrator.
    let forget = |t: &str| get("/admin/metadata/tmdb").method(Method::DELETE).token(t);
    assert_eq!(w.send(forget(&bob)).await.status, StatusCode::FORBIDDEN);
    assert!(keys.0.lock().unwrap().is_some());
    for _ in 0..2 {
        let r = w.send(forget(&root)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(r.json()["set"], false);
    }
    assert!(keys.0.lock().unwrap().is_none());

    // The log says that it was saved and removed (once each), never the key.
    let log = w.send(get("/admin/activity").token(&root)).await;
    assert!(!String::from_utf8_lossy(&log.body).contains("secretvalue"));
    let log = log.json();
    let mut lines: Vec<&str> = log["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "AdminChange")
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [r#"tmdb key: "removed""#, r#"tmdb key: "saved""#]);
}

#[tokio::test]
async fn without_a_key_store_the_route_is_not_found() {
    let w = world();
    let root = w.login("root").await;
    let r = w.send(get("/admin/metadata/tmdb").token(&root)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

#[tokio::test]
async fn the_default_rights_row_can_be_read_and_changed_by_administrators_only() {
    use engine_db::Store;
    use engine_requests::arr::HttpConnector;
    use engine_requests::crypto::Seal;
    use engine_requests::{Requests, RequestsConfig};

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
        discover: None,
    });
    let mut w = world();
    w.app = w.app.clone().layer(Extension(svc));
    w.core
        .settings()
        .set_string(
            engine_core::settings::Key::SeerrUrl,
            "http://wish.invalid",
            1,
        )
        .unwrap();
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    assert_eq!(
        w.send(get("/admin/request-rights").token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    // Nothing saved: a normal user may request and see, and follows the server quota.
    let r = w.send(get("/admin/request-rights").token(&root)).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
    assert_eq!(r.json()["request"], true);
    assert_eq!(r.json()["manage"], false);
    assert_eq!(r.json()["quotaInherit"], true);

    // Change it: no 4K, own quota; the read shows what was saved.
    let body = json!({"rights": {"perm": 16384 | 32 | 262_144 | 524_288, "quotaMovies": 3, "quotaSeries": null, "quotaDays": 14}});
    let put = get("/admin/request-rights")
        .method(Method::PUT)
        .token(&root)
        .json(body);
    assert_eq!(w.send(put).await.status, StatusCode::OK);
    let r = w
        .send(get("/admin/request-rights").token(&root))
        .await
        .json();
    assert_eq!(r["request4k"], false);
    assert_eq!(r["quotaInherit"], false);
    assert_eq!(
        (r["quotaMovies"].clone(), r["quotaDays"].clone()),
        (json!(3), json!(14))
    );
    assert!(r["quotaSeries"].is_null());

    // An unknown user is "not found".
    let r = w
        .send(get("/admin/request-rights?userId=00000000-0000-0000-0000-0000000000aa").token(&root))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

// ---- Wish admin routes: switch, approve with overrides, limits, blocklist, arr options ----

mod wish_routes {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Extension;
    use axum::http::{Method, StatusCode};
    use engine_db::Store;
    use engine_domain::requests::{ArrKind, RequestKind, RequestPerm, RequestRights, RequestState};
    use engine_domain::{Id, Result};
    use engine_requests::arr::{
        AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, ArrStatus, Fut, Named, QueueItem,
        RootFolder,
    };
    use engine_requests::crypto::Seal;
    use engine_requests::{Actor, ArrInput, NewRequest, Requests, RequestsConfig};
    use serde_json::json;

    use crate::common::{World, get, world};

    /// How Radarr takes a film: "ok", "refuse" (400) or "silent" (no answer ever); "key" refuses the key.
    type Mode = Arc<Mutex<&'static str>>;

    struct Fake(Mode);
    impl ArrApi for Fake {
        fn status(&self) -> Fut<'_, ArrStatus> {
            let mode = *self.0.lock().unwrap();
            Box::pin(async move {
                if mode == "key" {
                    return Err(ArrError::Unauthorized);
                }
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
            Box::pin(async { Ok(vec![]) })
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
            Box::pin(async { Ok(vec![]) })
        }
    }
    struct Conn(Mode);
    impl ArrConnector for Conn {
        fn connect(
            &self,
            _: &engine_domain::requests::ArrService,
            _: &str,
        ) -> std::result::Result<Box<dyn ArrApi>, ArrError> {
            Ok(Box::new(Fake(Arc::clone(&self.0))))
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

    /// bob manages requests, alice is a plain user without the "see all" right, root is admin.
    fn rig() -> (World, Requests, Id) {
        rig_with(&Mode::new(Mutex::new("ok")))
    }

    fn rig_with(radarr: &Mode) -> (World, Requests, Id) {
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
            connector: Arc::new(Conn(Arc::clone(radarr))),
            discover: None,
        })
        .with_blocklist(Arc::new(store.clone()))
        .with_ratings(Arc::new(store.clone()));
        // Film 20 is for everybody; nobody knows the rating of the others.
        engine_domain::requests::TitleRatingRepo::set_rating(&store, RequestKind::Movie, 20, "0")
            .unwrap();
        let mut w = world();
        for u in [w.alice, w.bob, w.root_user] {
            user_row(&store, u);
        }
        let admin = Actor {
            id: w.root_user,
            admin: true,
        };
        let mut m = RequestRights::default();
        m.grant(RequestPerm::MANAGE_REQUESTS);
        svc.set_rights(&admin, Some(w.bob), &m).unwrap();
        let mut p = RequestRights::default();
        p.revoke(RequestPerm::REQUEST_VIEW);
        svc.set_rights(&admin, Some(w.alice), &p).unwrap();
        let sid = svc
            .arr_create(
                &admin,
                ArrInput {
                    kind: ArrKind::Radarr,
                    name: "Radarr".into(),
                    url: "http://192.168.1.5:7878".into(),
                    api_key: Some("radarr-secret-key-1234".into()),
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
            .unwrap()
            .id
            .parse()
            .unwrap();
        w.app = w.app.clone().layer(Extension(svc.clone()));
        (w, svc, sid)
    }

    fn pending(svc: &Requests, owner: Id, tmdb: i64) -> Id {
        svc.create(
            &Actor {
                id: owner,
                admin: false,
            },
            NewRequest {
                kind: Some(RequestKind::Movie),
                tmdb_id: tmdb,
                title: format!("Title {tmdb}"),
                ..NewRequest::default()
            },
        )
        .unwrap()
        .id
    }

    fn call(uri: &str, m: Method, t: &str, body: serde_json::Value) -> crate::common::Req<'static> {
        get(uri).method(m).token(t).json(body)
    }

    /// "The key is wrong" says of which service, tested before saving, saved, and while a request is approved.
    #[tokio::test]
    async fn a_failed_connection_has_the_number_of_its_service() {
        let mode = Mode::new(Mutex::new("ok"));
        let (w, svc, sid) = rig_with(&mode);
        let root = w.login("root").await;
        let id = pending(&svc, w.alice, 20);
        let number = async |uri: &str, body: serde_json::Value| {
            let r = w.send(call(uri, Method::POST, &root, body)).await;
            assert_eq!(r.json()["code"], "invalid_request", "{uri}");
            r.json()["number"].as_str().unwrap_or_default().to_owned()
        };
        let probe =
            |kind: &str| json!({"kind": kind, "url": "http://192.168.1.5:7878", "apiKey": "x"});
        let saved = format!("/admin/arr/{sid}/test");
        let approve = format!("/requests/{id}/approve");
        assert_eq!(number("/admin/arr/test", probe("sonarr")).await, "E513");
        assert_eq!(number(&approve, json!({"root": "/gone"})).await, "E506");
        *mode.lock().unwrap() = "key";
        assert_eq!(number("/admin/arr/test", probe("radarr")).await, "E502");
        assert_eq!(number("/admin/arr/test", probe("sonarr")).await, "E512");
        assert_eq!(number(&saved, json!({})).await, "E502");
    }

    #[tokio::test]
    async fn arr_options_are_open_to_managers_not_to_plain_users() {
        let (w, _svc, _) = rig();
        let (alice, bob, root) = (
            w.login("alice").await,
            w.login("bob").await,
            w.login("root").await,
        );
        let ask = |t: &str| get("/requests/arr-options").token(t);
        assert_eq!(w.send(ask(&alice)).await.status, StatusCode::FORBIDDEN);
        let r = w.send(ask(&bob)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        let v = r.json();
        assert_eq!(v["services"][0]["profiles"][0]["id"], 4);
        assert_eq!(v["services"][0]["rootFolders"][0]["path"], "/media");
        let text = String::from_utf8_lossy(&r.body).to_string();
        assert!(
            !text.contains("192.168") && !text.contains("secret"),
            "{text}"
        );
        assert_eq!(w.send(ask(&root)).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn override_rules_route_is_admin_only_validated_and_round_trips() {
        let (w, _svc, _) = rig();
        let (bob, root) = (w.login("bob").await, w.login("root").await);
        let p = "/admin/request-overrides";
        let rule = json!({"name": "Anime", "genres": [16], "languages": ["ja"], "profileId": 7, "tags": [5]});
        assert_eq!(
            w.send(get(p).token(&bob)).await.status,
            StatusCode::FORBIDDEN
        );
        let put = |t: &str, b| call(p, Method::PUT, t, b);
        assert_eq!(
            w.send(put(&bob, json!({"rules": [rule.clone()]})))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(w.send(get(p).token(&root)).await.json()["rules"], json!([]));
        // No condition, unknown field: 400.
        for bad in [
            json!({"rules": [{"name": "x", "profileId": 1}]}),
            json!({"rules": [{"name": "x", "genres": [1]}]}),
            json!({"rules": [{"name": "x", "genres": [1], "tags": [1], "nope": 1}]}),
        ] {
            assert_eq!(
                w.send(put(&root, bad)).await.status,
                StatusCode::BAD_REQUEST
            );
        }
        let r = w.send(put(&root, json!({"rules": [rule]}))).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        let v = w.send(get(p).token(&root)).await.json();
        assert_eq!(v["rules"][0]["profileId"], 7);
        assert_eq!(v["rules"][0]["enabled"], true);
        assert!(!v["rules"][0]["id"].as_str().unwrap_or("").is_empty());
    }

    #[tokio::test]
    async fn switch_limits_and_rights_routes_are_admin_only_and_round_trip() {
        let (w, _svc, _) = rig();
        let (bob, root) = (w.login("bob").await, w.login("root").await);
        let sw = "/admin/request-auto-approve";
        assert_eq!(
            w.send(get(sw).token(&bob)).await.status,
            StatusCode::FORBIDDEN
        );
        let put = |t: &str, b| call(sw, Method::PUT, t, b);
        assert_eq!(
            w.send(put(&bob, json!({"movie": true}))).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(w.send(get(sw).token(&root)).await.json()["movie"], false);
        let r = w
            .send(put(&root, json!({"movie": true, "tv4k": true})))
            .await;
        assert_eq!(r.status, StatusCode::OK);
        let v = w.send(get(sw).token(&root)).await.json();
        assert_eq!(
            (v["movie"].clone(), v["tv"].clone(), v["tv4k"].clone()),
            (json!(true), json!(false), json!(true))
        );
        assert_eq!(
            w.send(put(&root, json!({"nonsense": 1}))).await.status,
            StatusCode::BAD_REQUEST
        );
        // The season limit: global default and per person.
        let q = "/admin/request-quota";
        let r = w
            .send(call(
                q,
                Method::PUT,
                &root,
                json!({"movies": 5, "series": 2, "seasons": 6, "days": 7}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(w.send(get(q).token(&root)).await.json()["seasons"], 6);
        assert_eq!(
            w.send(get(q).token(&bob)).await.status,
            StatusCode::FORBIDDEN
        );
        let body = json!({"userId": w.alice.to_string(), "rights": {"perm": 16384 | 32 | 262_144 | 524_288, "quotaSeasons": 3, "quotaMovies": 1, "quotaSeries": null, "quotaDays": 7}});
        assert_eq!(
            w.send(call("/admin/request-rights", Method::PUT, &root, body))
                .await
                .status,
            StatusCode::OK
        );
        let r = w
            .send(get(&format!("/admin/request-rights?userId={}", w.alice)).token(&root))
            .await
            .json();
        assert_eq!(r["quotaSeasons"], 3);
    }

    #[tokio::test]
    async fn the_stuck_days_route_is_admin_only_and_checks_its_range() {
        let (w, _svc, _) = rig();
        let (bob, root) = (w.login("bob").await, w.login("root").await);
        let sw = "/admin/request-stuck";
        assert_eq!(
            w.send(get(sw).token(&bob)).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            w.send(call(sw, Method::PUT, &bob, json!({"days": 3})))
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(w.send(get(sw).token(&root)).await.json()["days"], 7);
        let r = w
            .send(call(sw, Method::PUT, &root, json!({"days": 14})))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(w.send(get(sw).token(&root)).await.json()["days"], 14);
        for bad in [
            json!({"days": 0}),
            json!({"days": 400}),
            json!({"days": 3, "x": 1}),
            json!({}),
        ] {
            assert_eq!(
                w.send(call(sw, Method::PUT, &root, bad)).await.status,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn approve_takes_overrides_and_decline_can_block() {
        let (w, svc, sid) = rig();
        let (alice, bob, root) = (
            w.login("alice").await,
            w.login("bob").await,
            w.login("root").await,
        );
        let mine = pending(&svc, w.alice, 10);
        let bobs = pending(&svc, w.bob, 11);
        let ap = |id: Id, t: &str, b: serde_json::Value| {
            call(&format!("/requests/{id}/approve"), Method::POST, t, b)
        };
        // Rights: a plain owner may not approve; somebody else's id is "not found" for alice.
        assert_eq!(
            w.send(ap(mine, &alice, json!({}))).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            w.send(ap(bobs, &alice, json!({}))).await.status,
            StatusCode::NOT_FOUND
        );
        // A wrong choice, an unknown field: 400, and the request stays pending.
        for bad in [
            json!({"profile": 99}),
            json!({"bogus": 1}),
            json!({"server": "00000000-0000-0000-0000-0000000000aa"}),
        ] {
            assert_eq!(
                w.send(ap(mine, &bob, bad)).await.status,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            w.send(get(&format!("/requests/{mine}")).token(&bob))
                .await
                .json()["state"],
            "pending"
        );
        let r = w
            .send(ap(
                mine,
                &bob,
                json!({"server": sid.to_string(), "profile": 4, "root": "/media", "tags": []}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        let v = r.json();
        assert_eq!(
            (v["profileId"].clone(), v["rootFolder"].clone()),
            (json!(4), json!("/media"))
        );
        // The answer does not wait for Radarr; what came of it is on the request soon after.
        assert_eq!(v["state"], "approved");
        let mut state = json!(null);
        for _ in 0..500 {
            let uri = format!("/requests/{mine}");
            state = w.send(get(&uri).token(&bob)).await.json()["state"].clone();
            if state != "approved" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(state, "processing");
        // No body at all still approves (old clients).
        let r = w
            .send(
                get(&format!("/requests/{bobs}/approve"))
                    .method(Method::POST)
                    .token(&bob),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());

        // Decline with a reason; blocking is for administrators.
        let a = pending(&svc, w.alice, 12);
        let dec = |id: Id, t: &str, b| call(&format!("/requests/{id}/decline"), Method::POST, t, b);
        let r = w
            .send(dec(
                a,
                &bob,
                json!({"reason": "x".repeat(400), "block": true}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        let r = w
            .send(dec(
                a,
                &root,
                json!({"reason": "x".repeat(400), "block": true}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(r.json()["state"], "declined");
        assert_eq!(r.json()["error"].as_str().unwrap().chars().count(), 300);
        let list = w
            .send(get("/admin/request-blocklist").token(&root))
            .await
            .json();
        assert_eq!(list["entries"][0]["tmdbId"], 12);
        assert_eq!(list["entries"][0]["kind"], "movie");
    }

    #[tokio::test]
    async fn an_approval_radarr_refuses_is_answered_first_and_fails_after() {
        let (w, svc, _) = rig_with(&Mode::new(Mutex::new("refuse")));
        let bob = w.login("bob").await;
        let id = pending(&svc, w.alice, 10);
        let uri = format!("/requests/{id}");
        let r = w
            .send(call(
                &format!("{uri}/approve"),
                Method::POST,
                &bob,
                json!({}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(r.json()["state"], "approved");
        let mut v = json!(null);
        for _ in 0..500 {
            v = w.send(get(&uri).token(&bob)).await.json();
            if v["state"] != "approved" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(v["state"], "failed");
        assert!(
            v["error"].as_str().unwrap().contains("Path is invalid"),
            "{v}"
        );
    }

    #[tokio::test]
    async fn approve_retry_and_mark_unavailable_answer_while_radarr_is_silent() {
        let radarr = Mode::new(Mutex::new("refuse"));
        let (w, svc, _) = rig_with(&radarr);
        let bob = w.login("bob").await;
        let admin = Actor {
            id: w.root_user,
            admin: true,
        };
        let fresh = pending(&svc, w.alice, 10);
        let failed = pending(&svc, w.alice, 11);
        svc.approve(&admin, failed).unwrap();
        let r = svc.dispatch(failed).await.unwrap();
        assert_eq!(r.state, RequestState::Failed);
        let there = pending(&svc, w.alice, 12);
        svc.mark_available(&admin, there).unwrap();

        *radarr.lock().unwrap() = "silent";
        let mut waiting = Vec::new();
        for (id, what) in [
            (fresh, "approve"),
            (failed, "retry"),
            (there, "mark-unavailable"),
        ] {
            let uri = format!("/requests/{id}/{what}");
            let answer = w.send(call(&uri, Method::POST, &bob, json!({})));
            let Ok(r) = tokio::time::timeout(Duration::from_secs(5), answer).await else {
                waiting.push(what);
                continue;
            };
            assert_eq!(r.status, StatusCode::OK, "{what}: {:?}", r.json());
            assert_eq!(r.json()["state"], "approved", "{what}");
        }
        assert!(waiting.is_empty(), "these wait for Radarr: {waiting:?}");
    }

    #[tokio::test]
    async fn an_age_limit_hides_what_others_asked_for() {
        let (w, svc, _sid) = rig();
        let (alice, bob) = (w.login("alice").await, w.login("bob").await);
        let who = Actor {
            id: w.root_user,
            admin: true,
        };
        // Alice may see everybody's requests, as people may from the start.
        svc.set_rights(&who, Some(w.alice), &RequestRights::default())
            .unwrap();
        let (mine, theirs) = (pending(&svc, w.alice, 20), pending(&svc, w.bob, 21));
        let unrated = pending(&svc, w.alice, 22);
        let seen = async |t: &str| {
            let v = w.send(get("/requests").token(t)).await.json();
            let one = w.send(get(&format!("/requests/{theirs}")).token(t)).await;
            (v["requests"].as_array().unwrap().len(), one.status)
        };
        assert_eq!(seen(&alice).await, (3, StatusCode::OK));
        for u in [w.alice, w.bob] {
            engine_domain::UserRepo::set_policy(
                &w.repos,
                u,
                engine_domain::Policy {
                    parental_rating: Some("6".into()),
                    ..engine_domain::Policy::default()
                },
            )
            .unwrap();
        }
        assert_eq!(seen(&alice).await, (1, StatusCode::NOT_FOUND));
        let own = w
            .send(get(&format!("/requests/{mine}")).token(&alice))
            .await;
        assert_eq!(own.status, StatusCode::OK);
        // Their own one without a known rating is hidden as well, not deleted.
        let hidden = w
            .send(get(&format!("/requests/{unrated}")).token(&alice))
            .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        // Bob decides about requests and has to see them all.
        assert_eq!(seen(&bob).await, (3, StatusCode::OK));
    }

    #[tokio::test]
    async fn declining_one_request_leaves_the_others_of_the_person_pending() {
        let (w, svc, _sid) = rig();
        let (alice, root) = (w.login("alice").await, w.login("root").await);
        let ids = [
            pending(&svc, w.alice, 20),
            pending(&svc, w.alice, 21),
            pending(&svc, w.alice, 22),
        ];
        for block in [false, true] {
            let r = w
                .send(call(
                    &format!("/requests/{}/decline", ids[0]),
                    Method::POST,
                    &root,
                    json!({"reason": "Passt nicht", "block": block}),
                ))
                .await;
            // The second round finds it declined already: only the first changes anything.
            if !block {
                assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
            }
        }
        let list = w
            .send(get("/requests?mine=true").token(&alice))
            .await
            .json();
        for row in list["requests"].as_array().unwrap() {
            let declined = row["id"] == json!(ids[0].to_string());
            assert_eq!(
                row["state"],
                if declined { "declined" } else { "pending" },
                "{row}"
            );
            assert_eq!(row["error"].is_null(), !declined, "{row}");
        }
    }

    #[tokio::test]
    async fn the_blocklist_routes_list_add_and_remove_for_admins_only() {
        let (w, svc, _) = rig();
        let (alice, bob, root) = (
            w.login("alice").await,
            w.login("bob").await,
            w.login("root").await,
        );
        let url = "/admin/request-blocklist";
        for t in [&alice, &bob] {
            assert_eq!(
                w.send(get(url).token(t)).await.status,
                StatusCode::FORBIDDEN
            );
            let b = json!({"kind": "movie", "tmdbId": 5, "title": "T"});
            assert_eq!(
                w.send(call(url, Method::POST, t, b)).await.status,
                StatusCode::FORBIDDEN
            );
        }
        let b = json!({"kind": "movie", "tmdbId": 5, "title": "Bad", "reason": "no"});
        let r = w.send(call(url, Method::POST, &root, b)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        let id = r.json()["id"].as_str().unwrap().to_owned();
        // No id, or a request that is not declined: 400.
        let bad = json!({"kind": "movie", "title": "Bad"});
        assert_eq!(
            w.send(call(url, Method::POST, &root, bad)).await.status,
            StatusCode::BAD_REQUEST
        );
        let open = pending(&svc, w.alice, 20);
        let r = w
            .send(call(
                url,
                Method::POST,
                &root,
                json!({"requestId": open.to_string()}),
            ))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        // The service refuses the title with its own key.
        let e = svc
            .create(
                &Actor {
                    id: w.alice,
                    admin: false,
                },
                NewRequest {
                    kind: Some(RequestKind::Movie),
                    tmdb_id: 5,
                    title: "Bad".into(),
                    ..NewRequest::default()
                },
            )
            .unwrap_err();
        let (status, code, msg) = engine_api_swiftly::error::describe(&e);
        assert_eq!((status, code), (StatusCode::FORBIDDEN, "request_blocked"));
        assert!(msg.contains("gesperrt"));
        assert_eq!(
            w.send(call(
                &format!("{url}/{id}"),
                Method::DELETE,
                &bob,
                json!({})
            ))
            .await
            .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            w.send(call(
                &format!("{url}/{id}"),
                Method::DELETE,
                &root,
                json!({})
            ))
            .await
            .status,
            StatusCode::OK
        );
        assert_eq!(
            w.send(call(
                &format!("{url}/{id}"),
                Method::DELETE,
                &root,
                json!({})
            ))
            .await
            .status,
            StatusCode::NOT_FOUND
        );
    }

    #[allow(dead_code)]
    fn _unused(_: Result<()>) {}
}
