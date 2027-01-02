//! The library side of the Swiftly Wish cleanup: who has played a requested title to the end,
//! whether anybody keeps it as a favourite, which files the library has of it, and marking those that
//! are gone. Static SQL, bound values only.

use std::path::Path;

use engine_domain::delete_asks::{MusicTitle, MusicTitleFile};
use engine_domain::requests::{CleanupFacts, LibraryFile, RequestKind};
use engine_domain::{Id, Result};
use rusqlite::{Connection, OptionalExtension, named_params};

use crate::repo::{file, item};
use crate::sql::{DbResult, get_id, get_json, get_opt_id, idb};
use crate::sync::Tx;

/// Content keys of the live movie items with this TMDB id (`:tmdb`).
macro_rules! movie_keys {
    () => {
        "SELECT i.content_key AS content_key FROM provider_ref p JOIN item i ON i.id = p.item_id \
         WHERE p.provider = 'tmdb' AND p.external_id = :tmdb AND i.kind = 'movie' AND i.missing_since IS NULL \
         AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL)"
    };
}

/// The live series items (`:tmdb`, `:tvdb`).
macro_rules! series_ids {
    () => {
        "SELECT i.id FROM item i WHERE i.kind = 'series' AND i.missing_since IS NULL AND i.id IN \
         (SELECT p.item_id FROM provider_ref p WHERE (p.provider = 'tmdb' AND p.external_id = :tmdb) \
          OR (p.provider = 'tvdb' AND p.external_id = :tvdb))"
    };
}

/// Content keys of the live episodes with a live file in the wanted seasons
/// (`:tmdb`, `:tvdb`, `:all` = 1 for every season, `:seasons` = JSON list).
macro_rules! episode_keys {
    () => {
        concat!(
            "SELECT i.content_key AS content_key FROM item i JOIN episode e ON e.item_id = i.id \
             JOIN item s ON s.id = i.parent_id WHERE s.parent_id IN (",
            series_ids!(),
            ") AND i.kind = 'episode' AND i.missing_since IS NULL \
             AND EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL) \
             AND (:all = 1 OR e.season_number IN (SELECT value FROM json_each(:seasons)))"
        )
    };
}

/// Users who finished every one of the keys after `:since`: each has a play since then that went to the end. "Played" alone proves
/// nothing: it is also set by hand, and stays from before when somebody only looks into the title again.
macro_rules! finished_of {
    ($keys:expr) => {
        concat!(
            "SELECT d.user_id, MAX(d.last_played_at) FROM user_item_data d \
             WHERE d.played = 1 AND d.position_ms = 0 AND d.last_played_at > :since \
             AND (d.user_id, d.content_key) IN (SELECT e.user_id, i.content_key FROM play_event e \
             JOIN item i ON i.id = e.item_id JOIN play_event_detail x ON x.event_id = e.id \
             WHERE e.at > :since AND x.completed = 1) AND d.content_key IN (",
            $keys,
            ") GROUP BY d.user_id HAVING COUNT(DISTINCT d.content_key) = \
             (SELECT COUNT(DISTINCT x.content_key) FROM (",
            $keys,
            ") x)"
        )
    };
}

/// Does anybody keep one of the items (`$items`: a query of ids), or a collection with one of them, as a favourite?
macro_rules! favourite_of {
    ($items:expr) => {
        concat!(
            "WITH x(id) AS (",
            $items,
            ") SELECT EXISTS (SELECT 1 FROM user_item_data d JOIN item i ON i.content_key = d.content_key \
             WHERE d.is_favorite = 1 AND (i.id IN (SELECT id FROM x) OR i.id IN \
             (SELECT c.collection_id FROM collection_item c WHERE c.item_id IN (SELECT id FROM x))))"
        )
    };
}

/// The live movie items (`:tmdb`).
macro_rules! movie_ids {
    () => {
        "SELECT i.id FROM provider_ref p JOIN item i ON i.id = p.item_id \
         WHERE p.provider = 'tmdb' AND p.external_id = :tmdb AND i.kind = 'movie' AND i.missing_since IS NULL"
    };
}

/// The live show with its seasons and episodes (`:tmdb`, `:tvdb`).
macro_rules! show_ids {
    () => {
        concat!(
            series_ids!(),
            " UNION SELECT s.id FROM item s WHERE s.missing_since IS NULL AND s.parent_id IN (",
            series_ids!(),
            ") UNION SELECT e.id FROM item e JOIN item s ON s.id = e.parent_id \
             WHERE e.missing_since IS NULL AND s.parent_id IN (",
            series_ids!(),
            ")"
        )
    };
}

/// Did one of the keys have a file at `:since` already?
macro_rules! older_of {
    ($keys:expr) => {
        concat!(
            "SELECT EXISTS (SELECT 1 FROM item i JOIN file f ON f.item_id = i.id WHERE f.created_ms < :since \
             AND (f.missing_since IS NULL OR f.missing_since > :since) AND i.content_key IN (",
            $keys,
            "))"
        )
    };
}

fn finished(
    stmt: &mut rusqlite::Statement<'_>,
    params: &[(&str, &dyn rusqlite::ToSql)],
) -> Result<Vec<(Id, i64)>> {
    stmt.query_map(params, |r| Ok((get_id(r, 0)?, r.get::<_, i64>(1)?)))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn facts(
    c: &Connection,
    kind: RequestKind,
    tmdb_id: i64,
    tvdb_id: Option<i64>,
    seasons: &[u32],
    since: i64,
) -> Result<Option<CleanupFacts>> {
    let tmdb = tmdb_id.to_string();
    match kind {
        RequestKind::Movie => {
            let n: i64 = c
                .query_row(
                    concat!("SELECT COUNT(*) FROM (", movie_keys!(), ")"),
                    named_params! {":tmdb": tmdb},
                    |r| r.get(0),
                )
                .db()?;
            if n == 0 {
                return Ok(None);
            }
            let favourite: bool = c
                .query_row(
                    favourite_of!(movie_ids!()),
                    named_params! {":tmdb": tmdb},
                    |r| r.get(0),
                )
                .db()?;
            let mut stmt = c.prepare_cached(finished_of!(movie_keys!())).db()?;
            let finished = finished(&mut stmt, named_params! {":tmdb": tmdb, ":since": since})?;
            let older = c
                .query_row(
                    older_of!(movie_keys!()),
                    named_params! {":tmdb": tmdb, ":since": since},
                    |r| r.get(0),
                )
                .db()?;
            Ok(Some(CleanupFacts {
                favourite,
                finished,
                older,
            }))
        }
        RequestKind::Tv => {
            let tvdb = tvdb_id.map(|v| v.to_string());
            let all = i64::from(seasons.is_empty());
            let list = serde_json::to_string(seasons).unwrap_or_else(|_| "[]".into());
            let n: i64 = c
                .query_row(
                    concat!("SELECT COUNT(*) FROM (", episode_keys!(), ")"),
                    named_params! {":tmdb": tmdb, ":tvdb": tvdb, ":all": all, ":seasons": list},
                    |r| r.get(0),
                )
                .db()?;
            if n == 0 {
                return Ok(None);
            }
            // The show, every season and every episode count for the favourite, also those nobody asked for.
            let favourite: bool = c
                .query_row(
                    favourite_of!(show_ids!()),
                    named_params! {":tmdb": tmdb, ":tvdb": tvdb},
                    |r| r.get(0),
                )
                .db()?;
            let mut stmt = c.prepare_cached(finished_of!(episode_keys!())).db()?;
            let params = named_params! {":tmdb": tmdb, ":tvdb": tvdb, ":all": all, ":seasons": list, ":since": since};
            let finished = finished(&mut stmt, params)?;
            let older = c
                .query_row(older_of!(episode_keys!()), params, |r| r.get(0))
                .db()?;
            Ok(Some(CleanupFacts {
                favourite,
                finished,
                older,
            }))
        }
    }
}

pub fn library_files(
    c: &Connection,
    kind: RequestKind,
    tmdb_id: i64,
    tvdb_id: Option<i64>,
) -> Result<Vec<LibraryFile>> {
    macro_rules! files_of {
        ($items:expr) => {
            concat!(
                "SELECT f.id, d.path, f.name, l.roots, f.size, COALESCE(e.season_number, n.number) FROM file f \
                 JOIN dir d ON d.id = f.dir_id JOIN library l ON l.id = d.library_id \
                 LEFT JOIN episode e ON e.item_id = f.item_id LEFT JOIN season n ON n.item_id = f.item_id \
                 WHERE f.missing_since IS NULL AND f.item_id IN (",
                $items,
                ") ORDER BY d.path, f.name"
            )
        };
    }
    let tmdb = tmdb_id.to_string();
    let tvdb = tvdb_id.map(|v| v.to_string());
    let row = |r: &rusqlite::Row<'_>| {
        let dir: String = r.get(1)?;
        let name: String = r.get(2)?;
        Ok(LibraryFile {
            id: get_id(r, 0)?,
            path: Path::new(&dir).join(name),
            roots: get_json(r, 3)?,
            size: u64::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
            season: r.get(5)?,
        })
    };
    let (sql, params): (_, &[(&str, &dyn rusqlite::ToSql)]) = match kind {
        RequestKind::Movie => (files_of!(movie_ids!()), &[(":tmdb", &tmdb)]),
        RequestKind::Tv => (
            files_of!(show_ids!()),
            &[(":tmdb", &tmdb), (":tvdb", &tvdb)],
        ),
    };
    let mut stmt = c.prepare_cached(sql).db()?;
    stmt.query_map(params, row)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn namesakes(c: &Connection, files: &[(String, u64)]) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id FROM file WHERE name = ?1 AND size = ?2 AND missing_since IS NULL",
        )
        .db()?;
    let mut out = Vec::new();
    for (name, size) in files {
        let size = i64::try_from(*size).unwrap_or(i64::MAX);
        for id in stmt
            .query_map(rusqlite::params![name, size], |r| get_id(r, 0))
            .db()?
        {
            out.push(id.db()?);
        }
    }
    Ok(out)
}

pub fn watched(c: &Connection, files: &[Id], user: Id, since: i64) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM file f JOIN play_event e ON e.item_id = f.item_id \
             JOIN play_event_detail x ON x.event_id = e.id \
             WHERE f.id = ?1 AND e.user_id = ?2 AND e.at > ?3 AND x.completed = 1)",
        )
        .db()?;
    let mut out = Vec::new();
    for f in files {
        let seen: bool = stmt
            .query_row(rusqlite::params![idb(f), idb(&user), since], |r| r.get(0))
            .db()?;
        if seen {
            out.push(*f);
        }
    }
    Ok(out)
}

pub fn mark_gone(tx: &mut Tx<'_>, files: &[Id], at: i64) -> Result<()> {
    let mut level: Vec<Id> = Vec::new();
    for f in files {
        // A scan may have been faster.
        let item: Option<Option<Id>> = tx
            .conn()
            .query_row(
                "SELECT item_id FROM file WHERE id = ?1 AND missing_since IS NULL",
                [idb(f)],
                |r| get_opt_id(r, 0),
            )
            .optional()
            .db()?;
        if let Some(item) = item {
            file::mark_missing(tx, *f, at)?;
            level.extend(item);
        }
    }
    // The title or episode, then the season, then the show.
    while !level.is_empty() {
        level.sort_unstable();
        level.dedup();
        let mut up = Vec::new();
        for id in std::mem::take(&mut level) {
            let parent: Option<Option<Id>> = tx
                .conn()
                .query_row(
                    "SELECT i.parent_id FROM item i WHERE i.id = ?1 AND i.missing_since IS NULL \
                     AND NOT EXISTS (SELECT 1 FROM file f WHERE f.item_id = i.id AND f.missing_since IS NULL) \
                     AND NOT EXISTS (SELECT 1 FROM item c WHERE c.parent_id = i.id AND c.missing_since IS NULL)",
                    [idb(&id)],
                    |r| get_opt_id(r, 0),
                )
                .optional()
                .db()?;
            if let Some(parent) = parent {
                item::mark_missing(tx, &[id], at)?;
                up.extend(parent);
            }
        }
        level = up;
    }
    Ok(())
}

/// See `CleanupRepo::music_title`.
pub fn music_title(c: &Connection, id: Id) -> Result<Option<MusicTitle>> {
    use rusqlite::OptionalExtension;
    let head: Option<(String, String, Option<String>, Option<i32>)> = c
        .query_row(
            "SELECT i.kind, i.title, CASE i.kind WHEN 'album' THEN p.title WHEN 'track' THEN g.title END, \
             CASE i.kind WHEN 'album' THEN (SELECT year FROM album WHERE item_id = i.id) END \
             FROM item i LEFT JOIN item p ON p.id = i.parent_id LEFT JOIN item g ON g.id = p.parent_id \
             WHERE i.id = ?1 AND i.kind IN ('artist', 'album', 'track') AND i.missing_since IS NULL",
            [idb(&id)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .db()?;
    let Some((kind, title, artist, year)) = head else {
        return Ok(None);
    };
    // The songs that are meant, and their files: of its own, or the one a song is a part of.
    let mut st = c
        .prepare(
            "WITH song AS (SELECT t.id, t.parent_id FROM item t LEFT JOIN item a ON a.id = t.parent_id \
                 WHERE t.kind = 'track' AND t.missing_since IS NULL AND ?1 IN (t.id, a.id, a.parent_id)), \
             held AS (SELECT f.id AS file, s.parent_id AS album FROM song s JOIN file f ON f.item_id = s.id \
                 UNION SELECT q.file_id, s.parent_id FROM song s JOIN cue_track q ON q.item_id = s.id) \
             SELECT f.id, d.path, f.name, f.size, \
                 (SELECT external_id FROM provider_ref WHERE item_id = h.album AND provider = 'musicbrainz_release_group'), \
                 EXISTS (SELECT 1 FROM item o WHERE o.kind = 'track' AND o.missing_since IS NULL \
                     AND o.id NOT IN (SELECT id FROM song) \
                     AND (o.id = f.item_id OR o.id IN (SELECT item_id FROM cue_track WHERE file_id = f.id))), l.roots \
             FROM held h JOIN file f ON f.id = h.file JOIN dir d ON d.id = f.dir_id JOIN library l ON l.id = d.library_id \
             WHERE f.missing_since IS NULL AND f.kind = 'audio' GROUP BY f.id ORDER BY d.path, f.name",
        )
        .db()?;
    let mut files = st
        .query_map([idb(&id)], |r| {
            let size: i64 = r.get(3)?;
            Ok(MusicTitleFile {
                file: get_id(r, 0)?,
                path: std::path::Path::new(&r.get::<_, String>(1)?).join(r.get::<_, String>(2)?),
                size: u64::try_from(size).unwrap_or(0),
                group: r.get(4)?,
                shared: r.get(5)?,
                roots: get_json(r, 6)?,
                items: Vec::new(),
            })
        })
        .db()?
        .map(|r| r.db())
        .collect::<Result<Vec<_>>>()?;
    if files.is_empty() {
        return Ok(None);
    }
    let mut st = c
        .prepare(
            "WITH song AS (SELECT item_id AS id FROM file WHERE id = ?1 UNION SELECT item_id FROM cue_track WHERE file_id = ?1), \
             album AS (SELECT parent_id AS id FROM item WHERE id IN (SELECT id FROM song)) \
             SELECT id FROM (SELECT id FROM song UNION SELECT id FROM album \
                 UNION SELECT parent_id FROM item WHERE id IN (SELECT id FROM album)) WHERE id IS NOT NULL",
        )
        .db()?;
    for f in &mut files {
        let rows = st.query_map([idb(&f.file)], |r| get_id(r, 0)).db()?;
        f.items = rows.map(|r| r.db()).collect::<Result<_>>()?;
    }
    Ok(Some(MusicTitle {
        more: false,
        id,
        kind: kind.parse().map_err(engine_domain::EngineError::Db)?,
        title,
        artist,
        year,
        files,
    }))
}
