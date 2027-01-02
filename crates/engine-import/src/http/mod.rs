//! Reads a running Emby or Jellyfin (any version, 10.10 and older included) over its HTTP API with an
//! administrator token. Read-only: only `GET`. The token lives in this struct in memory and in one
//! request header; it is never written to a database, file or log, and `Debug` hides it.

mod ahead;
mod client;
mod map;
mod rows;

use std::collections::{HashMap, HashSet};

use engine_domain::Result;
use serde_json::Value;
use swiftly_proto::Id;

use crate::progress::{Progress, Step};
use crate::source::{
    SourceReader, SrcCollection, SrcDb, SrcItem, SrcKind, SrcMark, SrcPlaylist, SrcUser,
};
use client::{Api, List, err};

/// Rows per request.
const PAGE: usize = 500;
/// How often somebody waiting for a slow answer looks whether the move was cancelled.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(250);
/// Rows per request where a row is little more than an id and a person's state.
const LIGHT: usize = 2000;
const KINDS: &str = "Movie,Series,Season,Episode";
/// Those that are played themselves.
const TITLES: &str = "Movie,Episode";
const FIELDS: &str = "ProviderIds,Path,DateCreated,ProductionYear,ParentId,SeriesId";

/// What a title is rated and tagged with, and the kinds the import does not bring over: only asked
/// for when somebody on the old server may not see everything. Emby leaves out what is not asked for.
const MARKS: &str = ",OfficialRating,CustomRating,Tags";
/// The files of a title. Dear for the server, but it can not be left out for titles that say they have
/// one: Jellyfin follows links here and nowhere else, and rights are decided by where a file really is.
const FILES: &str = ",MediaSources";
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
    progress: Progress,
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
            progress: Progress::default(),
        }
    }

    /// Says there how far it is, stops when it is cancelled there, and takes titles kept there.
    pub fn with_progress(mut self, progress: Progress) -> HttpReader {
        self.progress = progress;
        self
    }
}

/// `work`, dropped with everything it waits for soon after it was cancelled.
async fn until_cancelled<T>(
    progress: &Progress,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let mut work = std::pin::pin!(work);
    loop {
        match tokio::time::timeout(LOOK_AGAIN, &mut work).await {
            Ok(done) => return done,
            Err(_) => progress.go_on()?,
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
        self.read_part(false)
    }

    fn read_places(&self) -> Result<SrcDb> {
        self.read_part(true)
    }
}

impl HttpReader {
    fn read_part(&self, places: bool) -> Result<SrcDb> {
        let progress = &self.progress;
        let mut strange = None;
        let (api, mut db) = loop {
            let api = Api::new(&self.url, &self.token.0, self.flavor, progress.clone())?;
            let all = read_all(&api, self.flavor, places, strange.as_ref());
            match block_on(until_cancelled(progress, all))? {
                Ok(db) => break (api, db),
                // Never twice: the next reading takes no titles from before.
                Err(ids) => strange = Some(ids),
            }
        };
        progress.set(Step::Compare, 0, 0);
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
    let api = Api::new(url, "", Flavor::Jellyfin, Progress::default())?;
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

/// Whose name and password these are on a running Jellyfin; `None` when it says no. Same address rules as the import.
pub fn who_signs_in(url: &str, name: &str, password: &str) -> Result<Option<Id>> {
    let api = Api::new(url, "", Flavor::Jellyfin, Progress::default())?;
    let id = block_on(async { api.who(name, password).await })?;
    Ok(id
        .and_then(|t| crate::detect::normalize_id(&t))
        .and_then(|t| Id::from_hex(&t).ok()))
}

fn count_of(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn q(pairs: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    pairs.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
}

/// `places`: only the libraries, the people and where the titles lie.
/// `Err` inside: the titles were from an earlier step and something names titles they do not have,
/// these. Then everything has to be read again with them as `strange`, and no titles are taken from before.
async fn read_all(
    api: &Api,
    flavor: Flavor,
    places: bool,
    strange: Option<&HashSet<Id>>,
) -> Result<std::result::Result<SrcDb, HashSet<Id>>> {
    let mut db = SrcDb::default();
    api.progress.set(Step::Server, 0, 0);

    // The token is proven by this first call; a refusal here carries the Premiere / admin hint.
    let info = api.get("System/Info", &[]).await?;
    db.unique_ids = true;
    db.answers_sign_in = flavor == Flavor::Jellyfin;
    db.server_id = info
        .get("Id")
        .and_then(Value::as_str)
        .map(|t| crate::detect::normalize_id(t).unwrap_or_else(|| t.to_owned()));

    let users = api.get("Users", &[]).await?;
    let list: Vec<&Value> = match &users {
        Value::Array(a) => a.iter().collect(),
        _ => map::items_of(&users).iter().collect(),
    };
    for u in &list {
        if let (Some(p), Some(c)) = (map::user(flavor, u), u.get("Configuration")) {
            db.habits.insert(p.id, crate::habits::of_config(c));
        }
    }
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

    // The keys of other programs. Sign-ins are not given out over the address, only in the data folder.
    if flavor == Flavor::Jellyfin
        && !places
        && let Ok(v) = api.get("Auth/Keys", &[]).await
    {
        db.keys = map::items_of(&v)
            .iter()
            .filter_map(|k| {
                let text = |f: &str| k.get(f).and_then(Value::as_str);
                crate::signins::key(text("AppName").unwrap_or_default(), text("AccessToken")?)
            })
            .collect();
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
    // What only decides about rights stays there when nobody asks for it.
    let limited = !places && db.users.iter().any(SrcUser::is_limited);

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

    let people = user_texts(flavor, &users, &db.users);
    let catalogue = catalogue(api, &people, &db.users).await?;
    let mut seen: HashSet<Id> = HashSet::new();
    let marked = [FIELDS, MARKS].concat();
    // With the files of every title a page is large.
    let (fields, rows) = if limited {
        ([&marked, FILES].concat(), PAGE)
    } else {
        (FIELDS.to_owned(), LIGHT)
    };
    let source = format!("{} {:?} {libs:?}", api.server(), db.server_id);
    // Whoever has a limit is judged by ratings, tags and files: those are never taken from before.
    let kept = api.progress.titles().filter(|_| !limited);
    let mut unread = libs.as_slice();
    let before = kept.filter(|_| strange.is_none());
    let before = before.and_then(|k| k.titles(&source));
    let old = before.is_some();
    if let Some(items) = before {
        db.items = items;
        unread = &[];
    }
    let mut totals = Vec::new();
    for (lib, _) in unread {
        totals.push(count(api, &catalogue, lib_id_text(flavor, &media, *lib)).await);
    }
    let total: u64 = totals.iter().sum();
    let mut done = 0;
    for (lib, _) in unread {
        let query = |kinds: &str, fields: &str| {
            let mut query = q(&[
                ("Recursive", "true"),
                ("IncludeItemTypes", kinds),
                ("Fields", fields),
                ("SortBy", "SortName"),
                ("CollapseBoxSetItems", "false"),
            ]);
            query.push(("ParentId", lib_id_text(flavor, &media, *lib)));
            query
        };
        let mut every = true;
        let titles = query(KINDS, &fields);
        let all = api.pages(&catalogue, &titles, rows, |v| {
            done += 1;
            api.progress.set(Step::Titles, done, total.max(done));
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
            .pages(&catalogue, &query(OTHER_KINDS, &marked), LIGHT, |v| {
                files.extend(map::file(flavor, v, *lib));
            })
            .await;
        db.files.extend(files);
        let mut folders = Ok(true);
        if tags_count {
            folders = api
                .pages(&catalogue, &query(FOLDER_KINDS, &marked), PAGE, |v| {
                    map::folder(flavor, v, Some(*lib), &mut db);
                })
                .await;
        }
        if !(all && every && matches!((listed, folders), (Ok(true), Ok(true)))) {
            db.unlisted.insert(*lib);
        }
    }
    if let Some(kept) = kept.filter(|_| !unread.is_empty() && api.short_lists() == 0) {
        kept.keep_titles(&source, &db.items);
    }
    db.complete = limited;
    // A library the media folders do not name was not listed.
    let named = |l: &&crate::source::SrcLibrary| !libs.iter().any(|(id, _)| *id == l.id);
    let missing: Vec<Id> = db.libraries.iter().filter(named).map(|l| l.id).collect();
    db.unlisted.extend(missing);
    if places {
        return Ok(Ok(db));
    }

    let mut known = Known {
        titles: db.items.iter().map(|i| i.id).collect(),
        strange: HashSet::new(),
    };
    read_seen(api, flavor, &people, &mut db).await?;
    let lookers = lookers(flavor, &catalogue, &people, &db);
    if flavor == Flavor::Jellyfin {
        read_own(api, &catalogue, &mut db).await;
    }
    read_collections(
        api, flavor, &catalogue, &source, &lookers, &mut known, &mut db,
    )
    .await?;
    read_playlists(api, flavor, &people, &mut known, &mut db).await?;
    read_user_data(api, flavor, version, &people, &mut known, &mut db).await?;
    if let Some(kept) = kept {
        if old && !known.strange.is_subset(&kept.strangers(&source)) {
            tracing::info!("import: the old server has new titles, everything is read again");
            kept.forget();
            return Ok(Err(known.strange));
        }
        // Named before the libraries were read and still not in them. One that came later is no stranger.
        if let Some(strange) = strange {
            known.strange.retain(|id| strange.contains(id));
            kept.keep_strangers(&source, known.strange);
        }
    }
    // Music state is a bonus: a server that cannot answer it (an old Emby) must not stop the move.
    if let Err(e) = read_music_data(api, flavor, &people, &mut db).await {
        db.notes.push(format!(
            "Favourites and play marks of music were not read: {e}"
        ));
    }
    Ok(Ok(db))
}

/// The titles of the libraries, and those that states, collections and playlists name beside them.
struct Known {
    titles: HashSet<Id>,
    strange: HashSet<Id>,
}

impl Known {
    fn has(&mut self, id: Id) -> bool {
        self.titles.contains(&id) || {
            self.strange.insert(id);
            false
        }
    }
}

/// Whether a row is a film, series, season or episode; a list may hold music and other things as well.
fn is_title(v: &Value) -> bool {
    let kind = v.get("Type").and_then(Value::as_str);
    kind.and_then(map::kind_of).is_some()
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
async fn catalogue(api: &Api, people: &[(String, Id)], users: &[SrcUser]) -> Result<String> {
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
    let raw = people.iter().find(|(_, id)| *id == admin.id);
    let path = raw.map(|(t, _)| format!("Users/{t}/Items"));
    let path = path.ok_or(e)?;
    api.get(&path, &one).await?;
    Ok(path)
}

/// How many titles a library has; only for the screen.
async fn count(api: &Api, catalogue: &str, library: String) -> u64 {
    let mut query = q(&[
        ("Recursive", "true"),
        ("IncludeItemTypes", KINDS),
        ("CollapseBoxSetItems", "false"),
        ("Limit", "1"),
    ]);
    query.push(("ParentId", library));
    let page = api.get(catalogue, &query).await.ok();
    page.and_then(|p| p.get("TotalRecordCount")?.as_u64())
        .unwrap_or(0)
}

/// What each person with a limit is shown. The server answers with its own rules, so nothing has to
/// be guessed from ratings and tags; access hours and a locked account do not change the answer.
async fn read_seen(
    api: &Api,
    flavor: Flavor,
    people: &[(String, Id)],
    db: &mut SrcDb,
) -> Result<()> {
    let of = |u: &&SrcUser| u.is_limited() && !u.rights.unknown;
    let limited: HashSet<Id> = db.users.iter().filter(of).map(|u| u.id).collect();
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
    let asked = people.iter().filter(|(_, id)| limited.contains(id));
    for (at, (raw, uid)) in asked.enumerate() {
        api.progress
            .set(Step::Rights, count_of(at), count_of(limited.len()));
        let mut mine = HashSet::new();
        let path = format!("Users/{raw}/Items");
        api.pages(&path, &query, LIGHT, |v| {
            let id = v.get("Id").and_then(Value::as_str);
            mine.extend(id.and_then(|t| map::id_of(flavor, t)));
        })
        .await?;
        db.seen_by.insert(*uid, mine);
    }
    Ok(())
}

/// In whose name Jellyfin is asked what is in a collection; without a person it only names the files in
/// the collection's own folder, and there are none. One who may see everything, else everybody who has
/// a limit. None: nobody can be named, or need not be.
fn lookers<'a>(
    flavor: Flavor,
    catalogue: &str,
    people: &'a [(String, Id)],
    db: &SrcDb,
) -> Vec<&'a (String, Id)> {
    // Otherwise the list is asked for as a person already.
    if flavor != Flavor::Jellyfin || catalogue != "Items" {
        return Vec::new();
    }
    let has = |u: &SrcUser, n: i64| u.perms.get(&n) == Some(&true);
    let free = db.users.iter().filter(|u| !u.is_limited());
    // Nobody switched off, and an administrator, if there is one.
    match free.min_by_key(|u| (has(u, 2), !has(u, 0))) {
        Some(u) => people.iter().filter(|(_, id)| *id == u.id).collect(),
        None => {
            let known = |(_, id): &&(String, Id)| db.seen_by.contains_key(id);
            people.iter().filter(known).collect()
        }
    }
}

/// The films and series somebody locked as a whole: what they wrote on them stays. Nobody waits for it
/// and nothing fails for it; a server that does not know the question names no locked title.
async fn read_own(api: &Api, catalogue: &str, db: &mut SrcDb) {
    let query = q(&[
        ("Recursive", "true"),
        ("IncludeItemTypes", "Movie,Series"),
        ("IsLocked", "true"),
        ("Fields", "Settings,Overview,Genres,Studios,Tags"),
        ("CollapseBoxSetItems", "false"),
    ]);
    let mut own = Vec::new();
    let read = api.pages(catalogue, &query, PAGE, |v| {
        if v.get("LockData").and_then(Value::as_bool) == Some(true) {
            own.extend(map::own(v));
        }
    });
    match read.await {
        Ok(_) => db.own = own,
        Err(e) => tracing::info!("import: what was written by hand was not read: {e}"),
    }
}

async fn read_collections(
    api: &Api,
    flavor: Flavor,
    catalogue: &str,
    source: &str,
    lookers: &[&(String, Id)],
    known: &mut Known,
    db: &mut SrcDb,
) -> Result<()> {
    struct Set {
        id: Id,
        name: String,
        raw: String,
        /// Another one after every change of the collection; empty: the server does not say.
        etag: String,
        mark: SrcMark,
    }
    // Jellyfin makes it from the time the collection was saved. What Emby makes it from is not known.
    let fields = match flavor {
        Flavor::Jellyfin => [&MARKS[1..], ",Etag"].concat(),
        Flavor::Emby => MARKS[1..].to_owned(),
    };
    let mut sets: Vec<Set> = Vec::new();
    api.pages(
        catalogue,
        &q(&[
            ("Recursive", "true"),
            ("IncludeItemTypes", "BoxSet"),
            ("Fields", &fields),
        ]),
        PAGE,
        |v| {
            let raw = v.get("Id").and_then(Value::as_str).unwrap_or_default();
            let name = v.get("Name").and_then(Value::as_str).unwrap_or_default();
            if let Some(id) = map::id_of(flavor, raw)
                && !name.trim().is_empty()
            {
                let etag = v.get("Etag").filter(|_| flavor == Flavor::Jellyfin);
                sets.push(Set {
                    id,
                    name: name.to_owned(),
                    raw: raw.to_owned(),
                    etag: etag.and_then(Value::as_str).unwrap_or_default().to_owned(),
                    mark: map::mark(v),
                });
            }
        },
    )
    .await?;
    let list = |set: &Set, looker: Option<&str>| -> List {
        let mut query = vec![("ParentId", set.raw.clone())];
        // Without it Jellyfin gives the order the collection is set to. It sorts before it makes pages.
        if flavor == Flavor::Emby {
            query.extend(q(&[("SortBy", "SortName")]));
        }
        if let Some(looker) = looker {
            query.push(("UserId", looker.to_owned()));
            query.extend(q(&[("EnableUserData", "false")]));
        }
        (catalogue.to_owned(), query)
    };
    // What is in them may be from the step before if they did not change; the rest is new every time.
    let limited = |l: &&(String, Id)| db.seen_by.contains_key(&l.1);
    let limited = lookers.iter().any(limited);
    db.unsure_collections = limited || lookers.is_empty() && catalogue == "Items";
    // What limited people see changes with their limits, and no mark says so. Where nobody was asked it
    // may be empty for that reason alone.
    let sure = !db.unsure_collections;
    let kept = api.progress.titles().filter(|_| sure);
    let mut members = kept.map(|k| k.members(source)).unwrap_or_default();
    let unread =
        |s: &&Set| s.etag.is_empty() || members.get(&s.id).is_none_or(|(etag, _)| *etag != s.etag);
    let unread: Vec<_> = sets.iter().filter(unread).collect();
    // Each list, and the place of its collection in `unread`. Nobody is asked for one they do not see:
    // the server refuses that.
    let mut lists: Vec<List> = Vec::new();
    let mut of: Vec<usize> = Vec::new();
    for (at, set) in unread.iter().enumerate() {
        let sees = |l: &&&(String, Id)| db.seen_by.get(&l.1).is_none_or(|s| s.contains(&set.id));
        let mut asked: Vec<_> = lookers
            .iter()
            .filter(sees)
            .map(|l| Some(l.0.as_str()))
            .collect();
        if lookers.is_empty() {
            asked.push(None);
        }
        for looker in asked {
            lists.push(list(set, looker));
            of.push(at);
        }
    }
    let id_in =
        |_: usize, v: &Value| Some((map::id_of(flavor, v.get("Id")?.as_str()?)?, is_title(v)));
    let read = api
        .lists(&lists, id_in, |n| {
            let total = count_of(lists.len());
            api.progress.set(Step::Collections, count_of(n), total);
        })
        .await?;
    if !unread.is_empty() {
        let mut found: Vec<Vec<Id>> = vec![Vec::new(); unread.len()];
        for (at, rows) in of.into_iter().zip(read) {
            let mut there: HashSet<Id> = found[at].iter().copied().collect();
            for (id, title) in rows {
                if title {
                    known.has(id);
                }
                if there.insert(id) {
                    found[at].push(id);
                }
            }
        }
        let empty = found.iter().filter(|ids| ids.is_empty()).count();
        if empty > 0 {
            tracing::info!(
                empty,
                "import: collections the old server shows without titles"
            );
        }
        for (set, ids) in unread.iter().zip(found) {
            members.insert(set.id, (set.etag.clone(), ids));
        }
        if let Some(kept) = kept.filter(|_| api.short_lists() == 0) {
            kept.keep_members(source, members.clone());
        }
    }
    for set in sets {
        db.collections.push(SrcCollection {
            id: set.id,
            name: set.name,
            members: members.remove(&set.id).unwrap_or_default().1,
            mark: set.mark,
        });
    }
    Ok(())
}

async fn read_playlists(
    api: &Api,
    flavor: Flavor,
    users: &[(String, Id)],
    known: &mut Known,
    db: &mut SrcDb,
) -> Result<()> {
    /// A list and who sees it (places in `users`).
    struct Found {
        id: Id,
        name: String,
        raw: String,
        viewers: Vec<usize>,
    }
    let mut found: Vec<Found> = Vec::new();
    // Playlists belong to a user; ask as each user so private ones show up too.
    let list = |(raw_user, _): &(String, Id)| -> List {
        let query = q(&[("Recursive", "true"), ("IncludeItemTypes", "Playlist")]);
        (format!("Users/{raw_user}/Items"), query)
    };
    let lists: Vec<List> = users.iter().map(list).collect();
    let row = |_: usize, v: &Value| {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default();
        let id = map::id_of(flavor, text("Id"))?;
        Some((id, text("Id").to_owned(), text("Name").to_owned()))
    };
    for (at, rows) in api
        .lists(&lists, row, |_| {})
        .await?
        .into_iter()
        .enumerate()
    {
        for (id, raw, name) in rows {
            match found.iter_mut().find(|f| f.id == id) {
                Some(f) if f.viewers.last() == Some(&at) => {}
                Some(f) => f.viewers.push(at),
                None => found.push(Found {
                    id,
                    name,
                    raw,
                    viewers: vec![at],
                }),
            }
        }
    }
    let people = &db.users;
    let owner_of = |n: usize| {
        let Found { raw, viewers, .. } = &found[n];
        async move { Ok(playlist_owner(api, flavor, people, users, raw, viewers).await) }
    };
    let owners = api.side_by_side(found.len(), owner_of, |_| {}).await?;
    // Members are read as the owner.
    let list = |(f, (at, _)): (&Found, &(usize, bool))| -> List {
        let mut query = q(&[("Fields", "Path")]);
        query.push(("UserId", users[*at].0.clone()));
        (format!("Playlists/{}/Items", f.raw), query)
    };
    let lists: Vec<List> = found.iter().zip(&owners).map(list).collect();
    let row = |_: usize, v: &Value| {
        let id = map::id_of(flavor, v.get("Id")?.as_str()?)?;
        Some((id, is_title(v), map::track(id, v)))
    };
    let all = api
        .lists(&lists, row, |n| {
            let total = count_of(lists.len());
            api.progress.set(Step::Playlists, count_of(n), total);
        })
        .await?;
    let shared = found.iter().filter(|f| f.viewers.len() > 1).map(|f| f.id);
    db.shared_playlists = shared.collect();
    // No list says that it is public. One that everybody is shown is no secret; with one person nobody knows.
    let everybody = |f: &&Found| users.len() > 1 && f.viewers.len() == users.len();
    db.public_playlists = found.iter().filter(everybody).map(|f| f.id).collect();
    for ((Found { id, name, .. }, (at, sure)), rows) in found.into_iter().zip(owners).zip(all) {
        if !sure {
            db.notes.push(format!(
                "The public playlist \"{name}\" went to an administrator: the old server does not say whether it is theirs or belongs to somebody who may delete everything."
            ));
        }
        for (id, ..) in rows.iter().filter(|(_, title, _)| *title) {
            known.has(*id);
        }
        let mut members: Vec<Id> = rows.iter().map(|(id, ..)| *id).collect();
        let tracks: Vec<_> = rows.into_iter().filter_map(|(.., t)| t).collect();
        // A list of music is an audio playlist: its members are tracks, not titles.
        let audio = !tracks.is_empty();
        if audio {
            members.retain(|m| tracks.iter().any(|t| t.id == *m));
            db.tracks.extend(tracks);
        }
        db.playlists.push(SrcPlaylist {
            id,
            name,
            owner: Some(users[at].1),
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
fn user_texts(flavor: Flavor, raw: &Value, users: &[SrcUser]) -> Vec<(String, Id)> {
    let list = raw.as_array().map_or(&[][..], Vec::as_slice);
    list.iter()
        .filter_map(|u| {
            let t = u.get("Id").and_then(Value::as_str)?;
            let id = map::id_of(flavor, t)?;
            users.iter().any(|x| x.id == id).then(|| (t.to_owned(), id))
        })
        .collect()
}

/// Everybody's state of films and episodes, and what they marked of series and seasons.
async fn read_user_data(
    api: &Api,
    flavor: Flavor,
    version: Option<&str>,
    users: &[(String, Id)],
    all_known: &mut Known,
    db: &mut SrcDb,
) -> Result<()> {
    let known = &all_known.titles;
    let by_rows = flavor == Flavor::Jellyfin && version.is_some_and(|v| v.starts_with("10.11."));
    // Everybody's rows, and whether they were read in full.
    let person = |at: usize| async move {
        let (raw, uid) = &users[at];
        if by_rows && let Ok(Some(rows)) = touched_rows(api, flavor, raw, *uid, known.len()).await {
            return Ok((rows, false));
        }
        let why = match marked_rows(api, flavor, raw, *uid, known).await {
            Ok(Ok(rows)) => return Ok((rows, false)),
            Ok(Err(why)) => why,
            Err(_) => "the server did not answer the short lists",
        };
        api.progress.go_on()?;
        api.progress.one_in_full();
        tracing::info!(person = at + 1, why, "import: a person is read in full");
        Ok((every_row(api, flavor, raw, *uid).await?, true))
    };
    let done = |n: usize| {
        let total = count_of(users.len());
        api.progress.set(Step::States, count_of(n), total);
    };
    done(0);
    let mut rows = Vec::new();
    let all = api.side_by_side(users.len(), person, done).await?;
    for ((mine, in_full), (_, uid)) in all.into_iter().zip(users) {
        if !in_full {
            rows.extend(watched_whole(db, *uid, &mine));
        }
        for (id, d) in mine {
            if all_known.has(id) {
                rows.push(d);
            } else {
                db.skipped_data_rows += 1;
            }
        }
    }
    rows.sort_by_key(|d| (d.item, d.user));
    db.data = rows;
    Ok(())
}

/// The series and seasons a person has seen every episode of. A server works that out for each of them;
/// here it follows from the episodes. It only says in the report that there is a history.
fn watched_whole(db: &SrcDb, user: Id, mine: &Rows) -> Vec<crate::source::SrcData> {
    let shown = db.seen_by.get(&user);
    // For each series and season: whether an episode is left.
    let mut left: HashMap<Id, bool> = HashMap::new();
    for i in &db.items {
        // An episode without a file is only announced.
        let there = i.path.is_some() && shown.is_none_or(|s| s.contains(&i.id));
        if i.kind != SrcKind::Episode || !there {
            continue;
        }
        let unseen = !mine.get(&i.id).is_some_and(|d| d.played);
        for above in [i.series_id, i.parent_id].into_iter().flatten() {
            *left.entry(above).or_default() |= unseen;
        }
    }
    let sums = |i: &&SrcItem| matches!(i.kind, SrcKind::Series | SrcKind::Season);
    let whole = |i: &&SrcItem| left.get(&i.id) == Some(&false) && !mine.contains_key(&i.id);
    let row = |i: &SrcItem| crate::source::SrcData {
        user,
        item: i.id,
        played: true,
        play_count: 0,
        position_ms: 0,
        favourite: false,
        last_played_ms: None,
        rating: None,
    };
    let titles = db.items.iter().filter(sums).filter(whole);
    titles.map(row).collect()
}

type Rows = HashMap<Id, crate::source::SrcData>;

/// A person's whole list. Series and seasons are dear in it: Jellyfin before 12 counts the episodes of
/// each of them again.
async fn every_row(api: &Api, flavor: Flavor, raw: &str, uid: Id) -> Result<Rows> {
    let mut mine = Rows::new();
    for (kinds, rows) in [(TITLES, LIGHT), ("Series,Season", PAGE)] {
        let (path, query) = states_list(raw, kinds, &[]);
        api.pages(&path, &query, rows, |v| {
            mine.extend(map::data(flavor, uid, v).map(|d| (d.item, d)));
        })
        .await?;
    }
    Ok(mine)
}

/// A list of a person's titles with their state, `more` narrows it down.
fn states_list(raw: &str, kinds: &str, more: &[(&'static str, &str)]) -> List {
    let mut query = q(&[
        ("Recursive", "true"),
        ("IncludeItemTypes", kinds),
        ("CollapseBoxSetItems", "false"),
        ("EnableUserData", "true"),
    ]);
    query.extend(q(more));
    (format!("Users/{raw}/Items"), query)
}

/// Every title the person ever did something with, from Jellyfin 10.11: "no favourite" there only finds
/// titles with a row of the person, so that and the favourites are all rows, whatever is in them.
/// `None`: this server counts every other title as no favourite.
async fn touched_rows(
    api: &Api,
    flavor: Flavor,
    raw: &str,
    uid: Id,
    titles: usize,
) -> Result<Option<Rows>> {
    let lists =
        [("IsFavorite", "true"), ("IsFavorite", "false")].map(|of| states_list(raw, KINDS, &[of]));
    let (path, rest) = &lists[1];
    let mut ask = rest.clone();
    ask.retain(|(k, _)| *k != "EnableUserData");
    ask.extend(q(&[("EnableUserData", "false"), ("Limit", "1")]));
    let page = api.get(path, &ask).await?;
    let rest = page.get("TotalRecordCount").and_then(Value::as_u64);
    // Somebody who touched nearly everything is read by filters, which is right as well.
    if rest.is_none_or(|n| n > count_of(titles) / 10 * 9) {
        return Ok(None);
    }
    let row = |_: usize, v: &Value| map::data(flavor, uid, v).map(|d| (d.item, d));
    let all = api.lists(&lists, row, |_| {}).await?;
    Ok(Some(all.into_iter().flatten().collect()))
}

/// The same without the rows that say nothing, from what every server can filter. No filter finds a
/// title that was only started once, nor a thumb down. So the titles are also read in the order of their
/// plays: behind those with plays come the other ones the person has a row for, and then the untouched
/// ones, so it ends after many in a row that say nothing.
/// `Err` inside: something may be missing, and why. Whoever rates is read in full, a thumb down could
/// be anywhere; so is somebody whose lists do not fit together. The plays of series and seasons are
/// left out, they only sum up their episodes (`plan.rs` drops them too).
async fn marked_rows(
    api: &Api,
    flavor: Flavor,
    raw: &str,
    uid: Id,
    known: &HashSet<Id>,
) -> Result<std::result::Result<Rows, &'static str>> {
    let by_plays = [("SortBy", "PlayCount"), ("SortOrder", "Descending")];
    let mut mine = Rows::new();
    let mut in_order = true;
    // Series and seasons are dear, and hardly anybody has a row for one.
    for (kinds, most, blank) in [(TITLES, LIGHT, PAGE), ("Series,Season", 100, 100)] {
        let (path, query) = states_list(raw, kinds, &by_plays);
        let (mut last, mut empty) = (u32::MAX, 0);
        api.pages_while(&path, &query, most, |v| {
            // Whether a series is watched is worked out for each of them, it is no row of the person.
            let own = |d: &crate::source::SrcData| {
                kinds == TITLES || d.favourite || d.rating.is_some() || d.play_count > 0
            };
            let row = map::data(flavor, uid, v).filter(own);
            let plays = row.as_ref().map_or(0, |d| d.play_count);
            in_order &= plays <= last;
            last = plays;
            empty = if row.is_some() { 0 } else { empty + 1 };
            mine.extend(row.map(|d| (d.item, d)));
            in_order && empty < blank
        })
        .await?;
    }
    let lists = [
        states_list(raw, KINDS, &[("Filters", "IsFavorite")]),
        states_list(raw, KINDS, &[("Filters", "Likes")]),
        states_list(raw, TITLES, &[("Filters", "IsPlayed")]),
        states_list(raw, TITLES, &[("Filters", "IsResumable")]),
    ];
    let row = |_: usize, v: &Value| {
        let title = matches!(v.get("Type")?.as_str()?, "Movie" | "Episode");
        Some((title, map::data(flavor, uid, v)?))
    };
    for (title, d) in api.lists(&lists, row, |_| {}).await?.into_iter().flatten() {
        // Jellyfin 12 names the version that was played, the whole list the title it belongs to.
        let other = d.position_ms > 0 && !known.contains(&d.item);
        if title && other {
            return Ok(Err(
                "a resume point of a title that is not in the libraries",
            ));
        }
        if title && d.play_count > 0 && !mine.contains_key(&d.item) {
            return Ok(Err("a played title is not in the list by plays"));
        }
        mine.insert(d.item, d);
    }
    if !in_order {
        return Ok(Err("the list by plays is not in order"));
    }
    if mine.values().any(|d| d.rating.is_some()) {
        return Ok(Err("they rate titles"));
    }
    Ok(Ok(mine))
}

/// Favourite, played and half-played artists, albums and tracks of each person. Only rows with state are asked for
/// (a music library can hold hundreds of thousands of tracks).
async fn read_music_data(
    api: &Api,
    flavor: Flavor,
    users: &[(String, Id)],
    db: &mut SrcDb,
) -> Result<()> {
    let mut lists: Vec<List> = Vec::new();
    // Whose list it is, and whether it is the one of the artists.
    let mut of: Vec<(Id, bool)> = Vec::new();
    for (raw, uid) in users {
        for kind in ["Audio", "MusicAlbum"] {
            for filter in ["IsFavorite", "IsPlayed", "IsResumable"] {
                let query = q(&[
                    ("Recursive", "true"),
                    ("IncludeItemTypes", kind),
                    ("Filters", filter),
                    ("Fields", "Path,Album,AlbumArtist"),
                    ("EnableUserData", "true"),
                ]);
                lists.push((format!("Users/{raw}/Items"), query));
                of.push((*uid, false));
            }
        }
        // Artists are a list of their own on both servers. On Jellyfin it only has those who play on a
        // track; whoever an album belongs to is in a second one.
        let mut query = q(&[("Filters", "IsFavorite"), ("EnableUserData", "true")]);
        query.push(("UserId", raw.clone()));
        if flavor == Flavor::Jellyfin {
            lists.push(("Artists/AlbumArtists".to_owned(), query.clone()));
            of.push((*uid, true));
        }
        lists.push(("Artists".to_owned(), query));
        of.push((*uid, true));
    }
    let row = |at: usize, v: &Value| {
        let (user, artists) = of[at];
        let m = map::music(flavor, v)?;
        // The list is already filtered to favourites, but Jellyfin 10.11 leaves `IsFavorite` false in the artists' own
        // user data, so every row here counts as a favourite.
        let d = if artists {
            crate::source::SrcData {
                user,
                item: m.id,
                played: false,
                play_count: 0,
                position_ms: 0,
                favourite: true,
                last_played_ms: None,
                rating: None,
            }
        } else {
            map::data(flavor, user, v)?
        };
        Some((m, d))
    };
    let mut found: Vec<crate::source::SrcMusic> = Vec::new();
    let mut rows: std::collections::BTreeMap<(Id, Id), crate::source::SrcData> = Default::default();
    let done = |n: usize| {
        let (n, total) = (n * users.len() / lists.len(), users.len());
        api.progress.set(Step::Music, count_of(n), count_of(total));
    };
    for (m, d) in api.lists(&lists, row, done).await?.into_iter().flatten() {
        found.push(m);
        rows.insert((d.item, d.user), d);
    }
    crate::music::attach(db, found, rows.into_values().collect());
    Ok(())
}
