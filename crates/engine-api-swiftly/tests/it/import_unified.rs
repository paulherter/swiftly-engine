//! IMP-4: `POST /admin/import {source, mode, ...}` for every source, the old route as alias,
//! `GET /admin/import/detect`, `POST /admin/import/path-maps`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Extension;
use axum::http::{Method, StatusCode};
use common::{get, world};
use engine_api_swiftly::{ImportRequest, ImportService, JellyfinImport};
use serde_json::{Value, json};

type Seen = (
    String,
    String,
    String,
    Option<String>,
    bool,
    Vec<(String, String)>,
);

#[derive(Default)]
struct Spy {
    runs: Mutex<Vec<Seen>>,
    alias: Mutex<u32>,
}

fn seen(r: &ImportRequest) -> Seen {
    (
        r.source.clone(),
        r.mode.clone(),
        r.location.clone(),
        r.token.clone(),
        r.dry_run,
        r.path_maps.clone(),
    )
}

impl ImportService for Spy {
    fn run(&self, r: ImportRequest) -> engine_domain::Result<Value> {
        self.runs.lock().unwrap().push(seen(&r));
        Ok(json!({"dryRun": r.dry_run, "source": r.source}))
    }
    fn detect(&self) -> engine_domain::Result<Value> {
        Ok(json!({"found": [{"source": "jellyfin", "mode": "file", "location": "/x"}]}))
    }
    fn suggest(&self, r: ImportRequest) -> engine_domain::Result<Value> {
        self.runs.lock().unwrap().push(seen(&r));
        Ok(json!({"suggestions": [{"from": "/media", "to": "/data", "votes": 3, "sampled": 4}]}))
    }
}

impl JellyfinImport for Spy {
    fn run(
        &self,
        _f: &Path,
        _m: Vec<(String, String)>,
        dry: bool,
        _i: Option<&Path>,
    ) -> engine_domain::Result<Value> {
        *self.alias.lock().unwrap() += 1;
        Ok(json!({"dryRun": dry, "alias": true}))
    }
}

fn post(uri: &str, body: Value) -> common::Req<'static> {
    get(uri).method(Method::POST).json(body)
}

#[tokio::test]
async fn every_source_goes_through_one_route_and_the_old_route_is_an_alias() {
    let spy = Arc::new(Spy::default());
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::<Spy>::clone(&spy) as Arc<dyn ImportService>))
        .layer(Extension(Arc::<Spy>::clone(&spy) as Arc<dyn JellyfinImport>));
    let body = json!({"source": "jellyfin", "dbFile": "/c/import/jellyfin.db"});
    assert_eq!(
        w.send(post("/admin/import", body.clone())).await.status,
        StatusCode::UNAUTHORIZED
    );
    let alice = w.login("alice").await;
    assert_eq!(
        w.send(post("/admin/import", body.clone()).token(&alice))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert!(spy.runs.lock().unwrap().is_empty());

    let root = w.login("root").await;
    let maps = json!([{"from": "/media", "to": "/data"}]);
    let cases = [
        json!({"source": "jellyfin", "dbFile": "/c/import/jellyfin.db", "pathMaps": maps}),
        json!({"source": "jellyfin", "mode": "api", "url": "http://10.0.0.2:8096", "token": "k1", "dryRun": false}),
        json!({"source": "emby", "mode": "api", "url": "http://10.0.0.3:8096", "token": "k2"}),
        json!({"source": "plex", "dbFile": "/c/import/plex.db"}),
        json!({"source": "plex", "url": "http://10.0.0.4:32400", "token": "t3"}),
    ];
    for c in &cases {
        let r = w.send(post("/admin/import", c.clone()).token(&root)).await;
        assert_eq!(
            r.status,
            StatusCode::OK,
            "{c}: {}",
            String::from_utf8_lossy(&r.body)
        );
        assert_eq!(r.json()["source"], c["source"]);
        assert!(
            !String::from_utf8_lossy(&r.body).contains("k1"),
            "no token in the answer"
        );
    }
    let runs = spy.runs.lock().unwrap().clone();
    assert_eq!(runs.len(), 5);
    assert_eq!(
        (runs[0].1.as_str(), runs[0].4),
        ("file", true),
        "file mode and dry run by default"
    );
    assert_eq!(runs[0].5, vec![("/media".to_owned(), "/data".to_owned())]);
    assert_eq!(
        (runs[1].1.as_str(), runs[1].3.as_deref(), runs[1].4),
        ("api", Some("k1"), false)
    );
    assert_eq!(runs[2].0, "emby");
    assert_eq!((runs[3].0.as_str(), runs[3].1.as_str()), ("plex", "file"));
    assert_eq!((runs[4].0.as_str(), runs[4].1.as_str()), ("plex", "api"));

    // Bad shapes are refused before the server is asked.
    for bad in [
        json!({"source": "emby", "dbFile": "/c/import/library.db"}),
        json!({"source": "kodi", "dbFile": "/x"}),
        json!({"source": "plex", "mode": "api", "url": "http://10.0.0.4:32400"}),
        json!({"source": "jellyfin", "dbFile": "relative.db"}),
        json!({"source": "jellyfin", "mode": "ftp", "dbFile": "/x"}),
        json!({"source": "jellyfin", "mode": "api", "token": "k"}),
    ] {
        let r = w
            .send(post("/admin/import", bad.clone()).token(&root))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(spy.runs.lock().unwrap().len(), 5);

    // The old route still answers, with its own shape.
    let r = w
        .send(
            post(
                "/admin/import/jellyfin",
                json!({"dbFile": "/c/import/jellyfin.db"}),
            )
            .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["alias"], true);
    assert_eq!(*spy.alias.lock().unwrap(), 1);

    // Detect and path-map suggestion.
    assert_eq!(
        w.send(get("/admin/import/detect")).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        w.send(get("/admin/import/detect").token(&alice))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let d = w.send(get("/admin/import/detect").token(&root)).await;
    assert_eq!(d.json()["found"][0]["source"], "jellyfin");
    let s = w
        .send(
            post(
                "/admin/import/path-maps",
                json!({"source": "jellyfin", "dbFile": "/c/import/jellyfin.db"}),
            )
            .token(&root),
        )
        .await;
    assert_eq!(s.json()["suggestions"][0]["to"], "/data");
}

#[tokio::test]
async fn without_the_service_the_routes_answer_404() {
    let w = world();
    let root = w.login("root").await;
    let r = w
        .send(
            post(
                "/admin/import",
                json!({"source": "jellyfin", "dbFile": "/x"}),
            )
            .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}

/// Takes a while, then says which source it read, or why it could not.
struct Slow;

impl ImportService for Slow {
    fn run(&self, r: ImportRequest) -> engine_domain::Result<Value> {
        std::thread::sleep(std::time::Duration::from_millis(400));
        if r.source == "emby" {
            return Err(engine_domain::EngineError::invalid(
                "import_source",
                "the server took too long to answer",
            ));
        }
        Ok(json!({"source": r.source}))
    }
    fn detect(&self) -> engine_domain::Result<Value> {
        Ok(json!({}))
    }
    fn suggest(&self, _r: ImportRequest) -> engine_domain::Result<Value> {
        Ok(json!({}))
    }
}

#[tokio::test]
async fn a_long_move_goes_on_as_a_job_and_the_page_fetches_its_answer() {
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::new(Slow) as Arc<dyn ImportService>))
        .layer(Extension(engine_api_swiftly::ImportPatience(
            std::time::Duration::from_millis(50),
        )));
    let root = w.login("root").await;
    let alice = w.login("alice").await;
    let body = |source: &str| json!({"source": source, "url": "http://10.0.0.3:8096", "token": "k-9", "background": true});
    for (source, end) in [
        ("jellyfin", StatusCode::OK),
        ("emby", StatusCode::BAD_REQUEST),
    ] {
        let mut r = w
            .send(post("/admin/import", body(source)).token(&root))
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{source}");
        let job = r.json()["job"].as_str().unwrap().to_owned();
        let at = format!("/admin/import/jobs/{job}");
        assert_eq!(w.send(get(&at)).await.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            w.send(get(&at).token(&alice)).await.status,
            StatusCode::FORBIDDEN
        );
        let mut asked = 0;
        while r.status == StatusCode::ACCEPTED {
            asked += 1;
            assert!(asked < 100, "the job never ends");
            r = w.send(get(&at).token(&root)).await;
        }
        assert_eq!(r.status, end, "{source}");
        if end == StatusCode::OK {
            assert_eq!(r.json()["source"], source);
        } else {
            assert!(
                r.json()["message"]
                    .as_str()
                    .unwrap()
                    .contains("took too long")
            );
        }
        // A lost answer can be fetched once more.
        assert_eq!(w.send(get(&at).token(&root)).await.status, end);
    }
    // A number nobody was given is unknown; text that is no number is refused, as on every other route.
    let other = engine_domain::Id::from_bytes([7; 16]);
    let r = w
        .send(get(&format!("/admin/import/jobs/{other}")).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get("/admin/import/jobs/nope").token(&root)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Without `background` the call waits for the whole answer, as before.
    let r = w
        .send(
            post(
                "/admin/import",
                json!({"source": "jellyfin", "url": "http://10.0.0.3:8096", "token": "k-9"}),
            )
            .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

/// An old server that is read until the test lets the answer go or the work is ended.
#[derive(Default)]
struct Reading {
    begun: AtomicUsize,
    ended: AtomicBool,
    through: AtomicBool,
}

impl engine_api_swiftly::ImportRunning for Reading {
    fn at(&self) -> Option<Value> {
        Some(json!({"step": "states", "done": 4, "total": 25}))
    }
    fn cancel(&self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

struct Old(Arc<Reading>);

impl ImportService for Old {
    fn run(&self, r: ImportRequest) -> engine_domain::Result<Value> {
        r.watch
            .follow(Arc::<Reading>::clone(&self.0) as Arc<dyn engine_api_swiftly::ImportRunning>);
        self.0.begun.fetch_add(1, Ordering::Relaxed);
        // Not for ever: the runtime of a test waits for this at its end.
        for _ in 0..5000 {
            if self.0.through.load(Ordering::Relaxed) {
                break;
            }
            if self.0.ended.load(Ordering::Relaxed) {
                return Err(engine_domain::EngineError::invalid(
                    "cancelled",
                    "the move was cancelled",
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(json!({"dryRun": r.dry_run}))
    }
    fn detect(&self) -> engine_domain::Result<Value> {
        Ok(json!({}))
    }
    fn suggest(&self, _r: ImportRequest) -> engine_domain::Result<Value> {
        Ok(json!({}))
    }
}

/// `silent` and `closed` in milliseconds.
fn reading(w: &mut common::World, silent: u64, closed: u64) -> Arc<Reading> {
    let old = Arc::new(Reading::default());
    w.app = w
        .app
        .clone()
        .layer(Extension(
            Arc::new(Old(Arc::clone(&old))) as Arc<dyn ImportService>
        ))
        .layer(Extension(engine_api_swiftly::ImportPatience(
            Duration::from_millis(20),
        )))
        .layer(Extension(engine_api_swiftly::ImportLeaving {
            silent: Duration::from_millis(silent),
            closed: Duration::from_millis(closed),
        }));
    old
}

fn search(token: &str, dry: bool) -> Value {
    json!({"source": "jellyfin", "url": "http://10.0.0.3:8096", "token": token, "dryRun": dry, "background": true})
}

async fn until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..1000 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

/// Two windows, a reload, an impatient second press: the old server is read once, and everybody gets the report.
#[tokio::test]
async fn the_same_search_joins_the_one_that_runs() {
    let mut w = world();
    let old = reading(&mut w, 60_000, 60_000);
    let root = w.login("root").await;
    let mut tickets = Vec::new();
    for _ in 0..3 {
        let r = w
            .send(post("/admin/import", search("k-1", true)).token(&root))
            .await;
        assert_eq!(r.status, StatusCode::ACCEPTED);
        assert_eq!(
            r.json()["progress"],
            json!({"step": "states", "done": 4, "total": 25})
        );
        tickets.push(format!(
            "/admin/import/jobs/{}",
            r.json()["job"].as_str().unwrap()
        ));
    }
    assert_eq!(old.begun.load(Ordering::Relaxed), 1);
    assert!(tickets[0] != tickets[1] && tickets[1] != tickets[2]);
    // Another key, or a run that writes, is another question.
    for other in [search("k-2", true), search("k-1", false)] {
        w.send(post("/admin/import", other).token(&root)).await;
    }
    until("three runs", || old.begun.load(Ordering::Relaxed) == 3).await;
    old.through.store(true, Ordering::Relaxed);
    for t in &tickets {
        let mut r = w.send(get(t).token(&root)).await;
        while r.status == StatusCode::ACCEPTED {
            r = w.send(get(t).token(&root)).await;
        }
        assert_eq!(
            (r.status, r.json()["dryRun"].as_bool()),
            (StatusCode::OK, Some(true))
        );
    }
    // What is through is not handed to who asks later: the old server may have changed.
    let r = w
        .send(post("/admin/import", search("k-1", true)).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(old.begun.load(Ordering::Relaxed), 4);
}

async fn ticket(w: &common::World, root: &str, dry: bool) -> String {
    let r = w
        .send(post("/admin/import", search("k-1", dry)).token(root))
        .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    format!("/admin/import/jobs/{}", r.json()["job"].as_str().unwrap())
}

#[tokio::test]
async fn closing_the_last_window_ends_the_reading_but_not_one_of_two() {
    let mut w = world();
    let old = reading(&mut w, 60_000, 60);
    let (root, alice) = (w.login("root").await, w.login("alice").await);
    let (mine, theirs) = (ticket(&w, &root, true).await, ticket(&w, &root, true).await);
    let close = |t: &str| get(t).method(Method::DELETE);
    assert_eq!(w.send(close(&mine)).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        w.send(close(&mine).token(&alice)).await.status,
        StatusCode::FORBIDDEN
    );
    let r = w.send(close(&mine).token(&root)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!old.ended.load(Ordering::Relaxed), "somebody still waits");
    assert_eq!(
        w.send(get(&theirs).token(&root)).await.status,
        StatusCode::ACCEPTED
    );
    w.send(close(&theirs).token(&root)).await;
    until("the end of the reading", || {
        old.ended.load(Ordering::Relaxed)
    })
    .await;
    // The next search does not join what was ended.
    old.ended.store(false, Ordering::Relaxed);
    ticket(&w, &root, true).await;
    until("a new reading", || old.begun.load(Ordering::Relaxed) == 2).await;
    old.through.store(true, Ordering::Relaxed);
}

/// A browser that died says nothing.
#[tokio::test]
async fn a_search_nobody_asks_about_ends_by_itself() {
    let mut w = world();
    let old = reading(&mut w, 600, 60);
    let root = w.login("root").await;
    let t = ticket(&w, &root, true).await;
    for _ in 0..40 {
        let r = w.send(get(&t).token(&root)).await;
        assert_eq!(
            r.status,
            StatusCode::ACCEPTED,
            "it is asked for all the time"
        );
    }
    until("the end of the reading", || {
        old.ended.load(Ordering::Relaxed)
    })
    .await;
}

#[tokio::test]
async fn a_run_that_writes_goes_on_without_a_window() {
    let mut w = world();
    let old = reading(&mut w, 60, 60);
    let root = w.login("root").await;
    let t = ticket(&w, &root, false).await;
    w.send(get(&t).method(Method::DELETE).token(&root)).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!old.ended.load(Ordering::Relaxed));
    old.through.store(true, Ordering::Relaxed);
    let mut r = w.send(get(&t).token(&root)).await;
    while r.status == StatusCode::ACCEPTED {
        r = w.send(get(&t).token(&root)).await;
    }
    assert_eq!(
        (r.status, r.json()["dryRun"].as_bool()),
        (StatusCode::OK, Some(false))
    );
}
