//! Secrets, SSRF refusals and admin-only rules.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::{EngineError, Id, NotifyRepo};
use engine_notify::TargetPatch;

use crate::common::*;

const SECRET: &str = "tok-9f8e7d6c5b4a-SECRET";

#[tokio::test]
async fn the_address_is_sealed_and_only_a_mask_comes_back() {
    let r = rig();
    let url = format!("http://127.0.0.1:9/api/webhooks/123456/{SECRET}");
    let v = r
        .notify
        .create(true, input("webhook", url.clone(), &["item_added"]))
        .unwrap();
    let all = [
        serde_json::to_string(&v).unwrap(),
        serde_json::to_string(&r.notify.list(true).unwrap()).unwrap(),
        serde_json::to_string(&r.notify.get(true, v.id).unwrap()).unwrap(),
    ];
    for text in &all {
        assert!(!text.contains(SECRET) && !text.contains("123456"), "{text}");
        assert!(
            text.contains("\"urlMasked\":\"http://127.0.0.1:9/…"),
            "{text}"
        );
    }
    // At rest: sealed, not readable text.
    let row = r.repo.get(v.id).unwrap().unwrap();
    assert!(!row.url_sealed.windows(6).any(|w| w == b"SECRET"));
    assert!(!row.url_hint.contains(SECRET));
    // The hint shows at most the last four characters of the path.
    assert!(row.url_hint.ends_with("CRET"), "{}", row.url_hint);
    // An update with a new address changes the mask and keeps the rest.
    let v2 = r
        .notify
        .update(
            true,
            v.id,
            TargetPatch {
                url: Some("http://127.0.0.1:9/api/webhooks/1/other-token-zzzz".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(v2.url_masked.ends_with("zzzz"));
    assert_eq!(v2.events, ["item_added"]);
}

#[tokio::test]
async fn unsafe_addresses_are_refused_but_the_home_network_is_fine() {
    let r = rig();
    let bad = [
        ("webhook", "http://169.254.169.254/latest/meta-data/"),
        ("webhook", "http://[fe80::1]/x"),
        ("webhook", "http://[::ffff:169.254.169.254]/x"),
        ("webhook", "http://0.0.0.0/x"),
        ("webhook", "http://[fd00:ec2::254]/x"),
        ("webhook", "file:///etc/passwd"),
        ("webhook", "ftp://example.org/x"),
        ("webhook", "http://user:pw@example.org/x"),
        ("webhook", "not a url"),
        // Kinds that were removed.
        ("discord", "https://discord.com/api/webhooks/1/abc"),
        ("ntfy", "https://ntfy.sh/topic"),
        ("slack", "https://hooks.slack.com/services/a/b"),
        ("email", "someone@example.org"),
    ];
    for (kind, url) in bad {
        let e = r
            .notify
            .create(true, input(kind, url.into(), &["item_added"]))
            .expect_err(url);
        assert!(matches!(e, EngineError::Invalid { .. }), "{url}: {e:?}");
    }
    for (kind, url) in [
        ("webhook", "http://10.0.0.5/hook"),
        ("webhook", "http://127.0.0.1:1/hook"),
    ] {
        r.notify
            .create(true, input(kind, url.into(), &["item_added"]))
            .unwrap_or_else(|e| panic!("{url}: {e:?}"));
    }
    // A poster base is checked the same way.
    let mut i = input("webhook", "http://127.0.0.1:1/h".into(), &["item_added"]);
    i.poster_base = Some("http://169.254.169.254".into());
    assert!(r.notify.create(true, i).is_err());
}

#[tokio::test]
async fn input_is_validated_and_only_administrators_manage_targets() {
    let r = rig();
    let ok = || input("webhook", "http://127.0.0.1:1/h".into(), &["item_added"]);
    assert!(matches!(
        r.notify.create(false, ok()),
        Err(EngineError::Forbidden)
    ));
    assert!(matches!(r.notify.list(false), Err(EngineError::Forbidden)));
    let mut i = ok();
    i.events = vec![];
    assert!(r.notify.create(true, i).is_err());
    let mut i = ok();
    i.events = vec!["nonsense".into()];
    assert!(r.notify.create(true, i).is_err());
    let mut i = ok();
    i.kind = "sms".into();
    assert!(r.notify.create(true, i).is_err());
    let mut i = ok();
    i.name = "  ".into();
    assert!(r.notify.create(true, i).is_err());
    let mut i = ok();
    i.language = Some("fr".into());
    assert!(r.notify.create(true, i).is_err());
    let v = r.notify.create(true, ok()).unwrap();
    assert!(matches!(
        r.notify.delete(false, v.id),
        Err(EngineError::Forbidden)
    ));
    r.notify.delete(true, v.id).unwrap();
    assert!(matches!(
        r.notify.delete(true, v.id),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        r.notify.get(true, Id::from_bytes([3; 16])),
        Err(EngineError::NotFound)
    ));
}
