use engine_domain::{ApiKey, EngineError, Id, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApiKey> {
    let hash: Vec<u8> = r.get(2)?;
    Ok(ApiKey {
        id: get_id(r, 0)?,
        name: r.get(1)?,
        key_hash: String::from_utf8_lossy(&hash).into_owned(),
        created_at: r.get(3)?,
        last_used_at: r.get(4)?,
    })
}

pub fn create(tx: &mut Tx<'_>, key: &ApiKey) -> Result<()> {
    let clash: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM api_key WHERE key_hash = ?1",
            [key.key_hash.as_bytes()],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if clash.is_some() {
        return Err(EngineError::invalid("key_hash", "key hash already in use"));
    }
    tx.conn()
        .execute(
            "INSERT INTO api_key(id, name, key_hash, created_at, last_used_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![idb(&key.id), key.name, key.key_hash.as_bytes(), key.created_at, key.last_used_at],
        )
        .db()?;
    Ok(())
}

pub fn by_hash(c: &Connection, hash: &str) -> Result<Option<ApiKey>> {
    c.query_row(
        "SELECT id, name, key_hash, created_at, last_used_at FROM api_key WHERE key_hash = ?1",
        [hash.as_bytes()],
        map,
    )
    .optional()
    .db()
}

pub fn list(c: &Connection) -> Result<Vec<ApiKey>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id, name, key_hash, created_at, last_used_at FROM api_key ORDER BY rowid",
        )
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    if tx
        .conn()
        .execute("DELETE FROM api_key WHERE id = ?1", [idb(&id)])
        .db()?
        == 0
    {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn touch(tx: &mut Tx<'_>, id: Id, at: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE api_key SET last_used_at = ?1 WHERE id = ?2 AND (last_used_at IS NULL OR last_used_at <= ?1 - 60000)",
            params![at, idb(&id)],
        )
        .db()?;
    Ok(())
}
