//! Measured loudness of track files (migration 0048). Static SQL, bound values only.

use engine_domain::loudness::RETRY_MS;
use engine_domain::{Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

/// Track files whose tags carry no track gain: the ones the night job still has to measure.
const WAITING: &str = "FROM file f JOIN item i ON i.id = f.item_id AND i.kind = 'track' \
     LEFT JOIN media_info m ON m.file_id = f.id \
     LEFT JOIN track_loudness l ON l.file_id = f.id \
     WHERE f.missing_since IS NULL AND f.unreadable_since IS NULL \
       AND (l.file_id IS NULL OR (l.lufs IS NULL AND l.measured_at < ?1)) \
       AND (m.probe_json IS NULL OR NOT json_valid(m.probe_json) \
            OR json_extract(m.probe_json, '$.gain.track_db') IS NULL)";

pub fn todo(c: &Connection, now: i64, limit: u32) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (fixed SQL text, bound values only)
            "SELECT f.id {WAITING} ORDER BY f.id LIMIT ?2"
        ))
        .db()?;
    let rows = st
        .query_map(params![now - RETRY_MS, limit], |r| get_id(r, 0))
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn save(tx: &mut Tx<'_>, file_id: Id, lufs: Option<f64>, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO track_loudness(file_id, lufs, measured_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(file_id) DO UPDATE SET lufs = excluded.lufs, measured_at = excluded.measured_at",
            params![idb(&file_id), lufs, now],
        )
        .db()?;
    Ok(())
}

pub fn counts(c: &Connection, now: i64) -> Result<(u32, u32)> {
    let measured: u32 = c
        .query_row(
            "SELECT COUNT(*) FROM track_loudness WHERE lufs IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .db()?;
    let waiting: u32 = c
        .query_row(
            // lint-security: allow SEC-55 (fixed SQL text, bound values only)
            &format!("SELECT COUNT(*) {WAITING}"),
            params![now - RETRY_MS],
            |r| r.get(0),
        )
        .db()?;
    Ok((measured, waiting))
}
