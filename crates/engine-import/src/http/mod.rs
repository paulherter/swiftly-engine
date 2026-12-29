//! Reads a running Emby or Jellyfin (any version, 10.10 and older included) over its HTTP API with an
//! administrator token. Read-only: only `GET`. The token lives in this struct in memory and in one
//! request header; it is never written to a database, file or log, and `Debug` hides it.

mod client;
mod map;

use std::collections::{HashMap, HashSet};

use engine_domain::Result;
use serde_json::Value;
use swiftly_proto::Id;

use crate::source::{SourceReader, SrcCollection, SrcDb, SrcMark, SrcPlaylist, SrcUser};
use client::{Api, err};

/// Rows per request.
const PAGE: usize = 500;
const KINDS: &str = "Movie,Series,Season,Episode";
const FIELDS: &str = "ProviderIds,Path,DateCreated,ProductionYear,ParentId,SeriesId";

/// What a title is rated and tagged with, and the kinds the import does not bring over: only asked
/// for when somebody on the old server may not see everything. Emby leaves out what is not asked for.
const MARKS: &str = ",OfficialRating,CustomRating,Tags,MediaSources";
const OTHER_KINDS: &str = "Video,MusicVideo,Trailer,Audio,AudioBook,Book,Photo";
/// What is no file but may carry a tag that counts for the files in it.
const FOLDER_KINDS: &str = "Folder,MusicAlbum,PhotoAlbum";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Flavor {
    Jellyfin,
    Emby,
}

impl Flavor {
    pub fn label(self) -> &'static str {
        match self {
            Flavor::Jellyfin => "jellyfin",
            Flavor::Emby => "emby",
        }
    }
}

/// Reads a server over HTTP. Build it with [`HttpReader::new`], hand it to `run_source`.
pub struct HttpReader {
    flavor: Flavor,
    url: String,
    token: Token,
}

struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(hidden)")
    }
}

impl std::fmt::Debug for HttpReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpReader")
            .field("flavor", &self.flavor)
            .field("url", &self.url)
            .field("token", &self.token)
            .finish()
    }
}

impl HttpReader {
    /// `url` is the server's address as the admin typed it; checked when reading.
    pub fn new(flavor: Flavor, url: impl Into<String>, token: impl Into<String>) -> HttpReader {
        HttpReader {
            flavor,
            url: url.into(),
            token: Token(token.into()),
        }
    }
}

/// Runs a future on a private runtime in its own thread, so the blocking reader also works when
/// the caller is inside an async runtime.
fn block_on<T: Send>(fut: impl std::future::Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| err(format!("cannot start the reader: {e}")))?
                .block_on(fut)
        })
        .join()
        .unwrap_or_else(|_| Err(err("the reader stopped unexpectedly")))
    })
}

impl SourceReader for HttpReader {
    fn name(&self) -> &'static str {
        match self.flavor {
            Flavor::Jellyfin => "jellyfin-api",
            Flavor::Emby => "emby-api",
        }
    }

    fn read(&self) -> Result<SrcDb> {
        let api = Api::new(&self.url, &self.token.0, self.flavor)?;
        let mut db = block_on(read_all(&api, self.flavor))?;
        db.short_lists = api.short_lists();
        Ok(db)
    }
}

/// What a server says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub flavor: Flavor,
    pub version: String,
    pub server_name: String,
    /// The server's own id (`Id` of the public info), when it names one.
    pub server_id: String,
}

/// Asks `/System/Info/Public` (no token) which server this is. Same address rules as the import.
pub fn probe_server(url: &str) -> Result<Probe> {
    let api = Api::new(url, "", Flavor::Jellyfin)?;
    let v = block_on(async { api.get("System/Info/Public", &[]).await })?;
    let text = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let product = text("ProductName").to_lowercase();
    let flavor = if product.contains("emby") {
        Flavor::Emby
    } else if product.contains("jellyfin") {
        Flavor::Jellyfin
    } else if v.get("ProductName").is_none() {
        // Emby's public info has no product name; Jellyfin always names itself.
        Flavor::Emby
    } else {
        return Err(err("this is not a Jellyfin or Emby server"));
    };
    Ok(Probe {
        flavor,
        version: text("Version"),
        server_name: text("ServerName"),
        server_id: text("Id"),
    })
}

fn q(pairs: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    pairs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
}

async fn read_all(api: &Api, flavor: Flavor) -> Result<SrcDb> {
    let mut db = SrcDb::default();

    // The token is proven by this first call; a refusal here carries the Premiere / admin hint.
    let info = api.get("System/Info", &[]).await?;
    db.unique_ids = true;
    db.server_id = info
        .get("Id")
        .and_then(Value::as_str)
        .map(|t| crate::detect::normalize_id(t).unwrap_or_else(|| t.to_owned()));

    let users = api.get("Users", &[]).await?;
    let list: Vec<&Value> = match &users {
        Value::Array(a) => a.iter().collect(),
        _ => map::items_of(&users).iter().collect(),
    };
    db.users = list
        .into_iter()
        .filter_map(|u| map::user(flavor, u))
        .collect();
    let version = info.get("Version").and_then(Value::as_str);
    if flavor == Flavor::Jellyfin && version.is_some_and(crate::scale::is_old_jellyfin) {
        crate::scale::use_old_scale(&mut db);
    }

    for u in &mut db.users {
        if u.has_avatar && u.avatar_path.is_none() {
            let url = api.user_image_url(&u.id.to_string());
            u.avatar_path = (!url.is_empty()).then_some(url);
        }
    }

    // Video conversion setting: a server that does not answer (or an old Emby) just has none.
    if let Ok(v) = api.get("System/Configuration/encoding", &[]).await {
        db.encoding = crate::encoding::from_json(&v);
    }

    let media = api
        .get("Library/MediaFolders", &q(&[("Fields", "Tags")]))
        .await?;
    let libs = map::folders(flavor, &media);
    db.folders = libs.iter().cloned().collect();
    // Emby names a library in a user's policy by its GUID, which is not always the Id of the media folder.
    for f in map::items_of(&media) {
        if let (Some(g), Some(name)) = (
            f.get("Guid")
                .and_then(Value::as_str)
                .and_then(|t| map::id_of(flavor, t)),
            f.get("Name").and_then(Value::as_str),
        ) {
            db.folders.entry(g).or_insert_with(|| name.to_owned());
        }
    }

    for u in users
        .as_array()
        .map_or_else(|| map::items_of(&users), Vec::as_slice)
    {
        let blocked = map::blocked_by_name(u, &db.folders);
        let id = map::user(flavor, u).map(|u| u.id);
        if let Some(have) = db.users.iter_mut().find(|h| Some(h.id) == id) {
            have.blocked_folders.extend(blocked);
        }
    }
    read_excluded(api, flavor, &users, &mut db).await;
    let limited = db.users.iter().any(SrcUser::is_limited);

    // How the libraries are set up. Rights and titles do not need it, so a server that refuses
    // (an old Emby) only leaves the libraries to be made by hand.
    match api.get("Library/VirtualFolders", &[]).await {
        Ok(v) => db.libraries = map::libraries(flavor, &v),
        Err(e) => {
            db.library_note = Some(format!(
                "The libraries of the old server were not read: {e}"
            ));
        }
    }
    if let Ok(v) = api.get("System/Configuration", &[]).await {
        crate::library_options::server_json(&v, &mut db);
    }

    let rules =
        |u: &SrcUser| !u.rights.blocked_tags.is_empty() || !u.rights.allowed_tags.is_empty();
    let tags_count = db.users.iter().any(rules);
    for f in map::items_of(&media) {
        map::folder(flavor, f, None, &mut db);
    }

    let catalogue = catalogue(api, flavor, &db.users).await?;
    let mut seen: HashSet<Id> = HashSet::new();
    let fields = if limited {
        [FIELDS, MARKS].concat()
    } else {
        FIELDS.to_owned()
    };
    for (lib, _) in &libs {
        let query = |kinds: &str| {
            let mut query = q(&[
                ("Recursive", "true"),
                ("IncludeItemTypes", kinds),
                ("Fields", &fields),
                ("SortBy", "SortName"),
                ("CollapseBoxSetItems", "false"),
            ]);
            query.push(("ParentId", lib_id_text(flavor, &media, *lib)));
            query
        };
        let mut every = true;
        let titles = query(KINDS);
        let all = api.pages(&catalogue, &titles, PAGE, |v| {
            let item = map::item(flavor, v, *lib);
            every &= item.is_some();
            if let Some(item) = item
                && seen.insert(item.id)
            {
                let mark = map::mark(v);
                if limited {
                    db.files
                        .extend(map::versions(flavor, v, &item, map::item_group(v)));
                }
                if limited && !mark.is_empty() {
                    db.marks.insert(item.id, mark);
                }
                db.items.push(item);
            }
        });
        let all = all.await?;
        if !limited {
            continue;
        }
        let mut files = Vec::new();
        let listed = api
            .pages(&catalogue, &query(OTHER_KINDS), PAGE, |v| {
                files.extend(map::file(flavor, v, *lib));
            })
            .await;
        db.files.extend(files);
        let mut folders = Ok(true);
        if tags_count {
            folders = api
                .pages(&catalogue, &query(FOLDER_KINDS), PAGE, |v| {
                    map::folder(flavor, v, Some(*lib), &mut db);
                })
                .await;
        }
        if !(all && every && matches!((listed, folders), (Ok(true), Ok(true)))) {
            db.unlisted.insert(*lib);
        }
    }
    db.complete = limited;
    // A library the media folders do not name was not listed.
    let named = |l: &&crate::source::SrcLibrary| !libs.iter().any(|(id, _)| *id == l.id);
    let missing: Vec<Id> = db.libraries.iter().filter(named).map(|l| l.id).collect();
    db.unlisted.extend(missing);

    read_collections(api, flavor, &catalogue, &mut db).await?;
    read_seen(api, flavor, &mut db).await?;
    read_playlists(api, flavor, &mut db).await?;
    read_user_data(api, flavor, &mut db).await?;
    // Music state is a bonus: a server that cannot answer it (an old Emby) must not stop the move.
    if let Err(e) = read_music_data(api, flavor, &mut db).await {
        db.notes.push(format!(
            "Favourites and play marks of music were not read: {e}"
        ));
    }
    Ok(db)
}

/// Folders Emby hides from single people. Without the answer that says where they are, the whole
/// library counts as hidden.
async fn read_excluded(api: &Api, flavor: Flavor, users: &Value, db: &mut SrcDb) {
    let list = users
        .as_array()
        .map_or_else(|| map::items_of(users), Vec::as_slice);
    if list
        .iter()
        .all(|u| map::excluded(flavor, u, None).is_empty())
    {
        return;
    }
    let folders = api.get("Library/SelectableMediaFolders", &[]).await.ok();
    for u in list {
        let id = map::user(flavor, u).map(|u| u.id);
        if let Some(have) = db.users.iter_mut().find(|h| Some(h.id) == id) {
            have.rights.excluded = map::excluded(flavor, u, folders.as_ref());
        }
    }
}

/// The id exactly as the server wrote it (Emby may use numbers) for use in a later request.
fn lib_id_text(flavor: Flavor, media: &Value, id: Id) -> String {
    map::items_of(media)
        .iter()
        .filter_map(|f| f.get("Id").and_then(Value::as_str))
        .find(|t| map::id_of(flavor, t) == Some(id))
        .unwrap_or_default()
        .to_owned()
}

/// Where every title is listed. Jellyfin 10.7 only answers when a person is named.
async fn catalogue(api: &Api, flavor: Flavor, users: &[SrcUser]) -> Result<String> {
    let one = q(&[
        ("Recursive", "true"),
        ("IncludeItemTypes", "Movie"),
        ("Limit", "1"),
    ]);
    let Err(e) = api.get("Items", &one).await else {
        return Ok("Items".to_owned());
    };
    let mut admins = users.iter();
    let admin = admins.find(|u| u.perms.get(&0) == Some(&true) && !u.is_limited());
    let Some(admin) = admin else { return Err(e) };
    let raw = user_texts(api, flavor, std::slice::from_ref(admin)).await?;
    let path = raw.first().map(|(t, _)| format!("Users/{t}/Items"));
    let path = path.ok_or(e)?;
    api.get(&path, &one).await?;
    Ok(path)
}

/// What each person with a limit is shown. The server answers with its own rules, so nothing has to
/// be guessed from ratings and tags; access hours and a locked account do not change the answer.
async fn read_seen(api: &Api, flavor: Flavor, db: &mut SrcDb) -> Result<()> {
    let of = |u: &&SrcUser| u.is_limited() && !u.rights.unknown;
    let limited: Vec<SrcUser> = db.users.iter().filter(of).cloned().collect();
    let kinds = if db.files.is_empty() {
        [KINDS, ",BoxSet"].concat()
    } else {
        [KINDS, ",BoxSet,", OTHER_KINDS].concat()
    };
    let query = q(&[
        ("Recursive", "true"),
        ("IncludeItemTypes", &kinds),
        ("CollapseBoxSetItems", "false"),
    ]);
    for (raw, uid) in user_texts(api, flavor, &limited).await? {
        let mut mine = HashSet::new();
        let path = format!("Users/{raw}/Items");
        api.pages(&path, &query, PAGE, |v| {
            let id = v.get("Id").and_then(Value::as_str);
            mine.extend(id.and_then(|t| map::id_of(flavor, t)));
        })
        .await?;
        db.seen_by.insert(uid, mine);
    }
    Ok(())
}

async fn read_collections(
    api: &Api,
    flavor: Flavor,
    catalogue: &str,
    db: &mut SrcDb,
) -> Result<()> {
    let mut sets: Vec<(Id, String, String, SrcMark)> = Vec::new();
    api.pages(
        catalogue,
        &q(&[
            ("Recursive", "true"),
            ("IncludeItemTypes", "BoxSet"),
            ("Fields", MARKS.trim_start_matches(',')),
        ]),
        PAGE,
        |v| {
            let raw = v.get("Id").and_then(Value::as_str).unwrap_or_default();
            let name = v.get("Name").and_then(Value::as_str).unwrap_or_default();
            if let Some(id) = map::id_of(flavor, raw)
                && !name.trim().is_empty()
            {
                sets.push((id, name.to_owned(), raw.to_owned(), map::mark(v)));
            }
        },
    )
    .await?;
    for (id, name, raw, mark) in sets {
        let mut members = Vec::new();
        let mut query = q(&[("SortBy", "SortName")]);
        query.push(("ParentId", raw));
        api.pages(catalogue, &query, PAGE, |v| {
            if let Some(m) = v
                .get("Id")
                .and_then(Value::as_str)
                .and_then(|t| map::id_of(flavor, t))
            {
                members.push(m);
            }
        })
        .await?;
        db.collections.push(SrcCollection {
            id,
            name,
            members,
            mark,
        });
    }
    Ok(())
}

async fn read_playlists(api: &Api, flavor: Flavor, db: &mut SrcDb) -> Result<()> {
    /// A list and who sees it (places in `users`).
    struct Found {
        id: Id,
        name: String,
        raw: String,
        viewers: Vec<usize>,
    }
    let mut found: Vec<Found> = Vec::new();
    // Playlists belong to a user; ask as each user so private ones show up too.
    let users: Vec<(String, Id)> = user_texts(api, flavor, &db.users).await?;
    for (at, (raw_user, _)) in users.iter().enumerate() {
        api.pages(
            &format!("Users/{raw_user}/Items"),
            &q(&[("Recursive", "true"), ("IncludeItemTypes", "Playlist")]),
            PAGE,
            |v| {
                let raw = v.get("Id").and_then(Value::as_str).unwrap_or_default();
                let name = v.get("Name").and_then(Value::as_str).unwrap_or_default();
                let Some(id) = map::id_of(flavor, raw) else {
                    return;
                };
                match found.iter_mut().find(|f| f.id == id) {
                    Some(f) if f.viewers.last() == Some(&at) => {}
                    Some(f) => f.viewers.push(at),
                    None => found.push(Found {
                        id,
                        name: name.to_owned(),
                        raw: raw.to_owned(),
                        viewers: vec![at],
                    }),
                }
            },
        )
        .await?;
    }
    for Found {
        id,
        name,
        raw,
        viewers,
    } in found
    {
        let (at, sure) = playlist_owner(api, flavor, &db.users, &users, &raw, &viewers).await;
        let (raw_user, owner) = &users[at];
        if !sure {
            db.notes.push(format!(
                "The public playlist \"{name}\" went to an administrator: the old server does not say whether it is theirs or belongs to somebody who may delete everything."
            ));
        }
        // Members are read as the owner.
        let mut members = Vec::new();
        let mut query = q(&[("Fields", "Path")]);
        query.push(("UserId", raw_user.clone()));
        let mut tracks = Vec::new();
        api.pages(&format!("Playlists/{raw}/Items"), &query, PAGE, |v| {
            if let Some(m) = v
                .get("Id")
                .and_then(Value::as_str)
                .and_then(|t| map::id_of(flavor, t))
            {
                members.push(m);
                if let Some(t) = map::track(m, v) {
                    tracks.push(t);
                }
            }
        })
        .await?;
        // A list of music is an audio playlist: its members are tracks, not titles.
        let audio = !tracks.is_empty();
        if audio {
            members.retain(|m| tracks.iter().any(|t| t.id == *m));
            db.tracks.extend(tracks);
        }
        db.playlists.push(SrcPlaylist {
            id,
            name,
            owner: Some(*owner),
            members,
            audio,
        });
    }
    Ok(())
}

/// Whose list it is (a place in `users`). Jellyfin shows a public list to everybody and names no
/// owner, but the page of the list says who may delete it: the owner, administrators and people with
/// the general right to delete. `viewers` is never empty; without an answer the first one counts.
/// `false`: it could also belong to somebody who may delete everything.
async fn playlist_owner(
    api: &Api,
    flavor: Flavor,
    people: &[SrcUser],
    users: &[(String, Id)],
    raw: &str,
    viewers: &[usize],
) -> (usize, bool) {
    if flavor != Flavor::Jellyfin || viewers.len() == 1 {
        return (viewers[0], true);
    }
    let person = |at: usize| people.iter().find(|u| u.id == users[at].1);
    let admin = |at: usize| person(at).is_some_and(|u| u.perms.get(&0) == Some(&true));
    let mut may = Vec::new();
    for &at in viewers.iter().filter(|at| !admin(**at)) {
        match api
            .get(&format!("Users/{}/Items/{raw}", users[at].0), &[])
            .await
        {
            Ok(v) => match v.get("CanDelete").and_then(Value::as_bool) {
                Some(true) => may.push(at),
                Some(false) => {}
                None => return (viewers[0], true),
            },
            Err(_) => return (viewers[0], true),
        }
    }
    // Nobody else may: it belongs to an administrator.
    let of_admin = || viewers.iter().copied().find(|at| admin(*at));
    let deletes_all =
        |at: usize| person(at).is_some_and(|u| u.rights.enable_content_deletion == Some(true));
    if let Some(at) = may.iter().copied().find(|at| !deletes_all(*at)) {
        return (at, true);
    }
    match of_admin() {
        Some(at) => (at, may.is_empty()),
        None => (may.first().copied().unwrap_or(viewers[0]), true),
    }
}

/// Each user's id as the server wrote it, with the engine id.
async fn user_texts(api: &Api, flavor: Flavor, users: &[SrcUser]) -> Result<Vec<(String, Id)>> {
    let raw = api.get("Users", &[]).await?;
    let list: Vec<&Value> = match &raw {
        Value::Array(a) => a.iter().collect(),
        _ => Vec::new(),
    };
    Ok(list
        .into_iter()
        .filter_map(|u| {
            let t = u.get("Id").and_then(Value::as_str)?;
            let id = map::id_of(flavor, t)?;
            users.iter().any(|x| x.id == id).then(|| (t.to_owned(), id))
        })
        .collect())
}

async fn read_user_data(api: &Api, flavor: Flavor, db: &mut SrcDb) -> Result<()> {
    let known: HashSet<Id> = db.items.iter().map(|i| i.id).collect();
    let users = user_texts(api, flavor, &db.users).await?;
    let mut rows = Vec::new();
    let mut skipped = 0u64;
    for (raw, uid) in users {
        let path = format!("Users/{raw}/Items");
        let mut query = q(&[
            ("Recursive", "true"),
            ("IncludeItemTypes", KINDS),
            ("CollapseBoxSetItems", "false"),
        ]);
        query.push(("EnableUserData", "true".to_owned()));
        let mut mine: HashMap<Id, crate::source::SrcData> = HashMap::new();
        api.pages(&path, &query, PAGE, |v| {
            if let Some(d) = map::data(flavor, uid, v) {
                if known.contains(&d.item) {
                    mine.insert(d.item, d);
                } else {
                    skipped += 1;
                }
            }
        })
        .await?;
        rows.extend(mine.into_values());
    }
    rows.sort_by_key(|d| (d.item, d.user));
    db.data = rows;
    db.skipped_data_rows = skipped;
    Ok(())
}

/// Favourite, played and half-played artists, albums and tracks of each person. Only rows with state are asked for
/// (a music library can hold hundreds of thousands of tracks).
async fn read_music_data(api: &Api, flavor: Flavor, db: &mut SrcDb) -> Result<()> {
    let users = user_texts(api, flavor, &db.users).await?;
    let mut found: Vec<crate::source::SrcMusic> = Vec::new();
    let mut rows: std::collections::BTreeMap<(Id, Id), crate::source::SrcData> = Default::default();
    for (raw, uid) in users {
        let mut take = |v: &Value| {
            if let Some(m) = map::music(flavor, v)
                && let Some(d) = map::data(flavor, uid, v)
            {
                found.push(m);
                rows.insert((d.item, uid), d);
            }
        };
        let path = format!("Users/{raw}/Items");
        for kind in ["Audio", "MusicAlbum"] {
            for filter in ["IsFavorite", "IsPlayed", "IsResumable"] {
                let query = q(&[
                    ("Recursive", "true"),
                    ("IncludeItemTypes", kind),
                    ("Filters", filter),
                    ("Fields", "Path,Album,AlbumArtist"),
                    ("EnableUserData", "true"),
                ]);
                api.pages(&path, &query, PAGE, &mut take).await?;
            }
        }
        // Artists are a list of their own on both servers.
        let mut query = q(&[("Filters", "IsFavorite"), ("EnableUserData", "true")]);
        query.push(("UserId", raw.clone()));
        // The list is already filtered to favourites, but Jellyfin 10.11 leaves `IsFavorite` false in the artists' own
        // user data, so every row here counts as a favourite.
        let mut artist = |v: &Value| {
            if let Some(m) = map::music(flavor, v) {
                let d = crate::source::SrcData {
                    user: uid,
                    item: m.id,
                    played: false,
                    play_count: 0,
                    position_ms: 0,
                    favourite: true,
                    last_played_ms: None,
                    rating: None,
                };
                found.push(m);
                rows.insert((d.item, uid), d);
            }
        };
        api.pages("Artists", &query, PAGE, &mut artist).await?;
    }
    crate::music::attach(db, found, rows.into_values().collect());
    Ok(())
}
