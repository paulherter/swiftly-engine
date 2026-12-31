use std::path::PathBuf;

use engine_domain::{DirRef, DirRow, EngineError, Id, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, library_id, path, parent_id, fingerprint, mtime_ns, num_subdirs, seen_at, missing_since, unreadable_since"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<DirRow> {
    Ok(DirRow {
        id: get_id(r, 0)?,
        library: get_id(r, 1)?,
        path: PathBuf::from(r.get::<_, String>(2)?),
        parent_id: get_opt_id(r, 3)?,
        fingerprint: r.get(4)?,
        mtime_ns: r.get(5)?,
        num_subdirs: u32::try_from(r.get::<_, i64>(6)?).unwrap_or(0),
        seen_at: r.get(7)?,
        missing_since: r.get(8)?,
        unreadable_since: r.get(9)?,
    })
}

pub fn path_text(dir: &DirRef) -> String {
    dir.abs_path.to_string_lossy().into_owned()
}

pub fn find(c: &Connection, dir: &DirRef) -> Result<Option<DirRow>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            " FROM dir WHERE library_id = ?1 AND path = ?2"
        ),
        params![idb(&dir.library), path_text(dir)],
        map,
    )
    .optional()
    .db()
}

pub fn get(c: &Connection, id: Id) -> Result<Option<DirRow>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM dir WHERE id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()
}

/// Many folders by their id, one statement per chunk of 500.
pub fn get_many(c: &Connection, ids: &[Id]) -> Result<std::collections::HashMap<Id, DirRow>> {
    let mut out = std::collections::HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT {} FROM dir WHERE id IN ({marks})",
                cols!()
            ))
            .db()?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec())),
                map,
            )
            .db()?;
        for row in rows {
            let d = row.db()?;
            out.insert(d.id, d);
        }
    }
    Ok(out)
}

pub fn list(c: &Connection, library: Id) -> Result<Vec<DirRow>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM dir WHERE library_id = ?1 ORDER BY rowid"
        ))
        .db()?;
    stmt.query_map([idb(&library)], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn list_all(c: &Connection) -> Result<Vec<DirRow>> {
    let mut stmt = c
        .prepare_cached(concat!("SELECT ", cols!(), " FROM dir ORDER BY rowid"))
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The id of the dir row of `(library, path)`, created if missing.
pub fn ensure(tx: &Tx<'_>, dir: &DirRef) -> Result<Id> {
    let exists: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM library WHERE id = ?1",
            [idb(&dir.library)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if exists.is_none() {
        return Err(EngineError::NotFound);
    }
    if let Some(found) = find(tx.conn(), dir)? {
        return Ok(found.id);
    }
    let id = new_id();
    tx.conn()
        .execute(
            "INSERT INTO dir(id, library_id, path, seen_at) VALUES (?1, ?2, ?3, ?4)",
            params![idb(&id), idb(&dir.library), path_text(dir), tx.now()],
        )
        .db()?;
    Ok(id)
}

pub fn upsert(
    tx: &mut Tx<'_>,
    dir: &DirRef,
    parent_id: Option<Id>,
    fingerprint: i64,
    mtime_ns: i64,
    num_subdirs: u32,
    seen_at: i64,
) -> Result<Id> {
    let id = ensure(tx, dir)?;
    tx.conn()
        .execute(
            "UPDATE dir SET parent_id = ?1, fingerprint = ?2, mtime_ns = ?3, num_subdirs = ?4, seen_at = ?5, \
             missing_since = NULL, unreadable_since = NULL WHERE id = ?6",
            params![
                parent_id.as_ref().map(idb),
                fingerprint,
                mtime_ns,
                i64::from(num_subdirs),
                seen_at,
                idb(&id)
            ],
        )
        .db()?;
    Ok(id)
}

fn mark(tx: &Tx<'_>, id: Id, at: i64, column: &'static str) -> Result<()> {
    let sql = match column {
        "missing_since" => "UPDATE dir SET missing_since = ?1 WHERE id = ?2",
        _ => "UPDATE dir SET unreadable_since = ?1 WHERE id = ?2",
    };
    if tx.conn().execute(sql, params![at, idb(&id)]).db()? == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn mark_missing(tx: &Tx<'_>, id: Id, at: i64) -> Result<()> {
    mark(tx, id, at, "missing_since")
}

pub fn mark_unreadable(tx: &Tx<'_>, id: Id, at: i64) -> Result<()> {
    mark(tx, id, at, "unreadable_since")
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    if get(tx.conn(), id)?.is_none() {
        return Err(EngineError::NotFound);
    }
    let files: Vec<Id> = {
        let mut stmt = tx
            .conn()
            .prepare_cached("SELECT id FROM file WHERE dir_id = ?1")
            .db()?;
        stmt.query_map([idb(&id)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    for f in files {
        crate::repo::file::delete(tx, f)?;
    }
    tx.conn()
        .execute(
            "UPDATE dir SET parent_id = NULL WHERE parent_id = ?1",
            [idb(&id)],
        )
        .db()?;
    tx.conn()
        .execute("DELETE FROM dir WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}
