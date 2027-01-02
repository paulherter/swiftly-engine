//! Reads the Jellyfin 10.7 to 10.10 database pair, read-only, from copies:
//! - `jellyfin.db` (EF Core): users, permissions, preferences, avatars. Same tables as 10.11, one
//!   renamed column (`Users.MaxParentalAgeRating`, `MaxParentalRatingScore` since 10.11); read by
//!   `jellyfin::read_users`.
//! - `library.db` (the old hand-written SQLite layout, names checked against a real 10.10.7 container and
//!   `Emby.Server.Implementations/Data/SqliteItemRepository.cs` of the v10.10.7 tag): `TypedBaseItems` holds
//!   every item, with the item as JSON in `data`; `UserDatas` holds the watch state.
//!
//! What differs from the 10.11 layout, all found by probing columns and never by a version number:
//! - `TypedBaseItems.guid` and `ParentId` are 16-byte BLOBs in .NET `Guid.ToByteArray` order (the first three
//!   groups little-endian); `SeriesId`, `TopParentId`, `OwnerId` are text; `Users.Id` is dashed upper-case text.
//! - There is no `LinkedChildren` table: box set and playlist members are the `LinkedChildren` array inside
//!   the item's own `data` JSON (`Path`, `ItemId`), and the owner of a playlist is `OwnerUserId` there.
//! - Provider ids are one text column, `Tmdb=949|Imdb=tt0113277`.
//! - `UserDatas.userId` is `Users.InternalId`; `UserDatas.key` is one of the keys `GetUserDataKeys()` of the
//!   item lists (provider id, the item's own GUID in lower-case `D` form, name based keys for music, the
//!   series key plus `001001` for episodes). Jellyfin writes every key of an item on each save, and
//!   `TypedBaseItems.UserDataKey` holds only the first one, so an item takes the rows of that key and of
//!   its own GUID (rows from before its provider ids were known); rows of several keys are folded.
//!
//! `library.db` runs in WAL mode while Jellyfin is up; a copy opened with `immutable=1` would silently miss
//! everything still in the `-wal` file, so a non-empty `-wal` beside either file is refused with the fix.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use engine_domain::Result;
use rusqlite::Connection;
use rusqlite::types::ValueRef;
use swiftly_proto::Id;

use crate::jellyfin::{
    Bytes, Embedded, err, fill_collection_members, fill_playlists, fold, guid, has_column,
    has_table, kind_of, library_of, linked_entries, open_raw, physical_folder_ids, provider_of,
    raw_playlist, read_users, sql, state_only,
};
use crate::source::{
    SrcData, SrcDb, SrcFile, SrcItem, SrcKind, SrcMark, SrcMusic, SrcTrack, file_kind, group_of,
};
use crate::time::parse_ms;

/// Tables and columns the reader selects by name; anything else is optional and probed on its own.
const REQUIRED_USERS: &[&str] = &[
    "Id",
    "Username",
    "Password",
    "MaxParentalAgeRating",
    "InternalId",
];
const REQUIRED_ITEMS: &[&str] = &[
    "guid",
    "type",
    "Name",
    "ProductionYear",
    "Path",
    "DateCreated",
    "IndexNumber",
    "ParentIndexNumber",
    "ParentId",
    "IsVirtualItem",
    "UserDataKey",
];
const REQUIRED_DATA: &[&str] = &[
    "key",
    "userId",
    "rating",
    "played",
    "playCount",
    "isFavorite",
    "playbackPositionTicks",
    "lastPlayedDate",
];

/// A `-wal` file with content beside a copied database means the copy was taken while Jellyfin ran.
pub(crate) fn refuse_open_wal(db: &Path) -> Result<()> {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    let wal = Path::new(&name);
    if std::fs::metadata(wal).is_ok_and(|m| m.len() > 0) {
        return Err(err(format!(
            "{} has a non-empty -wal file: the copy was taken while Jellyfin was running and would miss data; stop Jellyfin, then copy the whole data folder",
            db.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("the database")
        )));
    }
    Ok(())
}

fn check_columns(c: &Connection, table: &str, cols: &[&str], file: &str) -> Result<()> {
    if !has_table(c, table) {
        return Err(err(format!(
            "table {table} is missing in {file}: this is not the file of Jellyfin 10.7 to 10.10"
        )));
    }
    for col in cols {
        if !has_column(c, table, col) {
            return Err(err(format!(
                "table {table} of {file} has no column {col}: this Jellyfin layout is not known (tested: 10.10); ask for support with this message"
            )));
        }
    }
    Ok(())
}

fn open_library(library: &Path) -> Result<Connection> {
    let c = open_raw(library)?;
    check_columns(&c, "TypedBaseItems", REQUIRED_ITEMS, "library.db")?;
    check_columns(&c, "UserDatas", REQUIRED_DATA, "library.db")?;
    Ok(c)
}

/// Number of titles for the setup wizard.
pub(crate) fn count_titles(library: &Path) -> Result<u32> {
    let c = open_library(library)?;
    let n: i64 = c
        .query_row(
            "SELECT count(*) FROM TypedBaseItems WHERE type LIKE '%Movies.Movie' OR type LIKE '%TV.Series' OR type LIKE '%TV.Episode'",
            [],
            |r| r.get(0),
        )
        .map_err(sql)?;
    Ok(u32::try_from(n).unwrap_or(0))
}

/// Everything the importer needs from the pair, in one pass.
pub(crate) fn read(users: &Connection, library: &Path) -> Result<SrcDb> {
    check_columns(users, "Users", REQUIRED_USERS, "jellyfin.db")?;
    let lib = open_library(library)?;
    let mut db = SrcDb::default();
    read_users(users, &mut db)?;
    crate::signins::read(users, &mut db)?;
    let (embedded, keys) = read_items(&lib, &mut db)?;
    crate::scale::settle(&mut db);
    crate::scale::drop_false_zeros(&mut db);
    fill_collection_members(&mut db, HashMap::new(), &embedded);
    read_playlists(&lib, &mut db)?;
    read_data(users, &lib, &mut db, &keys)?;
    Ok(db)
}

/// A .NET `Guid.ToByteArray()` (first three groups little-endian) as an id.
fn blob_guid(b: &[u8]) -> Option<Id> {
    let b: [u8; 16] = b.try_into().ok()?;
    Some(Id::from_bytes([
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15],
    ]))
}

/// An id cell: a 16-byte blob or a text in any GUID form.
fn cell_guid(v: ValueRef<'_>) -> Option<Id> {
    match v {
        ValueRef::Blob(b) => blob_guid(b),
        ValueRef::Text(t) => std::str::from_utf8(t).ok().and_then(guid),
        _ => None,
    }
}

/// An id in the lower-case `8-4-4-4-12` form Jellyfin uses as a user data key.
fn dashed(id: Id) -> String {
    let h = id.to_string();
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

fn text(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Text(t) => String::from_utf8(t.to_vec()).ok(),
        _ => None,
    }
}

fn int(v: ValueRef<'_>) -> Option<i64> {
    match v {
        ValueRef::Integer(i) => Some(i),
        ValueRef::Real(f) if f.fract() == 0.0 => Some(f as i64),
        _ => None,
    }
}

/// `UserDatas.key` -> the items it belongs to.
type Keys = HashMap<String, Vec<Id>>;

fn read_items(c: &Connection, db: &mut SrcDb) -> Result<(Embedded, Keys)> {
    let mut embedded = Embedded::new();
    let mut keys = Keys::new();
    // Fixed query pieces per schema (SEC-55: only `&'static str`s picked by column probes, never input).
    let opt = |name: &'static str| {
        if has_column(c, "TypedBaseItems", name) {
            name
        } else {
            "NULL"
        }
    };
    let data = if has_column(c, "TypedBaseItems", "data") {
        "CASE WHEN type LIKE '%CollectionFolder' OR type LIKE '%Movies.BoxSet' THEN data END"
    } else {
        "NULL"
    };
    // Extras and further versions (`OwnerId`) are no titles, but they are files somebody saw or not.
    let mut tags = read_tags(c)?;
    db.scored = has_column(c, "TypedBaseItems", "InheritedParentalRatingValue");
    let query = [
        "SELECT guid, type, Name, ProductionYear, Path, DateCreated, IndexNumber, ParentIndexNumber, ParentId, ",
        opt("SeriesId"),
        ", ",
        opt("TopParentId"),
        ", UserDataKey, ",
        opt("ProviderIds"),
        ", ",
        data,
        ", ",
        opt("OwnerId"),
        ", ",
        opt("ExtraType"),
        ", ",
        opt("OfficialRating"),
        ", ",
        opt("CustomRating"),
        ", ",
        opt("InheritedParentalRatingValue"),
        ", ",
        opt("Tags"),
        ", ",
        opt("PrimaryVersionId"),
        " FROM TypedBaseItems WHERE IFNULL(IsVirtualItem, 0) = 0 ORDER BY rowid",
    ]
    .concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        let cell = |i: usize| r.get_ref(i).map_err(sql);
        let Some(id) = cell_guid(cell(0)?) else {
            continue;
        };
        let Some(ty) = text(cell(1)?) else { continue };
        let name = text(cell(2)?);
        let year = int(cell(3)?);
        let path = text(cell(4)?).filter(|p| !p.is_empty());
        let created = text(cell(5)?);
        let index = int(cell(6)?);
        let pindex = int(cell(7)?);
        let parent = cell_guid(cell(8)?);
        let series = cell_guid(cell(9)?);
        let top_parent = cell_guid(cell(10)?);
        let data_key = text(cell(11)?).filter(|k| !k.is_empty());
        let providers_text = text(cell(12)?).unwrap_or_default();
        let json: Option<Vec<u8>> = r.get::<_, Option<Bytes>>(13).map_err(sql)?.map(|b| b.0);
        let owner = cell_guid(cell(14)?).filter(|o| *o != Id::default());
        let extra = text(cell(15)?).is_some_and(|t| !t.is_empty()) || int(cell(15)?).is_some();
        let own_tags = text(cell(19)?);
        let mut mark = SrcMark::new(text(cell(17)?), text(cell(16)?), own_tags.as_deref());
        // Up to 10.8 this is 0 for "no rating"; `scale::drop_false_zeros` looks at a 0 beside a text.
        mark.score = int(cell(18)?).filter(|n| *n != 0 || mark.rating.is_some());
        mark.tag(tags.remove(&id).iter().flatten().map(String::as_str));
        let keep = |files: &mut Vec<SrcFile>, path: Option<String>, of: Option<Id>| {
            if let (Some(path), Some(kind)) = (path, file_kind(&ty)) {
                files.push(SrcFile {
                    id: None,
                    path,
                    kind,
                    group: group_of(&ty),
                    top_parent,
                    parent,
                    of,
                    mark: mark.clone(),
                });
            }
        };
        if extra || owner.is_some() {
            keep(&mut db.files, path, owner);
            continue;
        }
        if let Some(film) = text(cell(20)?).as_deref().and_then(guid) {
            db.versions.insert(id, film);
        }
        db.folder_row(&ty, id, top_parent, path.as_deref(), &mark.tags);
        if ty.ends_with("CollectionFolder") {
            let name = name.unwrap_or_default();
            db.libraries
                .extend(library_of(id, &name, path.as_deref(), json.as_deref()));
            db.folders.insert(id, name);
            for p in physical_folder_ids(json.as_deref()) {
                db.physical_folders.insert(p, id);
            }
            continue;
        }
        if ty.ends_with("Movies.BoxSet") {
            let name = name.unwrap_or_default();
            if !name.trim().is_empty() {
                let members = linked_entries(json.as_deref());
                if !members.is_empty() {
                    embedded.insert(id, members);
                }
                db.collections.push(crate::source::SrcCollection {
                    id,
                    name,
                    members: Vec::new(),
                    mark,
                });
            }
            continue;
        }
        let Some(kind) = kind_of(&ty) else {
            // Playlists are read on their own, so they are not "left out".
            if ty.ends_with("Playlists.Playlist") {
                continue;
            }
            keep(&mut db.files, path, None);
            *db.skipped_types
                .entry(ty.rsplit('.').next().unwrap_or("?").to_owned())
                .or_default() += 1;
            continue;
        };
        if !mark.is_empty() {
            db.marks.insert(id, mark);
        }
        // `Tmdb=949|Imdb=tt0113277`: only the ids the importer matches by.
        let mut providers = Vec::new();
        let mut raw: Vec<(String, String)> = Vec::new();
        for part in providers_text.split('|') {
            if let Some((k, v)) = part.split_once('=') {
                let v = v.trim().to_owned();
                if v.is_empty() {
                    continue;
                }
                raw.push((k.to_ascii_lowercase(), v.clone()));
                if let Some(p) = provider_of(k) {
                    providers.push((p, v));
                }
            }
        }
        // The keys this item's watch state can sit under.
        let mut item_keys: Vec<String> = data_key.into_iter().collect();
        item_keys.push(dashed(id));
        let by_provider: &[&str] = match kind {
            SrcKind::Movie => &["tmdb", "imdb"],
            SrcKind::Series => &["tvdb", "imdb"],
            _ => &[],
        };
        for want in by_provider {
            item_keys.extend(
                raw.iter()
                    .filter(|(k, _)| k == want)
                    .map(|(_, v)| v.clone()),
            );
        }
        for k in item_keys {
            let list = keys.entry(k).or_default();
            if !list.contains(&id) {
                list.push(id);
            }
        }
        db.items.push(SrcItem {
            id,
            kind,
            name: name.unwrap_or_default(),
            year: year.and_then(|y| i32::try_from(y).ok()),
            path,
            created_ms: created.as_deref().and_then(parse_ms),
            index: index.and_then(|v| i32::try_from(v).ok()),
            parent_index: pindex.and_then(|v| i32::try_from(v).ok()),
            series_id: series,
            parent_id: parent,
            top_parent,
            providers,
        });
    }
    db.settle_folders();
    db.complete = true;
    Ok((embedded, keys))
}

/// Tags (4) and inherited tags (6) by item.
fn read_tags(c: &Connection) -> Result<HashMap<Id, Vec<String>>> {
    let mut out: HashMap<Id, Vec<String>> = HashMap::new();
    if !has_table(c, "ItemValues") || !has_column(c, "ItemValues", "ItemId") {
        return Ok(out);
    }
    let mut st = c
        .prepare("SELECT ItemId, Value FROM ItemValues WHERE Type IN (4, 6)")
        .map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(r) = rows.next().map_err(sql)? {
        let id = cell_guid(r.get_ref(0).map_err(sql)?);
        if let (Some(id), Some(tag)) = (id, text(r.get_ref(1).map_err(sql)?)) {
            out.entry(id).or_default().push(tag);
        }
    }
    Ok(out)
}

fn read_playlists(c: &Connection, db: &mut SrcDb) -> Result<()> {
    let opt = |name: &'static str| {
        if has_column(c, "TypedBaseItems", name) {
            name
        } else {
            "NULL"
        }
    };
    let data = if has_column(c, "TypedBaseItems", "data") {
        "data"
    } else {
        "NULL"
    };
    let query = [
        "SELECT guid, Name, ",
        data,
        ", ",
        opt("MediaType"),
        ", ",
        opt("OwnerId"),
        " FROM TypedBaseItems WHERE type LIKE '%Playlists.Playlist' ORDER BY rowid",
    ]
    .concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    let mut raw = Vec::new();
    while let Some(r) = rows.next().map_err(sql)? {
        let Some(id) = cell_guid(r.get_ref(0).map_err(sql)?) else {
            continue;
        };
        let name = text(r.get_ref(1).map_err(sql)?);
        let json = r.get::<_, Option<Bytes>>(2).map_err(sql)?.map(|b| b.0);
        let media = text(r.get_ref(3).map_err(sql)?);
        let owner = text(r.get_ref(4).map_err(sql)?);
        raw.push(raw_playlist(
            id,
            name,
            media.as_deref(),
            owner.as_deref(),
            json.as_deref(),
        ));
    }
    drop(rows);
    drop(st);
    if raw.is_empty() {
        return Ok(());
    }
    // Tracks are only read when a playlist exists.
    let album = opt("Album");
    let query = [
        "SELECT guid, Name, Path, ",
        album,
        " FROM TypedBaseItems WHERE type LIKE '%Audio.Audio' ORDER BY rowid",
    ]
    .concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    let mut tracks = Vec::new();
    while let Some(r) = rows.next().map_err(sql)? {
        let Some(id) = cell_guid(r.get_ref(0).map_err(sql)?) else {
            continue;
        };
        tracks.push(SrcTrack {
            id,
            title: text(r.get_ref(1).map_err(sql)?).unwrap_or_default(),
            album: text(r.get_ref(3).map_err(sql)?).filter(|a| !a.trim().is_empty()),
            path: text(r.get_ref(2).map_err(sql)?).filter(|p| !p.is_empty()),
        });
    }
    fill_playlists(db, raw, &HashMap::new(), &tracks);
    Ok(())
}

fn read_data(users: &Connection, lib: &Connection, db: &mut SrcDb, keys: &Keys) -> Result<()> {
    // `UserDatas.userId` is the user's `InternalId`.
    let mut internal: HashMap<i64, Id> = HashMap::new();
    let mut st = users
        .prepare("SELECT InternalId, Id FROM Users")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(sql)?;
    for row in rows {
        let (n, id) = row.map_err(sql)?;
        if let Some(id) = guid(&id) {
            internal.insert(n, id);
        }
    }
    let mut st = lib
        .prepare(
            "SELECT key, userId, played, playCount, playbackPositionTicks, isFavorite, lastPlayedDate, rating \
             FROM UserDatas ORDER BY userId, key",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<f64>>(7)?,
            ))
        })
        .map_err(sql)?;
    let mut folded: BTreeMap<(Id, Id), SrcData> = BTreeMap::new();
    // Rows whose key names no title: music (looked up below) or something the engine does not take.
    let mut rest: Vec<(String, SrcData)> = Vec::new();
    for row in rows {
        let (key, user, played, count, ticks, fav, last, rating) = row.map_err(sql)?;
        let Some(user) = internal.get(&user).copied() else {
            db.skipped_data_rows += 1;
            continue;
        };
        // PlaybackPositionTicks are 100 ns units; the engine keeps milliseconds.
        let rec = |item: Id| SrcData {
            user,
            item,
            played: played != 0,
            play_count: u32::try_from(count.max(0)).unwrap_or(u32::MAX),
            position_ms: (ticks / 10_000).max(0),
            favourite: fav != 0,
            last_played_ms: last.as_deref().and_then(parse_ms),
            rating,
        };
        let Some(items) = keys.get(&key) else {
            rest.push((key, rec(Id::default())));
            continue;
        };
        for item in items {
            let rec = rec(*item);
            match folded.get_mut(&(*item, user)) {
                Some(prev) => *prev = fold(prev, &rec),
                None => {
                    folded.insert((*item, user), rec);
                }
            }
        }
    }
    db.data = state_only(folded);
    let rest: Vec<(String, SrcData)> = rest
        .into_iter()
        .filter(|(_, d)| {
            d.played || d.play_count > 0 || d.position_ms > 0 || d.favourite || d.rating.is_some()
        })
        .collect();
    if !rest.is_empty() {
        let by_key = read_music_keys(lib)?;
        let mut music: BTreeMap<(Id, Id), SrcData> = BTreeMap::new();
        let mut found: Vec<SrcMusic> = Vec::new();
        for (key, d) in rest {
            let Some(items) = by_key.get(&key) else {
                db.skipped_data_rows += 1;
                continue;
            };
            for m in items {
                let rec = SrcData {
                    item: m.id,
                    ..d.clone()
                };
                match music.get_mut(&(m.id, d.user)) {
                    Some(prev) => *prev = fold(prev, &rec),
                    None => {
                        music.insert((m.id, d.user), rec);
                    }
                }
                found.push(m.clone());
            }
        }
        crate::music::attach(db, found, state_only(music));
    }
    Ok(())
}

/// Artists, albums and tracks by their `UserDataKey` (the key `UserDatas` rows use).
fn read_music_keys(c: &Connection) -> Result<HashMap<String, Vec<SrcMusic>>> {
    let opt = |name: &'static str| {
        if has_column(c, "TypedBaseItems", name) {
            name
        } else {
            "NULL"
        }
    };
    let query = [
        "SELECT guid, type, Name, Path, ",
        opt("Album"),
        ", ",
        opt("AlbumArtists"),
        ", UserDataKey FROM TypedBaseItems \
         WHERE type LIKE '%Audio.MusicArtist' OR type LIKE '%Audio.MusicAlbum' OR type LIKE '%Audio.Audio' ORDER BY rowid",
    ]
    .concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    let mut out: HashMap<String, Vec<SrcMusic>> = HashMap::new();
    while let Some(r) = rows.next().map_err(sql)? {
        let cell = |i: usize| r.get_ref(i).map_err(sql);
        let (Some(id), Some(ty), Some(key)) = (cell_guid(cell(0)?), text(cell(1)?), text(cell(6)?))
        else {
            continue;
        };
        if let Some(m) = crate::jellyfin::music_row(
            id,
            &ty,
            text(cell(2)?),
            text(cell(3)?),
            text(cell(4)?),
            text(cell(5)?),
        ) {
            out.entry(key).or_default().push(m);
        }
    }
    Ok(out)
}
