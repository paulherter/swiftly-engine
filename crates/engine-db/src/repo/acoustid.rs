//! AcoustID results (migration 0040). Static SQL, bound values only.

use engine_domain::acoustid::{
    AcoustCandidate, AcoustCounts, AcoustRow, AcoustState, AcoustTodo, RETRY_MS,
};
use engine_domain::{EngineError, Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

pub fn todo(c: &Connection, now: i64, limit: u32) -> Result<Vec<AcoustTodo>> {
    let mut st = c
        .prepare_cached(
            "SELECT f.item_id, f.id, f.name, m.duration_ms, m.probe_json \
             FROM file f \
             JOIN item i ON i.id = f.item_id AND i.kind = 'track' \
             LEFT JOIN media_info m ON m.file_id = f.id \
             LEFT JOIN acoustid_result a ON a.file_id = f.id \
             WHERE f.missing_since IS NULL AND f.unreadable_since IS NULL \
               AND (a.file_id IS NULL OR (a.state = 'failed' AND a.checked_at < ?1)) \
               AND NOT EXISTS (SELECT 1 FROM provider_ref p WHERE p.item_id = i.id AND p.provider IN ('musicbrainz_track', 'musicbrainz_recording')) \
             ORDER BY f.id LIMIT ?2",
        )
        .db()?;
    let rows = st
        .query_map(params![now - RETRY_MS, limit], |r| {
            Ok(AcoustTodo {
                item_id: get_id(r, 0)?,
                file_id: get_id(r, 1)?,
                file_name: r.get(2)?,
                duration_ms: r.get(3)?,
                probe_json: r.get(4)?,
            })
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn save(tx: &mut Tx<'_>, row: &AcoustRow) -> Result<()> {
    let cand = row.candidate.as_ref();
    tx.conn()
        .execute(
            "INSERT INTO acoustid_result(file_id, item_id, state, score, recording_id, release_id, title, artist, album, checked_at) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) \
             ON CONFLICT(file_id) DO UPDATE SET item_id = excluded.item_id, state = excluded.state, \
               score = excluded.score, recording_id = excluded.recording_id, release_id = excluded.release_id, \
               title = excluded.title, artist = excluded.artist, album = excluded.album, checked_at = excluded.checked_at",
            params![
                idb(&row.file_id),
                idb(&row.item_id),
                row.state.as_str(),
                cand.map(|c| c.score),
                cand.map(|c| c.recording_id.as_str()),
                cand.and_then(|c| c.release_id.as_deref()),
                cand.map(|c| c.title.as_str()),
                cand.map(|c| c.artist.as_str()),
                cand.and_then(|c| c.album.as_deref()),
                row.checked_at
            ],
        )
        .db()?;
    if matches!(row.state, AcoustState::Matched | AcoustState::Accepted)
        && let Some(c) = cand
    {
        apply_ids(tx, row.item_id, c, row.checked_at)?;
    }
    Ok(())
}

/// The ids go in as provider refs, only where the item has none (never overrides a tag id).
fn apply_ids(tx: &mut Tx<'_>, item: Id, c: &AcoustCandidate, at: i64) -> Result<()> {
    let put = |provider: &str, id: &str| -> Result<()> {
        tx.conn()
            .execute(
                "INSERT INTO provider_ref(item_id, provider, external_id, confidence, fetched_at) \
                 VALUES (?1,?2,?3,?4,?5) ON CONFLICT(item_id, provider) DO NOTHING",
                params![idb(&item), provider, id, c.score, at],
            )
            .db()
            .map(|_| ())
    };
    put("musicbrainz_track", &c.recording_id)?;
    put("musicbrainz_recording", &c.recording_id)?;
    if let Some(r) = &c.release_id {
        put("musicbrainz_album", r)?;
    }
    Ok(())
}

pub fn counts(c: &Connection) -> Result<AcoustCounts> {
    let mut st = c
        .prepare_cached("SELECT state, COUNT(*) FROM acoustid_result GROUP BY state")
        .db()?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))
        .db()?;
    let mut out = AcoustCounts::default();
    for r in rows {
        let (s, n) = r.db()?;
        match AcoustState::parse(&s) {
            Some(AcoustState::Matched) => out.matched = n,
            Some(AcoustState::Accepted) => out.accepted = n,
            Some(AcoustState::Unsure) => out.unsure = n,
            Some(AcoustState::NoMatch) => out.no_match = n,
            Some(AcoustState::Failed) => out.failed = n,
            Some(AcoustState::Skipped) => out.skipped = n,
            None => {}
        }
    }
    Ok(out)
}

pub fn unsure(c: &Connection, limit: u32) -> Result<Vec<AcoustRow>> {
    let mut st = c
        .prepare_cached(
            "SELECT a.file_id, a.item_id, a.score, a.recording_id, a.release_id, a.title, a.artist, a.album, \
                    a.checked_at, f.name \
             FROM acoustid_result a JOIN file f ON f.id = a.file_id \
             WHERE a.state = 'unsure' ORDER BY a.score DESC, a.file_id LIMIT ?1",
        )
        .db()?;
    let rows = st
        .query_map([limit], |r| {
            Ok(AcoustRow {
                file_id: get_id(r, 0)?,
                item_id: get_id(r, 1)?,
                state: AcoustState::Unsure,
                candidate: Some(AcoustCandidate {
                    score: r.get(2)?,
                    recording_id: r.get(3)?,
                    release_id: r.get(4)?,
                    title: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    artist: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    album: r.get(7)?,
                }),
                checked_at: r.get(8)?,
                file_name: r.get(9)?,
            })
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn accept(tx: &mut Tx<'_>, file_id: Id, now: i64) -> Result<bool> {
    let cand = tx
        .conn()
        .query_row(
            "SELECT item_id, score, recording_id, release_id, title, artist, album \
             FROM acoustid_result WHERE file_id = ?1 AND state = 'unsure'",
            [idb(&file_id)],
            |r| {
                Ok((
                    get_id(r, 0)?,
                    AcoustCandidate {
                        score: r.get(1)?,
                        recording_id: r.get(2)?,
                        release_id: r.get(3)?,
                        title: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        artist: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        album: r.get(6)?,
                    },
                ))
            },
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(EngineError::Db(e.to_string())),
        })?;
    let Some((item, c)) = cand else {
        return Ok(false);
    };
    tx.conn()
        .execute(
            "UPDATE acoustid_result SET state = 'accepted', checked_at = ?2 WHERE file_id = ?1",
            params![idb(&file_id), now],
        )
        .db()?;
    apply_ids(tx, item, &c, now)?;
    Ok(true)
}
