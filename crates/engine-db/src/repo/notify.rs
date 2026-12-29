use engine_domain::{EngineError, Id, NotifyEvent, NotifyKind, NotifyTarget, Result};
use std::sync::atomic::{AtomicBool, Ordering};

use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, name, kind, url_sealed, url_hint, events, enabled, language, poster_base, \
         last_at, last_ok, last_message, created_at"
    };
}

/// The same columns read through the owner join (`t` = target, `o` = owner row, last column).
macro_rules! sel {
    () => {
        "SELECT t.id, t.name, t.kind, t.url_sealed, t.url_hint, t.events, t.enabled, t.language, \
         t.poster_base, t.last_at, t.last_ok, t.last_message, t.created_at, o.user_id \
         FROM notify_target t LEFT JOIN notify_target_owner o ON o.target_id = t.id"
    };
}

/// Reads one row. A row of a kind that no longer exists (discord, ntfy, ...) gives `None`: it
/// stays in the database untouched and is skipped; the first one is logged.
fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<NotifyTarget>> {
    static WARNED: AtomicBool = AtomicBool::new(false);
    let kind: String = r.get(2)?;
    let Some(kind) = NotifyKind::parse(&kind) else {
        if !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(kind = %kind, "skipping notification targets of a kind that is no longer supported");
        }
        return Ok(None);
    };
    let events: String = r.get(5)?;
    Ok(Some(NotifyTarget {
        id: get_id(r, 0)?,
        name: r.get(1)?,
        kind,
        url_sealed: r.get(3)?,
        url_hint: r.get(4)?,
        events: events.split(',').filter_map(NotifyEvent::parse).collect(),
        enabled: r.get::<_, i64>(6)? != 0,
        language: r.get(7)?,
        poster_base: r.get(8)?,
        last_at: r.get(9)?,
        last_ok: r.get::<_, Option<i64>>(10)?.map(|v| v != 0),
        last_message: r.get(11)?,
        created_at: r.get(12)?,
        user_id: get_opt_id(r, 13)?,
    }))
}

fn events_text(t: &NotifyTarget) -> String {
    t.events
        .iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>()
        .join(",")
}

pub fn list(c: &Connection) -> Result<Vec<NotifyTarget>> {
    let mut st = c
        .prepare_cached(concat!(sel!(), " ORDER BY t.created_at, t.id"))
        .db()?;
    let rows = st
        .query_map([], map)
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()?;
    Ok(rows.into_iter().flatten().collect())
}

pub fn get(c: &Connection, id: Id) -> Result<Option<NotifyTarget>> {
    Ok(
        c.query_row(concat!(sel!(), " WHERE t.id = ?1"), [idb(&id)], map)
            .optional()
            .db()?
            .flatten(),
    )
}

pub fn insert(tx: &mut Tx<'_>, t: &NotifyTarget) -> Result<()> {
    tx.conn()
        .execute(
            concat!(
                "INSERT INTO notify_target(",
                cols!(),
                ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)"
            ),
            params![
                idb(&t.id),
                t.name,
                t.kind.as_str(),
                t.url_sealed,
                t.url_hint,
                events_text(t),
                i64::from(t.enabled),
                t.language,
                t.poster_base,
                t.last_at,
                t.last_ok.map(i64::from),
                t.last_message,
                t.created_at
            ],
        )
        .db()?;
    if let Some(u) = &t.user_id {
        tx.conn()
            .execute(
                "INSERT INTO notify_target_owner(target_id, user_id) VALUES (?1, ?2)",
                params![idb(&t.id), idb(u)],
            )
            .db()?;
    }
    Ok(())
}

pub fn update(tx: &mut Tx<'_>, t: &NotifyTarget) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE notify_target SET name=?2, kind=?3, url_sealed=?4, url_hint=?5, events=?6, \
             enabled=?7, language=?8, poster_base=?9 WHERE id=?1",
            params![
                idb(&t.id),
                t.name,
                t.kind.as_str(),
                t.url_sealed,
                t.url_hint,
                events_text(t),
                i64::from(t.enabled),
                t.language,
                t.poster_base
            ],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM notify_target WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn record_result(tx: &mut Tx<'_>, id: Id, at: i64, ok: bool, message: &str) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE notify_target SET last_at=?2, last_ok=?3, last_message=?4 WHERE id=?1",
            params![idb(&id), at, i64::from(ok), message],
        )
        .db()?;
    Ok(())
}
