//! Playlists (PL-1). Own tables, never touched by the scanner: an entry points at an item by id
//! (no foreign key) and by content key, and `entries` finds the item again through a redirect or
//! the key when its id is gone. Positions are always 0..n-1 without gaps.

use engine_domain::{EngineError, Id, NewEntry, Playlist, PlaylistEntry, PlaylistMedia, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

/// `entry_count` counts the rows of the entry table.
macro_rules! cols {
    () => {
        "p.id, p.user_id, p.name, p.media_type, p.created_at, p.updated_at, \
         (SELECT COUNT(*) FROM playlist_entry e WHERE e.playlist_id = p.id), \
         (SELECT x.rule FROM playlist_rule x WHERE x.playlist_id = p.id)"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<Playlist> {
    let media: String = r.get(3)?;
    Ok(Playlist {
        id: get_id(r, 0)?,
        owner: get_id(r, 1)?,
        name: r.get(2)?,
        media: PlaylistMedia::parse(&media).unwrap_or(PlaylistMedia::Audio),
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
        entry_count: r.get(6)?,
        rule: r.get(7)?,
    })
}

pub fn get(c: &Connection, id: Id) -> Result<Option<Playlist>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM playlist p WHERE p.id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()
}

pub fn of_user(c: &Connection, owner: Id) -> Result<Vec<Playlist>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM playlist p WHERE p.user_id = ?1 ORDER BY lower(p.name), p.id"
        ))
        .db()?;
    st.query_map([idb(&owner)], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn create(tx: &mut Tx<'_>, p: &Playlist, entries: &[NewEntry]) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO playlist(id, user_id, name, media_type, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                idb(&p.id),
                idb(&p.owner),
                p.name,
                p.media.as_str(),
                p.created_at,
                p.updated_at
            ],
        )
        .db()?;
    if let Some(rule) = &p.rule {
        tx.conn()
            .execute(
                "INSERT INTO playlist_rule(playlist_id, rule) VALUES (?1, ?2)",
                params![idb(&p.id), rule],
            )
            .db()?;
    }
    insert_entries(tx, p.id, entries, 0, p.created_at)?;
    Ok(())
}

pub fn rename(tx: &mut Tx<'_>, id: Id, name: &str, now: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE playlist SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![idb(&id), name, now],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<bool> {
    // The entries go with it (ON DELETE CASCADE).
    let n = tx
        .conn()
        .execute("DELETE FROM playlist WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(n == 1)
}

fn count(c: &Connection, id: Id) -> Result<i64> {
    c.query_row(
        "SELECT COUNT(*) FROM playlist_entry WHERE playlist_id = ?1",
        [idb(&id)],
        |r| r.get(0),
    )
    .db()
}

pub(super) fn insert_entries(
    tx: &Tx<'_>,
    id: Id,
    entries: &[NewEntry],
    at: i64,
    now: i64,
) -> Result<Vec<Id>> {
    let mut st = tx
        .conn()
        .prepare_cached(
            "INSERT INTO playlist_entry(id, playlist_id, pos, item_id, content_key, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .db()?;
    let mut out = Vec::with_capacity(entries.len());
    for (i, e) in entries.iter().enumerate() {
        let eid = new_id();
        st.execute(params![
            idb(&eid),
            idb(&id),
            at + i as i64,
            idb(&e.item),
            e.content_key,
            now
        ])
        .db()?;
        out.push(eid);
    }
    Ok(out)
}

pub fn add(
    tx: &mut Tx<'_>,
    id: Id,
    entries: &[NewEntry],
    position: Option<i64>,
    now: i64,
) -> Result<Vec<Id>> {
    let n = count(tx.conn(), id)?;
    let at = position.map_or(n, |p| p.clamp(0, n));
    if !entries.is_empty() && at < n {
        tx.conn()
            .execute(
                "UPDATE playlist_entry SET pos = pos + ?3 WHERE playlist_id = ?1 AND pos >= ?2",
                params![idb(&id), at, entries.len() as i64],
            )
            .db()?;
    }
    super::playlist_import::entries_added(tx, id, at, entries.len() as i64)?;
    let ids = insert_entries(tx, id, entries, at, now)?;
    touch(tx, id, now)?;
    Ok(ids)
}

pub(super) fn touch(tx: &Tx<'_>, id: Id, now: i64) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
            params![idb(&id), now],
        )
        .db()?;
    Ok(())
}

/// Entries in order. The item an entry points at today: its own id when that row is there and not
/// missing, else the redirect target, else an item with the same content key.
pub fn entries(c: &Connection, id: Id) -> Result<Vec<PlaylistEntry>> {
    let mut st = c
        .prepare_cached(
            "SELECT e.id, e.pos, COALESCE( \
               (SELECT i.id FROM item i WHERE i.id = e.item_id AND i.missing_since IS NULL), \
               (SELECT i.id FROM item_redirect r JOIN item i ON i.id = r.new_id \
                  WHERE r.old_id = e.item_id AND i.missing_since IS NULL), \
               (SELECT i.id FROM item i WHERE i.content_key = e.content_key AND i.missing_since IS NULL \
                  ORDER BY i.added_at LIMIT 1)) \
             FROM playlist_entry e WHERE e.playlist_id = ?1 ORDER BY e.pos",
        )
        .db()?;
    st.query_map([idb(&id)], |r| {
        Ok(PlaylistEntry {
            id: get_id(r, 0)?,
            pos: r.get(1)?,
            item: get_opt_id(r, 2)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn move_entry(tx: &mut Tx<'_>, id: Id, entry: Id, new_pos: i64, now: i64) -> Result<bool> {
    let old: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT pos FROM playlist_entry WHERE id = ?1 AND playlist_id = ?2",
            params![idb(&entry), idb(&id)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    let Some(old) = old else { return Ok(false) };
    let n = count(tx.conn(), id)?;
    let to = new_pos.clamp(0, (n - 1).max(0));
    if to != old {
        let (sql, lo, hi) = if to > old {
            (
                "UPDATE playlist_entry SET pos = pos - 1 WHERE playlist_id = ?1 AND pos > ?2 AND pos <= ?3",
                old,
                to,
            )
        } else {
            (
                "UPDATE playlist_entry SET pos = pos + 1 WHERE playlist_id = ?1 AND pos >= ?2 AND pos < ?3",
                to,
                old,
            )
        };
        tx.conn().execute(sql, params![idb(&id), lo, hi]).db()?;
        super::playlist_import::entry_moved(tx, id, old, to)?;
        tx.conn()
            .execute(
                "UPDATE playlist_entry SET pos = ?2 WHERE id = ?1",
                params![idb(&entry), to],
            )
            .db()?;
        touch(tx, id, now)?;
    }
    Ok(true)
}

pub fn remove(tx: &mut Tx<'_>, id: Id, entries: &[Id], now: i64) -> Result<u32> {
    let mut gone = 0u32;
    super::playlist_import::entries_going(tx, id, entries)?;
    {
        let mut st = tx
            .conn()
            .prepare_cached("DELETE FROM playlist_entry WHERE id = ?1 AND playlist_id = ?2")
            .db()?;
        for e in entries {
            gone += u32::try_from(st.execute(params![idb(e), idb(&id)]).db()?).unwrap_or(0);
        }
    }
    if gone > 0 {
        // Close the gaps: only rows whose position changed are written.
        let rows: Vec<(Id, i64)> = {
            let mut st = tx
                .conn()
                .prepare_cached(
                    "SELECT id, pos FROM playlist_entry WHERE playlist_id = ?1 ORDER BY pos",
                )
                .db()?;
            st.query_map([idb(&id)], |r| Ok((get_id(r, 0)?, r.get(1)?)))
                .db()?
                .collect::<std::result::Result<_, _>>()
                .db()?
        };
        let mut up = tx
            .conn()
            .prepare_cached("UPDATE playlist_entry SET pos = ?2 WHERE id = ?1")
            .db()?;
        for (i, (eid, pos)) in rows.iter().enumerate() {
            if *pos != i as i64 {
                up.execute(params![idb(eid), i as i64]).db()?;
            }
        }
        drop(up);
        touch(tx, id, now)?;
    }
    Ok(gone)
}
