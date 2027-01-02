use engine_domain::{Device, EngineError, Id, Known, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, user_id, device_id, name, app, app_version, token_hash, created_at, last_seen_at, last_ip, pin_login"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<Device> {
    Ok(Device {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        device_id: r.get(2)?,
        name: r.get(3)?,
        app: r.get(4)?,
        app_version: r.get(5)?,
        token_hash: r.get(6)?,
        created_at: r.get(7)?,
        last_seen_at: r.get(8)?,
        last_ip: r.get(9)?,
        pin_login: r.get::<_, i64>(10)? != 0,
    })
}

/// A new login of the same `(user, device_id)` replaces that row only (token rotation); another
/// user's row with the same `device_id` is never touched (SEC-07).
pub fn replace_on_login(tx: &mut Tx<'_>, device: &Device) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM device WHERE user_id = ?1 AND device_id = ?2",
            params![idb(&device.user_id), device.device_id],
        )
        .db()?;
    let clash: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM device WHERE token_hash = ?1",
            [&device.token_hash],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if clash.is_some() {
        return Err(EngineError::invalid(
            "token_hash",
            "token hash already in use",
        ));
    }
    tx.conn()
        .execute(
            "INSERT INTO device(id, user_id, device_id, name, app, app_version, token_hash, created_at, last_seen_at, last_ip, pin_login) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            params![
                idb(&device.id),
                idb(&device.user_id),
                device.device_id,
                device.name,
                device.app,
                device.app_version,
                device.token_hash,
                device.created_at,
                device.last_seen_at,
                device.last_ip,
                i64::from(device.pin_login)
            ],
        )
        .db()?;
    Ok(())
}

/// So many devices and so many addresses of one person are remembered, and for so long.
const KNOWN_KEPT: i64 = 40;
const KNOWN_MS: i64 = 180 * 24 * 3600 * 1000;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// No device calls itself by a longer name.
const KNOWN_LEN: usize = 300;

/// Who signed out is remembered in `sign_in_known`; a device that is signed in tells its newest address.
pub fn known(c: &Connection, user: Id, device: &str, address: &str, since: i64) -> Result<Known> {
    c.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM sign_in_known WHERE user_id = ?1 AND kind = 'device' AND value = ?2 AND at >= ?4), \
           EXISTS (SELECT 1 FROM sign_in_known WHERE user_id = ?1 AND kind = 'address' AND value = ?3 AND at >= ?4) \
           OR EXISTS (SELECT 1 FROM device WHERE user_id = ?1 AND last_ip = ?3 AND last_seen_at >= ?4 AND pin_login = 0)",
    )
    .db()?
    .query_row(params![idb(&user), device, address, since], |r| {
        Ok(Known {
            device: r.get(0)?,
            address: r.get(1)?,
        })
    })
    .db()
}

fn known_values<'a>(
    device: &'a str,
    address: &'a str,
) -> impl Iterator<Item = (&'static str, &'a str)> {
    [("device", device), ("address", address)]
        .into_iter()
        .filter(|(_, v)| !v.is_empty() && v.len() <= KNOWN_LEN)
}

/// Nothing to write: both were noted within the last day.
pub fn noted(c: &Connection, user: Id, device: &str, address: &str, now: i64) -> Result<bool> {
    let mut st = c
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM sign_in_known WHERE user_id = ?1 AND kind = ?2 AND value = ?3 AND at > ?4)",
        )
        .db()?;
    for (kind, value) in known_values(device, address) {
        let there: bool = st
            .query_row(params![idb(&user), kind, value, now - DAY_MS], |r| r.get(0))
            .db()?;
        if !there {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn note_known(tx: &mut Tx<'_>, user: Id, device: &str, address: &str, now: i64) -> Result<()> {
    for (kind, value) in known_values(device, address) {
        tx.conn()
            .execute(
                "INSERT INTO sign_in_known(user_id, kind, value, at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(user_id, kind, value) DO UPDATE SET at = excluded.at",
                params![idb(&user), kind, value, now],
            )
            .db()?;
        tx.conn()
            .execute(
                "DELETE FROM sign_in_known WHERE user_id = ?1 AND kind = ?2 AND (at < ?3 OR value NOT IN \
                   (SELECT value FROM sign_in_known WHERE user_id = ?1 AND kind = ?2 ORDER BY at DESC LIMIT ?4))",
                params![idb(&user), kind, now - KNOWN_MS, KNOWN_KEPT],
            )
            .db()?;
    }
    Ok(())
}

/// Tokens idle for longer than this stop working.
pub const TOKEN_IDLE_MS: i64 = 90 * 24 * 3600 * 1000;
/// `touch` writes at most once per this time.
pub const TOUCH_INTERVAL_MS: i64 = 60_000;

/// A device by token hash; `None` when unknown or idle for more than [`TOKEN_IDLE_MS`] at `now`.
pub fn by_token_hash(c: &Connection, hash: &str, now: i64) -> Result<Option<Device>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            " FROM device WHERE token_hash = ?1 AND last_seen_at >= ?2"
        ),
        params![hash, now.saturating_sub(TOKEN_IDLE_MS)],
        map,
    )
    .optional()
    .db()
}

pub fn touch(tx: &mut Tx<'_>, id: Id, at: i64, ip: Option<&str>) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE device SET last_seen_at = ?1, last_ip = COALESCE(?2, last_ip) WHERE id = ?3 AND last_seen_at <= ?1 - ?4",
            params![at, ip, idb(&id), TOUCH_INTERVAL_MS],
        )
        .db()?;
    if n == 0 {
        // Throttled or unknown: only an unknown id is an error.
        let known: Option<i64> = tx
            .conn()
            .query_row("SELECT 1 FROM device WHERE id = ?1", [idb(&id)], |r| {
                r.get(0)
            })
            .optional()
            .db()?;
        if known.is_none() {
            return Err(EngineError::NotFound);
        }
    }
    Ok(())
}

pub fn delete_for_user(tx: &mut Tx<'_>, user: Id, except: Option<Id>) -> Result<u32> {
    let n = match except {
        Some(keep) => tx
            .conn()
            .execute(
                "DELETE FROM device WHERE user_id = ?1 AND id <> ?2",
                params![idb(&user), idb(&keep)],
            )
            .db()?,
        None => tx
            .conn()
            .execute("DELETE FROM device WHERE user_id = ?1", [idb(&user)])
            .db()?,
    };
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn prune_idle_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute("DELETE FROM device WHERE last_seen_at < ?1", [before])
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

pub fn list_seen_since(c: &Connection, since: i64) -> Result<Vec<Device>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM device WHERE last_seen_at >= ?1 ORDER BY rowid"
        ))
        .db()?;
    stmt.query_map([since], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM device WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}
