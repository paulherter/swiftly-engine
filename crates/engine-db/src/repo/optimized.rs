use engine_domain::{EngineError, Id, OptimizedState, OptimizedVersion, Result, SameCut};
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

/// Two files in the order they are stored in.
fn pair(a: Id, b: Id) -> (Id, Id) {
    if a <= b { (a, b) } else { (b, a) }
}

pub fn same_cut(c: &Connection, a: Id, b: Id) -> Result<Option<SameCut>> {
    let (a, b) = pair(a, b);
    c.query_row(
        "SELECT stamp, same, shift_ms, checked_at FROM same_cut WHERE file_a = ?1 AND file_b = ?2",
        [idb(&a), idb(&b)],
        |r| {
            Ok(SameCut {
                stamp: r.get(0)?,
                same: r.get(1)?,
                shift_ms: r.get(2)?,
                checked_at: r.get(3)?,
            })
        },
    )
    .optional()
    .db()
}

pub fn set_same_cut(tx: &mut Tx<'_>, a: Id, b: Id, cut: &SameCut) -> Result<()> {
    let (a, b) = pair(a, b);
    tx.conn()
        .execute(
            "INSERT INTO same_cut(file_a, file_b, stamp, same, shift_ms, checked_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(file_a, file_b) DO UPDATE SET \
             stamp = excluded.stamp, same = excluded.same, shift_ms = excluded.shift_ms, \
             checked_at = excluded.checked_at",
            params![
                idb(&a),
                idb(&b),
                cut.stamp,
                cut.same,
                cut.shift_ms,
                cut.checked_at
            ],
        )
        .db()?;
    Ok(())
}

pub fn line_speed(c: &Connection, user: Id, network: &str) -> Result<Option<(i64, u32)>> {
    c.query_row(
        "SELECT measured_at, kbps FROM line_speed WHERE user_id = ?1 AND network = ?2",
        params![idb(&user), network],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .db()
}

pub fn set_line_speed(tx: &mut Tx<'_>, user: Id, network: &str, kbps: u32, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO line_speed(user_id, network, kbps, measured_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(user_id, network) DO UPDATE SET \
             kbps = excluded.kbps, measured_at = excluded.measured_at",
            params![idb(&user), network, kbps, now],
        )
        .db()?;
    tx.conn()
        .execute(
            "DELETE FROM line_speed WHERE user_id = ?1 AND network NOT IN (SELECT network \
             FROM line_speed WHERE user_id = ?1 ORDER BY measured_at DESC LIMIT 20)",
            [idb(&user)],
        )
        .db()?;
    Ok(())
}
