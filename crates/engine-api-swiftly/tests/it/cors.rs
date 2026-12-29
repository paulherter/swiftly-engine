//! S2: v1 CORS answers only the server's own and the published origin, and the preflight lists
//! every method the route table uses (PUT and PATCH included).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use engine_api_swiftly::{HealthBoard, LiveConfig, NoScan, ServerInfo, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::Id;
use engine_testkit::FakeRepos;
use tower::ServiceExt;

fn app(published: Option<&str>) -> Router {
    let core = Core::new(
        Repos::from_one(FakeRepos::new()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    );
    engine_api_swiftly::router_with_live(
        V1State {
            core,
            health: HealthBoard::default(),
            scan: Arc::new(NoScan),
            info: Arc::new(ServerInfo {
                version: "0".into(),
                started_at: 0,
            }),
            setup_token: None,
            setup_token_file: None,
        },
        Duration::from_secs(30),
        LiveConfig {
            published_origin: published.map(Into::into),
            ..LiveConfig::default()
        },
    )
}

async fn send(app: &Router, m: Method, origin: Option<&str>) -> axum::http::HeaderMap {
    let mut b = Request::builder()
        .method(m)
        .uri("/health")
        .header(header::HOST, "engine.lan:8096");
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
        .headers()
        .clone()
}

#[tokio::test]
async fn only_own_and_published_origin_get_cors_headers() {
    let a = app(Some("https://media.example.org"));
    for origin in [
        "http://engine.lan:8096",
        "https://engine.lan:8096",
        "https://media.example.org",
    ] {
        let h = send(&a, Method::GET, Some(origin)).await;
        assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
        assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));
        assert!(h[header::VARY].to_str().unwrap().contains("Origin"));
    }
    for origin in ["https://evil.example", "http://192.168.1.1", "null"] {
        for m in [Method::GET, Method::OPTIONS] {
            let h = send(&a, m, Some(origin)).await;
            assert!(
                !h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "{origin} must not be allowed"
            );
        }
    }
    // No Origin (native app): nothing to allow, nothing sent.
    assert!(
        !send(&a, Method::GET, None)
            .await
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
    );
}

#[tokio::test]
async fn preflight_methods_come_from_the_route_table() {
    let a = app(None);
    let h = send(&a, Method::OPTIONS, Some("http://engine.lan:8096")).await;
    let allowed: Vec<&str> = h[header::ACCESS_CONTROL_ALLOW_METHODS]
        .to_str()
        .unwrap()
        .split(", ")
        .collect();
    let mut used = std::collections::BTreeSet::new();
    for (_, methods) in engine_api_swiftly::route_table() {
        used.extend(methods.iter().copied());
    }
    for m in &used {
        assert!(allowed.contains(m), "preflight lacks {m}: {allowed:?}");
    }
    assert!(allowed.contains(&"PUT") && allowed.contains(&"PATCH"));
    assert!(
        h[header::ACCESS_CONTROL_ALLOW_HEADERS]
            .to_str()
            .unwrap()
            .contains("Authorization")
    );
}

async fn req(app: &Router, m: Method, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(m)
                .uri(uri)
                .header(header::HOST, "engine.lan:8096")
                .header(header::ORIGIN, "https://2ab3.cast.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// A cast receiver reads signed play addresses from any origin; nothing else opens up.
#[tokio::test]
async fn signed_play_address_is_open_to_any_origin_and_nothing_else() {
    let a = app(None);
    let h = req(&a, Method::OPTIONS, "/play/s1/file?sig=abc").await;
    let h = h.headers();
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(h[header::ACCESS_CONTROL_ALLOW_HEADERS], "Range");
    assert_eq!(
        h[header::ACCESS_CONTROL_ALLOW_METHODS],
        "GET, HEAD, OPTIONS"
    );
    assert!(
        h[header::ACCESS_CONTROL_EXPOSE_HEADERS]
            .to_str()
            .unwrap()
            .contains("Content-Range")
    );
    // no signature, an empty one, another route, a write: the foreign origin gets nothing
    for (m, uri) in [
        (Method::OPTIONS, "/play/s1/file"),
        (Method::OPTIONS, "/play/s1/file?sig="),
        (Method::OPTIONS, "/items/x?sig=abc"),
        (Method::POST, "/play/s1/file?sig=abc"),
        (Method::GET, "/play/s1/file?sig=bad"),
    ] {
        let r = req(&a, m.clone(), uri).await;
        assert!(
            r.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "{m} {uri}"
        );
    }
}
