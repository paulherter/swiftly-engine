use engine_domain::{EngineError, Id, ImageOwner, ImageRow, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

fn owner_text(o: ImageOwner) -> &'static str {
    match o {
        ImageOwner::Item => "item",
        ImageOwner::Person => "person",
        ImageOwner::User => "user",
    }
}

pub fn set(tx: &mut Tx<'_>, img: &ImageRow) -> Result<()> {
    let c = tx.conn();
    c.execute(
        "DELETE FROM image WHERE owner_kind = ?1 AND owner_id = ?2 AND kind = ?3 AND idx = ?4",
        params![
            owner_text(img.owner),
            idb(&img.owner_id),
            img.kind,
            i64::from(img.idx)
        ],
    )
    .db()?;
    c.execute(
        "INSERT INTO image(id, owner_kind, owner_id, kind, idx, source, path, width, height, blurhash, dominant_rgb, tag, fetched_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            idb(&img.id),
            owner_text(img.owner),
            idb(&img.owner_id),
            img.kind,
            i64::from(img.idx),
            img.source,
            img.path,
            img.width,
            img.height,
            img.blurhash,
            img.dominant_rgb,
            img.tag,
            img.fetched_at
        ],
    )
    .db()?;
    if img.owner == ImageOwner::Item {
        tx.touch_item(img.owner_id);
    }
    Ok(())
}

pub fn list(c: &Connection, owner: ImageOwner, owner_id: Id) -> Result<Vec<ImageRow>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id, kind, idx, source, path, width, height, blurhash, dominant_rgb, tag, fetched_at FROM image \
             WHERE owner_kind = ?1 AND owner_id = ?2 ORDER BY rowid",
        )
        .db()?;
    stmt.query_map(params![owner_text(owner), idb(&owner_id)], |r| {
        let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
        Ok(ImageRow {
            id: get_id(r, 0)?,
            owner,
            owner_id,
            kind: r.get(1)?,
            idx: u32::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
            source: r.get(3)?,
            path: r.get(4)?,
            width: u(r.get(5)?),
            height: u(r.get(6)?),
            blurhash: r.get(7)?,
            dominant_rgb: u(r.get(8)?),
            tag: r.get(9)?,
            fetched_at: r.get(10)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// The pictures of many owners, each owner's in stored order; one statement per chunk of 500.
pub fn list_many(
    c: &Connection,
    owner: ImageOwner,
    owner_ids: &[Id],
) -> Result<std::collections::HashMap<Id, Vec<ImageRow>>> {
    let mut out: std::collections::HashMap<Id, Vec<ImageRow>> = std::collections::HashMap::new();
    for chunk in owner_ids.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT id, owner_id, kind, idx, source, path, width, height, blurhash, dominant_rgb, tag, fetched_at FROM image \
                 WHERE owner_kind = ? AND owner_id IN ({marks}) ORDER BY rowid"
            ))
            .db()?;
        let args = std::iter::once(rusqlite::types::Value::from(owner_text(owner).to_owned()))
            .chain(chunk.iter().map(|i| idb(i).to_vec().into()))
            .collect::<Vec<rusqlite::types::Value>>();
        let rows = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
                Ok(ImageRow {
                    id: get_id(r, 0)?,
                    owner,
                    owner_id: get_id(r, 1)?,
                    kind: r.get(2)?,
                    idx: u32::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    source: r.get(4)?,
                    path: r.get(5)?,
                    width: u(r.get(6)?),
                    height: u(r.get(7)?),
                    blurhash: r.get(8)?,
                    dominant_rgb: u(r.get(9)?),
                    tag: r.get(10)?,
                    fetched_at: r.get(11)?,
                })
            })
            .db()?;
        for row in rows {
            let row = row.db()?;
            out.entry(row.owner_id).or_default().push(row);
        }
    }
    Ok(out)
}

/// See `ImageRepo::borrowed_covers`: one statement for the episode roots, one for the album
/// roots. Same order as `Core::borrowed_primary` used (the query order of the children, then a
/// stable sort by season and episode number, or disc and track number).
pub fn borrowed_covers(
    c: &Connection,
    roots: &[(Id, engine_domain::ItemKind)],
) -> Result<std::collections::HashMap<Id, Vec<ImageRow>>> {
    use engine_domain::ItemKind;
    const COVER: &str = "(SELECT MIN(x.rowid) FROM image x WHERE x.owner_kind = 'item' AND x.owner_id = r.id AND x.idx = 0 AND x.kind IN ('primary','poster'))";
    const COLS: &str = "r.root, im.id, im.owner_id, im.kind, im.idx, im.source, im.path, im.width, im.height, im.blurhash, im.dominant_rgb, im.tag, im.fetched_at";
    let mut out: std::collections::HashMap<Id, Vec<ImageRow>> = std::collections::HashMap::new();
    for (kind, limit) in [(ItemKind::Episode, 200), (ItemKind::Track, 300)] {
        let ids: Vec<Id> = roots
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(i, _)| *i)
            .collect();
        for chunk in ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let sql = if kind == ItemKind::Episode {
                format!(
                    "WITH RECURSIVE d(root, id, depth) AS (SELECT parent_id, id, 1 FROM item WHERE parent_id IN ({marks}) \
                     UNION ALL SELECT d.root, item.id, d.depth + 1 FROM item JOIN d ON item.parent_id = d.id WHERE d.depth < 64), \
                     r AS (SELECT d.root AS root, i.id AS id, COALESCE(e.season_number, 0) AS a, COALESCE(e.number, 0) AS b, \
                       ROW_NUMBER() OVER (PARTITION BY d.root ORDER BY COALESCE(e.season_number, 0) * 10000 + COALESCE(e.number, 0), \
                         i.premiere_at ASC, i.sort_title ASC, i.id ASC) AS rn \
                       FROM d JOIN item i ON i.id = d.id LEFT JOIN episode e ON e.item_id = i.id \
                       WHERE i.kind = 'episode' AND i.missing_since IS NULL) \
                     SELECT {COLS} FROM r JOIN image im ON im.rowid = {COVER} WHERE r.rn <= {limit} ORDER BY r.root, r.a, r.b, r.rn"
                )
            } else {
                format!(
                    "WITH r AS (SELECT i.parent_id AS root, i.id AS id, COALESCE(t.disc, 0) AS a, COALESCE(t.number, 0) AS b, \
                       ROW_NUMBER() OVER (PARTITION BY i.parent_id ORDER BY COALESCE(t.disc, 0) * 10000 + COALESCE(t.number, 0), i.sort_title ASC, i.id ASC) AS rn \
                       FROM item i LEFT JOIN track t ON t.item_id = i.id \
                       WHERE i.parent_id IN ({marks}) AND i.kind = 'track' AND i.missing_since IS NULL) \
                     SELECT {COLS} FROM r JOIN image im ON im.rowid = {COVER} WHERE r.rn <= {limit} ORDER BY r.root, r.a, r.b, r.rn"
                )
            };
            let mut stmt = c.prepare_cached(&sql).db()?;
            let rows = stmt
                .query_map(
                    rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec())),
                    |r| {
                        let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
                        Ok((
                            get_id(r, 0)?,
                            ImageRow {
                                id: get_id(r, 1)?,
                                owner: ImageOwner::Item,
                                owner_id: get_id(r, 2)?,
                                kind: r.get(3)?,
                                idx: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                                source: r.get(5)?,
                                path: r.get(6)?,
                                width: u(r.get(7)?),
                                height: u(r.get(8)?),
                                blurhash: r.get(9)?,
                                dominant_rgb: u(r.get(10)?),
                                tag: r.get(11)?,
                                fetched_at: r.get(12)?,
                            },
                        ))
                    },
                )
                .db()?;
            for row in rows {
                let (root, img) = row.db()?;
                out.entry(root).or_default().push(img);
            }
        }
    }
    Ok(out)
}

/// First pictures (index 0) the web shows, newest first; see `ImageRepo::list_warmable`.
pub fn list_warmable(c: &Connection, owner: ImageOwner) -> Result<Vec<ImageRow>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id, owner_id, kind, idx, source, path, width, height, blurhash, dominant_rgb, tag, fetched_at FROM image \
             WHERE owner_kind = ?1 AND idx = 0 AND kind IN ('primary','poster','backdrop','thumb') \
             ORDER BY fetched_at DESC, rowid DESC",
        )
        .db()?;
    stmt.query_map(params![owner_text(owner)], |r| {
        let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
        Ok(ImageRow {
            id: get_id(r, 0)?,
            owner,
            owner_id: get_id(r, 1)?,
            kind: r.get(2)?,
            idx: u32::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
            source: r.get(4)?,
            path: r.get(5)?,
            width: u(r.get(6)?),
            height: u(r.get(7)?),
            blurhash: r.get(8)?,
            dominant_rgb: u(r.get(9)?),
            tag: r.get(10)?,
            fetched_at: r.get(11)?,
        })
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// See `ImageRepo::list_below`.
pub fn list_below(
    c: &Connection,
    folder: &str,
    after: i64,
    limit: u32,
) -> Result<Vec<(i64, ImageRow)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT rowid, id, owner_kind, owner_id, kind, idx, source, path, width, height, blurhash, dominant_rgb, tag, fetched_at \
             FROM image WHERE rowid > ?1 AND substr(path, 1, length(?2)) = ?2 ORDER BY rowid LIMIT ?3",
        )
        .db()?;
    stmt.query_map(
        params![after, format!("{folder}/"), i64::from(limit)],
        |r| {
            let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
            Ok((
                r.get(0)?,
                ImageRow {
                    id: get_id(r, 1)?,
                    owner: match r.get::<_, String>(2)?.as_str() {
                        "person" => ImageOwner::Person,
                        "user" => ImageOwner::User,
                        _ => ImageOwner::Item,
                    },
                    owner_id: get_id(r, 3)?,
                    kind: r.get(4)?,
                    idx: u32::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
                    source: r.get(6)?,
                    path: r.get(7)?,
                    width: u(r.get(8)?),
                    height: u(r.get(9)?),
                    blurhash: r.get(10)?,
                    dominant_rgb: u(r.get(11)?),
                    tag: r.get(12)?,
                    fetched_at: r.get(13)?,
                },
            ))
        },
    )
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn delete_one(
    tx: &mut Tx<'_>,
    owner: ImageOwner,
    owner_id: Id,
    kind: &str,
    idx: u32,
) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM image WHERE owner_kind = ?1 AND owner_id = ?2 AND kind = ?3 AND idx = ?4",
            params![owner_text(owner), idb(&owner_id), kind, i64::from(idx)],
        )
        .db()?;
    if owner == ImageOwner::Item {
        tx.touch_item(owner_id);
    }
    Ok(())
}

pub fn delete_for_owner(tx: &mut Tx<'_>, owner: ImageOwner, owner_id: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM image WHERE owner_kind = ?1 AND owner_id = ?2",
            params![owner_text(owner), idb(&owner_id)],
        )
        .db()?;
    if owner == ImageOwner::Item {
        tx.touch_item(owner_id);
    }
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: EngineError) {}
