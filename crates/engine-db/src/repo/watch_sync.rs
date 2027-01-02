use engine_domain::{Id, Result, WatchLink, WatchLinkState, WatchRef};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WatchLink> {
    let state: String = r.get(5)?;
    Ok(WatchLink {
        user_id: get_id(r, 0)?,
        service: r.get(1)?,
        secret_sealed: r.get(2)?,
        expires_at: r.get(3)?,
        username: r.get(4)?,
        // A state of a later version does nothing here until the person links again.
        state: WatchLinkState::parse(&state).unwrap_or(WatchLinkState::Refused),
        snapshot: r.get(6)?,
        linked_at: r.get(7)?,
        last_ok_at: r.get(8)?,
        last_error: r.get(9)?,
    })
}

pub fn link(c: &Connection, user: Id, service: &str) -> Result<Option<WatchLink>> {
    c.query_row(
        "SELECT user_id, service, secret_sealed, expires_at, username, state, snapshot, \
                    linked_at, last_ok_at, last_error FROM watch_link WHERE user_id = ?1 AND service = ?2",
        params![idb(&user), service],
        row,
    )
    .optional()
    .db()
}

pub fn links(c: &Connection, service: &str) -> Result<Vec<WatchLink>> {
    c.prepare_cached("SELECT user_id, service, secret_sealed, expires_at, username, state, snapshot, \
                    linked_at, last_ok_at, last_error FROM watch_link WHERE service = ?1 ORDER BY linked_at")
    .db()?
    .query_map([service], row)
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn put_link(tx: &mut Tx<'_>, l: &WatchLink) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT OR REPLACE INTO watch_link(user_id, service, secret_sealed, expires_at, username, state, snapshot, \
                    linked_at, last_ok_at, last_error) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                idb(&l.user_id),
                l.service,
                l.secret_sealed,
                l.expires_at,
                l.username,
                l.state.as_str(),
                l.snapshot,
                l.linked_at,
                l.last_ok_at,
                l.last_error
            ],
        )
        .db()?;
    Ok(())
}

pub fn delete_link(tx: &mut Tx<'_>, user: Id, service: &str) -> Result<()> {
    for sql in [
        "DELETE FROM watch_ref WHERE user_id = ?1 AND service = ?2",
        "DELETE FROM watch_link WHERE user_id = ?1 AND service = ?2",
    ] {
        tx.conn().execute(sql, params![idb(&user), service]).db()?;
    }
    Ok(())
}

pub fn refs(c: &Connection, user: Id, service: &str) -> Result<Vec<WatchRef>> {
    c.prepare_cached("SELECT ref, at, waiting FROM watch_ref WHERE user_id = ?1 AND service = ?2")
        .db()?
        .query_map(params![idb(&user), service], |r| {
            Ok(WatchRef {
                key: r.get(0)?,
                at: r.get(1)?,
                waiting: r.get::<_, i64>(2)? != 0,
            })
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn put_refs(tx: &mut Tx<'_>, user: Id, service: &str, refs: &[WatchRef]) -> Result<()> {
    let mut st = tx
        .conn()
        .prepare_cached(
            "INSERT OR REPLACE INTO watch_ref(user_id, service, ref, at, waiting) \
             VALUES (?1,?2,?3,?4,?5)",
        )
        .db()?;
    for r in refs {
        st.execute(params![
            idb(&user),
            service,
            r.key,
            r.at,
            i64::from(r.waiting)
        ])
        .db()?;
    }
    Ok(())
}
