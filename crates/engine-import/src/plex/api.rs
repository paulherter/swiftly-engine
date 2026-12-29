//! Reads a running Plex Media Server over its HTTP API with the owner's `X-Plex-Token`. Read-only on the server
//! (only `GET`). The token lives in this struct in memory and in one request header; it is never written to a
//! database, file or log, and `Debug` hides it.
//!
//! What the API can and cannot give (Plex keeps watch state per account, and the server only shows it to that account's token):
//! - the token's own account: everything (watched, resume, ratings, collections, playlists);
//! - home users (family members of the owner's plex.tv home): only when the admin allows one call to plex.tv, which
//!   hands out a token per home user (`PlexTv`); a PIN-protected home user needs the PIN;
//! - friends (own plex.tv accounts) and everyone else: no state over the API. They arrive as users without state;
//!   a copy of the database file has all accounts.

use std::collections::{BTreeMap, HashMap, HashSet};

use engine_domain::{ItemKind, Result, UnratedItem};
use serde_json::Value;
use swiftly_proto::Id;

use super::client::{Api, err, rows_of};
use super::{FAVOURITE_FROM, id_of, library, provider_of};
use crate::source::{
    SourceReader, SrcCollection, SrcData, SrcDb, SrcFile, SrcItem, SrcKind, SrcMark, SrcPlaylist,
    SrcRights, SrcTrack, SrcUser,
};

const PAGE: usize = 200;
const PLEX_TV: &str = "https://plex.tv";

/// Opt-in plex.tv call that turns the owner's token into one token per home user, so their watch state can be read.
/// Contacts plex.tv (and only plex.tv); the tokens it returns stay in memory for this one read.
#[derive(Clone, Default)]
pub struct PlexTv {
    base: Option<String>,
    pins: HashMap<String, String>,
}

impl std::fmt::Debug for PlexTv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlexTv(pins hidden)")
    }
}

impl PlexTv {
    pub fn new() -> PlexTv {
        PlexTv::default()
    }

    /// The PIN of a PIN-protected home user, by the name Plex shows.
    #[must_use]
    pub fn pin(mut self, user: &str, pin: &str) -> PlexTv {
        self.pins.insert(user.trim().to_lowercase(), pin.to_owned());
        self
    }

    /// Another plex.tv address (tests only; same address rules as the server).
    #[doc(hidden)]
    #[must_use]
    pub fn at(mut self, base: &str) -> PlexTv {
        self.base = Some(base.to_owned());
        self
    }
}

struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(hidden)")
    }
}

/// Reads a Plex server over HTTP. Build it with [`PlexReader::new`], hand it to `run_source`.
#[derive(Debug)]
pub struct PlexReader {
    url: String,
    token: Token,
    tv: Option<PlexTv>,
    favourite_from_rating: bool,
}

impl PlexReader {
    /// `url` is the server's address as the admin typed it (e.g. `http://192.168.1.5:32400`); checked when reading.
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> PlexReader {
        PlexReader {
            url: url.into(),
            token: Token(token.into()),
            tv: None,
            favourite_from_rating: false,
        }
    }

    /// Also read the home users' state (calls plex.tv, off by default).
    #[must_use]
    pub fn with_plex_tv(mut self, tv: PlexTv) -> PlexReader {
        self.tv = Some(tv);
        self
    }

    /// Treat a rating of 9 or 10 as a favourite (Plex has none; off by default).
    #[must_use]
    pub fn favourites_from_ratings(mut self, on: bool) -> PlexReader {
        self.favourite_from_rating = on;
        self
    }
}

impl SourceReader for PlexReader {
    fn name(&self) -> &'static str {
        "plex-api"
    }

    fn read(&self) -> Result<SrcDb> {
        // Own thread and runtime, so the blocking reader also works inside an async caller.
        std::thread::scope(|s| {
            s.spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| err(format!("cannot start the reader: {e}")))?
                    .block_on(read_all(self))
            })
            .join()
            .unwrap_or_else(|_| Err(err("the reader stopped unexpectedly")))
        })
    }
}

/// What a server says about itself (`GET /identity`, no token needed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlexProbe {
    pub version: String,
    pub claimed: bool,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn n(v: &Value, k: &str) -> Option<i64> {
    // Plex writes ids as strings and counts as numbers.
    v.get(k)
        .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
}

fn key_of(v: &Value) -> Option<i64> {
    n(v, "ratingKey")
}

fn kind_of(t: &str) -> Option<SrcKind> {
    match t {
        "movie" => Some(SrcKind::Movie),
        "show" => Some(SrcKind::Series),
        "season" => Some(SrcKind::Season),
        "episode" => Some(SrcKind::Episode),
        _ => None,
    }
}

/// One item of a section listing.
pub(crate) fn item(v: &Value, folder: Id) -> Option<SrcItem> {
    let kind = kind_of(s(v, "type")?)?;
    let key = key_of(v)?;
    let mut providers: Vec<(engine_domain::Provider, String)> = Vec::new();
    if matches!(kind, SrcKind::Movie | SrcKind::Series) {
        providers.extend(s(v, "guid").and_then(provider_of));
        for g in v
            .get("Guid")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            providers.extend(s(g, "id").and_then(provider_of));
        }
        providers.sort_by_key(|(p, v)| (format!("{p:?}"), v.clone()));
        providers.dedup();
    }
    let path = match kind {
        SrcKind::Movie | SrcKind::Episode => v
            .pointer("/Media/0/Part/0/file")
            .and_then(Value::as_str)
            .filter(|p| !p.is_empty())
            .map(str::to_owned),
        _ => None,
    };
    let parent = n(v, "parentRatingKey").map(|p| id_of("item", p));
    let series = match kind {
        SrcKind::Season => parent,
        SrcKind::Episode => n(v, "grandparentRatingKey").map(|p| id_of("item", p)),
        _ => None,
    };
    Some(SrcItem {
        id: id_of("item", key),
        kind,
        name: s(v, "title").unwrap_or_default().to_owned(),
        year: n(v, "year")
            .and_then(|y| i32::try_from(y).ok())
            .filter(|y| *y > 0),
        path,
        created_ms: n(v, "addedAt")
            .filter(|t| *t > 0)
            .and_then(|t| t.checked_mul(1000)),
        index: n(v, "index").and_then(|i| i32::try_from(i).ok()),
        parent_index: if kind == SrcKind::Episode {
            n(v, "parentIndex").and_then(|i| i32::try_from(i).ok())
        } else {
            None
        },
        series_id: series,
        parent_id: if kind == SrcKind::Movie || kind == SrcKind::Series {
            None
        } else {
            parent
        },
        top_parent: Some(folder),
        providers,
    })
}

/// The viewing account's state of one listed item, or `None` when it carries nothing.
pub(crate) fn data(user: Id, v: &Value, favourite_from_rating: bool) -> Option<SrcData> {
    kind_of(s(v, "type")?)?;
    let count = u32::try_from(n(v, "viewCount").unwrap_or(0).max(0)).unwrap_or(u32::MAX);
    let rating = v
        .get("userRating")
        .and_then(Value::as_f64)
        .filter(|r| *r > 0.0);
    let d = SrcData {
        user,
        item: id_of("item", key_of(v)?),
        played: count > 0,
        play_count: count,
        position_ms: n(v, "viewOffset").unwrap_or(0).max(0),
        favourite: favourite_from_rating && rating.is_some_and(|r| r >= FAVOURITE_FROM),
        last_played_ms: n(v, "lastViewedAt")
            .filter(|t| *t > 0)
            .and_then(|t| t.checked_mul(1000)),
        rating,
    };
    (d.played || d.position_ms > 0 || d.favourite || d.rating.is_some()).then_some(d)
}

/// Every file of a listed row.
fn parts_of(v: &Value, folder: Id) -> impl Iterator<Item = SrcFile> + '_ {
    let list = |v: &Value, k: &str| -> Vec<Value> {
        let l = v.get(k).and_then(Value::as_array);
        l.cloned().unwrap_or_default()
    };
    let id = key_of(v).map(|k| id_of("item", k));
    let (kind, group) = match s(v, "type") {
        Some("movie") => (ItemKind::Movie, UnratedItem::Movie),
        Some("episode") => (ItemKind::Episode, UnratedItem::Series),
        Some("track") => (ItemKind::Track, UnratedItem::Music),
        Some("photo") => (ItemKind::Photo, UnratedItem::Other),
        _ => (ItemKind::Video, UnratedItem::Other),
    };
    list(v, "Media")
        .into_iter()
        .flat_map(move |m| list(&m, "Part"))
        .filter_map(|p| s(&p, "file").map(str::to_owned))
        .filter(|p| !p.is_empty())
        .map(move |path| SrcFile {
            id,
            path,
            kind,
            group,
            top_parent: Some(folder),
            parent: None,
            of: None,
            mark: SrcMark::default(),
        })
}

/// The music and photo libraries: key, id and the type of their files.
fn others_of(secs: &Value) -> Vec<(String, Id, &'static str)> {
    let of = |d: &Value| {
        let ty = match s(d, "type")? {
            "artist" => "10",
            "photo" => "13",
            _ => return None,
        };
        let key = s(d, "key")?;
        Some((
            key.to_owned(),
            id_of("section", key.parse().unwrap_or(0)),
            ty,
        ))
    };
    rows_of(secs).iter().filter_map(of).collect()
}

#[derive(Clone)]
struct Section {
    key: String,
    show: bool,
    folder: Id,
}

async fn read_all(r: &PlexReader) -> Result<SrcDb> {
    let api = Api::new(&r.url, &r.token.0)?;
    let mut db = SrcDb {
        path_first: true,
        ..SrcDb::default()
    };

    // The token is proven by this first call.
    let root = api.get("", &[]).await?;
    let mc = root.get("MediaContainer").unwrap_or(&Value::Null);
    if s(mc, "machineIdentifier").is_none() {
        return Err(err("this is not a Plex Media Server"));
    }
    db.server_id = s(mc, "machineIdentifier").map(str::to_owned);
    let owner_name = s(mc, "myPlexUsername").unwrap_or_default().to_owned();

    // Accounts (admin only). A token without admin rights still reads its own state.
    let mut accounts: Vec<(i64, String)> = Vec::new();
    let mut thumbs: HashMap<i64, String> = HashMap::new();
    match api.get("accounts", &[]).await {
        Ok(a) => {
            for row in rows_of(&a) {
                if let (Some(id), Some(name)) = (n(row, "id"), s(row, "name"))
                    && id > 0
                {
                    let name = name.trim();
                    let name = if name.is_empty() {
                        format!("Plex user {id}")
                    } else {
                        name.to_owned()
                    };
                    accounts.push((id, name));
                    if let Some(t) = s(row, "thumb").filter(|t| t.starts_with("http")) {
                        thumbs.insert(id, t.to_owned());
                    }
                }
            }
        }
        Err(_) => db.notes.push(
            "The server did not list its accounts; only the token's own account is read.".into(),
        ),
    }
    if accounts.is_empty() {
        let name = if owner_name.is_empty() {
            "Plex owner".to_owned()
        } else {
            owner_name.clone()
        };
        accounts.push((1, name));
    }
    let owner = accounts
        .iter()
        .find(|(_, name)| !owner_name.is_empty() && name.eq_ignore_ascii_case(&owner_name))
        .or_else(|| accounts.iter().find(|(id, _)| *id == 1))
        .map_or(accounts[0].0, |(id, _)| *id);
    for (id, name) in &accounts {
        db.users.push(SrcUser {
            id: id_of("user", *id),
            name: name.clone(),
            password: None,
            max_rating: None,
            rating_label: None,
            block_unrated: Vec::new(),
            unrated_by_list: false,
            remote_bitrate_limit: None,
            perms: HashMap::from([(0, *id == owner), (16, true)]),
            folders: Vec::new(),
            blocked_folders: Vec::new(),
            has_avatar: thumbs.contains_key(id),
            avatar_path: thumbs.get(id).cloned(),
            // Only plex.tv knows what the others are kept from; what it says below settles it.
            rights: SrcRights {
                unknown: *id != owner,
                ..SrcRights::default()
            },
        });
    }

    // Libraries.
    let secs = api.get("library/sections", &[]).await?;
    let mut sections: Vec<Section> = Vec::new();
    let all_keys: Vec<String> = rows_of(&secs)
        .iter()
        .filter_map(|d| s(d, "key").map(str::to_owned))
        .collect();
    for d in rows_of(&secs) {
        let (Some(key), Some(ty)) = (s(d, "key"), s(d, "type")) else {
            continue;
        };
        let roots = d
            .get("Location")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| s(l, "path").map(str::to_owned))
            .collect();
        db.libraries.extend(library(
            id_of("section", key.parse().unwrap_or(0)),
            s(d, "title").unwrap_or_default(),
            match ty {
                "movie" => 1,
                "show" => 2,
                "artist" => 8,
                "photo" => 13,
                _ => 0,
            },
            s(d, "language"),
            roots,
        ));
        if ty == "movie" || ty == "show" {
            let folder = id_of("section", key.parse().unwrap_or(0));
            db.folders
                .insert(folder, s(d, "title").unwrap_or_default().to_owned());
            sections.push(Section {
                key: key.to_owned(),
                show: ty == "show",
                folder,
            });
        } else {
            *db.skipped_types.entry(format!("{ty} library")).or_default() += 1;
        }
    }

    // Owner pass: the catalogue and the owner's state in one walk.
    let mut seen: HashSet<Id> = HashSet::new();
    let mut state: BTreeMap<(Id, Id), SrcData> = BTreeMap::new();
    let owner_id = id_of("user", owner);
    let cut_off = walk(&api, &sections, |folder, v| {
        if let Some(it) = item(v, folder)
            && seen.insert(it.id)
        {
            let mark = SrcMark::new(None, s(v, "contentRating").map(str::to_owned), None);
            db.files
                .extend(parts_of(v, folder).skip(1).map(|f| SrcFile {
                    id: None,
                    of: Some(it.id),
                    ..f
                }));
            if !mark.is_empty() {
                db.marks.insert(it.id, mark);
            }
            db.items.push(it);
        }
        if let Some(d) = data(owner_id, v, r.favourite_from_rating) {
            state.insert((d.user, d.item), d);
        }
    })
    .await?;
    db.unlisted.extend(cut_off);

    // Home users, when the admin allowed the plex.tv call.
    let others: Vec<&(i64, String)> = accounts.iter().filter(|(id, _)| *id != owner).collect();
    let mut without: Vec<String> = Vec::new();
    if let Some(tv) = &r.tv {
        let tokens = home_tokens(&r.token.0, tv, &others, &mut db.notes).await;
        for (id, name) in &others {
            let uid = id_of("user", *id);
            if let Some(info) = tokens.get(id)
                && let Some(u) = db.users.iter_mut().find(|u| u.id == uid)
            {
                u.rating_label = info.limit.clone();
                if let Some(t) = info.thumb.clone().filter(|_| !u.has_avatar) {
                    u.has_avatar = true;
                    u.avatar_path = Some(t);
                }
            }
            let Some((info, tok)) = tokens.get(id).and_then(|i| Some((i, i.token.as_deref()?)))
            else {
                without.push(name.clone());
                continue;
            };
            let user_api = Api::new(&r.url, tok)?;
            // Plex shows a person only the libraries shared with them: their list is their access.
            // Without it nobody knows what they may see, and what they have watched is all that
            // comes over.
            let shared = user_api.get("library/sections", &[]).await.ok();
            let mut open: HashSet<&str> = shared
                .iter()
                .flat_map(rows_of)
                .filter_map(|d| s(d, "key"))
                .collect();
            let mine: Vec<Section> = sections
                .iter()
                .filter(|sec| shared.is_none() || open.contains(sec.key.as_str()))
                .cloned()
                .collect();
            let mut shown: HashSet<Id> = HashSet::new();
            walk(&user_api, &mine, |_, v| {
                shown.extend(key_of(v).map(|k| id_of("item", k)));
                if let Some(d) = data(uid, v, r.favourite_from_rating) {
                    state.insert((d.user, d.item), d);
                }
            })
            .await?;
            for (key, _, ty) in &others_of(&secs) {
                if !open.contains(key.as_str()) {
                    continue;
                }
                // A filter for music or photos has no counterpart here: such a library stays shut.
                let filtered = if *ty == "10" { info.music } else { info.photos };
                let path = format!("library/sections/{key}/all");
                let q = [("type", (*ty).to_owned())];
                let each = |v: &Value| shown.extend(key_of(v).map(|k| id_of("item", k)));
                if filtered || user_api.pages(&path, &q, PAGE, each).await.is_err() {
                    open.remove(key.as_str());
                }
            }
            for sec in &mine {
                let path = format!("library/sections/{}/collections", sec.key);
                let each = |v: &Value| shown.extend(key_of(v).map(|k| id_of("collection", k)));
                // Unread ones count as hidden.
                let _ = user_api.pages(&path, &[], PAGE, each).await;
            }
            if let Some(u) = db.users.iter_mut().find(|u| u.id == uid) {
                u.perms
                    .insert(16, all_keys.iter().all(|k| open.contains(k.as_str())));
                // Every section, music and photos too: `libraries.rs` knows them all.
                u.folders = all_keys
                    .iter()
                    .filter(|k| open.contains(k.as_str()))
                    .map(|k| id_of("section", k.parse().unwrap_or(0)))
                    .collect();
                u.rights.unknown = shared.is_none() || info.more;
            }
            db.seen_by.insert(uid, shown);
            db.short_lists += user_api.short_lists();
        }
    } else {
        without = others.iter().map(|(_, name)| name.clone()).collect();
    }
    if !without.is_empty() {
        db.notes.push(format!(
            "No watch state could be read for: {}. Plex only shows a person's state to that person's own token; for everybody else import from a copy of the database file.",
            without.join(", ")
        ));
    }
    if r.tv.is_none() && !others.is_empty() {
        db.notes.push("Age limits and library access of the other Plex users are only known to plex.tv. They start without a library; give them theirs in Admin > People.".into());
    }
    let judged = |u: &SrcUser| u.is_limited() && !u.rights.unknown;
    if db.users.iter().any(judged) {
        // Music and photos do not come over, but they say whose they were.
        for (key, folder, ty) in &others_of(&secs) {
            let path = format!("library/sections/{key}/all");
            let q = [("type", (*ty).to_owned())];
            let mut files = Vec::new();
            let each = |v: &Value| files.extend(parts_of(v, *folder));
            if !matches!(api.pages(&path, &q, PAGE, each).await, Ok(true)) {
                db.unlisted.insert(*folder);
            }
            db.files.extend(files);
        }
        db.complete = true;
    }
    let known: HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let before = state.len();
    db.data = state
        .into_values()
        .filter(|d| known.contains(&d.item))
        .collect();
    db.skipped_data_rows = u64::try_from(before - db.data.len()).unwrap_or(0);

    read_collections(&api, &sections, &mut db).await?;
    read_playlists(&api, &mut db, id_of("user", owner)).await?;
    db.short_lists += api.short_lists();
    Ok(db)
}

/// Calls `each(folder, row)` for every movie (movie libraries) or show, season and episode (show
/// libraries). Returns the libraries whose list ended before the number the server gave.
async fn walk(
    api: &Api,
    sections: &[Section],
    mut each: impl FnMut(Id, &Value),
) -> Result<Vec<Id>> {
    let mut cut_off = Vec::new();
    for sec in sections {
        let path = format!("library/sections/{}/all", sec.key);
        let types: &[&str] = if sec.show { &["2", "3", "4"] } else { &["1"] };
        for t in types {
            let q = [("type", (*t).to_owned()), ("includeGuids", "1".to_owned())];
            if !api.pages(&path, &q, PAGE, |v| each(sec.folder, v)).await? {
                cut_off.push(sec.folder);
            }
        }
    }
    Ok(cut_off)
}

async fn read_collections(api: &Api, sections: &[Section], db: &mut SrcDb) -> Result<()> {
    let known: HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    for sec in sections {
        let mut cols: Vec<(i64, String)> = Vec::new();
        api.pages(
            &format!("library/sections/{}/collections", sec.key),
            &[],
            PAGE,
            |v| {
                if let (Some(k), Some(t)) = (key_of(v), s(v, "title"))
                    && !t.trim().is_empty()
                {
                    cols.push((k, t.to_owned()));
                }
            },
        )
        .await?;
        for (k, name) in cols {
            let mut members = Vec::new();
            api.pages(
                &format!("library/collections/{k}/children"),
                &[],
                PAGE,
                |v| {
                    if let Some(m) = key_of(v).map(|m| id_of("item", m))
                        && known.contains(&m)
                    {
                        members.push(m);
                    }
                },
            )
            .await?;
            db.collections.push(SrcCollection {
                id: id_of("collection", k),
                name,
                members,
                mark: SrcMark::default(),
            });
        }
    }
    Ok(())
}

async fn read_playlists(api: &Api, db: &mut SrcDb, owner: Id) -> Result<()> {
    let known: HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let mut lists: Vec<(i64, String, bool)> = Vec::new();
    api.pages("playlists", &[], PAGE, |v| {
        if let (Some(k), Some(t)) = (key_of(v), s(v, "title")) {
            match s(v, "playlistType") {
                Some("video") => lists.push((k, t.to_owned(), false)),
                Some("audio") => lists.push((k, t.to_owned(), true)),
                _ => {
                    *db.skipped_types.entry("photo playlist".into()).or_default() += 1;
                }
            }
        }
    })
    .await?;
    for (k, name, audio) in lists {
        let mut members = Vec::new();
        let mut tracks = Vec::new();
        api.pages(&format!("playlists/{k}/items"), &[], PAGE, |v| {
            let Some(key) = key_of(v) else { return };
            let m = id_of("item", key);
            if audio {
                tracks.push(SrcTrack {
                    id: m,
                    title: s(v, "title").unwrap_or_default().to_owned(),
                    album: s(v, "parentTitle")
                        .filter(|a| !a.trim().is_empty())
                        .map(str::to_owned),
                    path: v
                        .pointer("/Media/0/Part/0/file")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                });
                members.push(m);
            } else if known.contains(&m) {
                members.push(m);
            }
        })
        .await?;
        db.tracks.extend(tracks);
        db.playlists.push(SrcPlaylist {
            id: id_of("playlist", k),
            name,
            owner: Some(owner),
            members,
            audio,
        });
    }
    Ok(())
}

/// What plex.tv knows about one home user, next to the token its switch gives.
struct HomeInfo {
    /// `None`: it needs a PIN, or plex.tv refused it. What the listing says still counts.
    token: Option<String>,
    thumb: Option<String>,
    /// The age limit as a rating label, for a managed or restricted user.
    limit: Option<String>,
    /// Something else is hidden from them that the import can not read.
    more: bool,
    /// Some of the music, or of the photos, is.
    music: bool,
    photos: bool,
}

/// `%2F` and the like as the character they stand for (`de%2F12`).
fn plain(t: &str) -> String {
    let (mut out, mut rest) = (Vec::new(), t.as_bytes());
    while let Some((c, after)) = rest.split_first() {
        let code = after.get(..2).and_then(|h| std::str::from_utf8(h).ok());
        let code = code.and_then(|h| u8::from_str_radix(h, 16).ok());
        let (b, next) = match code {
            Some(b) if *c == b'%' => (b, &after[2..]),
            _ => (*c, after),
        };
        out.push(b);
        rest = next;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The rating label a Plex restriction means. A restriction profile (`little_kid`, `older_kid`, `teen`) is what Plex's
/// own settings offer; a content-rating filter (`contentRating=G%2CPG`) lists the allowed ratings, so the oldest one is the limit.
/// With both movie and TV filters the stricter one wins. `None` = no limit.
pub(crate) fn plex_limit(profile: Option<&str>, filters: &[&str]) -> Option<String> {
    let mut best: Option<(u8, String)> = None;
    for f in filters {
        let Some(list) = f.split('&').find_map(|p| p.strip_prefix("contentRating=")) else {
            continue;
        };
        let list = plain(list).replace('|', ",");
        let top = list
            .split(',')
            .filter_map(|l| {
                let l = l.trim();
                engine_domain::rating_age(l).map(|a| (a, l.to_owned()))
            })
            .max_by_key(|(a, _)| *a);
        if let Some(t) = top
            && best.as_ref().is_none_or(|b| t.0 < b.0)
        {
            best = Some(t);
        }
    }
    if let Some((_, l)) = best {
        return Some(l);
    }
    match profile? {
        "little_kid" => Some("TV-Y7".into()),
        "older_kid" => Some("PG".into()),
        "teen" => Some("TV-14".into()),
        _ => None,
    }
}

/// A restriction this import does not understand: labels, ratings that are ruled out one by one or
/// that nobody can read, a profile it does not know.
fn more_filters(profile: Option<&str>, filters: &[&str]) -> bool {
    let clear = |f: &str| {
        let parts = f.split(['&', '|']).filter(|p| p.contains('='));
        parts.into_iter().all(|p| p.starts_with("contentRating="))
            && plex_limit(None, &[f]).is_some()
    };
    let known = ["", "little_kid", "older_kid", "teen", "adult"];
    !filters.iter().all(|f| f.trim().is_empty() || clear(f))
        || profile.is_some_and(|p| !known.contains(&p))
}

/// One token per home user that matches a server account by name. Failures become notes (never with a token in them).
async fn home_tokens(
    owner_token: &str,
    tv: &PlexTv,
    others: &[&(i64, String)],
    notes: &mut Vec<String>,
) -> HashMap<i64, HomeInfo> {
    let mut out = HashMap::new();
    let base = tv.base.as_deref().unwrap_or(PLEX_TV);
    let api = match Api::new(base, owner_token) {
        Ok(a) => a,
        Err(e) => {
            notes.push(format!("plex.tv: {e}"));
            return out;
        }
    };
    let listing = match api.get("api/v2/home/users", &[]).await {
        Ok(v) => v,
        Err(e) => {
            notes.push(format!("plex.tv did not list the home users: {e}"));
            return out;
        }
    };
    let home: Vec<&Value> = listing
        .get("users")
        .and_then(Value::as_array)
        .or_else(|| listing.as_array())
        .map_or_else(Vec::new, |a| a.iter().collect());
    for (id, name) in others {
        let want = name.to_lowercase();
        let found = home.iter().find(|u| {
            [s(u, "title"), s(u, "username"), s(u, "friendlyName")]
                .into_iter()
                .flatten()
                .any(|t| t.to_lowercase() == want)
        });
        let Some(u) = found else {
            notes.push(format!("{name} is not a home user of this Plex account (a friend); their state needs the database file."));
            continue;
        };
        let Some(uuid) = s(u, "uuid")
            .map(str::to_owned)
            .or_else(|| n(u, "id").map(|i| i.to_string()))
        else {
            continue;
        };
        let filters: Vec<&str> = ["filterMovies", "filterTelevision", "filterAll"]
            .iter()
            .filter_map(|k| s(u, k))
            .collect();
        let restricted = u.get("restricted").and_then(Value::as_bool);
        let profile = s(u, "restrictionProfile").filter(|_| restricted.unwrap_or(false));
        let set = |k: &str| s(u, k).is_some_and(|f| !f.trim().is_empty());
        let mut info = HomeInfo {
            token: None,
            thumb: s(u, "thumb")
                .filter(|t| t.starts_with("http"))
                .map(str::to_owned),
            limit: plex_limit(profile, &filters),
            more: more_filters(profile, &filters),
            music: set("filterMusic") || set("filterAll"),
            photos: set("filterPhotos") || set("filterAll"),
        };
        let protected = u.get("protected").and_then(Value::as_bool).unwrap_or(false);
        let mut q: Vec<(&str, String)> = Vec::new();
        if let Some(pin) = tv.pins.get(&want) {
            q.push(("pin", pin.clone()));
        } else if protected {
            notes.push(format!(
                "{name} is protected by a PIN; without it their state and their libraries are not known."
            ));
            out.insert(*id, info);
            continue;
        }
        match api
            .post(&format!("api/v2/home/users/{uuid}/switch"), &q)
            .await
        {
            Ok(v) => match s(&v, "authToken").or_else(|| s(&v, "authenticationToken")) {
                Some(t) if !t.is_empty() => info.token = Some(t.to_owned()),
                _ => notes.push(format!("plex.tv gave no token for {name}.")),
            },
            Err(e) => notes.push(format!("plex.tv refused the switch to {name}: {e}")),
        }
        out.insert(*id, info);
    }
    out
}

/// Asks `/identity` (no token) what this server is.
pub fn probe(url: &str) -> Result<PlexProbe> {
    std::thread::scope(|sc| {
        sc.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| err(format!("cannot start the reader: {e}")))?
                .block_on(async {
                    let v = Api::new(url, "")?.get("identity", &[]).await?;
                    let mc = v.get("MediaContainer").unwrap_or(&Value::Null);
                    if s(mc, "machineIdentifier").is_none() {
                        return Err(err("this is not a Plex Media Server"));
                    }
                    Ok(PlexProbe {
                        version: s(mc, "version").unwrap_or_default().to_owned(),
                        claimed: mc.get("claimed").and_then(Value::as_bool).unwrap_or(false),
                    })
                })
        })
        .join()
        .unwrap_or_else(|_| Err(err("the reader stopped unexpectedly")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn item_and_state_from_a_listing_row() {
        let f = Id::from_bytes([9; 16]);
        let u = Id::from_bytes([1; 16]);
        let v = json!({"ratingKey":"7","type":"movie","title":"Heat","year":1995,"addedAt":1700000000,"guid":"plex://movie/abc",
            "Guid":[{"id":"imdb://tt0113277"},{"id":"tmdb://949"}],"viewCount":2,"viewOffset":90000,"lastViewedAt":1700001000,"userRating":10.0,
            "Media":[{"Part":[{"file":"/m/Heat (1995)/Heat.mkv"}]}]});
        let it = item(&v, f).unwrap();
        assert_eq!(it.path.as_deref(), Some("/m/Heat (1995)/Heat.mkv"));
        assert_eq!(it.created_ms, Some(1_700_000_000_000));
        assert_eq!(it.providers.len(), 2);
        let d = data(u, &v, false).unwrap();
        assert!(d.played && d.play_count == 2 && d.position_ms == 90_000 && !d.favourite);
        assert_eq!(d.rating, Some(10.0));
        assert!(data(u, &v, true).unwrap().favourite);
        assert!(data(u, &json!({"ratingKey":"8","type":"movie"}), true).is_none());
    }

    #[test]
    fn plex_limits_come_from_a_profile_or_the_oldest_allowed_rating() {
        assert_eq!(
            plex_limit(Some("little_kid"), &[]).as_deref(),
            Some("TV-Y7")
        );
        assert_eq!(plex_limit(Some("teen"), &[]).as_deref(), Some("TV-14"));
        assert_eq!(plex_limit(None, &[]), None);
        assert_eq!(plex_limit(Some("adult"), &[]), None);
        assert_eq!(
            plex_limit(Some("teen"), &["contentRating=G%2CPG"]).as_deref(),
            Some("PG"),
            "a filter beats the profile"
        );
        assert_eq!(
            plex_limit(
                None,
                &["contentRating=G%2CPG%2CPG-13", "contentRating=TV-Y%2CTV-PG"]
            )
            .as_deref(),
            Some("TV-PG")
        );
        assert_eq!(plex_limit(None, &["label!=x"]), None);
    }

    #[test]
    fn episode_points_at_season_and_show() {
        let f = Id::from_bytes([9; 16]);
        let v = json!({"ratingKey":"20","type":"episode","title":"E1","index":1,"parentIndex":2,"parentRatingKey":"15","grandparentRatingKey":"10",
            "Guid":[{"id":"tvdb://99"}]});
        let it = item(&v, f).unwrap();
        assert_eq!((it.index, it.parent_index), (Some(1), Some(2)));
        assert_eq!(it.series_id, Some(id_of("item", 10)));
        assert_eq!(it.parent_id, Some(id_of("item", 15)));
        assert!(it.providers.is_empty());
    }
}
