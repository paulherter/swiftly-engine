//! Reads a Jellyfin 10.11 or 12.x database (EF Core schema) read-only. Never writes, never opens a live
//! file without `immutable=1`; the caller points it at a copy. Implements [`SourceReader`].
//!
//! Both versions share one EF Core layout; the differences the reader follows (checked against a real
//! 10.11.0 and a real 12.4.0 container, `tests/fixtures/jellyfin-*.sql`) are found by `pragma_table_info`
//! and `sqlite_master`, never by a version number:
//! - 10.11 keeps box set members inside the box set's `BaseItems.Data` JSON (`LinkedChildren`: path
//!   entries); 12.x has the `LinkedChildren` table (ParentId, ChildId, SortOrder).
//! - 12.x adds `Users.NormalizedUsername`, `MediaStreamInfos.IsOriginal` and `BaseItems.OriginalLanguage`
//!   and drops the GUID shadow columns of `Permissions` and `Preferences`; the reader names its columns.
//!
//! A layout that lacks a column the reader needs (changed in a newer version) gives one readable error
//! that names the table and the column.
//!
//! Jellyfin 10.7 to 10.10 keep users in `jellyfin.db` (EF Core, `MaxParentalAgeRating`) and the items in
//! a second file, `library.db` (`TypedBaseItems`, `UserDatas`). That pair is read by `jellyfin_legacy.rs`;
//! [`JellyfinReader`] picks it when `jellyfin.db` has `Users` but no `BaseItems` and `library.db` lies
//! beside it. Users, rights, collections and playlists share the helpers below.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use engine_domain::{EngineError, Provider, Result};
use rusqlite::{Connection, OpenFlags};
use swiftly_proto::Id;

use crate::source::{
    MusicKind, SourceReader, SrcCollection, SrcData, SrcDb, SrcFile, SrcItem, SrcKind, SrcMark,
    SrcMusic, SrcPlaylist, SrcRights, SrcSchedule, SrcTrack, SrcUser, file_kind, group_of,
    knows_unrated,
};
use crate::time::parse_ms;

/// Reads a copy of Jellyfin's `jellyfin.db`.
pub struct JellyfinReader {
    path: PathBuf,
}

impl JellyfinReader {
    pub fn new(path: impl Into<PathBuf>) -> JellyfinReader {
        JellyfinReader { path: path.into() }
    }
}

impl SourceReader for JellyfinReader {
    fn name(&self) -> &'static str {
        "jellyfin"
    }

    fn read(&self) -> Result<SrcDb> {
        let mut db = match layout(&self.path)? {
            Layout::Ef(conn) => read(&conn)?,
            Layout::Legacy { users, library } => crate::jellyfin_legacy::read(&users, &library)?,
        };
        db.encoding =
            crate::encoding::find_xml(&self.path).and_then(|p| crate::encoding::read_xml(&p));
        crate::library_options::fill(&self.path, &mut db);
        db.unique_ids = true;
        db.carries_id = true;
        db.server_id = self.path.parent().and_then(crate::detect::read_device_txt);
        Ok(db)
    }
}

pub(crate) fn err(msg: impl Into<String>) -> EngineError {
    EngineError::invalid("jellyfin_db", msg)
}

pub(crate) fn sql(e: rusqlite::Error) -> EngineError {
    err(format!("cannot read the Jellyfin database: {e}"))
}

/// Percent-encodes what a SQLite URI treats specially.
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

/// Opens a database file read-only, without looking at what is inside.
pub(crate) fn open_raw(path: &Path) -> Result<Connection> {
    let text = path
        .to_str()
        .ok_or_else(|| err("the path is not valid text"))?;
    if !path.is_file() {
        return Err(err("the file does not exist"));
    }
    let uri = format!("file:{}?mode=ro&immutable=1", uri_path(text));
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sql)
}

/// What a `jellyfin.db` is: one self-contained EF file (10.11, 12.x), or the users half of the
/// 10.7 to 10.10 pair whose items live in the `library.db` beside it.
enum Layout {
    Ef(Connection),
    Legacy { users: Connection, library: PathBuf },
}

fn layout(path: &Path) -> Result<Layout> {
    let c = open_raw(path)?;
    let has_users = has_table(&c, "Users");
    if !has_table(&c, "BaseItems") && has_users && has_column(&c, "Users", "MaxParentalAgeRating") {
        let library = path.with_file_name("library.db");
        if !library.is_file() || library.is_symlink() {
            return Err(err(
                "this is the jellyfin.db of Jellyfin 10.7 to 10.10, which keeps its titles in a second file: copy library.db from the same data folder next to it",
            ));
        }
        crate::jellyfin_legacy::refuse_open_wal(path)?;
        crate::jellyfin_legacy::refuse_open_wal(&library)?;
        return Ok(Layout::Legacy { users: c, library });
    }
    check_layout(&c)?;
    Ok(Layout::Ef(c))
}

/// Tables and columns the reader selects by name; anything else is optional and probed on its own.
const REQUIRED: &[(&str, &[&str])] = &[
    (
        "Users",
        &[
            "Id",
            "Username",
            "Password",
            "MaxParentalRatingScore",
            "InternalId",
        ],
    ),
    (
        "BaseItems",
        &[
            "Id",
            "Type",
            "Name",
            "ProductionYear",
            "Path",
            "DateCreated",
            "IndexNumber",
            "ParentIndexNumber",
            "SeriesId",
            "ParentId",
            "IsVirtualItem",
            "ExtraType",
            "OwnerId",
        ],
    ),
    (
        "UserData",
        &[
            "ItemId",
            "UserId",
            "CustomDataKey",
            "Played",
            "PlayCount",
            "PlaybackPositionTicks",
            "IsFavorite",
            "LastPlayedDate",
            "Rating",
        ],
    ),
];

/// Refuses a database whose layout the reader does not know, with a sentence a person can act on.
fn check_layout(c: &Connection) -> Result<()> {
    for (table, cols) in REQUIRED {
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get(0),
            )
            .map_err(|_| err("not a SQLite database"))?;
        if n == 0 {
            return Err(err(format!(
                "table {table} is missing: this is not a Jellyfin 10.7 or newer database (10.10 and older: copy jellyfin.db and library.db from the same data folder; 10.6 and older keep users in users.db, update Jellyfin first)"
            )));
        }
        for col in *cols {
            if !has_column(c, table, col) {
                return Err(err(format!(
                    "table {table} has no column {col}: this Jellyfin layout is not known (tested: 10.10, 10.11 and 12.4); ask for support with this message"
                )));
            }
        }
    }
    Ok(())
}

/// Counts for the setup wizard: `(users, titles)` of a copy of `jellyfin.db` (for 10.7 to 10.10 the
/// `library.db` beside it), after the same layout check the import does (`Err` for an unknown database).
pub fn probe(path: &Path) -> Result<(u32, u32)> {
    let count = |c: &Connection, q: &str| -> u32 {
        c.query_row(q, [], |r| r.get::<_, i64>(0))
            .ok()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0)
    };
    match layout(path)? {
        Layout::Ef(c) => Ok((
            count(&c, "SELECT count(*) FROM Users"),
            count(
                &c,
                "SELECT count(*) FROM BaseItems WHERE Type LIKE '%Movies.Movie' OR Type LIKE '%TV.Series' OR Type LIKE '%TV.Episode'",
            ),
        )),
        Layout::Legacy { users, library } => {
            let titles = crate::jellyfin_legacy::count_titles(&library)?;
            Ok((count(&users, "SELECT count(*) FROM Users"), titles))
        }
    }
}

pub(crate) fn has_column(c: &Connection, table: &str, col: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2",
        [table, col],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

pub(crate) fn has_table(c: &Connection, name: &str) -> bool {
    c.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

pub(crate) fn guid(s: &str) -> Option<Id> {
    Id::from_hex(s.trim()).ok()
}

pub(crate) fn kind_of(type_name: &str) -> Option<SrcKind> {
    match type_name.rsplit('.').next()? {
        "Movie" if type_name.ends_with("Movies.Movie") => Some(SrcKind::Movie),
        "Series" if type_name.ends_with("TV.Series") => Some(SrcKind::Series),
        "Season" if type_name.ends_with("TV.Season") => Some(SrcKind::Season),
        "Episode" if type_name.ends_with("TV.Episode") => Some(SrcKind::Episode),
        _ => None,
    }
}

pub(crate) fn provider_of(name: &str) -> Option<Provider> {
    match name.to_ascii_lowercase().as_str() {
        "tmdb" => Some(Provider::Tmdb),
        "imdb" => Some(Provider::Imdb),
        "tvdb" => Some(Provider::Tvdb),
        _ => None,
    }
}

/// Everything the importer needs, in one pass.
pub fn read(c: &Connection) -> Result<SrcDb> {
    let mut db = SrcDb::default();
    read_users(c, &mut db)?;
    crate::signins::read(c, &mut db)?;
    crate::own::read(c, &mut db)?;
    let embedded = read_items(c, &mut db)?;
    crate::scale::settle(&mut db);
    read_collection_members(c, &mut db, &embedded)?;
    read_playlists(c, &mut db)?;
    read_data(c, &mut db)?;
    Ok(db)
}

/// Users, rights, folder access and avatars. Also reads the 10.7 to 10.10 `jellyfin.db` (the age limit column
/// is `MaxParentalAgeRating` there, `MaxParentalRatingScore` since 10.11; both hold the same score).
pub(crate) fn read_users(c: &Connection, db: &mut SrcDb) -> Result<()> {
    let mut perms: HashMap<Id, HashMap<i64, bool>> = HashMap::new();
    if has_table(c, "Permissions") {
        let mut st = c
            .prepare("SELECT UserId, Kind, Value FROM Permissions")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(sql)?;
        for row in rows {
            let (u, k, v) = row.map_err(sql)?;
            if let Some(u) = guid(&u) {
                perms.entry(u).or_default().insert(k, v != 0);
            }
        }
    }
    let mut prefs = read_preferences(c)?;
    let (mut schedules, odd_hours) = read_schedules(c)?;
    let mut limits = read_session_limits(c)?;
    let mut together = read_sync_play(c)?;
    let mut subs = read_sub_limits(c)?;
    // `Users.RemoteClientBitrateLimit` exists only in newer Jellyfin databases.
    let has_limit_column = c
        .query_row(
            "SELECT count(*) FROM pragma_table_info('Users') WHERE name = 'RemoteClientBitrateLimit'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false);
    let mut avatars: HashMap<Id, String> = HashMap::new();
    if has_table(c, "ImageInfos") {
        let mut st = c
            .prepare("SELECT UserId, Path FROM ImageInfos WHERE UserId IS NOT NULL ORDER BY Id")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (u, path) = row.map_err(sql)?;
            if let Some(u) = guid(&u) {
                avatars.insert(u, path);
            }
        }
    }
    // Fixed query texts per schema (SEC-55: no format!() into SQL).
    let query = match (
        has_column(c, "Users", "MaxParentalRatingScore"),
        has_limit_column,
    ) {
        (true, true) => {
            "SELECT Id, Username, Password, MaxParentalRatingScore, RemoteClientBitrateLimit FROM Users ORDER BY InternalId"
        }
        (true, false) => {
            "SELECT Id, Username, Password, MaxParentalRatingScore, NULL FROM Users ORDER BY InternalId"
        }
        (false, true) => {
            "SELECT Id, Username, Password, MaxParentalAgeRating, RemoteClientBitrateLimit FROM Users ORDER BY InternalId"
        }
        (false, false) => {
            "SELECT Id, Username, Password, MaxParentalAgeRating, NULL FROM Users ORDER BY InternalId"
        }
    };
    let mut st = c.prepare(query).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (id, name, password, max_rating, limit) = row.map_err(sql)?;
        let Some(id) = guid(&id) else { continue };
        let mut pref = |kind: i64| prefs.remove(&(id, kind)).unwrap_or_default();
        let perms = perms.remove(&id).unwrap_or_default();
        let block_unrated = pref(10);
        let (folders, blocked) = (pref(5), pref(2));
        let ids = |l: &[String]| -> Vec<Id> { l.iter().filter_map(|t| guid(t)).collect() };
        // Jellyfin writes the "all libraries" row for everybody.
        let unknown = !perms.contains_key(&16)
            || odd_hours.contains(&id)
            || max_rating.is_some_and(|n| n < 0)
            || !block_unrated.iter().all(|t| knows_unrated(t))
            || ids(&blocked).len() != blocked.len();
        let (max_active_sessions, login_attempts_before_lockout) =
            limits.remove(&id).unwrap_or_default();
        db.users.push(SrcUser {
            id,
            name,
            password: password.filter(|p| !p.is_empty()),
            max_rating,
            rating_label: None,
            block_unrated,
            unrated_by_list: true,
            remote_bitrate_limit: limit.filter(|n| *n > 0),
            perms,
            folders: ids(&folders),
            blocked_folders: ids(&blocked),
            has_avatar: avatars.contains_key(&id),
            avatar_path: avatars.remove(&id),
            rights: SrcRights {
                blocked_tags: pref(0),
                allowed_tags: pref(12),
                enabled_devices: pref(3),
                deletion_folders: pref(6).iter().filter_map(|t| guid(t)).collect(),
                schedules: schedules.remove(&id).unwrap_or_default(),
                max_active_sessions,
                login_attempts_before_lockout,
                sync_play_access: together.remove(&id),
                // `PermissionKind` 10 and 14: `plan.rs` reads them from `perms`.
                enable_all_devices: None,
                enable_content_deletion: None,
                max_sub_rating: subs.remove(&id),
                excluded: Vec::new(),
                closed: Vec::new(),
                unknown,
            },
        });
    }
    crate::habits::read(c, db)
}

/// The `Preferences` lists by person and `PreferenceKind` (Jellyfin `Enums/PreferenceKind.cs`):
/// 0 BlockedTags, 2 BlockedMediaFolders, 3 EnabledDevices, 5 EnabledFolders, 6 EnableContentDeletionFromFolders,
/// 10 BlockUnratedItems (`UnratedItem` names or their numbers), 12 AllowedTags; `,` or `|` apart.
fn read_preferences(c: &Connection) -> Result<HashMap<(Id, i64), Vec<String>>> {
    let mut out = HashMap::new();
    if !has_table(c, "Preferences") {
        return Ok(out);
    }
    let mut st = c
        .prepare(
            "SELECT UserId, Kind, Value FROM Preferences WHERE Kind IN (0, 2, 3, 5, 6, 10, 12)",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (u, kind, v) = row.map_err(sql)?;
        if let Some(u) = guid(&u) {
            let list = v
                .split([',', '|'])
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect();
            out.insert((u, kind), list);
        }
    }
    Ok(out)
}

/// `DynamicDayOfWeek` by its number.
const DAYS: [&str; 10] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Everyday",
    "Weekday",
    "Weekend",
];

/// The access hours of each person, and who has some that nobody can read.
type Schedules = (HashMap<Id, Vec<SrcSchedule>>, HashSet<Id>);

fn read_schedules(c: &Connection) -> Result<Schedules> {
    let (mut out, mut odd) = Schedules::default();
    if !has_table(c, "AccessSchedules") {
        return Ok((out, odd));
    }
    let mut st = c
        .prepare("SELECT UserId, DayOfWeek, StartHour, EndHour FROM AccessSchedules ORDER BY Id")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, f64>(3)?,
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (u, day, start_hour, end_hour) = row.map_err(sql)?;
        let day = usize::try_from(day).ok().and_then(|d| DAYS.get(d));
        let hour = |h: f64| (0.0..=24.0).contains(&h);
        let Some(u) = guid(&u) else { continue };
        match day {
            Some(day) if hour(start_hour) && hour(end_hour) => {
                out.entry(u).or_default().push(SrcSchedule {
                    day: (*day).to_owned(),
                    start_hour,
                    end_hour,
                });
            }
            _ => {
                odd.insert(u);
            }
        }
    }
    Ok((out, odd))
}

/// `MaxActiveSessions` and `LoginAttemptsBeforeLockout` by person.
type SessionLimits = HashMap<Id, (Option<i64>, Option<i64>)>;

fn read_session_limits(c: &Connection) -> Result<SessionLimits> {
    let mut out = SessionLimits::new();
    if !has_column(c, "Users", "MaxActiveSessions")
        || !has_column(c, "Users", "LoginAttemptsBeforeLockout")
    {
        return Ok(out);
    }
    let mut st = c
        .prepare("SELECT Id, MaxActiveSessions, LoginAttemptsBeforeLockout FROM Users")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))
        .map_err(sql)?;
    for row in rows {
        let (u, v) = row.map_err(sql)?;
        if let Some(u) = guid(&u) {
            out.insert(u, v);
        }
    }
    Ok(out)
}

/// `SyncPlayAccess` by person: 0 create and join, 1 join only, 2 none.
fn read_sync_play(c: &Connection) -> Result<HashMap<Id, engine_domain::SyncPlayAccess>> {
    use engine_domain::SyncPlayAccess as A;
    let mut out = HashMap::new();
    if !has_column(c, "Users", "SyncPlayAccess") {
        return Ok(out);
    }
    let mut st = c
        .prepare("SELECT Id, SyncPlayAccess FROM Users")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })
        .map_err(sql)?;
    for row in rows {
        let (u, v) = row.map_err(sql)?;
        let access = match v {
            Some(0) => A::CreateAndJoinGroups,
            Some(1) => A::JoinGroups,
            Some(2) => A::None,
            _ => continue,
        };
        if let Some(u) = guid(&u) {
            out.insert(u, access);
        }
    }
    Ok(out)
}

/// `MaxParentalRatingSubScore` by person (since 10.11).
fn read_sub_limits(c: &Connection) -> Result<HashMap<Id, i64>> {
    let mut out = HashMap::new();
    if !has_column(c, "Users", "MaxParentalRatingSubScore") {
        return Ok(out);
    }
    let mut st = c
        .prepare("SELECT Id, MaxParentalRatingSubScore FROM Users")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
        })
        .map_err(sql)?;
    for row in rows {
        let (u, n) = row.map_err(sql)?;
        if let (Some(u), Some(n)) = (guid(&u), n) {
            out.insert(u, n);
        }
    }
    Ok(out)
}

/// Rating columns of a `BaseItems` row: official, custom, score, sub score, tags.
type RatingCells = (
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

fn read_marks(c: &Connection) -> Result<HashMap<Id, SrcMark>> {
    let mut out: HashMap<Id, SrcMark> = HashMap::new();
    // Fixed query pieces per schema (SEC-55).
    let opt = |name: &'static str| {
        if has_column(c, "BaseItems", name) {
            name
        } else {
            "NULL"
        }
    };
    let query = [
        "SELECT Id, ",
        opt("OfficialRating"),
        ", ",
        opt("CustomRating"),
        ", ",
        opt("InheritedParentalRatingValue"),
        ", ",
        opt("InheritedParentalRatingSubValue"),
        ", ",
        opt("Tags"),
        " FROM BaseItems WHERE IsVirtualItem = 0",
    ]
    .concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            let cells: RatingCells = (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?);
            Ok((r.get::<_, String>(0)?, cells))
        })
        .map_err(sql)?;
    for row in rows {
        let (id, (official, custom, score, sub, tags)) = row.map_err(sql)?;
        let mut m = SrcMark::new(custom, official, tags.as_deref());
        m.score = score;
        m.sub = sub;
        if let Some(id) = guid(&id).filter(|_| !m.is_empty()) {
            out.insert(id, m);
        }
    }
    // Its own tags (4) and those of the folders and series around it (6).
    if has_table(c, "ItemValuesMap") && has_table(c, "ItemValues") {
        let mut st = c
            .prepare("SELECT m.ItemId, v.Value FROM ItemValuesMap m JOIN ItemValues v ON v.ItemValueId = m.ItemValueId WHERE v.Type IN (4, 6)")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (id, tag) = row.map_err(sql)?;
            if let Some(id) = guid(&id) {
                out.entry(id).or_default().tag([tag.as_str()]);
            }
        }
    }
    Ok(out)
}

/// Members a box set lists inside its own `Data` JSON (10.11): file path and/or item id per entry.
pub(crate) type Embedded = HashMap<Id, Vec<(Option<String>, Option<Id>)>>;

fn read_items(c: &Connection, db: &mut SrcDb) -> Result<Embedded> {
    let mut embedded = Embedded::new();
    let mut providers: HashMap<Id, Vec<(Provider, String)>> = HashMap::new();
    if has_table(c, "BaseItemProviders") {
        let mut st = c
            .prepare("SELECT ItemId, ProviderId, ProviderValue FROM BaseItemProviders WHERE ProviderId IN ('Tmdb','Imdb','Tvdb')")
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?;
        for row in rows {
            let (item, p, v) = row.map_err(sql)?;
            if let (Some(item), Some(p)) = (guid(&item), provider_of(&p)) {
                let v = v.trim().to_owned();
                if !v.is_empty() {
                    providers.entry(item).or_default().push((p, v));
                }
            }
        }
    }
    // TopParentId exists since Jellyfin 10.9 (BaseItemEntity.TopParentId); older files lack it.
    // Fixed query texts per schema (SEC-55: no format!() into SQL).
    // Extras and further versions (`OwnerId`) are no titles, but they are files somebody saw or not.
    const BASE: &str = "SELECT Id, Type, Name, ProductionYear, Path, DateCreated, IndexNumber, ParentIndexNumber, SeriesId, ParentId, OwnerId, ExtraType IS NOT NULL";
    const TAIL: &str = " FROM BaseItems WHERE IsVirtualItem = 0 ORDER BY rowid";
    let mut marks = read_marks(c)?;
    db.scored = has_column(c, "BaseItems", "InheritedParentalRatingValue");
    let cols = match (
        has_column(c, "BaseItems", "TopParentId"),
        has_column(c, "BaseItems", "Data"),
    ) {
        (true, true) => ", TopParentId, Data",
        (true, false) => ", TopParentId, NULL",
        (false, true) => ", NULL, Data",
        (false, false) => ", NULL, NULL",
    };
    let query = [BASE, cols, TAIL].concat();
    let mut st = c.prepare(&query).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                (r.get::<_, Option<String>>(10)?, r.get::<_, i64>(11)? != 0),
                r.get::<_, Option<String>>(12)?,
                r.get::<_, Option<Bytes>>(13)?,
            ))
        })
        .map_err(sql)?;
    for row in rows {
        let (
            id,
            ty,
            name,
            year,
            path,
            created,
            index,
            pindex,
            series,
            parent,
            (owner, extra),
            top_parent,
            data,
        ) = row.map_err(sql)?;
        let Some(id) = guid(&id) else { continue };
        let path = path.filter(|p| !p.is_empty());
        let mark = marks.remove(&id).unwrap_or_default();
        let owner = owner
            .as_deref()
            .and_then(guid)
            .filter(|o| *o != Id::default());
        let keep = |files: &mut Vec<SrcFile>, path: Option<String>, of: Option<Id>| {
            if let (Some(path), Some(kind)) = (path, file_kind(&ty)) {
                files.push(SrcFile {
                    id: None,
                    path,
                    kind,
                    group: group_of(&ty),
                    top_parent: top_parent.as_deref().and_then(guid),
                    parent: parent.as_deref().and_then(guid),
                    of,
                    mark: mark.clone(),
                });
            }
        };
        if extra || owner.is_some() {
            keep(&mut db.files, path, owner);
            continue;
        }
        let top = top_parent.as_deref().and_then(guid);
        db.folder_row(&ty, id, top, path.as_deref(), &mark.tags);
        if ty.ends_with("CollectionFolder") {
            let name = name.unwrap_or_default();
            let json = data.as_ref().map(|d| d.0.as_slice());
            db.libraries
                .extend(library_of(id, &name, path.as_deref(), json));
            db.folders.insert(id, name);
            for p in physical_folder_ids(json) {
                db.physical_folders.insert(p, id);
            }
            continue;
        }
        if ty.ends_with("Movies.BoxSet") {
            let name = name.unwrap_or_default();
            if !name.trim().is_empty() {
                let members = linked_entries(data.as_ref().map(|d| d.0.as_slice()));
                if !members.is_empty() {
                    embedded.insert(id, members);
                }
                db.collections.push(SrcCollection {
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
        db.items.push(SrcItem {
            id,
            kind,
            name: name.unwrap_or_default(),
            year: year.and_then(|y| i32::try_from(y).ok()),
            path,
            created_ms: created.as_deref().and_then(parse_ms),
            index: index.and_then(|v| i32::try_from(v).ok()),
            parent_index: pindex.and_then(|v| i32::try_from(v).ok()),
            series_id: series.as_deref().and_then(guid),
            parent_id: parent.as_deref().and_then(guid),
            top_parent: top_parent.as_deref().and_then(guid),
            providers: providers.remove(&id).unwrap_or_default(),
        });
    }
    db.settle_folders();
    db.versions = read_versions(c)?;
    db.complete = true;
    Ok(embedded)
}

/// Versions an administrator put together: each names the title it goes with.
fn read_versions(c: &Connection) -> Result<HashMap<Id, Id>> {
    let mut out = HashMap::new();
    if !has_column(c, "BaseItems", "PrimaryVersionId") {
        return Ok(out);
    }
    let mut st = c
        .prepare("SELECT Id, PrimaryVersionId FROM BaseItems WHERE PrimaryVersionId IS NOT NULL")
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(sql)?;
    for row in rows {
        let (id, film) = row.map_err(sql)?;
        if let (Some(id), Some(film)) = (guid(&id), guid(&film)) {
            out.insert(id, film);
        }
    }
    Ok(out)
}

/// Box set members in the stored order: the `LinkedChildren(ParentId, ChildId)` table (12.x), or, for a
/// box set the table does not list (10.11 has no such table), the entries inside its `Data` JSON, matched
/// to the read items by id or by file path.
fn read_collection_members(c: &Connection, db: &mut SrcDb, embedded: &Embedded) -> Result<()> {
    if db.collections.is_empty() {
        return Ok(());
    }
    fill_collection_members(db, linked_children_table(c)?, embedded);
    Ok(())
}

/// Members of every collection: from `by_parent` (12.x table) or else from the entries inside its own JSON.
pub(crate) fn fill_collection_members(
    db: &mut SrcDb,
    mut by_parent: HashMap<Id, Vec<Id>>,
    embedded: &Embedded,
) {
    let by_path: HashMap<&str, Id> = db
        .items
        .iter()
        .filter_map(|i| i.path.as_deref().map(|p| (p, i.id)))
        .collect();
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    for col in &mut db.collections {
        col.members = by_parent.remove(&col.id).unwrap_or_default();
        if col.members.is_empty() {
            for (path, item) in embedded.get(&col.id).into_iter().flatten() {
                let hit = item
                    .filter(|i| known.contains(i))
                    .or_else(|| path.as_deref().and_then(|p| by_path.get(p).copied()));
                if let Some(h) = hit
                    && !col.members.contains(&h)
                {
                    col.members.push(h);
                }
            }
        }
    }
}

/// The `LinkedChildren(ParentId, ChildId)` table (12.x) as parent -> children in stored order; empty when
/// the layout has no such table (10.11 and older keep the list inside the parent's `Data` JSON).
fn linked_children_table(c: &Connection) -> Result<HashMap<Id, Vec<Id>>> {
    let mut by_parent: HashMap<Id, Vec<Id>> = HashMap::new();
    if has_table(c, "LinkedChildren") {
        // Fixed query texts per schema (SEC-55).
        let query = if has_column(c, "LinkedChildren", "SortOrder") {
            "SELECT ParentId, ChildId FROM LinkedChildren ORDER BY ParentId, SortOrder, rowid"
        } else {
            "SELECT ParentId, ChildId FROM LinkedChildren ORDER BY ParentId, rowid"
        };
        let mut st = c.prepare(query).map_err(sql)?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(sql)?;
        for row in rows {
            let (p, ch) = row.map_err(sql)?;
            if let (Some(p), Some(ch)) = (guid(&p), guid(&ch)) {
                by_parent.entry(p).or_default().push(ch);
            }
        }
    }
    Ok(by_parent)
}

/// A column that holds text in one Jellyfin version and a blob in another (the item `Data` JSON).
pub(crate) struct Bytes(pub Vec<u8>);

impl rusqlite::types::FromSql for Bytes {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        match v {
            rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => {
                Ok(Bytes(b.to_vec()))
            }
            _ => Err(rusqlite::types::FromSqlError::InvalidType),
        }
    }
}

/// The `Data` JSON of an item (a text or a blob column), parsed; `None` for NULL or broken JSON.
pub(crate) fn data_json(raw: Option<&[u8]>) -> Option<serde_json::Value> {
    serde_json::from_slice(raw?).ok()
}

/// `PhysicalFolderIds` (CollectionFolder `Data` JSON): the media folder items of a library, 32 hex digits.
pub(crate) fn physical_folder_ids(data: Option<&[u8]>) -> Vec<Id> {
    data_json(data)
        .and_then(|v| v.get("PhysicalFolderIds").cloned())
        .iter()
        .filter_map(|v| v.as_array())
        .flatten()
        .filter_map(|p| p.as_str().and_then(guid))
        .collect()
}

/// The library a `CollectionFolder` row stands for. Its `Data` JSON lists the media folders
/// (`PhysicalLocationsList`) and, first or last, the library's own folder in Jellyfin's config
/// (the row's `Path`, `.../root/default/<name>`), which is never media. `None`: collections,
/// playlists and the like, or a row without that JSON.
pub(crate) fn library_of(
    id: Id,
    name: &str,
    own: Option<&str>,
    data: Option<&[u8]>,
) -> Option<crate::source::SrcLibrary> {
    let v = data_json(data)?;
    let kind = crate::source::library_kind(v.get("CollectionType").and_then(|t| t.as_str()))?;
    let list = v.get("PhysicalLocationsList")?.as_array()?;
    let mut roots: Vec<String> = Vec::new();
    for p in list.iter().filter_map(|p| p.as_str()) {
        let same =
            |a: &str, b: &str| a.trim_end_matches(['/', '\\']) == b.trim_end_matches(['/', '\\']);
        let config = p.replace('\\', "/").contains("/root/default/");
        if p.trim().is_empty() || config || own.is_some_and(|o| same(o, p)) {
            continue;
        }
        if !roots.iter().any(|r| r == p) {
            roots.push(p.to_owned());
        }
    }
    Some(crate::source::SrcLibrary {
        id,
        name: name.to_owned(),
        kind,
        roots,
        language: None,
        country: None,
        enabled: true,
        options: Default::default(),
        settings_known: false,
    })
}

/// `LinkedChildren` inside an item's `Data` JSON (box sets and playlists): file path and/or item id per
/// entry, in stored order. Jellyfin writes the id as `ItemId` (a GUID) or, for path-less entries, as
/// `LibraryItemId` (32 hex digits).
pub(crate) fn linked_entries(data: Option<&[u8]>) -> Vec<(Option<String>, Option<Id>)> {
    data_json(data)
        .and_then(|v| v.get("LinkedChildren").cloned())
        .iter()
        .filter_map(|v| v.as_array())
        .flatten()
        .map(|e| {
            let text = |k: &str| e.get(k).and_then(|v| v.as_str());
            (
                text("Path").filter(|p| !p.is_empty()).map(str::to_owned),
                text("LibraryItemId")
                    .and_then(guid)
                    .or_else(|| text("ItemId").and_then(guid)),
            )
        })
        .filter(|(p, i)| p.is_some() || i.is_some())
        .collect()
}

/// One playlist as the database stores it, before its members are resolved.
pub(crate) struct RawPlaylist {
    pub id: Id,
    pub name: String,
    pub owner: Option<Id>,
    /// `PlaylistMediaType` / `MediaType` said `Audio`.
    pub audio: bool,
    /// Everybody sees it.
    pub public: bool,
    /// Public, or shown to somebody beside the owner.
    pub shared: bool,
    /// Members named inside the playlist's own `Data` JSON.
    pub listed: Vec<(Option<String>, Option<Id>)>,
}

/// Reads a playlist row's `Data` JSON: owner (`OwnerUserId`, 32 hex digits), media type and members.
pub(crate) fn raw_playlist(
    id: Id,
    name: Option<String>,
    media_type: Option<&str>,
    owner_column: Option<&str>,
    data: Option<&[u8]>,
) -> RawPlaylist {
    let json = data_json(data);
    let text = |k: &str| {
        json.as_ref()
            .and_then(|v| v.get(k))
            .and_then(|v| v.as_str())
    };
    let owner = text("OwnerUserId")
        .and_then(guid)
        .or_else(|| owner_column.and_then(guid))
        .filter(|o| *o != Id::default());
    let audio = text("PlaylistMediaType").or(media_type) == Some("Audio");
    let set = |k: &str| json.as_ref().and_then(|v| v.get(k));
    let public = set("OpenAccess").and_then(|v| v.as_bool()) == Some(true);
    let people = set("Shares").and_then(|v| v.as_array());
    let other = |p: &serde_json::Value| {
        let who = p.get("UserId").and_then(|v| v.as_str()).and_then(guid);
        who.is_none() || who != owner
    };
    let shared = public || people.is_some_and(|p| p.iter().any(other));
    RawPlaylist {
        id,
        name: name.unwrap_or_default(),
        owner,
        audio,
        public,
        shared,
        listed: linked_entries(data),
    }
}

/// Turns raw playlists into [`SrcPlaylist`]s. Members come from `table` (12.x `LinkedChildren`, by playlist id)
/// or else from the entries inside the playlist's JSON, matched to items (or, for audio, `tracks`) by id and
/// then by file path. An entry that names neither is dropped; an id the reader did not import is kept so the
/// report counts it as unmatched.
pub(crate) fn fill_playlists(
    db: &mut SrcDb,
    raw: Vec<RawPlaylist>,
    table: &HashMap<Id, Vec<Id>>,
    tracks: &[SrcTrack],
) {
    let item_by_path: HashMap<&str, Id> = db
        .items
        .iter()
        .filter_map(|i| i.path.as_deref().map(|p| (p, i.id)))
        .collect();
    let track_by_id: HashMap<Id, &SrcTrack> = tracks.iter().map(|t| (t.id, t)).collect();
    let track_by_path: HashMap<&str, Id> = tracks
        .iter()
        .filter_map(|t| t.path.as_deref().map(|p| (p, t.id)))
        .collect();
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let mut used_tracks: Vec<Id> = Vec::new();
    let mut out = Vec::new();
    for p in raw {
        let ids: Vec<Id> = match table.get(&p.id) {
            Some(t) if !t.is_empty() => t.clone(),
            _ => p
                .listed
                .iter()
                .filter_map(|(path, id)| {
                    let by_path = |paths: &HashMap<&str, Id>| {
                        path.as_deref().and_then(|x| paths.get(x).copied())
                    };
                    match id {
                        Some(i) if known.contains(i) || track_by_id.contains_key(i) => Some(*i),
                        _ => by_path(&item_by_path)
                            .or_else(|| by_path(&track_by_path))
                            .or(*id),
                    }
                })
                .collect(),
        };
        let audio_members = ids.iter().filter(|i| track_by_id.contains_key(i)).count();
        let audio = p.audio || (audio_members > 0 && audio_members == ids.len());
        let members: Vec<Id> = if audio {
            ids.into_iter()
                .filter(|i| track_by_id.contains_key(i))
                .collect()
        } else {
            ids.into_iter()
                .filter(|i| !track_by_id.contains_key(i))
                .collect()
        };
        if audio {
            used_tracks.extend(members.iter().copied());
        }
        if p.shared && db.users.len() > 1 {
            db.shared_playlists.insert(p.id);
        }
        if p.public {
            db.public_playlists.insert(p.id);
        }
        out.push(SrcPlaylist {
            id: p.id,
            name: p.name,
            owner: p.owner,
            members,
            audio,
        });
    }
    used_tracks.sort();
    used_tracks.dedup();
    let have: std::collections::HashSet<Id> = db.tracks.iter().map(|t| t.id).collect();
    for t in used_tracks {
        if !have.contains(&t)
            && let Some(t) = track_by_id.get(&t)
        {
            db.tracks.push((*t).clone());
        }
    }
    db.playlists.extend(out);
}

/// Playlists of a 10.11 / 12.x database (`BaseItems.Type` ends in `Playlists.Playlist`) and the music
/// tracks the audio ones point at.
fn read_playlists(c: &Connection, db: &mut SrcDb) -> Result<()> {
    // The row itself is read even when it carries an `OwnerId` (the item query skips such rows).
    let has_data = has_column(c, "BaseItems", "Data");
    let has_media = has_column(c, "BaseItems", "MediaType");
    let query = match (has_data, has_media) {
        (true, true) => {
            "SELECT Id, Name, Data, MediaType, OwnerId FROM BaseItems WHERE Type LIKE '%Playlists.Playlist' ORDER BY rowid"
        }
        (true, false) => {
            "SELECT Id, Name, Data, NULL, OwnerId FROM BaseItems WHERE Type LIKE '%Playlists.Playlist' ORDER BY rowid"
        }
        (false, true) => {
            "SELECT Id, Name, NULL, MediaType, OwnerId FROM BaseItems WHERE Type LIKE '%Playlists.Playlist' ORDER BY rowid"
        }
        (false, false) => {
            "SELECT Id, Name, NULL, NULL, OwnerId FROM BaseItems WHERE Type LIKE '%Playlists.Playlist' ORDER BY rowid"
        }
    };
    let mut st = c.prepare(query).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<Bytes>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
            ))
        })
        .map_err(sql)?;
    let mut raw = Vec::new();
    for row in rows {
        let (id, name, data, media, owner) = row.map_err(sql)?;
        let Some(id) = guid(&id) else { continue };
        raw.push(raw_playlist(
            id,
            name,
            media.as_deref(),
            owner.as_deref(),
            data.as_ref().map(|d| d.0.as_slice()),
        ));
    }
    if raw.is_empty() {
        return Ok(());
    }
    // Tracks are only read when a playlist exists.
    let album = if has_column(c, "BaseItems", "Album") {
        "SELECT Id, Name, Path, Album FROM BaseItems WHERE Type LIKE '%Audio.Audio' ORDER BY rowid"
    } else {
        "SELECT Id, Name, Path, NULL FROM BaseItems WHERE Type LIKE '%Audio.Audio' ORDER BY rowid"
    };
    let mut st = c.prepare(album).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(sql)?;
    let mut tracks = Vec::new();
    for row in rows {
        let (id, title, path, album) = row.map_err(sql)?;
        let Some(id) = guid(&id) else { continue };
        tracks.push(SrcTrack {
            id,
            title: title.unwrap_or_default(),
            album: album.filter(|a| !a.trim().is_empty()),
            path: path.filter(|p| !p.is_empty()),
        });
    }
    let table = linked_children_table(c)?;
    fill_playlists(db, raw, &table, &tracks);
    Ok(())
}

fn read_data(c: &Connection, db: &mut SrcDb) -> Result<()> {
    let known: std::collections::HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let users: std::collections::HashSet<Id> = db.users.iter().map(|u| u.id).collect();
    let mut st = c
        .prepare(
            "SELECT ItemId, UserId, Played, PlayCount, PlaybackPositionTicks, IsFavorite, LastPlayedDate, Rating \
             FROM UserData ORDER BY ItemId, UserId, CustomDataKey",
        )
        .map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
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
    for row in rows {
        let (item, user, played, count, ticks, fav, last, rating) = row.map_err(sql)?;
        let (Some(item), Some(user)) = (guid(&item), guid(&user)) else {
            continue;
        };
        if !users.contains(&user) {
            db.skipped_data_rows += 1;
            continue;
        }
        // PlaybackPositionTicks are 100 ns units; the engine keeps milliseconds.
        let rec = SrcData {
            user,
            item,
            played: played != 0,
            play_count: u32::try_from(count.max(0)).unwrap_or(u32::MAX),
            position_ms: (ticks / 10_000).max(0),
            favourite: fav != 0,
            last_played_ms: last.as_deref().and_then(parse_ms),
            rating,
        };
        match folded.get_mut(&(item, user)) {
            Some(prev) => *prev = fold(prev, &rec),
            None => {
                folded.insert((item, user), rec);
            }
        }
    }
    // Titles go on as they were; the rest is music (read below) or something the engine does not take.
    let (video, other) = crate::music::split_rows(folded, &known);
    db.data = state_only(video);
    let rows = state_only(other);
    if !rows.is_empty() {
        let wanted: std::collections::HashSet<Id> = rows.iter().map(|r| r.item).collect();
        let found = read_music(c, &wanted)?;
        crate::music::attach(db, found, rows);
    }
    Ok(())
}

/// The artists, albums and tracks among `wanted` (items a person has state for).
fn read_music(c: &Connection, wanted: &std::collections::HashSet<Id>) -> Result<Vec<SrcMusic>> {
    let album = if has_column(c, "BaseItems", "Album") {
        "Album"
    } else {
        "NULL"
    };
    let artists = if has_column(c, "BaseItems", "AlbumArtists") {
        "AlbumArtists"
    } else {
        "NULL"
    };
    let query = format!(
        // lint-security: allow SEC-55 (only the fixed column names above or NULL are interpolated)
        "SELECT Id, Type, Name, Path, {album}, {artists} FROM BaseItems \
         WHERE Type LIKE '%Audio.MusicArtist' OR Type LIKE '%Audio.MusicAlbum' OR Type LIKE '%Audio.Audio' ORDER BY rowid"
    );
    let mut st = c.prepare(&query).map_err(sql)?;
    let rows = st
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(sql)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, ty, name, path, album, album_artists) = row.map_err(sql)?;
        let Some(id) = guid(&id).filter(|i| wanted.contains(i)) else {
            continue;
        };
        if let Some(m) = music_row(id, &ty, name, path, album, album_artists) {
            out.push(m);
        }
    }
    Ok(out)
}

/// One `BaseItems` / `TypedBaseItems` row of a music type as a [`SrcMusic`].
pub(crate) fn music_row(
    id: Id,
    type_name: &str,
    name: Option<String>,
    path: Option<String>,
    album: Option<String>,
    album_artists: Option<String>,
) -> Option<SrcMusic> {
    let kind = match type_name.rsplit('.').next()? {
        "MusicArtist" => MusicKind::Artist,
        "MusicAlbum" => MusicKind::Album,
        "Audio" => MusicKind::Track,
        _ => return None,
    };
    Some(SrcMusic {
        id,
        kind,
        name: name.unwrap_or_default(),
        path: path.filter(|p| !p.is_empty()),
        album: album.filter(|a| !a.trim().is_empty()),
        artist: album_artists
            .as_deref()
            .and_then(crate::music::first_artist),
    })
}

/// Rows that carry nothing (Jellyfin creates one per viewed item) are not state.
pub(crate) fn state_only(folded: BTreeMap<(Id, Id), SrcData>) -> Vec<SrcData> {
    folded
        .into_values()
        .filter(|d| {
            d.played || d.play_count > 0 || d.position_ms > 0 || d.favourite || d.rating.is_some()
        })
        .collect()
}

/// Two legacy-key rows of one pair: the newer play wins, favourites add up.
pub(crate) fn fold(a: &SrcData, b: &SrcData) -> SrcData {
    let (hi, lo) = match a.last_played_ms.cmp(&b.last_played_ms) {
        std::cmp::Ordering::Less => (b, a),
        _ => (a, b),
    };
    let tie = a.last_played_ms == b.last_played_ms;
    SrcData {
        user: a.user,
        item: a.item,
        played: if tie { a.played || b.played } else { hi.played },
        play_count: a.play_count.max(b.play_count),
        position_ms: if tie {
            a.position_ms.max(b.position_ms)
        } else {
            hi.position_ms
        },
        favourite: a.favourite || b.favourite,
        last_played_ms: a.last_played_ms.max(b.last_played_ms),
        rating: hi.rating.or(lo.rating),
    }
}
