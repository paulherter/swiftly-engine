//! Followed artists (`artist_follow`). Static SQL, bound values only.

use engine_domain::{Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

pub fn follow(tx: &mut Tx<'_>, user: Id, artist: Id, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT OR IGNORE INTO artist_follow(user_id, artist_id, created_at) VALUES (?1, ?2, ?3)",
            params![idb(&user), idb(&artist), now],
        )
        .db()?;
    Ok(())
}

pub fn unfollow(tx: &mut Tx<'_>, user: Id, artist: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM artist_follow WHERE user_id = ?1 AND artist_id = ?2",
            params![idb(&user), idb(&artist)],
        )
        .db()?;
    Ok(())
}

pub fn followed(c: &Connection, user: Id) -> Result<Vec<(Id, i64)>> {
    let mut st = c
        .prepare_cached(
            "SELECT artist_id, created_at FROM artist_follow WHERE user_id = ?1 \
             ORDER BY created_at DESC, artist_id",
        )
        .db()?;
    st.query_map([idb(&user)], |r| Ok((get_id(r, 0)?, r.get(1)?)))
        .db()?
        .map(|r| r.db())
        .collect()
}

pub fn followers(c: &Connection, artist: Id) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached("SELECT user_id FROM artist_follow WHERE artist_id = ?1 ORDER BY user_id")
        .db()?;
    st.query_map([idb(&artist)], |r| get_id(r, 0))
        .db()?
        .map(|r| r.db())
        .collect()
}
