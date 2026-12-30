//! A fake Emby/Jellyfin for the HTTP reader tests: the routes the reader calls, paging, a token
//! check, and switches for the refusals (Premiere, redirect). Runs on its own thread and runtime.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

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
    let given = |i: &Value| uid.is_none_or(|u| shown(d, u, i));
    let parent = q.get("ParentId");
    if let Some((_, members)) = d
        .boxsets
        .iter()
        .find(|(b, _)| parent.is_some_and(|p| b["Id"] == *p))
    {
        let rows = members.iter().map(|m| json!({"Id": m, "Type": "Movie"}));
        return page(rows.collect(), q, f.cap);
    }
    let of = |i: &Value| types.is_empty() || types.contains(&i["Type"].as_str().unwrap_or(""));
    let mut rows: Vec<Value> = Vec::new();
    for i in d
        .items
        .iter()
        .filter(|i| parent.is_none_or(|p| i["_lib"] == *p) && of(i) && given(i))
    {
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
                .map(|(b, _)| b)
                .filter(|b| given(b))
                .map(clean),
        );
    }
    let short = parent.and_then(|p| d.withheld.get(p)).copied().unwrap_or(0);
    let mut out = page(rows, q, f.cap);
    out["TotalRecordCount"] = json!(out["TotalRecordCount"].as_u64().unwrap() as usize + short);
    out
}

async fn handle(State(f): State<Arc<Fake>>, uri: Uri, headers: HeaderMap) -> Response {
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
        ["System", "Info"] => json!({"Version": "9.9.9"}),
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
            Value::Array(d.users.iter().map(whole).collect())
        }
        ["Library", "MediaFolders"] => {
            json!({"Items": d.folders, "TotalRecordCount": d.folders.len()})
        }
        ["Items"] => {
            if d.needs_person {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            list(&f, &q, &types, None)
        }
        ["Users", uid, "Items"] => {
            if types == ["Playlist"] {
                let rows = d.playlists.iter().map(|(p, _)| p.clone()).collect();
                page(rows, &q, f.cap)
            } else {
                list(&f, &q, &types, Some(*uid))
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
        ["Artists"] => {
            let uid = q.get("UserId").cloned().unwrap_or_default();
            let rows = d
                .items
                .iter()
                .filter(|i| i["Type"] == "MusicArtist")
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
            let members = d
                .playlists
                .iter()
                .find(|(p, _)| p["Id"] == *id)
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            let rows = members
                .iter()
                .map(|m| json!({"Id": m, "Type": "Movie"}))
                .collect();
            page(rows, &q, f.cap)
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(json).into_response()
}
