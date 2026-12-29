use engine_domain::{Id, Invite, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, user_id, token_hash, created_at, expires_at, claimed_at"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<Invite> {
    Ok(Invite {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        token_hash: r.get(2)?,
        created_at: r.get(3)?,
        expires_at: r.get(4)?,
        claimed_at: r.get(5)?,
    })
}

pub fn create(tx: &mut Tx<'_>, v: &Invite) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM invite WHERE user_id = ?1 AND claimed_at IS NULL",
            [idb(&v.user_id)],
        )
        .db()?;
    tx.conn()
        .execute(
            concat!(
                "INSERT INTO invite(",
                cols!(),
                ") VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            ),
            params![
                idb(&v.id),
                idb(&v.user_id),
                v.token_hash,
                v.created_at,
                v.expires_at,
                v.claimed_at
            ],
        )
        .db()?;
    Ok(())
}

pub fn by_hash(c: &Connection, hash: &str) -> Result<Option<Invite>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM invite WHERE token_hash = ?1"),
        [hash],
        map,
    )
    .optional()
    .db()
}

pub fn claim(tx: &mut Tx<'_>, id: Id, now: i64) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE invite SET claimed_at = ?1 WHERE id = ?2 AND claimed_at IS NULL AND expires_at > ?1",
            params![now, idb(&id)],
        )
        .db()?;
    Ok(n == 1)
}

/// The person has a password now: a link that is still open counts as used.
pub fn close(tx: &mut Tx<'_>, user: Id, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE invite SET claimed_at = ?1 WHERE user_id = ?2 AND claimed_at IS NULL",
            params![now, idb(&user)],
        )
        .db()?;
    Ok(())
}

pub fn has_open(c: &Connection, user: Id, now: i64) -> Result<bool> {
    c.query_row(
        "SELECT EXISTS (SELECT 1 FROM invite WHERE user_id = ?1 AND claimed_at IS NULL AND expires_at > ?2)",
        params![idb(&user), now],
        |r| r.get(0),
    )
    .db()
}

pub fn unclaimed_users(c: &Connection) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached(
            "SELECT DISTINCT user_id FROM invite WHERE user_id NOT IN \
             (SELECT user_id FROM invite WHERE claimed_at IS NOT NULL)",
        )
        .db()?;
    st.query_map([], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}
