//! `POST /admin/import/jellyfin`: admin only, dry run by default, absolute path only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Extension;
use axum::http::{Method, StatusCode};
use common::{get, world};
use engine_api_swiftly::JellyfinImport;
use serde_json::{Value, json};

type Call = (String, Vec<(String, String)>, bool);

#[derive(Default)]
struct Spy(Mutex<Vec<Call>>);

impl JellyfinImport for Spy {
    fn run(
        &self,
        f: &Path,
        maps: Vec<(String, String)>,
        dry: bool,
        _images: Option<&Path>,
    ) -> engine_domain::Result<Value> {
        self.0
            .lock()
            .unwrap()
            .push((f.display().to_string(), maps, dry));
        Ok(json!({"dryRun": dry}))
    }
}

#[tokio::test]
async fn admin_only_dry_run_default_and_path_checks() {
    let spy = Arc::new(Spy::default());
    let mut w = world();
    w.app = w
        .app
        .clone()
        .layer(Extension(Arc::<Spy>::clone(&spy) as Arc<dyn JellyfinImport>));
    let post = |body: Value| {
        get("/admin/import/jellyfin")
            .method(Method::POST)
            .json(body)
    };

    let r = w.send(post(json!({"dbFile": "/x/jellyfin.db"}))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let alice = w.login("alice").await;
    let r = w
        .send(post(json!({"dbFile": "/x/jellyfin.db"})).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(spy.0.lock().unwrap().is_empty());

    let root = w.login("root").await;
    let r = w
        .send(post(json!({"dbFile": "/x/jellyfin.db"})).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["dryRun"], true);
    let r = w
        .send(post(json!({"dbFile": "/x/j.db", "dryRun": false, "pathMaps": [{"from": "/media", "to": "/data"}]})).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let calls = spy.0.lock().unwrap().clone();
    assert_eq!(
        calls[1],
        (
            "/x/j.db".into(),
            vec![("/media".into(), "/data".into())],
            false
        )
    );

    let r = w
        .send(post(json!({"dbFile": "relative/jellyfin.db"})).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(spy.0.lock().unwrap().len(), 2);

    let r = w
        .send(post(json!({"dbFile": "/x/j.db", "imagesDir": "rel/dir"})).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(post(json!({"dbFile": "/x/j.db", "imagesDir": "/x/users"})).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn without_an_importer_the_route_is_404() {
    let w = world();
    let root = w.login("root").await;
    let r = w
        .send(
            get("/admin/import/jellyfin")
                .method(Method::POST)
                .json(json!({"dbFile": "/x.db"}))
                .token(&root),
        )
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
