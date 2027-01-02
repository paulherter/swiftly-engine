//! Audit fixes: image path safety, LOCAL/REMOTE, route table (SEC-60), headers, CORS,
//! lockout per (user, ip), `api_key` scope.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::{Method, StatusCode};
use common::*;
use engine_domain::*;
use serde_json::json;

fn anon(uri: &str) -> Req<'static> {
    Req {
        headers: vec![],
        ..get(uri)
    }
}

fn image_row(owner: Id, path: &std::path::Path, n: u8) -> ImageRow {
    ImageRow {
        id: Id::from_bytes([n; 16]),
        owner: ImageOwner::Item,
        owner_id: owner,
        kind: "primary".into(),
        idx: 0,
        source: "local".into(),
        path: path.to_string_lossy().into_owned(),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: format!("t{n}"),
        fetched_at: 1,
    }
}

#[tokio::test]
async fn image_paths_are_checked_like_stream_paths() {
    let w = world();
    let movies = w.root.join("movies");
    // symlink inside the root pointing outside
    std::os::unix::fs::symlink(w.root.join("outside.mkv"), movies.join("evil.jpg")).unwrap();
    // a big file inside the root (over 20 MB)
    let big = std::fs::File::create(movies.join("big.jpg")).unwrap();
    big.set_len(21 * 1024 * 1024).unwrap();
    for (n, path) in [
        (1u8, movies.join("evil.jpg")),
        (2, "/etc/hosts".into()),
        (3, w.root.join("outside.mkv")),
        (4, movies.join("big.jpg")),
        (5, movies.join("..").join("outside.mkv")),
    ] {
        let item = w.ep2;
        ImageRepo::delete_for_owner(&w.repos, ImageOwner::Item, item).unwrap();
        ImageRepo::set(&w.repos, image_row(item, &path, n)).unwrap();
        let r = w.send(anon(&format!("/Items/{item}/Images/Primary"))).await;
        assert_eq!(
            (r.status, r.body.len()),
            (StatusCode::NOT_FOUND, 0),
            "{path:?}"
        );
    }
    // the regular image inside the root still works
    let r = w
        .send(anon(&format!("/Items/{}/Images/Primary", w.movie)))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn no_connect_info_is_remote_and_mapped_ipv6_is_canonical() {
    let w = world();
    UserRepo::create(
        &w.repos,
        NewUser {
            name: "kid".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let login = || {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "kid", "Pw": ""}))
    };
    // no ConnectInfo: REMOTE, no passwordless login, no public user list
    assert_eq!(w.send(login()).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(w.send(anon("/Users/Public")).await.json(), json!([]));
    // IPv4-mapped IPv6 of a private address is LOCAL
    assert_eq!(
        w.send(login().peer("::ffff:192.168.1.5")).await.status,
        StatusCode::OK
    );
    // a mapped public address is still REMOTE
    assert_eq!(
        w.send(login().peer("::ffff:8.8.8.8")).await.status,
        StatusCode::UNAUTHORIZED
    );
    // the unspecified address is not loopback
    assert_eq!(
        w.send(login().peer("0.0.0.0")).await.status,
        StatusCode::UNAUTHORIZED
    );
}

const ANON: &[&str] = &[
    "/health",
    "/system/info/public",
    "/system/ping",
    "/getutctime",
    "/users/public",
    "/users/authenticatebyname",
    "/users/authenticatewithquickconnect",
    "/quickconnect/enabled",
    "/quickconnect/initiate",
    "/quickconnect/connect",
    "/branding/configuration",
    "/branding/css",
    "/branding/css.css",
    "/items/{id}/images/{kind}",
    "/items/{id}/images/{kind}/{index}",
    "/users/{id}/images/{kind}",
];

#[tokio::test]
async fn route_table_anonymous_set_is_the_fixed_list() {
    let w = world();
    let id = Id::from_bytes([1; 16]).to_string();
    let table = engine_api_jellyfin::route_table();
    assert!(table.len() > 40);
    for (path, methods) in table {
        let uri = path
            .replace("{id}", &id)
            .replace("{uid}", &id)
            .replace("{item}", &id)
            .replace("{kind}", "primary")
            .replace("{index}", "0")
            .replace("{ext}", "mkv")
            .replace("{fmt}", "vtt")
            .replace("{source}", &id)
            .replace("{itemid}", &id)
            .replace("{newindex}", "0")
            .replace("{stream}", "00000000000000000000000000000001")
            .replace("{part}", "seg")
            .replace("{ticks}", "0")
            .replace("{width}", "320")
            .replace("{file}", "tiles.m3u8")
            .replace("{name}", "abc")
            .replace("{command}", "pause")
            .replace("{playlist}", "main")
            .replace("{seg}", "0.mp4")
            .replace("{year}", "2020")
            .replace("{key}", "abc123");
        // A new path parameter needs its own value above, or the route answers 400 before auth.
        assert!(!uri.contains('{'), "unfilled placeholder in {uri}");
        for m in methods {
            let r = w
                .send(
                    Req {
                        headers: vec![],
                        ..get(&uri)
                    }
                    .method(m.parse().unwrap()),
                )
                .await;
            if r.status != StatusCode::UNAUTHORIZED {
                assert!(
                    ANON.contains(&path),
                    "{m} {path} answered {} without a token but is not on the anonymous list",
                    r.status
                );
            }
        }
    }
    // the list itself is real: every entry is registered
    let table = engine_api_jellyfin::route_table();
    for a in ANON {
        assert!(table.iter().any(|(p, _)| p == a), "{a} not registered");
    }
}

#[tokio::test]
async fn base_headers_and_cors() {
    let w = world();
    let t = w.login("alice").await;
    let r = w.send(get("/UserViews").token(&t)).await;
    assert_eq!(r.headers["x-content-type-options"], "nosniff");
    assert!(r.headers.contains_key("x-request-id"));
    // The Swiftly marker (CLIENT-CONTRACT.md 12) rides on the Jellyfin answers too.
    assert_eq!(r.headers["x-swiftly-engine"], "1.0");
    assert_eq!(r.headers["cache-control"], "no-store");
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    assert!(!r.headers.contains_key("access-control-allow-credentials"));
    let r2 = w.send(get("/UserViews").token(&t)).await;
    assert_ne!(r.headers["x-request-id"], r2.headers["x-request-id"]);
    // preflight
    let r = w
        .send(
            Req {
                headers: vec![
                    ("origin", "https://app.example".into()),
                    ("access-control-request-method", "GET".into()),
                ],
                ..get("/Items")
            }
            .method(Method::OPTIONS),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(r.headers["access-control-allow-origin"], "*");
    assert!(
        r.headers["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .to_lowercase()
            .contains("x-emby-token")
    );
    assert_eq!(r.headers["access-control-max-age"], "3600");
    // Like Jellyfin: any origin, any method, never credentials (PUT/PATCH included).
    let methods = r.headers["access-control-allow-methods"].to_str().unwrap();
    for m in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
        assert!(methods.contains(m), "{m} in {methods}");
    }
    assert!(!r.headers.contains_key("access-control-allow-credentials"));
    // images are not no-store JSON
    let r = w
        .send(anon(&format!("/Items/{}/Images/Primary", w.movie)))
        .await;
    assert_ne!(
        r.headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn lockout_is_per_user_and_ip_and_looks_like_a_wrong_password() {
    let w = world();
    let login = |pw: &str| {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": pw}))
    };
    for _ in 0..5 {
        assert_eq!(
            w.send(login("wrong").peer("203.0.113.9")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    // locked for (alice, X): even the right password is the same plain 401, no 429
    let r = w.send(login("secret-pass").peer("203.0.113.9")).await;
    assert_eq!((r.status, r.body.len()), (StatusCode::UNAUTHORIZED, 0));
    assert!(!r.headers.contains_key("retry-after"));
    // the same account from another REMOTE IP is not locked (SEC-88), and LOCAL works
    assert_eq!(
        w.send(login("secret-pass").peer("198.51.100.4"))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        w.send(login("secret-pass").peer("192.168.1.2"))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn api_key_query_only_on_stream_and_image_routes() {
    let w = world();
    let t = w.login("alice").await;
    for uri in [
        format!("/UserViews?api_key={t}"),
        format!("/Items?ApiKey={t}"),
        format!("/Users/Me?api_key={t}"),
    ] {
        assert_eq!(
            w.send(anon(&uri)).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    let r = w
        .send(anon(&format!(
            "/Videos/{}/stream?static=true&api_key={t}",
            w.movie
        )))
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn api_key_query_never_authorizes_a_write() {
    let w = world();
    let t = w.login("alice").await;
    // reads on media routes keep working, writes need a header token
    let r = w
        .send(
            anon(&format!(
                "/Videos/ActiveEncodings?playSessionId=x&api_key={t}"
            ))
            .method(Method::DELETE),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = w
        .send(
            anon("/Videos/ActiveEncodings?playSessionId=x")
                .method(Method::DELETE)
                .token(&t),
        )
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(
            anon(&format!(
                "/Videos/{}/stream?static=true&api_key={t}",
                w.movie
            ))
            .method(Method::HEAD),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn quick_connect_cannot_be_approved_twice() {
    let w = world();
    let ta = w.login("alice").await;
    let tb = w.login("bob").await;
    let j = w.send(anon("/QuickConnect/Initiate")).await.json();
    let (secret, code) = (
        j["Secret"].as_str().unwrap().to_owned(),
        j["Code"].as_str().unwrap().to_owned(),
    );
    assert_eq!(
        w.send(
            get(&format!("/QuickConnect/Authorize?code={code}"))
                .method(Method::POST)
                .token(&ta)
        )
        .await
        .status,
        StatusCode::OK
    );
    // bob must not take the approval over
    let r = w
        .send(
            get(&format!("/QuickConnect/Authorize?code={code}"))
                .method(Method::POST)
                .token(&tb),
        )
        .await;
    assert_ne!(r.status, StatusCode::OK);
    let r = w
        .send(
            anon("/Users/AuthenticateWithQuickConnect")
                .method(Method::POST)
                .json(json!({"Secret": secret})),
        )
        .await;
    assert_eq!(r.json()["User"]["Name"], "alice");
}

// ---- SEC-2

#[tokio::test]
async fn one_account_is_limited_across_many_ips_with_retry_after() {
    let w = world();
    let login = |ip: &str| {
        get("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": "wrong"}))
            .peer(ip)
    };
    // 20 tries per minute for the account, each from a different remote IP.
    for i in 0..20 {
        let r = w.send(login(&format!("203.0.113.{}", i + 1))).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "try {i}");
    }
    let r = w.send(login("198.51.100.77")).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key("retry-after"));
    // Case does not dodge it.
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": " ALICE ", "Pw": "wrong"}))
                .peer("198.51.100.78"),
        )
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // The owner at home is never locked out by that flood.
    let r = w
        .send(
            get("/Users/AuthenticateByName")
                .method(Method::POST)
                .json(json!({"Username": "alice", "Pw": "secret-pass"}))
                .peer("192.168.1.20"),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
}

/// Tries of strangers for one name do not shut out the person on a device or at an address they signed in
/// from before, and neither is a place to guess on.
#[tokio::test]
async fn a_known_device_or_address_gets_in_while_strangers_guess() {
    let w = world();
    let try_it = |pw: &str, device: &str, ip: &str| {
        let client = format!(
            "MediaBrowser Client=\"T\", Device=\"D\", DeviceId=\"{device}\", Version=\"1\""
        );
        let mut r = anon("/Users/AuthenticateByName")
            .method(Method::POST)
            .json(json!({"Username": "alice", "Pw": pw}))
            .peer(ip);
        r.headers.push(("x-emby-authorization", client));
        w.send(r)
    };
    let (ok, no, busy) = (
        StatusCode::OK,
        StatusCode::UNAUTHORIZED,
        StatusCode::TOO_MANY_REQUESTS,
    );
    let (home, away) = ("198.51.100.4", "198.51.100.99");
    assert_eq!(try_it("secret-pass", "phone", home).await.status, ok);
    for i in 0..20 {
        let ip = format!("203.0.113.{}", i + 1);
        assert_eq!(try_it("wrong", "x", &ip).await.status, no, "try {i}");
    }
    let stranger = || try_it("secret-pass", "x", "203.0.113.77");
    assert_eq!(stranger().await.status, busy);
    // The phone somewhere else, and another device at the address of the phone.
    assert_eq!(try_it("secret-pass", "phone", away).await.status, ok);
    assert_eq!(try_it("secret-pass", "tablet", home).await.status, ok);
    assert_eq!(stranger().await.status, busy, "that ended nothing");
    // Somebody who knows the name of the device has five tries, from wherever they come.
    for i in 0..5 {
        let ip = format!("192.0.2.{}", i + 1);
        assert_eq!(try_it("wrong", "phone", &ip).await.status, no);
    }
    assert_eq!(
        try_it("secret-pass", "phone", "192.0.2.50").await.status,
        busy
    );
    // And so has somebody at the address.
    for _ in 0..5 {
        assert_eq!(try_it("wrong", "y", home).await.status, no);
    }
    assert_ne!(try_it("secret-pass", "y", home).await.status, ok);
}

#[tokio::test]
async fn json_answers_carry_referrer_and_csp_but_not_pictures() {
    use axum::response::IntoResponse;
    let w = world();
    let t = w.login("alice").await;
    let r = w.send(get("/UserViews").token(&t)).await;
    assert_eq!(r.headers["referrer-policy"], "no-referrer");
    assert_eq!(
        r.headers["content-security-policy"],
        "default-src 'none'; frame-ancestors 'none'"
    );
    // Overload from the Argon2 queue is a 503 with Retry-After, never a 401 or a hang.
    let o = engine_api_jellyfin::error::ApiError(EngineError::Overloaded {
        retry_after: std::time::Duration::from_secs(5),
    })
    .into_response();
    assert_eq!(o.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(o.headers()["retry-after"], "5");
}

#[tokio::test]
async fn new_passwords_need_eight_characters_on_every_path() {
    assert!(engine_auth::check_new_password("1234567").is_err());
    assert!(engine_auth::check_new_password("12345678").is_ok());
    assert!(engine_auth::check_new_password(&"a".repeat(1025)).is_err());
    let w = world();
    let root = UserRepo::create(
        &w.repos,
        NewUser {
            name: "root".into(),
            password_hash: Some(engine_auth::hash_password("secret-pass").unwrap()),
            policy: Policy {
                is_administrator: true,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    let admin = w.login("root").await;
    let r = w
        .send(
            get("/Users/New")
                .method(Method::POST)
                .token(&admin)
                .json(json!({"Name": "bob", "Password": "short"})),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::BAD_REQUEST,
        "create user: {}",
        r.status
    );
    // Changing a password has the same floor.
    let r = w
        .send(
            get(&format!(
                "/Users/{}/Password",
                root.id.to_string().replace('-', "")
            ))
            .method(Method::POST)
            .token(&admin)
            .json(json!({"CurrentPw": "secret-pass", "NewPw": "short"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "change password");
}
