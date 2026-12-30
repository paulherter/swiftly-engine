//! SETUP-1: the wizard routes after `POST /setup`. One test per route plus AC-W1, W2, W6 and the
//! negative cases (no session, not an admin, CSRF missing, switched off, bad input). The folder
//! rules (AC-W4, W5) run against the real backend in `engine-server/tests/setup_wizard.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use engine_api_swiftly::{
    Browse, BrowseEntry, FolderInfo, HealthBoard, ImportRequest, ImportService, ImportSource,
    LibraryInput, MetadataChoice, ProbeFuture, SavedLibraries, ScanTrigger, SeerrProbe, ServerInfo,
    SetupBackend, SetupDisabled, V1State,
};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::{Id, NewUser, Policy, Result, UserRepo};
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const SERVER_ID: [u8; 16] = [7; 16];

#[derive(Default)]
struct Fake {
    saved: Mutex<Vec<LibraryInput>>,
    metadata: Mutex<Vec<(String, String, Option<String>)>>,
    seerr: Mutex<Vec<(String, String)>>,
    saved_url: Mutex<Option<String>>,
    probe: Mutex<SeerrProbe>,
    /// Libraries that exist already and get another kind.
    retyped: Mutex<Vec<Id>>,
    left: Mutex<Vec<String>>,
}

impl SetupBackend for Fake {
    fn folders(&self) -> Result<Vec<FolderInfo>> {
        Ok(vec![FolderInfo {
            path: "/media/Filme".into(),
            name: "Filme".into(),
            kind: "movies".into(),
            video_count: 3,
            readable: true,
            left_out: false,
        }])
    }
    fn browse(&self, path: Option<&Path>) -> Result<Browse> {
        Ok(Browse {
            path: path.map(|p| p.display().to_string()),
            parent: None,
            entries: vec![BrowseEntry {
                name: "Filme".into(),
                path: "/media/Filme".into(),
                readable: true,
            }],
        })
    }
    fn save_libraries(
        &self,
        libs: Vec<LibraryInput>,
        leave: Vec<String>,
    ) -> Result<SavedLibraries> {
        self.left.lock().unwrap().extend(leave);
        let n = libs.len() as u8;
        self.saved.lock().unwrap().extend(libs);
        Ok(SavedLibraries {
            created: (0..n).map(|i| Id::from_bytes([0x40 + i; 16])).collect(),
            changed: self.retyped.lock().unwrap().clone(),
        })
    }
    fn import_sources(&self) -> Result<Vec<ImportSource>> {
        Ok(vec![ImportSource {
            kind: "jellyfin".into(),
            path: "/config/import/jellyfin.db".into(),
            version: "10.11".into(),
            users: 3,
            items: 4210,
        }])
    }
    fn save_metadata(&self, l: &str, c: &str, k: Option<&str>) -> Result<()> {
        self.metadata
            .lock()
            .unwrap()
            .push((l.into(), c.into(), k.map(Into::into)));
        Ok(())
    }
    fn metadata(&self) -> Result<MetadataChoice> {
        Ok(MetadataChoice {
            language: "de".into(),
            country: "DE".into(),
            chosen: true,
        })
    }
    fn seerr_save(&self, url: &str, key: &str) -> Result<()> {
        self.seerr.lock().unwrap().push((url.into(), key.into()));
        Ok(())
    }
    fn seerr_saved(&self) -> Result<Option<String>> {
        Ok(self.saved_url.lock().unwrap().clone())
    }
    fn seerr_test(&self, _: String, _: String) -> ProbeFuture {
        let p = self.probe.lock().unwrap().clone();
        Box::pin(async move { p })
    }
}

#[derive(Default)]
struct Scans(Mutex<Vec<Id>>);
impl ScanTrigger for Scans {
    fn trigger(&self, library: Id) {
        self.0.lock().unwrap().push(library);
    }
}

struct W {
    app: Router,
    core: Core,
    repos: FakeRepos,
    fake: Arc<Fake>,
    scans: Arc<Scans>,
}

fn world(backend: bool, disabled: bool) -> W {
    let repos = FakeRepos::new();
    let core = Core::new(
        Repos::from_one(repos.clone()),
        CoreConfig {
            server_id: Id::from_bytes(SERVER_ID),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    let fake = Arc::new(Fake::default());
    let scans = Arc::new(Scans::default());
    let mut app = engine_api_swiftly::router(V1State {
        core: core.clone(),
        health: HealthBoard::default(),
        scan: Arc::clone(&scans) as Arc<dyn ScanTrigger>,
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: Some("tok-1".into()),
        setup_token_file: None,
    });
    if backend {
        app = app.layer(axum::Extension(Arc::clone(&fake) as Arc<dyn SetupBackend>));
    }
    if disabled {
        app = app.layer(axum::Extension(SetupDisabled));
    }
    W {
        app,
        core,
        repos,
        fake,
        scans,
    }
}

struct R {
    status: StatusCode,
    cookies: Vec<String>,
    json: Value,
}

async fn send(
    app: &Router,
    m: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> R {
    let mut b = Request::builder()
        .method(m)
        .uri(uri)
        .header(header::HOST, "engine.lan:8096");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    R {
        status,
        cookies,
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn cookie_value(cookies: &[String], name: &str) -> String {
    cookies
        .iter()
        .find_map(|c| c.strip_prefix(&format!("{name}=")))
        .and_then(|v| v.split(';').next())
        .unwrap()
        .to_owned()
}

/// `POST /setup` with the token; returns the bearer.
async fn first_admin(w: &W) -> String {
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-1")],
        Some(json!({"username": "admin", "password": "long enough pw"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    r.json["token"].as_str().unwrap().to_owned()
}

fn bearer(t: &str) -> String {
    format!("Bearer {t}")
}

/// A signed-in non-admin.
async fn plain_user(w: &W) -> String {
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "kid".into(),
            password_hash: Some(engine_auth::hash_password("kid password").unwrap()),
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let r = send(
        &w.app,
        Method::POST,
        "/auth/login",
        &[],
        Some(json!({"username": "kid", "password": "kid password", "deviceId": "k1"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    r.json["token"].as_str().unwrap().to_owned()
}

/// Every wizard route with a valid body.
fn all_routes() -> Vec<(Method, &'static str, Option<Value>)> {
    vec![
        (Method::GET, "/setup/detect", None),
        (Method::GET, "/setup/browse", None),
        (Method::GET, "/setup/detect/import", None),
        (
            Method::PUT,
            "/setup/libraries",
            Some(
                json!({"libraries": [{"path": "/media/Filme", "name": "Filme", "kind": "movies"}]}),
            ),
        ),
        (
            Method::PUT,
            "/setup/metadata",
            Some(json!({"language": "de-DE", "country": "DE"})),
        ),
        (
            Method::POST,
            "/setup/seerr/test",
            Some(json!({"url": "http://seerr:5055", "apiKey": "k"})),
        ),
        (
            Method::PUT,
            "/setup/seerr",
            Some(json!({"url": "http://seerr:5055", "apiKey": "k"})),
        ),
        (Method::GET, "/setup/seerr", None),
        (Method::POST, "/setup/complete", None),
        (Method::GET, "/setup/metadata", None),
    ]
}

#[tokio::test]
async fn ac_w1_fresh_server_asks_for_setup_and_refuses_a_stranger() {
    let w = world(true, false);
    let r = send(&w.app, Method::GET, "/system", &[], None).await;
    assert_eq!(r.json["setupRequired"], true);
    assert_eq!(r.json["setupPending"], false);
    // no token, wrong token: 403
    for t in [None, Some("nope")] {
        let h: Vec<(&str, &str)> = t
            .map(|t| ("x-swiftly-setup-token", t))
            .into_iter()
            .collect();
        let r = send(
            &w.app,
            Method::POST,
            "/setup",
            &h,
            Some(json!({"username": "a", "password": "long enough pw"})),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    // the wizard routes are closed before any admin exists
    let r = send(&w.app, Method::GET, "/setup/detect", &[], None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn ac_w2_password_minimum_second_setup_and_parallel_creates() {
    let w = world(true, false);
    let h = [("x-swiftly-setup-token", "tok-1")];
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &h,
        Some(json!({"username": "a", "password": "1234567"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &h,
        Some(json!({"username": "a", "password": "12345678"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert!(r.json["token"].as_str().is_some());
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &h,
        Some(json!({"username": "b", "password": "12345678"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // 20 parallel creates make exactly one admin
    let w = world(true, false);
    let tasks: Vec<_> = (0..20)
        .map(|i| {
            let app = w.app.clone();
            tokio::spawn(async move {
                send(
                    &app,
                    Method::POST,
                    "/setup",
                    &[("x-swiftly-setup-token", "tok-1")],
                    Some(json!({"username": format!("u{i}"), "password": "12345678"})),
                )
                .await
                .status
            })
        })
        .collect();
    let mut created = 0;
    for t in tasks {
        if t.await.unwrap() == StatusCode::CREATED {
            created += 1;
        }
    }
    assert_eq!(created, 1);
    assert!(!w.core.setup_required().unwrap());
}

#[tokio::test]
async fn ac_w6_reload_after_step_1_resumes_until_complete() {
    let w = world(true, false);
    let token = first_admin(&w).await;
    let auth = bearer(&token);
    // "Close the browser, reopen": the same session still opens the wizard routes ...
    let r = send(&w.app, Method::GET, "/system", &[], None).await;
    assert_eq!(
        (
            r.json["setupRequired"].clone(),
            r.json["setupPending"].clone()
        ),
        (json!(false), json!(true))
    );
    let r = send(
        &w.app,
        Method::GET,
        "/setup/detect",
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // ... and a fresh sign-in (same password) works too.
    let r = send(
        &w.app,
        Method::POST,
        "/auth/login",
        &[],
        Some(json!({"username": "admin", "password": "long enough pw", "deviceId": "again"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // complete ends it
    let r = send(
        &w.app,
        Method::POST,
        "/setup/complete",
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(
        (r.status, r.json["done"].clone()),
        (StatusCode::OK, json!(true))
    );
    let r = send(&w.app, Method::GET, "/system", &[], None).await;
    assert_eq!(r.json["setupPending"], false);
}

#[tokio::test]
async fn every_route_works_for_the_admin_with_the_contract_shapes() {
    let w = world(true, false);
    let auth = bearer(&first_admin(&w).await);
    let h = [("authorization", auth.as_str())];

    let r = send(&w.app, Method::GET, "/setup/detect", &h, None).await;
    assert_eq!(r.json["folders"][0]["videoCount"], 3);
    assert_eq!(r.json["folders"][0]["readable"], true);
    assert_eq!(r.json["folders"][0]["kind"], "movies");

    let r = send(&w.app, Method::GET, "/setup/browse?path=%2Fmedia", &h, None).await;
    assert_eq!(r.json["entries"][0]["name"], "Filme");

    let r = send(&w.app, Method::GET, "/setup/detect/import", &h, None).await;
    assert_eq!(r.json["sources"][0]["kind"], "jellyfin");
    assert_eq!(r.json["sources"][0]["users"], 3);

    let body = all_routes()[3].2.clone();
    let r = send(&w.app, Method::PUT, "/setup/libraries", &h, body).await;
    assert_eq!(
        (r.status, r.json["saved"].clone()),
        (StatusCode::OK, json!(true))
    );
    assert_eq!(w.fake.saved.lock().unwrap()[0].path, "/media/Filme");
    // the new library is scanned at once
    assert_eq!(w.scans.0.lock().unwrap().len(), 1);

    let r = send(
        &w.app,
        Method::PUT,
        "/setup/metadata",
        &h,
        Some(json!({"language": "de-DE", "country": "DE", "tmdbKey": " abc123 "})),
    )
    .await;
    assert_eq!(r.json["saved"], true);
    assert_eq!(
        w.fake.metadata.lock().unwrap()[0],
        ("de-DE".into(), "DE".into(), Some("abc123".into()))
    );

    let r = send(
        &w.app,
        Method::PUT,
        "/setup/seerr",
        &h,
        Some(json!({"url": "http://seerr:5055", "apiKey": " key "})),
    )
    .await;
    assert_eq!(r.json["saved"], true);
    // nothing saved yet, then the address only (never the key)
    let r0 = send(&w.app, Method::GET, "/setup/seerr", &h, None).await;
    assert_eq!(r0.json["connected"], false);
    *w.fake.saved_url.lock().unwrap() = Some("http://seerr:5055".into());
    let r1 = send(&w.app, Method::GET, "/setup/seerr", &h, None).await;
    assert_eq!(r1.json["connected"], true);
    assert_eq!(r1.json["url"], "http://seerr:5055");
    assert!(!r1.json.to_string().contains("apiKey"));
    assert_eq!(
        w.fake.seerr.lock().unwrap()[0],
        ("http://seerr:5055".into(), "key".into())
    );
    // the key never comes back
    assert!(!r.json.to_string().contains("key\""));

    let r = send(&w.app, Method::POST, "/setup/complete", &h, None).await;
    assert_eq!(r.json["done"], true);
}

#[tokio::test]
async fn seerr_test_reports_reasons_and_the_old_jellyfin_hint() {
    let w = world(true, false);
    let auth = bearer(&first_admin(&w).await);
    let h = [("authorization", auth.as_str())];
    let body = || Some(json!({"url": "http://seerr:5055", "apiKey": "k"}));
    for reason in ["key", "url", "unreachable"] {
        *w.fake.probe.lock().unwrap() = SeerrProbe {
            reason: Some(reason),
            ..SeerrProbe::default()
        };
        let r = send(&w.app, Method::POST, "/setup/seerr/test", &h, body()).await;
        assert_eq!(
            (r.json["ok"].clone(), r.json["reason"].clone()),
            (json!(false), json!(reason))
        );
    }
    // Seerr's media server has another id than this engine: the hint
    let engine_id = Id::from_bytes(SERVER_ID).to_string();
    *w.fake.probe.lock().unwrap() = SeerrProbe {
        ok: true,
        version: Some("3.2.0".into()),
        media_server: Some("jellyfin:8096".into()),
        media_server_id: Some("ffffffffffffffffffffffffffffffff".into()),
        ..SeerrProbe::default()
    };
    let r = send(&w.app, Method::POST, "/setup/seerr/test", &h, body()).await;
    assert_eq!(r.json["ok"], true);
    assert_eq!(r.json["version"], "3.2.0");
    assert_eq!(r.json["pointsAtOldJellyfin"], true);
    assert_eq!(r.json["hint"], "old_jellyfin");
    assert!(
        r.json["message"]
            .as_str()
            .unwrap()
            .contains("http://swiftly-engine:8096")
    );
    // it already points at this engine: no hint
    w.fake.probe.lock().unwrap().media_server_id = Some(engine_id);
    let r = send(&w.app, Method::POST, "/setup/seerr/test", &h, body()).await;
    assert_eq!(r.json["pointsAtOldJellyfin"], false);
    assert!(r.json.get("hint").is_none());
    // it said nothing about its server: no hint either
    w.fake.probe.lock().unwrap().media_server_id = None;
    let r = send(&w.app, Method::POST, "/setup/seerr/test", &h, body()).await;
    assert_eq!(r.json["pointsAtOldJellyfin"], false);
}

#[tokio::test]
async fn bad_input_is_a_400_and_reaches_no_backend() {
    let w = world(true, false);
    let auth = bearer(&first_admin(&w).await);
    let h = [("authorization", auth.as_str())];
    let bad = [
        (
            Method::PUT,
            "/setup/libraries",
            json!({"libraries": [{"path": "/m", "name": "", "kind": "movies"}]}),
        ),
        (
            Method::PUT,
            "/setup/libraries",
            json!({"libraries": [{"path": "/m", "name": "x", "kind": "games"}]}),
        ),
        (
            Method::PUT,
            "/setup/libraries",
            json!({"libraries": [{"path": "rel/path", "name": "x", "kind": "movies"}]}),
        ),
        (
            Method::PUT,
            "/setup/metadata",
            json!({"language": "de DE; drop", "country": "DE"}),
        ),
        (
            Method::PUT,
            "/setup/metadata",
            json!({"language": "de", "country": "DE", "tmdbKey": "has space"}),
        ),
        (
            Method::PUT,
            "/setup/seerr",
            json!({"url": "", "apiKey": "k"}),
        ),
        (
            Method::PUT,
            "/setup/seerr",
            json!({"url": "http://s", "apiKey": ""}),
        ),
        (
            Method::POST,
            "/setup/seerr/test",
            json!({"url": "http://s"}),
        ),
    ];
    for (m, uri, body) in bad {
        let r = send(&w.app, m, uri, &h, Some(body.clone())).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{uri} {body}");
    }
    assert!(w.fake.saved.lock().unwrap().is_empty());
    assert!(w.fake.metadata.lock().unwrap().is_empty());
    assert!(w.fake.seerr.lock().unwrap().is_empty());
}

#[tokio::test]
async fn no_session_and_non_admins_are_refused_on_every_route() {
    let w = world(true, false);
    let _ = first_admin(&w).await;
    let kid = bearer(&plain_user(&w).await);
    for (m, uri, body) in all_routes() {
        let r = send(&w.app, m.clone(), uri, &[], body.clone()).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{m} {uri} anonymous");
        let r = send(&w.app, m.clone(), uri, &[("authorization", &kid)], body).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri} non-admin");
    }
}

#[tokio::test]
async fn cookie_sessions_need_the_csrf_header_on_writes() {
    let w = world(true, false);
    let token = first_admin(&w).await;
    let s = send(
        &w.app,
        Method::POST,
        "/auth/session",
        &[("authorization", &bearer(&token))],
        None,
    )
    .await;
    assert_eq!(s.status, StatusCode::NO_CONTENT);
    let (session, csrf) = (
        cookie_value(&s.cookies, "swiftly_session"),
        cookie_value(&s.cookies, "swiftly_csrf"),
    );
    let cookie = format!("swiftly_session={session}; swiftly_csrf={csrf}");
    // reads need only the cookie
    let r = send(
        &w.app,
        Method::GET,
        "/setup/detect",
        &[("cookie", &cookie)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    // writes without or with a wrong header: 403, nothing reaches the backend
    for (m, uri, body) in all_routes()
        .into_iter()
        .filter(|(m, _, _)| m != Method::GET)
    {
        for hdr in [None, Some("guess")] {
            let mut h = vec![("cookie", cookie.as_str())];
            if let Some(g) = hdr {
                h.push(("x-csrf-token", g));
            }
            let r = send(&w.app, m.clone(), uri, &h, body.clone()).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{m} {uri} csrf {hdr:?}");
        }
    }
    assert!(w.fake.saved.lock().unwrap().is_empty());
    // the right header passes
    let r = send(
        &w.app,
        Method::POST,
        "/setup/complete",
        &[("cookie", &cookie), ("x-csrf-token", &csrf)],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn allow_setup_false_closes_every_setup_route_even_with_an_admin_session() {
    // The admin is made by the environment path (create_first_admin), as on a provisioned install.
    let w = world(true, true);
    w.core
        .create_first_admin("admin", "long enough pw")
        .unwrap();
    let r = send(
        &w.app,
        Method::POST,
        "/auth/login",
        &[],
        Some(json!({"username": "admin", "password": "long enough pw", "deviceId": "d"})),
    )
    .await;
    let auth = bearer(r.json["token"].as_str().unwrap());
    for (m, uri, body) in all_routes() {
        let r = send(&w.app, m.clone(), uri, &[("authorization", &auth)], body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {uri}");
    }
    // and POST /setup is 404 too, not 403, while no admin exists
    let w = world(true, true);
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-1")],
        Some(json!({"username": "a", "password": "long enough pw"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(w.core.setup_required().unwrap());
}

#[tokio::test]
async fn a_server_without_a_backend_answers_404_to_an_admin() {
    let w = world(false, false);
    let auth = bearer(&first_admin(&w).await);
    for (m, uri, body) in all_routes() {
        let r = send(&w.app, m.clone(), uri, &[("authorization", &auth)], body).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{m} {uri}");
    }
}

#[tokio::test]
async fn an_env_created_admin_does_not_open_the_wizard() {
    // `setup.pending` is only set by POST /setup: the environment path never shows a wizard.
    let w = world(true, false);
    w.core
        .create_first_admin("admin", "long enough pw")
        .unwrap();
    let r = send(&w.app, Method::GET, "/system", &[], None).await;
    assert_eq!(
        (
            r.json["setupRequired"].clone(),
            r.json["setupPending"].clone()
        ),
        (json!(false), json!(false))
    );
}

/// A `V1State` whose token file lies on disk, as the server hands it over.
fn world_with_token_file() -> (W, std::path::PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let file = std::env::temp_dir().join(format!(
        "swiftly-setup-token-{}-{nanos}",
        std::process::id()
    ));
    std::fs::write(&file, "tok-1\n").unwrap();
    let mut w = world(false, false);
    let app = engine_api_swiftly::router(V1State {
        core: w.core.clone(),
        health: HealthBoard::default(),
        scan: Arc::clone(&w.scans) as Arc<dyn ScanTrigger>,
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: Some("tok-1".into()),
        setup_token_file: Some(Arc::new(file.clone())),
    });
    w.app = app.layer(axum::Extension(Arc::clone(&w.fake) as Arc<dyn SetupBackend>));
    (w, file)
}

#[tokio::test]
async fn the_token_file_goes_only_with_a_successful_setup_and_is_useless_afterwards() {
    let (w, file) = world_with_token_file();
    let body = || Some(json!({"username": "admin", "password": "long enough pw"}));
    // A wrong token is a plain 403 (never a 500) and leaves the file for the real owner.
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-2")],
        body(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    assert!(file.exists(), "a refused try must not burn the token file");
    // A refused password (right token) keeps the file too: the owner tries again.
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-1")],
        Some(json!({"username": "admin", "password": "short"})),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(file.exists());
    assert!(w.core.setup_required().unwrap());
    // The real setup removes the file ...
    let t = first_admin(&w).await;
    assert!(!file.exists(), "the token file has done its job");
    // ... and the same token (still in memory) opens nothing any more: the wizard is closed.
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-1")],
        body(),
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // The admin session from that setup is a real one.
    let r = send(
        &w.app,
        Method::GET,
        "/setup/detect",
        &[("authorization", &bearer(&t))],
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn a_server_without_a_token_refuses_every_setup_try() {
    // `setup_token: None` (the file could not be written, or setup is closed): no header value
    // may pass, not even an empty one.
    let repos = FakeRepos::new();
    let core = Core::new(
        Repos::from_one(repos),
        CoreConfig {
            server_id: Id::from_bytes(SERVER_ID),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    let app = engine_api_swiftly::router(V1State {
        core: core.clone(),
        health: HealthBoard::default(),
        scan: Arc::new(Scans::default()) as Arc<dyn ScanTrigger>,
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    });
    for h in [
        vec![],
        vec![("x-swiftly-setup-token", "")],
        vec![("x-swiftly-setup-token", "tok-1")],
    ] {
        let r = send(
            &app,
            Method::POST,
            "/setup",
            &h,
            Some(json!({"username": "admin", "password": "long enough pw"})),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{h:?}");
    }
    assert!(core.setup_required().unwrap());
}

/// The folder a person called films holds shows: a new kind means reading it again.
#[tokio::test]
async fn a_library_with_a_new_kind_is_read_again() {
    let w = world(true, false);
    let t = first_admin(&w).await;
    let old = Id::from_bytes([9; 16]);
    w.fake.retyped.lock().unwrap().push(old);
    let body = all_routes()[3].2.clone();
    let auth = bearer(&t);
    let h = [("authorization", auth.as_str())];
    let r = send(&w.app, Method::PUT, "/setup/libraries", &h, body).await;
    assert_eq!(r.json["created"], 1);
    assert!(w.scans.0.lock().unwrap().contains(&old));
}

/// The language an import brought is there again after a reload of the page.
#[tokio::test]
async fn the_language_in_use_can_be_read_back() {
    let w = world(true, false);
    let t = first_admin(&w).await;
    let auth = bearer(&t);
    let h = [("authorization", auth.as_str())];
    let r = send(&w.app, Method::GET, "/setup/metadata", &h, None).await;
    assert_eq!(
        (r.status, r.json),
        (
            StatusCode::OK,
            json!({"language": "de", "country": "DE", "chosen": true})
        )
    );
}

/// Holds the answer back until the test lets it go.
struct Slow {
    started: tokio::sync::mpsc::UnboundedSender<()>,
    go: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl ImportService for Slow {
    fn run(&self, _: ImportRequest) -> Result<Value> {
        Ok(Value::Null)
    }
    fn detect(&self) -> Result<Value> {
        Ok(Value::Null)
    }
    fn suggest(&self, _: ImportRequest) -> Result<Value> {
        Ok(Value::Null)
    }
    fn libraries(&self, _: ImportRequest) -> Result<(Value, Vec<Id>)> {
        self.started.send(()).unwrap();
        self.go.lock().unwrap().recv().unwrap();
        Ok((json!({}), vec![Id::from_bytes([5; 16])]))
    }
}

/// A reload or a proxy cuts the request off while the libraries are written: they are there, so
/// they are read too, or the import of people would wait for ever.
#[tokio::test]
async fn a_cut_off_take_over_still_starts_the_scan() {
    let w = world(true, false);
    let t = first_admin(&w).await;
    let (started, mut begun) = tokio::sync::mpsc::unbounded_channel();
    let (let_go, go) = std::sync::mpsc::channel();
    let app = w.app.clone().layer(axum::Extension(Arc::new(Slow {
        started,
        go: Mutex::new(go),
    }) as Arc<dyn ImportService>));
    let auth = bearer(&t);
    let request = tokio::spawn(async move {
        let h = [("authorization", auth.as_str())];
        let body = json!({"source": "jellyfin", "dbFile": "/x/jellyfin.db", "dryRun": false});
        send(
            &app,
            Method::POST,
            "/admin/import/libraries",
            &h,
            Some(body),
        )
        .await
    });
    begun.recv().await.unwrap();
    request.abort();
    assert!(request.await.is_err());
    let_go.send(()).unwrap();
    for _ in 0..100 {
        if !w.scans.0.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(*w.scans.0.lock().unwrap(), [Id::from_bytes([5; 16])]);
}

/// The browser that did the setup stands in the list of devices like one that signed in, and signing
/// in there again is the same device.
#[tokio::test]
async fn the_first_device_is_named_like_any_browser() {
    let w = world(true, false);
    let me = json!({"username": "admin", "password": "long enough pw", "deviceId": "b-1",
        "deviceName": "Firefox, Linux", "client": "Swiftly Web", "clientVersion": "0.1.0"});
    let devices = async |token: &str| {
        let auth = bearer(token);
        let r = send(
            &w.app,
            Method::GET,
            "/me/sign-ins",
            &[("authorization", &auth)],
            None,
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let all = r.json["signIns"].as_array().unwrap().clone();
        all.iter()
            .map(|d| format!("{} / {}", d["name"], d["app"]).replace('"', ""))
            .collect::<Vec<_>>()
    };
    let r = send(
        &w.app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-1")],
        Some(me.clone()),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
    let first = r.json["token"].as_str().unwrap().to_owned();
    assert_eq!(devices(&first).await, ["Firefox, Linux / Swiftly Web"]);
    let r = send(&w.app, Method::POST, "/auth/login", &[], Some(me)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.json);
    let again = r.json["token"].as_str().unwrap().to_owned();
    assert_eq!(devices(&again).await, ["Firefox, Linux / Swiftly Web"]);
}

/// A page from before the update sends no name: the setup works, and the device is not called "Setup".
#[tokio::test]
async fn a_setup_without_a_device_name_is_an_unknown_device() {
    let w = world(true, false);
    let token = first_admin(&w).await;
    let s = w.core.authenticate(&token, None).unwrap();
    assert_eq!(s.device.name, "Unknown device");
}
