//! Requests, Arr services and the availability query (M7). Static SQL, bound values only.

use std::collections::{BTreeMap, BTreeSet};

use engine_domain::requests::{
    ArrExtras, ArrKind, ArrService, BlockEntry, Request, RequestFilter, RequestKind, RequestSeason,
    RequestState, SeasonHave, WatchTitle,
};
use engine_domain::{EngineError, Id, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::sql::{DbResult, get_enum, get_id, get_opt_id, idb};
use crate::sync::Tx;

fn tags_json(t: &[i64]) -> String {
    serde_json::to_string(t).unwrap_or_else(|_| "[]".into())
}

fn tags_parse(s: &str) -> Vec<i64> {
    serde_json::from_str(s).unwrap_or_default()
}

macro_rules! req_cols {
    () => {
        "id, user_id, media_kind, is_4k, tmdb_id, tvdb_id, title, year, poster, state, approved_by, \
    arr_service_id, arr_id, profile_id, root_folder, tags, series_type, progress, created_at, updated_at, error, \
    (SELECT language_profile_id FROM request_language_profile WHERE request_id = request.id)"
    };
}

/// The column list of an INSERT (the language profile lives in a side table, see 0034).
macro_rules! req_insert_cols {
    () => {
        "id, user_id, media_kind, is_4k, tmdb_id, tvdb_id, title, year, poster, state, approved_by, \
    arr_service_id, arr_id, profile_id, root_folder, tags, series_type, progress, created_at, updated_at, error"
    };
}

fn write_language(tx: &mut Tx<'_>, r: &Request) -> Result<()> {
    match r.language_profile_id {
        Some(l) => tx.conn().execute(
            "INSERT OR REPLACE INTO request_language_profile(request_id, language_profile_id) VALUES (?1,?2)",
            params![idb(&r.id), l],
        ),
        None => tx.conn().execute(
            "DELETE FROM request_language_profile WHERE request_id = ?1",
            [idb(&r.id)],
        ),
    }
    .db()?;
    Ok(())
}

fn row_request(r: &rusqlite::Row<'_>) -> rusqlite::Result<Request> {
    let opt_id = |i: usize| -> rusqlite::Result<Option<Id>> {
        let v: Option<Vec<u8>> = r.get(i)?;
        Ok(v.and_then(|b| <[u8; 16]>::try_from(b.as_slice()).ok())
            .map(Id::from_bytes))
    };
    Ok(Request {
        id: get_id(r, 0)?,
        user_id: get_id(r, 1)?,
        kind: get_enum::<RequestKind>(r, 2)?,
        is_4k: r.get::<_, i64>(3)? != 0,
        tmdb_id: r.get(4)?,
        tvdb_id: r.get(5)?,
        title: r.get(6)?,
        year: r.get(7)?,
        poster: r.get(8)?,
        state: get_enum::<RequestState>(r, 9)?,
        approved_by: opt_id(10)?,
        arr_service_id: opt_id(11)?,
        arr_id: r.get(12)?,
        profile_id: r.get(13)?,
        root_folder: r.get(14)?,
        tags: tags_parse(&r.get::<_, String>(15)?),
        series_type: r.get(16)?,
        progress: r.get::<_, Option<i64>>(17)?.map(|p| p.clamp(0, 100) as u8),
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
        error: r.get(20)?,
        language_profile_id: r.get(21)?,
        seasons: Vec::new(),
    })
}

fn load_seasons(c: &Connection, r: &mut Request) -> Result<()> {
    let mut stmt = c
        .prepare_cached(
            "SELECT season, state, episodes FROM request_season WHERE request_id = ?1 ORDER BY season",
        )
        .db()?;
    r.seasons = stmt
        .query_map([idb(&r.id)], |row| {
            Ok(RequestSeason {
                season: row.get::<_, i64>(0)?.max(0) as u32,
                state: get_enum::<RequestState>(row, 1)?,
                episodes: row.get::<_, i64>(2)?.max(0) as u32,
            })
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    Ok(())
}

fn query(c: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Request>> {
    let mut stmt = c.prepare_cached(sql).db()?;
    let mut rows: Vec<Request> = stmt
        .query_map(args, row_request)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    for r in &mut rows {
        load_seasons(c, r)?;
    }
    Ok(rows)
}

fn write_seasons(tx: &mut Tx<'_>, r: &Request) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM request_season WHERE request_id = ?1",
            [idb(&r.id)],
        )
        .db()?;
    for s in &r.seasons {
        tx.conn()
            .execute(
                "INSERT INTO request_season(request_id, season, state, episodes) VALUES (?1,?2,?3,?4)",
                params![idb(&r.id), s.season, s.state.as_str(), s.episodes],
            )
            .db()?;
    }
    Ok(())
}

pub fn request_insert(tx: &mut Tx<'_>, r: &Request) -> Result<()> {
    tx.conn()
        .execute(
            concat!("INSERT INTO request(", req_insert_cols!(), ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)"),
            params![
                idb(&r.id), idb(&r.user_id), r.kind.as_str(), r.is_4k, r.tmdb_id, r.tvdb_id, r.title, r.year, r.poster,
                r.state.as_str(), r.approved_by.as_ref().map(|i| idb(i).to_vec()),
                r.arr_service_id.as_ref().map(|i| idb(i).to_vec()), r.arr_id, r.profile_id, r.root_folder,
                tags_json(&r.tags), r.series_type, r.progress, r.created_at, r.updated_at, r.error
            ],
        )
        .db()?;
    write_language(tx, r)?;
    write_seasons(tx, r)
}

pub fn request_update(tx: &mut Tx<'_>, r: &Request) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE request SET state=?2, approved_by=?3, arr_service_id=?4, arr_id=?5, profile_id=?6, root_folder=?7, \
             tags=?8, series_type=?9, progress=?10, updated_at=?11, error=?12, poster=?13 WHERE id=?1",
            params![
                idb(&r.id), r.state.as_str(), r.approved_by.as_ref().map(|i| idb(i).to_vec()),
                r.arr_service_id.as_ref().map(|i| idb(i).to_vec()), r.arr_id, r.profile_id, r.root_folder,
                tags_json(&r.tags), r.series_type, r.progress, r.updated_at, r.error, r.poster
            ],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    write_language(tx, r)?;
    write_seasons(tx, r)
}

/// Compare-and-set: writes only while the stored state is still `expected`.
pub fn request_update_if_state(
    tx: &mut Tx<'_>,
    r: &Request,
    expected: RequestState,
) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE request SET state=?2, approved_by=?3, arr_service_id=?4, arr_id=?5, profile_id=?6, root_folder=?7, \
             tags=?8, series_type=?9, progress=?10, updated_at=?11, error=?12, poster=?13 WHERE id=?1 AND state=?14",
            params![
                idb(&r.id), r.state.as_str(), r.approved_by.as_ref().map(|i| idb(i).to_vec()),
                r.arr_service_id.as_ref().map(|i| idb(i).to_vec()), r.arr_id, r.profile_id, r.root_folder,
                tags_json(&r.tags), r.series_type, r.progress, r.updated_at, r.error, r.poster,
                expected.as_str()
            ],
        )
        .db()?;
    if n == 0 {
        return Ok(false);
    }
    write_language(tx, r)?;
    write_seasons(tx, r)?;
    Ok(true)
}

/// Only progress and the time; never another column, so a late poll can not undo a decision.
pub fn request_set_progress(
    tx: &mut Tx<'_>,
    id: Id,
    progress: Option<u8>,
    updated_at: i64,
) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE request SET progress=?2, updated_at=?3 WHERE id=?1 AND state IN ('processing','partially_available')",
            params![idb(&id), progress, updated_at],
        )
        .db()?;
    Ok(n > 0)
}

/// Check and insert in one write transaction. A movie clashes with any active request for the
/// same title and quality; a series only when all its seasons are already requested.
pub fn request_insert_unique(tx: &mut Tx<'_>, r: &Request) -> Result<Option<Request>> {
    // Several partial series requests can be active at once: their seasons count together.
    let active = request_find_active_all(tx.conn(), r.kind, r.tmdb_id.unwrap_or(0), r.is_4k)?;
    if let Some(newest) = active.first() {
        let clash = r.kind == RequestKind::Movie
            || r.seasons.is_empty()
            || r.seasons.iter().all(|s| {
                active
                    .iter()
                    .any(|old| old.seasons.iter().any(|o| o.season == s.season))
            });
        if clash {
            return Ok(Some(newest.clone()));
        }
    }
    request_insert(tx, r)?;
    Ok(None)
}

pub fn request_get(c: &Connection, id: Id) -> Result<Request> {
    query(
        c,
        concat!("SELECT ", req_cols!(), " FROM request WHERE id = ?1"),
        &[&idb(&id)],
    )?
    .into_iter()
    .next()
    .ok_or(EngineError::NotFound)
}

pub fn request_hand_over(
    tx: &mut Tx<'_>,
    id: Id,
    user: Id,
    seasons: &[u32],
    expected: RequestState,
    now: i64,
) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "UPDATE request SET user_id=?2, updated_at=?3 WHERE id=?1 AND state=?4",
            params![idb(&id), idb(&user), now, expected.as_str()],
        )
        .db()?;
    if n == 0 {
        return Ok(false);
    }
    let mut r = request_get(tx.conn(), id)?;
    r.seasons.retain(|s| seasons.contains(&s.season));
    write_seasons(tx, &r)?;
    Ok(true)
}

pub fn request_delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM request_season WHERE request_id = ?1",
            [idb(&id)],
        )
        .db()?;
    tx.conn()
        .execute("DELETE FROM request WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}

pub fn request_delete_if_state(tx: &mut Tx<'_>, id: Id, expected: RequestState) -> Result<bool> {
    let there: bool = tx
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM request WHERE id = ?1 AND state = ?2)",
            params![idb(&id), expected.as_str()],
            |r| r.get(0),
        )
        .db()?;
    if there {
        request_delete(tx, id)?;
    }
    Ok(there)
}

pub fn request_list(c: &Connection, f: &RequestFilter) -> Result<Vec<Request>> {
    let user: Option<Vec<u8>> = f.user.as_ref().map(|u| idb(u).to_vec());
    let state: Option<&str> = f.state.map(RequestState::as_str);
    let limit = i64::from(if f.limit == 0 { 50 } else { f.limit.min(200) });
    query(
        c,
        concat!(
            "SELECT ",
            req_cols!(),
            " FROM request WHERE (?1 IS NULL OR user_id = ?1) AND (?2 IS NULL OR state = ?2) ORDER BY created_at DESC, rowid DESC LIMIT ?3 OFFSET ?4"
        ),
        &[&user, &state, &limit, &i64::from(f.offset)],
    )
}

pub fn request_with_states(c: &Connection, states: &[RequestState]) -> Result<Vec<Request>> {
    let mut all = Vec::new();
    for s in states {
        all.extend(query(
            c,
            concat!(
                "SELECT ",
                req_cols!(),
                " FROM request WHERE state = ?1 ORDER BY created_at"
            ),
            &[&s.as_str()],
        )?);
    }
    Ok(all)
}

pub fn request_find_active(
    c: &Connection,
    kind: RequestKind,
    tmdb_id: i64,
    is_4k: bool,
) -> Result<Option<Request>> {
    Ok(query(
        c,
        concat!("SELECT ", req_cols!(), " FROM request WHERE media_kind = ?1 AND tmdb_id = ?2 AND is_4k = ?3 AND state NOT IN ('declined','failed') ORDER BY created_at DESC LIMIT 1"),
        &[&kind.as_str(), &tmdb_id, &i64::from(is_4k)],
    )?
    .into_iter()
    .next())
}

/// Every active request for the title and quality, newest first.
pub fn request_find_active_all(
    c: &Connection,
    kind: RequestKind,
    tmdb_id: i64,
    is_4k: bool,
) -> Result<Vec<Request>> {
    query(
        c,
        concat!(
            "SELECT ",
            req_cols!(),
            " FROM request WHERE media_kind = ?1 AND tmdb_id = ?2 AND is_4k = ?3 AND state NOT IN ('declined','failed') ORDER BY created_at DESC"
        ),
        &[&kind.as_str(), &tmdb_id, &i64::from(is_4k)],
    )
}

pub fn request_count_since(c: &Connection, user: Id, kind: RequestKind, since: i64) -> Result<u32> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM request WHERE user_id = ?1 AND media_kind = ?2 AND created_at >= ?3 AND state != 'declined'",
            params![idb(&user), kind.as_str(), since],
            |r| r.get(0),
        )
        .db()?;
    Ok(n.max(0) as u32)
}

pub fn request_count_seasons_since(c: &Connection, user: Id, since: i64) -> Result<u32> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM request_season s JOIN request r ON r.id = s.request_id \
             WHERE r.user_id = ?1 AND r.media_kind = 'tv' AND r.created_at >= ?2 AND r.state != 'declined'",
            params![idb(&user), since],
            |r| r.get(0),
        )
        .db()?;
    Ok(n.max(0) as u32)
}

fn row_block(r: &rusqlite::Row<'_>) -> rusqlite::Result<BlockEntry> {
    Ok(BlockEntry {
        id: get_id(r, 0)?,
        kind: get_enum::<RequestKind>(r, 1)?,
        tmdb_id: r.get(2)?,
        tvdb_id: r.get(3)?,
        title: r.get(4)?,
        reason: r.get(5)?,
        created_by: get_id(r, 6)?,
        created_at: r.get(7)?,
    })
}

macro_rules! block_cols {
    () => {
        "id, media_kind, tmdb_id, tvdb_id, title, reason, created_by, created_at"
    };
}

pub fn block_list(c: &Connection) -> Result<Vec<BlockEntry>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            block_cols!(),
            " FROM request_blocklist ORDER BY created_at DESC, id"
        ))
        .db()?;
    st.query_map([], row_block)
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

pub fn block_find(
    c: &Connection,
    kind: RequestKind,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
) -> Result<Option<BlockEntry>> {
    c.query_row(
        concat!(
            "SELECT ",
            block_cols!(),
            " FROM request_blocklist WHERE media_kind = ?1 AND \
             ((tmdb_id IS NOT NULL AND tmdb_id = ?2) OR (tvdb_id IS NOT NULL AND tvdb_id = ?3)) \
             ORDER BY created_at LIMIT 1"
        ),
        params![kind.as_str(), tmdb_id, tvdb_id],
        row_block,
    )
    .optional()
    .db()
}

/// Inserts unless the title is blocked already; then the old entry comes back.
pub fn block_insert(tx: &mut Tx<'_>, e: &BlockEntry) -> Result<Option<BlockEntry>> {
    if let Some(old) = block_find(tx.conn(), e.kind, e.tmdb_id, e.tvdb_id)? {
        return Ok(Some(old));
    }
    tx.conn()
        .execute(
            concat!(
                "INSERT INTO request_blocklist(",
                block_cols!(),
                ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"
            ),
            params![
                idb(&e.id),
                e.kind.as_str(),
                e.tmdb_id,
                e.tvdb_id,
                e.title,
                e.reason,
                idb(&e.created_by),
                e.created_at
            ],
        )
        .db()?;
    Ok(None)
}

pub fn block_delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let n = tx
        .conn()
        .execute("DELETE FROM request_blocklist WHERE id = ?1", [idb(&id)])
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

macro_rules! arr_cols {
    () => {
        "id, kind, name, url, api_key_enc, profile_id, root_folder, is_4k, is_default, tags, series_type, minimum_availability"
    };
}

fn row_arr(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArrService> {
    Ok(ArrService {
        id: get_id(r, 0)?,
        kind: get_enum::<ArrKind>(r, 1)?,
        name: r.get(2)?,
        url: r.get(3)?,
        api_key_enc: r.get(4)?,
        profile_id: r.get(5)?,
        root_folder: r.get(6)?,
        is_4k: r.get::<_, i64>(7)? != 0,
        is_default: r.get::<_, i64>(8)? != 0,
        tags: tags_parse(&r.get::<_, String>(9)?),
        series_type: r.get(10)?,
        minimum_availability: r.get(11)?,
        extras: ArrExtras::default(),
    })
}

/// The extras of one service (stored as JSON in a side table; missing or unreadable = defaults).
fn arr_extras(c: &Connection, id: &Id) -> Result<ArrExtras> {
    let raw: Option<String> = c
        .query_row(
            "SELECT data FROM arr_service_extra WHERE service_id = ?1",
            [idb(id)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    Ok(raw
        .and_then(|d| serde_json::from_str(&d).ok())
        .unwrap_or_default())
}

pub fn arr_list(c: &Connection) -> Result<Vec<ArrService>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            arr_cols!(),
            " FROM arr_service ORDER BY kind, name"
        ))
        .db()?;
    let mut all: Vec<ArrService> = stmt
        .query_map([], row_arr)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    for s in &mut all {
        s.extras = arr_extras(c, &s.id)?;
    }
    Ok(all)
}

pub fn arr_get(c: &Connection, id: Id) -> Result<ArrService> {
    let mut s = c
        .query_row(
            concat!("SELECT ", arr_cols!(), " FROM arr_service WHERE id = ?1"),
            [idb(&id)],
            row_arr,
        )
        .optional()
        .db()?
        .ok_or(EngineError::NotFound)?;
    s.extras = arr_extras(c, &id)?;
    Ok(s)
}

pub fn arr_insert(tx: &mut Tx<'_>, s: &ArrService) -> Result<()> {
    arr_write(tx, s, true)
}

pub fn arr_update(tx: &mut Tx<'_>, s: &ArrService) -> Result<()> {
    arr_write(tx, s, false)
}

fn arr_write(tx: &mut Tx<'_>, s: &ArrService, insert: bool) -> Result<()> {
    if s.is_default {
        // One default per kind and 4K flag.
        tx.conn()
            .execute(
                "UPDATE arr_service SET is_default = 0 WHERE kind = ?1 AND is_4k = ?2 AND id != ?3",
                params![s.kind.as_str(), s.is_4k, idb(&s.id)],
            )
            .db()?;
    }
    let sql: &str = if insert {
        concat!(
            "INSERT INTO arr_service(",
            arr_cols!(),
            ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)"
        )
    } else {
        "UPDATE arr_service SET kind=?2, name=?3, url=?4, api_key_enc=?5, profile_id=?6, root_folder=?7, is_4k=?8, \
         is_default=?9, tags=?10, series_type=?11, minimum_availability=?12 WHERE id=?1"
    };
    let n = tx
        .conn()
        .execute(
            sql,
            params![
                idb(&s.id),
                s.kind.as_str(),
                s.name,
                s.url,
                s.api_key_enc,
                s.profile_id,
                s.root_folder,
                s.is_4k,
                s.is_default,
                tags_json(&s.tags),
                s.series_type,
                s.minimum_availability
            ],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    let data = serde_json::to_string(&s.extras).map_err(|e| EngineError::Db(e.to_string()))?;
    tx.conn()
        .execute(
            "INSERT OR REPLACE INTO arr_service_extra(service_id, data) VALUES (?1, ?2)",
            params![idb(&s.id), data],
        )
        .db()?;
    Ok(())
}

pub fn arr_delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    tx.conn()
        .execute(
            "DELETE FROM arr_service_extra WHERE service_id = ?1",
            [idb(&id)],
        )
        .db()?;
    tx.conn()
        .execute("DELETE FROM arr_service WHERE id = ?1", [idb(&id)])
        .db()?;
    Ok(())
}

/// Which files count. The limits of 4K are those of `engine_domain::model::Resolution::of`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    Any = 0,
    Uhd = 1,
    /// Not 4K. A file that was not read yet counts unless a name speaks for 4K.
    Hd = 2,
    /// Not 4K, and read.
    HdRead = 3,
}

/// `AND` part for a file `f`; ?N is a [`Picture`]. A name speaks for 4K (`2160p`, `UHD`, `4K` but
/// not `24K`) in the library, the folder or the file, or the file is in the folder of a 4K server.
macro_rules! of_picture {
    ($n:literal) => {
        concat!(
            " AND CASE WHEN ?",
            $n,
            " = 0 THEN 1 \
             WHEN EXISTS (SELECT 1 FROM media_stream m WHERE m.file_id = f.id AND m.kind = 'video') \
             THEN (?",
            $n,
            " = 1) = EXISTS (SELECT 1 FROM media_stream m WHERE m.file_id = f.id AND m.kind = 'video' \
             AND (m.width >= 3800 OR m.height >= 2100)) \
             ELSE ?",
            $n,
            " = 2 AND NOT EXISTS (SELECT 1 FROM dir d JOIN library l ON l.id = d.library_id \
             WHERE d.id = f.dir_id AND (l.name || '/' || d.path || '/' || f.name LIKE '%2160p%' \
             OR l.name || '/' || d.path || '/' || f.name LIKE '%uhd%' \
             OR '/' || l.name || '/' || d.path || '/' || f.name GLOB '*[^0-9]4[kK]*' \
             OR EXISTS (SELECT 1 FROM arr_service a WHERE a.is_4k = 1 AND rtrim(a.root_folder, '/') <> '' \
             AND instr(d.path || '/', rtrim(a.root_folder, '/') || '/') = 1 \
             AND NOT EXISTS (SELECT 1 FROM arr_service h WHERE h.is_4k = 0 \
             AND rtrim(h.root_folder, '/') = rtrim(a.root_folder, '/'))))) END"
        )
    };
}

/// A movie with a live file of this picture.
pub fn movie_in_library(c: &Connection, tmdb_id: i64, picture: Picture) -> Result<bool> {
    let n: i64 = c
        .query_row(
            concat!(
                "SELECT COUNT(*) FROM provider_ref p JOIN item i ON i.id = p.item_id \
                 WHERE p.provider = 'tmdb' AND p.external_id = ?1 AND i.kind = 'movie' AND i.missing_since IS NULL \
                 AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL",
                of_picture!("2"),
                ")"
            ),
            params![tmdb_id.to_string(), picture as i64],
            |r| r.get(0),
        )
        .db()?;
    Ok(n > 0)
}

/// The live library item (movie or series) that carries this TMDB id, oldest first.
pub fn library_item(c: &Connection, kind: RequestKind, tmdb_id: i64) -> Result<Option<Id>> {
    Ok(library_items(c, kind, tmdb_id)?.into_iter().next())
}

/// All live library items (movies or series) that carry this TMDB id, oldest first.
pub fn library_items(c: &Connection, kind: RequestKind, tmdb_id: i64) -> Result<Vec<Id>> {
    let item_kind = match kind {
        RequestKind::Movie => "movie",
        RequestKind::Tv => "series",
    };
    let mut stmt = c
        .prepare_cached(
            "SELECT i.id FROM provider_ref p JOIN item i ON i.id = p.item_id \
             WHERE p.provider = 'tmdb' AND p.external_id = ?1 AND i.kind = ?2 AND i.missing_since IS NULL \
             ORDER BY i.added_at, i.rowid",
        )
        .db()?;
    stmt.query_map(params![tmdb_id.to_string(), item_kind], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn series_seasons(
    c: &Connection,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    picture: Picture,
) -> Result<Option<Vec<SeasonHave>>> {
    let (tmdb, tvdb) = (
        tmdb_id.map(|v| v.to_string()),
        tvdb_id.map(|v| v.to_string()),
    );
    let series: Vec<Vec<u8>> = {
        let mut stmt = c
            .prepare_cached(
                "SELECT DISTINCT i.id FROM provider_ref p JOIN item i ON i.id = p.item_id \
                 WHERE i.kind = 'series' AND i.missing_since IS NULL AND \
                 ((p.provider = 'tmdb' AND p.external_id = ?1) OR (p.provider = 'tvdb' AND p.external_id = ?2))",
            )
            .db()?;
        stmt.query_map(params![tmdb, tvdb], |r| r.get(0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    if series.is_empty() {
        return Ok(None);
    }
    // By number, not by item: the same show in two libraries (HD and 4K) has each episode twice, and
    // one file can hold several. An episode without a number counts as itself.
    let mut have: BTreeMap<u32, BTreeSet<(i64, Vec<u8>)>> = BTreeMap::new();
    let mut stmt = c
        .prepare_cached(
            concat!(
                "SELECT e.season_number, e.number, e.end_number, i.id FROM item i \
                 JOIN episode e ON e.item_id = i.id JOIN item s ON s.id = i.parent_id \
                 WHERE s.parent_id = ?1 AND i.kind = 'episode' AND i.missing_since IS NULL AND e.season_number IS NOT NULL \
                 AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL",
                of_picture!("2"),
                ")"
            ),
        )
        .db()?;
    for id in &series {
        let rows: Vec<EpisodeNumbers> = stmt
            .query_map(params![id, picture as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        for (season, from, to, item) in rows {
            let set = have.entry(season.max(0) as u32).or_default();
            match from {
                Some(n) => {
                    let last = to.unwrap_or(n).clamp(n, n.saturating_add(50));
                    set.extend((n..=last).map(|e| (e, Vec::new())));
                }
                None => {
                    set.insert((-1, item));
                }
            }
        }
    }
    Ok(Some(
        have.into_iter()
            .map(|(season, episodes)| SeasonHave {
                season,
                episodes: episodes.len() as u32,
            })
            .collect(),
    ))
}

/// Season, first number, last number, item.
type EpisodeNumbers = (i64, Option<i64>, Option<i64>, Vec<u8>);

macro_rules! watch_cols {
    () => {
        "user_id, media_kind, tmdb_id, title, year, poster, created_at, request_id"
    };
}

fn row_watch(r: &rusqlite::Row<'_>) -> rusqlite::Result<WatchTitle> {
    Ok(WatchTitle {
        user_id: get_id(r, 0)?,
        kind: get_enum::<RequestKind>(r, 1)?,
        tmdb_id: r.get(2)?,
        title: r.get(3)?,
        year: r.get(4)?,
        poster: r.get(5)?,
        created_at: r.get(6)?,
        request_id: get_opt_id(r, 7)?,
    })
}

pub fn title_rating(c: &Connection, kind: RequestKind, tmdb_id: i64) -> Result<Option<String>> {
    c.query_row(
        "SELECT rating FROM title_rating WHERE media_kind = ?1 AND tmdb_id = ?2",
        params![kind.as_str(), tmdb_id],
        |r| r.get(0),
    )
    .optional()
    .db()
}

pub fn set_title_rating(
    tx: &mut Tx<'_>,
    kind: RequestKind,
    tmdb_id: i64,
    rating: &str,
) -> Result<()> {
    tx.conn()
        .execute(
            "INSERT INTO title_rating(media_kind, tmdb_id, rating) VALUES (?1, ?2, ?3)
             ON CONFLICT(media_kind, tmdb_id) DO UPDATE SET rating = excluded.rating",
            params![kind.as_str(), tmdb_id, rating],
        )
        .db()?;
    Ok(())
}

pub fn watch_list(c: &Connection, user: Id) -> Result<Vec<WatchTitle>> {
    let mut st = c
        .prepare_cached(concat!(
            "SELECT ",
            watch_cols!(),
            " FROM watch_title WHERE user_id = ?1 ORDER BY created_at DESC, tmdb_id"
        ))
        .db()?;
    st.query_map([idb(&user)], row_watch)
        .db()?
        .collect::<rusqlite::Result<_>>()
        .db()
}

pub fn watch_get(
    c: &Connection,
    user: Id,
    kind: RequestKind,
    tmdb_id: i64,
) -> Result<Option<WatchTitle>> {
    c.query_row(
        concat!(
            "SELECT ",
            watch_cols!(),
            " FROM watch_title WHERE user_id = ?1 AND media_kind = ?2 AND tmdb_id = ?3"
        ),
        params![idb(&user), kind.as_str(), tmdb_id],
        row_watch,
    )
    .optional()
    .db()
}

pub fn watch_add(tx: &mut Tx<'_>, w: &WatchTitle) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            concat!(
                "INSERT OR IGNORE INTO watch_title(",
                watch_cols!(),
                ") VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"
            ),
            params![
                idb(&w.user_id),
                w.kind.as_str(),
                w.tmdb_id,
                w.title,
                w.year,
                w.poster,
                w.created_at,
                w.request_id.as_ref().map(idb)
            ],
        )
        .db()?;
    Ok(n > 0)
}

pub fn watch_remove(tx: &mut Tx<'_>, user: Id, kind: RequestKind, tmdb_id: i64) -> Result<bool> {
    let n = tx
        .conn()
        .execute(
            "DELETE FROM watch_title WHERE user_id = ?1 AND media_kind = ?2 AND tmdb_id = ?3",
            params![idb(&user), kind.as_str(), tmdb_id],
        )
        .db()?;
    Ok(n > 0)
}

pub fn watch_set_request(
    tx: &mut Tx<'_>,
    user: Id,
    kind: RequestKind,
    tmdb_id: i64,
    request: Id,
) -> Result<()> {
    tx.conn()
        .execute(
            "UPDATE watch_title SET request_id = ?4 WHERE user_id = ?1 AND media_kind = ?2 AND tmdb_id = ?3",
            params![idb(&user), kind.as_str(), tmdb_id, idb(&request)],
        )
        .db()?;
    Ok(())
}

pub fn watch_made_request(c: &Connection, request: Id) -> Result<bool> {
    let n: i64 = c
        .query_row(
            "SELECT COUNT(*) FROM watch_title WHERE request_id = ?1",
            [idb(&request)],
            |r| r.get(0),
        )
        .db()?;
    Ok(n > 0)
}
