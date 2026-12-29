//! The requests switch: off hides the flag and the request routes; with something missing the flag
//! is off as well and the admin page names it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use common::{World, get, world};
use engine_core::settings::Key;
use engine_db::Store;
use engine_domain::requests::{ArrKind, DiscoverCard, RequestKind, TitleDetail};
use engine_requests::arr::HttpConnector;
use engine_requests::crypto::Seal;
use engine_requests::discover::{DFut, DiscoverSource};
use engine_requests::{Actor, ArrInput, Requests, RequestsConfig};
use serde_json::{Value, json};

/// A TMDB that is down: every call fails.
struct Down;
impl DiscoverSource for Down {
    fn search(&self, _: &str, _: u32) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("down".to_owned()) })
    }
    fn trending(&self) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("down".to_owned()) })
    }
    fn popular(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("down".to_owned()) })
    }
    fn upcoming(&self, _: RequestKind) -> DFut<'_, Vec<DiscoverCard>> {
        Box::pin(async { Err("down".to_owned()) })
    }
    fn detail(&self, _: RequestKind, _: i64) -> DFut<'_, TitleDetail> {
        Box::pin(async { Err("down".to_owned()) })
    }
}

struct NoSink;
impl engine_domain::EventSink for NoSink {
    fn emit(&self, _: engine_domain::Event) {}
}

/// A world with the built-in requests, with or without a TMDB key, and nothing connected.
fn wish(key: bool) -> (World, Requests) {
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
        discover: key.then(|| Arc::new(Down) as Arc<dyn DiscoverSource>),
    });
    let mut w = world();
    w.app = w.app.clone().layer(axum::Extension(svc.clone()));
    (w, svc)
}

fn connect(svc: &Requests, kind: ArrKind) {
    svc.arr_create(
        &Actor {
            id: engine_domain::Id::from_bytes([1; 16]),
            admin: true,
        },
        ArrInput {
            kind,
            name: kind.as_str().into(),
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
}

/// `requestsEnabled` for the apps, and what the admin page says about it.
async fn told(w: &World, root: &str) -> (Value, Value, Value) {
    let sys = w.send(get("/system")).await.json();
    let page = w.send(get("/admin/requests").token(root)).await.json();
    assert_eq!(sys["requestsEnabled"], page["requestsEnabled"]);
    let named = sys["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "requests");
    assert_eq!(sys["requestsEnabled"], named);
    (
        sys["requestsEnabled"].clone(),
        sys["requestsSource"].clone(),
        page["missing"].clone(),
    )
}

/// The apps hear "on" only when asking for a title can work, a Radarr added later counts at once,
/// and a TMDB that is down does not take the requests away.
#[tokio::test]
async fn requests_are_on_only_when_they_can_work() {
    let (w, svc) = wish(true);
    let root = w.login("root").await;
    assert_eq!(
        told(&w, &root).await,
        (json!(false), json!("off"), json!(["arr"]))
    );
    connect(&svc, ArrKind::Radarr);
    assert_eq!(
        told(&w, &root).await,
        (json!(true), json!("builtin"), json!(["sonarr"]))
    );
    connect(&svc, ArrKind::Sonarr);
    let all = (json!(true), json!("builtin"), json!([]));
    assert_eq!(told(&w, &root).await, all);
    let r = w.send(get("/discover/search?q=matrix").token(&root)).await;
    assert_eq!(r.status, StatusCode::BAD_GATEWAY, "TMDB is down");
    assert_eq!(told(&w, &root).await, all);

    // No TMDB key at all: nobody finds anything to ask for.
    let (w, svc) = wish(false);
    let root = w.login("root").await;
    connect(&svc, ArrKind::Radarr);
    connect(&svc, ArrKind::Sonarr);
    assert_eq!(
        told(&w, &root).await,
        (json!(false), json!("off"), json!(["tmdb"]))
    );
}

#[tokio::test]
async fn the_flag_needs_a_source_and_the_switch_and_off_hides_request_hits() {
    let (w, svc) = wish(true);
    let root = w.login("root").await;
    let bob = w.login("bob").await;

    // Nothing connected: the flag is false, the admin page says why.
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["requestsEnabled"], false);
    let v = w.send(get("/admin/requests").token(&root)).await.json();
    assert_eq!(
        (v["enabled"].as_bool(), v["connected"].as_bool()),
        (Some(true), Some(false))
    );

    // A saved Seerr address that no proxy uses answers nobody.
    w.core
        .settings()
        .set_string(Key::SeerrUrl, "http://seerr.invalid:5055", 1)
        .unwrap();
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["requestsEnabled"], false);

    // A Radarr connected, switch on (the default): the flag is true.
    connect(&svc, ArrKind::Radarr);
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["requestsEnabled"], true);
    // Gaps 2 and 3: the feature name appears with the flag, and the source is named.
    assert!(
        sys["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "requests"),
        "{sys}"
    );
    assert_eq!(sys["requestsSource"], "builtin");

    // Only an administrator flips it.
    let patch = |t: &str, on: bool| {
        get("/admin/requests")
            .method(Method::PATCH)
            .token(t)
            .json(json!({"enabled": on}))
    };
    assert_eq!(
        w.send(patch(&bob, false)).await.status,
        StatusCode::FORBIDDEN
    );
    let off = w.send(patch(&root, false)).await;
    assert_eq!(off.status, StatusCode::OK, "{:?}", off.json());
    assert_eq!(off.json()["requestsEnabled"], false);

    // Off: flag false, no `requests` feature, source `off`; search and every request route answer "not found".
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["requestsEnabled"], false);
    assert!(
        !sys["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "requests"),
        "{sys}"
    );
    assert_eq!(sys["requestsSource"], "off");
    for uri in [
        "/discover/search?q=matrix",
        "/discover/trending",
        "/requests",
        "/requests/rights",
    ] {
        let r = w.send(get(uri).token(&bob)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
    }

    // On again.
    w.send(patch(&root, true)).await;
    let sys = w.send(get("/system")).await.json();
    assert_eq!(sys["requestsEnabled"], true);
    // Gaps 2 and 3: the feature name appears with the flag, and the source is named.
    assert!(
        sys["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "requests"),
        "{sys}"
    );
    assert_eq!(sys["requestsSource"], "builtin");
}

#[tokio::test]
async fn a_seerr_proxy_alone_counts_as_connected() {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let w = world();
    let app = w
        .app
        .clone()
        .layer(axum::Extension(engine_api_swiftly::SeerrProxyOn));
    let res = app
        .oneshot(Request::get("/system").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["requestsEnabled"], true);
    // Without the proxy and without a Seerr address the same server says false.
    assert_eq!(
        w.send(get("/system")).await.json()["requestsEnabled"],
        false
    );
}

#[tokio::test]
async fn the_play_history_switch_is_admin_only_and_the_wipe_is_explicit() {
    let w = world();
    let root = w.login("root").await;
    let bob = w.login("bob").await;
    let patch = |t: &str, on: bool| {
        get("/admin/play-history")
            .method(Method::PATCH)
            .token(t)
            .json(json!({"enabled": on}))
    };
    assert_eq!(
        w.send(get("/admin/play-history").token(&root)).await.json()["enabled"],
        true
    );
    assert_eq!(
        w.send(patch(&bob, false)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(w.send(patch(&root, false)).await.json()["enabled"], false);
    assert!(!w.core.play_history_on());
    let del = |t: &str| get("/admin/play-history").method(Method::DELETE).token(t);
    assert_eq!(w.send(del(&bob)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(w.send(del(&root)).await.json()["deleted"], 0);
}
