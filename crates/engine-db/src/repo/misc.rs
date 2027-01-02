//! Settings and provider refs.

use engine_domain::{EngineError, Id, Provider, ProviderRef, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::repo::versions;
use crate::sql::{DbResult, get_enum, get_id, idb, to_json};
use crate::sync::Tx;

fn parse(s: &str) -> Result<serde_json::Value> {
    serde_json::from_str(s).map_err(|e| EngineError::Db(format!("setting is not JSON: {e}")))
}

pub fn setting_get(c: &Connection, key: &str) -> Result<Option<serde_json::Value>> {
    let s: Option<String> = c
        .query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()
        .db()?;
    s.as_deref().map(parse).transpose()
}

pub fn setting_set(tx: &mut Tx<'_>, key: &str, value: &serde_json::Value, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO setting(key, value, updated_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![key, to_json(value)?, now],
        )
        .db()?;
    Ok(())
}

pub fn setting_remove(tx: &mut Tx<'_>, key: &str) -> Result<()> {
    tx.conn()
        .execute("DELETE FROM setting WHERE key = ?1", [key])
        .db()?;
    Ok(())
}

pub fn setting_list(c: &Connection) -> Result<Vec<(String, serde_json::Value)>> {
    let mut stmt = c
        .prepare_cached("SELECT key, value FROM setting ORDER BY key")
        .db()?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    rows.into_iter().map(|(k, v)| Ok((k, parse(&v)?))).collect()
}

pub fn provider_set(tx: &mut Tx<'_>, r: &ProviderRef) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) VALUES (?1,?2,?3,?4,?5) \
             ON CONFLICT(item_id, provider) DO UPDATE SET external_id = excluded.external_id, \
             confidence = excluded.confidence, fetched_at = excluded.fetched_at",
            params![idb(&r.item_id), r.provider.as_str(), r.external_id, r.confidence, r.fetched_at],
        )
        .db()?;
    tx.touch_item(r.item_id);
    versions::settle(tx, r.item_id)
}

/// Like [`provider_set`], but only over a row that is unsure (confidence below 1). A tag id has no
/// confidence and a manual match has 1.0: both stay. One statement, so nothing can slip in between.
pub fn provider_set_if_unsure(tx: &mut Tx<'_>, r: &ProviderRef) -> Result<bool> {
    let artist = r.provider == Provider::MusicBrainzArtist;
    let before: Option<String> = if artist {
        let mut all = provider_list(tx.conn(), r.item_id)?.into_iter();
        all.find(|o| o.provider == r.provider)
            .map(|o| o.external_id)
    } else {
        None
    };
    let n = tx
        .conn()
        .execute(
            "INSERT INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) VALUES (?1,?2,?3,?4,?5) \
             ON CONFLICT(item_id, provider) DO UPDATE SET external_id = excluded.external_id, \
             confidence = excluded.confidence, fetched_at = excluded.fetched_at \
             WHERE provider_ref.confidence IS NOT NULL AND provider_ref.confidence < 1.0",
            params![idb(&r.item_id), r.provider.as_str(), r.external_id, r.confidence, r.fetched_at],
        )
        .db()?;
    if n > 0 {
        tx.touch_item(r.item_id);
        versions::settle(tx, r.item_id)?;
        if before.is_some_and(|b| b != r.external_id) {
            super::namesakes::forget_profile(tx, r.item_id)?;
        }
        if artist {
            super::namesakes::join_later(tx, r.item_id)?;
        }
    }
    Ok(n > 0)
}

pub fn provider_list(c: &Connection, item: Id) -> Result<Vec<ProviderRef>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT provider, external_id, confidence, fetched_at FROM provider_ref WHERE item_id = ?1 ORDER BY rowid",
        )
        .db()?;
    stmt.query_map([idb(&item)], |r| {
        Ok(ProviderRef {
            item_id: item,
            provider: get_enum::<Provider>(r, 0)?,
            external_id: r.get(1)?,
            confidence: r.get(2)?,
            fetched_at: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn provider_find(c: &Connection, provider: Provider, external_id: &str) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT item_id FROM provider_ref WHERE provider = ?1 AND external_id = ?2 ORDER BY rowid")
        .db()?;
    stmt.query_map(params![provider.as_str(), external_id], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn seerr_user_get(c: &Connection, user: Id, hash: &str) -> Result<Option<i64>> {
    c.query_row(
        "SELECT seerr_user_id FROM seerr_user WHERE engine_user_id = ?1 AND server_url_hash = ?2",
        params![idb(&user), hash],
        |r| r.get(0),
    )
    .optional()
    .db()
}

pub fn seerr_user_set(tx: &mut Tx<'_>, user: Id, hash: &str, seerr: i64, now: i64) -> Result<()> {
    let taken: Option<Vec<u8>> = tx
        .conn()
        .query_row(
            "SELECT engine_user_id FROM seerr_user WHERE server_url_hash = ?1 AND seerr_user_id = ?2",
            params![hash, seerr],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if taken.is_some_and(|t| t.as_slice() != idb(&user)) {
        return Err(EngineError::invalid(
            "seerr_user_id",
            "this Seerr account belongs to another user",
        ));
    }
    tx.conn()
        .execute(
            "INSERT INTO seerr_user(engine_user_id, server_url_hash, seerr_user_id, created_at) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(engine_user_id, server_url_hash) \
             DO UPDATE SET seerr_user_id = excluded.seerr_user_id",
            params![idb(&user), hash, seerr, now],
        )
        .db()?;
    Ok(())
}

pub fn seerr_user_delete(tx: &mut Tx<'_>, user: Id, hash: &str) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM seerr_user WHERE engine_user_id = ?1 AND server_url_hash = ?2",
            params![idb(&user), hash],
        )
        .db()?;
    Ok(())
}
