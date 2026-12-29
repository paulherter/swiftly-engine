//! Every call Swiftly Player makes to a Seerr-compatible server (`tests/compat/swiftly-player-seerr.json`,
//! read from the player's `swiftly-seerr`) is served by Swiftly Wish: a registered route with that
//! method, and an answer that is no 4xx other than the ones the file lists in `accept` (a 404 only where
//! the file says the seed may lack the data), no 405 and no 5xx. `known_gap` may only shrink. Placeholders come from earlier answers:
//! {userid} {radarr} {media} {request} {request2} {issue}.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;

use axum::http::StatusCode;
use serde_json::Value;

use crate::contract::{call, login, rig};

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/compat/swiftly-player-seerr.json"
);
const PREFIX: &str = "/api/v1";

/// Axum-style match of a request path against a registered template (`{x}` is one segment).
fn matches(template: &str, path: &str) -> bool {
    let (t, p): (Vec<&str>, Vec<&str>) = (template.split('/').collect(), path.split('/').collect());
    t.len() == p.len()
        && t.iter()
            .zip(&p)
            .all(|(t, p)| (t.starts_with('{') && t.ends_with('}')) || t == p)
}

#[tokio::test]
async fn every_player_call_to_the_seerr_api_is_served() {
    let doc: Value = serde_json::from_slice(&std::fs::read(FILE).unwrap()).unwrap();
    assert_eq!(doc["api"], "seerr");
    let gaps: Vec<&str> = doc["known_gap"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_str().unwrap())
        .collect();
    let r = rig();
    let cookie = login(&r.app, "admin", "password-1").await;
    let table = engine_api_seerr::route_table();

    let mut ctx: HashMap<&str, String> = HashMap::new();
    let (_, _, me) = call(&r.app, "GET", "/auth/me", Some(&cookie), None).await;
    ctx.insert("userid", me["id"].to_string());
    let (_, _, servers) = call(&r.app, "GET", "/service/radarr", Some(&cookie), None).await;
    ctx.insert("radarr", servers[0]["id"].to_string());

    let mut problems = Vec::new();
    let mut hit_gaps = std::collections::BTreeSet::new();
    let (mut n, mut requests) = (0, 0);
    for rq in doc["requests"].as_array().unwrap() {
        let method = rq["method"].as_str().unwrap();
        let tpl = rq["path"].as_str().unwrap();
        let key = format!("{method} {}", tpl.split('?').next().unwrap());
        // ids are numbers: `"{media}"` in a body becomes the bare number
        let fill = |t: &str| {
            let mut s = t.to_owned();
            for (k, v) in &ctx {
                s = s
                    .replace(&format!("\"{{{k}}}\""), v)
                    .replace(&format!("{{{k}}}"), v);
            }
            s
        };
        let uri = fill(tpl.strip_prefix(PREFIX).expect("paths are as on the wire"));
        let bare = uri.split('?').next().unwrap();
        let routed = table
            .iter()
            .any(|(p, ms)| matches(p, bare) && ms.contains(&method));
        let anon = rq["auth"].as_str() == Some("none");
        let body = rq
            .get("body")
            .map(|b| serde_json::from_str(&fill(&b.to_string())).unwrap());
        let (status, _, answer) = call(
            &r.app,
            method,
            &uri,
            (!anon).then_some(cookie.as_str()),
            body,
        )
        .await;
        n += 1;
        // what later calls name: the first request, the second one, the issue and its media
        if method == "POST" && bare == "/request" && status.is_success() {
            let key = if requests == 0 { "request" } else { "request2" };
            requests += 1;
            ctx.insert(key, answer["id"].to_string());
            if key == "request" {
                ctx.insert("media", answer["media"]["id"].to_string());
            }
        }
        if method == "POST" && bare == "/issue" && status.is_success() {
            ctx.insert("issue", answer["id"].to_string());
        }
        let accepted = rq["accept"].as_array().is_some_and(|a| {
            a.iter()
                .any(|c| c.as_u64() == Some(u64::from(status.as_u16())))
        });
        let failed = !routed
            || status == StatusCode::METHOD_NOT_ALLOWED
            || status.is_server_error()
            || (status.is_client_error()
                && !accepted
                && !(status == StatusCode::NOT_FOUND && rq["data404"] == true));
        if gaps.contains(&key.as_str()) {
            hit_gaps.insert(key.clone());
            if !failed {
                problems.push(format!("{key} works now, remove it from known_gap"));
            }
        } else if failed && !accepted {
            problems.push(format!(
                "{method} {tpl} -> {status} (route {routed}) {answer}"
            ));
        }
    }
    for g in &gaps {
        if !hit_gaps.contains(*g) {
            problems.push(format!("known_gap entry {g} matches no request"));
        }
    }
    assert!(n >= 40, "only {n} requests");
    assert!(
        problems.is_empty(),
        "player calls not served:\n{}",
        problems.join("\n")
    );
}
