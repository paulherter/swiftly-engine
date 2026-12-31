//! A fake Emby/Jellyfin for the HTTP reader tests: the routes the reader calls, paging, a token
//! check, and switches for the refusals (Premiere, redirect). Runs on its own thread and runtime.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// Every call except the public one answers 402 like Emby without Premiere.
    Premiere,
    /// `/Users` answers a redirect to the metadata address.
    Redirect,
}

#[derive(Default)]
pub struct Data {
    pub users: Vec<Value>,
    pub folders: Vec<Value>,
    /// Items with `_lib` (library id text), `_ud` (user id text -> UserData) and `_hidden` (user ids
    /// the server keeps it from, beside what [`shown`] works out).
    pub items: Vec<Value>,
    /// BoxSet items (as in `/Items`) with their member ids.
    pub boxsets: Vec<(Value, Vec<String>)>,
    pub playlists: Vec<(Value, Vec<String>)>,
    /// The answer of `System/Configuration/encoding`; `None` = 404.
    pub encoding: Option<Value>,
    /// The answer of `Library/VirtualFolders`; `None` = 404.
    pub virtual_folders: Option<Value>,
    /// The answer of `System/Configuration`; `None` = 404.
    pub configuration: Option<Value>,
    /// The answer of `Library/SelectableMediaFolders` (Emby); `None` = 404.
    pub selectable: Option<Value>,
    /// Library id text -> rows the server counts but never gives.
    pub withheld: HashMap<String, usize>,
    /// A page with more rows than this fails (500), as on a server that is too slow for it.
    pub most: Option<usize>,
    /// Jellyfin 10.7: `/Items` without a person answers 500.
    pub needs_person: bool,
    /// Every key starts with a small letter, as on a server that writes camelCase.
    pub camel: bool,
    /// The server does not know how to sort by the number of plays.
    pub unsorted: bool,
    /// `TotalRecordCount` is only the number of rows on the page.
    pub page_total: bool,
    /// What the server says it is; `None`: 9.9.9.
    pub version: Option<&'static str>,
    /// Jellyfin 10.11: "no favourite" only finds titles the person has a row for.
    pub rows_only: bool,
    /// The server went on with its scan: items with `_new` are there from now on, and what is in a
    /// collection or playlist with `_later` is that.
    pub news: AtomicBool,
    /// Collections do not say whether something changed in them.
    pub no_etag: bool,
    /// An Emby. How a real one answers for a collection without a person was not looked at.
    pub emby: bool,
    pub load: Load,
}

impl Data {
    fn there(&self, i: &Value) -> bool {
        self.news.load(SeqCst) || i["_new"] != true
    }

    /// What is in a collection or playlist now.
    fn members<'a>(&self, of: &'a (Value, Vec<String>)) -> Vec<&'a str> {
        match of.0["_later"].as_array() {
            Some(later) if self.news.load(SeqCst) => {
                later.iter().map(|m| m.as_str().unwrap()).collect()
            }
            _ => of.1.iter().map(String::as_str).collect(),
        }
    }

    /// Its rows. Whatever is no film, series, season or episode is another kind of video here.
    fn rows(&self, of: &(Value, Vec<String>)) -> Vec<Value> {
        let kind = |m: &str| {
            let item = self.items.iter().find(|i| i["Id"] == m);
            match item.map_or("Movie", |i| i["Type"].as_str().unwrap()) {
                k @ ("Movie" | "Series" | "Season" | "Episode") => k,
                _ => "Video",
            }
        };
        let members = self.members(of).into_iter();
        members.map(|m| json!({"Id": m, "Type": kind(m)})).collect()
    }

    /// The collection as in a list. Its mark is another one after every change.
    fn set(&self, of: &(Value, Vec<String>), q: &HashMap<String, String>) -> Value {
        let mut v = clean(&of.0);
        if !self.no_etag && q.get("Fields").is_some_and(|f| f.contains("Etag")) {
            let mut h = std::hash::DefaultHasher::new();
            self.members(of).hash(&mut h);
            v["Etag"] = json!(format!("{:x}", h.finish()));
        }
        v
    }
}

/// How the server copes with requests, and what it saw of them.
#[derive(Default)]
pub struct Load {
    /// How long every answer takes.
    pub delay_ms: u64,
    /// More than one request at a time gets this status.
    pub alone_or: Option<u16>,
    /// After the first page of a library its first row goes away (`-1`) or one comes to the end (`1`).
    pub changes: i32,
    pub now: AtomicUsize,
    /// The most requests at one time.
    pub at_once: AtomicUsize,
    /// Answers that had to be waited for one after the other.
    pub trips: AtomicUsize,
    /// Requests that were refused because of `alone_or`.
    pub refused: AtomicUsize,
}

impl Load {
    /// Counts a request; the closure's answer comes after the delay.
    pub async fn answer(&self, make: impl FnOnce() -> Response) -> Response {
        let now = self.now.fetch_add(1, SeqCst) + 1;
        self.at_once.fetch_max(now, SeqCst);
        let trip = self.trips.load(SeqCst) + 1;
        let refused = self.alone_or.filter(|_| now > 1);
        tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
        let out = match refused {
            Some(status) => {
                self.refused.fetch_add(1, SeqCst);
                StatusCode::from_u16(status).unwrap().into_response()
            }
            None => make(),
        };
        self.trips.fetch_max(trip, SeqCst);
        self.now.fetch_sub(1, SeqCst);
        out
    }
}

pub struct Fake {
    pub data: Data,
    pub mode: Mode,
    pub product: &'static str,
    pub token: &'static str,
    /// The most rows the server gives per page, whatever `Limit` says.
    pub cap: usize,
    pub hits: Mutex<Vec<String>>,
}

pub struct Running {
    pub url: String,
    pub fake: Arc<Fake>,
}

pub fn start(fake: Fake) -> Running {
    let fake = Arc::new(fake);
    let state = Arc::clone(&fake);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            let app = Router::new().fallback(handle).with_state(state);
            axum::serve(l, app).await.unwrap();
        });
    });
    let port = rx.recv().unwrap();
    Running {
        url: format!("http://127.0.0.1:{port}"),
        fake,
    }
}

fn page(rows: Vec<Value>, q: &HashMap<String, String>, cap: usize) -> Value {
    let total = rows.len();
    let start: usize = q
        .get("StartIndex")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let limit: usize = q.get("Limit").and_then(|v| v.parse().ok()).unwrap_or(total);
    let n = limit.min(cap);
    let items: Vec<Value> = rows.into_iter().skip(start).take(n).collect();
    json!({"Items": items, "TotalRecordCount": total, "StartIndex": start})
}

fn clean(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("_lib");
        o.remove("_ud");
        o.remove("_hidden");
        o.remove("_new");
        o.remove("_later");
        o.remove("_album_only");
        o.remove("_private");
    }
    v
}

/// Every real server writes these, with a limit or without.
fn whole(user: &Value) -> Value {
    let mut u = user.clone();
    if let Some(p) = u.get_mut("Policy").and_then(Value::as_object_mut)
        && p.remove("_as_it_is").is_none()
    {
        p.entry("EnableAllFolders").or_insert(json!(true));
        for k in [
            "EnabledFolders",
            "BlockUnratedItems",
            "BlockedTags",
            "AccessSchedules",
        ] {
            p.entry(k).or_insert(json!([]));
        }
    }
    u
}

fn texts<'a>(v: &'a Value, k: &str) -> Vec<&'a str> {
    let list = v[k].as_array();
    list.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// What the server shows a person: their libraries, hidden folders, age limit, unrated groups and
/// tags, as the lab servers did it.
fn shown(d: &Data, uid: &str, i: &Value) -> bool {
    if texts(i, "_hidden").contains(&uid) {
        return false;
    }
    let Some(user) = d.users.iter().find(|u| u["Id"] == uid) else {
        return true;
    };
    let p = &user["Policy"];
    if let Some(lib) = i["_lib"].as_str() {
        let folder = d.folders.iter().find(|f| f["Id"] == lib);
        let names = ["Id", "Guid", "Name"].map(|k| folder.and_then(|f| f[k].as_str()));
        let named = |k: &str| texts(p, k).iter().any(|t| names.contains(&Some(t)));
        if p["EnableAllFolders"] == false && !named("EnabledFolders")
            || named("BlockedMediaFolders")
        {
            return false;
        }
    }
    let path = i["Path"].as_str().unwrap_or_default();
    for sub in texts(p, "ExcludedSubFolders") {
        let id = sub.rsplit('_').next().unwrap();
        let libs = d.selectable.iter().flat_map(|v| v.as_array().unwrap());
        let mut folders = libs.flat_map(|l| l["SubFolders"].as_array().unwrap());
        if folders.any(|f| f["Id"] == id && path.starts_with(f["Path"].as_str().unwrap())) {
            return false;
        }
    }
    let rating = i["CustomRating"].as_str().or(i["OfficialRating"].as_str());
    match rating.and_then(engine_domain::rating_age) {
        Some(age) => {
            if p["MaxParentalRating"]
                .as_i64()
                .is_some_and(|max| i64::from(age) > max)
            {
                return false;
            }
        }
        None => {
            let group = match i["Type"].as_str().unwrap_or_default() {
                "Season" | "Episode" => "Series",
                "Audio" => "Music",
                t => t,
            };
            if texts(p, "BlockUnratedItems").contains(&group) {
                return false;
            }
        }
    }
    let tags = texts(i, "Tags");
    let any = |k: &str| texts(p, k).iter().any(|t| tags.contains(t));
    if p["IsTagBlockingModeInclusive"] == true {
        return any("BlockedTags");
    }
    !any("BlockedTags") && (texts(p, "AllowedTags").is_empty() || any("AllowedTags"))
}

fn list(f: &Fake, q: &HashMap<String, String>, types: &[&str], uid: Option<&str>) -> Value {
    let d = &f.data;
    let given = |i: &Value| d.there(i) && uid.is_none_or(|u| shown(d, u, i));
    let parent = q.get("ParentId");
    if let Some(set) = d
        .boxsets
        .iter()
        .find(|(b, _)| parent.is_some_and(|p| b["Id"] == *p))
    {
        // Jellyfin (10.10.7, 10.11.0 and 12.4): with an API key and no person a collection is only
        // the files in its own folder, and there are none. With one it is what that person may see.
        let who = uid.or(q.get("UserId").map(String::as_str));
        if who.is_none() && !d.emby {
            return page(vec![], q, f.cap);
        }
        let mut rows = d.rows(set);
        rows.retain(|r| {
            let item = d.items.iter().find(|i| i["Id"] == r["Id"]);
            who.is_none_or(|u| item.is_none_or(|i| shown(d, u, i)))
        });
        // Without `SortBy` they come in the order the collection is shown in.
        if q.contains_key("SortBy") && !d.emby {
            rows.sort_by_key(|r| r["Id"].as_str().map(str::to_owned));
        }
        return page(rows, q, f.cap);
    }
    let of = |i: &Value| types.is_empty() || types.contains(&i["Type"].as_str().unwrap_or(""));
    let state = |i: &Value| uid.map_or(Value::Null, |u| i["_ud"][u].clone());
    let filter = q.get("Filters").map(String::as_str);
    let fits = |i: &Value| {
        let ud = state(i);
        // Several rows for one title: the filters look at another one than the list shows.
        let ud = ud.get("_first").cloned().unwrap_or(ud);
        (match filter {
            None => true,
            Some("IsPlayed") => ud["Played"] == true,
            Some("IsFavorite") => ud["IsFavorite"] == true,
            Some("IsResumable") => ud["PlaybackPositionTicks"].as_i64().is_some_and(|t| t > 0),
            Some("Likes") => ud["Rating"].as_f64().is_some_and(|r| r >= 6.5),
            Some(f) => panic!("unknown filter {f}"),
        }) && match q.get("IsFavorite").map(String::as_str) {
            None => true,
            Some("true") => ud["IsFavorite"] == true,
            _ => ud["IsFavorite"] != true && (ud.is_object() || !d.rows_only),
        }
    };
    let mut found: Vec<&Value> = d
        .items
        .iter()
        .filter(|i| parent.is_none_or(|p| i["_lib"] == *p) && of(i) && given(i) && fits(i))
        .collect();
    if q.get("SortBy").is_some_and(|s| s == "PlayCount") && !d.unsorted {
        // Titles without a row come last.
        found.sort_by_key(|i| std::cmp::Reverse(state(i)["PlayCount"].as_i64()));
    }
    let mut rows: Vec<Value> = Vec::new();
    for i in found {
        let mut v = clean(i);
        // Emby says only what it is asked for.
        if f.product.is_empty()
            && !q
                .get("Fields")
                .is_some_and(|t| t.contains("OfficialRating"))
        {
            v.as_object_mut().unwrap().remove("OfficialRating");
        }
        // The files of a title only come when somebody asks for them.
        let asked = |k: &str| q.get("Fields").is_some_and(|t| t.contains(k));
        if !asked("MediaSources") {
            v.as_object_mut().unwrap().remove("MediaSources");
        }
        if let Some(uid) = uid {
            v["UserData"] = i["_ud"].get(uid).cloned().unwrap_or_else(|| {
                json!({"PlaybackPositionTicks":0,"PlayCount":0,"IsFavorite":false,"Played":false})
            });
        }
        rows.push(v);
    }
    if types.contains(&"BoxSet") && parent.is_none() {
        rows.extend(
            d.boxsets
                .iter()
                .filter(|b| given(&b.0))
                .map(|b| d.set(b, q)),
        );
    }
    let short = parent.and_then(|p| d.withheld.get(p)).copied().unwrap_or(0);
    if d.load.changes != 0 && types.contains(&"Movie") && parent.is_some() {
        let first = q.get("StartIndex").is_none_or(|s| s == "0");
        if d.load.changes > 0 && first {
            rows.pop();
        } else if d.load.changes < 0 && !first {
            rows.remove(0);
        }
    }
    let mut out = page(rows, q, f.cap);
    out["TotalRecordCount"] = json!(out["TotalRecordCount"].as_u64().unwrap() as usize + short);
    if d.page_total {
        out["TotalRecordCount"] = json!(out["Items"].as_array().unwrap().len());
    }
    out
}

async fn handle(State(f): State<Arc<Fake>>, uri: Uri, headers: HeaderMap) -> Response {
    f.data.load.answer(|| respond(&f, &uri, &headers)).await
}

fn camel(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let small = |k: String| k[..1].to_lowercase() + &k[1..];
            Value::Object(m.into_iter().map(|(k, v)| (small(k), camel(v))).collect())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(camel).collect()),
        v => v,
    }
}

fn respond(f: &Fake, uri: &Uri, headers: &HeaderMap) -> Response {
    let path = uri.path().to_owned();
    let q: HashMap<String, String> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.replace("%2C", ",")))
        .collect();
    f.hits
        .lock()
        .unwrap()
        .push(format!("{path}?{}", uri.query().unwrap_or("")));
    if path == "/System/Info/Public" {
        let mut v = json!({"Version": "9.9.9", "ServerName": "fake", "Id": "FAKE-ID-0001"});
        if !f.product.is_empty() {
            v["ProductName"] = json!(f.product);
        }
        return axum::Json(v).into_response();
    }
    // Jellyfin 12 reads only the full header, the others take the short one.
    let sent = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let ok = if f.product.ends_with(" 12") {
        sent("authorization") == Some(format!("MediaBrowser Token=\"{}\"", f.token).as_str())
    } else {
        sent("x-emby-token") == Some(f.token)
    };
    if !ok {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if f.mode == Mode::Premiere {
        return (StatusCode::PAYMENT_REQUIRED, "Emby Premiere is required").into_response();
    }
    let d = &f.data;
    let limit = q.get("Limit").and_then(|v| v.parse::<usize>().ok());
    if d.most.is_some_and(|most| limit.is_some_and(|l| l > most)) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let types: Vec<&str> = q
        .get("IncludeItemTypes")
        .map(|t| t.split(',').collect())
        .unwrap_or_default();
    let json = match seg.as_slice() {
        ["System", "Info"] => json!({"Version": d.version.unwrap_or("9.9.9")}),
        ["System", "Configuration", "encoding"] => match &d.encoding {
            Some(v) => v.clone(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        ["Library", "VirtualFolders"] => match &d.virtual_folders {
            Some(v) => v.clone(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        ["Library", "SelectableMediaFolders"] => match &d.selectable {
            Some(v) => v.clone(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        ["System", "Configuration"] => match &d.configuration {
            Some(v) => v.clone(),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        ["Users"] => {
            if f.mode == Mode::Redirect {
                return (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://169.254.169.254/latest")],
                )
                    .into_response();
            }
            // `_policy_later`: with the news.
            let now = |u: &Value| {
                let mut u = u.clone();
                let later = u.as_object_mut().unwrap().remove("_policy_later");
                if let Some(p) = later.filter(|_| d.news.load(SeqCst)) {
                    u["Policy"] = p;
                }
                whole(&u)
            };
            Value::Array(d.users.iter().map(now).collect())
        }
        ["Library", "MediaFolders"] => {
            json!({"Items": d.folders, "TotalRecordCount": d.folders.len()})
        }
        ["Items"] => {
            if d.needs_person {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            list(f, &q, &types, None)
        }
        ["Users", uid, "Items"] => {
            if types == ["Playlist"] {
                // `_private`: whose it is; the others are shown to everybody.
                let sees = |p: &&Value| p["_private"].is_null() || p["_private"] == *uid;
                let rows = d.playlists.iter().map(|(p, _)| p).filter(sees);
                page(rows.map(clean).collect(), &q, f.cap)
            } else {
                list(f, &q, &types, Some(*uid))
            }
        }
        // The page of a list: who may delete it (`_owner`: its owner and the administrators).
        ["Users", uid, "Items", id] => {
            let Some((p, _)) = d.playlists.iter().find(|(p, _)| p["Id"] == *id) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let Some(owner) = p.get("_owner") else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let admin = d
                .users
                .iter()
                .any(|u| u["Id"] == *uid && u["Policy"]["IsAdministrator"] == true);
            json!({"Id": id, "Type": "Playlist", "CanDelete": admin || *owner == *uid})
        }
        // Who plays, or whom an album belongs to; `_album_only` artists are only in the second list.
        ["Artists", ..] => {
            if !matches!(seg.as_slice(), ["Artists"] | ["Artists", "AlbumArtists"]) {
                return StatusCode::NOT_FOUND.into_response();
            }
            let uid = q.get("UserId").cloned().unwrap_or_default();
            let rows = d
                .items
                .iter()
                .filter(|i| i["Type"] == "MusicArtist")
                .filter(|i| seg.len() == 2 || i["_album_only"] != true)
                // Like Jellyfin 10.11: the filter works, but the artist's own user data says "not a favourite".
                .filter(|i| {
                    q.get("Filters").is_none_or(|f| f != "IsFavorite")
                        || i["_ud"][uid.as_str()]["IsFavorite"] == true
                })
                .map(|i| {
                    let mut v = clean(i);
                    v["UserData"] = json!({"PlaybackPositionTicks":0,"PlayCount":0,"IsFavorite":false,"Played":false});
                    v
                })
                .collect();
            page(rows, &q, f.cap)
        }
        ["Playlists", id, "Items"] => {
            let list = d.playlists.iter().find(|(p, _)| p["Id"] == *id);
            page(list.map(|l| d.rows(l)).unwrap_or_default(), &q, f.cap)
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(if d.camel { camel(json) } else { json }).into_response()
}
