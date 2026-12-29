//! OPS-2: the `activity` table over the real database: order, paging, filters, retention.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::Store;
use engine_domain::{ACTIVITY_KEEP_MS, ActivityEntry, ActivityQuery, ActivityRepo, Id};

fn line(at: i64, name: &str, user: Option<Id>) -> ActivityEntry {
    ActivityEntry {
        id: 0,
        at,
        kind: "Test".into(),
        name: name.into(),
        overview: Some("o".into()),
        severity: "info".into(),
        user_id: user,
        item_id: None,
    }
}

#[test]
fn lines_come_back_newest_first_with_filters_and_paging() {
    let s = Store::new();
    let u = Id::from_bytes([7; 16]);
    for (i, user) in [Some(u), None, Some(u), None].into_iter().enumerate() {
        s.add_activity(line(1000 + i as i64, &format!("l{i}"), user))
            .unwrap();
    }
    let all = |q: ActivityQuery| s.activity(&q).unwrap();
    let (rows, total) = all(ActivityQuery {
        limit: 10,
        ..Default::default()
    });
    assert_eq!(total, 4);
    let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["l3", "l2", "l1", "l0"]);
    assert_eq!(rows[1].user_id, Some(u));
    assert_eq!(rows[0].user_id, None);
    assert!(rows[0].id > rows[1].id);
    let (page, total) = all(ActivityQuery {
        start: 1,
        limit: 2,
        ..Default::default()
    });
    assert_eq!((page.len(), total), (2, 4));
    assert_eq!(page[0].name, "l2");
    let (rows, total) = all(ActivityQuery {
        limit: 10,
        has_user: Some(false),
        ..Default::default()
    });
    assert_eq!((rows.len(), total), (2, 2));
    let (rows, _) = all(ActivityQuery {
        limit: 10,
        min_at: Some(1002),
        ..Default::default()
    });
    assert_eq!(rows.len(), 2);
}

#[test]
fn prune_removes_only_lines_older_than_the_cutoff() {
    let s = Store::new();
    let now = 5 * ACTIVITY_KEEP_MS;
    s.add_activity(line(now - ACTIVITY_KEEP_MS - 1, "old", None))
        .unwrap();
    s.add_activity(line(now - ACTIVITY_KEEP_MS, "edge", None))
        .unwrap();
    s.add_activity(line(now, "new", None)).unwrap();
    assert_eq!(s.prune_activity_before(now - ACTIVITY_KEEP_MS).unwrap(), 1);
    let (rows, total) = s
        .activity(&ActivityQuery {
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(total, 2);
    assert_eq!(rows[1].name, "edge");
}
