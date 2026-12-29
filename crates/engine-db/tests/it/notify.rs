//! HOOK-1: the notification target table (migration 0021).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::{DbOptions, Store};
use engine_domain::{EngineError, Id, NotifyEvent, NotifyKind, NotifyRepo, NotifyTarget};

fn target(n: u8) -> NotifyTarget {
    NotifyTarget {
        id: Id::from_bytes([n; 16]),
        name: format!("t{n}"),
        kind: NotifyKind::Webhook,
        user_id: None,
        url_sealed: vec![1, 2, 3, n],
        url_hint: "https://hooks.example.com/…ab12".into(),
        events: vec![NotifyEvent::ItemAdded, NotifyEvent::RequestAvailable],
        enabled: true,
        language: "de".into(),
        poster_base: Some("https://tv.example.org".into()),
        last_at: None,
        last_ok: None,
        last_message: None,
        created_at: i64::from(n),
    }
}

#[test]
fn rows_round_trip_and_the_delivery_result_survives_an_update() {
    let s = Store::new();
    s.insert(&target(1)).unwrap();
    s.insert(&target(2)).unwrap();
    assert_eq!(s.list().unwrap().len(), 2);
    assert_eq!(s.get(Id::from_bytes([1; 16])).unwrap().unwrap(), target(1));
    s.record_result(Id::from_bytes([1; 16]), 55, false, "answered 500")
        .unwrap();
    let mut t = target(1);
    t.name = "renamed".into();
    t.enabled = false;
    s.update(&t).unwrap();
    let back = s.get(t.id).unwrap().unwrap();
    assert_eq!(back.name, "renamed");
    assert!(!back.enabled);
    assert_eq!(back.last_ok, Some(false));
    assert_eq!(back.last_message.as_deref(), Some("answered 500"));
    s.delete(t.id).unwrap();
    assert!(matches!(s.delete(t.id), Err(EngineError::NotFound)));
    assert!(matches!(s.update(&t), Err(EngineError::NotFound)));
}

#[test]
fn rows_of_a_removed_kind_are_skipped_but_never_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    s.insert(&target(1)).unwrap();
    s.insert(&target(2)).unwrap();
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute(
            "UPDATE notify_target SET kind = 'discord' WHERE name = 't1'",
            [],
        )
        .unwrap();
    }
    let all = s.list().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].id, Id::from_bytes([2; 16]));
    assert!(s.get(Id::from_bytes([1; 16])).unwrap().is_none());
    let c = rusqlite::Connection::open(&path).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM notify_target", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 2, "the old row stays in the database");
}
