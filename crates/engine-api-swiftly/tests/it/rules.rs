//! SEC-61 (no paths for anonymous callers), setup rules, gateway rule, rejection form.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use engine_api_swiftly::{HealthBoard, NoScan, ServerInfo, TestPeer, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::Id;
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use swiftly_proto::v1::{Problem, Severity};
use tower::ServiceExt;

fn world(token: Option<&str>) -> (Router, Core) {
    let core = Core::new(
        Repos::from_one(FakeRepos::new()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    let health = HealthBoard::default();
    health.set(vec![Problem {
        id: "media_unreadable".into(),
        severity: Severity::Warning,
        message: "The media folder /secret/place can not be read.".into(),
        fix: "Mount it.".into(),
    }]);
    let app = engine_api_swiftly::router(V1State {
        core: core.clone(),
        health,
        scan: Arc::new(NoScan),
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: token.map(Into::into),
        setup_token_file: None,
    });
    (app, core)
}

async fn call(
    app: &Router,
    m: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
    ip: Option<&str>,
) -> (StatusCode, String) {
    let mut b = Request::builder().method(m).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let body = match &body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body).unwrap();
    if let Some(ip) = ip {
        req.extensions_mut()
            .insert(TestPeer(ip.parse::<IpAddr>().unwrap()));
    }
    let res = app.clone().oneshot(req).await.unwrap();
    let st = res.status();
    (
        st,
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap(),
    )
}

async fn admin_header(app: &Router, core: &Core) -> String {
    core.create_first_admin("alice", "long enough pw").unwrap();
    let (_, b) = call(
        app,
        Method::POST,
        "/auth/login",
        &[],
        Some(json!({"username": "alice", "password": "long enough pw"})),
        None,
    )
    .await;
    format!(
        "Bearer {}",
        serde_json::from_str::<Value>(&b).unwrap()["token"]
            .as_str()
            .unwrap()
    )
}

#[tokio::test]
async fn sec61_anonymous_sees_ids_never_paths_and_admin_sees_the_fix() {
    let (app, core) = world(None);
    let auth = admin_header(&app, &core).await;
    for uri in ["/health", "/system"] {
        let (st, body) = call(&app, Method::GET, uri, &[], None, None).await;
        assert_eq!(st, StatusCode::OK);
        assert!(body.contains("media_unreadable"), "{body}");
        assert!(
            !body.contains("/secret") && !body.contains("Mount"),
            "{uri} leaked: {body}"
        );
    }
    let (st, _) = call(&app, Method::GET, "/system/health", &[], None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, body) = call(
        &app,
        Method::GET,
        "/system/health",
        &[("authorization", &auth)],
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.contains("/secret/place") && body.contains("Mount it."));
}

#[tokio::test]
async fn setup_is_404_for_everything_once_an_admin_exists() {
    let (app, core) = world(None);
    core.create_first_admin("alice", "long enough pw").unwrap();
    for m in [Method::POST, Method::GET, Method::PUT, Method::DELETE] {
        let (st, _) = call(
            &app,
            m.clone(),
            "/setup",
            &[],
            Some(json!({"nonsense": true})),
            Some("192.168.1.2"),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{m}");
    }
    let r = Request::builder()
        .method(Method::POST)
        .uri("/setup")
        .header("content-type", "application/json")
        .body(Body::from("{ not json"))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(r).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn setup_needs_the_token_even_from_local_and_behind_a_gateway() {
    let (app, _) = world(Some("tok-123"));
    let body = || Some(json!({"username": "alice", "password": "long enough pw"}));
    // No token: refused LOCAL, from a gateway address and from outside.
    for ip in ["192.168.1.2", "127.0.0.1", "172.17.0.1", "8.8.8.8"] {
        let (st, _) = call(&app, Method::POST, "/setup", &[], body(), Some(ip)).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{ip}");
    }
    let (st, _) = call(
        &app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-124")],
        body(),
        Some("192.168.1.2"),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, b) = call(&app, Method::GET, "/system", &[], None, Some("172.17.0.1")).await;
    assert!(st.is_success() && b.contains("shared_client_ip"), "{b}");
    // The token opens it, from a LAN address too.
    let (st, _) = call(
        &app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "tok-123")],
        body(),
        Some("192.168.1.2"),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
}

#[tokio::test]
async fn setup_without_a_token_configured_stays_closed() {
    let (app, _) = world(None);
    let (st, _) = call(
        &app,
        Method::POST,
        "/setup",
        &[("x-swiftly-setup-token", "")],
        Some(json!({"username": "alice", "password": "long enough pw"})),
        Some("192.168.1.2"),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn rejections_use_the_v1_error_form() {
    let (app, core) = world(None);
    let auth = admin_header(&app, &core).await;
    let h = [("authorization", auth.as_str())];
    for (m, uri, body) in [
        (Method::POST, "/auth/login", Some(json!({"wrong": 1}))),
        (Method::GET, "/items?limit=abc", None),
        (Method::GET, "/items/not-an-id", None),
    ] {
        let (st, b) = call(&app, m, uri, &h, body, None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{uri}: {b}");
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["code"], "invalid_request");
        assert!(
            v["requestId"].as_str().is_some_and(|s| !s.is_empty()),
            "{b}"
        );
    }
}
