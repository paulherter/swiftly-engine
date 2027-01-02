use std::collections::HashMap;

use engine_domain::meta::field;
use engine_domain::namesakes::{SongKey, one_name};
use engine_domain::{
    Candidate, ChildCounts, Confidence, EngineError, Id, ItemKind, ItemRow, ItemUpsert, Numbers,
    ParentRef, Provider, Result, UserItemData,
};
use rusqlite::{Connection, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;

use crate::ids::new_id;
use crate::repo::{belongings, file, misc, missing, versions};
use crate::sql::{DbResult, get_enum, get_id, get_json, get_opt_id, idb, to_i64, to_json};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, library_id, kind, parent_id, logical_key, content_key, title, original_title, sort_title, year, premiere_at, \
         overview, tagline, runtime_ms, official_rating, community_rating, critic_rating, confidence, locked_fields, \
         added_at, modified_at, metadata_at, missing_since, rev"
    };
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<ItemRow> {
    let rev: i64 = r.get(23)?;
    Ok(ItemRow {
        id: get_id(r, 0)?,
        library_id: get_id(r, 1)?,
        kind: get_enum::<ItemKind>(r, 2)?,
        parent_id: get_opt_id(r, 3)?,
        logical_key: r.get(4)?,
        content_key: r.get(5)?,
        title: r.get(6)?,
        original_title: r.get(7)?,
        sort_title: r.get(8)?,
        year: r
            .get::<_, Option<i64>>(9)?
            .and_then(|v| i32::try_from(v).ok()),
        premiere_at: r.get(10)?,
        overview: r.get(11)?,
        tagline: r.get(12)?,
        runtime_ms: r.get(13)?,
        official_rating: r.get(14)?,
        community_rating: r.get(15)?,
        critic_rating: r
            .get::<_, Option<i64>>(16)?
            .and_then(|v| i32::try_from(v).ok()),
        confidence: get_enum::<Confidence>(r, 17)?,
        locked_fields: get_json(r, 18)?,
        numbers: None,
        provider_ids: Vec::new(),
        added_at: r.get(19)?,
        modified_at: r.get(20)?,
        metadata_at: r.get(21)?,
        missing_since: r.get(22)?,
        files: Vec::new(),
        rev: u64::try_from(rev).unwrap_or(0),
    })
}

fn u(v: Option<i64>) -> Option<u32> {
    v.and_then(|x| u32::try_from(x).ok())
}

/// Largest IN-list of one statement (SQLite's default parameter limit is far above this).
const CHUNK: usize = 500;

fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

fn id_params(ids: &[Id]) -> impl Iterator<Item = Vec<u8>> + '_ {
    ids.iter().map(|i| idb(i).to_vec())
}

/// Season, episode and track numbers for the rows of `kind`, one statement per chunk.
fn numbers_batch(
    c: &Connection,
    kind: ItemKind,
    ids: &[Id],
    out: &mut HashMap<Id, Numbers>,
) -> Result<()> {
    let sql = match kind {
        ItemKind::Season => {
            "SELECT item_id, number, NULL, NULL, NULL, NULL, NULL, NULL, NULL FROM season WHERE item_id IN "
        }
        ItemKind::Episode => {
            "SELECT item_id, season_number, number, end_number, abs_number, air_date, airs_before_season, airs_before_episode, (SELECT season FROM episode_airs_after a WHERE a.item_id = episode.item_id) FROM episode WHERE item_id IN "
        }
        ItemKind::Track => {
            "SELECT item_id, disc, number, NULL, NULL, NULL, NULL, NULL, NULL FROM track WHERE item_id IN "
        }
        _ => return Ok(()),
    };
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!("{sql}({})", marks(chunk.len()))) // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                let id = get_id(r, 0)?;
                let n = match kind {
                    ItemKind::Season => Numbers {
                        season: u(r.get(1)?),
                        ..Numbers::default()
                    },
                    ItemKind::Episode => Numbers {
                        season: u(r.get(1)?),
                        episode: u(r.get(2)?),
                        end_episode: u(r.get(3)?),
                        abs_episode: u(r.get(4)?),
                        air_date: r.get(5)?,
                        airs_before_season: u(r.get(6)?),
                        airs_before_episode: u(r.get(7)?),
                        airs_after_season: u(r.get(8)?),
                        abs_provisional: false,
                    },
                    _ => Numbers {
                        season: u(r.get(1)?),
                        episode: u(r.get(2)?),
                        ..Numbers::default()
                    },
                };
                Ok((id, n))
            })
            .db()?;
        for row in rows {
            let (id, n) = row.db()?;
            if n != Numbers::default() {
                out.insert(id, n);
            }
        }
    }
    Ok(())
}

/// Full rows (numbers, provider ids, files) for the given ids, in the given order. Unknown ids
/// are skipped. One statement per table and chunk of 500 ids, however many ids come in.
pub fn load_items(c: &Connection, ids: &[Id]) -> Result<Vec<ItemRow>> {
    load(c, ids, true)
}

/// [`load_items`] without the files.
pub fn load_bare(c: &Connection, ids: &[Id]) -> Result<Vec<ItemRow>> {
    load(c, ids, false)
}

fn load(c: &Connection, ids: &[Id], with_files: bool) -> Result<Vec<ItemRow>> {
    let mut rows: HashMap<Id, ItemRow> = HashMap::with_capacity(ids.len());
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT {} FROM item WHERE id IN ({})",
                cols!(),
                marks(chunk.len())
            ))
            .db()?;
        let found = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), map)
            .db()?;
        for row in found {
            let row = row.db()?;
            rows.insert(row.id, row);
        }
    }
    let mut by_kind: HashMap<ItemKind, Vec<Id>> = HashMap::new();
    for r in rows.values() {
        by_kind.entry(r.kind).or_default().push(r.id);
    }
    let mut numbers = HashMap::new();
    for kind in [ItemKind::Season, ItemKind::Episode, ItemKind::Track] {
        if let Some(v) = by_kind.get(&kind) {
            numbers_batch(c, kind, v, &mut numbers)?;
        }
    }
    let found: Vec<Id> = rows.keys().copied().collect();
    let mut provider: HashMap<Id, Vec<(Provider, String)>> = HashMap::new();
    let mut files = if with_files {
        file::of_items(c, &found)?
    } else {
        HashMap::new()
    };
    for chunk in found.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT item_id, provider, external_id FROM provider_ref WHERE item_id IN ({}) ORDER BY rowid",
                marks(chunk.len())
            ))
            .db()?;
        let refs = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((
                    get_id(r, 0)?,
                    get_enum::<Provider>(r, 1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .db()?;
        for r in refs {
            let (id, p, ext) = r.db()?;
            provider.entry(id).or_default().push((p, ext));
        }
    }
    for (id, row) in rows.iter_mut() {
        row.numbers = numbers.remove(id);
        row.provider_ids = provider.remove(id).unwrap_or_default();
        row.files = files.remove(id).unwrap_or_default();
    }
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(row) = rows.get(id) {
            out.push(row.clone());
        }
    }
    Ok(out)
}

pub fn all_ids(c: &Connection) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT id FROM item ORDER BY rowid")
        .db()?;
    stmt.query_map([], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn item_ids_with_key(c: &Connection, key: &str) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT id FROM item WHERE content_key = ?1 ORDER BY rowid")
        .db()?;
    stmt.query_map([key], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The stored item for `id`, following `item_redirect` (at most 8 hops).
pub fn resolve(c: &Connection, id: Id) -> Result<Option<Id>> {
    let mut current = id;
    for _ in 0..8 {
        let found: Option<i64> = c
            .query_row("SELECT 1 FROM item WHERE id = ?1", [idb(&current)], |r| {
                r.get(0)
            })
            .optional()
            .db()?;
        if found.is_some() {
            return Ok(Some(current));
        }
        let next: Option<Vec<u8>> = c
            .query_row(
                "SELECT new_id FROM item_redirect WHERE old_id = ?1",
                [idb(&current)],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        match next.and_then(|b| <[u8; 16]>::try_from(b.as_slice()).ok()) {
            Some(b) => current = Id::from_bytes(b),
            None => return Ok(None),
        }
    }
    Ok(None)
}

/// Starts at the pictures, so that one pass over them is all it takes. The limits are those of `Resolution::of`; between HD
/// and 1080p a wide film counts by its width, an old one by its height.
pub fn size_counts(c: &Connection) -> Result<[engine_domain::SizeCounts; 2]> {
    let mut st = c
        .prepare_cached(
            "SELECT kind, best, COUNT(*) FROM (
               SELECT i.kind AS kind, MAX(CASE WHEN ms.width >= 3800 OR ms.height >= 2100 THEN 3
                 WHEN ms.width < 1200 THEN 0 WHEN ms.width >= 1800 OR ms.height >= 1000 THEN 2 ELSE 1 END) AS best
               FROM media_stream ms JOIN file f ON f.id = ms.file_id JOIN item i ON i.id = f.item_id
               WHERE ms.kind = 'video' AND ms.width > 0 AND ms.height > 0 AND f.missing_since IS NULL
                 AND i.kind IN ('movie', 'episode')
               GROUP BY i.id)
             GROUP BY kind, best",
        )
        .db()?;
    let mut out = [engine_domain::SizeCounts::default(); 2];
    let mut rows = st.query([]).db()?;
    while let Some(r) = rows.next().db()? {
        let kind: String = r.get(0).db()?;
        let n = u64::try_from(r.get::<_, i64>(2).db()?).unwrap_or(0);
        let to = &mut out[usize::from(kind == "episode")];
        match r.get::<_, i64>(1).db()? {
            3 => to.uhd = n,
            2 => to.p1080 = n,
            1 => to.p720 = n,
            _ => to.sd = n,
        }
    }
    Ok(out)
}

pub fn by_id(c: &Connection, id: Id) -> Result<Option<ItemRow>> {
    match resolve(c, id)? {
        Some(real) => Ok(load_items(c, &[real])?.pop()),
        None => Ok(None),
    }
}

/// [`by_id`] for many ids: one batched load, then the redirect walk only for ids that did not hit.
pub fn by_ids(c: &Connection, ids: &[Id]) -> Result<HashMap<Id, ItemRow>> {
    let mut out: HashMap<Id, ItemRow> = HashMap::new();
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<Id> = ids.iter().copied().filter(|i| seen.insert(*i)).collect();
    for row in load_items(c, &unique)? {
        out.insert(row.id, row);
    }
    for id in unique {
        if !out.contains_key(&id)
            && let Some(row) = by_id(c, id)?
        {
            out.insert(id, row);
        }
    }
    Ok(out)
}

/// Descendants of an item (children, grandchildren, ...), any depth.
fn descendants(c: &Connection, id: Id) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached(
            "WITH RECURSIVE d(id, depth) AS (SELECT id, 1 FROM item WHERE parent_id = ?1 \
             UNION ALL SELECT item.id, d.depth + 1 FROM item JOIN d ON item.parent_id = d.id WHERE d.depth < 64) SELECT id FROM d ORDER BY id",
        )
        .db()?;
    stmt.query_map([idb(&id)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The book fields of an item.
pub fn book_meta(c: &Connection, item: Id) -> Result<Option<engine_domain::BookMeta>> {
    c.query_row(
        "SELECT author, narrator, series, series_no, isbn, asin, language, publisher \
         FROM book_meta WHERE item_id = ?1",
        [idb(&item)],
        |r| {
            Ok(engine_domain::BookMeta {
                author: r.get(0)?,
                narrator: r.get(1)?,
                series: r.get(2)?,
                series_no: r.get(3)?,
                isbn: r.get(4)?,
                asin: r.get(5)?,
                language: r.get(6)?,
                publisher: r.get(7)?,
            })
        },
    )
    .optional()
    .db()
}

/// Whether a track has lyrics (sidecar or embedded), as the scan saw it. Only the flag changes:
/// no new rev, the lyrics route reads the file anyway.
pub fn set_has_lyrics(tx: &mut Tx<'_>, item: Id, has: bool) -> Result<()> {
    let sql = if has {
        "INSERT OR IGNORE INTO track_lyrics(item_id) SELECT item_id FROM track WHERE item_id = ?1"
    } else {
        "DELETE FROM track_lyrics WHERE item_id = ?1"
    };
    tx.conn().execute(sql, params![idb(&item)]).db()?;
    Ok(())
}

/// Makes `item` a slice of the audio file owned by `anchor`, or (with `None`) an ordinary track.
pub fn set_cue_track(
    tx: &mut Tx<'_>,
    item: Id,
    cue: Option<engine_domain::CueSlice>,
) -> Result<()> {
    let Some(cue) = cue else {
        tx.conn()
            .execute(
                "DELETE FROM cue_track WHERE item_id = ?1",
                params![idb(&item)],
            )
            .db()?;
        return Ok(());
    };
    let n = tx
        .conn()
        .execute(
            "INSERT INTO cue_track(item_id, file_id, offset_ms, duration_ms) \
             SELECT ?1, id, ?3, ?4 FROM file WHERE item_id = ?2 AND kind = 'audio' ORDER BY rowid LIMIT 1 \
             ON CONFLICT(item_id) DO UPDATE SET file_id = excluded.file_id, \
             offset_ms = excluded.offset_ms, duration_ms = excluded.duration_ms",
            params![idb(&item), idb(&cue.anchor), cue.offset_ms, cue.duration_ms],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    Ok(())
}

/// The cue slices of `ids`, one statement per chunk.
pub fn cue_tracks(
    c: &Connection,
    ids: &[Id],
) -> Result<std::collections::HashMap<Id, engine_domain::CueTrack>> {
    let mut out = std::collections::HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT item_id, file_id, offset_ms, duration_ms FROM cue_track WHERE item_id IN ({})",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((
                    get_id(r, 0)?,
                    engine_domain::CueTrack {
                        file_id: get_id(r, 1)?,
                        offset_ms: r.get(2)?,
                        duration_ms: r.get(3)?,
                    },
                ))
            })
            .db()?;
        for row in rows {
            let (id, t) = row.db()?;
            out.insert(id, t);
        }
    }
    Ok(out)
}

/// Stores the playlist files of a library (see `ItemRepo::set_tree_playlists`).
pub fn set_tree_playlists(
    tx: &mut Tx<'_>,
    library: Id,
    lists: &[engine_domain::TreePlaylist],
    replace_all: bool,
    now: i64,
) -> Result<()> {
    for l in lists {
        // Replaced as a whole: the entry rows go with the old list row.
        tx.conn()
            .execute(
                "DELETE FROM tree_playlist WHERE library_id = ?1 AND rel_path = ?2",
                params![idb(&library), l.rel_path],
            )
            .db()?;
        let id = new_id();
        tx.conn()
            .execute(
                "INSERT INTO tree_playlist(id, library_id, rel_path, name, missing, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![idb(&id), idb(&library), l.rel_path, l.name, l.missing, now],
            )
            .db()?;
        for (pos, item) in l.tracks.iter().enumerate() {
            tx.conn()
                .execute(
                    "INSERT INTO tree_playlist_entry(playlist_id, pos, item_id) VALUES (?1, ?2, ?3)",
                    params![idb(&id), i64::try_from(pos).unwrap_or(i64::MAX), idb(item)],
                )
                .db()?;
        }
    }
    if replace_all {
        let keep: std::collections::HashSet<&str> =
            lists.iter().map(|l| l.rel_path.as_str()).collect();
        let stored: Vec<(Vec<u8>, String)> = {
            let mut stmt = tx
                .conn()
                .prepare("SELECT id, rel_path FROM tree_playlist WHERE library_id = ?1")
                .db()?;
            stmt.query_map([idb(&library)], |r| Ok((r.get(0)?, r.get(1)?)))
                .db()?
                .collect::<std::result::Result<_, _>>()
                .db()?
        };
        for (id, rel) in stored {
            if !keep.contains(rel.as_str()) {
                tx.conn()
                    .execute("DELETE FROM tree_playlist WHERE id = ?1", [id])
                    .db()?;
            }
        }
    }
    Ok(())
}

/// The playlist files of a library, by name.
pub fn tree_playlists(c: &Connection, library: Id) -> Result<Vec<engine_domain::TreePlaylistRow>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT id, rel_path, name, missing FROM tree_playlist WHERE library_id = ?1 \
             ORDER BY name COLLATE NOCASE, rel_path",
        )
        .db()?;
    let heads: Vec<(Id, String, String, u32)> = stmt
        .query_map([idb(&library)], |r| {
            Ok((get_id(r, 0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    let mut out = Vec::with_capacity(heads.len());
    for (id, rel_path, name, missing) in heads {
        let mut e = c
            .prepare_cached(
                "SELECT item_id FROM tree_playlist_entry WHERE playlist_id = ?1 ORDER BY pos",
            )
            .db()?;
        let tracks: Vec<Id> = e
            .query_map([idb(&id)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?;
        out.push(engine_domain::TreePlaylistRow {
            id,
            library,
            list: engine_domain::TreePlaylist {
                rel_path,
                name,
                tracks,
                missing,
            },
        });
    }
    Ok(out)
}

/// The cue tracks cut from `file`.
pub fn cue_items_of_file(c: &Connection, file: Id) -> Result<Vec<Id>> {
    let mut stmt = c
        .prepare_cached("SELECT item_id FROM cue_track WHERE file_id = ?1")
        .db()?;
    stmt.query_map([idb(&file)], |r| get_id(r, 0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// Of `ids`, the tracks with `has_lyrics` set, one statement per chunk.
pub fn tracks_with_lyrics(c: &Connection, ids: &[Id]) -> Result<std::collections::HashSet<Id>> {
    let mut out = std::collections::HashSet::new();
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT item_id FROM track_lyrics WHERE item_id IN ({})",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                get_id(r, 0)
            })
            .db()?;
        for id in rows {
            out.insert(id.db()?);
        }
    }
    Ok(out)
}

/// ReplayGain of tracks and albums among `ids`, from the tags stored with the probe of the file
/// (`media_info.probe_json`, the MusicTags JSON). A track answers with its own gain; an album with the album gain
/// (`album_db`, `album_peak`) of the first of its tracks that carries one. Items without gain are
/// not in the map.
pub fn gains_of(
    c: &Connection,
    ids: &[Id],
) -> Result<std::collections::HashMap<Id, engine_domain::Gain>> {
    let mut out = std::collections::HashMap::new();
    let parse =
        |t: Option<String>| t.and_then(|t| serde_json::from_str::<engine_domain::Gain>(&t).ok());
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT f.item_id, json_extract(m.probe_json, '$.gain') FROM file f \
                 JOIN media_info m ON m.file_id = f.id \
                 WHERE f.item_id IN ({}) AND f.missing_since IS NULL AND json_valid(m.probe_json) \
                 AND json_extract(m.probe_json, '$.gain') IS NOT NULL",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((get_id(r, 0)?, r.get::<_, Option<String>>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, g) = row.db()?;
            if let Some(g) = parse(g) {
                out.entry(id).or_insert(g);
            }
        }
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT t.parent_id, json_extract(m.probe_json, '$.gain') FROM item t \
                 JOIN file f ON f.item_id = t.id JOIN media_info m ON m.file_id = f.id \
                 WHERE t.parent_id IN ({}) AND t.kind = 'track' AND f.missing_since IS NULL \
                 AND json_valid(m.probe_json) \
                 AND json_extract(m.probe_json, '$.gain.album_db') IS NOT NULL \
                 ORDER BY t.rowid",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((get_id(r, 0)?, r.get::<_, Option<String>>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, g) = row.db()?;
            if let Some(g) = parse(g) {
                out.entry(id).or_insert(engine_domain::Gain {
                    track_db: None,
                    track_peak: None,
                    ..g
                });
            }
        }
    }
    // No tag gain: the loudness the night job measured (dB to -18 LUFS; an album: the mean).
    for chunk in ids.chunks(CHUNK) {
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT f.item_id, l.lufs FROM file f JOIN track_loudness l ON l.file_id = f.id \
                 WHERE f.item_id IN ({}) AND f.missing_since IS NULL AND l.lufs IS NOT NULL",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((get_id(r, 0)?, r.get::<_, f64>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, lufs) = row.db()?;
            let g = out.entry(id).or_default();
            if g.track_db.is_none() {
                g.track_db = engine_domain::loudness::gain_db(lufs);
            }
        }
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (fixed SQL text plus "?" placeholders)
                "SELECT t.parent_id, AVG(l.lufs) FROM item t JOIN file f ON f.item_id = t.id \
                 JOIN track_loudness l ON l.file_id = f.id \
                 WHERE t.parent_id IN ({}) AND t.kind = 'track' AND f.missing_since IS NULL \
                 AND l.lufs IS NOT NULL GROUP BY t.parent_id",
                marks(chunk.len())
            ))
            .db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((get_id(r, 0)?, r.get::<_, f64>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, lufs) = row.db()?;
            let g = out.entry(id).or_default();
            if g.album_db.is_none() {
                g.album_db = engine_domain::loudness::gain_db(lufs);
            }
        }
    }
    out.retain(|_, g| *g != engine_domain::Gain::default());
    Ok(out)
}

/// Writes the book fields of an item; a `None` field keeps the stored value. The item gets a new
/// rev only when something changed.
pub fn set_book_meta(tx: &mut Tx<'_>, item: Id, m: &engine_domain::BookMeta) -> Result<()> {
    let before = book_meta(tx.conn(), item)?;
    let mut merged = before.clone().unwrap_or_default();
    macro_rules! take {
        ($($n:ident),+) => {$( if m.$n.is_some() { merged.$n = m.$n.clone(); } )+};
    }
    take!(
        author, narrator, series, series_no, isbn, asin, language, publisher
    );
    if before.as_ref() == Some(&merged) {
        return Ok(());
    }
    tx.conn()
        .execute(
            "INSERT INTO book_meta(item_id, author, narrator, series, series_no, isbn, asin, language, publisher) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
             ON CONFLICT(item_id) DO UPDATE SET author = ?2, narrator = ?3, series = ?4, series_no = ?5, \
             isbn = ?6, asin = ?7, language = ?8, publisher = ?9",
            params![
                idb(&item),
                merged.author,
                merged.narrator,
                merged.series,
                merged.series_no,
                merged.isbn,
                merged.asin,
                merged.language,
                merged.publisher
            ],
        )
        .db()?;
    tx.touch_item(item);
    Ok(())
}

pub fn find_by_logical_key(c: &Connection, library: Id, key: &str) -> Result<Vec<Candidate>> {
    let ids: Vec<Id> = {
        let mut stmt = c
            .prepare_cached(
                "SELECT id FROM item WHERE library_id = ?1 AND logical_key = ?2 ORDER BY rowid",
            )
            .db()?;
        stmt.query_map(params![idb(&library), key], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    let mut out = Vec::new();
    for id in ids {
        // A live file of the item or of any descendant.
        let live: Option<i64> = c
            .query_row(
                "WITH RECURSIVE d(id, depth) AS (SELECT ?1, 0 UNION ALL SELECT item.id, d.depth + 1 FROM item JOIN d ON item.parent_id = d.id WHERE d.depth < 64) \
                 SELECT 1 FROM file f WHERE f.missing_since IS NULL AND f.item_id IN (SELECT id FROM d) LIMIT 1",
                [idb(&id)],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        out.push(Candidate {
            id,
            has_live_file: live.is_some(),
        });
    }
    Ok(out)
}

/// Child counts for many parents: two statements per chunk of 500 (direct counts, recursive count).
pub fn children_counts(c: &Connection, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>> {
    let mut out = HashMap::with_capacity(parents.len());
    for chunk in parents.chunks(CHUNK) {
        let m = marks(chunk.len());
        // (children, live extras, live trailers, all extras) per parent.
        let mut direct: HashMap<Id, (i64, i64, i64, i64)> = HashMap::new();
        {
            let mut stmt = c
                .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                    "SELECT parent_id, COALESCE(SUM(kind <> 'extra'), 0), \
                     COALESCE(SUM(kind = 'extra' AND missing_since IS NULL), 0), \
                     COALESCE(SUM(kind = 'extra' AND missing_since IS NULL AND logical_key LIKE 'extra:trailer:%'), 0), \
                     COALESCE(SUM(kind = 'extra'), 0) \
                     FROM item WHERE parent_id IN ({m}) GROUP BY parent_id"
                ))
                .db()?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                    Ok((get_id(r, 0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                })
                .db()?;
            for row in rows {
                let (id, v) = row.db()?;
                direct.insert(id, v);
            }
        }
        // Descendants at any depth, per starting parent.
        let mut deep: HashMap<Id, i64> = HashMap::new();
        {
            let mut stmt = c
                .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                    "WITH RECURSIVE d(root, id, depth) AS (SELECT parent_id, id, 1 FROM item WHERE parent_id IN ({m}) \
                     UNION ALL SELECT d.root, item.id, d.depth + 1 FROM item JOIN d ON item.parent_id = d.id WHERE d.depth < 64) \
                     SELECT root, COUNT(*) FROM d GROUP BY root"
                ))
                .db()?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                    Ok((get_id(r, 0)?, r.get::<_, i64>(1)?))
                })
                .db()?;
            for row in rows {
                let (id, n) = row.db()?;
                deep.insert(id, n);
            }
        }
        for p in chunk {
            let (children, extras, trailers, all_extras) =
                direct.get(p).copied().unwrap_or_default();
            // Extras are direct children only: the recursive count leaves them out.
            let recursive = (deep.get(p).copied().unwrap_or(0) - all_extras).max(0);
            out.insert(
                *p,
                ChildCounts {
                    children: u32::try_from(children).unwrap_or(0),
                    recursive: u32::try_from(recursive).unwrap_or(0),
                    trailers: u32::try_from(trailers).unwrap_or(0),
                    features: u32::try_from(extras - trailers).unwrap_or(0),
                },
            );
        }
    }
    Ok(out)
}

/// Summed track runtimes per album, one cached statement per album (see `ItemRepo::album_runtimes`).
pub fn album_runtimes(c: &Connection, albums: &[Id]) -> Result<HashMap<Id, i64>> {
    let mut out = HashMap::new();
    let mut stmt = c
        .prepare_cached(
            "SELECT SUM(COALESCE((SELECT ct.duration_ms FROM cue_track ct WHERE ct.item_id = t.id), \
               (SELECT mi.duration_ms FROM file f \
               JOIN media_info mi ON mi.file_id = f.id \
               WHERE f.item_id = t.id AND f.missing_since IS NULL AND f.unreadable_since IS NULL \
                 AND f.kind IN ('video','audio') AND mi.duration_ms > 0 \
               ORDER BY COALESCE(f.part_no, 0), f.name LIMIT 1), t.runtime_ms, 0)) \
             FROM item t WHERE t.kind = 'track' AND t.parent_id = ?1",
        )
        .db()?;
    for album in albums {
        let ms: Option<i64> = stmt.query_row([idb(album)], |r| r.get(0)).db()?;
        if let Some(ms) = ms.filter(|m| *m > 0) {
            out.insert(*album, ms);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- writes

fn exists(c: &Connection, id: Id) -> Result<bool> {
    let n: Option<i64> = c
        .query_row("SELECT 1 FROM item WHERE id = ?1", [idb(&id)], |r| r.get(0))
        .optional()
        .db()?;
    Ok(n.is_some())
}

/// Keeps `item_fts` in step with the item row (rowid = item.rowid).
pub fn fts_refresh(c: &Connection, id: Id) -> Result<()> {
    let rowid: Option<i64> = c
        .query_row("SELECT rowid FROM item WHERE id = ?1", [idb(&id)], |r| {
            r.get(0)
        })
        .optional()
        .db()?;
    let Some(rowid) = rowid else { return Ok(()) };
    c.execute("DELETE FROM item_fts WHERE rowid = ?1", [rowid])
        .db()?;
    c.execute(
        "INSERT INTO item_fts(rowid, title, original_title, overview, people, artist) \
         SELECT item_row, title, original_title, overview, people, artist FROM item_search \
         WHERE item_row = ?1",
        [rowid],
    )
    .db()?;
    Ok(())
}

fn write_art_row(
    tx: &Tx<'_>,
    id: Id,
    kind: ItemKind,
    up: &ItemUpsert,
    parent: Option<Id>,
) -> Result<()> {
    let c = tx.conn();
    let n = up.numbers.unwrap_or_default();
    match kind {
        ItemKind::Movie => c.execute("INSERT OR IGNORE INTO movie(item_id) VALUES (?1)", [idb(&id)]).db()?,
        ItemKind::Series => c.execute("INSERT OR IGNORE INTO series(item_id) VALUES (?1)", [idb(&id)]).db()?,
        ItemKind::Season => c
            .execute(
                "INSERT INTO season(item_id, number) VALUES (?1, ?2) ON CONFLICT(item_id) DO UPDATE SET number = excluded.number",
                params![idb(&id), n.season],
            )
            .db()?,
        ItemKind::Episode => {
            // A stand-in episode the metadata job already mapped keeps its place.
            let keep_place = n.abs_provisional && abs_state(c, id)? == Some(true);
            let r = if keep_place {
                c.execute(
                    "UPDATE episode SET end_number = ?2, abs_number = ?3, air_date = ?4 WHERE item_id = ?1",
                    params![idb(&id), n.end_episode, n.abs_episode, n.air_date],
                )
                .db()?
            } else {
                c.execute(
                    "INSERT INTO episode(item_id, number, end_number, abs_number, air_date, season_number) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                     ON CONFLICT(item_id) DO UPDATE SET number = excluded.number, end_number = excluded.end_number, \
                     abs_number = excluded.abs_number, air_date = excluded.air_date, season_number = excluded.season_number",
                    params![idb(&id), n.episode, n.end_episode, n.abs_episode, n.air_date, n.season],
                )
                .db()?
            };
            if n.abs_provisional {
                c.execute(
                    "INSERT OR IGNORE INTO episode_abs(item_id, mapped) VALUES (?1, 0)",
                    [idb(&id)],
                )
                .db()?;
            } else {
                c.execute("DELETE FROM episode_abs WHERE item_id = ?1", [idb(&id)])
                    .db()?;
            }
            r
        }
        ItemKind::Collection => c
            .execute("INSERT OR IGNORE INTO collection(item_id, source) VALUES (?1, 'user')", [idb(&id)])
            .db()?,
        ItemKind::Artist => c.execute("INSERT OR IGNORE INTO artist(item_id) VALUES (?1)", [idb(&id)]).db()?,
        ItemKind::Album => c.execute("INSERT OR IGNORE INTO album(item_id) VALUES (?1)", [idb(&id)]).db()?,
        ItemKind::Track => {
            // Disc and number an administrator set by hand stay, whatever the file says.
            let hand: Vec<String> = c
                .query_row(
                    "SELECT locked_fields FROM item WHERE id = ?1",
                    [idb(&id)],
                    |r| get_json(r, 0),
                )
                .optional()
                .db()?
                .unwrap_or_default();
            let (keep_disc, keep_no) = (
                hand.iter().any(|f| f == "disc"),
                hand.iter().any(|f| f == "track_number"),
            );
            c.execute(
                "INSERT INTO track(item_id, album_id, disc, number) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(item_id) DO UPDATE SET album_id = excluded.album_id, \
                 disc = CASE WHEN ?5 THEN track.disc ELSE excluded.disc END, \
                 number = CASE WHEN ?6 THEN track.number ELSE excluded.number END",
                params![idb(&id), parent.as_ref().map(idb), n.season, n.episode, keep_disc, keep_no],
            )
            .db()?
        }
        // `Video` has no art table; non_exhaustive: future kinds too.
        _ => 0,
    };
    Ok(())
}

/// Whether two titles have the same words, ignoring case and punctuation.
fn same_words(a: &str, b: &str) -> bool {
    let k = |s: &str| -> String {
        // A Mac share writes "ä" as two characters: the same word.
        s.nfc()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    k(a) == k(b)
}

#[cfg(test)]
#[test]
fn a_name_from_a_mac_share_is_the_same_name() {
    assert!(same_words("ba\u{308}r (2001)", "Bär 2001"));
    assert!(!same_words("bar", "bär"));
}

fn upsert_one(tx: &mut Tx<'_>, up: &ItemUpsert, done: &[Id], position: usize) -> Result<Id> {
    let lib_ok: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM library WHERE id = ?1",
            [idb(&up.library)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if lib_ok.is_none() {
        return Err(EngineError::NotFound);
    }
    if up.content_key.is_empty() {
        return Err(EngineError::invalid("content_key", "never empty"));
    }
    let parent_id = match up.parent {
        None => None,
        Some(ParentRef::Existing(id)) => {
            if !exists(tx.conn(), id)? {
                return Err(EngineError::NotFound);
            }
            Some(id)
        }
        Some(ParentRef::InBatch(index)) => match done.get(index) {
            Some(id) if index < position => Some(*id),
            _ => {
                return Err(EngineError::invalid(
                    "parent",
                    format!("InBatch({index}) must point at an earlier item of the batch"),
                ));
            }
        },
    };
    let now = tx.now();
    let (id, is_new) = match up.existing {
        Some(existing) => {
            if !exists(tx.conn(), existing)? {
                return Err(EngineError::NotFound);
            }
            (existing, false)
        }
        None => (new_id(), true),
    };
    // A mapped stand-in episode stays under the season it was mapped to.
    let parent_id = if !is_new
        && up.kind == ItemKind::Episode
        && up.numbers.is_some_and(|n| n.abs_provisional)
        && abs_state(tx.conn(), id)? == Some(true)
    {
        tx.conn()
            .query_row(
                "SELECT parent_id FROM item WHERE id = ?1",
                [idb(&id)],
                |r| get_opt_id(r, 0),
            )
            .db()?
            .or(parent_id)
    } else {
        parent_id
    };
    if up.content_key == id.to_string() {
        return Err(EngineError::invalid("content_key", "never the item id"));
    }
    if is_new {
        // The file date at once: setting it afterwards would work out the newest of the series twice.
        let came = up.files.iter().filter_map(|f| f.created_ms).min();
        tx.conn()
            .execute(
                "INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, original_title, sort_title, \
                 year, premiere_at, confidence, added_at, modified_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                params![
                    idb(&id),
                    idb(&up.library),
                    up.kind.as_str(),
                    parent_id.as_ref().map(idb),
                    up.logical_key,
                    up.content_key,
                    up.title,
                    up.original_title,
                    up.sort_title,
                    up.year,
                    up.premiere_at,
                    up.confidence.as_str(),
                    came.unwrap_or(now),
                    now
                ],
            )
            .db()?;
    } else {
        // A rescan must not replace the title a provider gave the item (`Ali G: Who Iz I?`) with
        // the name read from the file (`Ali G Who Iz I`): keep it while the scanned name is
        // unchanged (same logical key) or differs from it only in case and punctuation.
        type Old = (String, String, String, Option<i64>, String, Option<i32>);
        let old: Option<Old> = tx
            .conn()
            .query_row(
                "SELECT title, sort_title, logical_key, metadata_at, locked_fields, year FROM item WHERE id = ?1",
                [idb(&id)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()
            .db()?;
        // Fields a person edited by hand stay (title, sort title, year), whatever the file says.
        let hand: Vec<String> = old
            .as_ref()
            .and_then(|o| serde_json::from_str(&o.4).ok())
            .unwrap_or_default();
        let hand = |n: &str| hand.iter().any(|f| f == n);
        // The scanned name is the same: what a provider added stays. Another name is another
        // title until a provider says so.
        let same_name = old.as_ref().is_some_and(|o| o.2 == up.logical_key);
        let had_meta = old.as_ref().is_some_and(|o| o.3.is_some());
        let renamed = old
            .as_ref()
            .is_some_and(|o| !same_words(&o.2, &up.logical_key));
        let (old_title, old_sort, old_year) = old
            .as_ref()
            .map(|o| (o.0.clone(), o.1.clone(), o.5))
            .unwrap_or_default();
        let (mut title, mut sort_title) = match old {
            Some((t, s, lk, meta, _, _))
                if (meta.is_some() && lk == up.logical_key) || same_words(&t, &up.title) =>
            {
                (t, s)
            }
            _ => (up.title.clone(), up.sort_title.clone()),
        };
        if hand("title") {
            title = old_title;
        }
        if hand("sort_title") || hand("title") {
            sort_title = old_sort;
        }
        let year = if hand("year") {
            old_year
        } else if same_name && had_meta && !matches!(up.kind, ItemKind::Track | ItemKind::Photo) {
            old_year.or(up.year)
        } else if same_name {
            up.year.or(old_year)
        } else {
            up.year
        };
        let keep_original = same_name || hand(field::ORIGINAL_TITLE);
        let keep_premiere = same_name || hand(field::PREMIERE);
        // An album an administrator filed under another artist stays there.
        let parent_id = if up.kind == ItemKind::Album && hand("album_artist") {
            tx.conn()
                .query_row(
                    "SELECT parent_id FROM item WHERE id = ?1",
                    [idb(&id)],
                    |r| get_opt_id(r, 0),
                )
                .db()?
                .or(parent_id)
        } else {
            parent_id
        };
        let (old_key, old_parent): (String, Option<Id>) = tx
            .conn()
            .query_row(
                "SELECT content_key, parent_id FROM item WHERE id = ?1",
                [idb(&id)],
                |r| Ok((r.get(0)?, get_opt_id(r, 1)?)),
            )
            .db()?;
        let music = matches!(
            up.kind,
            ItemKind::Artist | ItemKind::Album | ItemKind::Track
        );
        if music && let (Some(old), Some(new)) = (old_parent, parent_id) {
            belongings::went(tx, up.library, old, new)?;
        }
        // A version of a film shares the key of the others; what the scan read is its own one.
        let joined = versions::own_key(tx.conn(), id)?.is_some();
        let content_key = if joined && up.kind == ItemKind::Movie {
            versions::set_own_key(tx, id, &up.content_key)?;
            old_key.clone()
        } else {
            if joined {
                versions::forget(tx, id)?;
            }
            up.content_key.clone()
        };
        if old_key != content_key {
            // Same item, new identity (re-typed or re-matched): the watched state follows.
            if music {
                if same_item_media(tx, id, up)? || same_song(tx.conn(), id, up)? {
                    belongings::key_changed(tx, id, &old_key, &content_key)?;
                }
                belongings::playlists_follow(tx, id, &content_key)?;
            } else if same_item_media(tx, id, up)? {
                keep_user_data(tx, id, &old_key, &content_key)?;
            }
        }
        tx.conn()
            .execute(
                "UPDATE item SET library_id = ?2, kind = ?3, parent_id = ?4, logical_key = ?5, content_key = ?6, title = ?7, \
                 original_title = CASE WHEN ?14 THEN COALESCE(?8, original_title) ELSE ?8 END, sort_title = ?9, year = ?10, \
                 premiere_at = CASE WHEN ?15 THEN COALESCE(?11, premiere_at) ELSE ?11 END, confidence = ?12, modified_at = ?13, \
                 metadata_at = CASE WHEN ?16 THEN NULL ELSE metadata_at END, missing_since = NULL WHERE id = ?1",
                params![
                    idb(&id),
                    idb(&up.library),
                    up.kind.as_str(),
                    parent_id.as_ref().map(idb),
                    up.logical_key,
                    content_key,
                    title,
                    up.original_title,
                    sort_title,
                    year,
                    up.premiere_at,
                    up.confidence.as_str(),
                    now,
                    keep_original,
                    keep_premiere,
                    renamed
                ],
            )
            .db()?;
        if renamed {
            forget_match(tx, id, up.kind)?;
        }
    }
    write_art_row(tx, id, up.kind, up, parent_id)?;
    // A real S/E file at a place a mapped stand-in holds takes it back.
    if up.kind == ItemKind::Episode
        && let (Some(n), Some(p)) = (up.numbers, parent_id)
        && !n.abs_provisional
        && let Some(e) = n.episode
    {
        demote_stand_ins_at(tx, id, p, (e, n.end_episode.unwrap_or(e).max(e)))?;
    }
    for (provider, external_id) in &up.provider_ids {
        tx.conn()
            .execute(
                "INSERT INTO provider_ref(item_id, provider, external_id, fetched_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(item_id, provider) DO UPDATE SET external_id = excluded.external_id, \
                 confidence = CASE WHEN provider_ref.external_id = excluded.external_id THEN provider_ref.confidence ELSE NULL END, fetched_at = excluded.fetched_at \
                 WHERE provider_ref.confidence IS NULL OR provider_ref.confidence < 1.0 OR provider_ref.external_id = excluded.external_id",
                params![idb(&id), provider.as_str(), external_id, now],
            )
            .db()?;
    }
    if up.kind == ItemKind::Movie {
        versions::settle(tx, id)?;
    }
    for f in &up.files {
        file::write_file(tx, id, f)?;
    }
    sync_added_at(tx.conn(), id)?;
    fts_refresh(tx.conn(), id)?;
    tx.touch_item(id);
    Ok(id)
}

/// Another name on disk is how an owner corrects a wrong or missing match: the automatic match and
/// the "no match" memory of the old name go. A match fixed by hand stays.
fn forget_match(tx: &mut Tx<'_>, id: Id, kind: ItemKind) -> Result<()> {
    misc::setting_remove(tx, &engine_domain::meta_state_key(&id))?;
    if matches!(kind, ItemKind::Movie | ItemKind::Series) {
        tx.conn()
            .execute(
                "DELETE FROM provider_ref WHERE item_id = ?1 AND NOT EXISTS \
                 (SELECT 1 FROM provider_ref p WHERE p.item_id = ?1 AND p.confidence >= 1.0)",
                [idb(&id)],
            )
            .db()?;
    }
    Ok(())
}

/// `added_at` follows the files: the item gets the arrival date of its oldest file, and every
/// container above it (season, series, album, artist) the earliest of its content. Items whose
/// files carry no date keep the stamp they got when they were first seen. It never moves forward: a
/// better file in the place of an old one is no new title. A pinned stamp (an imported date) never
/// moves.
fn sync_added_at(c: &Connection, id: Id) -> Result<()> {
    let at: Option<i64> = c
        .query_row(
            "SELECT MIN(created_ms) FROM file WHERE item_id = ?1 AND created_ms IS NOT NULL",
            [idb(&id)],
            |r| r.get(0),
        )
        .db()?;
    let Some(at) = at else { return Ok(()) };
    c.execute(
        "UPDATE item SET added_at = ?2 WHERE id = ?1 AND added_at > ?2 AND added_pinned = 0",
        params![idb(&id), at],
    )
    .db()?;
    c.execute(
        "WITH RECURSIVE up(id, depth) AS (SELECT parent_id, 1 FROM item WHERE id = ?1 \
         UNION ALL SELECT i.parent_id, up.depth + 1 FROM item i JOIN up ON i.id = up.id WHERE up.depth < 64) \
         UPDATE item SET added_at = ?2 WHERE added_at > ?2 AND added_pinned = 0 AND id IN (SELECT id FROM up WHERE id IS NOT NULL)",
        params![idb(&id), at],
    )
    .db()?;
    Ok(())
}

pub fn upsert_batch(tx: &mut Tx<'_>, batch: &[ItemUpsert]) -> Result<Vec<Id>> {
    let mut ids: Vec<Id> = Vec::with_capacity(batch.len());
    for (position, up) in batch.iter().enumerate() {
        let id = upsert_one(tx, up, &ids, position)?;
        ids.push(id);
    }
    Ok(ids)
}

/// `(id, old key, new key)` of a key change, the item itself first.
fn cascade(c: &Connection, id: Id, new_key: &str) -> Result<Vec<(Id, String, String)>> {
    let (kind, old_key): (ItemKind, String) = c
        .query_row(
            "SELECT kind, content_key FROM item WHERE id = ?1",
            [idb(&id)],
            |r| Ok((get_enum::<ItemKind>(r, 0)?, r.get(1)?)),
        )
        .db()?;
    let mut out = vec![(id, old_key.clone(), new_key.to_owned())];
    let wants_tracks = kind == ItemKind::Album;
    let wants_tree = kind == ItemKind::Series;
    if wants_tree || wants_tracks {
        for child in descendants(c, id)? {
            let key: String = c
                .query_row(
                    "SELECT content_key FROM item WHERE id = ?1",
                    [idb(&child)],
                    |r| r.get(0),
                )
                .db()?;
            let rewritten = if wants_tracks {
                let old_prefix = format!("name:track:{old_key}");
                key.strip_prefix(&old_prefix)
                    .map(|rest| format!("name:track:{new_key}{rest}"))
            } else {
                key.strip_prefix(&old_key)
                    .map(|rest| format!("{new_key}{rest}"))
            };
            if let Some(new_child_key) = rewritten {
                out.push((child, key, new_child_key));
            }
        }
    }
    Ok(out)
}

/// Moves the user data of `old_key` to `new_key`. On a clash the two are merged, never
/// replaced: played and favorite are ORed, the play count is the larger, and position, rating
/// and last played come from the newer side (by `last_played_at`, then `updated_at`).
fn move_user_data(tx: &mut Tx<'_>, old_key: &str, new_key: &str) -> Result<()> {
    merge_user_data(tx, old_key, new_key, false)
}

/// What two entries of one title have together, under the key of `into`.
pub(crate) fn merged_data(into: &UserItemData, old: &UserItemData) -> UserItemData {
    let old_is_newer =
        (old.last_played_at, old.updated_at) > (into.last_played_at, into.updated_at);
    let (newer, older) = if old_is_newer {
        (old, into)
    } else {
        (into, old)
    };
    UserItemData {
        user_id: into.user_id,
        content_key: into.content_key.clone(),
        played: old.played || into.played,
        play_count: old.play_count.max(into.play_count),
        position_ms: newer.position_ms,
        position_file: newer.position_file,
        is_favorite: old.is_favorite || into.is_favorite,
        favorited_at: old.favorited_at.max(into.favorited_at),
        rating: newer.rating.or(older.rating),
        last_played_at: newer.last_played_at.or(older.last_played_at),
        updated_at: old.updated_at.max(into.updated_at),
    }
}

/// [`move_user_data`]; with `keep` the old key also keeps what it has.
pub(crate) fn merge_user_data(
    tx: &mut Tx<'_>,
    old_key: &str,
    new_key: &str,
    keep: bool,
) -> Result<()> {
    if old_key == new_key {
        return Ok(());
    }
    let users: Vec<Id> = {
        let mut stmt = tx
            .conn()
            .prepare_cached("SELECT user_id FROM user_item_data WHERE content_key = ?1")
            .db()?;
        stmt.query_map([old_key], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    for user in users {
        let Some(old) = crate::repo::userdata::get(tx.conn(), user, old_key)? else {
            continue;
        };
        let merged = match crate::repo::userdata::get(tx.conn(), user, new_key)? {
            None => UserItemData {
                content_key: new_key.to_owned(),
                ..old
            },
            Some(other) => merged_data(&other, &old),
        };
        if !keep {
            tx.conn()
                .execute(
                    "DELETE FROM user_item_data WHERE user_id = ?1 AND content_key = ?2",
                    params![idb(&user), old_key],
                )
                .db()?;
        }
        crate::repo::userdata::set(tx, &merged)?;
        tx.touch_user_data(user, old_key);
    }
    Ok(())
}

/// Whether an in-place update is plausibly the same thing: the logical key is unchanged, the
/// upsert brings no files (a container), or one of its files is a file the item already has
/// (same name, size and mtime).
fn same_item_media(tx: &mut Tx<'_>, id: Id, up: &ItemUpsert) -> Result<bool> {
    let logical: String = tx
        .conn()
        .query_row(
            "SELECT logical_key FROM item WHERE id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .db()?;
    if logical == up.logical_key || up.files.is_empty() {
        return Ok(true);
    }
    for f in &up.files {
        let hit: Option<i64> = tx
            .conn()
            .query_row(
                "SELECT 1 FROM file WHERE item_id = ?1 AND name = ?2 AND size = ?3 AND mtime_ns = ?4 LIMIT 1",
                params![idb(&id), f.name, to_i64(f.size), f.mtime_ns],
                |r| r.get(0),
            )
            .optional()
            .db()?;
        if hit.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether what is at the place of a song is that song still, though the file is another (new tags, a
/// better copy) and so is its key (another artist of the name, a corrected title): as long as
/// before, and one more thing is as it was; or called as before, and about as long.
fn same_song(c: &Connection, id: Id, up: &ItemUpsert) -> Result<bool> {
    let old: Option<(String, Option<i64>)> = c
        .query_row(
            "SELECT i.logical_key, (SELECT m.duration_ms FROM file f JOIN media_info m ON m.file_id = f.id \
             WHERE f.item_id = i.id AND m.duration_ms > 0 LIMIT 1) FROM item i WHERE i.id = ?1",
            [idb(&id)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .db()?;
    let Some((logical, was)) = old else {
        return Ok(false);
    };
    let (Some(a), Some(b)) = (SongKey::parse(&logical), SongKey::parse(&up.logical_key)) else {
        return Ok(false);
    };
    let now = (up.files.iter())
        .filter_map(|f| f.media.as_ref()?.duration_ms)
        .find(|d| *d > 0);
    let apart = was.zip(now).map(|(a, b)| ((a - b).abs(), a.max(b)));
    let same = one_name(a.title) == one_name(b.title);
    let close = apart.is_none_or(|(d, long)| d * 50 <= long);
    let one_more = a.artist == b.artist || a.album == b.album || (a.disc, a.no) == (b.disc, b.no);
    Ok(
        (same && (close || (a.artist, a.album) == (b.artist, b.album)))
            || (one_more && apart.is_some_and(|(d, _)| d <= 100)),
    )
}

/// Moves the user data from `old_key` to `new_key` unless another item still lives under
/// `old_key` (then that item keeps it).
pub(crate) fn keep_user_data(
    tx: &mut Tx<'_>,
    except: Id,
    old_key: &str,
    new_key: &str,
) -> Result<()> {
    let shared: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM item WHERE content_key = ?1 AND id != ?2 LIMIT 1",
            params![old_key, idb(&except)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if shared.is_some() {
        return Ok(());
    }
    move_user_data(tx, old_key, new_key)
}

/// A file moved from `from` to `to` (a re-typed item gets a new row): when `from` has no file
/// left, `to` inherits its user data, the newer side winning on a clash.
pub(crate) fn inherit_user_data(tx: &mut Tx<'_>, from: Id, to: Id, same_media: bool) -> Result<()> {
    let left: Option<i64> = tx
        .conn()
        .query_row(
            "SELECT 1 FROM file WHERE item_id = ?1 LIMIT 1",
            [idb(&from)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    if left.is_some() {
        return Ok(());
    }
    let key_of = |c: &Connection, id: Id| -> Result<Option<String>> {
        c.query_row(
            "SELECT content_key FROM item WHERE id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .optional()
        .db()
    };
    let (Some(old_key), Some(new_key)) = (key_of(tx.conn(), from)?, key_of(tx.conn(), to)?) else {
        return Ok(());
    };
    if old_key == new_key {
        return Ok(());
    }
    // Only when it is plausibly the same thing: same logical key, or the same media (same
    // size and mtime, or the same duration). A different title dropped over a reused file
    // name starts clean.
    let logical = |id: Id| -> Result<Option<String>> {
        tx.conn()
            .query_row(
                "SELECT logical_key FROM item WHERE id = ?1",
                [idb(&id)],
                |r| r.get(0),
            )
            .optional()
            .db()
    };
    if !same_media && logical(from)? != logical(to)? {
        return Ok(());
    }
    keep_user_data(tx, from, &old_key, &new_key)
}

pub fn set_content_key(tx: &mut Tx<'_>, id: Id, new_key: &str) -> Result<()> {
    if new_key.is_empty() {
        return Err(EngineError::invalid("content_key", "never empty"));
    }
    if !exists(tx.conn(), id)? {
        return Err(EngineError::NotFound);
    }
    if new_key == id.to_string() {
        return Err(EngineError::invalid("content_key", "never the item id"));
    }
    for (item_id, old_key, new_item_key) in cascade(tx.conn(), id, new_key)? {
        tx.conn()
            .execute(
                "UPDATE item SET content_key = ?1 WHERE id = ?2",
                params![new_item_key, idb(&item_id)],
            )
            .db()?;
        tx.touch_item(item_id);
        move_user_data(tx, &old_key, &new_item_key)?;
        belongings::playlists_follow(tx, item_id, &new_item_key)?;
    }
    Ok(())
}

pub fn mark_missing(tx: &mut Tx<'_>, ids: &[Id], at: i64) -> Result<()> {
    for id in ids {
        if !exists(tx.conn(), *id)? {
            return Err(EngineError::NotFound);
        }
    }
    for id in ids {
        tx.conn()
            .execute(
                "UPDATE item SET missing_since = COALESCE(missing_since, ?1) WHERE id = ?2",
                params![at, idb(id)],
            )
            .db()?;
        tx.touch_item(*id);
    }
    Ok(())
}

/// Deletes item rows with files, header data, provider refs, art rows and search rows. User
/// data and redirects stay. With `tombstones` every item is tombstoned and its parent touched.
pub fn delete_items(tx: &mut Tx<'_>, ids: &[Id], tombstones: bool) -> Result<()> {
    let stay = versions::before_delete(tx, ids)?;
    for id in ids {
        let info: Option<(Id, Option<Id>)> = tx
            .conn()
            .query_row(
                "SELECT library_id, parent_id FROM item WHERE id = ?1",
                [idb(id)],
                |r| Ok((get_id(r, 0)?, get_opt_id(r, 1)?)),
            )
            .optional()
            .db()?;
        let Some((library, parent)) = info else {
            continue;
        };
        let files: Vec<Id> = {
            let mut stmt = tx
                .conn()
                .prepare_cached("SELECT id FROM file WHERE item_id = ?1")
                .db()?;
            stmt.query_map([idb(id)], |r| get_id(r, 0))
                .db()?
                .collect::<std::result::Result<_, _>>()
                .db()?
        };
        for f in files {
            file::remove_rows(tx, f)?;
        }
        let c = tx.conn();
        c.execute(
            "DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = ?1)",
            [idb(id)],
        )
        .db()?;
        c.execute(
            "UPDATE item SET parent_id = NULL WHERE parent_id = ?1",
            [idb(id)],
        )
        .db()?;
        // A track names its album beside its parent.
        c.execute(
            "UPDATE track SET album_id = NULL WHERE album_id = ?1",
            [idb(id)],
        )
        .db()?;
        for sql in [
            "DELETE FROM media_segment WHERE item_id = ?1",
            "DELETE FROM media_segment_run WHERE item_id = ?1",
            "DELETE FROM provider_ref WHERE item_id = ?1",
            "DELETE FROM item_value WHERE item_id = ?1",
            "DELETE FROM item_person WHERE item_id = ?1",
            "DELETE FROM collection_item WHERE item_id = ?1 OR collection_id = ?1",
            "DELETE FROM image WHERE owner_kind = 'item' AND owner_id = ?1",
            "DELETE FROM movie WHERE item_id = ?1",
            "DELETE FROM series WHERE item_id = ?1",
            "DELETE FROM season WHERE item_id = ?1",
            "DELETE FROM episode_airs_after WHERE item_id = ?1",
            "DELETE FROM episode WHERE item_id = ?1",
            "DELETE FROM collection WHERE item_id = ?1",
            "DELETE FROM artist WHERE item_id = ?1",
            "DELETE FROM album WHERE item_id = ?1",
            "DELETE FROM track WHERE item_id = ?1",
            "DELETE FROM item WHERE id = ?1",
        ] {
            c.execute(sql, [idb(id)]).db()?;
        }
        if tombstones {
            tx.tombstone_item(*id, library);
            if let Some(p) = parent {
                tx.touch_item(p);
            }
        }
    }
    versions::after_delete(tx, ids, stay)
}

/// See [`engine_domain::ItemRepo::vanished_at_once`]: every scan marks what it misses with one time.
pub fn vanished_at_once(c: &Connection, library: Id) -> Result<bool> {
    let shells = missing::SHELLS;
    c.query_row(
        // lint-security: allow SEC-55 (only the fixed list SHELLS is put in)
        &format!("WITH title AS (SELECT missing_since FROM item WHERE library_id = ?1 AND kind NOT IN {shells}) \
         SELECT EXISTS (SELECT 1 FROM \
             (SELECT count(*) AS n FROM title WHERE missing_since IS NOT NULL GROUP BY missing_since) \
             WHERE n >= 20 AND n * 3 > (SELECT count(*) FROM title WHERE missing_since IS NULL))"),
        [idb(&library)],
        |r| r.get(0),
    )
    .db()
}

pub fn purge_missing_before(tx: &mut Tx<'_>, at: i64) -> Result<u32> {
    purge_missing(tx, None, at, true)
}

/// Like [`purge_missing_before`], but only items (and folder rows) of one library.
pub fn purge_missing_in_library(tx: &mut Tx<'_>, library: Id, at: i64) -> Result<u32> {
    purge_missing(tx, Some(library), at, true)
}

/// `shells`: see [`missing::gone`].
pub fn purge_missing(tx: &mut Tx<'_>, library: Option<Id>, at: i64, shells: bool) -> Result<u32> {
    let lib: Option<Vec<u8>> = library.as_ref().map(|l| idb(l).to_vec());
    let gone = missing::gone(tx.conn(), library, at, shells)?;
    let doomed: Vec<Id> = gone.iter().map(|g| g.id).collect();
    // Parents that stay get a new rev.
    let parents = missing::tops(&gone).filter_map(|g| g.parent);
    delete_items(tx, &doomed, true)?;
    for p in parents {
        tx.touch_item(p);
    }
    // Folder rows that went missing before `at` and hold no file any more go with the items:
    // every scan loads all dir rows of a library and asks for the files of each gone folder, so
    // renamed and deleted folders would otherwise cost a query per scan forever.
    let c = tx.conn();
    c.execute(
        "UPDATE dir SET parent_id = NULL WHERE parent_id IN (SELECT id FROM dir WHERE missing_since < ?1 \
         AND NOT EXISTS (SELECT 1 FROM file f WHERE f.dir_id = dir.id) \
         AND (?2 IS NULL OR library_id = ?2))",
        params![at, lib],
    )
    .db()?;
    c.execute(
        "DELETE FROM dir WHERE missing_since < ?1 AND NOT EXISTS (SELECT 1 FROM file f WHERE f.dir_id = dir.id) \
         AND (?2 IS NULL OR library_id = ?2)",
        params![at, lib],
    )
    .db()?;
    Ok(u32::try_from(doomed.len()).unwrap_or(u32::MAX))
}

pub fn add_redirect(tx: &mut Tx<'_>, old_id: Id, new_id_: Id, reason: &str, at: i64) -> Result<()> {
    if old_id == new_id_ {
        return Err(EngineError::invalid(
            "redirect",
            "old and new id are the same",
        ));
    }
    tx.conn()
        .execute(
            "INSERT OR REPLACE INTO item_redirect(old_id, new_id, reason, at) VALUES (?1, ?2, ?3, ?4)",
            params![idb(&old_id), idb(&new_id_), reason, at],
        )
        .db()?;
    tx.touch_item(old_id);
    tx.bump();
    Ok(())
}

pub fn set_official_rating(tx: &mut Tx<'_>, id: Id, rating: Option<&str>) -> Result<()> {
    if tx
        .conn()
        .execute(
            "UPDATE item SET official_rating = ?1 WHERE id = ?2",
            params![rating, idb(&id)],
        )
        .db()?
        == 0
    {
        return Err(EngineError::NotFound);
    }
    tx.touch_item(id);
    Ok(())
}

#[allow(dead_code)]
pub(crate) fn json_locked(fields: &[String]) -> Result<String> {
    to_json(&fields)
}

/// The `tag` values of an item and of its season and series.
/// The tag `v`, marked when a plugin added it (`engine_domain::PLUGIN_MARK`).
macro_rules! rule_tag_sql {
    () => {
        "CASE WHEN EXISTS (SELECT 1 FROM item_value o WHERE o.item_id = v.item_id \
         AND o.kind = 'plugin_tag' AND ulower(trim(o.value)) = ulower(trim(v.value))) \
         THEN char(1) || v.value ELSE v.value END"
    };
}

/// What the rows `h` of `item_unread` say about `i`, whose parent is `p` and grandparent `g`:
/// `engine_domain::NFO_UNREAD`, or `RATING_UNREAD` while none of the three has a rating.
macro_rules! unread_sql {
    () => {
        "SELECT DISTINCT i.id, char(1) || char(1) || CASE WHEN h.nfo = 1 THEN 'nfo' ELSE 'rating' END \
         FROM item i LEFT JOIN item p ON p.id = i.parent_id LEFT JOIN item g ON g.id = p.parent_id \
         JOIN item_unread h ON h.item_id IN (i.id, p.id, g.id) \
         WHERE (h.nfo = 1 OR (h.rating = 1 AND COALESCE(NULLIF(i.official_rating, ''), \
               NULLIF(p.official_rating, ''), NULLIF(g.official_rating, '')) IS NULL)) AND i.id IN "
    };
}

/// The tags that decide who may see an item. A title that is unread has a mark among them.
pub fn inherited_tags(c: &Connection, id: Id) -> Result<Vec<String>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT DISTINCT ",
            rule_tag_sql!(),
            " FROM item_value v WHERE v.kind = 'tag' AND v.item_id IN ( \
               SELECT ?1 UNION SELECT parent_id FROM item WHERE id = ?1 \
               UNION SELECT parent_id FROM item WHERE id = (SELECT parent_id FROM item WHERE id = ?1))",
        ))
        .db()?;
    let mut tags: Vec<String> = stmt
        .query_map(params![idb(&id)], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    let mut unread = c.prepare_cached(concat!(unread_sql!(), "(?1)")).db()?;
    for mark in unread
        .query_map(params![idb(&id)], |r| r.get::<_, String>(1))
        .db()?
    {
        tags.push(mark.db()?);
    }
    Ok(tags)
}

/// The rating of the parent of each item, or else of its grandparent; items without one are left out.
pub fn ratings_above(c: &Connection, ids: &[Id]) -> Result<HashMap<Id, String>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let sql = format!(
            // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
            "SELECT i.id, COALESCE(NULLIF(p.official_rating, ''), NULLIF(g.official_rating, '')) AS r \
             FROM item i CROSS JOIN item p ON p.id = i.parent_id LEFT JOIN item g ON g.id = p.parent_id \
             WHERE i.id IN ({}) AND r IS NOT NULL",
            marks(chunk.len())
        );
        let mut stmt = c.prepare_cached(&sql).db()?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(id_params(chunk)), |r| {
                Ok((get_id(r, 0)?, r.get::<_, String>(1)?))
            })
            .db()?;
        for row in rows {
            let (id, rating) = row.db()?;
            out.insert(id, rating);
        }
    }
    Ok(out)
}

/// The marks of [`inherited_tags_many`] alone. Most of the time nothing is unread: then it is one look.
pub fn unread_marks_many(c: &Connection, ids: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
    let mut out: HashMap<Id, Vec<String>> = HashMap::new();
    let any: bool = c
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM item_unread)")
        .db()?
        .query_row([], |r| r.get(0))
        .db()?;
    if any {
        for chunk in ids.chunks(CHUNK) {
            let sql = format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "{}({})",
                unread_sql!(),
                marks(chunk.len())
            );
            read_marks(c, &sql, chunk, &mut out)?;
        }
    }
    Ok(out)
}

fn read_marks(
    c: &Connection,
    sql: &str,
    ids: &[Id],
    out: &mut HashMap<Id, Vec<String>>,
) -> Result<()> {
    let mut stmt = c.prepare_cached(sql).db()?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(id_params(ids)), |r| {
            Ok((get_id(r, 0)?, r.get::<_, String>(1)?))
        })
        .db()?;
    for row in rows {
        let (id, tag) = row.db()?;
        out.entry(id).or_default().push(tag);
    }
    Ok(())
}

/// [`inherited_tags`] for many items, one statement per chunk.
pub fn inherited_tags_many(c: &Connection, ids: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
    let mut out: HashMap<Id, Vec<String>> = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let tags = format!(
            // lint-security: allow SEC-55 (only "?" placeholders and a fixed text are interpolated)
            "SELECT DISTINCT i.id, {} FROM item i LEFT JOIN item p ON p.id = i.parent_id \
                 JOIN item_value v ON v.kind = 'tag' AND v.item_id IN (i.id, i.parent_id, p.parent_id) \
                 WHERE i.id IN ({})",
            rule_tag_sql!(),
            marks(chunk.len())
        );
        // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
        let unread = format!("{}({})", unread_sql!(), marks(chunk.len()));
        for sql in [tags, unread] {
            read_marks(c, &sql, chunk, &mut out)?;
        }
    }
    Ok(out)
}

/// Every distinct tag, lower-cased and sorted (at most 500).
pub fn all_tags(c: &Connection) -> Result<Vec<String>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT DISTINCT ulower(trim(value)) AS t FROM item_value \
             WHERE kind = 'tag' AND trim(value) <> '' ORDER BY t LIMIT 500",
        )
        .db()?;
    stmt.query_map([], |r| r.get(0))
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// `None`: not a stand-in episode; `Some(mapped)` otherwise.
pub fn abs_state(c: &Connection, id: Id) -> Result<Option<bool>> {
    let m: Option<i64> = c
        .query_row(
            "SELECT mapped FROM episode_abs WHERE item_id = ?1",
            [idb(&id)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    Ok(m.map(|m| m != 0))
}

/// The season `season` of a series, made when missing and visible again when it was hidden
/// (with its series). The keys are the scanner's, so a later scan finds the same item.
fn ensure_season(tx: &mut Tx<'_>, library: Id, series_id: Id, season: u32) -> Result<Id> {
    let c = tx.conn();
    let found: Option<Id> = c
        .query_row(
            "SELECT i.id FROM item i JOIN season s ON s.item_id = i.id WHERE i.parent_id = ?1 AND s.number = ?2 \
             ORDER BY i.missing_since IS NOT NULL LIMIT 1",
            params![idb(&series_id), season],
            |r| get_id(r, 0),
        )
        .optional()
        .db()?;
    let target = match found {
        Some(t) => t,
        None => {
            let series_key: String = c
                .query_row(
                    "SELECT content_key FROM item WHERE id = ?1",
                    [idb(&series_id)],
                    |r| r.get(0),
                )
                .db()?;
            let content = format!("{series_key}:S{season}");
            let title = if season == 0 {
                "Specials".to_owned()
            } else {
                format!("Season {season}")
            };
            let up = ItemUpsert {
                library,
                kind: ItemKind::Season,
                parent: Some(ParentRef::Existing(series_id)),
                existing: None,
                logical_key: format!("season:{content}"),
                content_key: content,
                sort_title: title.to_lowercase(),
                title,
                original_title: None,
                year: None,
                premiere_at: None,
                numbers: Some(Numbers {
                    season: Some(season),
                    ..Numbers::default()
                }),
                confidence: Confidence::Strict,
                provider_ids: Vec::new(),
                files: Vec::new(),
            };
            upsert_one(tx, &up, &[], 0)?
        }
    };
    tx.conn()
        .execute(
            "UPDATE item SET missing_since = NULL WHERE id IN (?1, ?2) AND missing_since IS NOT NULL",
            params![idb(&target), idb(&series_id)],
        )
        .db()?;
    Ok(target)
}

/// Whether a visible episode other than `except` has this number in this season item.
fn live_episode_at(c: &Connection, season_item: Id, number: u32, except: Id) -> Result<bool> {
    let n: Option<i64> = c
        .query_row(
            "SELECT 1 FROM item i JOIN episode e ON e.item_id = i.id WHERE i.parent_id = ?1 \
             AND ?2 BETWEEN e.number AND MAX(e.number, COALESCE(e.end_number, 0)) \
             AND i.id <> ?3 AND i.missing_since IS NULL AND i.kind = 'episode' LIMIT 1",
            params![idb(&season_item), number, idb(&except)],
            |r| r.get(0),
        )
        .optional()
        .db()?;
    Ok(n.is_some())
}

/// A real S/E file arrived at a place a mapped stand-in holds: the stand-in goes back to its
/// stand-in place (season 1, its absolute number), so the place never shows two episodes. A double
/// episode holds every place from its first number to its last.
fn demote_stand_ins_at(
    tx: &mut Tx<'_>,
    real: Id,
    season_item: Id,
    (first, last): (u32, u32),
) -> Result<()> {
    let c = tx.conn();
    let mut stmt = c
        .prepare(
            "SELECT i.id, e.abs_number FROM item i JOIN episode e ON e.item_id = i.id \
             JOIN episode_abs a ON a.item_id = i.id AND a.mapped = 1 \
             WHERE i.parent_id = ?1 AND e.number BETWEEN ?2 AND ?4 AND i.id <> ?3 AND e.abs_number IS NOT NULL",
        )
        .db()?;
    let rows: Vec<(Id, u32)> = stmt
        .query_map(params![idb(&season_item), first, idb(&real), last], |r| {
            Ok((get_id(r, 0)?, r.get::<_, i64>(1)? as u32))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?;
    drop(stmt);
    if rows.is_empty() {
        return Ok(());
    }
    let (library, series): (Id, Option<Id>) = c
        .query_row(
            "SELECT library_id, parent_id FROM item WHERE id = ?1",
            [idb(&season_item)],
            |r| Ok((get_id(r, 0)?, get_opt_id(r, 1)?)),
        )
        .db()?;
    let Some(series) = series else { return Ok(()) };
    let home = ensure_season(tx, library, series, 1)?;
    for (stand_in, abs) in rows {
        let c = tx.conn();
        c.execute(
            "UPDATE item SET parent_id = ?2 WHERE id = ?1",
            params![idb(&stand_in), idb(&home)],
        )
        .db()?;
        c.execute(
            "UPDATE episode SET season_number = 1, number = ?2 WHERE item_id = ?1",
            params![idb(&stand_in), abs],
        )
        .db()?;
        c.execute(
            "UPDATE episode_abs SET mapped = 0 WHERE item_id = ?1",
            [idb(&stand_in)],
        )
        .db()?;
        tx.touch_item(stand_in);
    }
    Ok(())
}

/// Moves a stand-in episode to its real season and number (see `ItemRepo::map_abs_episode`).
/// A visible episode already at that place wins: the stand-in stays where it is.
pub fn map_abs_episode(tx: &mut Tx<'_>, id: Id, season: u32, number: u32) -> Result<bool> {
    if abs_state(tx.conn(), id)? != Some(false) {
        return Ok(false);
    }
    let c = tx.conn();
    let (library, season_item): (Id, Option<Id>) = c
        .query_row(
            "SELECT library_id, parent_id FROM item WHERE id = ?1",
            [idb(&id)],
            |r| Ok((get_id(r, 0)?, get_opt_id(r, 1)?)),
        )
        .db()?;
    let series: Option<Id> = match season_item {
        Some(s) => c
            .query_row("SELECT parent_id FROM item WHERE id = ?1", [idb(&s)], |r| {
                get_opt_id(r, 0)
            })
            .db()?,
        None => None,
    };
    let Some(series_id) = series else {
        return Ok(false);
    };
    let existing: Option<Id> = c
        .query_row(
            "SELECT i.id FROM item i JOIN season s ON s.item_id = i.id WHERE i.parent_id = ?1 AND s.number = ?2 LIMIT 1",
            params![idb(&series_id), season],
            |r| get_id(r, 0),
        )
        .optional()
        .db()?;
    if let Some(t) = existing
        && live_episode_at(c, t, number, id)?
    {
        return Ok(false);
    }
    let target = ensure_season(tx, library, series_id, season)?;
    let c = tx.conn();
    c.execute(
        "UPDATE item SET parent_id = ?2 WHERE id = ?1",
        params![idb(&id), idb(&target)],
    )
    .db()?;
    c.execute(
        "UPDATE episode SET season_number = ?2, number = ?3 WHERE item_id = ?1",
        params![idb(&id), season, number],
    )
    .db()?;
    c.execute(
        "UPDATE episode_abs SET mapped = 1 WHERE item_id = ?1",
        [idb(&id)],
    )
    .db()?;
    // The stand-in season the episode left is hidden when nothing visible is left in it.
    if let Some(old) = season_item.filter(|o| *o != target) {
        let now = tx.now();
        tx.conn()
            .execute(
                "UPDATE item SET missing_since = COALESCE(missing_since, ?2) WHERE id = ?1 AND kind = 'season' \
                 AND NOT EXISTS (SELECT 1 FROM item WHERE parent_id = ?1 AND kind <> 'extra' AND missing_since IS NULL)",
                params![idb(&old), now],
            )
            .db()?;
    }
    tx.touch_item(id);
    Ok(true)
}
