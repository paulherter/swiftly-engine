use engine_domain::{EngineError, Id, OptimizedState, OptimizedVersion, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "file_id, item_id, state, levels, bytes, src_size, src_mtime_ns, created_at, last_used_at, error"
    };
}

/// The recipe revision of the row: a side table, so the migration is `IF NOT EXISTS` and old rows have none = 0).
macro_rules! rev {
    () => {
        "COALESCE((SELECT rev FROM optimized_rev r WHERE r.file_id = optimized_version.file_id), 0)"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<OptimizedVersion> {
    let state: String = r.get(2)?;
    let levels: String = r.get(3)?;
    Ok(OptimizedVersion {
        file_id: get_id(r, 0)?,
        item_id: get_id(r, 1)?,
        state: OptimizedState::parse(&state).unwrap_or(OptimizedState::Failed),
        levels: levels.split(',').filter_map(|h| h.parse().ok()).collect(),
        bytes: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
        src_size: u64::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
        src_mtime_ns: r.get(6)?,
        created_at: r.get(7)?,
        last_used_at: r.get(8)?,
        error: r.get(9)?,
        ladder_rev: u32::try_from(r.get::<_, i64>(10)?).unwrap_or(0),
    })
}

pub fn get(c: &Connection, file: Id) -> Result<Option<OptimizedVersion>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            ", ",
            rev!(),
            " FROM optimized_version WHERE file_id = ?1"
        ),
        [idb(&file)],
        map,
    )
    .optional()
    .db()
}

pub fn list(c: &Connection) -> Result<Vec<OptimizedVersion>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            ", ",
            rev!(),
            " FROM optimized_version ORDER BY last_used_at, created_at, rowid"
        ))
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn put(tx: &mut Tx<'_>, v: &OptimizedVersion) -> Result<()> {
    let levels = v
        .levels
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let to_i = |n: u64| i64::try_from(n).map_err(|_| EngineError::invalid("bytes", "too large"));
    tx.conn()
        .execute(
            concat!(
                "INSERT INTO optimized_version(",
                cols!(),
                ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) \
                 ON CONFLICT(file_id) DO UPDATE SET item_id = excluded.item_id, state = excluded.state, \
                 levels = excluded.levels, bytes = excluded.bytes, src_size = excluded.src_size, \
                 src_mtime_ns = excluded.src_mtime_ns, created_at = excluded.created_at, \
                 last_used_at = excluded.last_used_at, error = excluded.error"
            ),
            params![
                idb(&v.file_id),
                idb(&v.item_id),
                v.state.as_str(),
                levels,
                to_i(v.bytes)?,
                to_i(v.src_size)?,
                v.src_mtime_ns,
                v.created_at,
                v.last_used_at,
                v.error
            ],
        )
        .db()?;
    tx.conn()
        .execute(
            "INSERT INTO optimized_rev(file_id, rev) VALUES (?1, ?2) \
             ON CONFLICT(file_id) DO UPDATE SET rev = excluded.rev",
            params![idb(&v.file_id), i64::from(v.ladder_rev)],
        )
        .db()?;
    Ok(())
}

pub fn delete(tx: &mut Tx<'_>, file: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM optimized_version WHERE file_id = ?1",
            [idb(&file)],
        )
        .db()?;
    tx.conn()
        .execute("DELETE FROM optimized_rev WHERE file_id = ?1", [idb(&file)])
        .db()?;
    Ok(())
}

pub fn touch(tx: &mut Tx<'_>, file: Id, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE optimized_version SET last_used_at = MAX(last_used_at, ?1) WHERE file_id = ?2",
            params![now, idb(&file)],
        )
        .db()?;
    Ok(())
}
