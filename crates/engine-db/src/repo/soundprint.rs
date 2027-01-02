//! What songs sound like (migration 0076). Static SQL, bound values only.

use std::collections::HashMap;

use engine_domain::soundprint::{
    DIMS, GENRES, SOUND_RETRY_MS, Sound, SoundCounts, SoundRow, SoundTodo, VERSION, title_number,
};
use engine_domain::{Id, Result};
use rusqlite::{Connection, params};

use crate::sql::{DbResult, get_id, idb};
use crate::sync::Tx;

/// Song files nobody described yet, or in an older way, or that failed some time ago.
const WAITING: &str = "FROM file f JOIN item i ON i.id = f.item_id AND i.kind = 'track' \
     LEFT JOIN track_sound s ON s.file_id = f.id AND s.version = ?2 \
     WHERE f.missing_since IS NULL AND f.unreadable_since IS NULL \
       AND (s.file_id IS NULL OR (s.sound IS NULL AND s.measured_at < ?1))";

pub fn todo(c: &Connection, now: i64, limit: u32) -> Result<Vec<SoundTodo>> {
    let mut st = c
        .prepare_cached(&format!(
            // lint-security: allow SEC-55 (fixed SQL text, bound values only)
            "SELECT f.id, COALESCE((SELECT duration_ms FROM media_info WHERE file_id = f.id), i.runtime_ms) \
             {WAITING} ORDER BY f.id LIMIT ?3"
        ))
        .db()?;
    let rows = st
        .query_map(params![now - SOUND_RETRY_MS, VERSION, limit], |r| {
            Ok(SoundTodo {
                file: get_id(r, 0)?,
                duration_ms: r.get(1)?,
            })
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

pub fn save(tx: &mut Tx<'_>, file: Id, sound: Option<&Sound>, now: i64) -> Result<()> {
    let bytes: Option<Vec<u8>> = sound.map(|s| s.iter().flat_map(|x| x.to_le_bytes()).collect());
    tx.conn()
        .execute(
            "INSERT INTO track_sound(file_id, version, sound, measured_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(file_id) DO UPDATE SET version = excluded.version, sound = excluded.sound, \
             measured_at = excluded.measured_at",
            params![idb(&file), VERSION, bytes, now],
        )
        .db()?;
    Ok(())
}

pub fn counts(c: &Connection, now: i64) -> Result<SoundCounts> {
    let described = c
        .query_row(
            "SELECT COUNT(*) FROM track_sound WHERE version = ?1 AND sound IS NOT NULL",
            [VERSION],
            |r| r.get(0),
        )
        .db()?;
    let waiting = c
        .query_row(
            // lint-security: allow SEC-55 (fixed SQL text, bound values only)
            &format!("SELECT COUNT(*) {WAITING}"),
            params![now - SOUND_RETRY_MS, VERSION],
            |r| r.get(0),
        )
        .db()?;
    Ok(SoundCounts { described, waiting })
}

/// (newest song revision, songs, descriptions).
pub fn stamp(c: &Connection) -> Result<(i64, i64, i64)> {
    c.query_row(
        "SELECT COALESCE(MAX(rev), 0), COUNT(*), (SELECT COUNT(*) FROM track_sound) \
         FROM item WHERE kind = 'track'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .db()
}

fn read(bytes: &[u8]) -> Option<Sound> {
    let (numbers, rest) = bytes.as_chunks::<4>();
    let out: Sound = numbers
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect::<Vec<_>>()
        .try_into()
        .ok()?;
    (rest.is_empty() && out.iter().all(|x| x.is_finite())).then_some(out)
}

pub fn songs(c: &Connection) -> Result<Vec<SoundRow>> {
    // Genres by number; a song without any takes those of its album, then of its artist.
    let mut numbers: HashMap<String, u16> = HashMap::new();
    let mut genres: HashMap<Id, [u16; GENRES]> = HashMap::new();
    let mut st = c
        .prepare_cached(
            "SELECT v.item_id, lower(trim(v.value)) FROM item_value v JOIN item i ON i.id = v.item_id \
             AND i.kind IN ('track', 'album', 'artist') WHERE v.kind = 'genre'",
        )
        .db()?;
    let mut rows = st.query([]).db()?;
    while let Some(r) = rows.next().db()? {
        let (id, name): (Id, String) = (get_id(r, 0).db()?, r.get(1).db()?);
        let Ok(next) = u16::try_from(numbers.len() + 1) else {
            break;
        };
        let n = *numbers.entry(name).or_insert(next);
        let list = genres.entry(id).or_default();
        if let Some(free) = list.iter_mut().find(|g| **g == 0) {
            *free = n;
        }
    }
    drop(rows);
    let id_or_none = |r: &rusqlite::Row<'_>, i: usize| -> rusqlite::Result<Option<Id>> {
        let v: Option<Vec<u8>> = r.get(i)?;
        Ok(v.and_then(|v| <[u8; 16]>::try_from(v).ok())
            .map(Id::from_bytes))
    };
    let mut st = c
        .prepare_cached(
            "SELECT t.id, al.id, al.parent_id, COALESCE(t.year, al.year), s.sound, t.title \
             FROM item t JOIN file f ON f.item_id = t.id AND f.missing_since IS NULL \
             LEFT JOIN item al ON al.id = t.parent_id \
             LEFT JOIN track_sound s ON s.file_id = f.id AND s.version = ?1 \
             WHERE t.kind = 'track' AND t.missing_since IS NULL",
        )
        .db()?;
    let rows = st
        .query_map([VERSION], |r| {
            let (track, album, artist) = (get_id(r, 0)?, id_or_none(r, 1)?, id_or_none(r, 2)?);
            let own = [Some(track), album, artist]
                .into_iter()
                .flatten()
                .find_map(|i| genres.get(&i));
            Ok(SoundRow {
                track,
                album,
                artist,
                title: title_number(r.get_ref(5)?.as_str()?),
                year: r.get(3)?,
                genres: own.copied().unwrap_or_default(),
                sound: r.get_ref(4)?.as_blob_or_null()?.and_then(read),
            })
        })
        .db()?;
    rows.map(|r| r.db()).collect()
}

const _: () = assert!(DIMS * 4 == 168);
