//! OPS-1 / G15: a full disk. SQLite's `max_page_count` makes the file refuse to grow exactly like
//! a full volume (`SQLITE_FULL`): the write path must answer `DiskFull`, the file must stay
//! sound, what was committed before must be readable, and writing works again once there is room.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::{DbOptions, Store};
use engine_domain::EngineError;

const INSERT: &str = "INSERT INTO setting(key, value, updated_at) VALUES (?1, ?2, 1)";

fn put(store: &Store, key: String, kib: usize) -> Result<(), EngineError> {
    store.db().write_blocking(move |tx| {
        let value = "x".repeat(kib * 1024);
        tx.conn()
            .execute(INSERT, rusqlite::params![key, value])
            .map(|_| ())
            .map_err(engine_db::sql::map_sql)
    })
}

#[test]
fn a_full_disk_gives_a_clear_error_and_leaves_the_database_sound() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("engine.db"), DbOptions::default()).unwrap();
    put(&store, "before".into(), 1).unwrap();

    // Room for a few more pages only.
    let pages: i64 = store
        .db()
        .write_blocking(|tx| {
            let n: i64 = tx
                .conn()
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .map_err(engine_db::sql::map_sql)?;
            tx.conn()
                .execute_batch(&format!("PRAGMA max_page_count = {}", n + 16))
                .map_err(engine_db::sql::map_sql)?;
            Ok(n)
        })
        .unwrap();
    assert!(pages > 0);

    let mut written = 0;
    let mut err = None;
    for i in 0..200 {
        match put(&store, format!("k{i}"), 32) {
            Ok(()) => written += 1,
            Err(e) => {
                err = Some(e);
                break;
            }
        }
    }
    assert_eq!(err, Some(EngineError::DiskFull), "after {written} writes");
    assert!(written > 0, "the limit was reached at once");

    // Still sound, committed rows intact, reads work, a second refusal is the same clear error.
    assert!(store.db().integrity_check().unwrap());
    assert!(store.db().quick_check().unwrap());
    assert_eq!(put(&store, "again".into(), 32), Err(EngineError::DiskFull));
    let rows: i64 = store
        .db()
        .read_blocking(|c| {
            c.query_row(
                "SELECT count(*) FROM setting WHERE key = 'before' OR key LIKE 'k%'",
                [],
                |r| r.get(0),
            )
            .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    assert_eq!(rows, 1 + written);

    // Room again: the same store writes without a restart.
    store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute_batch("PRAGMA max_page_count = 1000000")
                .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    put(&store, "after".into(), 32).unwrap();
    assert!(store.db().integrity_check().unwrap());
    store.db().close();
}
