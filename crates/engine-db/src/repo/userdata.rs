use std::collections::HashMap;

use engine_domain::{Id, Result, UserItemData};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "user_id, content_key, played, play_count, position_ms, is_favorite, rating, last_played_at, updated_at, favorited_at, position_file"
    };
}

pub fn row_to_data(r: &rusqlite::Row<'_>) -> rusqlite::Result<UserItemData> {
    Ok(UserItemData {
        user_id: get_id(r, 0)?,
        content_key: r.get(1)?,
        played: r.get::<_, i64>(2)? != 0,
        play_count: u32::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
        position_ms: r.get(4)?,
        is_favorite: r.get::<_, i64>(5)? != 0,
        rating: r.get(6)?,
        last_played_at: r.get(7)?,
        updated_at: r.get(8)?,
        favorited_at: r.get(9)?,
        position_file: get_opt_id(r, 10)?,
    })
}

pub fn get(c: &Connection, user: Id, key: &str) -> Result<Option<UserItemData>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            " FROM user_item_data WHERE user_id = ?1 AND content_key = ?2"
        ),
        params![idb(&user), key],
        row_to_data,
    )
    .optional()
    .db()
}

pub fn get_many(c: &Connection, user: Id, keys: &[String]) -> Result<Vec<UserItemData>> {
    let mut found: std::collections::HashMap<String, UserItemData> =
        std::collections::HashMap::new();
    for chunk in keys.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT {} FROM user_item_data WHERE user_id = ? AND content_key IN ({marks})",
                cols!()
            ))
            .db()?;
        let args = std::iter::once(rusqlite::types::Value::from(idb(&user).to_vec()))
            .chain(
                chunk
                    .iter()
                    .map(|k| rusqlite::types::Value::from(k.clone())),
            )
            .collect::<Vec<_>>();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_to_data)
            .db()?;
        for row in rows {
            let d = row.db()?;
            found.insert(d.content_key.clone(), d);
        }
    }
    // One answer per distinct key, in the order the keys were asked for.
    let mut seen = std::collections::HashSet::new();
    Ok(keys
        .iter()
        .filter(|k| seen.insert(k.as_str()))
        .filter_map(|k| found.get(k).cloned())
        .collect())
}

pub fn list_for_user(c: &Connection, user: Id) -> Result<Vec<UserItemData>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM user_item_data WHERE user_id = ?1 ORDER BY content_key"
        ))
        .db()?;
    stmt.query_map([idb(&user)], row_to_data)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// See `UserItemDataRepo::note_heard`.
pub fn note_heard(tx: &mut Tx<'_>, user: Id, key: &str, at: i64) -> Result<bool> {
    Ok(tx
        .conn()
        .execute(
            "INSERT OR IGNORE INTO heard_play(user_id, content_key, at) VALUES (?1, ?2, ?3)",
            params![idb(&user), key, at],
        )
        .db()?
        > 0)
}

pub fn set(tx: &mut Tx<'_>, d: &UserItemData) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO user_item_data(user_id, content_key, played, play_count, position_ms, is_favorite, rating, last_played_at, updated_at, favorited_at, position_file) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(user_id, content_key) DO UPDATE SET played = excluded.played, \
             play_count = excluded.play_count, position_ms = excluded.position_ms, position_file = excluded.position_file, is_favorite = excluded.is_favorite, \
             rating = excluded.rating, last_played_at = excluded.last_played_at, updated_at = excluded.updated_at, \
             favorited_at = CASE WHEN excluded.is_favorite = 0 THEN NULL \
             WHEN user_item_data.is_favorite = 1 THEN COALESCE(excluded.favorited_at, user_item_data.favorited_at, user_item_data.updated_at) \
             ELSE COALESCE(excluded.favorited_at, user_item_data.favorited_at, excluded.updated_at) END",
            params![
                idb(&d.user_id),
                d.content_key,
                i64::from(d.played),
                i64::from(d.play_count),
                d.position_ms,
                i64::from(d.is_favorite),
                d.rating,
                d.last_played_at,
                d.updated_at,
                d.favorited_at,
                // Without a place there is no version it belongs to.
                d.position_file
                    .as_ref()
                    .filter(|_| d.position_ms > 0)
                    .map(idb)
            ],
        )
        .db()?;
    tx.touch_user_data(d.user_id, &d.content_key);
    Ok(())
}

/// The series does not come as the next episode before something in it is watched after `at`.
pub fn dismiss_next(tx: &mut Tx<'_>, user: Id, series_key: &str, at: i64) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO next_dismissed(user_id, content_key, at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(user_id, content_key) DO UPDATE SET at = excluded.at",
            params![idb(&user), series_key, at],
        )
        .db()?;
    Ok(())
}

pub fn dismissed_next(c: &Connection, user: Id) -> Result<HashMap<String, i64>> {
    let mut st = c
        .prepare_cached("SELECT content_key, at FROM next_dismissed WHERE user_id = ?1")
        .db()?;
    st.query_map([idb(&user)], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}
