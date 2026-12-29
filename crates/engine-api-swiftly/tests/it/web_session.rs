//! SEC-S10: the web UI signs in with an HttpOnly, SameSite=Strict (Secure over HTTPS) session cookie plus a
//! CSRF header on every state-changing request; Bearer tokens for apps are unchanged.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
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
    core.create_first_admin("alice", "long enough pw").unwrap();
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

struct R {
    status: StatusCode,
    cookies: Vec<String>,
    json: serde_json::Value,
}

async fn send(
    app: &Router,
    m: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> R {
    let mut b = Request::builder()
        .method(m)
        .uri(uri)
        .header(header::HOST, "engine.lan:8096");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if body.is_some() {
        b = b.header(header::CONTENT_TYPE, "application/json");
    }
    let res = app
        .clone()
        .oneshot(b.body(Body::from(body.unwrap_or("").to_owned())).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    R {
        status,
        cookies,
        json: serde_json::from_slice(&bytes).unwrap_or_default(),
    }
}

const LOGIN: &str = r#"{"username":"alice","password":"long enough pw","deviceId":"d1"}"#;

fn value(cookies: &[String], name: &str) -> String {
    cookies
        .iter()
        .find_map(|c| c.strip_prefix(&format!("{name}=")))
        .and_then(|v| v.split(';').next())
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn cookie_flags_over_http_and_https() {
    let a = app(None);
    let r = send(
        &a,
        Method::POST,
        "/auth/login",
        &[("x-swiftly-session", "cookie")],
        Some(LOGIN),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let s = r
        .cookies
        .iter()
        .find(|c| c.starts_with("swiftly_session="))
        .unwrap();
    assert!(
        s.contains("HttpOnly") && s.contains("SameSite=Strict") && s.contains("Path=/"),
        "{s}"
    );
    assert!(!s.contains("Secure"), "plain HTTP must not set Secure: {s}");
    let c = r
        .cookies
        .iter()
        .find(|c| c.starts_with("swiftly_csrf="))
        .unwrap();
    assert!(
        !c.contains("HttpOnly") && c.contains("SameSite=Strict"),
        "{c}"
    );
    // over HTTPS (published address) the cookies are Secure
    let a = app(Some("https://media.example.org"));
    let r = send(
        &a,
        Method::POST,
        "/auth/login",
        &[("x-swiftly-session", "cookie")],
        Some(LOGIN),
    )
    .await;
    assert!(
        r.cookies.iter().all(|c| c.contains("Secure")),
        "{:?}",
        r.cookies
    );
    // an app (no header) gets no cookie
    let r = send(&a, Method::POST, "/auth/login", &[], Some(LOGIN)).await;
    assert!(r.cookies.is_empty());
}

#[tokio::test]
async fn cookie_reads_work_and_writes_need_the_csrf_header() {
    let a = app(None);
    let l = send(
        &a,
        Method::POST,
        "/auth/login",
        &[("x-swiftly-session", "cookie")],
        Some(LOGIN),
    )
    .await;
    let session = value(&l.cookies, "swiftly_session");
    let csrf = value(&l.cookies, "swiftly_csrf");
    let cookie = format!("swiftly_session={session}; swiftly_csrf={csrf}");
    // GET with the cookie only
    let r = send(&a, Method::GET, "/libraries", &[("cookie", &cookie)], None).await;
    assert_eq!(r.status, StatusCode::OK);
    // a state-changing request without the header: 403
    let patch = r#"{"played":true}"#;
    let r = send(
        &a,
        Method::PATCH,
        "/user-data/00000000000000000000000000000001",
        &[("cookie", &cookie)],
        Some(patch),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // a wrong value (the cookie echoed by an attacker who can not read it): 403
    let r = send(
        &a,
        Method::PATCH,
        "/user-data/00000000000000000000000000000001",
        &[("cookie", &cookie), ("x-csrf-token", "guess")],
        Some(patch),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // the right header passes the guard (the item does not exist: 404, not 403)
    let r = send(
        &a,
        Method::PATCH,
        "/user-data/00000000000000000000000000000001",
        &[("cookie", &cookie), ("x-csrf-token", &csrf)],
        Some(patch),
    )
    .await;
    assert_ne!(r.status, StatusCode::FORBIDDEN);
    assert_ne!(r.status, StatusCode::UNAUTHORIZED);
    // cross-site: right header but a foreign Origin: 403
    let r = send(
        &a,
        Method::PATCH,
        "/user-data/00000000000000000000000000000001",
        &[
            ("cookie", &cookie),
            ("x-csrf-token", &csrf),
            ("origin", "https://evil.example"),
        ],
        Some(patch),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // a cross-site logout is refused too, and the session stays valid
    let r = send(
        &a,
        Method::POST,
        "/auth/logout",
        &[("cookie", &cookie), ("origin", "https://evil.example")],
        Some("{}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send(&a, Method::GET, "/libraries", &[("cookie", &cookie)], None).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn bearer_needs_no_csrf_and_logout_clears_the_cookies() {
    let a = app(None);
    let l = send(&a, Method::POST, "/auth/login", &[], Some(LOGIN)).await;
    let token = l.json["token"].as_str().unwrap().to_owned();
    let bearer = format!("Bearer {token}");
    let r = send(
        &a,
        Method::PATCH,
        "/user-data/00000000000000000000000000000001",
        &[("authorization", &bearer)],
        Some(r#"{"played":true}"#),
    )
    .await;
    assert_ne!(r.status, StatusCode::FORBIDDEN, "bearer path unchanged");
    assert_ne!(r.status, StatusCode::UNAUTHORIZED);
    // an existing sign-in becomes the web session
    let s = send(
        &a,
        Method::POST,
        "/auth/session",
        &[("authorization", &bearer)],
        Some("{}"),
    )
    .await;
    assert_eq!(s.status, StatusCode::NO_CONTENT);
    let session = value(&s.cookies, "swiftly_session");
    let csrf = value(&s.cookies, "swiftly_csrf");
    let cookie = format!("swiftly_session={session}; swiftly_csrf={csrf}");
    let out = send(
        &a,
        Method::POST,
        "/auth/logout",
        &[("cookie", &cookie), ("x-csrf-token", &csrf)],
        Some("{}"),
    )
    .await;
    assert_eq!(out.status, StatusCode::NO_CONTENT);
    assert!(
        out.cookies.iter().all(|c| c.contains("Max-Age=0")),
        "{:?}",
        out.cookies
    );
    let r = send(&a, Method::GET, "/libraries", &[("cookie", &cookie)], None).await;
    assert_eq!(
        r.status,
        StatusCode::UNAUTHORIZED,
        "the session is revoked, not just forgotten"
    );
}
