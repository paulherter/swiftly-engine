// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! E-7: every recorded answer of a v1 route (`tests/fixtures/v1/*.json`, written by the
//! `fixtures` test of `engine-api-swiftly`) must deserialise with the v1 types, and
//! serialising it again must give the same JSON (nothing the server sends is dropped).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use swiftly_proto::v1 as w;

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/v1/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}")))
        .unwrap()
}

fn check<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let v = fixture(name);
    let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(
        serde_json::to_value(&t).unwrap(),
        v,
        "{name}: lost fields on the way back"
    );
    t
}

#[test]
fn every_fixture_decodes_with_the_v1_types() {
    let sys: w::System = check("system");
    assert_eq!(sys.product, "swiftly-engine");
    assert!(sys.features.iter().any(|f| f == "sync"));
    let _: w::LoginResponse = check("auth-login");
    let _: w::Me = check("me");
    let _: w::LibraryList = check("libraries");
    let page: w::ItemPage = check("items");
    assert!(!page.items.is_empty());
    let item: w::Item = check("item");
    assert!(item.image.is_some());
    let _: w::Item = check("item-episode");
    let _: w::Home = check("home");
    let _: w::SyncPage = check("sync");
    let _: w::UserData = check("user-data");
    let _: w::UserData = check("user-data-patched");
    let _: w::play::PlanResponse = check("playback-plan");
    let e: w::ErrorBody = check("error");
    assert_eq!(e.code, "not_found");
}

#[test]
fn every_fixture_file_is_covered_by_the_test_above() {
    let known = [
        "system",
        "auth-login",
        "me",
        "libraries",
        "items",
        "item",
        "item-episode",
        "home",
        "sync",
        "user-data",
        "user-data-patched",
        "playback-plan",
        "error",
    ];
    let dir = format!("{}/tests/fixtures/v1", env!("CARGO_MANIFEST_DIR"));
    for f in std::fs::read_dir(dir).unwrap() {
        let f = f.unwrap().path();
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(
            known.contains(&stem.as_str()),
            "{stem}: add it to the decode test"
        );
    }
}
