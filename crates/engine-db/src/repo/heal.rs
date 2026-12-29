//! What a scan leaves behind: entries without any live file, and the second entry of a title that
//! moved by copy and delete.

use engine_domain::{Id, ItemKind, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::repo::item;
use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

fn ids(c: &Connection, sql: &str, library: Id) -> Result<Vec<Id>> {
    let mut stmt = c.prepare_cached(sql).db()?;
    stmt.query_map([idb(&library)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// See `ItemRepo::hide_empty`.
pub fn hide_empty(tx: &mut Tx<'_>, library: Id, at: i64) -> Result<Vec<Id>> {
    let mut out = ids(
        tx.conn(),
        "SELECT i.id FROM item i WHERE i.library_id = ?1 AND i.missing_since IS NULL \
         AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id) \
         AND NOT EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL) \
         AND NOT EXISTS (SELECT 1 FROM cue_track q JOIN file f ON f.id = q.file_id \
             WHERE q.item_id = i.id AND f.missing_since IS NULL)",
        library,
    )?;
    item::mark_missing(tx, &out, at)?;
    // Photo albums nest: one level per round, the innermost first.
    for _ in 0..64 {
        let empty = ids(
            tx.conn(),
            "SELECT i.id FROM item i WHERE i.library_id = ?1 AND i.missing_since IS NULL \
             AND i.kind IN ('series', 'season', 'artist', 'album', 'photo_album') \
             AND NOT EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id) \
             AND NOT EXISTS (SELECT 1 FROM item c WHERE c.parent_id = i.id AND c.missing_since IS NULL)",
            library,
        )?;
        if empty.is_empty() {
            break;
        }
        item::mark_missing(tx, &empty, at)?;
        out.extend(empty);
    }
    Ok(out)
}

/// See `ItemRepo::take_over`.
pub fn take_over(tx: &mut Tx<'_>, keep: Id, from: Id) -> Result<bool> {
    type Row = (Id, String, String, String, String);
    let row = |c: &Connection, id: Id| -> Result<Option<Row>> {
        c.query_row(
            "SELECT library_id, kind, logical_key, content_key, locked_fields FROM item WHERE id = ?1",
            [idb(&id)],
            |r| Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .db()
    };
    let (Some(a), Some(b)) = (row(tx.conn(), keep)?, row(tx.conn(), from)?) else {
        return Ok(false);
    };
    if keep == from || a.1 != ItemKind::Movie.as_str() || (&a.0, &a.1, &a.2) != (&b.0, &b.1, &b.2) {
        return Ok(false);
    }
    // Work done by hand on the second entry is worth as much as that on the first.
    let by_hand: bool = tx
        .conn()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM provider_ref WHERE item_id = ?1 AND confidence >= 1.0) \
             OR EXISTS (SELECT 1 FROM image WHERE owner_kind = 'item' AND owner_id = ?1 AND source = 'user')",
            [idb(&from)],
            |r| r.get(0),
        )
        .db()?;
    // Two films with one name: each knows its own number at a provider, so none is the copy.
    let other_film: bool = tx
        .conn()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM provider_ref a JOIN provider_ref b ON b.provider = a.provider \
             WHERE a.item_id = ?1 AND b.item_id = ?2 AND a.external_id <> b.external_id)",
            params![idb(&keep), idb(&from)],
            |r| r.get(0),
        )
        .db()?;
    if by_hand || other_film || b.4 != "[]" {
        return Ok(false);
    }
    let c = tx.conn();
    for sql in [
        "UPDATE file SET item_id = ?1 WHERE item_id = ?2",
        "UPDATE item SET parent_id = ?1 WHERE parent_id = ?2",
        "INSERT OR IGNORE INTO collection_item(collection_id, item_id, ord) \
         SELECT collection_id, ?1, ord FROM collection_item WHERE item_id = ?2",
        "UPDATE item SET missing_since = NULL WHERE id = ?1 AND ?2 IS NOT NULL",
    ] {
        c.execute(sql, params![idb(&keep), idb(&from)]).db()?;
    }
    item::keep_user_data(tx, from, &b.3, &a.3)?;
    let now = tx.now();
    item::add_redirect(tx, from, keep, "moved", now)?;
    item::delete_items(tx, &[from], true)?;
    tx.touch_item(keep);
    Ok(true)
}
