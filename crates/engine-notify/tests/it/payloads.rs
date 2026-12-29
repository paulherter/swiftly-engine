//! What a target receives.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::Id;
use engine_notify::{AddedWhat, Msg, Notice, ServerFacts, render_webhook, rfc3339};

use crate::common::*;

fn server() -> ServerFacts {
    ServerFacts {
        name: "Swiftly".into(),
        version: "1.2.3".into(),
    }
}

fn added() -> Notice {
    Notice::new(
        1_764_000_000_000,
        Msg::Added {
            name: "Andor".into(),
            what: AddedWhat::Episodes,
            count: 3,
            item: Some(Id::from_bytes([5; 16])),
            year: None,
        },
    )
}

#[test]
fn time_is_rfc3339() {
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(1_764_000_000_000), "2025-11-24T16:00:00Z");
    assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00Z");
}

#[test]
fn the_webhook_json_has_the_jellyfin_plugin_field_names() {
    let v = render_webhook(&added(), "en", &server(), None);
    for k in [
        "NotificationType",
        "ServerName",
        "ServerVersion",
        "UtcTimestamp",
        "Name",
        "Overview",
        "ItemId",
        "ItemType",
        "SeriesName",
        "Count",
    ] {
        assert!(!v[k].is_null(), "{k} missing in {v}");
    }
    assert_eq!(v["NotificationType"], "ItemAdded");
    assert_eq!(v["SeriesName"], "Andor");
    assert_eq!(v["Count"], 3);
}

#[tokio::test]
async fn over_the_wire_the_webhook_sends_json() {
    let srv = Server::start().await;
    let r = rig();
    let w = r
        .notify
        .create(true, input("webhook", srv.url("/hook"), &["server_health"]))
        .unwrap();
    r.notify.test(true, w.id).await.unwrap();
    let got = srv.seen();
    let q = got.iter().find(|q| q.path == "/hook").unwrap();
    assert_eq!(q.header("content-type"), Some("application/json"));
    assert_eq!(q.json()["NotificationType"], "Test");
}
