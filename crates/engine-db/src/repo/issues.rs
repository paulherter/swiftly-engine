//! Issues and their comments (R8). Static SQL, bound values only.

use engine_domain::issues::{
    Issue, IssueComment, IssueCounts, IssueFilter, IssueStatus, IssueType,
};
use engine_domain::requests::RequestKind;
use engine_domain::{EngineError, Id, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_enum, get_id, get_opt_id, idb};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, user_id, media_kind, tmdb_id, title, poster, issue_type, status, season, episode, \
         modified_by, created_at, updated_at"
    };
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Issue> {
    let ty = IssueType::from_number(r.get(6)?).unwrap_or(IssueType::Other);
    let status = if r.get::<_, i64>(7)? == 2 {
        IssueStatus::Resolved
    } else {
        IssueStatus::Open
    };
    Ok(Issue {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        kind: get_enum::<RequestKind>(r, 2)?,
        tmdb_id: r.get(3)?,
        title: r.get(4)?,
        poster: r.get(5)?,
        issue_type: ty,
        status,
        season: r.get::<_, i64>(8)?.max(0) as u32,
        episode: r.get::<_, i64>(9)?.max(0) as u32,
        modified_by: get_opt_id(r, 10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

fn comment_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<IssueComment> {
    Ok(IssueComment {
        id: get_id(r, 0)?,
        issue_id: get_id(r, 1)?,
        user_id: get_id(r, 2)?,
        message: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

macro_rules! comment_cols {
    () => {
        "id, issue_id, user_id, message, created_at, updated_at"
    };
}

fn insert_comment(tx: &mut Tx<'_>, c: &IssueComment) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO issue_comment(id, issue_id, user_id, message, created_at, updated_at) \
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                idb(&c.id),
                idb(&c.issue_id),
                idb(&c.user_id),
                c.message,
                c.created_at,
                c.updated_at
            ],
        )
        .db()?;
    Ok(())
}

pub fn insert(tx: &mut Tx<'_>, i: &Issue, first: &IssueComment) -> Result<()> {
    tx.conn()
        .execute(
            concat!(
                "INSERT INTO issue(",
                cols!(),
                ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)"
            ),
            params![
                idb(&i.id),
                idb(&i.user_id),
                i.kind.as_str(),
                i.tmdb_id,
                i.title,
                i.poster,
                i.issue_type.number(),
                i.status.number(),
                i.season,
                i.episode,
                i.modified_by.as_ref().map(|m| idb(m).to_vec()),
                i.created_at,
                i.updated_at
            ],
        )
        .db()?;
    insert_comment(tx, first)
}

pub fn get(c: &Connection, id: Id) -> Result<Issue> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM issue WHERE id = ?1"),
        [idb(&id)],
        row,
    )
    .optional()
    .db()?
    .ok_or(EngineError::NotFound)
}

pub fn list(c: &Connection, f: &IssueFilter) -> Result<Vec<Issue>> {
    let status = f.status.map(IssueStatus::number);
    let user = f.user.as_ref().map(|u| idb(u).to_vec());
    let sql = if f.by_modified {
        concat!(
            "SELECT ",
            cols!(),
            " FROM issue WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR user_id = ?2) \
             ORDER BY updated_at DESC, rowid DESC"
        )
    } else {
        concat!(
            "SELECT ",
            cols!(),
            " FROM issue WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR user_id = ?2) \
             ORDER BY created_at DESC, rowid DESC"
        )
    };
    let mut st = c.prepare_cached(sql).db()?;
    st.query_map(params![status, user], row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn counts(c: &Connection, user: Option<Id>) -> Result<IssueCounts> {
    let user = user.as_ref().map(|u| idb(u).to_vec());
    c.query_row(
        "SELECT COUNT(*), \
         COALESCE(SUM(issue_type = 1), 0), COALESCE(SUM(issue_type = 2), 0), \
         COALESCE(SUM(issue_type = 3), 0), COALESCE(SUM(issue_type = 4), 0), \
         COALESCE(SUM(status = 1), 0), COALESCE(SUM(status = 2), 0) \
         FROM issue WHERE (?1 IS NULL OR user_id = ?1)",
        params![user],
        |r| {
            let n = |i: usize| -> rusqlite::Result<u32> { Ok(r.get::<_, i64>(i)?.max(0) as u32) };
            Ok(IssueCounts {
                total: n(0)?,
                video: n(1)?,
                audio: n(2)?,
                subtitles: n(3)?,
                other: n(4)?,
                open: n(5)?,
                resolved: n(6)?,
            })
        },
    )
    .db()
}

pub fn set_status(tx: &mut Tx<'_>, id: Id, s: IssueStatus, by: Id, at: i64) -> Result<bool> {
    let exists: bool = tx
        .conn()
        .query_row("SELECT 1 FROM issue WHERE id = ?1", [idb(&id)], |_| {
            Ok(true)
        })
        .optional()
        .db()?
        .unwrap_or(false);
    if !exists {
        return Err(EngineError::NotFound);
    }
    let n = tx
        .conn()
        .execute(
            "UPDATE issue SET status = ?2, modified_by = ?3, updated_at = ?4 \
             WHERE id = ?1 AND status != ?2",
            params![idb(&id), s.number(), idb(&by), at],
        )
        .db()?;
    Ok(n > 0)
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM issue WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn comments(c: &Connection, issue: Id) -> Result<Vec<IssueComment>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            comment_cols!(),
            " FROM issue_comment WHERE issue_id = ?1 ORDER BY created_at, rowid"
        ))
        .db()?;
    st.query_map([idb(&issue)], comment_row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn add_comment(tx: &mut Tx<'_>, c: &IssueComment) -> Result<()> {
    insert_comment(tx, c)?;
    tx.conn()
        .execute(
            "UPDATE issue SET updated_at = ?2 WHERE id = ?1",
            params![idb(&c.issue_id), c.created_at],
        )
        .db()?;
    Ok(())
}

pub fn comment(c: &Connection, id: Id) -> Result<IssueComment> {
    c.query_row(
        concat!(
            "SELECT ",
            comment_cols!(),
            " FROM issue_comment WHERE id = ?1"
        ),
        [idb(&id)],
        comment_row,
    )
    .optional()
    .db()?
    .ok_or(EngineError::NotFound)
}

pub fn edit_comment(tx: &mut Tx<'_>, id: Id, message: &str, at: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE issue_comment SET message = ?2, updated_at = ?3 WHERE id = ?1",
            params![idb(&id), message, at],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

pub fn delete_comment(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM issue_comment WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}
