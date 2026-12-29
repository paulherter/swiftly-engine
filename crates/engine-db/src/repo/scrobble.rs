use engine_domain::{
    Id, Result, SCROBBLE_WAIT_MAX_MS, ScrobbleAccount, ScrobbleJob, ScrobbleService,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

fn acc(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<ScrobbleAccount>> {
    let service: String = r.get(1)?;
    let Some(service) = ScrobbleService::parse(&service) else {
        return Ok(None);
    };
    Ok(Some(ScrobbleAccount {
        user_id: get_id(r, 0)?,
        service,
        secret_sealed: r.get(2)?,
        username: r.get(3)?,
        enabled: r.get::<_, i64>(4)? != 0,
        linked_at: r.get(5)?,
        last_ok_at: r.get(6)?,
        last_error: r.get(7)?,
    }))
}

fn job(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<ScrobbleJob>> {
    let service: String = r.get(2)?;
    let Some(service) = ScrobbleService::parse(&service) else {
        return Ok(None);
    };
    Ok(Some(ScrobbleJob {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        service,
        payload: r.get(3)?,
        attempts: r.get::<_, i64>(4)?.try_into().unwrap_or(u32::MAX),
        next_at: r.get(5)?,
        created_at: r.get(6)?,
        last_error: r.get(7)?,
    }))
}

pub fn accounts(c: &Connection, user: Id) -> Result<Vec<ScrobbleAccount>> {
    let mut st = c
        .prepare_cached(
            "SELECT user_id, service, secret_sealed, username, enabled, linked_at, last_ok_at, \
             last_error FROM scrobble_account WHERE user_id = ?1 ORDER BY service",
        )
        .db()?;
    let rows = st
        .query_map([idb(&user)], acc)
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()?;
    Ok(rows.into_iter().flatten().collect())
}

pub fn account(
    c: &Connection,
    user: Id,
    service: ScrobbleService,
) -> Result<Option<ScrobbleAccount>> {
    Ok(c.query_row(
        "SELECT user_id, service, secret_sealed, username, enabled, linked_at, last_ok_at, \
         last_error FROM scrobble_account WHERE user_id = ?1 AND service = ?2",
        params![idb(&user), service.as_str()],
        acc,
    )
    .optional()
    .db()?
    .flatten())
}

pub fn put_account(tx: &mut Tx<'_>, a: &ScrobbleAccount) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO scrobble_account(user_id, service, secret_sealed, username, enabled, \
             linked_at, last_ok_at, last_error) VALUES (?1,?2,?3,?4,?5,?6,?7,?8) \
             ON CONFLICT(user_id, service) DO UPDATE SET secret_sealed=excluded.secret_sealed, \
             username=excluded.username, enabled=excluded.enabled, linked_at=excluded.linked_at, \
             last_ok_at=excluded.last_ok_at, last_error=excluded.last_error",
            params![
                idb(&a.user_id),
                a.service.as_str(),
                a.secret_sealed,
                a.username,
                i64::from(a.enabled),
                a.linked_at,
                a.last_ok_at,
                a.last_error
            ],
        )
        .db()?;
    Ok(())
}

pub fn set_account_state(
    tx: &mut Tx<'_>,
    user: Id,
    service: ScrobbleService,
    enabled: bool,
    ok_at: Option<i64>,
    error: Option<&str>,
) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE scrobble_account SET enabled = ?3, last_ok_at = COALESCE(?4, last_ok_at), \
             last_error = ?5 WHERE user_id = ?1 AND service = ?2",
            params![
                idb(&user),
                service.as_str(),
                i64::from(enabled),
                ok_at,
                error
            ],
        )
        .db()?;
    Ok(())
}

pub fn delete_account(tx: &mut Tx<'_>, user: Id, service: ScrobbleService) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM scrobble_queue WHERE user_id = ?1 AND service = ?2",
            params![idb(&user), service.as_str()],
        )
        .db()?;
    tx.conn()
        .execute(
            "DELETE FROM scrobble_account WHERE user_id = ?1 AND service = ?2",
            params![idb(&user), service.as_str()],
        )
        .db()?;
    Ok(())
}

pub fn enqueue(tx: &mut Tx<'_>, j: &ScrobbleJob) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO scrobble_queue(id, user_id, service, payload, attempts, next_at, \
             created_at, last_error) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                idb(&j.id),
                idb(&j.user_id),
                j.service.as_str(),
                j.payload,
                i64::from(j.attempts),
                j.next_at,
                j.created_at,
                j.last_error
            ],
        )
        .db()?;
    Ok(())
}

pub fn due(c: &Connection, now: i64, limit: u32) -> Result<Vec<ScrobbleJob>> {
    let mut st = c
        .prepare_cached(
            "SELECT id, user_id, service, payload, attempts, next_at, created_at, last_error \
             FROM scrobble_queue WHERE next_at <= ?1 OR next_at > ?3 ORDER BY created_at, id LIMIT ?2",
        )
        .db()?;
    let rows = st
        .query_map(
            params![
                now,
                i64::from(limit),
                now.saturating_add(SCROBBLE_WAIT_MAX_MS)
            ],
            job,
        )
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()?;
    Ok(rows.into_iter().flatten().collect())
}

pub fn next_due_at(c: &Connection) -> Result<Option<i64>> {
    c.query_row("SELECT MIN(next_at) FROM scrobble_queue", [], |r| r.get(0))
        .db()
}

pub fn retry_later(
    tx: &mut Tx<'_>,
    id: Id,
    attempts: u32,
    next_at: i64,
    error: &str,
) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE scrobble_queue SET attempts = ?2, next_at = ?3, last_error = ?4 WHERE id = ?1",
            params![idb(&id), i64::from(attempts), next_at, error],
        )
        .db()?;
    Ok(())
}

pub fn finish(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    tx.conn()
        .execute("DELETE FROM scrobble_queue WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}

pub fn pending(c: &Connection, user: Id, service: ScrobbleService) -> Result<u32> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM scrobble_queue WHERE user_id = ?1 AND service = ?2",
            params![idb(&user), service.as_str()],
            |r| r.get(0),
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}
