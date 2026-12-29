//! Every call Swiftly Player makes to the engine's own API (`tests/compat/swiftly-player-engine.json`,
//! read from the player's `swiftly-engine-client`) is served: it is a registered route with that
//! method, and the answer is no 4xx other than the ones the file lists in `accept` (a 404 only where the
//! file says the seed may lack the data), no 405 and no 5xx. `known_gap` may only shrink. Placeholders: {item}
//! {series} {library} {person} and, from earlier answers, {code} {secret} {code2} {playsession}.
//! Refresh the file by reading the client's source for the calls it makes, never by copying code.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::common::{get, world};
use crate::contract::path_matches;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/compat/swiftly-player-engine.json"
);
const PREFIX: &str = "/swiftly/v1";

#[tokio::test]
async fn every_player_call_to_the_engine_api_is_served() {
    let doc: Value = serde_json::from_slice(&std::fs::read(FILE).unwrap()).unwrap();
    assert_eq!(doc["api"], "swiftly");
    let gaps: Vec<&str> = doc["known_gap"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g.as_str().unwrap())
        .collect();
    let w = world();
    let token = w.login("alice").await;
    let table = engine_api_swiftly::route_table();

    // what the calls need from earlier answers
    let mut ctx: HashMap<&str, String> = HashMap::new();
    let device =
        |n: &str| json!({"deviceId": n, "client": "Swiftly Player", "clientVersion": "1.0"});
    for (code, secret, name) in [("code", "secret", "qc-1"), ("code2", "secret2", "qc-2")] {
        let r = w
            .send(
                get("/auth/quick-connect")
                    .method(Method::POST)
                    .json(device(name)),
            )
            .await;
        assert_eq!(r.status, StatusCode::OK);
        ctx.insert(code, r.json()["code"].as_str().unwrap().to_owned());
        ctx.insert(secret, r.json()["secret"].as_str().unwrap().to_owned());
    }
    let r = w
        .send(
            get("/playback/plan")
                .method(Method::POST)
                .token(&token)
                .json(json!({
                    "itemId": w.movie.to_string(),
                    "capabilities": {"containers": ["matroska"], "videoCodecs": ["h264"], "audioCodecs": ["aac"], "subtitles": [], "maxHeight": 1080, "hdr": false, "dv": false}
                })),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    ctx.insert(
        "playsession",
        r.json()["playSessionId"].as_str().unwrap().to_owned(),
    );

    let fill = |t: &str| {
        let mut s = t
            .replace("{item}", &w.movie.to_string())
            .replace("{series}", &w.series.to_string())
            .replace("{library}", &w.lib_movies.to_string())
            .replace(
                "{person}",
                &engine_domain::Id::from_bytes([9; 16]).to_string(),
            );
        for (k, v) in &ctx {
            s = s.replace(&format!("{{{k}}}"), v);
        }
        s
    };

    let mut problems = Vec::new();
    let mut hit_gaps = std::collections::BTreeSet::new();
    let mut n = 0;
    for rq in doc["requests"].as_array().unwrap() {
        let method = rq["method"].as_str().unwrap();
        let tpl = rq["path"].as_str().unwrap();
        let key = format!("{method} {}", tpl.split('?').next().unwrap());
        let uri = fill(tpl.strip_prefix(PREFIX).expect("paths are as on the wire"));
        let bare = uri.split('?').next().unwrap();
        let routed = table
            .iter()
            .any(|(p, ms)| path_matches(p, bare) && ms.contains(&method));
        let mut req = get(&uri).method(Method::from_bytes(method.as_bytes()).unwrap());
        if rq["auth"].as_str() != Some("none") {
            req = req.token(&token);
        }
        if let Some(b) = rq.get("body") {
            req = req.json(serde_json::from_str(&fill(&b.to_string())).unwrap());
        }
        let r = w.send(req).await;
        n += 1;
        let accepted = rq["accept"].as_array().is_some_and(|a| {
            a.iter()
                .any(|c| c.as_u64() == Some(u64::from(r.status.as_u16())))
        });
        let failed = !routed
            || r.status == StatusCode::METHOD_NOT_ALLOWED
            || r.status.is_server_error()
            || (r.status.is_client_error()
                && !accepted
                && !(r.status == StatusCode::NOT_FOUND && rq["data404"] == true));
        if gaps.contains(&key.as_str()) {
            hit_gaps.insert(key.clone());
            if !failed {
                problems.push(format!("{key} works now, remove it from known_gap"));
            }
        } else if failed {
            problems.push(format!(
                "{method} {tpl} -> {} (route {routed}) {}",
                r.status,
                String::from_utf8_lossy(&r.body)
                    .chars()
                    .take(160)
                    .collect::<String>()
            ));
        }
    }
    for g in &gaps {
        if !hit_gaps.contains(*g) {
            problems.push(format!("known_gap entry {g} matches no request"));
        }
    }
    assert!(n >= 30, "only {n} requests");
    assert!(
        problems.is_empty(),
        "player calls not served:\n{}",
        problems.join("\n")
    );
}
