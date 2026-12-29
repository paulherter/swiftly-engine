use engine_domain::{PlayEvent, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

pub fn insert(tx: &mut Tx<'_>, e: &PlayEvent) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO play_event(id, user_id, item_id, kind, position_ms, method, client, device_name, at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                idb(&e.id),
                idb(&e.user_id),
                idb(&e.item_id),
                e.kind,
                e.position_ms,
                e.method,
                e.client,
                e.device_name,
                e.at
            ],
        )
        .db()?;
    tx.conn()
        .execute(
            "INSERT INTO play_event_detail(event_id, watched_ms, completed, title) VALUES (?1,?2,?3,?4)",
            params![idb(&e.id), e.watched_ms, e.completed, e.title],
        )
        .db()?;
    Ok(())
}

pub fn recent(c: &Connection, limit: u32) -> Result<Vec<PlayEvent>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT e.id, e.user_id, e.item_id, e.kind, e.position_ms, e.method, e.client, e.device_name, e.at, \
             COALESCE(d.watched_ms, 0), COALESCE(d.completed, 0), COALESCE(d.title, '') \
             FROM play_event e LEFT JOIN play_event_detail d ON d.event_id = e.id \
             ORDER BY e.at DESC, e.rowid DESC LIMIT ?1",
        )
        .db()?;
    stmt.query_map([i64::from(limit)], |r| {
        Ok(PlayEvent {
            id: get_id(r, 0)?,
            user_id: get_id(r, 1)?,
            item_id: get_id(r, 2)?,
            kind: r.get(3)?,
            position_ms: r.get(4)?,
            method: r.get(5)?,
            client: r.get(6)?,
            device_name: r.get(7)?,
            at: r.get(8)?,
            watched_ms: r.get(9)?,
            completed: r.get(10)?,
            title: r.get(11)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn prune_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute("DELETE FROM play_event WHERE at < ?1", [before])
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn clear(tx: &mut Tx<'_>) -> Result<u32> {
    let n = tx.conn().execute("DELETE FROM play_event", []).db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}
