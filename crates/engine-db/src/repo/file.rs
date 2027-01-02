use engine_domain::{
    EngineError, FileRow, FileUpsert, Id, Result, StreamKind, StreamRow, Tier1Info,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::repo::dir;
use crate::sql::{DbResult, get_enum, get_id, get_opt_id, idb, to_i64};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "f.id, f.dir_id, f.name, f.size, f.mtime_ns, f.kind, f.item_id, f.part_no, f.version_label, f.probe_tier, f.missing_since, f.unreadable_since, f.inode"
    };
}

pub(crate) fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileRow> {
    Ok(FileRow {
        id: get_id(r, 0)?,
        dir_id: get_id(r, 1)?,
        name: r.get(2)?,
        size: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
        mtime_ns: r.get(4)?,
        kind: get_enum(r, 5)?,
        item_id: get_opt_id(r, 6)?,
        part_no: r
            .get::<_, Option<i64>>(7)?
            .and_then(|v| u32::try_from(v).ok()),
        version_label: r.get(8)?,
        probe_tier: u8::try_from(r.get::<_, i64>(9)?).unwrap_or(0),
        missing_since: r.get(10)?,
        unreadable_since: r.get(11)?,
        inode: r
            .get::<_, Option<i64>>(12)?
            .and_then(|v| u64::try_from(v).ok()),
    })
}

pub fn find_by_dir_name(c: &Connection, dir_id: Id, name: &str) -> Result<Option<FileRow>> {
    c.query_row(
        concat!(
            "SELECT ",
            cols!(),
            " FROM file f WHERE f.dir_id = ?1 AND f.name = ?2"
        ),
        params![idb(&dir_id), name],
        map,
    )
    .optional()
    .db()
}

/// The library item of the file at an absolute path (its folder's path plus its name), if the scan has
/// it. A file the scan has marked missing does not count.
pub fn item_of_path(c: &Connection, path: &std::path::Path) -> Result<Option<Id>> {
    let (Some(dir), Some(name)) = (
        path.parent().map(|p| p.to_string_lossy().into_owned()),
        path.file_name().map(|n| n.to_string_lossy().into_owned()),
    ) else {
        return Ok(None);
    };
    let r = c
        .query_row(
            concat!(
                "SELECT ",
                cols!(),
                " FROM file f JOIN dir d ON d.id = f.dir_id \
                 WHERE d.path = ?1 AND f.name = ?2 AND f.missing_since IS NULL LIMIT 1"
            ),
            params![dir, name],
            map,
        )
        .optional()
        .db()?;
    Ok(r.and_then(|f| f.item_id))
}

pub fn find_by_inode(
    c: &Connection,
    library: Id,
    size: u64,
    mtime_ns: i64,
    inode: u64,
) -> Result<Vec<FileRow>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM file f JOIN dir d ON d.id = f.dir_id \
             WHERE d.library_id = ?1 AND f.size = ?2 AND f.mtime_ns = ?3 AND f.inode = ?4 \
             AND f.missing_since IS NOT NULL ORDER BY f.rowid"
        ))
        .db()?;
    stmt.query_map(
        params![idb(&library), to_i64(size), mtime_ns, to_i64(inode)],
        map,
    )
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// Files that were never probed and videos whose item has no primary image yet (see
/// `FileRepo::needing_probe`).
pub fn needing_probe(
    c: &Connection,
    library: Id,
    frame_grabs: bool,
    limit: u32,
) -> Result<Vec<(std::path::PathBuf, String)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT d.path, f.name FROM file f JOIN dir d ON d.id = f.dir_id \
             WHERE d.library_id = ?1 AND f.item_id IS NOT NULL \
             AND f.missing_since IS NULL AND f.unreadable_since IS NULL \
             AND d.missing_since IS NULL AND d.unreadable_since IS NULL \
             AND (f.probe_tier = 0 OR (?3 AND f.kind = 'video' AND NOT EXISTS (SELECT 1 FROM image g \
                  WHERE g.owner_kind = 'item' AND g.owner_id = f.item_id AND g.kind = 'primary'))) \
             ORDER BY f.rowid LIMIT ?2",
        )
        .db()?;
    stmt.query_map(params![idb(&library), i64::from(limit), frame_grabs], |r| {
        Ok((std::path::PathBuf::from(r.get::<_, String>(0)?), r.get(1)?))
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// See `FileRepo::needing_tags`.
pub fn needing_tags(
    c: &Connection,
    library: Id,
    limit: u32,
) -> Result<Vec<(std::path::PathBuf, String)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT d.path, f.name FROM file f JOIN dir d ON d.id = f.dir_id \
             LEFT JOIN media_tag_version m ON m.file_id = f.id \
             WHERE d.library_id = ?1 AND f.kind = 'audio' AND f.item_id IS NOT NULL AND f.probe_tier >= 1 \
             AND f.missing_since IS NULL AND f.unreadable_since IS NULL \
             AND d.missing_since IS NULL AND d.unreadable_since IS NULL \
             AND COALESCE(m.ver, 0) < ?3 ORDER BY f.rowid LIMIT ?2",
        )
        .db()?;
    stmt.query_map(
        params![
            idb(&library),
            i64::from(limit),
            engine_domain::upsert::TAGS_VERSION
        ],
        |r| Ok((std::path::PathBuf::from(r.get::<_, String>(0)?), r.get(1)?)),
    )
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

/// See `FileRepo::needing_cover`.
pub fn needing_cover(
    c: &Connection,
    library: Id,
    limit: u32,
) -> Result<Vec<(std::path::PathBuf, String)>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT d.path, f.name FROM file f JOIN dir d ON d.id = f.dir_id JOIN item i ON i.id = f.item_id \
             WHERE d.library_id = ?1 AND f.kind = 'audio' AND f.probe_tier >= 1 \
             AND f.missing_since IS NULL AND f.unreadable_since IS NULL \
             AND d.missing_since IS NULL AND d.unreadable_since IS NULL \
             AND NOT EXISTS (SELECT 1 FROM image g WHERE g.owner_kind = 'item' \
                  AND g.owner_id IN (f.item_id, i.parent_id) AND g.kind IN ('primary','poster')) \
             ORDER BY f.rowid LIMIT ?2",
        )
        .db()?;
    stmt.query_map(params![idb(&library), i64::from(limit)], |r| {
        Ok((std::path::PathBuf::from(r.get::<_, String>(0)?), r.get(1)?))
    })
    .db()?
    .collect::<std::result::Result<_, _>>()
    .db()
}

pub fn get(c: &Connection, id: Id) -> Result<Option<FileRow>> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM file f WHERE f.id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()
}

pub fn list_dir(c: &Connection, dir_id: Id) -> Result<Vec<FileRow>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM file f WHERE f.dir_id = ?1 ORDER BY f.rowid"
        ))
        .db()?;
    stmt.query_map([idb(&dir_id)], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

pub fn list_all(c: &Connection) -> Result<Vec<FileRow>> {
    let mut stmt = c
        .prepare_cached(concat!("SELECT ", cols!(), " FROM file f ORDER BY f.rowid"))
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The files of an item in insertion order.
pub fn of_item(c: &Connection, item: Id) -> Result<Vec<FileRow>> {
    let mut stmt = c
        .prepare_cached(concat!(
            "SELECT ",
            cols!(),
            " FROM file f WHERE f.item_id = ?1 \
              OR f.id = (SELECT file_id FROM cue_track WHERE item_id = ?1) ORDER BY f.rowid"
        ))
        .db()?;
    stmt.query_map([idb(&item)], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

/// The files of several items, each in insertion order, one statement per chunk of 500 items.
pub fn of_items(
    c: &Connection,
    items: &[Id],
) -> Result<std::collections::HashMap<Id, Vec<FileRow>>> {
    let mut out: std::collections::HashMap<Id, Vec<FileRow>> = std::collections::HashMap::new();
    for chunk in items.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT {} FROM file f WHERE f.item_id IN ({marks}) ORDER BY f.rowid",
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
            let row = row.db()?;
            if let Some(item) = row.item_id {
                out.entry(item).or_default().push(row);
            }
        }
        // A cue sheet track has no file of its own: its slice names the album file.
        let mut stmt = c
            .prepare_cached(&format!(
                // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT {}, ct.item_id FROM cue_track ct JOIN file f ON f.id = ct.file_id \
                 WHERE ct.item_id IN ({marks})",
                cols!()
            ))
            .db()?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec())),
                |r| Ok((get_id(r, 13)?, map(r)?)),
            )
            .db()?;
        for row in rows {
            let (item, file) = row.db()?;
            let list = out.entry(item).or_default();
            if !list.iter().any(|f| f.id == file.id) {
                list.push(file);
            }
        }
    }
    Ok(out)
}

/// Stored durations (above 0) of the given files, one statement per chunk of 500.
pub fn durations(c: &Connection, files: &[Id]) -> Result<std::collections::HashMap<Id, i64>> {
    let mut out = std::collections::HashMap::new();
    for chunk in files.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut stmt = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT file_id, duration_ms FROM media_info WHERE duration_ms > 0 AND file_id IN ({marks})"
            ))
            .db()?;
        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec())),
                |r| Ok((get_id(r, 0)?, r.get::<_, i64>(1)?)),
            )
            .db()?;
        for row in rows {
            let (id, ms) = row.db()?;
            out.insert(id, ms);
        }
    }
    Ok(out)
}

pub fn preview_worth(c: &Connection) -> Result<std::collections::HashMap<Id, i64>> {
    let mut stmt = c
        .prepare_cached(
            "SELECT f.id, MAX(COALESCE(i.added_at, 0), COALESCE(p.last, 0)) \
               + MIN(COALESCE(p.plays, 0), 12) * 2592000000 \
             FROM file f LEFT JOIN item i ON i.id = f.item_id \
             LEFT JOIN (SELECT content_key, MAX(last_played_at) AS last, SUM(play_count) AS plays \
               FROM user_item_data GROUP BY content_key) p ON p.content_key = i.content_key \
             WHERE f.kind = 'video'",
        )
        .db()?;
    stmt.query_map([], |r| Ok((get_id(r, 0)?, r.get::<_, i64>(1)?)))
        .db()?
        .map(|r| r.db())
        .collect()
}

pub fn media_info(c: &Connection, file: Id) -> Result<Option<Tier1Info>> {
    Ok(media_infos(c, &[file])?.remove(&file))
}

/// The stored header data of the given files, three statements per chunk of 500.
pub fn media_infos(
    c: &Connection,
    files: &[Id],
) -> Result<std::collections::HashMap<Id, Tier1Info>> {
    let mut out = std::collections::HashMap::with_capacity(files.len());
    for chunk in files.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let ids = || rusqlite::params_from_iter(chunk.iter().map(|i| idb(i).to_vec()));
        let mut heads = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT file_id, container, duration_ms, bitrate, probe_json FROM media_info WHERE file_id IN ({marks})"
            ))
            .db()?;
        let rows = heads
            .query_map(ids(), |r| {
                let tags: Option<String> = r.get(4)?;
                Ok((
                    get_id(r, 0)?,
                    Tier1Info {
                        container: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        duration_ms: r.get(2)?,
                        bitrate: r.get(3)?,
                        streams: Vec::new(),
                        tags: tags.and_then(|j| serde_json::from_str(&j).ok()),
                    },
                ))
            })
            .db()?;
        for row in rows {
            let (id, info) = row.db()?;
            out.insert(id, info);
        }
        let mut streams = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT idx, kind, codec, profile, level, language, title, is_default, is_forced, is_hi, is_external, \
                 external_path, width, height, bit_depth, frame_rate, channels, sample_rate, channel_layout, video_range, \
                 dv_profile, dv_level, dv_bl_compat_id, dv_el_present, hdr10plus, color_primaries, color_transfer, \
                 color_space, color_range, bit_rate, file_id FROM media_stream WHERE file_id IN ({marks}) ORDER BY file_id, idx"
            ))
            .db()?;
        let rows = streams
            .query_map(ids(), |r| Ok((get_id(r, 30)?, stream_row(r)?)))
            .db()?;
        for row in rows {
            let (id, s) = row.db()?;
            if let Some(i) = out.get_mut(&id) {
                i.streams.push(s);
            }
        }
        let mut facts = c
            .prepare_cached(&format!( // lint-security: allow SEC-55 (only "?" placeholders are interpolated)
                "SELECT file_id, idx, field_order, rotation, sar FROM media_stream_video WHERE file_id IN ({marks})"
            ))
            .db()?;
        let rows = facts
            .query_map(ids(), |r| {
                Ok((
                    get_id(r, 0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .db()?;
        for row in rows {
            let (id, idx, field_order, rotation, sar) = row.db()?;
            let of = out.get_mut(&id).map(|i| &mut i.streams);
            if let Some(s) = of.and_then(|v| v.iter_mut().find(|s| i64::from(s.idx) == idx)) {
                s.field_order = field_order;
                s.rotation = rotation.and_then(|v| i32::try_from(v).ok());
                s.sar = sar;
            }
        }
    }
    Ok(out)
}

/// A stream as [`media_infos`] selects it.
fn stream_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StreamRow> {
    let u = |v: Option<i64>| v.and_then(|x| u32::try_from(x).ok());
    let kind: Option<String> = r.get(1)?;
    Ok(StreamRow {
        idx: u32::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
        kind: kind
            .and_then(|k| serde_json::from_value::<StreamKind>(serde_json::Value::String(k)).ok()),
        codec: r.get(2)?,
        profile: r.get(3)?,
        level: r
            .get::<_, Option<i64>>(4)?
            .and_then(|v| i32::try_from(v).ok()),
        language: r.get(5)?,
        title: r.get(6)?,
        is_default: r.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
        is_forced: r.get::<_, Option<i64>>(8)?.unwrap_or(0) != 0,
        is_hi: r.get::<_, Option<i64>>(9)?.unwrap_or(0) != 0,
        is_external: r.get::<_, Option<i64>>(10)?.unwrap_or(0) != 0,
        external_path: r.get(11)?,
        width: u(r.get(12)?),
        height: u(r.get(13)?),
        bit_depth: u(r.get(14)?),
        frame_rate: r.get(15)?,
        channels: u(r.get(16)?),
        sample_rate: u(r.get(17)?),
        channel_layout: r.get(18)?,
        video_range: r.get(19)?,
        dv_profile: u(r.get(20)?),
        dv_level: u(r.get(21)?),
        dv_bl_compat_id: u(r.get(22)?),
        dv_el_present: r.get::<_, Option<i64>>(23)?.map(|v| v != 0),
        hdr10plus: r.get::<_, Option<i64>>(24)?.map(|v| v != 0),
        color_primaries: r.get(25)?,
        color_transfer: r.get(26)?,
        color_space: r.get(27)?,
        color_range: r.get(28)?,
        bit_rate: r.get(29)?,
        ..StreamRow::default()
    })
}

/// Replaces the header data of a file.
pub fn write_media(tx: &Tx<'_>, file: Id, info: &Tier1Info) -> Result<()> {
    let c = tx.conn();
    c.execute("DELETE FROM media_stream WHERE file_id = ?1", [idb(&file)])
        .db()?;
    c.execute(
        "DELETE FROM media_stream_video WHERE file_id = ?1",
        [idb(&file)],
    )
    .db()?;
    c.execute(
        "INSERT OR REPLACE INTO media_info(file_id, container, duration_ms, bitrate, probed_at, probe_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            idb(&file),
            info.container,
            info.duration_ms,
            info.bitrate,
            tx.now(),
            info.tags
                .as_ref()
                .and_then(|t| serde_json::to_string(t).ok())
        ],
    )
    .db()?;
    c.execute(
        "INSERT OR REPLACE INTO media_tag_version(file_id, ver) VALUES (?1, ?2)",
        params![idb(&file), engine_domain::upsert::TAGS_VERSION],
    )
    .db()?;
    let mut ins = c
        .prepare_cached(
            "INSERT INTO media_stream(file_id, idx, kind, codec, profile, level, language, title, is_default, is_forced, is_hi, \
             is_external, external_path, width, height, bit_depth, frame_rate, channels, sample_rate, channel_layout, video_range, \
             dv_profile, dv_level, dv_bl_compat_id, dv_el_present, hdr10plus, color_primaries, color_transfer, color_space, \
             color_range, bit_rate) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31)",
        )
        .db()?;
    let mut facts_ins = c
        .prepare_cached(
            "INSERT INTO media_stream_video(file_id, idx, field_order, rotation, sar) VALUES (?1,?2,?3,?4,?5)",
        )
        .db()?;
    for s in &info.streams {
        let kind = s.kind.map(|k| match k {
            StreamKind::Video => "video",
            StreamKind::Audio => "audio",
            StreamKind::Subtitle => "subtitle",
            StreamKind::Attachment => "attachment",
        });
        ins.execute(params![
            idb(&file),
            i64::from(s.idx),
            kind,
            s.codec,
            s.profile,
            s.level,
            s.language,
            s.title,
            i64::from(s.is_default),
            i64::from(s.is_forced),
            i64::from(s.is_hi),
            i64::from(s.is_external),
            s.external_path,
            s.width,
            s.height,
            s.bit_depth,
            s.frame_rate,
            s.channels,
            s.sample_rate,
            s.channel_layout,
            s.video_range,
            s.dv_profile,
            s.dv_level,
            s.dv_bl_compat_id,
            s.dv_el_present.map(i64::from),
            s.hdr10plus.map(i64::from),
            s.color_primaries,
            s.color_transfer,
            s.color_space,
            s.color_range,
            s.bit_rate
        ])
        .db()?;
        if s.field_order.is_some() || s.rotation.is_some() || s.sar.is_some() {
            facts_ins
                .execute(params![
                    idb(&file),
                    i64::from(s.idx),
                    s.field_order,
                    s.rotation,
                    s.sar
                ])
                .db()?;
        }
    }
    Ok(())
}

/// Writes one file of an item (`(dir, name)` keeps its id; `existing_file` moves a row).
/// The stored duration of `file` and the new one differ by at most 2 %.
fn close_duration(c: &Connection, file: Id, new: Option<&Tier1Info>) -> bool {
    let Some(new_ms) = new.and_then(|i| i.duration_ms).filter(|d| *d > 0) else {
        return false;
    };
    let old: Option<i64> = c
        .query_row(
            "SELECT duration_ms FROM media_info WHERE file_id = ?1",
            [idb(&file)],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten();
    old.filter(|d| *d > 0)
        .is_some_and(|o| (o - new_ms).abs() * 50 <= o.max(new_ms))
}

pub fn write_file(tx: &mut Tx<'_>, item: Id, file: &FileUpsert) -> Result<Id> {
    let dir_id = dir::ensure(tx, &file.dir)?;
    let at_target = find_by_dir_name(tx.conn(), dir_id, &file.name)?.map(|f| f.id);
    let file_id = match (file.existing_file, at_target) {
        (Some(moved), at) => {
            if get(tx.conn(), moved)?.is_none() {
                return Err(EngineError::NotFound);
            }
            if at.is_some_and(|other| other != moved) {
                return Err(EngineError::invalid(
                    "files",
                    format!("{} already holds another file row", file.name),
                ));
            }
            moved
        }
        (None, Some(found)) => found,
        (None, None) => new_id(),
    };
    // The previous owner of a re-assigned file changes too.
    let before = get(tx.conn(), file_id)?;
    let previous = before
        .as_ref()
        .and_then(|f| f.item_id)
        .filter(|old| *old != item);
    let same_media = match (&before, previous) {
        (Some(b), Some(_)) => {
            (b.size == file.size && b.mtime_ns == file.mtime_ns)
                || close_duration(tx.conn(), file_id, file.media.as_ref())
        }
        _ => false,
    };
    if let Some(old) = previous {
        tx.touch_item(old);
    }
    tx.conn()
        .execute(
            "INSERT INTO file(id, dir_id, name, size, mtime_ns, kind, item_id, part_no, version_label, probe_tier, inode, created_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT(id) DO UPDATE SET dir_id = excluded.dir_id, name = excluded.name, size = excluded.size, \
             mtime_ns = excluded.mtime_ns, kind = excluded.kind, item_id = excluded.item_id, part_no = excluded.part_no, \
             version_label = excluded.version_label, probe_tier = excluded.probe_tier, inode = excluded.inode, \
             created_ms = COALESCE(excluded.created_ms, created_ms), \
             missing_since = NULL, unreadable_since = NULL",
            params![
                idb(&file_id),
                idb(&dir_id),
                file.name,
                to_i64(file.size),
                file.mtime_ns,
                file.kind.as_str(),
                idb(&item),
                file.part_no,
                file.version_label,
                i64::from(file.probe_tier),
                file.inode.map(to_i64),
                file.created_ms
            ],
        )
        .db()?;
    if let Some(old) = previous {
        super::item::inherit_user_data(tx, old, item, same_media)?;
    }
    if file.kind == engine_domain::FileKind::Video {
        let changed = before
            .as_ref()
            .is_some_and(|b| (b.size, b.mtime_ns) != (file.size, file.mtime_ns));
        if before.as_ref().is_some_and(|b| b.size != file.size) {
            // Chapters and intro times were read from the old content. A new date alone does not
            // take them away: the new search replaces them.
            tx.conn()
                .execute("DELETE FROM chapter WHERE file_id = ?1", [idb(&file_id)])
                .db()?;
            tx.conn()
                .execute(
                    "DELETE FROM media_segment WHERE item_id = ?1 AND source IN ('chapter', 'fingerprint') \
                     AND NOT EXISTS (SELECT 1 FROM file WHERE item_id = ?1 AND id <> ?2 \
                         AND kind = 'video' AND missing_since IS NULL)",
                    params![idb(&item), idb(&file_id)],
                )
                .db()?;
        }
        if changed || before.is_none() {
            // The search for them runs again.
            tx.conn()
                .execute(
                    "DELETE FROM media_segment_run WHERE item_id = ?1",
                    [idb(&item)],
                )
                .db()?;
        }
    }
    if let Some(info) = &file.media {
        write_media(tx, file_id, info)?;
    }
    Ok(file_id)
}

pub fn set_probe(tx: &mut Tx<'_>, file: Id, info: &Tier1Info) -> Result<()> {
    if get(tx.conn(), file)?.is_none() {
        return Err(EngineError::NotFound);
    }
    tx.conn()
        .execute(
            "UPDATE file SET probe_tier = MAX(probe_tier, 1) WHERE id = ?1",
            [idb(&file)],
        )
        .db()?;
    write_media(tx, file, info)?;
    tx.touch_file(file)
}

fn mark(tx: &mut Tx<'_>, file: Id, at: i64, missing: bool) -> Result<()> {
    let sql = if missing {
        "UPDATE file SET missing_since = ?1 WHERE id = ?2"
    } else {
        "UPDATE file SET unreadable_since = ?1 WHERE id = ?2"
    };
    if tx.conn().execute(sql, params![at, idb(&file)]).db()? == 0 {
        return Err(EngineError::NotFound);
    }
    tx.touch_file(file)
}

pub fn mark_missing(tx: &mut Tx<'_>, file: Id, at: i64) -> Result<()> {
    mark(tx, file, at, true)
}

pub fn mark_unreadable(tx: &mut Tx<'_>, file: Id, at: i64) -> Result<()> {
    mark(tx, file, at, false)
}

/// See `FileRepo::retry_unreadable`.
pub fn retry_unreadable(tx: &mut Tx<'_>, files: &[Id]) -> Result<()> {
    for f in files {
        let n = tx
            .conn()
            .execute(
                "UPDATE file SET unreadable_since = NULL, probe_tier = 0 WHERE id = ?1 AND unreadable_since IS NOT NULL",
                [idb(f)],
            )
            .db()?;
        if n > 0 {
            tx.touch_file(*f)?;
        }
    }
    Ok(())
}

/// Deletes a file row with its header data; the owning item gets a new rev.
pub fn delete(tx: &mut Tx<'_>, file: Id) -> Result<()> {
    if get(tx.conn(), file)?.is_none() {
        return Err(EngineError::NotFound);
    }
    tx.touch_file(file)?;
    remove_rows(tx, file)
}

/// Deletes a file row and everything that hangs on it, without touching anything.
pub fn remove_rows(tx: &Tx<'_>, file: Id) -> Result<()> {
    let c = tx.conn();
    for sql in [
        "DELETE FROM media_stream WHERE file_id = ?1",
        "DELETE FROM media_stream_video WHERE file_id = ?1",
        "DELETE FROM media_info WHERE file_id = ?1",
        "DELETE FROM media_tag_version WHERE file_id = ?1",
        "DELETE FROM chapter WHERE file_id = ?1",
        "DELETE FROM cue_track WHERE file_id = ?1",
        "DELETE FROM file WHERE id = ?1",
    ] {
        c.execute(sql, [idb(&file)]).db()?;
    }
    Ok(())
}

/// Chapter marks of a file, in order.
pub fn chapters(c: &Connection, file: Id) -> Result<Vec<(i64, Option<String>)>> {
    let mut stmt = c
        .prepare_cached("SELECT start_ms, name FROM chapter WHERE file_id = ?1 ORDER BY idx")
        .db()?;
    stmt.query_map([idb(&file)], |r| Ok((r.get(0)?, r.get(1)?)))
        .db()?
        .collect::<std::result::Result<Vec<_>, _>>()
        .db()
}

/// Replaces the chapter marks of a file (at most 500 are kept).
pub fn set_chapters(tx: &mut Tx<'_>, file: Id, chapters: &[(i64, Option<String>)]) -> Result<()> {
    if get(tx.conn(), file)?.is_none() {
        return Err(EngineError::NotFound);
    }
    let c = tx.conn();
    c.execute("DELETE FROM chapter WHERE file_id = ?1", [idb(&file)])
        .db()?;
    for (i, (start, name)) in chapters.iter().take(500).enumerate() {
        c.execute(
            "INSERT INTO chapter(file_id, idx, start_ms, name) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![idb(&file), i as i64, start, name],
        )
        .db()?;
    }
    Ok(())
}
