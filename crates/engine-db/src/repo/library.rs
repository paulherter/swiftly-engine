use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_domain::roots::{rewrite_prefix, validate_roots};
use engine_domain::{
    EngineError, Id, Library, LibraryKind, LibraryOptions, NewLibrary, Result, RootChange,
    ScanState,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::new_id;
use crate::repo::item::delete_items;
use crate::repo::misc;
use crate::sql::{DbResult, get_id, get_json, idb, to_json};
use crate::sync::Tx;

macro_rules! cols {
    () => {
        "id, name, kind, roots, language, country, scan_rule_version, music_enabled, \
                    created_at, last_scan_at, state, rev, \
                    COALESCE((SELECT options FROM library_option WHERE library_id = library.id), '{}'), \
                    EXISTS(SELECT 1 FROM library_kind_chosen WHERE library_id = library.id)"
    };
}

fn kind_from(s: &str) -> Result<LibraryKind> {
    serde_json::from_value(serde_json::Value::String(s.to_owned()))
        .map_err(|e| EngineError::Db(format!("library kind {s:?}: {e}")))
}

fn map(r: &rusqlite::Row<'_>) -> rusqlite::Result<Library> {
    let roots: Vec<String> = get_json(r, 3)?;
    let kind: String = r.get(2)?;
    let kind = kind_from(&kind).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::other(e.to_string())),
        )
    })?;
    let rev: i64 = r.get(11)?;
    Ok(Library {
        id: get_id(r, 0)?,
        name: r.get(1)?,
        kind,
        roots: roots.into_iter().map(PathBuf::from).collect(),
        language: r.get(4)?,
        country: r.get(5)?,
        scan_rule_version: u32::try_from(r.get::<_, i64>(6)?).unwrap_or(0),
        music_enabled: r.get::<_, i64>(7)? != 0,
        created_at: r.get(8)?,
        last_scan_at: r.get(9)?,
        state: get_json(r, 10)?,
        options: {
            // A broken or older text reads as the defaults: a bad switch must never hide a library.
            let text: String = r.get(12)?;
            serde_json::from_str(&text).unwrap_or_default()
        },
        rev: u64::try_from(rev).unwrap_or(0),
        kind_chosen: r.get::<_, i64>(13)? != 0,
    })
}

pub fn library_by_id(c: &Connection, id: Id) -> Result<Library> {
    c.query_row(
        concat!("SELECT ", cols!(), " FROM library WHERE id = ?1"),
        [idb(&id)],
        map,
    )
    .optional()
    .db()?
    .ok_or(EngineError::NotFound)
}

pub fn list(c: &Connection) -> Result<Vec<Library>> {
    let mut stmt = c
        .prepare_cached(concat!("SELECT ", cols!(), " FROM library ORDER BY rowid"))
        .db()?;
    stmt.query_map([], map)
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()
}

fn roots_json(roots: &[PathBuf]) -> Result<String> {
    let texts: Vec<String> = roots
        .iter()
        .map(|r| r.to_string_lossy().into_owned())
        .collect();
    to_json(&texts)
}

pub fn create(tx: &mut Tx<'_>, new: NewLibrary) -> Result<Id> {
    if new.name.trim().is_empty() {
        return Err(EngineError::invalid("name", "a library needs a name"));
    }
    let roots = validate_roots(&new.roots)?;
    let id = new_id();
    tx.conn()
        .execute(
            "INSERT INTO library(id, name, kind, roots, language, country, music_enabled, created_at, state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                idb(&id),
                new.name,
                new.kind.as_str(),
                roots_json(&roots)?,
                new.language,
                new.country,
                i64::from(new.music_enabled),
                new.now,
                to_json(&ScanState::Idle)?
            ],
        )
        .db()?;
    open_folders(tx, &roots)?;
    tx.touch_library(id);
    Ok(id)
}

/// See `LibraryRepo::closed_folders`.
const CLOSED: &str = "library.closed_folders";

pub fn closed_folders(c: &Connection) -> Result<Vec<PathBuf>> {
    let v = misc::setting_get(c, CLOSED)?.unwrap_or_default();
    let list = v.as_array().into_iter().flatten();
    Ok(list
        .filter_map(serde_json::Value::as_str)
        .map(PathBuf::from)
        .collect())
}

fn write_closed(tx: &mut Tx<'_>, all: &[PathBuf]) -> Result<()> {
    let now = tx.now();
    misc::setting_set(tx, CLOSED, &serde_json::json!(all), now)
}

/// Keeps these folders out of every library around them.
pub fn close_folders(tx: &mut Tx<'_>, folders: &[PathBuf]) -> Result<()> {
    let mut all = closed_folders(tx.conn())?;
    let before = all.len();
    for f in folders {
        if !all.contains(f) {
            all.push(f.clone());
        }
    }
    if all.len() == before {
        return Ok(());
    }
    write_closed(tx, &all)
}

/// A library made from such a folder opens it again.
fn open_folders(tx: &mut Tx<'_>, roots: &[PathBuf]) -> Result<()> {
    let mut all = closed_folders(tx.conn())?;
    let before = all.len();
    all.retain(|f| !roots.contains(f));
    if all.len() == before {
        return Ok(());
    }
    write_closed(tx, &all)
}

/// `gone` are no longer folders of the library `id`. A folder inside another library would fall to
/// that one; it stays closed when somebody sees the other library and never saw this one.
fn close_inner(tx: &mut Tx<'_>, id: Id, gone: &[PathBuf]) -> Result<()> {
    let libs = list(tx.conn())?;
    let users = super::user::list(tx.conn())?;
    let shut: Vec<PathBuf> = gone
        .iter()
        .filter(|r| {
            let around =
                |l: &&Library| l.id != id && l.roots.iter().any(|a| r.starts_with(a) && *r != a);
            // The innermost one gets the folder.
            let depth = |l: &&Library| {
                let own = l.roots.iter().filter(|a| r.starts_with(a));
                own.map(|a| a.components().count()).max()
            };
            libs.iter()
                .filter(around)
                .max_by_key(depth)
                .is_some_and(|l| {
                    users.iter().any(|u| {
                        !u.policy.is_administrator
                            && u.policy.can_see_library(l.id)
                            && !u.policy.can_see_library(id)
                    })
                })
        })
        .cloned()
        .collect();
    close_folders(tx, &shut)
}

pub fn update_roots(tx: &mut Tx<'_>, id: Id, roots: Vec<PathBuf>) -> Result<()> {
    let roots = validate_roots(&roots)?;
    let old_roots = library_by_id(tx.conn(), id)?.roots;
    let same_set = roots.len() == old_roots.len() && roots.iter().all(|r| old_roots.contains(r));
    if same_set {
        return Ok(());
    }
    let changes: Vec<RootChange> = roots
        .iter()
        .map(|r| RootChange {
            old: old_roots.contains(r).then(|| r.clone()),
            new: r.clone(),
        })
        .collect();
    let now = tx.now();
    change_roots(tx, id, &changes, now)
}

pub fn change_roots(tx: &mut Tx<'_>, id: Id, changes: &[RootChange], now: i64) -> Result<()> {
    let new_roots = validate_roots(&changes.iter().map(|c| c.new.clone()).collect::<Vec<_>>())?;
    let old_roots = library_by_id(tx.conn(), id)?.roots;
    let mut named: Vec<&PathBuf> = Vec::new();
    for old in changes.iter().filter_map(|c| c.old.as_ref()) {
        if !old_roots.contains(old) {
            return Err(EngineError::invalid(
                "roots",
                format!("{} is not a folder of this library", old.display()),
            ));
        }
        if named.contains(&old) {
            return Err(EngineError::invalid(
                "roots",
                format!("{} is changed twice", old.display()),
            ));
        }
        named.push(old);
    }
    let dirs: Vec<(Id, PathBuf)> = {
        let mut stmt = tx
            .conn()
            .prepare_cached("SELECT id, path FROM dir WHERE library_id = ?1")
            .db()?;
        stmt.query_map([idb(&id)], |r| {
            Ok((get_id(r, 0)?, PathBuf::from(r.get::<_, String>(1)?)))
        })
        .db()?
        .collect::<std::result::Result<_, _>>()
        .db()?
    };
    // Plan on the OLD paths first; nothing changes unless the whole plan is valid.
    let mut renamed: HashMap<Id, PathBuf> = HashMap::new();
    for (change, new) in changes.iter().zip(new_roots.iter()) {
        let Some(old) = &change.old else { continue };
        if old == new {
            continue;
        }
        for (dir_id, path) in &dirs {
            if let Some(p) = rewrite_prefix(path, old, new) {
                renamed.insert(*dir_id, p);
            }
        }
    }
    let removed: Vec<&PathBuf> = old_roots.iter().filter(|r| !named.contains(r)).collect();
    let mut final_paths: HashSet<&Path> = HashSet::new();
    for (dir_id, path) in &dirs {
        let p = renamed.get(dir_id).unwrap_or(path);
        if !final_paths.insert(p.as_path()) {
            return Err(EngineError::invalid(
                "roots",
                format!("{} would exist twice", p.display()),
            ));
        }
    }
    // Two phases so swapped paths never meet the UNIQUE index.
    for dir_id in renamed.keys() {
        tx.conn()
            .execute(
                "UPDATE dir SET path = char(0) || hex(id) WHERE id = ?1",
                [idb(dir_id)],
            )
            .db()?;
    }
    for (dir_id, path) in &renamed {
        tx.conn()
            .execute(
                "UPDATE dir SET path = ?1 WHERE id = ?2",
                params![path.to_string_lossy(), idb(dir_id)],
            )
            .db()?;
    }
    for (dir_id, path) in &dirs {
        if removed.iter().any(|r| path.starts_with(r)) {
            tx.conn()
                .execute(
                    "UPDATE dir SET missing_since = COALESCE(missing_since, ?1) WHERE id = ?2",
                    params![now, idb(dir_id)],
                )
                .db()?;
        }
    }
    let removed: Vec<PathBuf> = removed.into_iter().cloned().collect();
    close_inner(tx, id, &removed)?;
    open_folders(tx, &new_roots)?;
    tx.conn()
        .execute(
            "UPDATE library SET roots = ?1 WHERE id = ?2",
            params![roots_json(&new_roots)?, idb(&id)],
        )
        .db()?;
    tx.touch_library(id);
    Ok(())
}

pub fn delete(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let roots = library_by_id(tx.conn(), id)?.roots;
    close_inner(tx, id, &roots)?;
    let items: Vec<Id> = {
        let mut stmt = tx
            .conn()
            .prepare_cached("SELECT id FROM item WHERE library_id = ?1")
            .db()?;
        stmt.query_map([idb(&id)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    // Whole-library delete: items go without per-item tombstones (the library tombstone drops
    // them on the client).
    delete_items(tx, &items, false)?;
    let c = tx.conn();
    c.execute(
        "DELETE FROM media_stream WHERE file_id IN (SELECT f.id FROM file f JOIN dir d ON d.id = f.dir_id WHERE d.library_id = ?1)",
        [idb(&id)],
    )
    .db()?;
    c.execute(
        "DELETE FROM media_stream_video WHERE file_id IN (SELECT f.id FROM file f JOIN dir d ON d.id = f.dir_id WHERE d.library_id = ?1)",
        [idb(&id)],
    )
    .db()?;
    c.execute(
        "DELETE FROM media_info WHERE file_id IN (SELECT f.id FROM file f JOIN dir d ON d.id = f.dir_id WHERE d.library_id = ?1)",
        [idb(&id)],
    )
    .db()?;
    c.execute(
        "DELETE FROM chapter WHERE file_id IN (SELECT f.id FROM file f JOIN dir d ON d.id = f.dir_id WHERE d.library_id = ?1)",
        [idb(&id)],
    )
    .db()?;
    c.execute(
        "DELETE FROM file WHERE dir_id IN (SELECT id FROM dir WHERE library_id = ?1)",
        [idb(&id)],
    )
    .db()?;
    c.execute("DELETE FROM dir WHERE library_id = ?1", [idb(&id)])
        .db()?;
    c.execute(
        "DELETE FROM library_option WHERE library_id = ?1",
        [idb(&id)],
    )
    .db()?;
    c.execute(
        "DELETE FROM library_kind_chosen WHERE library_id = ?1",
        [idb(&id)],
    )
    .db()?;
    c.execute("DELETE FROM library WHERE id = ?1", [idb(&id)])
        .db()?;
    tx.tombstone_library(id);
    Ok(())
}

/// Folders that get no library by themselves (the old server did not show them, or somebody left them out or removed
/// their library here). The name is from the first of these.
const LEFT_OUT: &str = "import.left_out_folders";

pub fn left_out(c: &Connection) -> Result<Vec<PathBuf>> {
    let v = misc::setting_get(c, LEFT_OUT)?.unwrap_or_default();
    let list = v.as_array().into_iter().flatten();
    Ok(list
        .filter_map(serde_json::Value::as_str)
        .map(PathBuf::from)
        .collect())
}

/// Boot and the look for new folders pass these by from now on; a library somebody makes from one counts as any other.
pub fn add_left_out(tx: &mut Tx<'_>, folders: &[PathBuf]) -> Result<()> {
    let mut all = left_out(tx.conn())?;
    for f in folders {
        if !all.contains(f) {
            all.push(f.clone());
        }
    }
    let now = tx.now();
    misc::setting_set(tx, LEFT_OUT, &serde_json::json!(all), now)
}

/// See `LibraryRepo::leave_out`.
pub fn leave_out(tx: &mut Tx<'_>, folders: &[PathBuf]) -> Result<()> {
    for l in list(tx.conn())? {
        let rest: Vec<PathBuf> = l
            .roots
            .iter()
            .filter(|r| !folders.contains(r))
            .cloned()
            .collect();
        if rest.is_empty() {
            delete(tx, l.id)?;
        } else if rest.len() < l.roots.len() {
            update_roots(tx, l.id, rest)?;
        }
    }
    add_left_out(tx, folders)
}

/// See `LibraryRepo::remove`.
pub fn remove(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    let roots = library_by_id(tx.conn(), id)?.roots;
    delete(tx, id)?;
    add_left_out(tx, &roots)
}

pub fn set_state(tx: &mut Tx<'_>, id: Id, state: &ScanState) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE library SET state = ?1 WHERE id = ?2",
            params![to_json(state)?, idb(&id)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    tx.touch_library(id);
    Ok(())
}

pub fn set_last_scan(tx: &mut Tx<'_>, id: Id, at: i64) -> Result<()> {
    let n = tx
        .conn()
        .execute(
            "UPDATE library SET last_scan_at = ?1 WHERE id = ?2",
            params![at, idb(&id)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    tx.touch_library(id);
    Ok(())
}

pub fn set_kind(tx: &mut Tx<'_>, id: Id, kind: LibraryKind) -> Result<()> {
    if library_by_id(tx.conn(), id)?.kind == kind {
        return Ok(());
    }
    tx.conn()
        .execute(
            // The music switch follows the kind, or a folder guessed as movies would stay silent.
            "UPDATE library SET kind = ?1, music_enabled = CASE WHEN ?1 = 'music' THEN 1 ELSE music_enabled END \
             WHERE id = ?2",
            params![kind.as_str(), idb(&id)],
        )
        .db()?;
    // Fingerprint 0 means "not processed yet": the next scan parses every folder again.
    tx.conn()
        .execute(
            "UPDATE dir SET fingerprint = 0 WHERE library_id = ?1",
            [idb(&id)],
        )
        .db()?;
    tx.touch_library(id);
    Ok(())
}

pub fn rename(tx: &mut Tx<'_>, id: Id, name: &str) -> Result<()> {
    if name.trim().is_empty() {
        return Err(EngineError::invalid("name", "a library needs a name"));
    }
    let n = tx
        .conn()
        .execute(
            "UPDATE library SET name = ?1 WHERE id = ?2",
            params![name, idb(&id)],
        )
        .db()?;
    if n == 0 {
        return Err(EngineError::NotFound);
    }
    tx.touch_library(id);
    Ok(())
}

/// Marks the library as never read: the next scan parses every folder again, and until then its
/// state says so (`Idle`, no last scan).
pub fn rescan(tx: &mut Tx<'_>, id: Id) -> Result<()> {
    set_state(tx, id, &ScanState::Idle)?;
    tx.conn()
        .execute(
            "UPDATE library SET last_scan_at = NULL WHERE id = ?1",
            [idb(&id)],
        )
        .db()?;
    tx.conn()
        .execute(
            "UPDATE dir SET fingerprint = 0 WHERE library_id = ?1",
            [idb(&id)],
        )
        .db()?;
    Ok(())
}

/// The metadata language changed: texts that are here already are fetched again. `None` = every
/// library that follows the server's language.
pub fn forget_metadata(tx: &mut Tx<'_>, id: Option<Id>) -> Result<()> {
    let items: Vec<Id> = {
        let mut st = tx
            .conn()
            .prepare_cached(
                "SELECT i.id FROM item i JOIN library l ON l.id = i.library_id \
                 WHERE i.metadata_at IS NOT NULL \
                   AND (l.id = ?1 OR (?1 IS NULL AND IFNULL(l.language, '') = ''))",
            )
            .db()?;
        st.query_map([id.as_ref().map(idb)], |r| get_id(r, 0))
            .db()?
            .collect::<std::result::Result<_, _>>()
            .db()?
    };
    crate::repo::meta::mark_stale(tx, &items)
}

/// An administrator's new name, unlike `rename` for an import: no two alike, and a type the old
/// name said stays chosen.
pub fn rename_checked(tx: &mut Tx<'_>, id: Id, name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(EngineError::invalid("name", "a library needs a name"));
    }
    let all = list(tx.conn())?;
    let old = all
        .iter()
        .find(|l| l.id == id)
        .ok_or(EngineError::NotFound)?;
    if old.name == name {
        return Ok(());
    }
    let same = |l: &&Library| l.id != id && l.name.to_lowercase() == name.to_lowercase();
    if all.iter().any(|l| same(&l)) {
        return Err(EngineError::invalid(
            "name",
            "a library with this name exists",
        ));
    }
    if LibraryKind::from_name(&old.name).is_some() {
        tx.conn()
            .execute(
                "INSERT OR IGNORE INTO library_kind_chosen(library_id) VALUES (?1)",
                [idb(&id)],
            )
            .db()?;
    }
    rename(tx, id, name)
}

pub fn save_choices(
    tx: &mut Tx<'_>,
    new: Vec<NewLibrary>,
    retype: Vec<(Id, LibraryKind)>,
) -> Result<Vec<Id>> {
    let mut created = Vec::with_capacity(new.len());
    for n in new {
        created.push(create(tx, n)?);
    }
    for (id, kind) in &retype {
        set_kind(tx, *id, *kind)?;
    }
    for id in created.iter().chain(retype.iter().map(|(id, _)| id)) {
        let n = tx
            .conn()
            .execute(
                "INSERT OR IGNORE INTO library_kind_chosen(library_id) VALUES (?1)",
                [idb(id)],
            )
            .db()?;
        if n > 0 {
            tx.touch_library(*id);
        }
    }
    Ok(created)
}

pub fn set_scan_rules(tx: &mut Tx<'_>, id: Id, version: u32) -> Result<()> {
    if library_by_id(tx.conn(), id)?.scan_rule_version == version {
        return Ok(());
    }
    tx.conn()
        .execute(
            "UPDATE library SET scan_rule_version = ?1 WHERE id = ?2",
            params![i64::from(version), idb(&id)],
        )
        .db()?;
    // No folder has this fingerprint by itself: the next scan parses every one again.
    let mark = if version == 0 {
        0
    } else {
        engine_domain::READ_BY_OLDER_RULES
    };
    tx.conn()
        .execute(
            "UPDATE dir SET fingerprint = ?2 WHERE library_id = ?1 AND fingerprint <> 0",
            params![idb(&id), mark],
        )
        .db()?;
    tx.touch_library(id);
    Ok(())
}

pub fn set_options(
    tx: &mut Tx<'_>,
    id: Id,
    language: Option<String>,
    country: Option<String>,
    options: LibraryOptions,
) -> Result<()> {
    library_by_id(tx.conn(), id)?;
    tx.conn()
        .execute(
            "UPDATE library SET language = ?1, country = ?2 WHERE id = ?3",
            params![language, country, idb(&id)],
        )
        .db()?;
    tx.conn()
        .execute(
            "INSERT INTO library_option(library_id, options) VALUES (?1, ?2) \
             ON CONFLICT(library_id) DO UPDATE SET options = excluded.options",
            params![idb(&id), to_json(&options)?],
        )
        .db()?;
    tx.touch_library(id);
    Ok(())
}
