use engine_domain::{MediaSegment, Result, SegmentKind, SegmentSource};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

pub fn list(c: &Connection, item: engine_domain::Id) -> Result<Vec<MediaSegment>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id, item_id, kind, start_ms, end_ms, source, confidence FROM media_segment \
             WHERE item_id = ?1 AND deleted = 0 ORDER BY start_ms, rowid",
        )
        .db()?;
    let rows = stmt
        .query_map([idb(&item)], |r| {
            Ok((
                get_id(r, 0)?,
                get_id(r, 1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, item_id, kind, start_ms, end_ms, source, conf)| {
            Some(MediaSegment {
                id,
                item_id,
                kind: SegmentKind::parse(&kind)?,
                start_ms,
                end_ms,
                source: SegmentSource::parse(&source)?,
                confidence: u8::try_from(conf.clamp(0, 100)).unwrap_or(0),
            })
        })
        .collect())
}

pub fn replace(
    tx: &mut Tx<'_>,
    item: engine_domain::Id,
    source: SegmentSource,
    rule_version: u32,
    segs: &[MediaSegment],
    now: i64,
) -> Result<()> {
    let c = tx.conn();
    c.execute(
        "DELETE FROM media_segment WHERE item_id = ?1 AND source = ?2",
        params![idb(&item), source.as_str()],
    )
    .db()?;
    for s in segs {
        c.execute(
            "INSERT INTO media_segment(id, item_id, kind, start_ms, end_ms, source, confidence, rule_version) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                idb(&s.id),
                idb(&item),
                s.kind.as_str(),
                s.start_ms,
                s.end_ms,
                source.as_str(),
                i64::from(s.confidence),
                i64::from(rule_version)
            ],
        )
        .db()?;
    }
    c.execute(
        "INSERT INTO media_segment_run(item_id, source, rule_version, at) VALUES (?1,?2,?3,?4) \
         ON CONFLICT(item_id, source) DO UPDATE SET rule_version = excluded.rule_version, at = excluded.at",
        params![idb(&item), source.as_str(), i64::from(rule_version), now],
    )
    .db()?;
    tx.touch_item(item);
    Ok(())
}

pub fn rule_version(c: &Connection, item: engine_domain::Id, source: SegmentSource) -> Result<u32> {
    let v: Option<i64> = c
        .query_row(
            "SELECT rule_version FROM media_segment_run WHERE item_id = ?1 AND source = ?2",
            params![idb(&item), source.as_str()],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    Ok(v.and_then(|v| u32::try_from(v).ok()).unwrap_or(0))
}
