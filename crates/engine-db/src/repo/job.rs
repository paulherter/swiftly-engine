use engine_domain::{EngineError, Id, JobKind, JobRow, JobSpec, JobState, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::sql::{DbResult, get_id, get_json, idb, to_json};
use crate::sync::Tx;

/// After so many attempts a job ends as failed.
pub const MAX_ATTEMPTS: i64 = 5;
/// A failed media job (trickplay, segments) is not queued again for this long; the enqueue pass
/// runs every few minutes and a broken file would otherwise burn ffmpeg forever.
const FAILED_COOLDOWN_MS: i64 = 24 * 3600 * 1000;

macro_rules! cols {
    () => {
        "id, kind, key, priority, payload, not_before, state, attempts, leased_until, progress, error, created_at, finished_at"
    };
}

fn text<T: serde::de::DeserializeOwned>(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<T> {
    let s: String = r.get(idx)?;
    serde_json::from_value(serde_json::Value::String(s)).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<JobRow> {
    Ok(JobRow {
        id: get_id(r, 0)?,
        spec: JobSpec {
            kind: text::<JobKind>(r, 1)?,
            key: r.get(2)?,
            priority: u8::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
            payload: get_json(r, 4)?,
            not_before: r.get(5)?,
        },
        state: text::<JobState>(r, 6)?,
        attempts: u32::try_from(r.get::<_, i64>(7)?).unwrap_or(0),
        leased_until: r.get(8)?,
        progress: get_json(r, 9)?,
        error: r.get(10)?,
        created_at: r.get(11)?,
        finished_at: r.get(12)?,
    })
}

fn state_text(s: JobState) -> &'static str {
    match s {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Done => "done",
        JobState::Failed => "failed",
    }
}

pub fn get(c: &Connection, id: Id) -> Result<Option<JobRow>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM job WHERE id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()
}

pub fn enqueue(tx: &mut Tx<'_>, spec: &JobSpec, now: i64) -> Result<Id> {
    let c = tx.conn();
    let existing: Option<(Id, String, Option<i64>)> = c
        .query_row(
            "SELECT id, state, finished_at FROM job WHERE kind = ?1 AND key = ?2",
            params![spec.kind.as_str(), spec.key],
            |r| Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .db()?;
    if let Some((id, state, finished)) = existing {
        let media = matches!(
            spec.kind,
            JobKind::Trickplay
                | JobKind::Segments
                | JobKind::Subtitles
                | JobKind::Keyframes
                | JobKind::Optimize
        );
        if media
            && state == "failed"
            && finished.is_some_and(|t| now.saturating_sub(t) < FAILED_COOLDOWN_MS)
        {
            return Ok(id);
        }
        if state == "queued" || state == "running" {
            c.execute(
                "UPDATE job SET priority = MAX(priority, ?1) WHERE id = ?2",
                params![i64::from(spec.priority), idb(&id)],
            )
            .db()?;
        } else {
            c.execute(
                "UPDATE job SET priority = ?1, payload = ?2, not_before = ?3, state = 'queued', attempts = 0, \
                 leased_until = NULL, error = NULL, finished_at = NULL WHERE id = ?4",
                params![i64::from(spec.priority), to_json(&spec.payload)?, spec.not_before, idb(&id)],
            )
            .db()?;
        }
        return Ok(id);
    }
    let id = new_id();
    c.execute(
        "INSERT INTO job(id, kind, key, priority, state, attempts, not_before, payload, progress, created_at) \
         VALUES (?1, ?2, ?3, ?4, 'queued', 0, ?5, ?6, 'null', ?7)",
        params![
            idb(&id),
            spec.kind.as_str(),
            spec.key,
            i64::from(spec.priority),
            spec.not_before,
            to_json(&spec.payload)?,
            now
        ],
    )
    .db()?;
    Ok(id)
}

pub fn claim(tx: &mut Tx<'_>, kind: JobKind, now: i64, lease_ms: i64) -> Result<Option<JobRow>> {
    let c = tx.conn();
    let next: Option<Id> = c
        .query_row(
            "SELECT id FROM job WHERE state = 'queued' AND kind = ?1 AND (not_before IS NULL OR not_before <= ?2) \
             ORDER BY priority DESC, created_at ASC, rowid ASC LIMIT 1",
            params![kind.as_str(), now],
            |r| get_id(r, 0),
        )
        .optional()
        .db()?;
    let Some(id) = next else { return Ok(None) };
    c.execute(
        "UPDATE job SET state = 'running', attempts = attempts + 1, leased_until = ?1 WHERE id = ?2",
        params![now.saturating_add(lease_ms), idb(&id)],
    )
    .db()?;
    get(c, id)
}

pub fn heartbeat(tx: &mut Tx<'_>, id: Id, now: i64, lease_ms: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE job SET leased_until = ?1 WHERE id = ?2",
            params![now.saturating_add(lease_ms), idb(&id)],
        )
        .db()?;
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

pub fn complete(tx: &mut Tx<'_>, id: Id, now: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE job SET state = 'done', leased_until = NULL, finished_at = ?1 WHERE id = ?2",
            params![now, idb(&id)],
        )
        .db()?;
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

pub fn fail(tx: &mut Tx<'_>, id: Id, error: &str, now: i64) -> Result<()> {
    let attempts: i64 = tx
        .conn()
        .query_row("SELECT attempts FROM job WHERE id = ?1", [idb(&id)], |r| {
            r.get(0)
        })
        .db()?;
    let n = if attempts >= MAX_ATTEMPTS {
        tx.conn()
            .execute(
                "UPDATE job SET state = 'failed', error = ?1, leased_until = NULL, finished_at = ?2 WHERE id = ?3",
                params![error, now, idb(&id)],
            )
            .db()?
    } else {
        tx.conn()
            .execute(
                "UPDATE job SET state = 'queued', error = ?1, leased_until = NULL WHERE id = ?2",
                params![error, idb(&id)],
            )
            .db()?
    };
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

/// See `JobRepo::put_back`.
pub fn put_back(tx: &mut Tx<'_>, id: Id, error: &str, not_before: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE job SET state = 'queued', attempts = MAX(attempts - 1, 0), error = ?1, not_before = ?2, \
             leased_until = NULL WHERE id = ?3",
            params![error, not_before, idb(&id)],
        )
        .db()?;
    if n == 0 {
        Err(EngineError::NotFound)
    } else {
        Ok(())
    }
}

pub fn requeue_expired(tx: &mut Tx<'_>, now: i64) -> Result<u32> {
    let n = tx
        .conn()
        .execute(
            "UPDATE job SET state = 'queued', leased_until = NULL WHERE state = 'running' AND leased_until < ?1",
            [now],
        )
        .db()?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

#[allow(dead_code)]
pub(crate) fn _state_text(s: JobState) -> &'static str {
    state_text(s)
}
