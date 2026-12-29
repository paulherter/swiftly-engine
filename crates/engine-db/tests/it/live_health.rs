//! LIVE-3: what is known about a channel's stream (migration 0022).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::Id;
use engine_livetv::{ChannelRow, LiveTvStore, Tuner};

fn tuner() -> Tuner {
    Tuner {
        id: Id::from_bytes([1; 16]),
        name: "T".into(),
        source: "http://x/a.m3u".into(),
        allow_private: false,
        allow_overlay: false,
        refresh_minutes: 60,
        last_ok: None,
        last_error: None,
        channel_count: 0,
        preset: None,
    }
}

fn row(key: &str) -> ChannelRow {
    ChannelRow {
        key: key.into(),
        number: None,
        name: key.into(),
        logo: None,
        group: None,
        url: format!("http://x/{key}.ts"),
        xmltv_id: None,
        hash: key.into(),
    }
}

fn two_channels(s: &Store) -> (Id, Id) {
    s.add_tuner(tuner()).unwrap();
    s.apply_channels(tuner().id, vec![row("a"), row("b")], vec![])
        .unwrap();
    let all = s.channels().unwrap();
    (all[0].id, all[1].id)
}

#[test]
fn health_is_set_updated_cleared_and_checked() {
    let s = Store::new();
    let (a, b) = two_channels(&s);
    assert!(s.channel_health().unwrap().is_empty());
    s.set_channel_health(a, Some("dead"), 10).unwrap();
    s.set_channel_health(b, Some("geo"), 11).unwrap();
    let h = s.channel_health().unwrap();
    assert_eq!(h[&a], ("dead".to_owned(), 10));
    assert_eq!(h[&b], ("geo".to_owned(), 11));
    s.set_channel_health(a, Some("geo"), 20).unwrap();
    assert_eq!(s.channel_health().unwrap()[&a], ("geo".to_owned(), 20));
    s.set_channel_health(a, None, 30).unwrap();
    assert!(!s.channel_health().unwrap().contains_key(&a));
    // Only the two words are stored.
    assert!(s.set_channel_health(a, Some("fine"), 1).is_err());
}

#[test]
fn health_of_an_unknown_channel_is_ignored() {
    let s = Store::new();
    two_channels(&s);
    s.set_channel_health(Id::from_bytes([9; 16]), Some("dead"), 1)
        .unwrap();
    assert!(s.channel_health().unwrap().is_empty());
}

#[test]
fn health_goes_with_its_channel_and_survives_a_refresh_of_the_same_channel() {
    let s = Store::new();
    let (a, _) = two_channels(&s);
    s.set_channel_health(a, Some("dead"), 10).unwrap();
    // A refresh that keeps the channel (changed row) keeps its id, so its health stays.
    let mut changed = row("a");
    changed.name = "A new".into();
    changed.hash = "h2".into();
    s.apply_channels(tuner().id, vec![changed], vec![]).unwrap();
    assert_eq!(s.channel_health().unwrap()[&a].0, "dead");
    // A channel that leaves the playlist takes its health along.
    s.apply_channels(tuner().id, vec![], vec!["a".into()])
        .unwrap();
    assert!(s.channel_health().unwrap().is_empty());
}

/// A provider that changes every address each day must not fill the database.
#[test]
fn only_so_many_missing_channels_are_kept() {
    let s = Store::new();
    s.add_tuner(tuner()).unwrap();
    let keys: Vec<String> = (0..10_005).map(|n| format!("k{n}")).collect();
    let rows = keys.iter().map(|k| row(k)).collect();
    s.apply_channels(tuner().id, rows, vec![]).unwrap();
    s.apply_channels(tuner().id, vec![row("new")], keys)
        .unwrap();
    s.sweep_channels(tuner().id, 1).unwrap();
    let rows: i64 = s
        .db()
        .read_blocking(|c| {
            Ok(
                c.query_row("SELECT COUNT(*) FROM live_channel", [], |r| r.get(0))
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(rows, 10_001);
    assert_eq!(s.channels().unwrap().len(), 1);
}
