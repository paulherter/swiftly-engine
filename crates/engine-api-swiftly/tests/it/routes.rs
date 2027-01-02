//! SEC-60 for v1: the anonymous set equals the fixed list; everything else is 401 without a token.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use engine_api_swiftly::{HealthBoard, NoScan, ServerInfo, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_domain::Id;
use engine_testkit::FakeRepos;
use http_body_util::BodyExt;
use tower::ServiceExt;

/// Routes that answer without a token (their own checks apply: LOCAL or setup token, rate limit).
const ANON: &[&str] = &[
    "/health",
    "/system",
    // Public docs: route list and wire shapes only (API-2).
    "/openapi.json",
    "/setup",
    "/auth/login",
    // LOCAL only (a REMOTE peer gets an empty list), Quick Connect start and long poll (the secret
    // is the proof), and pictures (token or the compat switch, S1).
    "/auth/users",
    "/auth/quick-connect",
    "/auth/quick-connect/poll",
    "/images/{id}/{kind}",
    // The question the server asks itself over its own domain: 404 for every number it did not just draw.
    "/outside/probe/{nonce}",
    // Invite links: the 256-bit secret in the address is the proof (IMP-4).
    "/invites/{token}",
    "/invites/{token}/claim",
    // Last.fm sends the browser back here: the one-time state in the address (bound to the person who
    // started it, ten minutes, single use) is the proof.
    "/me/scrobbling/lastfm/callback",
];

/// The socket authenticates with its first message, not a header: a plain GET is refused as a bad
/// upgrade (400) and carries no data. `tests/live.rs` covers the in-socket token check.
const SOCKET: &[&str] = &["/events", "/me/notices/stream"];

/// Routes without a token whose own proof is a signature in the query (SEC-38, SEC-39, SEC-40):
/// without a valid `sig` they answer 401, with one the file (206 with a Range).
const SIGNED: &[&str] = &[
    "/play/{id}/file",
    "/play/{id}/subs/{name}",
    "/play/{id}/fonts/{index}",
    "/play/{id}/original/{*rest}",
    "/play/{id}/transcode/{*rest}",
    // A live channel's stream: the signature of the open stream is the proof (LIVE-3).
    "/livetv/streams/{stream}/{file}",
];

fn app() -> axum::Router {
    // The hidden features of the beta are on here: this test judges the sign-in rule of every
    // route (a hidden route answers 404 before it asks for a token, see advanced.rs).
    let repos = FakeRepos::new();
    engine_domain::SettingRepo::set(&repos, "advanced.features", serde_json::json!(true), 1)
        .unwrap();
    let core = Core::new(
        Repos::from_one(repos),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "Test".into(),
            quick_connect_enabled: false,
        },
    );
    engine_api_swiftly::router(V1State {
        core,
        health: HealthBoard::default(),
        scan: Arc::new(NoScan),
        info: Arc::new(ServerInfo {
            version: "0".into(),
            started_at: 0,
        }),
        setup_token: None,
        setup_token_file: None,
    })
}

#[tokio::test]
async fn anonymous_set_is_the_fixed_list() {
    let id = Id::from_bytes([1; 16]).to_string();
    let table = engine_api_swiftly::route_table();
    assert!(table.len() >= 9);
    for (path, methods) in &table {
        let uri = path
            .replace("{id}", &id)
            .replace("{name}", "2.vtt")
            .replace("{command}", "pause")
            .replace("{index}", "2")
            .replace("{season}", "2")
            .replace("{token}", &"0".repeat(64))
            .replace("{kind}", "primary")
            .replace("{code}", "ABC123")
            .replace("{nonce}", "abc")
            .replace("{mbid}", "aaaaaaaa-1111-1111-1111-111111111111")
            .replace("{sig}", "abc")
            .replace("{entry}", &id)
            .replace("{device}", &id)
            .replace("{stream}", &"a".repeat(32))
            .replace("{file}", "stream.ts")
            .replace("{*rest}", "main.m3u8");
        // A new path parameter needs its own value above, or the route may answer 400 before auth.
        assert!(!uri.contains('{'), "unfilled placeholder in {uri}");
        for m in *methods {
            let res = app()
                .oneshot(
                    Request::builder()
                        .method(*m)
                        .uri(&uri)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            if SOCKET.contains(path) {
                assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{m} {path}");
                continue;
            }
            if SIGNED.contains(path) {
                assert_eq!(
                    res.status(),
                    StatusCode::UNAUTHORIZED,
                    "{m} {path} without sig"
                );
                continue;
            }
            if res.status() != StatusCode::UNAUTHORIZED {
                assert!(
                    ANON.contains(path),
                    "{m} {path} answered {} without a token",
                    res.status()
                );
            }
        }
    }
    for a in ANON {
        assert!(table.iter().any(|(p, _)| p == a), "{a} not registered");
    }
}

#[tokio::test]
async fn errors_have_the_v1_form_and_unknown_paths_are_404() {
    let res = app()
        .oneshot(Request::builder().uri("/nope").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.headers().contains_key("x-request-id"));
    assert_eq!(res.headers()["cache-control"], "no-store");
    // SEC-2: JSON answers carry the strict policy (the web UI has its own CSP in engine-web).
    assert_eq!(res.headers()["referrer-policy"], "no-referrer");
    assert_eq!(
        res.headers()["content-security-policy"],
        "default-src 'none'; frame-ancestors 'none'"
    );
    let b: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(b["code"], "not_found");
    assert!(b["requestId"].as_str().is_some_and(|s| !s.is_empty()));
}
