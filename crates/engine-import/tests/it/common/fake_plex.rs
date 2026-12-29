//! A fake Plex Media Server (and plex.tv) for the reader tests, rendered from the same fixture database the DB reader reads:
//! `X-Plex-Token` decides whose watch state a listing shows, paging obeys `X-Plex-Container-*` up to a cap.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use serde_json::{Value, json};

pub const OWNER: &str = "owner-token-s3cret";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// `/` answers a redirect to the metadata address.
    Redirect,
}

pub struct Fake {
    pub mode: Mode,
    pub cap: usize,
    pub sections: Vec<Value>,
    /// Items with `_sec` (section id) and `_type` (1 movie, 2 show, 3 season, 4 episode).
    pub items: Vec<Value>,
    /// Token -> ratingKey -> state fields (`viewCount`, `viewOffset`, `lastViewedAt`, `userRating`).
    pub states: HashMap<String, HashMap<String, Value>>,
    pub accounts: Vec<Value>,
    /// `(collection key, title, member keys)`; `(playlist key, title, members)`.
    pub collections: Vec<(String, String, Vec<String>)>,
    pub playlists: Vec<(String, String, Vec<String>)>,
    /// plex.tv: home users `(uuid, title, pin)` and the token a switch gives.
    pub home: Vec<(String, String, Option<String>, String)>,
    /// Audio playlists `(key, title, track rows)`; a track row is a Plex `Metadata` row with `Media` and `parentTitle`.
    pub audio_playlists: Vec<(String, String, Vec<Value>)>,
    /// Extra fields of a plex.tv home user by uuid (`thumb`, `restricted`, `restrictionProfile`, `filterMovies` ...).
    pub home_extra: HashMap<String, Value>,
    /// Section keys a token may see (`None` = all), like Plex shows only shared libraries.
    pub visible: HashMap<String, Vec<String>>,
    /// Tokens the server does not tell their libraries.
    pub refuses: Vec<String>,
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
            axum::serve(l, Router::new().fallback(handle).with_state(state))
                .await
                .unwrap();
        });
    });
    let port = rx.recv().unwrap();
    Running {
        url: format!("http://127.0.0.1:{port}"),
        fake,
    }
}

fn container(rows_key: &str, rows: Vec<Value>, q: &HashMap<String, String>, cap: usize) -> Value {
    let total = rows.len();
    let start: usize = q
        .get("X-Plex-Container-Start")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let size: usize = q
        .get("X-Plex-Container-Size")
        .and_then(|v| v.parse().ok())
        .unwrap_or(total);
    let page: Vec<Value> = rows.into_iter().skip(start).take(size.min(cap)).collect();
    json!({"MediaContainer": {"size": page.len(), "totalSize": total, "offset": start, rows_key: page}})
}

fn row(i: &Value, state: Option<&Value>) -> Value {
    let mut v = i.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("_sec");
        o.remove("_type");
        if let (Some(s), Some(st)) = (state.and_then(Value::as_object), Some(&mut *o)) {
            for (k, x) in s {
                st.insert(k.clone(), x.clone());
            }
        }
    }
    v
}

async fn handle(
    State(f): State<Arc<Fake>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path().to_owned();
    let q: HashMap<String, String> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    f.hits
        .lock()
        .unwrap()
        .push(format!("{method} {path}?{}", uri.query().unwrap_or("")));
    if path == "/identity" {
        return axum::Json(json!({"MediaContainer": {"machineIdentifier": "m1", "version": "1.43.5", "claimed": true}})).into_response();
    }
    let token = headers
        .get("x-plex-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let valid = token == OWNER || f.home.iter().any(|h| h.3 == token);
    if !valid {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let none = HashMap::new();
    let mine = f.states.get(&token).unwrap_or(&none);
    let body = match (method.as_str(), seg.as_slice()) {
        ("GET", [""]) => {
            if f.mode == Mode::Redirect {
                return (
                    StatusCode::FOUND,
                    [(header::LOCATION, "http://169.254.169.254/latest")],
                )
                    .into_response();
            }
            json!({"MediaContainer": {"machineIdentifier": "m1", "myPlexUsername": "Owner", "version": "1.43.5"}})
        }
        ("GET", ["accounts"]) => {
            if token != OWNER {
                return StatusCode::FORBIDDEN.into_response();
            }
            container("Account", f.accounts.clone(), &q, 1000)
        }
        ("GET", ["library", "sections"]) => {
            if f.refuses.contains(&token) {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            let rows = f
                .sections
                .iter()
                .filter(|d| {
                    f.visible
                        .get(&token)
                        .is_none_or(|v| v.iter().any(|k| d["key"].as_str() == Some(k)))
                })
                .cloned()
                .collect();
            container("Directory", rows, &q, 1000)
        }
        ("GET", ["library", "sections", sec, "all"]) => {
            let t: i64 = q.get("type").and_then(|t| t.parse().ok()).unwrap_or(1);
            let rows = f
                .items
                .iter()
                .filter(|i| i["_sec"].as_str() == Some(*sec) && i["_type"].as_i64() == Some(t))
                .map(|i| row(i, i["ratingKey"].as_str().and_then(|k| mine.get(k))))
                .collect();
            container("Metadata", rows, &q, f.cap)
        }
        ("GET", ["library", "sections", sec, "collections"]) => {
            let rows = f
                .collections
                .iter()
                .filter(|_| *sec == "1")
                .map(|(k, t, _)| json!({"ratingKey": k, "title": t, "type": "collection"}))
                .collect();
            container("Metadata", rows, &q, f.cap)
        }
        ("GET", ["library", "collections", key, "children"]) => {
            members(&f, &f.collections, key, &q)
        }
        ("GET", ["playlists"]) => {
            let mut rows: Vec<Value> = f
                .playlists
                .iter()
                .map(|(k, t, _)| json!({"ratingKey": k, "title": t, "type": "playlist", "playlistType": "video"}))
                .collect();
            rows.extend(f.audio_playlists.iter().map(|(k, t, _)| json!({"ratingKey": k, "title": t, "type": "playlist", "playlistType": "audio"})));
            container("Metadata", rows, &q, f.cap)
        }
        ("GET", ["playlists", key, "items"]) => {
            match f.audio_playlists.iter().find(|l| l.0 == *key) {
                Some((_, _, rows)) => container("Metadata", rows.clone(), &q, f.cap),
                None => members(&f, &f.playlists, key, &q),
            }
        }
        // plex.tv
        ("GET", ["api", "v2", "home", "users"]) => {
            let users: Vec<Value> = f
                .home
                .iter()
                .map(|(uuid, title, pin, _)| {
                    let mut u = json!({"uuid": uuid, "title": title, "protected": pin.is_some()});
                    if let (Some(o), Some(x)) = (
                        u.as_object_mut(),
                        f.home_extra.get(uuid).and_then(Value::as_object),
                    ) {
                        o.extend(x.clone());
                    }
                    u
                })
                .collect();
            json!({"users": users})
        }
        ("POST", ["api", "v2", "home", "users", uuid, "switch"]) => {
            match f.home.iter().find(|h| h.0 == *uuid) {
                Some((_, _, pin, tok))
                    if pin.is_none() || pin.as_deref() == q.get("pin").map(String::as_str) =>
                {
                    json!({"authToken": tok})
                }
                _ => return StatusCode::UNAUTHORIZED.into_response(),
            }
        }
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    axum::Json(body).into_response()
}

fn members(
    f: &Fake,
    lists: &[(String, String, Vec<String>)],
    key: &str,
    q: &HashMap<String, String>,
) -> Value {
    let keys = lists
        .iter()
        .find(|l| l.0 == key)
        .map(|l| l.2.clone())
        .unwrap_or_default();
    let rows = keys
        .iter()
        .filter_map(|k| f.items.iter().find(|i| i["ratingKey"].as_str() == Some(k)))
        .map(|i| row(i, None))
        .collect();
    container("Metadata", rows, q, f.cap)
}

type Settings = (Option<f64>, Option<i64>, Option<i64>, Option<i64>);

/// Renders the fixture database the way a PMS would answer, with one token per account.
pub fn from_db(c: &Connection, cap: usize, tokens: &[(i64, &str)]) -> Fake {
    let type_name = |t: i64| match t {
        1 => "movie",
        2 => "show",
        3 => "season",
        _ => "episode",
    };
    let mut items = Vec::new();
    let mut st = c
        .prepare("SELECT id, library_section_id, parent_id, metadata_type, guid, title, year, \"index\", added_at FROM metadata_items WHERE metadata_type IN (1,2,3,4) ORDER BY id")
        .unwrap();
    let rows: Vec<_> = st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, i64>(8)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let parent_of = |id: i64| rows.iter().find(|r| r.0 == id).and_then(|r| r.2);
    let index_of = |id: i64| rows.iter().find(|r| r.0 == id).and_then(|r| r.7);
    let guid_of = |id: i64| rows.iter().find(|r| r.0 == id).map(|r| r.4.clone());
    for (id, sec, parent, ty, guid, title, year, index, added) in &rows {
        let mut v = json!({"ratingKey": id.to_string(), "type": type_name(*ty), "title": title, "guid": guid, "addedAt": added,
            "_sec": sec.unwrap_or(0).to_string(), "_type": ty});
        if let Some(y) = year {
            v["year"] = json!(y);
        }
        if let Some(i) = index {
            v["index"] = json!(i);
        }
        if let Some(p) = parent {
            v["parentRatingKey"] = json!(p.to_string());
            if *ty == 4 {
                v["parentIndex"] = json!(index_of(*p));
                if let Some(g) = parent_of(*p) {
                    v["grandparentRatingKey"] = json!(g.to_string());
                }
            }
        }
        let guids: Vec<Value> = c
            .prepare("SELECT t.tag FROM taggings tg JOIN tags t ON t.id = tg.tag_id WHERE tg.metadata_item_id = ?1 AND t.tag_type = 314 ORDER BY t.id")
            .unwrap()
            .query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|t| json!({"id": t.unwrap()}))
            .collect();
        v["Guid"] = json!(guids);
        let first: Option<String> = c
            .query_row("SELECT mp.file FROM media_items mi JOIN media_parts mp ON mp.media_item_id = mi.id WHERE mi.metadata_item_id = ?1 ORDER BY mi.id, mp.id LIMIT 1", [id], |r| r.get(0))
            .ok();
        if let Some(file) = first {
            v["Media"] = json!([{"Part": [{"file": file}]}]);
        }
        items.push(v);
    }
    let mut states: HashMap<String, HashMap<String, Value>> = HashMap::new();
    for (acc, token) in tokens {
        let mut m = HashMap::new();
        for (id, ..) in &rows {
            let g = guid_of(*id).unwrap();
            let r: Option<Settings> = c
                .query_row(
                    "SELECT rating, view_offset, view_count, last_viewed_at FROM metadata_item_settings WHERE account_id = ?1 AND guid = ?2",
                    rusqlite::params![acc, g],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .ok();
            if let Some((rating, off, cnt, last)) = r {
                let mut s = json!({});
                if let Some(x) = rating {
                    s["userRating"] = json!(x);
                }
                if let Some(x) = off {
                    s["viewOffset"] = json!(x);
                }
                if let Some(x) = cnt {
                    s["viewCount"] = json!(x);
                }
                if let Some(x) = last {
                    s["lastViewedAt"] = json!(x);
                }
                m.insert(id.to_string(), s);
            }
        }
        states.insert((*token).to_owned(), m);
    }
    let names: Vec<(i64, String)> = c
        .prepare("SELECT id, name FROM accounts WHERE id > 0 ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let members = |sql: &str, id: i64| -> Vec<String> {
        c.prepare(sql)
            .unwrap()
            .query_map([id], |r| r.get::<_, i64>(0))
            .unwrap()
            .map(|m| m.unwrap().to_string())
            .collect()
    };
    let collections = c
        .prepare("SELECT id, tag FROM tags WHERE tag_type = 2")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .map(|t| {
            let (id, name) = t.unwrap();
            (
                id.to_string(),
                name,
                members(
                    "SELECT metadata_item_id FROM taggings WHERE tag_id = ?1 ORDER BY \"index\"",
                    id,
                ),
            )
        })
        .collect();
    let playlists = c
        .prepare("SELECT id, title FROM metadata_items WHERE metadata_type = 15")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .unwrap()
        .map(|t| {
            let (id, name) = t.unwrap();
            (id.to_string(), name, members("SELECT metadata_item_id FROM play_queue_generators WHERE playlist_id = ?1 ORDER BY \"order\"", id))
        })
        .collect();
    let sections = c
        .prepare("SELECT id, name, section_type FROM library_sections ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
        .unwrap()
        .map(|s| {
            let (id, name, ty) = s.unwrap();
            json!({"key": id.to_string(), "title": name, "type": match ty { 1 => "movie", 2 => "show", _ => "artist" }})
        })
        .collect();
    Fake {
        mode: Mode::Normal,
        cap,
        sections,
        items,
        states,
        accounts: names
            .iter()
            .map(|(id, n)| json!({"id": id, "name": n}))
            .collect(),
        collections,
        playlists,
        home: Vec::new(),
        audio_playlists: Vec::new(),
        home_extra: HashMap::new(),
        visible: HashMap::new(),
        refuses: Vec::new(),
        hits: Mutex::default(),
    }
}
