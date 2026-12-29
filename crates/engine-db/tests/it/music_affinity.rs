//! Similar music tables (migration 0049) on a synthetic library and play log.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::{DbOptions, Store};
use engine_domain::Id;
use engine_domain::music_affinity::MusicAffinityRepo;
use rusqlite::{Connection, params};

const NOW: i64 = 1_800_000_000_000;
const MIN: i64 = 60_000;
const DAY: i64 = 86_400_000;

struct Lib {
    c: Connection,
    n: u8,
}

impl Lib {
    fn id(&mut self) -> Id {
        self.n += 1;
        Id::from_bytes([self.n; 16])
    }
    fn item(&mut self, kind: &str, parent: Option<Id>, runtime: Option<i64>) -> Id {
        let id = self.id();
        self.c
            .execute(
                "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, \
                 sort_title, confidence, added_at, modified_at, runtime_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, ?5, 'strict', 1, 1, ?6)",
                params![
                    id.as_bytes().as_slice(),
                    [0u8; 16].as_slice(),
                    kind,
                    parent.map(|p| p.as_bytes().to_vec()),
                    format!("k{}", self.n),
                    runtime
                ],
            )
            .unwrap();
        id
    }
    /// An artist with one album with one track.
    fn artist(&mut self, genre: &str) -> (Id, Id) {
        let ar = self.item("artist", None, None);
        let al = self.item("album", Some(ar), None);
        let t = self.item("track", Some(al), Some(200_000));
        self.genre(ar, genre);
        (ar, t)
    }
    fn genre(&self, item: Id, g: &str) {
        self.c
            .execute(
                "INSERT INTO item_value(item_id, kind, value) VALUES (?1, 'genre', ?2)",
                params![item.as_bytes().as_slice(), g],
            )
            .unwrap();
    }
    fn event(&mut self, user: Id, item: Id, kind: &str, pos: i64, at: i64) {
        let id = self.id();
        self.c
            .execute(
                "INSERT INTO play_event(id, user_id, item_id, kind, position_ms, method, client, \
                 device_name, at) VALUES (?1,?2,?3,?4,?5,'direct','t','t',?6)",
                params![
                    id.as_bytes().as_slice(),
                    user.as_bytes().as_slice(),
                    item.as_bytes().as_slice(),
                    kind,
                    pos,
                    at
                ],
            )
            .unwrap();
    }
}

fn open() -> (tempfile::TempDir, Store, Lib) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("e.db");
    let st = Store::open(&path, DbOptions::default()).unwrap();
    let c = Connection::open(&path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    (tmp, st, Lib { c, n: 0 })
}

#[test]
fn neighbours_from_genres_and_plays_and_the_signals() {
    let (_tmp, st, mut l) = open();
    let user = l.id();
    let (a1, t1) = l.artist("Rock");
    let (a2, t2) = l.artist("rock");
    let (a3, t3) = l.artist("Jazz");
    let (a4, t4) = l.artist("Pop");
    // t1 and t2 played together on three days; t3 an hour later each day; t4 once with t1.
    for d in 1..=3 {
        let base = NOW - d * DAY;
        l.event(user, t1, "start", 0, base);
        l.event(user, t2, "start", 0, base + 5 * MIN);
        l.event(user, t3, "start", 0, base + 90 * MIN);
    }
    l.event(user, t4, "start", 0, NOW - 10 * DAY);
    l.event(user, t1, "start", 0, NOW - 10 * DAY + 2 * MIN);
    // Skips: t3 stopped at 1 s (early), t4 at 90 % (not), an old early stop of t2 (too old).
    l.event(user, t3, "stop", 1000, NOW - DAY);
    l.event(user, t4, "stop", 180_000, NOW - DAY);
    l.event(user, t2, "stop", 100, NOW - 100 * DAY);

    let counts = st.rebuild(NOW).unwrap();
    assert!(counts.artist_pairs > 0);

    // Co-listen: t1 with t2 (3 times, log-scaled), t3 is 85 min away, t4 only once.
    let co = st.colisten(t1).unwrap();
    assert_eq!(co.len(), 1, "{co:?}");
    assert_eq!(co[0].0, t2);
    assert!(co[0].1 > 0.3 && co[0].1 < 1.0, "{co:?}");
    assert_eq!(st.colisten(t2).unwrap()[0].0, t1, "both directions");

    // Related: rock <-> rock by genre and plays; jazz and pop only by nothing.
    let rel = st.related_artists(a1).unwrap();
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0].0, a2);
    assert!(rel[0].1 > 0.5 && rel[0].1 <= 1.0, "{rel:?}");
    assert!(st.related_artists(a3).unwrap().is_empty());
    assert!(st.related_artists(a4).unwrap().is_empty());

    // Rebuilding twice gives the same rows.
    assert_eq!(st.rebuild(NOW).unwrap(), counts);

    // Recent: newest first, distinct.
    let recent = st.recent_tracks(user, 200).unwrap();
    assert_eq!(recent[0], t3, "{recent:?}");
    assert_eq!(recent.iter().filter(|x| **x == t1).count(), 1);
    assert_eq!(st.recent_tracks(user, 2).unwrap().len(), 2);
    // Early skips: t3 only.
    assert_eq!(st.early_skips(user, NOW).unwrap(), vec![t3]);
    assert!(st.early_skips(a1, NOW).unwrap().is_empty());
}

#[test]
fn few_coplays_and_other_users_do_not_pair_and_top_20_is_kept() {
    let (_tmp, st, mut l) = open();
    let (u1, u2) = (l.id(), l.id());
    let (_, t1) = l.artist("x");
    let (_, t2) = l.artist("y");
    // Two co-plays by one person and one by another: pooled 3 pairs -> counts.
    l.event(u1, t1, "start", 0, NOW - 5 * DAY);
    l.event(u1, t2, "start", 0, NOW - 5 * DAY + MIN);
    l.event(u1, t1, "start", 0, NOW - 4 * DAY);
    l.event(u1, t2, "start", 0, NOW - 4 * DAY + MIN);
    l.event(u2, t1, "start", 0, NOW - 3 * DAY);
    l.event(u2, t2, "start", 0, NOW - 3 * DAY + MIN);
    // Different people at the same time never pair.
    let (_, t3) = l.artist("z");
    for d in 1..=4 {
        l.event(u1, t1, "start", 0, NOW - 50 * DAY - d * DAY);
        l.event(u2, t3, "start", 0, NOW - 50 * DAY - d * DAY + MIN);
    }
    st.rebuild(NOW).unwrap();
    assert_eq!(st.colisten(t1).unwrap().len(), 1);
    assert!(st.colisten(t3).unwrap().is_empty());

    // 30 artists of one genre: each keeps its 20 best.
    let (_tmp2, st2, mut l2) = open();
    let ars: Vec<Id> = (0..30).map(|_| l2.artist("same").0).collect();
    st2.rebuild(NOW).unwrap();
    assert_eq!(st2.related_artists(ars[0]).unwrap().len(), 20);
}

#[test]
fn pool_stamp_moves_with_tracks() {
    let (_tmp, st, mut l) = open();
    let user = l.id();
    let s0 = st.pool_stamp(user).unwrap();
    l.artist("x");
    let s1 = st.pool_stamp(user).unwrap();
    assert_ne!(s0, s1);
    assert_eq!(s1.1, 1);
}
