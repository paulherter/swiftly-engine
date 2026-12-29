// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! LIVE-3: the Live TV wire types decode the documented examples (docs/API-LIVETV.md), give the
//! same JSON back, and ignore enum values they do not know yet.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use swiftly_proto::livetv as w;

fn round<T: Serialize + DeserializeOwned>(v: Value) -> T {
    let t: T = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&t).unwrap(), v, "lost fields");
    t
}

const A: &str = "0123456789abcdef0123456789abcdef";
const B: &str = "fedcba9876543210fedcba9876543210";

fn program() -> Value {
    json!({
        "id": A, "channelId": B, "title": "Tagesschau", "subtitle": "20 Uhr",
        "startMs": 1_700_000_000_000_i64, "endMs": 1_700_001_800_000_i64,
        "categories": ["News"], "kind": "news", "season": 1, "episode": 2,
        "isNew": true, "isRepeat": true
    })
}

fn channel() -> Value {
    json!({
        "id": B, "number": "1", "name": "Das Erste",
        "logoUrl": format!("/swiftly/v1/images/{B}/primary?tag=0011223344556677"),
        "logoTag": "0011223344556677", "groups": ["Vollprogramm", "News"], "favorite": true,
        "now": program(), "next": program(), "health": "geo",
        "alternates": [{"id": A, "name": "Das Erste HD", "health": "dead"}]
    })
}

#[test]
fn documented_examples_round_trip() {
    let p: w::LiveProgram = round(program());
    assert_eq!(p.kind, w::ProgramKind::News);
    let c: w::LiveChannel = round(channel());
    assert_eq!(c.health, Some(w::StreamHealth::Geo));
    assert_eq!(c.alternates.len(), 1);
    let _: w::LiveChannelPage =
        round(json!({"items": [channel()], "nextCursor": "o100", "total": 230}));
    let _: w::LiveInfo = round(json!({
        "enabled": true, "channels": 19, "groups": 4, "favorites": 2,
        "guideFromMs": 1_700_000_000_000_i64, "guideToMs": 1_700_900_000_000_i64
    }));
    let _: w::LiveGroupList =
        round(json!({"groups": [{"name": "News", "channels": 5}], "favorites": 2, "total": 19}));
    let _: w::LiveGuidePage = round(json!({
        "fromMs": 1, "toMs": 2, "rows": [{"channel": channel(), "programs": [program()]}],
        "total": 1
    }));
    let _: w::LiveProgramDetail =
        round(json!({"program": program(), "channel": channel(), "onAir": false}));
    let _: w::LivePlanRequest = round(json!({"channelId": B, "sourceId": A}));
    let plan: w::LivePlan = round(json!({
        "streamId": A, "method": "direct_stream",
        "url": format!("/swiftly/v1/livetv/streams/{A}/stream.ts?sig=00"),
        "expiresAt": 1_700_043_200_000_i64, "container": "mpegts", "isLive": true,
        "sourceId": B, "channel": channel()
    }));
    assert!(plan.is_live);
}

#[test]
fn small_answers_omit_what_is_absent_and_unknown_words_decode() {
    let c: w::LiveChannel = serde_json::from_value(json!({
        "id": B, "name": "X", "favorite": false, "health": "on_fire"
    }))
    .unwrap();
    assert_eq!(c.health, Some(w::StreamHealth::Unknown));
    assert!(c.groups.is_empty() && c.alternates.is_empty() && c.now.is_none());
    let out = serde_json::to_value(&c).unwrap();
    for k in ["number", "logoUrl", "logoTag", "now", "next", "alternates"] {
        assert!(out.get(k).is_none(), "{k} should be omitted");
    }
    let p: w::LiveProgram = serde_json::from_value(json!({
        "id": A, "channelId": B, "title": "T", "startMs": 1, "endMs": 2, "kind": "opera"
    }))
    .unwrap();
    assert_eq!(p.kind, w::ProgramKind::Unknown);
    let out = serde_json::to_value(&p).unwrap();
    assert!(out.get("isNew").is_none() && out.get("categories").is_none());
}
