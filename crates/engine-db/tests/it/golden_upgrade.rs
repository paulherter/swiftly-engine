//! OPS-1 / G15: a database file made by the OLDEST migration set (0001 only, fixture
//! `fixtures/golden-v1.db`) opens, runs every later migration and keeps its data.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use engine_db::{DbOptions, Store, backup_file, check_file};
use rusqlite::Connection;

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/golden-v1.db");

fn count(c: &Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn snapshot(path: &Path) -> (i64, i64, i64, i64, i64) {
    let c = Connection::open(path).unwrap();
    (
        count(&c, "SELECT count(*) FROM user"),
        count(&c, "SELECT count(*) FROM item"),
        count(&c, "SELECT count(*) FROM user_item_data WHERE played = 1"),
        count(
            &c,
            "SELECT count(*) FROM user_item_data WHERE is_favorite = 1",
        ),
        count(
            &c,
            "SELECT position_ms FROM user_item_data WHERE content_key = 'ck4'",
        ),
    )
}

#[test]
fn the_oldest_database_upgrades_with_equal_watched_and_favourite_counts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("engine.db");
    std::fs::copy(GOLDEN, &db).unwrap();
    let before = snapshot(&db);
    assert_eq!(before, (2, 5, 3, 2, 90_000));
    let v: i64 = Connection::open(&db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 1, "the fixture must stay a version-1 file");

    let backups = dir.path().join("backups");
    let store = Store::open(
        &db,
        DbOptions {
            backup_dir: Some(backups.clone()),
            ..DbOptions::default()
        },
    )
    .unwrap();
    assert!(store.db().integrity_check().unwrap());
    store.db().close();

    assert_eq!(snapshot(&db), before, "data changed by the upgrade");
    let c = Connection::open(&db).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert!(v > 1, "migrations did not run (user_version {v})");
    // A later migration's table exists and is usable.
    assert_eq!(count(&c, "SELECT count(*) FROM playlist"), 0);
    // The pre-migration copy is the old file, intact (AC-D5).
    let pre: Vec<_> = std::fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-"))
        .collect();
    assert_eq!(pre.len(), 1);
    assert_eq!(snapshot(&pre[0].path()), before);
}

#[test]
fn backup_file_copies_a_database_online_and_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("engine.db");
    std::fs::copy(GOLDEN, &db).unwrap();
    let out = dir.path().join("copy.db");
    backup_file(&db, &out).unwrap();
    assert!(check_file(&out, true).unwrap());
    assert_eq!(snapshot(&out), (2, 5, 3, 2, 90_000));
    let again = backup_file(&db, &out).unwrap_err().to_string();
    assert!(again.contains("exists"), "{again}");
    // A source that is not a database leaves no half-written target behind.
    let junk = dir.path().join("junk.db");
    std::fs::write(&junk, b"not a database at all, just text").unwrap();
    let out2 = dir.path().join("junk-copy.db");
    assert!(backup_file(&junk, &out2).is_err());
    assert!(!out2.exists());
}

fn table_exists(path: &Path, name: &str) -> bool {
    count(
        &Connection::open(path).unwrap(),
        &format!("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '{name}'"),
    ) == 1
}

fn user_version(path: &Path) -> i64 {
    Connection::open(path)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

/// A migration that fails half way (here: the index name of migration 0002 is taken) leaves
/// nothing of itself behind, neither its statements before the failing one nor a bumped
/// `user_version`; the start reports which migration failed. Once the obstacle is gone, the
/// next start completes the upgrade with the data intact.
#[test]
fn an_interrupted_migration_leaves_no_half_state_and_the_next_start_completes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("engine.db");
    std::fs::copy(GOLDEN, &db).unwrap();
    let before = snapshot(&db);
    {
        let c = Connection::open(&db).unwrap();
        // Migration 0002 adds device.pin_login, creates play_event and then this index.
        c.execute_batch("CREATE INDEX play_event_at ON device(user_id)")
            .unwrap();
    }
    let err = Store::open(&db, DbOptions::default())
        .err()
        .expect("the blocked migration must fail")
        .to_string();
    assert!(err.contains("migration 2 failed"), "{err}");
    assert_eq!(user_version(&db), 1, "a failed migration bumps nothing");
    {
        assert!(
            !table_exists(&db, "play_event"),
            "the statements before the failing one were rolled back"
        );
        let c = Connection::open(&db).unwrap();
        let cols: Vec<String> = c
            .prepare("SELECT name FROM pragma_table_info('device')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert!(!cols.iter().any(|c| c == "pin_login"), "{cols:?}");
    }
    assert_eq!(snapshot(&db), before);

    // The obstacle goes, the next start finishes every migration.
    Connection::open(&db)
        .unwrap()
        .execute_batch("DROP INDEX play_event_at")
        .unwrap();
    let store = Store::open(&db, DbOptions::default()).unwrap();
    assert!(store.db().integrity_check().unwrap());
    store.db().close();
    assert_eq!(snapshot(&db), before);
    let fresh = tempfile::tempdir().unwrap();
    let fresh_db = fresh.path().join("engine.db");
    Store::open(&fresh_db, DbOptions::default())
        .unwrap()
        .db()
        .close();
    assert_eq!(
        user_version(&db),
        user_version(&fresh_db),
        "the upgraded file is at the version a new file gets"
    );
    assert!(table_exists(&db, "play_event"));
}

/// A later migration fails: the ones before it are undone too, so the server before still opens the
/// file, and the copy kept for the way back stays the old state however often the start is tried.
#[test]
fn a_failed_upgrade_stays_at_the_old_version_and_so_does_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("engine.db");
    std::fs::copy(GOLDEN, &db).unwrap();
    let before = snapshot(&db);
    // Migration 0004 creates a table of this name.
    Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE media_segment(x)")
        .unwrap();
    let copy = dir
        .path()
        .join(format!("backups/pre-{}.db", engine_db::schema_version()));
    for _ in 0..2 {
        let err = Store::open(&db, DbOptions::default())
            .err()
            .expect("the blocked migration must fail")
            .to_string();
        assert!(err.contains("migration 4 failed"), "{err}");
        assert_eq!(user_version(&db), 1);
        assert_eq!(user_version(&copy), 1);
        assert_eq!(snapshot(&db), before);
    }
}

/// Opening a database that is already at the current version changes nothing: no migration
/// runs, no `pre-<version>.db` copy is written, schema and `user_version` stay as they were.
#[test]
fn an_up_to_date_database_is_opened_without_migrating_or_backing_up() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("engine.db");
    let backups = dir.path().join("backups");
    let opts = || DbOptions {
        backup_dir: Some(backups.clone()),
        ..DbOptions::default()
    };
    Store::open(&db, opts()).unwrap().db().close();
    let schema = |path: &Path| -> Vec<String> {
        Connection::open(path)
            .unwrap()
            .prepare("SELECT type || ':' || name || ':' || coalesce(sql, '') FROM sqlite_master ORDER BY 1")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let (v1, s1) = (user_version(&db), schema(&db));
    assert!(v1 > 1);
    for _ in 0..2 {
        Store::open(&db, opts()).unwrap().db().close();
        assert_eq!(user_version(&db), v1);
        assert_eq!(schema(&db), s1);
    }
    let pre = std::fs::read_dir(&backups)
        .map(|d| d.flatten().count())
        .unwrap_or(0);
    assert_eq!(pre, 0, "a no-op start writes no pre-migration copy");
}
