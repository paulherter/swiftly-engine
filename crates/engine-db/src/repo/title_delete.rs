//! The library side of deleting a title: which film or show an id is, every file of it, what else lies in its folders, and
//! forgetting the files that are gone. Static SQL, bound values only.

use std::path::{Path, PathBuf};

use engine_domain::requests::{LibraryFile, LibraryTitle, RequestKind, TitleFile};
use engine_domain::{Id, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::repo::{file, item};
use crate::sql::{DbResult, get_id, get_json, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! title_of {
    ($which:literal) => {
        concat!(
            "SELECT i.id, i.kind, i.title, i.year, \
             (SELECT external_id FROM provider_ref WHERE item_id = i.id AND provider = 'tmdb'), \
             (SELECT external_id FROM provider_ref WHERE item_id = i.id AND provider = 'tvdb') \
             FROM item i WHERE i.kind IN ('movie', 'series') AND ",
            $which
        )
    };
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LibraryTitle> {
    let number = |v: Option<String>| v.and_then(|v| v.parse::<i64>().ok()).filter(|n| *n > 0);
    Ok(LibraryTitle {
        id: get_id(r, 0)?,
        kind: if r.get::<_, String>(1)? == "movie" {
            RequestKind::Movie
        } else {
            RequestKind::Tv
        },
        title: r.get(2)?,
        year: r.get(3)?,
        tmdb_id: number(r.get(4)?),
        tvdb_id: number(r.get(5)?),
    })
}

pub fn title(c: &Connection, id: Id) -> Result<Vec<LibraryTitle>> {
    let first = c
        .query_row(title_of!("i.id = ?1"), [idb(&id)], row)
        .optional()
        .db()?;
    let Some(first) = first else {
        return Ok(Vec::new());
    };
    let (kind, show) = match first.kind {
        RequestKind::Movie => ("movie", false),
        RequestKind::Tv => ("series", true),
    };
    let tmdb = first.tmdb_id.map(|n| n.to_string());
    let tvdb = first.tvdb_id.filter(|_| show).map(|n| n.to_string());
    let mut stmt = c
        .prepare_cached(title_of!(
            "i.id <> ?1 AND i.kind = ?2 AND i.missing_since IS NULL AND i.id IN \
             (SELECT p.item_id FROM provider_ref p WHERE (p.provider = 'tmdb' AND p.external_id = ?3) \
              OR (p.provider = 'tvdb' AND p.external_id = ?4)) ORDER BY i.rowid"
        ))
        .db()?;
    let mut out = vec![first];
    for t in stmt
        .query_map(params![idb(&id), kind, tmdb, tvdb], row)
        .db()?
    {
        out.push(t.db()?);
    }
    Ok(out)
}

pub fn files(c: &Connection, items: &[Id]) -> Result<Vec<TitleFile>> {
    // Rows of subtitles, pictures and the like, should there ever be some, are nothing to play.
    let mut stmt = c
        .prepare_cached(
            "SELECT f.id, d.path, f.name, l.roots, f.size, COALESCE(e.season_number, n.number), e.number, e.end_number, \
             f.missing_since IS NOT NULL, i.kind = 'extra', i.kind = 'episode', \
             CASE WHEN EXISTS (SELECT 1 FROM media_stream m WHERE m.file_id = f.id AND m.kind = 'video') \
             THEN EXISTS (SELECT 1 FROM media_stream m WHERE m.file_id = f.id AND m.kind = 'video' \
             AND (m.width >= 3800 OR m.height >= 2100)) END, i.id \
             FROM item i JOIN file f ON f.item_id = i.id JOIN dir d ON d.id = f.dir_id JOIN library l ON l.id = d.library_id \
             LEFT JOIN episode e ON e.item_id = i.id LEFT JOIN season n ON n.item_id = COALESCE(i.parent_id, i.id) \
             WHERE (i.id = ?1 OR i.parent_id = ?1 OR i.parent_id IN (SELECT s.id FROM item s WHERE s.parent_id = ?1)) \
             AND f.kind NOT IN ('subtitle', 'image', 'nfo', 'other') ORDER BY d.path, f.name, f.id",
        )
        .db()?;
    let mut out = Vec::new();
    for id in items {
        let rows = stmt
            .query_map([idb(id)], |r| {
                let dir: String = r.get(1)?;
                let name: String = r.get(2)?;
                let (from, to): (Option<u32>, Option<u32>) = (r.get(6)?, r.get(7)?);
                let many = from.zip(to).map_or(0, |(a, b)| b.saturating_sub(a));
                Ok(TitleFile {
                    file: LibraryFile {
                        id: get_id(r, 0)?,
                        path: Path::new(&dir).join(name),
                        roots: get_json(r, 3)?,
                        size: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                        season: r.get(5)?,
                    },
                    missing: r.get(8)?,
                    extra: r.get(9)?,
                    episodes: if r.get(10)? { many.min(999) + 1 } else { 0 },
                    uhd: r.get(11)?,
                    item: get_id(r, 12)?,
                })
            })
            .db()?;
        for f in rows {
            out.push(f.db()?);
        }
    }
    Ok(out)
}

pub fn below(c: &Connection, folders: &[PathBuf]) -> Result<Vec<(PathBuf, Id)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT d.path, f.name, f.item_id FROM dir d JOIN file f ON f.dir_id = d.id \
             WHERE f.missing_since IS NULL AND f.item_id IS NOT NULL \
             AND (d.path = ?1 OR substr(d.path, 1, length(?2)) = ?2)",
        )
        .db()?;
    let mut out = Vec::new();
    for folder in folders {
        let Some(path) = folder.to_str() else {
            continue;
        };
        let inside = format!("{}/", path.trim_end_matches('/'));
        let rows = stmt
            .query_map(params![path, inside], |r| {
                let dir: String = r.get(0)?;
                let name: String = r.get(1)?;
                Ok((Path::new(&dir).join(name), get_id(r, 2)?))
            })
            .db()?;
        for f in rows {
            out.push(f.db()?);
        }
    }
    Ok(out)
}

/// Unlike `cleanup::mark_gone` a trailer or a subtitle that is left does not keep the title in the library, as after a scan.
pub fn forget(tx: &mut Tx<'_>, files: &[Id], at: i64) -> Result<Vec<Id>> {
    let mut level: Vec<Id> = Vec::new();
    for f in files {
        let owner: Option<(Option<Id>, bool)> = tx
            .conn()
            .query_row(
                "SELECT item_id, missing_since IS NULL FROM file WHERE id = ?1",
                [idb(f)],
                |r| Ok((get_opt_id(r, 0)?, r.get(1)?)),
            )
            .optional()
            .db()?;
        let Some((item, live)) = owner else {
            continue;
        };
        if live {
            file::mark_missing(tx, *f, at)?;
        }
        level.extend(item);
    }
    let mut out = Vec::new();
    while !level.is_empty() {
        level.sort_unstable();
        level.dedup();
        let mut up = Vec::new();
        for id in std::mem::take(&mut level) {
            let empty: Option<Option<Id>> = tx
                .conn()
                .query_row(
                    "SELECT i.parent_id FROM item i WHERE i.id = ?1 AND i.missing_since IS NULL \
                     AND NOT EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL \
                     AND f.kind NOT IN ('subtitle', 'image', 'nfo', 'other')) \
                     AND NOT EXISTS (SELECT 1 FROM item c WHERE c.parent_id = i.id AND c.missing_since IS NULL AND c.kind <> 'extra')",
                    [idb(&id)],
                    |r| get_opt_id(r, 0),
                )
                .optional()
                .db()?;
            if let Some(parent) = empty {
                item::mark_missing(tx, &[id], at)?;
                out.push(id);
                up.extend(parent);
            }
        }
        level = up;
    }
    Ok(out)
}
