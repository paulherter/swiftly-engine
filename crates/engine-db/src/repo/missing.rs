//! Entries whose files are gone: which ones a removal takes, the list of them for the
//! administrator and the removal of exactly that list.

use engine_domain::missing::{missing_changed, missing_stamp, scan_running};
use engine_domain::{Id, MissingTitle, MissingTitles, Result, ScanState};
use rusqlite::{Connection, params};

use crate::repo::item;
use crate::sql::{DbResult, get_enum, get_id, get_json, get_opt_id, idb};
use crate::sync::Tx;

/// Kinds that are no title of their own, for `kind NOT IN`: they only hold titles or hang on one.
pub const SHELLS: &str =
    "('series', 'season', 'collection', 'artist', 'album', 'photo_album', 'folder', 'extra')";

/// An entry a removal takes.
pub struct Gone {
    pub id: Id,
    pub parent: Option<Id>,
    since: Option<i64>,
    sort_title: String,
}

/// Every entry missing since before `at` with everything in it, in the order of the ids. A series,
/// season or album that still holds something visible is not one of them, and without `shells`
/// neither is one that holds no title at all.
pub fn gone(c: &Connection, library: Option<Id>, at: i64, shells: bool) -> Result<Vec<Gone>> {
    let library: Option<Vec<u8>> = library.as_ref().map(|l| idb(l).to_vec());
    let mut stmt = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only the fixed list SHELLS is put in)
            "WITH RECURSIVE d(root, id, depth) AS ( \
               SELECT id, id, 0 FROM item WHERE missing_since < ?1 AND (?2 IS NULL OR library_id = ?2) \
               UNION ALL SELECT d.root, i.id, d.depth + 1 FROM d JOIN item i ON i.parent_id = d.id WHERE d.depth < 64) \
             SELECT id, parent_id, missing_since, sort_title FROM item WHERE id IN ( \
               SELECT id FROM d WHERE root NOT IN ( \
                 SELECT d.root FROM d JOIN item i ON i.id = d.id WHERE i.missing_since IS NULL AND i.kind <> 'extra') \
               AND (?3 OR root IN ( \
                 SELECT d.root FROM d JOIN item i ON i.id = d.id WHERE i.kind NOT IN {SHELLS}))) \
             ORDER BY id",
        ))
        .db()?;
    stmt.query_map(params![at, library, shells], |r| {
        Ok(Gone {
            id: get_id(r, 0)?,
            parent: get_opt_id(r, 1)?,
            since: r.get(2)?,
            sort_title: r.get(3)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// Those that do not go with another one.
pub fn tops(gone: &[Gone]) -> impl Iterator<Item = &Gone> {
    gone.iter().filter(|g| {
        g.parent
            .is_none_or(|p| gone.binary_search_by_key(&p, |x| x.id).is_err())
    })
}

fn stamp(gone: &[Gone]) -> String {
    missing_stamp(gone.iter().map(|g| (g.id, g.since)))
}

/// See `ItemRepo::missing_titles`.
pub fn list(c: &Connection, library: Id, offset: u32, limit: u32) -> Result<MissingTitles> {
    let gone = gone(c, Some(library), i64::MAX, false)?;
    let mut tops: Vec<&Gone> = tops(&gone).collect();
    tops.sort_by(|a, b| (b.since, &a.sort_title, a.id).cmp(&(a.since, &b.sort_title, b.id)));
    Ok(MissingTitles {
        total: u32::try_from(tops.len()).unwrap_or(u32::MAX),
        stamp: stamp(&gone),
        titles: tops
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .map(|g| title(c, g))
            .collect::<Result<_>>()?,
    })
}

fn title(c: &Connection, g: &Gone) -> Result<MissingTitle> {
    let mut stmt = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (only the fixed list SHELLS is put in)
            "WITH RECURSIVE s(id, depth) AS (SELECT ?1, 0 \
               UNION ALL SELECT x.id, s.depth + 1 FROM s JOIN item x ON x.parent_id = s.id WHERE s.depth < 64), \
             up(id, parent_id, kind, title, n) AS ( \
               SELECT p.id, p.parent_id, p.kind, p.title, 1 FROM item i JOIN item p ON p.id = i.parent_id WHERE i.id = ?1 \
               UNION ALL SELECT p.id, p.parent_id, p.kind, p.title, up.n + 1 FROM up JOIN item p ON p.id = up.parent_id WHERE up.n < 64) \
             SELECT i.kind, i.title, i.year, \
               (SELECT title FROM up WHERE kind NOT IN ('season', 'episode') ORDER BY n LIMIT 1), \
               (SELECT COUNT(*) FROM s JOIN item x ON x.id = s.id WHERE x.id <> i.id AND x.kind NOT IN {SHELLS}), \
               EXISTS (SELECT 1 FROM s JOIN item x ON x.id = s.id WHERE x.locked_fields <> '[]') \
                 OR EXISTS (SELECT 1 FROM s JOIN provider_ref r ON r.item_id = s.id WHERE r.confidence >= 1.0) \
                 OR EXISTS (SELECT 1 FROM s JOIN image m ON m.owner_kind = 'item' AND m.owner_id = s.id WHERE m.source = 'user'), \
               EXISTS (SELECT 1 FROM s JOIN collection_item ci ON ci.item_id = s.id \
                 JOIN collection k ON k.item_id = ci.collection_id WHERE k.source = 'user') \
             FROM item i WHERE i.id = ?1",
        ))
        .db()?;
    stmt.query_row([idb(&g.id)], |r| {
        Ok(MissingTitle {
            id: g.id,
            kind: get_enum(r, 0)?,
            title: r.get(1)?,
            year: r.get(2)?,
            within: r.get(3)?,
            missing_since: g.since.unwrap_or_default(),
            parts: r.get(4)?,
            edited: r.get(5)?,
            collected: r.get(6)?,
        })
    })
    .db()
}

/// See `ItemRepo::remove_missing`.
pub fn remove(tx: &mut Tx<'_>, library: Id, seen: &str) -> Result<u32> {
    let c = tx.conn();
    let state: ScanState = c
        .query_row(
            "SELECT state FROM library WHERE id = ?1",
            [idb(&library)],
            |r| get_json(r, 0),
        )
        .db()?;
    if !state.is_terminal() {
        return Err(scan_running());
    }
    let gone = gone(c, Some(library), i64::MAX, false)?;
    if stamp(&gone) != seen {
        return Err(missing_changed());
    }
    let total = tops(&gone).count();
    item::purge_missing(tx, Some(library), i64::MAX, false)?;
    Ok(u32::try_from(total).unwrap_or(u32::MAX))
}
