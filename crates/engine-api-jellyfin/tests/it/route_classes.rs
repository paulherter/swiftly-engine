//! A1.2 route classification for the Jellyfin-compatible API. `route_classes/jellyfin_routes.txt`
//! gives every registered route one class; the tests fail on a route that is not listed (a new
//! module cannot be forgotten) and on a listed route that no longer exists, and check what a
//! caller without a token and a signed-in person without administrator rights ("bob") may do:
//!
//! - anonymous: 401 on everything except ANON (own proof) and GRANT (a stream grant of an earlier
//!   PlaybackInfo from the same address may open it);
//! - bob: never a success or 401 on ADMIN; never a success on OWN with another person's id in the
//!   path (the route answers 403 or 404); never 401 or a 5xx on USER; only a 5xx on MIXED.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use crate::common::{World, get, world};
use axum::http::Method;
use engine_domain::Id;
use serde_json::json;

const TABLE: &str = include_str!("route_classes/jellyfin_routes.txt");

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

pub fn fill(path: &str, id: &str) -> String {
    path.replace("{id}", id)
        .replace("{uid}", id)
        .replace("{item}", id)
        .replace("{kind}", "primary")
        .replace("{index}", "0")
        .replace("{ext}", "mkv")
        .replace("{fmt}", "vtt")
        .replace("{source}", id)
        .replace("{itemid}", id)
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
        .replace("{key}", "abc123")
}

/// OWN routes get another person's id where the person goes in the path.
fn uri_for(path: &str, class: &str, other: Id) -> String {
    let id = Id::from_bytes([1; 16]).to_string();
    let path = if class == "OWN" {
        path.replace("/users/{id}", &format!("/users/{other}"))
            .replace("{uid}", &other.to_string())
    } else {
        path.to_owned()
    };
    fill(&path, &id)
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

#[test]
fn every_route_is_classified_and_every_class_names_a_real_route() {
    let known = classes();
    let table = engine_api_jellyfin::route_table();
    let mut missing: Vec<&str> = table
        .iter()
        .map(|(p, _)| *p)
        .filter(|p| !known.contains_key(p))
        .collect();
    missing.dedup();
    assert!(
        missing.is_empty(),
        "routes without a class in tests/it/route_classes/jellyfin_routes.txt (decide: ANON, GRANT, ADMIN, OWN, USER, MIXED): {missing:?}"
    );
    for (p, c) in &known {
        assert!(
            ["ANON", "GRANT", "ADMIN", "OWN", "USER", "MIXED"].contains(c),
            "{p}: unknown class {c}"
        );
        assert!(
            table.iter().any(|(t, _)| t == p),
            "{p} is classified but not registered"
        );
    }
}

#[tokio::test]
async fn without_a_token_only_the_anonymous_classes_answer() {
    let w = world();
    let known = classes();
    for (path, methods) in engine_api_jellyfin::route_table() {
        let c = known[path];
        let uri = uri_for(path, c, w.alice);
        for m in methods {
            let s = send(&w, m, &uri, None).await;
            if !matches!(c, "ANON" | "GRANT") {
                assert_eq!(s, 401, "{m} {path} ({c}) answered {s} without a token");
            }
        }
    }
}

#[tokio::test]
async fn a_person_without_admin_rights_gets_nothing_from_admin_and_other_peoples_routes() {
    let w = world();
    let known = classes();
    let mut bob = w.login("bob").await;
    let mut problems = Vec::new();
    for (path, methods) in engine_api_jellyfin::route_table() {
        let c = known[path];
        if !matches!(c, "ADMIN" | "OWN" | "USER" | "MIXED") {
            continue;
        }
        let uri = uri_for(path, c, w.alice);
        for m in methods {
            let mut s = send(&w, m, &uri, Some(&bob)).await;
            if s == 401 {
                // A route such as logout ended the session: sign in again.
                bob = w.login("bob").await;
                s = send(&w, m, &uri, Some(&bob)).await;
            }
            let bad = match c {
                "ADMIN" => (200..400).contains(&s) || s == 401,
                "OWN" => (200..400).contains(&s) || s == 401 || s >= 500,
                "MIXED" => s >= 500,
                _ => s == 401 || s >= 500,
            };
            if bad {
                problems.push(format!("{m} {path} ({c}) answered {s}"));
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
