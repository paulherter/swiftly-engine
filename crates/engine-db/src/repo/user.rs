use engine_domain::{EngineError, Id, NewUser, Policy, Result, User, start_config};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_json, idb, to_json};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, name, password_hash, auth_provider, pin_hash, policy, config, created_at, last_login_at, failed_logins, locked_until"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: get_id(r, 0)?,
        name: r.get(1)?,
        password_hash: r.get(2)?,
        auth_provider: r.get(3)?,
        pin_hash: r.get(4)?,
        policy: get_json(r, 5)?,
        config: get_json(r, 6)?,
        created_at: r.get(7)?,
        last_login_at: r.get(8)?,
        failed_logins: u32::try_from(r.get::<_, i64>(9)?).unwrap_or(0),
        locked_until: r.get(10)?,
    })
}

pub fn get(c: &Connection, id: Id) -> Result<Option<User>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM user WHERE id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()
}

pub fn by_name(c: &Connection, name: &str) -> Result<Option<User>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            " FROM user WHERE lower(name) = lower(?1)"
        ),
        [name],
        map,
    )
    .optional()
    .db()
}

pub fn list(c: &Connection) -> Result<Vec<User>> {
    let mut stmt = c
        .prepare_cached(concat!("SELECT ", cols!(), " FROM user ORDER BY rowid"))
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn policy_of(c: &Connection, user: Id) -> Result<Policy> {
    Ok(get(c, user)?.ok_or(EngineError::NotFound)?.policy)
}

pub fn create(tx: &mut Tx<'_>, new: NewUser) -> Result<Id> {
    if by_name(tx.conn(), &new.name)?.is_some() {
        return Err(EngineError::invalid("name", "a user with this name exists"));
    }
    let id = new_id();
    tx.conn()
        .execute(
            "INSERT INTO user(id, name, password_hash, policy, config, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![idb(&id), new.name, new.password_hash, to_json(&new.policy)?, to_json(&start_config())?, new.now],
        )
        .db()?;
    Ok(id)
}

fn changed(n: usize) -> Result<()> {
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

pub fn set_policy(tx: &mut Tx<'_>, id: Id, policy: &Policy) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET policy = ?1, sync_epoch = sync_epoch + 1 WHERE id = ?2",
                params![to_json(policy)?, idb(&id)],
            )
            .db()?,
    )
}

pub fn set_password_hash(tx: &mut Tx<'_>, id: Id, hash: Option<&str>) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET password_hash = ?1 WHERE id = ?2",
                params![hash, idb(&id)],
            )
            .db()?,
    )
}

pub fn set_auth_provider(tx: &mut Tx<'_>, id: Id, provider: &str) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET auth_provider = ?1 WHERE id = ?2",
                params![provider, idb(&id)],
            )
            .db()?,
    )
}

pub fn record_login(tx: &mut Tx<'_>, id: Id, success: bool, at: i64) -> Result<()> {
    let n = if success {
        tx.conn()
            .execute(
                "UPDATE user SET failed_logins = 0, last_login_at = ?1 WHERE id = ?2",
                params![at, idb(&id)],
            )
            .db()?
    } else {
        tx.conn()
            .execute(
                "UPDATE user SET failed_logins = failed_logins + 1 WHERE id = ?1",
                [idb(&id)],
            )
            .db()?
    };
    changed(n)
}

pub fn set_locked_until(tx: &mut Tx<'_>, id: Id, until: Option<i64>) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET locked_until = ?1 WHERE id = ?2",
                params![until, idb(&id)],
            )
            .db()?,
    )
}

pub fn set_pin_hash(tx: &mut Tx<'_>, id: Id, hash: Option<&str>) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET pin_hash = ?1 WHERE id = ?2",
                params![hash, idb(&id)],
            )
            .db()?,
    )
}

pub fn set_config(tx: &mut Tx<'_>, id: Id, config: &serde_json::Value) -> Result<()> {
    changed(
        tx.conn()
            .execute(
                "UPDATE user SET config = ?1 WHERE id = ?2",
                params![to_json(config)?, idb(&id)],
            )
            .db()?,
    )
}

/// Removes the user, their devices, play sessions and watched data.
pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let key = idb(&id);
    for sql in [
        "DELETE FROM device WHERE user_id = ?1",
        "DELETE FROM user_item_data WHERE user_id = ?1",
        "DELETE FROM play_session WHERE user_id = ?1",
        "DELETE FROM play_event WHERE user_id = ?1",
    ] {
        tx.conn().execute(sql, [&key]).db()?;
    }
    // The user's media-request rights are not left behind.
    tx.conn()
        .execute(
            "DELETE FROM setting WHERE key = ?1",
            [format!("requests.rights.{id}")],
        )
        .db()?;
    changed(
        tx.conn()
            .execute("DELETE FROM user WHERE id = ?1", [&key])
            .db()?,
    )
}

pub fn by_alias(c: &Connection, alias: Id) -> Result<Option<Id>> {
    c.query_row(
        "SELECT user_id FROM user_alias WHERE alias = ?1",
        [idb(&alias)],
        |r| get_id(r, 0),
    )
    .optional()
    .db()
}

pub fn aliases(c: &Connection, user: Id) -> Result<Vec<Id>> {
    let mut st = c
        .prepare_cached("SELECT alias FROM user_alias WHERE user_id = ?1 ORDER BY rowid")
        .db()?;
    st.query_map([idb(&user)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// See `UserRepo::add_alias`.
pub fn add_alias(tx: &mut Tx<'_>, user: Id, alias: Id, source: &str, now: i64) -> Result<bool> {
    if get(tx.conn(), alias)?.is_some() {
        return Ok(alias == user);
    }
    if let Some(owner) = by_alias(tx.conn(), alias)? {
        return Ok(owner == user);
    }
    tx.conn()
        .execute(
            "INSERT INTO user_alias(alias, user_id, source, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![idb(&alias), idb(&user), source, now],
        )
        .db()?;
    Ok(true)
}
