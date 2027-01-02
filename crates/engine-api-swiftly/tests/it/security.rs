//! A1.2 route classification for the Swiftly v1 API. `security/v1_routes.txt` gives every route
//! one class; the tests fail on a route that is not listed (a new module cannot be forgotten), on
//! a listed route that no longer exists, and check what a person without rights and a caller
//! without a token may do on each class:
//!
//! - anonymous: 401 on everything except ANON (own proof), SOCKET (400, the token travels in the
//!   first message) and SIGNED (401 without a signature);
//! - a signed-in person without administrator rights ("bob"): never a success on ADMIN, never 401
//!   (the token is good) or a 5xx on USER; USER_X may answer 500 because the test world has no
//!   service behind it (requests, discover, notifications).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use crate::common::{World, get, world};
use axum::http::Method;
use engine_domain::Id;
use serde_json::json;

const TABLE: &str = include_str!("security/v1_routes.txt");

fn classes() -> BTreeMap<&'static str, &'static str> {
    TABLE
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let (c, p) = l.split_once(' ').expect("CLASS path");
            (p, c)
        })
        .collect()
}

fn fill(path: &str, id: &str) -> String {
    path.replace("{id}", id)
        .replace("{name}", "2.vtt")
        .replace("{command}", "pause")
        .replace("{index}", "2")
        .replace("{token}", &"0".repeat(64))
        .replace("{kind}", "primary")
        .replace("{code}", "ABC123")
        .replace("{nonce}", "abc")
        .replace("{mbid}", "aaaaaaaa-1111-1111-1111-111111111111")
        .replace("{sig}", "abc")
        .replace("{device}", id)
        .replace("{entry}", id)
        .replace("{stream}", &"a".repeat(32))
        .replace("{file}", "stream.ts")
        .replace("{*rest}", "main.m3u8")
}

#[test]
fn every_route_is_classified_and_every_class_names_a_real_route() {
    let known = classes();
    let table = engine_api_swiftly::route_table();
    let mut missing: Vec<&str> = table
        .iter()
        .map(|(p, _)| *p)
        .filter(|p| !known.contains_key(p))
        .collect();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "routes without a class in tests/it/security/v1_routes.txt (decide: ANON, SOCKET, SIGNED, ADMIN, USER, USER_X): {missing:?}"
    );
    for (p, c) in &known {
        assert!(
            ["ANON", "SOCKET", "SIGNED", "ADMIN", "USER", "USER_X"].contains(c),
            "{p}: unknown class {c}"
        );
        assert!(
            table.iter().any(|(t, _)| t == p),
            "{p} is classified but not registered"
        );
    }
    // The admin convention: everything under /admin/ is ADMIN, nothing else may hide there.
    for (p, c) in &known {
        if p.starts_with("/admin/") {
            assert_eq!(*c, "ADMIN", "{p}");
        }
    }
}

async fn send(w: &World, m: &str, uri: &str, token: Option<&str>) -> u16 {
    let mut r = get(uri)
        .method(m.parse::<Method>().unwrap())
        .json(json!({}));
    if let Some(t) = token {
        r = r.token(t);
    }
    w.send(r).await.status.as_u16()
}

#[tokio::test]
async fn without_a_token_only_the_anonymous_classes_answer() {
    let w = world();
    let id = Id::from_bytes([1; 16]).to_string();
    let known = classes();
    for (path, methods) in engine_api_swiftly::route_table() {
        let c = known[path];
        let uri = fill(path, &id);
        for m in methods {
            let s = send(&w, m, &uri, None).await;
            match c {
                "ANON" => {}
                "SOCKET" => assert_eq!(s, 400, "{m} {path}"),
                _ => assert_eq!(s, 401, "{m} {path} ({c}) answered {s} without a token"),
            }
        }
    }
}

#[tokio::test]
async fn a_person_without_admin_rights_gets_nothing_from_admin_routes() {
    let w = world();
    let id = Id::from_bytes([1; 16]).to_string();
    let known = classes();
    let mut bob = w.login("bob").await;
    let mut n = 0;
    let mut problems = Vec::new();
    for (path, methods) in engine_api_swiftly::route_table() {
        let c = known[path];
        if !matches!(c, "ADMIN" | "USER" | "USER_X") {
            continue;
        }
        let uri = fill(path, &id);
        for m in methods {
            let mut s = send(&w, m, &uri, Some(&bob)).await;
            if s == 401 {
                // A route such as logout ended the session: sign in again on a new device.
                n += 1;
                bob = w.login_on("bob", &format!("sec-{n}")).await;
                s = send(&w, m, &uri, Some(&bob)).await;
            }
            let bad = match c {
                "ADMIN" => (200..400).contains(&s) || s == 401,
                "USER" => s == 401 || s >= 500,
                _ => s == 401,
            };
            if bad {
                problems.push(format!("{m} {path} ({c}) answered {s}"));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

#[tokio::test]
async fn administrators_pass_the_admin_gate_that_bob_does_not() {
    // Guards the test above against a world where every call is refused for a reason that has
    // nothing to do with rights: the same person-less probe as an administrator reaches the handler.
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    for uri in ["/admin/users", "/admin/overview", "/admin/server"] {
        let r = w.send(get(uri).token(&root)).await.status.as_u16();
        let b = w.send(get(uri).token(&bob)).await.status.as_u16();
        assert_eq!(r, 200, "{uri} as administrator");
        assert_eq!(b, 403, "{uri} as a person without rights");
    }
}
