use engine_domain::{ActivityEntry, ActivityQuery, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_opt_id, idb};
use crate::sync::Tx;

pub fn insert(tx: &mut Tx<'_>, e: &ActivityEntry) -> Result<()> {
    let id = crate::ids::new_id();
    tx.conn()
        .execute(
            "INSERT INTO activity(id, at, kind, text, severity, user_id, item_id) \
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                idb(&id),
                e.at,
                e.kind,
                e.name,
                e.severity,
                e.user_id.as_ref().map(idb),
                e.item_id.as_ref().map(idb)
            ],
        )
        .db()?;
    if let Some(o) = &e.overview {
        tx.conn()
            .execute(
                "INSERT INTO activity_overview(activity_id, overview) VALUES (?1, ?2)",
                params![idb(&id), o],
            )
            .db()?;
    }
    Ok(())
}

// `?1` = min time (NULL = any), `?2` = 1 with a person / 0 without / NULL any. A macro so both
// statements stay compile-time constants (SEC-55: SQL text is never built at run time).
macro_rules! activity_filter {
    () => {
        "(?1 IS NULL OR a.at >= ?1) AND (?2 IS NULL OR (a.user_id IS NOT NULL) = ?2)"
    };
}

pub fn list(c: &Connection, q: &ActivityQuery) -> Result<(Vec<ActivityEntry>, u64)> {
    let min = q.min_at;
    let has = q.has_user.map(i64::from);
    let total: i64 = c
        .query_row(
            concat!("SELECT COUNT(*) FROM activity a WHERE ", activity_filter!()),
            params![min, has],
            |r| r.get(0),
        )
        .db()?;
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT a.rowid, a.at, a.kind, a.text, o.overview, a.severity, a.user_id, a.item_id \
             FROM activity a LEFT JOIN activity_overview o ON o.activity_id = a.id WHERE ",
            activity_filter!(),
            " ORDER BY a.at DESC, a.rowid DESC LIMIT ?3 OFFSET ?4"
        ))
        .db()?;
    let rows = stmt
        .query_map(
            params![min, has, i64::from(q.limit), i64::from(q.start)],
            |r| {
                Ok(ActivityEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    kind: r.get(2)?,
                    name: r.get(3)?,
                    overview: r.get(4)?,
                    severity: r.get(5)?,
                    user_id: get_opt_id(r, 6)?,
                    item_id: get_opt_id(r, 7)?,
                })
            },
        )
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok((rows, u64::try_from(total).unwrap_or(0)))
}

pub fn prune_before(tx: &mut Tx<'_>, before: i64) -> Result<u32> {
    tx.conn()
        .execute(
            "DELETE FROM activity_overview WHERE activity_id IN (SELECT id FROM activity WHERE at < ?1)",
            [before],
        )
        .db()?;
    let n = tx
        .conn()
        .execute("DELETE FROM activity WHERE at < ?1", [before])
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}
