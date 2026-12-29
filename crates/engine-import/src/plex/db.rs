//! Reads a COPY of Plex's `com.plexapp.plugins.library.db` read-only. Never writes; never opens a live file
//! without `immutable=1`. Every table and column it needs is checked first with `PRAGMA table_info`, so a Plex
//! version with another layout gives a readable message instead of a SQL error.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use engine_domain::{EngineError, Result};
use rusqlite::types::Value;
use rusqlite::{Connection, OpenFlags};
use swiftly_proto::Id;

use super::{FAVOURITE_FROM, id_of, library, provider_of, type_name};
use crate::source::{
    SourceReader, SrcCollection, SrcData, SrcDb, SrcItem, SrcKind, SrcPlaylist, SrcRights,
    SrcTrack, SrcUser,
};
use crate::time::parse_ms;

/// Reads a copy of Plex's library database.
pub struct PlexDbReader {
    path: PathBuf,
    favourite_from_rating: bool,
}

impl PlexDbReader {
    pub fn new(path: impl Into<PathBuf>) -> PlexDbReader {
        PlexDbReader {
            path: path.into(),
            favourite_from_rating: false,
        }
    }

    /// Treat a user rating of 9 or 10 (4.5 and 5 stars) as a favourite. Plex has no favourites; off by default.
    #[must_use]
    pub fn favourites_from_ratings(mut self, on: bool) -> PlexDbReader {
        self.favourite_from_rating = on;
        self
    }
}

impl SourceReader for PlexDbReader {
    fn name(&self) -> &'static str {
        "plex"
    }

    fn read(&self) -> Result<SrcDb> {
        let c = open(&self.path)?;
        read(&c, self.favourite_from_rating)
    }
}

fn err(msg: impl Into<String>) -> EngineError {
    EngineError::invalid("plex_db", msg)
}

fn sql(e: rusqlite::Error) -> EngineError {
    err(format!("cannot read the Plex database: {e}"))
}

fn uri_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len() + 8);
    for b in p.bytes() {
        match b {
            b'%' | b'?' | b'#' | b' ' | b'"' | b'<' | b'>' | b'\\' | 0..=31 | 127.. => {
                out.push_str(&format!("%{b:02X}"));
            }
            _ => out.push(b as char),
        }
    }
    out
}

/// What the importer needs of the schema: `(table, columns)`.
const REQUIRED: &[(&str, &[&str])] = &[
    ("accounts", &["id", "name"]),
    ("library_sections", &["id", "name", "section_type"]),
    (
        "metadata_items",
        &[
            "id",
            "library_section_id",
            "parent_id",
            "metadata_type",
            "guid",
            "title",
            "year",
            "index",
            "added_at",
        ],
    ),
    ("media_items", &["id", "metadata_item_id"]),
    ("media_parts", &["id", "media_item_id", "file"]),
    (
        "metadata_item_settings",
        &[
            "account_id",
            "guid",
            "rating",
            "view_offset",
            "view_count",
            "last_viewed_at",
        ],
    ),
];

fn columns(c: &Connection, table: &str) -> Vec<String> {
    let Ok(mut st) = c.prepare("SELECT name FROM pragma_table_info(?1)") else {
        return Vec::new();
    };
    st.query_map([table], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(std::result::Result::ok).collect())
        .unwrap_or_default()
}

fn has_cols(c: &Connection, table: &str, want: &[&str]) -> bool {
    let have = columns(c, table);
    want.iter().all(|w| have.iter().any(|h| h == w))
}

/// Opens the copy and runs the `PRAGMA table_info` guard.
pub fn open(path: &Path) -> Result<Connection> {
    let text = path
        .to_str()
        .ok_or_else(|| err("the path is not valid text"))?;
    if !path.is_file() {
        return Err(err("the file does not exist"));
    }
    let uri = format!("file:{}?mode=ro&immutable=1", uri_path(text));
    let c = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sql)?;
    for (table, want) in REQUIRED {
        let have = columns(&c, table);
        if have.is_empty() {
            // `columns` is empty for a missing table and for a file that is not SQLite at all.
            c.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(|_| err("not a SQLite database"))?;
            return Err(err(format!(
                "table {table} is missing: this is not a Plex library database (com.plexapp.plugins.library.db)"
            )));
        }
        if let Some(missing) = want.iter().find(|w| !have.iter().any(|h| h == *w)) {
            return Err(err(format!(
                "column {missing} is missing in table {table}: this Plex version stores its data in a layout the import does not know yet"
            )));
        }
    }
    Ok(c)
}

/// Counts for the setup wizard: `(accounts, movies + episodes + shows)`.
pub fn probe(path: &Path) -> Result<(u32, u32)> {
    let c = open(path)?;
    let n = |q: &str| -> u32 {
        c.query_row(q, [], |r| r.get::<_, i64>(0))
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    };
    Ok((
        n("SELECT count(*) FROM accounts WHERE id > 0"),
        n("SELECT count(*) FROM metadata_items WHERE metadata_type IN (1, 2, 4)"),
    ))
}

fn has_table(c: &Connection, name: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

/// Plex writes dates as unix seconds (current versions) or as `2021-03-04 12:00:00` text (older ones).
fn when_ms(v: &Value) -> Option<i64> {
    match v {
        Value::Integer(n) if *n > 0 => n.checked_mul(1000),
        Value::Real(f) if *f > 0.0 => Some((*f * 1000.0) as i64),
        Value::Text(t) => t
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .and_then(|n| n.checked_mul(1000))
            .or_else(|| parse_ms(t)),
        _ => None,
    }
}

fn kind_of(t: i64) -> Option<SrcKind> {
    match t {
        1 => Some(SrcKind::Movie),
        2 => Some(SrcKind::Series),
        3 => Some(SrcKind::Season),
        4 => Some(SrcKind::Episode),
        _ => None,
    }
}

struct Row {
    id: i64,
    section: Option<i64>,
    parent: Option<i64>,
    kind: SrcKind,
    guid: String,
    title: String,
    year: Option<i32>,
    index: Option<i32>,
    added: Option<i64>,
}

pub fn read(c: &Connection, favourite_from_rating: bool) -> Result<SrcDb> {
    let mut db = SrcDb {
        path_first: true,
        ..SrcDb::default()
    };
    read_users(c, &mut db)?;
    if db.users.len() > 1 {
        db.notes.push("A copy of the Plex database holds no avatars, age limits or library sharing (Plex keeps them at plex.tv). Everybody but the owner starts without a library; give them theirs in Admin > People.".into());
    }
    let sections = read_sections(c, &mut db)?;
    read_items(c, &mut db, &sections)?;
    read_collections(c, &mut db)?;
    read_playlists(c, &mut db)?;
    read_data(c, &mut db, favourite_from_rating)?;
    Ok(db)
}

fn read_users(c: &Connection, db: &mut SrcDb) -> Result<()> {
    // Account 1 is the server owner; 0 is the system account. Plex keeps no passwords here (sign-in goes
    // through plex.tv), so every user arrives without one.
    let mut st = c
        .prepare("SELECT id, name FROM accounts WHERE id > 0 ORDER BY id")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .map_err(sql)?;
    for row in rows {
        let (id, name) = row.map_err(sql)?;
        let name = name
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Plex user {id}"));
        db.users.push(SrcUser {
            id: id_of("user", id),
            name,
            password: None,
            max_rating: None,
            rating_label: None,
            block_unrated: Vec::new(),
            unrated_by_list: false,
            remote_bitrate_limit: None,
            perms: HashMap::from([(0, id == 1), (16, true)]),
            folders: Vec::new(),
            blocked_folders: Vec::new(),
            has_avatar: false,
            avatar_path: None,
            rights: SrcRights {
                unknown: id != 1,
                ..SrcRights::default()
            },
        });
    }
    Ok(())
}

/// Movie and show libraries: section id -> engine-side folder id.
fn read_sections(c: &Connection, db: &mut SrcDb) -> Result<HashMap<i64, Id>> {
    let mut st = c
        .prepare("SELECT id, name, section_type FROM library_sections ORDER BY id")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(sql)?;
    let mut out = HashMap::new();
    let mut set_up = read_library_setup(c)?;
    for row in rows {
        let (id, name, ty) = row.map_err(sql)?;
        let (language, roots) = set_up.remove(&id).unwrap_or_default();
        db.libraries.extend(library(
            id_of("section", id),
            name.as_deref().unwrap_or_default(),
            ty,
            language.as_deref(),
            roots,
        ));
        if ty == 1 || ty == 2 {
            let f = id_of("section", id);
            db.folders.insert(f, name.unwrap_or_default());
            out.insert(id, f);
        }
    }
    Ok(out)
}

/// Section id -> its language and folders.
type SectionSetup = HashMap<i64, (Option<String>, Vec<String>)>;

/// Language and folders of every library, by section id. Both are optional: an unknown layout
/// only means that the libraries are made by hand.
fn read_library_setup(c: &Connection) -> Result<SectionSetup> {
    let mut out = SectionSetup::new();
    if has_cols(c, "library_sections", &["language"]) {
        let mut st = c
            .prepare("SELECT id, language FROM library_sections")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (id, language) = row.map_err(sql)?;
            out.entry(id).or_default().0 = language;
        }
    }
    if has_cols(
        c,
        "section_locations",
        &["id", "library_section_id", "root_path"],
    ) {
        let mut st = c
            .prepare("SELECT library_section_id, root_path FROM section_locations WHERE library_section_id IS NOT NULL AND root_path IS NOT NULL ORDER BY id")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (id, path) = row.map_err(sql)?;
            out.entry(id).or_default().1.push(path);
        }
    }
    Ok(out)
}

fn read_items(c: &Connection, db: &mut SrcDb, sections: &HashMap<i64, Id>) -> Result<()> {
    // Soft-deleted rows (`deleted_at`) exist in current Plex versions; older ones lack the column.
    let live = if has_cols(c, "metadata_items", &["deleted_at"]) {
        " AND deleted_at IS NULL"
    } else {
        ""
    };
    let q = [
        "SELECT id, library_section_id, parent_id, metadata_type, guid, title, year, \"index\", added_at \
         FROM metadata_items WHERE metadata_type IN (1, 2, 3, 4)",
        live,
        " ORDER BY id",
    ]
    .concat();
    let mut st = c.prepare(&q).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Value>(8)?,
            ))
        })
        .map_err(sql)?;
    let mut items: Vec<Row> = Vec::new();
    for row in rows {
        let (id, section, parent, ty, guid, title, year, index, added) = row.map_err(sql)?;
        let Some(kind) = kind_of(ty) else { continue };
        items.push(Row {
            id,
            section,
            parent,
            kind,
            guid: guid.unwrap_or_default(),
            title: title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| match (kind, index) {
                    (SrcKind::Season, Some(0)) => "Specials".to_owned(),
                    (SrcKind::Season, Some(n)) => format!("Season {n}"),
                    _ => String::new(),
                }),
            year: year.and_then(|y| i32::try_from(y).ok()).filter(|y| *y > 0),
            index: index.and_then(|n| i32::try_from(n).ok()),
            added: when_ms(&added),
        });
    }
    drop(st);

    // First file of every item (several versions: the first one decides the match; the rest are the same title).
    let live_parts = if has_cols(c, "media_parts", &["deleted_at"]) {
        " AND mp.deleted_at IS NULL"
    } else {
        ""
    };
    let live_media = if has_cols(c, "media_items", &["deleted_at"]) {
        " AND mi.deleted_at IS NULL"
    } else {
        ""
    };
    let q = [
        "SELECT mi.metadata_item_id, mp.file FROM media_items mi JOIN media_parts mp ON mp.media_item_id = mi.id \
         WHERE mp.file IS NOT NULL AND mp.file <> '' AND mi.metadata_item_id IS NOT NULL",
        live_parts,
        live_media,
        " ORDER BY mi.metadata_item_id, mi.id, mp.id",
    ]
    .concat();
    let mut files: HashMap<i64, String> = HashMap::new();
    let mut st = c.prepare(&q).map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(sql)?;
    for row in rows {
        let (item, file) = row.map_err(sql)?;
        files.entry(item).or_insert(file);
    }
    drop(st);

    // External ids: current Plex keeps `imdb://`, `tmdb://`, `tvdb://` as tag type 314; older agents write them into the guid.
    let mut tagged: HashMap<i64, Vec<(engine_domain::Provider, String)>> = HashMap::new();
    if has_table(c, "tags")
        && has_table(c, "taggings")
        && has_cols(c, "tags", &["id", "tag", "tag_type"])
        && has_cols(c, "taggings", &["tag_id", "metadata_item_id"])
    {
        let mut st = c
            .prepare(
                "SELECT tg.metadata_item_id, t.tag FROM taggings tg JOIN tags t ON t.id = tg.tag_id \
                 WHERE t.tag_type = 314 ORDER BY tg.metadata_item_id, t.id",
            )
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .map_err(sql)?;
        for row in rows {
            let (item, tag) = row.map_err(sql)?;
            if let Some(p) = tag.as_deref().and_then(provider_of) {
                tagged.entry(item).or_default().push(p);
            }
        }
    }

    let by_id: HashMap<i64, &Row> = items.iter().map(|r| (r.id, r)).collect();
    for r in &items {
        // Episodes and seasons never carry provider ids: a legacy guid then names the series, and tag 314 may name an episode.
        let mut providers = Vec::new();
        if matches!(r.kind, SrcKind::Movie | SrcKind::Series) {
            providers.extend(provider_of(&r.guid));
            providers.extend(tagged.get(&r.id).into_iter().flatten().cloned());
            providers.sort_by_key(|(p, v)| (format!("{p:?}"), v.clone()));
            providers.dedup();
        }
        let parent = r.parent.and_then(|p| by_id.get(&p).copied());
        let series = match r.kind {
            SrcKind::Season => parent,
            SrcKind::Episode => parent
                .and_then(|s| s.parent)
                .and_then(|p| by_id.get(&p).copied()),
            _ => None,
        };
        let section = r.section.or_else(|| series.and_then(|s| s.section));
        db.items.push(SrcItem {
            id: id_of("item", r.id),
            kind: r.kind,
            name: r.title.clone(),
            year: r.year,
            path: files.get(&r.id).cloned(),
            created_ms: r.added,
            index: r.index,
            parent_index: if r.kind == SrcKind::Episode {
                parent.and_then(|s| s.index)
            } else {
                None
            },
            series_id: series.map(|s| id_of("item", s.id)),
            parent_id: r.parent.map(|p| id_of("item", p)),
            top_parent: section.and_then(|s| sections.get(&s)).copied(),
            providers,
        });
    }

    // What was left out, by type.
    let mut st = c
        .prepare(
            "SELECT metadata_type, count(*) FROM metadata_items WHERE metadata_type NOT IN (1, 2, 3, 4, 15, 18) GROUP BY metadata_type",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .map_err(sql)?;
    let mut skipped: BTreeMap<String, u64> = BTreeMap::new();
    for row in rows {
        let (t, n) = row.map_err(sql)?;
        *skipped.entry(type_name(t)).or_default() += u64::try_from(n).unwrap_or(0);
    }
    db.skipped_types = skipped;
    Ok(())
}

/// Collections are tags of type 2 attached to their members through `taggings`. Smart collections (rules) have
/// no taggings and are skipped: only fixed members are copied.
fn read_collections(c: &Connection, db: &mut SrcDb) -> Result<()> {
    if !(has_table(c, "tags")
        && has_table(c, "taggings")
        && has_cols(c, "tags", &["id", "tag", "tag_type"])
        && has_cols(c, "taggings", &["tag_id", "metadata_item_id", "index"]))
    {
        return Ok(());
    }
    let mut st = c
        .prepare(
            "SELECT t.id, t.tag, tg.metadata_item_id FROM tags t JOIN taggings tg ON tg.tag_id = t.id \
             WHERE t.tag_type = 2 AND t.tag IS NOT NULL AND t.tag <> '' ORDER BY t.id, tg.\"index\", tg.id",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(sql)?;
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let mut by_tag: BTreeMap<i64, SrcCollection> = BTreeMap::new();
    for row in rows {
        let (tag, name, item) = row.map_err(sql)?;
        let e = by_tag.entry(tag).or_insert_with(|| SrcCollection {
            id: id_of("collection", tag),
            name,
            members: Vec::new(),
            mark: Default::default(),
        });
        let m = id_of("item", item);
        if known.contains(&m) {
            e.members.push(m);
        }
    }
    db.collections = by_tag.into_values().collect();
    Ok(())
}

/// Playlists: items of type 15, their members in `play_queue_generators` by `order`.
fn read_playlists(c: &Connection, db: &mut SrcDb) -> Result<()> {
    if !(has_table(c, "play_queue_generators")
        && has_cols(
            c,
            "play_queue_generators",
            &["playlist_id", "metadata_item_id", "order"],
        ))
    {
        return Ok(());
    }
    let mut st = c
        .prepare("SELECT id, title FROM metadata_items WHERE metadata_type = 15 ORDER BY id")
        .map_err(sql)?;
    let lists: Vec<(i64, String)> = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })
        .map_err(sql)?
        .filter_map(std::result::Result::ok)
        .collect();
    drop(st);
    let tracks = playlist_tracks(c)?;
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    for (id, name) in lists {
        let mut st = c
            .prepare(
                "SELECT metadata_item_id FROM play_queue_generators WHERE playlist_id = ?1 AND metadata_item_id IS NOT NULL \
                 ORDER BY \"order\", id",
            )
            .map_err(sql)?;
        let members: Vec<Id> = st
            .query_map([id], |r| r.get::<_, i64>(0))
            .map_err(sql)?
            .filter_map(std::result::Result::ok)
            .map(|m| id_of("item", m))
            .collect();
        // A list of music tracks is an audio playlist; anything else is a video list of known titles.
        let audio = members.iter().any(|m| tracks.contains_key(m));
        let members: Vec<Id> = members
            .into_iter()
            .filter(|m| {
                if audio {
                    tracks.contains_key(m)
                } else {
                    known.contains(m)
                }
            })
            .collect();
        if audio {
            for m in &members {
                if !db.tracks.iter().any(|t| t.id == *m)
                    && let Some(t) = tracks.get(m)
                {
                    db.tracks.push(t.clone());
                }
            }
        }
        db.playlists.push(SrcPlaylist {
            id: id_of("playlist", id),
            name,
            owner: None,
            members,
            audio,
        });
    }
    Ok(())
}

/// The tracks (type 10) that any playlist holds, with album title and first file.
fn playlist_tracks(c: &Connection) -> Result<HashMap<Id, SrcTrack>> {
    let live = if has_cols(c, "metadata_items", &["deleted_at"]) {
        " AND t.deleted_at IS NULL"
    } else {
        ""
    };
    let q = [
        "SELECT t.id, t.title, a.title FROM metadata_items t LEFT JOIN metadata_items a ON a.id = t.parent_id \
         WHERE t.metadata_type = 10 AND t.id IN (SELECT g.metadata_item_id FROM play_queue_generators g \
         WHERE g.playlist_id IN (SELECT id FROM metadata_items WHERE metadata_type = 15))",
        live,
    ]
    .concat();
    let mut st = c.prepare(&q).map_err(sql)?;
    let rows: Vec<(i64, Option<String>, Option<String>)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(sql)?
        .filter_map(std::result::Result::ok)
        .collect();
    drop(st);
    let mut out = HashMap::new();
    for (id, title, album) in rows {
        let file: Option<String> = c
            .query_row(
                "SELECT mp.file FROM media_items mi JOIN media_parts mp ON mp.media_item_id = mi.id \
                 WHERE mi.metadata_item_id = ?1 AND mp.file IS NOT NULL AND mp.file <> '' ORDER BY mi.id, mp.id LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .ok();
        out.insert(
            id_of("item", id),
            SrcTrack {
                id: id_of("item", id),
                title: title.unwrap_or_default(),
                album: album.filter(|a| !a.trim().is_empty()),
                path: file,
            },
        );
    }
    Ok(out)
}

/// Per-account state lives in `metadata_item_settings`, keyed by the item's `guid` (not its id). Every item
/// that carries the guid gets the row; the row belongs to its account only.
fn read_data(c: &Connection, db: &mut SrcDb, favourite_from_rating: bool) -> Result<()> {
    let users: HashMap<i64, Id> = {
        let mut st = c
            .prepare("SELECT id FROM accounts WHERE id > 0")
            .map_err(sql)?;
        st.query_map([], |r| r.get::<_, i64>(0))
            .map_err(sql)?
            .filter_map(std::result::Result::ok)
            .map(|a| (a, id_of("user", a)))
            .collect()
    };
    let mut st = c
        .prepare(
            "SELECT s.account_id, i.id, s.rating, s.view_offset, s.view_count, s.last_viewed_at \
             FROM metadata_item_settings s JOIN metadata_items i ON i.guid = s.guid \
             WHERE i.metadata_type IN (1, 2, 3, 4) AND s.guid IS NOT NULL AND s.guid <> '' \
             ORDER BY s.account_id, i.id, s.id",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<f64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, Value>(5)?,
            ))
        })
        .map_err(sql)?;
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let mut folded: BTreeMap<(i64, i64), SrcData> = BTreeMap::new();
    let mut skipped = 0u64;
    for row in rows {
        let (acc, item, rating, offset, count, last) = row.map_err(sql)?;
        let (Some(acc), Some(&user)) = (acc, acc.and_then(|a| users.get(&a))) else {
            skipped += 1;
            continue;
        };
        let item_id = id_of("item", item);
        if !known.contains(&item_id) {
            skipped += 1;
            continue;
        }
        let count = u32::try_from(count.unwrap_or(0).max(0)).unwrap_or(u32::MAX);
        let rating = rating.filter(|r| *r > 0.0);
        let d = SrcData {
            user,
            item: item_id,
            played: count > 0,
            play_count: count,
            position_ms: offset.unwrap_or(0).max(0),
            favourite: favourite_from_rating && rating.is_some_and(|r| r >= FAVOURITE_FROM),
            last_played_ms: when_ms(&last),
            rating,
        };
        // Two settings rows for one (account, item) fold into one: the larger counts and positions win.
        folded
            .entry((acc, item))
            .and_modify(|o| {
                o.played |= d.played;
                o.play_count = o.play_count.max(d.play_count);
                o.position_ms = o.position_ms.max(d.position_ms);
                o.favourite |= d.favourite;
                o.last_played_ms = o.last_played_ms.max(d.last_played_ms);
                o.rating = d.rating.or(o.rating);
            })
            .or_insert(d);
    }
    db.data = folded
        .into_values()
        .filter(|d| {
            d.played || d.play_count > 0 || d.position_ms > 0 || d.favourite || d.rating.is_some()
        })
        .collect();
    db.skipped_data_rows = skipped;
    Ok(())
}
