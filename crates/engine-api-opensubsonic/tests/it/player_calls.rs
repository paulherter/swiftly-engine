//! Every endpoint Swiftly Player's `swiftly-subsonic` calls (`tests/compat/swiftly-player-subsonic.json`)
//! is in the endpoint table, and the dispatcher serves it (`classes.rs` ties table and dispatcher).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_api_opensubsonic::ENDPOINTS;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/compat/swiftly-player-subsonic.json"
);

#[test]
fn every_endpoint_the_player_calls_is_served() {
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(FILE).unwrap()).unwrap();
    assert_eq!(doc["api"], "opensubsonic");
    assert!(doc["known_gap"].as_array().unwrap().is_empty());
    let calls = doc["requests"].as_array().unwrap();
    assert!(calls.len() >= 30, "only {} calls", calls.len());
    let missing: Vec<String> = calls
        .iter()
        .map(|r| {
            r["path"]
                .as_str()
                .unwrap()
                .trim_start_matches("/rest/")
                .to_owned()
        })
        .filter(|n| !ENDPOINTS.iter().any(|(e, _)| *e == n.to_ascii_lowercase()))
        .collect();
    assert!(missing.is_empty(), "player calls not served: {missing:?}");
}
