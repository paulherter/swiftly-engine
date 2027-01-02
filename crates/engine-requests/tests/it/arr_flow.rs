//! The whole way of a film or show request: the real use cases and the real Radarr/Sonarr clients against a made service that
//! keeps titles, a queue and a history in memory. It can lose an answer, refuse a title, change its key or go away.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use engine_db::Store;
use engine_domain::requests::{
    ArrKind, ArrService, AvailabilityRepo, Request, RequestKind, RequestState,
};
use engine_domain::{EngineError, Event, EventSink, Id, SettingRepo};
use engine_requests::arr::{ArrApi, ArrConnector, ArrError};
use engine_requests::crypto::Seal;
use engine_requests::{
    Actor, ArrInput, NewRequest, RadarrClient, Released, Requests, RequestsConfig, SonarrClient,
};
use serde_json::{Value, json};
use swiftly_net::{
    ErrorKind, HttpRequest, HttpResponse, HttpTransport, Method, TransportReason, Url,
};

mod arr_delete;
mod moved;
mod take_back;
mod title_delete;

mod name_tags;

const KEY: &str = "made-key-0123456789";

/// What goes wrong with the add of one title (by its TMDB or TVDB id).
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// Done, but the answer never arrives.
    Lost,
    /// Done, and the caller waits for ever.
    Hang,
    /// Done, and the answer takes a while.
    Slow,
    /// Not done, with this status.
    Status(u16),
}

/// When every file and every history row was made.
const WHEN: &str = "2026-02-01T12:00:00Z";

/// How a file came into the service.
#[derive(Clone, Copy, Debug, PartialEq)]
enum How {
    /// Found, loaded and imported by the service.
    Fetched,
    /// The same, by a download the history knows already.
    Loaded(&'static str),
    /// Put into the folder; the service found it there.
    ByHand,
    /// Imported by somebody through the service, without a download.
    Manual,
}

type AfterQuiet = Box<dyn FnOnce(&mut World) + Send>;
type OnDelete = Box<dyn Fn(&str) + Send>;
/// What `/parse` answers for a path; a `title` of "x" stands for the one that was asked.
type OnParse = Box<dyn Fn(&str) -> (u16, Value) + Send>;

#[derive(Default)]
struct World {
    key: String,
    down: bool,
    movies: BTreeMap<i64, Value>,
    series: BTreeMap<i64, Value>,
    episodes: BTreeMap<i64, Value>,
    /// `{id, movieId | seriesId, seasonNumber, path, size, dateAdded}`; a path that is really there goes with its row.
    files: Vec<Value>,
    /// The other services by their address; every address that is not here is this one.
    at: BTreeMap<String, Shared>,
    last_file: i64,
    /// How often the service was set up anew.
    setup: usize,
    /// Fields of every entry in place of the truth.
    entry: Option<Value>,
    /// Runs once, right after the service was told to stop looking.
    after_quiet: Option<AfterQuiet>,
    /// What happens to a deleted file in place of its removal.
    on_delete: Option<OnDelete>,
    /// The service goes away once it has deleted a file.
    dies: bool,
    /// What `/moviefile` and `/episodefile` answer in place of the truth.
    file_list: Option<Value>,
    /// What the service answers when one film or show is read by its number, in place of the truth.
    one: Option<(u16, Value)>,
    queue: Vec<Value>,
    history: Vec<Value>,
    faults: BTreeMap<i64, Fault>,
    /// Every delete is done, but its answer never arrives.
    lost_deletes: bool,
    /// One call ("PUT /episode/monitor") is not done and gets this status.
    broken: Option<(&'static str, u16)>,
    /// The files leave the disk a moment after the answer, as with the real services.
    late: bool,
    /// Every call that changes something: "POST /movie", "DELETE /movie/7", ...
    changes: Vec<String>,
    /// Every call, reads too.
    asked: usize,
    /// The path of every read.
    reads: Vec<String>,
    /// Reading one title by its number never ends.
    mute: bool,
    /// Calls with a wrong key.
    refused: usize,
    /// Adds under way at this moment, and the most there ever were.
    adding: (usize, usize),
    /// What the service says it is; `None` = Radarr.
    app: Option<&'static str>,
    /// The queue read fails from this page on.
    queue_ends_at: Option<usize>,
    /// Runs once, while the queue is being read.
    during_queue: Option<Box<dyn FnOnce() + Send>>,
    /// The subtitles and pictures it keeps with its films (`{movieId, movieFileId, relativePath}`); `None`: it has no such route.
    extras: Option<Vec<Value>>,
    /// What Sonarr answers to `/parse` for a path, in place of `parsed`; it has no such route when `no_parse`.
    parses: Option<fn(&str) -> Value>,
    /// The whole answer, before `parses`.
    on_parse: Option<OnParse>,
    no_parse: bool,
    /// What it is doing right now.
    commands: Vec<Value>,
    /// It tells that only once so many have asked.
    together: Option<std::sync::Arc<tokio::sync::Barrier>>,
    /// What it finds in a search by hand.
    releases: Vec<Value>,
    /// For which film, or for which season of a show, that was asked.
    searched_by_hand: Vec<String>,
    /// A cancelled download stays in the queue.
    clings: bool,
    /// The folders it keeps its titles in; `None`: the ones they lie in.
    root_folders: Option<Vec<String>>,
    /// Which folder of this disk it means by one of its own (`("/movies", "/tmp/x")`), so that it can show what lies there.
    mount: Option<(String, String)>,
    /// What its disk has free and how big it is, in bytes; `None`: it does not say.
    space: Option<(u64, u64)>,
    /// Runs once, right after it deleted a file.
    after_delete: Option<AfterQuiet>,
    /// The words of its tags; the first one is number 1.
    tags: Vec<String>,
}

/// How Sonarr reads the few kinds of names the tests have (`Parser.ParsePath`): the name, then the folder in front of it.
fn parsed(path: &str) -> Value {
    fn read(name: &str) -> Option<Value> {
        let name = name.to_lowercase();
        let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
        let info = |season: u32, episodes: Vec<u32>, absolute: Vec<u32>, full: bool| {
            Some(
                json!({"seasonNumber": season, "episodeNumbers": episodes, "absoluteEpisodeNumbers": absolute, "fullSeason": full}),
            )
        };
        for (i, w) in words.iter().enumerate() {
            let of = w.strip_prefix('s').and_then(|w| w.split_once('e'));
            if let Some((Ok(s), Ok(e))) = of.map(|(s, e)| (s.parse(), e.parse())) {
                return info(s, vec![e], Vec::new(), false);
            }
            if let Some(Ok(s)) = w.strip_prefix("season").map(str::parse) {
                return info(s, Vec::new(), Vec::new(), true);
            }
            if let (2..=3, Ok(n), true) = (w.len(), w.parse(), i > 0) {
                return info(0, Vec::new(), vec![n], false);
            }
        }
        None
    }
    let mut l = path.rsplit('/');
    let name = l.next().unwrap().rsplit_once('.').map_or("", |n| n.0);
    let folder = l.next().unwrap_or_default();
    read(name)
        .or_else(|| read(&format!("{folder} {name}")))
        .unwrap_or(Value::Null)
}

impl World {
    fn add(&mut self, kind: &str, mut x: Value) -> i64 {
        let id = 1 + self
            .movies
            .keys()
            .chain(self.series.keys())
            .max()
            .copied()
            .unwrap_or(0);
        x["id"] = json!(id);
        if kind == "movie" {
            self.movies.insert(id, x);
            return id;
        }
        x.as_object_mut().unwrap().remove("addOptions");
        for s in x["seasons"].as_array().unwrap() {
            for n in 1..=2 {
                let e = 1000 + self.episodes.len() as i64;
                self.episodes.insert(
                    e,
                    json!({"id": e, "seriesId": id, "seasonNumber": s["seasonNumber"], "episodeNumber": n, "monitored": s["monitored"], "hasFile": false}),
                );
            }
        }
        self.series.insert(id, x);
        id
    }

    fn owner(&self, number: i64) -> &'static str {
        if self.movies.contains_key(&number) {
            "movieId"
        } else {
            "seriesId"
        }
    }

    fn row(&mut self, number: i64, kind: &str, download: &str, data: Value) {
        let id = 1 + self
            .history
            .iter()
            .filter_map(|h| h["id"].as_i64())
            .max()
            .unwrap_or(0);
        let mut h = json!({"id": id, "eventType": kind, "date": WHEN, "data": data});
        h[self.owner(number)] = json!(number);
        if !download.is_empty() {
            h["downloadId"] = json!(download);
        }
        self.history.push(h);
    }

    /// Puts the file `path` into the entry `number`, with everything a real service notes about it; the answer is its number.
    fn import(&mut self, number: i64, parts: &[(u32, u32)], path: &str, how: How) -> i64 {
        let known = self.files.iter().filter_map(|f| f["id"].as_i64()).max();
        let id = 1 + known.unwrap_or(0).max(self.last_file).max(10);
        self.last_file = id;
        let size = std::fs::metadata(path).map_or(4, |m| m.len());
        let mut download = format!("d{id}");
        match how {
            How::Fetched => self.row(number, "grabbed", &download, json!({})),
            How::Loaded(d) => download = d.into(),
            How::ByHand | How::Manual => {}
        }
        let data = json!({"importedPath": path, "size": size.to_string()});
        match how {
            How::Fetched | How::Loaded(_) => {
                self.row(number, "downloadFolderImported", &download, data);
            }
            How::Manual => self.row(number, "downloadFolderImported", "", data),
            How::ByHand => {}
        }
        let owner = self.owner(number);
        let mut f = json!({"id": id, "path": path, "size": size, "dateAdded": WHEN});
        f[owner] = json!(number);
        let up = |n: usize| {
            let dir = std::path::Path::new(path).ancestors().nth(n).unwrap();
            json!(dir.to_str().unwrap())
        };
        if owner == "movieId" {
            self.movies.get_mut(&number).unwrap()["path"] = up(1);
        } else {
            f["seasonNumber"] = json!(parts[0].0);
            self.series.get_mut(&number).unwrap()["path"] = up(2);
            for (s, n) in parts {
                let known = self.episodes.values().find(|e| {
                    e["seriesId"] == number && e["seasonNumber"] == *s && e["episodeNumber"] == *n
                });
                let e = known.map_or(1000 + self.episodes.len() as i64, |e| {
                    e["id"].as_i64().unwrap()
                });
                let x = self.episodes.entry(e).or_insert_with(|| {
                    json!({"id": e, "seriesId": number, "seasonNumber": s, "episodeNumber": n, "monitored": true})
                });
                x["hasFile"] = json!(true);
                x["episodeFileId"] = json!(id);
            }
        }
        self.files.push(f);
        id
    }

    /// The entry as the service shows it.
    fn shown(&self, x: &Value) -> Value {
        let mut x = x.clone();
        let id = x["id"].clone();
        let film = self.movies.contains_key(&id.as_i64().unwrap());
        if x["added"].is_null() {
            x["added"] = json!(format!("2026-01-01T00:00:{:02}Z", self.setup));
        }
        if x["path"].is_null() {
            x["path"] = json!(format!("/media/{id}"));
        }
        if film {
            let has = x["hasFile"] == true || self.files.iter().any(|f| f["movieId"] == id);
            x["hasFile"] = json!(has);
        } else {
            let with = |e: &&Value| e["seriesId"] == id && e["hasFile"] == true;
            let n = self.episodes.values().filter(with).count();
            x["statistics"] = json!({"episodeFileCount": n});
        }
        if let Some(fixed) = &self.entry {
            for (k, v) in fixed.as_object().unwrap() {
                x[k] = v.clone();
            }
        }
        x
    }

    /// The files of one folder of the disk; `None`: a service without a disk behind it.
    fn lies_in(&self, dir: &str) -> Option<Vec<Value>> {
        let here = match &self.mount {
            Some((from, to)) => dir.replacen(from, to, 1),
            None => dir.to_owned(),
        };
        let l = std::fs::read_dir(here).ok()?.map(|e| {
            let e = e.unwrap();
            let name = e.file_name().into_string().unwrap();
            let m = std::fs::metadata(e.path()).unwrap();
            json!({"type": "file", "name": name, "path": format!("{}/{name}", dir.trim_end_matches('/')), "size": m.len(), "lastModified": stamp(&m)})
        });
        Some(l.collect())
    }

    /// Takes a deleted file from the disk.
    fn wipe(&self, f: &Value) {
        let path = f["path"].as_str().unwrap().to_owned();
        if let Some(instead) = &self.on_delete {
            return instead(&path);
        }
        let late = self.late;
        let wipe = move || {
            if late {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            let _ = std::fs::remove_file(path);
        };
        if late {
            std::thread::spawn(wipe);
        } else {
            wipe();
        }
    }

    /// (status, body) of one call below `/api/v3`.
    fn answer(
        &mut self,
        m: Method,
        path: &str,
        q: &BTreeMap<String, String>,
        b: &Value,
    ) -> (u16, Value) {
        let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
        let one = seg.get(1).and_then(|s| s.parse::<i64>().ok());
        if m != Method::Get && b["name"] != "RefreshMonitoredDownloads" {
            let what = b["name"]
                .as_str()
                .map(|n| format!(" {n}"))
                .unwrap_or_default();
            self.changes.push(format!("{} {path}{what}", m.as_str()));
        }
        let page = |rows: &[Value]| {
            let n = |k: &str, d: usize| q.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
            let (p, size) = (n("page", 1), n("pageSize", 10));
            let part: Vec<&Value> = rows.iter().skip((p - 1) * size).take(size).collect();
            json!({"page": p, "pageSize": size, "totalRecords": rows.len(), "records": part})
        };
        let wanted = |field: &str, all: &BTreeMap<i64, Value>| {
            let want = q.get(field).and_then(|v| v.parse::<i64>().ok());
            json!(
                all.values()
                    .filter(|x| want.is_none_or(|w| x[field] == w))
                    .collect::<Vec<_>>()
            )
        };
        match (m, seg[0], one) {
            (Method::Get, "system", _) => (
                200,
                json!({"appName": self.app.unwrap_or("Radarr"), "version": "7.1.2.11103"}),
            ),
            (Method::Get, "tag", _) => {
                let l = self.tags.iter().enumerate();
                let l: Vec<Value> = l.map(|(i, t)| json!({"id": i + 1, "label": t})).collect();
                (200, json!(l))
            }
            (Method::Post, "tag", _) => {
                let label = b["label"].as_str().unwrap().to_owned();
                assert!(!self.tags.contains(&label), "made twice: {label}");
                self.tags.push(label);
                (201, json!({"id": self.tags.len()}))
            }
            // Only what the body names changes, as in the real services.
            (Method::Put, kind @ ("movie" | "series"), None) if seg.get(1) == Some(&"editor") => {
                let (all, ids) = if kind == "movie" {
                    (&mut self.movies, "movieIds")
                } else {
                    (&mut self.series, "seriesIds")
                };
                assert_eq!(b.as_object().unwrap().len(), 3, "{b}");
                for id in b[ids].as_array().unwrap() {
                    let x = all.get_mut(&id.as_i64().unwrap()).unwrap();
                    let mut worn = x["tags"].as_array().cloned().unwrap_or_default();
                    for t in b["tags"].as_array().unwrap() {
                        worn.retain(|w| w != t);
                        if b["applyTags"] == "add" {
                            worn.push(t.clone());
                        } else {
                            assert_eq!(b["applyTags"], "remove");
                        }
                    }
                    x["tags"] = json!(worn);
                }
                (202, json!([]))
            }
            (Method::Get, "qualityprofile", _) => (200, json!([{"id": 4, "name": "HD"}])),
            (Method::Get, "rootfolder" | "diskspace", _) => {
                let l = self.root_folders.clone();
                let l = l.unwrap_or_else(|| {
                    let all = self.movies.values().chain(self.series.values());
                    let up = |x: &Value| {
                        let of = x["path"].as_str().and_then(|p| p.rsplit_once('/'));
                        of.map_or("/media", |(up, _)| up).to_owned()
                    };
                    let l: std::collections::BTreeSet<String> = all.map(up).collect();
                    if l.is_empty() {
                        vec!["/media".into()]
                    } else {
                        l.into_iter().collect()
                    }
                });
                let (free, total) = self.space.unzip();
                if seg[0] == "diskspace" {
                    let row = |p: &String| json!({"path": p, "label": "", "freeSpace": free, "totalSpace": total});
                    let l = if total.is_some() { l } else { Vec::new() };
                    return (200, json!(l.iter().map(row).collect::<Vec<_>>()));
                }
                let row =
                    |(i, p): (usize, &String)| json!({"id": i + 1, "path": p, "freeSpace": free});
                (
                    200,
                    json!(l.iter().enumerate().map(row).collect::<Vec<_>>()),
                )
            }
            // What lies in one folder, as the real services show it to a person who picks one.
            (Method::Get, "filesystem", _) => match self.lies_in(&q["path"]) {
                Some(l) => (200, json!({"directories": [], "files": l})),
                None => (404, json!({"message": "NotFound"})),
            },
            (Method::Get, "languageprofile", _) => (200, json!([])),
            (Method::Get, "queue", _)
                if self
                    .queue_ends_at
                    .is_some_and(|n| q["page"].parse::<usize>().unwrap() >= n) =>
            {
                (500, json!({}))
            }
            (Method::Get, "queue", _) => (200, page(&self.queue)),
            (Method::Get, "history", _) if seg.len() == 2 => {
                let (_, of) = q.first_key_value().unwrap();
                let owner = if seg[1] == "movie" {
                    "movieId"
                } else {
                    "seriesId"
                };
                assert!(q.contains_key(owner));
                let of: i64 = of.parse().unwrap();
                let mine = |h: &&Value| h[owner] == of;
                (
                    200,
                    json!(self.history.iter().filter(mine).collect::<Vec<_>>()),
                )
            }
            (Method::Get, "history", _) => {
                let mut l = self.history.clone();
                l.sort_by_key(|h| std::cmp::Reverse(h["id"].as_i64()));
                (200, page(&l))
            }
            (Method::Get, "command", _) => (200, json!(self.commands)),
            (Method::Get, "release", _) => {
                let of = match q.get("movieId") {
                    Some(film) => format!("film {film}"),
                    None => format!("show {} season {}", q["seriesId"], q["seasonNumber"]),
                };
                self.searched_by_hand.push(of);
                (200, json!(self.releases))
            }
            (Method::Get, "extrafile", _) => match &self.extras {
                Some(l) => {
                    let of: i64 = q["movieId"].parse().unwrap();
                    let mine = |x: &&Value| x["movieId"] == of;
                    (200, json!(l.iter().filter(mine).collect::<Vec<_>>()))
                }
                None => (404, json!({"message": "NotFound"})),
            },
            (Method::Get, "parse", _) if !self.no_parse => {
                assert!(q.contains_key("title"), "it asks for one");
                // As 4.0.20 does: `customFormatScore` always, and without a reading nothing else but the title.
                let whole = |mut v: Value| {
                    if v["title"] == "x" {
                        v["title"] = json!(q["title"]);
                        v["customFormatScore"] = json!(0);
                    }
                    // Both are always there.
                    if let Some(Value::Object(info)) = v.get_mut("parsedEpisodeInfo") {
                        for k in ["special", "isPossibleSpecialEpisode"] {
                            info.entry(k).or_insert(json!(false));
                        }
                    }
                    v
                };
                if let Some(read) = &self.on_parse {
                    let (status, v) = read(&q["path"]);
                    return (status, whole(v));
                }
                // It reads its own files, whatever a test says of the others.
                let own = self.files.iter().find(|f| f["path"] == q["path"]);
                let info = if let Some(f) = own {
                    json!({"seasonNumber": f["seasonNumber"], "episodeNumbers": [1], "absoluteEpisodeNumbers": [], "fullSeason": false})
                } else {
                    self.parses.unwrap_or(parsed)(&q["path"])
                };
                let mut v = json!({"title": "x"});
                if !info.is_null() {
                    v["parsedEpisodeInfo"] = info;
                }
                (200, whole(v))
            }
            // One download goes with all its rows.
            (Method::Delete, "queue", Some(id)) => {
                assert_eq!(q["removeFromClient"], "true");
                let of = self.queue.iter().find(|x| x["id"] == id).cloned();
                let Some(of) = of else {
                    return (404, json!({"message": "NotFound"}));
                };
                if !self.clings {
                    self.queue
                        .retain(|x| x["id"] != id && x["downloadId"] != of["downloadId"]);
                }
                (200, json!({}))
            }
            (Method::Get, "moviefile" | "episodefile", Some(id)) => {
                let f = self.files.iter().find(|f| f["id"] == id);
                f.map_or((404, json!({"message": "NotFound"})), |f| (200, f.clone()))
            }
            (Method::Get, "moviefile" | "episodefile", _) if self.file_list.is_some() => {
                (200, self.file_list.clone().unwrap())
            }
            (Method::Get, "moviefile" | "episodefile", _) => {
                let (owner, of) = q.first_key_value().unwrap();
                assert_eq!(owner == "movieId", seg[0] == "moviefile");
                let of: i64 = of.parse().unwrap();
                let mine = |f: &&Value| f[owner] == of;
                (
                    200,
                    json!(self.files.iter().filter(mine).collect::<Vec<_>>()),
                )
            }
            (Method::Delete, "moviefile" | "episodefile", Some(id)) => {
                let owner = if seg[0] == "moviefile" {
                    "movieId"
                } else {
                    "seriesId"
                };
                let Some(at) = self
                    .files
                    .iter()
                    .position(|f| f["id"] == id && !f[owner].is_null())
                else {
                    return (404, json!({"message": "NotFound"}));
                };
                let f = self.files.remove(at);
                self.wipe(&f);
                for e in self
                    .episodes
                    .values_mut()
                    .filter(|e| e["episodeFileId"] == id)
                {
                    e["hasFile"] = json!(false);
                    e["episodeFileId"] = json!(0);
                }
                self.down = self.dies;
                (200, json!({}))
            }
            (Method::Get, "movie" | "series", Some(_)) if self.one.is_some() => {
                self.one.clone().unwrap()
            }
            (Method::Get, "episode", _) => {
                let sid = q["seriesId"].parse::<i64>().unwrap();
                let l: Vec<_> = self
                    .episodes
                    .values()
                    .filter(|e| e["seriesId"] == sid)
                    .collect();
                (200, json!(l))
            }
            (Method::Put, "episode", _) => {
                for id in b["episodeIds"].as_array().unwrap() {
                    self.episodes.get_mut(&id.as_i64().unwrap()).unwrap()["monitored"] =
                        b["monitored"].clone();
                }
                (202, json!({}))
            }
            (Method::Post, "command", _) => (201, json!({"id": 1})),
            (Method::Get, "series", None) if seg.len() == 2 => (
                200,
                json!([{"seasons": [{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 2, "monitored": true}]}]),
            ),
            (Method::Get, "movie", None) => (200, wanted("tmdbId", &self.movies)),
            (Method::Get, "series", None) => (200, wanted("tvdbId", &self.series)),
            (Method::Post, kind, None) => {
                let field = if kind == "movie" { "tmdbId" } else { "tvdbId" };
                let all = if kind == "movie" {
                    &self.movies
                } else {
                    &self.series
                };
                if all.values().any(|x| x[field] == b[field]) {
                    return (
                        400,
                        json!([{"errorMessage": "This title has already been added"}]),
                    );
                }
                let mut x = b.clone();
                x["hasFile"] = json!(false);
                let id = self.add(kind, x);
                (201, json!({"id": id}))
            }
            (m, kind, Some(id)) => {
                let all = if kind == "movie" {
                    &mut self.movies
                } else {
                    &mut self.series
                };
                let Some(x) = all.get_mut(&id) else {
                    return match (m, kind) {
                        (Method::Delete, "series") => no_rows(1, 0),
                        _ => (404, json!({"message": "NotFound"})),
                    };
                };
                match m {
                    Method::Put => {
                        let was = std::mem::replace(x, b.clone());
                        // What the service works out by itself is not taken from the caller.
                        for k in ["hasFile", "statistics", "added", "path"] {
                            match was.get(k) {
                                Some(v) => x[k] = v.clone(),
                                None => drop(x.as_object_mut().unwrap().remove(k)),
                            }
                        }
                        let x = x.clone();
                        return (202, self.shown(&x));
                    }
                    // Nothing may ever take a whole entry with its folder.
                    Method::Delete => {
                        panic!("DELETE /{kind}/{id}");
                    }
                    _ => {}
                }
                let x = x.clone();
                (200, self.shown(&x))
            }
            _ => (404, json!({"message": "NotFound"})),
        }
    }
}

/// When the file was written, as Radarr and Sonarr spell it.
fn stamp(m: &std::fs::Metadata) -> String {
    let at = m.modified().unwrap().duration_since(std::time::UNIX_EPOCH);
    let at = at.unwrap().as_secs() as i64;
    let (mut y, mut left) = (1970, at / 86_400);
    let long = |y: i64| {
        if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
            366
        } else {
            365
        }
    };
    while left >= long(y) {
        left -= long(y);
        y += 1;
    }
    let mut m = 1;
    for d in [31, long(y) - 337, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if left < d {
            break;
        }
        left -= d;
        m += 1;
    }
    let (h, min, sec) = (at / 3600 % 24, at / 60 % 60, at % 60);
    format!("{y}-{m:02}-{:02}T{h:02}:{min:02}:{sec:02}Z", left + 1)
}

/// The real Sonarr (4.0.20) says 500, not 404, when it is to delete what it does not have.
fn no_rows(wanted: usize, got: usize) -> (u16, Value) {
    let m = format!("Expected query to return {wanted} rows but returned {got}");
    (500, json!({"message": m}))
}

/// Both ways of deleting files released (this version keeps them shut).
const OPEN: Released = Released {
    after_watching: true,
    with_files: true,
    delete_title: true,
};

type Shared = Arc<Mutex<World>>;

struct Wire(Shared);
impl HttpTransport for Wire {
    async fn send(&self, r: HttpRequest) -> Result<HttpResponse, ErrorKind> {
        // Two calls under way at once really overlap.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let gone = || ErrorKind::Transport(TransportReason::Other("connection reset".into()));
        let body: Value = r
            .body
            .as_deref()
            .map_or(Value::Null, |b| serde_json::from_slice(b).unwrap());
        let path = r.url.path().trim_start_matches("/api/v3").to_owned();
        let q = r.url.query_pairs().into_owned().collect();
        let adds = r.method == Method::Post && path == "/movie";
        if adds {
            {
                let mut w = self.0.lock().unwrap();
                w.adding.0 += 1;
                w.adding.1 = w.adding.1.max(w.adding.0);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.0.lock().unwrap().adding.0 -= 1;
        }
        if path == "/queue" {
            let f = self.0.lock().unwrap().during_queue.take();
            if let Some(f) = f {
                tokio::task::spawn_blocking(f).await.unwrap();
            }
        }
        let together = self.0.lock().unwrap().together.clone();
        if let (Some(all), Method::Get, "/command") = (together, r.method, path.as_str()) {
            all.wait().await;
        }
        let (status, out, fault) = {
            let mut w = self.0.lock().unwrap();
            w.asked += 1;
            let get = r.method == Method::Get;
            if get {
                w.reads.push(path.clone());
            }
            let one = (path.starts_with("/movie/") || path.starts_with("/series/"))
                && !path.ends_with("/lookup");
            if w.down || (w.mute && get && one) {
                return Err(gone());
            }
            if r.header("X-Api-Key") != Some(w.key.as_str()) {
                w.refused += 1;
                return Ok(HttpResponse::new(401, r#"{"error":"Unauthorized"}"#));
            }
            if let Some((call, s)) = w.broken
                && call == format!("{} {path}", r.method.as_str())
            {
                return Ok(HttpResponse::new(s, r#"{"message":"made to fail"}"#));
            }
            let title = body["tmdbId"].as_i64().or(body["tvdbId"].as_i64());
            let fault = title
                .filter(|_| r.method == Method::Post)
                .and_then(|t| w.faults.get(&t).copied());
            if let Some(Fault::Status(s)) = fault {
                return Ok(HttpResponse::new(s, r#"{"message":"made to fail"}"#));
            }
            let (s, o) = w.answer(r.method, &path, &q, &body);
            if r.method == Method::Put
                && let Some(f) = w.after_quiet.take()
            {
                f(&mut w);
            }
            if r.method == Method::Delete
                && path.contains("file/")
                && let Some(f) = w.after_delete.take()
            {
                f(&mut w);
            }
            let fault =
                fault.or((w.lost_deletes && r.method == Method::Delete).then_some(Fault::Lost));
            (s, o, fault)
        };
        match fault {
            Some(Fault::Lost) => Err(gone()),
            Some(Fault::Hang) => std::future::pending().await,
            Some(Fault::Slow) => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Ok(HttpResponse::new(status, out.to_string()))
            }
            _ => Ok(HttpResponse::new(status, out.to_string())),
        }
    }
}

struct Made(Shared);
impl ArrConnector for Made {
    fn connect(&self, s: &ArrService, key: &str) -> Result<Box<dyn ArrApi>, ArrError> {
        let other = self.0.lock().unwrap().at.get(&s.url).cloned();
        let world = other.unwrap_or_else(|| Arc::clone(&self.0));
        let (t, base) = (Wire(world), Url::parse(&s.url).unwrap());
        Ok(match s.kind {
            ArrKind::Radarr => Box::new(RadarrClient::new(t, base, key)),
            ArrKind::Sonarr => Box::new(SonarrClient::new(t, base, key)),
        })
    }
}

struct NoSink;
impl EventSink for NoSink {
    fn emit(&self, _: Event) {}
}

struct Rig {
    store: Store,
    svc: Requests,
    world: Shared,
    now: Arc<Mutex<i64>>,
    admin: Actor,
}

fn use_cases(store: &Store, world: &Shared, now: &Arc<Mutex<i64>>) -> Requests {
    bare(store, world, now).with_released(OPEN)
}

/// The use cases as a server builds them.
fn bare(store: &Store, world: &Shared, now: &Arc<Mutex<i64>>) -> Requests {
    with_settings(store, world, now, Arc::new(store.clone()))
}

fn with_settings(
    store: &Store,
    world: &Shared,
    now: &Arc<Mutex<i64>>,
    settings: Arc<dyn SettingRepo>,
) -> Requests {
    let clock = Arc::clone(now);
    let s = || Arc::new(store.clone());
    Requests::new(RequestsConfig {
        repo: s(),
        arr: s(),
        avail: s(),
        settings,
        users: s(),
        sink: Arc::new(NoSink),
        clock: Arc::new(move || *clock.lock().unwrap()),
        seal: Seal::new(b"test-master-key"),
        connector: Arc::new(Made(Arc::clone(world))),
        discover: None,
    })
    .with_cleanup(s())
    .with_delete_asks(s())
}

fn input(kind: ArrKind, is_4k: bool, key: &str) -> ArrInput {
    ArrInput {
        kind,
        name: format!("{kind:?}"),
        url: "http://192.168.1.5:7878".into(),
        api_key: Some(key.into()),
        profile_id: None,
        root_folder: None,
        is_4k,
        is_default: true,
        tags: vec![],
        series_type: None,
        minimum_availability: None,
        extras: Default::default(),
    }
}

fn rig() -> Rig {
    let world = Shared::default();
    world.lock().unwrap().key = KEY.into();
    let (store, now) = (Store::new(), Arc::new(Mutex::new(1_000_000_000)));
    let r = Rig {
        svc: use_cases(&store, &world, &now),
        store,
        world,
        now,
        admin: Actor {
            id: Id::from_bytes([1; 16]),
            admin: true,
        },
    };
    for k in [ArrKind::Radarr, ArrKind::Sonarr] {
        r.svc.arr_create(&r.admin, input(k, false, KEY)).unwrap();
    }
    r
}

impl Rig {
    fn approved(&self, n: NewRequest) -> Request {
        let q = self.svc.create(&self.admin, n).unwrap();
        if q.state == RequestState::Pending {
            return self.svc.approve(&self.admin, q.id).unwrap();
        }
        q
    }
    fn film(&self, tmdb: i64) -> Request {
        self.approved(NewRequest {
            kind: Some(RequestKind::Movie),
            tmdb_id: tmdb,
            title: format!("Film {tmdb}"),
            ..Default::default()
        })
    }
    /// How often one title was read by its number.
    fn titles_read(&self) -> usize {
        let w = self.world.lock().unwrap();
        let one = |p: &&String| p.starts_with("/movie/") || p.starts_with("/series/");
        w.reads.iter().filter(one).count()
    }
    /// Film 603 in one of the versions.
    fn film_in(&self, is_4k: bool) -> Request {
        self.approved(NewRequest {
            kind: Some(RequestKind::Movie),
            tmdb_id: 603,
            is_4k,
            title: "Film 603".into(),
            ..Default::default()
        })
    }
    fn show(&self, seasons: &[(u32, u32)]) -> Request {
        self.approved(NewRequest {
            kind: Some(RequestKind::Tv),
            tmdb_id: 95_396,
            tvdb_id: Some(371_980),
            title: "Show".into(),
            seasons: seasons.to_vec(),
            ..Default::default()
        })
    }
    fn get(&self, id: Id) -> Request {
        self.svc.get(&self.admin, id).unwrap()
    }
    fn state(&self, id: Id) -> RequestState {
        self.get(id).state
    }
    fn later(&self, ms: i64) {
        *self.now.lock().unwrap() += ms;
    }
    async fn round(&self) {
        self.svc.dispatch_approved().await.unwrap();
    }
    fn changes(&self) -> Vec<String> {
        self.world.lock().unwrap().changes.clone()
    }
    fn count(&self, what: &str) -> usize {
        self.changes().iter().filter(|c| *c == what).count()
    }
    fn service(&self, kind: ArrKind) -> Id {
        let all = self.svc.arr_list(&self.admin).unwrap();
        all.iter()
            .find(|s| s.kind == kind)
            .unwrap()
            .id
            .parse()
            .unwrap()
    }
    /// A film of the library with one file per picture width.
    fn library_film(&self, tmdb: i64, widths: &[i64]) {
        let widths = widths.to_vec();
        self.store
            .db()
            .write_blocking(move |tx| {
                let c = tx.conn();
                let p = |n: u8| vec![n; 16];
                let new = || Id::from_bytes(rand::random()).as_bytes().to_vec();
                let (item, name) = (new(), format!("film-{tmdb}"));
                c.execute("INSERT OR IGNORE INTO library(id,name,kind,roots,created_at,state) VALUES (?1,'L','movies','[]',0,'idle')", rusqlite::params![p(200)]).unwrap();
                c.execute("INSERT OR IGNORE INTO dir(id,library_id,path,seen_at) VALUES (?1,?2,'/d',0)", rusqlite::params![p(201), p(200)]).unwrap();
                c.execute("INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,confidence,added_at,modified_at) VALUES (?1,?2,'movie',?3,?3,?3,?3,'high',0,0)", rusqlite::params![item, p(200), name]).unwrap();
                c.execute("INSERT INTO provider_ref(item_id,provider,external_id) VALUES (?1,'tmdb',?2)", rusqlite::params![item, tmdb.to_string()]).unwrap();
                for w in &widths {
                    let f = new();
                    c.execute("INSERT INTO file(id,dir_id,name,size,mtime_ns,kind,item_id) VALUES (?1,?2,?3,1,1,'video',?4)", rusqlite::params![f, p(201), format!("{name}-{w}"), item]).unwrap();
                    c.execute("INSERT INTO media_stream(file_id,idx,kind,width,height) VALUES (?1,0,'video',?2,800)", rusqlite::params![f, w]).unwrap();
                }
                Ok(())
            })
            .unwrap();
    }
}

// ---- the answer gets lost, the service is away ----

#[tokio::test]
async fn an_add_whose_answer_is_lost_is_found_again_and_not_made_twice() {
    let r = rig();
    let (a, b) = (r.film(603), r.show(&[(1, 2)]));
    r.world.lock().unwrap().faults = [(603, Fault::Lost), (371_980, Fault::Lost)].into();
    r.round().await;
    for q in [a.id, b.id] {
        assert_eq!(r.state(q), RequestState::Approved);
        let note = r.get(q).error.unwrap();
        assert!(note.contains("nicht erreichbar"));
        // Seen with the real services: `(Transport(Other("error sending request")))` behind the sentence.
        assert!(!note.contains("Transport("), "{note}");
    }
    r.later(31_000);
    r.round().await;
    for q in [a.id, b.id] {
        assert_eq!(
            (r.state(q), r.get(q).error),
            (RequestState::Processing, None)
        );
    }
    let w = r.world.lock().unwrap();
    assert_eq!((w.movies.len(), w.series.len()), (1, 1));
}

#[tokio::test]
async fn a_restart_in_the_middle_of_a_send_neither_loses_nor_doubles_the_title() {
    let r = rig();
    let a = r.film(603);
    r.world.lock().unwrap().faults = [(603, Fault::Hang)].into();
    let svc = r.svc.clone();
    let send = tokio::spawn(async move { svc.dispatch(a.id).await });
    while r.world.lock().unwrap().movies.is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    send.abort();
    let _ = send.await;
    let again = use_cases(&r.store, &r.world, &r.now);
    assert_eq!(again.dispatch_approved().await.unwrap(), 1);
    assert_eq!(r.state(a.id), RequestState::Processing);
    assert_eq!(r.world.lock().unwrap().movies.len(), 1);
}

#[tokio::test]
async fn a_service_that_was_away_gets_everything_once_it_is_back() {
    let r = rig();
    let ids: Vec<Id> = (1..=3).map(|n| r.film(n).id).collect();
    r.world.lock().unwrap().down = true;
    r.round().await;
    assert!(ids.iter().all(|q| r.state(*q) == RequestState::Approved));
    r.world.lock().unwrap().down = false;
    r.later(31_000);
    r.round().await;
    assert!(ids.iter().all(|q| r.state(*q) == RequestState::Processing));
    assert_eq!(r.count("POST /movie"), 3);
}

// The admin tests the connection and reads "connected": what waits goes out with the next round, not minutes later.
#[tokio::test]
async fn a_good_connection_test_ends_the_wait() {
    let r = rig();
    let q = r.film(603);
    r.world.lock().unwrap().down = true;
    for _ in 0..6 {
        r.round().await;
        r.later(600_000);
    }
    r.round().await;
    r.world.lock().unwrap().down = false;
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Approved, "still waiting");
    r.svc
        .arr_probe_saved(&r.admin, r.service(ArrKind::Radarr))
        .await
        .unwrap();
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Processing);
}

// Radarr and Sonarr answer the same routes: a mixed-up port must not read "connected". A fork with its own name may.
#[tokio::test]
async fn the_connection_test_names_the_service_that_answers_instead() {
    let r = rig();
    let test = |k| r.svc.arr_probe_saved(&r.admin, r.service(k));
    let said = |e: EngineError| match e {
        EngineError::Invalid { message, .. } => message,
        e => panic!("{e:?}"),
    };
    r.world.lock().unwrap().app = Some("Sonarr");
    assert_eq!(
        said(test(ArrKind::Radarr).await.unwrap_err()),
        "Unter dieser Adresse antwortet Sonarr, nicht Radarr."
    );
    test(ArrKind::Sonarr).await.unwrap();
    r.world.lock().unwrap().app = Some("Radarr");
    assert_eq!(
        said(test(ArrKind::Sonarr).await.unwrap_err()),
        "Unter dieser Adresse antwortet Radarr, nicht Sonarr."
    );
    r.world.lock().unwrap().app = Some("A fork");
    test(ArrKind::Radarr).await.unwrap();
}

// The master key was lost: the saved key is no use, the request waits for a new one.
#[tokio::test]
async fn requests_wait_while_the_saved_key_can_not_be_read() {
    let r = rig();
    let q = r.film(603);
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute("UPDATE arr_service SET api_key_enc = x'00'", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    r.round().await;
    let held = r.get(q.id);
    assert_eq!(held.state, RequestState::Approved);
    assert!(
        held.error
            .unwrap()
            .contains("Schlüssel lässt sich nicht lesen")
    );
    let id = r.service(ArrKind::Radarr);
    r.svc
        .arr_update(&r.admin, id, input(ArrKind::Radarr, false, KEY))
        .unwrap();
    r.round().await;
    assert_eq!(r.state(q.id), RequestState::Processing);
}

// A wrong key is the connection's fault: nothing has to be sent again by hand once it is right.
#[tokio::test]
async fn requests_wait_while_the_key_is_wrong_and_go_out_with_the_right_one() {
    let r = rig();
    r.world.lock().unwrap().key = "another-key-987654321".into();
    let a = r.film(603);
    r.round().await;
    let held = r.get(a.id);
    assert_eq!(held.state, RequestState::Approved, "{:?}", held.error);
    let note = held.error.unwrap();
    assert!(note.contains("Schlüssel") && !note.contains(KEY), "{note}");
    // The settings say what is wrong, without the key.
    let id = r.service(ArrKind::Radarr);
    let e = r.svc.arr_probe_saved(&r.admin, id).await.unwrap_err();
    assert!(
        e.to_string().contains("Der API-Schlüssel stimmt nicht."),
        "{e}"
    );
    assert!(!e.to_string().contains(KEY));
    // The right key: the next round sends it, whatever the wait was.
    r.svc
        .arr_update(
            &r.admin,
            id,
            input(ArrKind::Radarr, false, "another-key-987654321"),
        )
        .unwrap();
    r.round().await;
    assert_eq!(
        (r.state(a.id), r.get(a.id).error),
        (RequestState::Processing, None)
    );
}

// Many wait for the key: one look per round while it is wrong, then one title after the other, each once.
#[tokio::test]
async fn everything_that_waited_for_the_key_goes_out_one_by_one() {
    let r = rig();
    r.world.lock().unwrap().key = "another-key-987654321".into();
    let ids: Vec<Id> = (1..=6).map(|n| r.film(n).id).collect();
    for n in 1..=3 {
        r.round().await;
        assert_eq!(r.world.lock().unwrap().refused, n);
        r.later(600_000);
    }
    for q in &ids {
        let q = r.get(*q);
        assert_eq!(q.state, RequestState::Approved);
        assert_eq!(q.error.as_deref(), Some("Der API-Schlüssel stimmt nicht."));
    }
    r.svc
        .arr_update(
            &r.admin,
            r.service(ArrKind::Radarr),
            input(ArrKind::Radarr, false, "another-key-987654321"),
        )
        .unwrap();
    r.round().await;
    r.round().await;
    assert!(ids.iter().all(|q| r.state(*q) == RequestState::Processing));
    assert_eq!(r.count("POST /movie"), 6);
    assert_eq!(r.count("POST /command MoviesSearch"), 0);
    assert_eq!(r.world.lock().unwrap().adding.1, 1);
}

// Radarr is well, only this title fails there every time (its own metadata server has a problem with it).
#[tokio::test]
async fn a_title_the_service_chokes_on_does_not_hold_up_the_others() {
    let r = rig();
    let bad = r.film(1);
    r.world.lock().unwrap().faults = [(1, Fault::Status(503))].into();
    let old = r.film(2);
    for _ in 0..6 {
        r.round().await;
        r.later(31_000);
    }
    assert_eq!(
        r.state(old.id),
        RequestState::Processing,
        "the one behind it"
    );
    let new = r.film(3);
    r.round().await;
    assert_eq!(r.state(new.id), RequestState::Processing, "a later one");
    let held = r.get(bad.id);
    assert_eq!(held.state, RequestState::Approved);
    assert!(held.error.unwrap().contains("503"));
    r.world.lock().unwrap().faults.clear();
    r.later(600_000);
    r.round().await;
    assert_eq!(r.state(bad.id), RequestState::Processing);
}

// ---- twice ----

#[tokio::test(flavor = "multi_thread")]
async fn two_approvals_and_a_round_at_once_add_the_title_once() {
    let r = rig();
    let q = r.film(603);
    let (one, two) = (r.svc.clone(), r.svc.clone());
    one.send_soon(&q);
    two.send_soon(&q);
    let (a, b, c) = tokio::join!(
        r.svc.dispatch_approved(),
        r.svc.dispatch(q.id),
        r.svc.dispatch(q.id)
    );
    a.unwrap();
    for x in [b, c] {
        assert_eq!(x.unwrap().state, RequestState::Processing);
    }
    assert_eq!(r.count("POST /movie"), 1);
    assert_eq!(r.count("POST /command MoviesSearch"), 0);
}

#[tokio::test]
async fn a_4k_and_a_plain_request_go_to_their_own_radarr() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let hd = r.film(603);
    let uhd = r.approved(NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        is_4k: true,
        title: "Film 603".into(),
        ..Default::default()
    });
    r.round().await;
    let (hd, uhd) = (r.get(hd.id), r.get(uhd.id));
    assert_eq!(
        (hd.state, uhd.state),
        (RequestState::Processing, RequestState::Processing)
    );
    assert_ne!(hd.arr_service_id, uhd.arr_service_id);
}

// Seerr counts a 4K file for 4K alone as soon as a 4K server is set up (`enable4kMovie` in its scanner).
#[tokio::test]
async fn with_a_4k_radarr_a_4k_file_is_not_the_hd_version() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    r.library_film(603, &[3840]);
    let hd = r.film(603);
    assert_eq!(hd.state, RequestState::Approved);
    r.round().await;
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(hd.id), RequestState::Processing);
    assert_eq!(r.count("POST /movie"), 1);
    // A webhook does not say which of the two Radarrs imported it.
    assert_eq!(r.svc.hook_movie_imported(603).unwrap(), 0);
    set_width(&r, 1920);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(hd.id), RequestState::Available);
}

// Seerr's Radarr scan goes by the server that has the file, not by its picture.
#[tokio::test]
async fn what_its_own_radarr_brought_fulfils_a_request_whatever_the_picture() {
    for (is_4k, width) in [(false, 3840), (true, 1920)] {
        let r = rig();
        r.svc
            .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
            .unwrap();
        let q = r.film_in(is_4k);
        r.round().await;
        let number = r.get(q.id).arr_id.unwrap();
        // The other version is in the library, this Radarr has nothing yet.
        r.library_film(603, &[width]);
        r.svc.poll_queue().await.unwrap();
        r.svc.evaluate_open().unwrap();
        assert_eq!(r.state(q.id), RequestState::Processing, "4K: {is_4k}");
        r.world.lock().unwrap().movies.get_mut(&number).unwrap()["hasFile"] = json!(true);
        r.later(600_000);
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.state(q.id), RequestState::Available, "4K: {is_4k}");
    }
}

#[tokio::test]
async fn what_its_own_radarr_brought_waits_for_the_library() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let q = r.film(603);
    r.round().await;
    for m in r.world.lock().unwrap().movies.values_mut() {
        m["hasFile"] = json!(true);
    }
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
}

#[tokio::test]
async fn what_its_own_sonarr_brought_fulfils_season_by_season() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Sonarr, true, KEY))
        .unwrap();
    let q = r.show(&[(1, 1), (2, 1)]);
    r.round().await;
    let d = arr_delete::Disk::new(&r);
    d.show(&r, &[1, 2]);
    set_width(&r, 3840);
    let has = |season: i64, n: i64| {
        let mut w = r.world.lock().unwrap();
        for show in w.series.values_mut() {
            for s in show["seasons"].as_array_mut().unwrap() {
                if s["seasonNumber"] == season {
                    s["statistics"] = json!({"episodeFileCount": n});
                }
            }
        }
    };
    let states = || -> Vec<RequestState> { r.get(q.id).seasons.iter().map(|s| s.state).collect() };
    has(1, 1);
    has(2, 0);
    r.svc.poll_queue().await.unwrap();
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::PartiallyAvailable);
    assert_eq!(states()[0], RequestState::Available);
    assert_eq!(states()[1], RequestState::Processing);
    has(2, 1);
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
}

#[tokio::test]
async fn an_hour_later_what_its_own_radarr_brought_is_still_there() {
    for (is_4k, width) in [(false, 3840), (true, 1920)] {
        let r = rig();
        r.svc
            .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
            .unwrap();
        let q = r.film_in(is_4k);
        r.round().await;
        r.library_film(603, &[width]);
        for m in r.world.lock().unwrap().movies.values_mut() {
            m["hasFile"] = json!(true);
        }
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.state(q.id), RequestState::Available, "4K: {is_4k}");
        r.later(2 * 3_600_000);
        assert_eq!(r.film_in(is_4k).id, q.id, "4K: {is_4k}");
        // Only when the title has left the library is it open again.
        r.store
            .db()
            .write_blocking(|tx| {
                let c = tx.conn();
                c.execute("UPDATE file SET missing_since = 1", []).unwrap();
                Ok(())
            })
            .unwrap();
        assert_ne!(r.film_in(is_4k).id, q.id, "4K: {is_4k}");
    }
}

#[tokio::test]
async fn its_own_service_is_asked_for_files_only_now_and_then() {
    for two in [true, false] {
        let r = rig();
        if two {
            r.svc
                .arr_create(&r.admin, input(ArrKind::Sonarr, true, KEY))
                .unwrap();
        }
        // Two requests for one show, each partly or not at all in the library.
        let (a, b) = (r.show(&[(1, 2)]), r.show(&[(2, 2)]));
        assert_ne!(a.id, b.id);
        r.round().await;
        let d = arr_delete::Disk::new(&r);
        d.show(&r, &[1, 2]);
        set_width(&r, 3840);
        r.svc.evaluate_open().unwrap();
        r.world.lock().unwrap().reads.clear();
        for _ in 0..5 {
            r.svc.poll_queue().await.unwrap();
        }
        // Without a 4K service nothing is asked at all.
        assert_eq!(r.titles_read(), usize::from(two));
    }
}

#[tokio::test]
async fn a_service_that_hangs_on_a_title_does_not_hold_up_the_approved_ones() {
    let r = rig();
    for kind in [ArrKind::Radarr, ArrKind::Sonarr] {
        r.svc.arr_create(&r.admin, input(kind, true, KEY)).unwrap();
    }
    r.film(603);
    r.film(604);
    r.round().await;
    r.library_film(603, &[3840]);
    r.library_film(604, &[3840]);
    {
        let mut w = r.world.lock().unwrap();
        w.mute = true;
        w.reads.clear();
    }
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.titles_read(), 1, "one long wait, not one for each film");
    let (show, film) = (r.show(&[(1, 1)]), r.film(605));
    r.round().await;
    assert_eq!(r.state(show.id), RequestState::Processing);
    r.later(60_000);
    r.round().await;
    assert_eq!(r.state(film.id), RequestState::Processing);
    r.world.lock().unwrap().reads.clear();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.titles_read(), 0, "it has its rest");
}

#[tokio::test]
async fn a_title_the_service_hangs_on_lets_the_next_one_have_its_turn() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    // More of them than fit into the rest of the first one.
    let films = [603, 604, 605, 606, 607, 608, 609, 610];
    for n in films {
        r.film(n);
    }
    r.round().await;
    for n in films {
        r.library_film(n, &[3840]);
    }
    {
        let mut w = r.world.lock().unwrap();
        w.mute = true;
        w.reads.clear();
    }
    let asked = || {
        let w = r.world.lock().unwrap();
        let mut titles: Vec<String> = w.reads.clone();
        titles.retain(|p| p.starts_with("/movie/"));
        titles.sort();
        titles.dedup();
        titles.len()
    };
    for n in 1..=films.len() {
        r.svc.poll_queue().await.unwrap();
        assert_eq!(asked(), n, "round {n}");
        r.later(600_000);
    }
}

// The scan sees a file before it knows the picture: it may be the 4K one of the other Radarr.
#[tokio::test]
async fn a_request_that_was_sent_waits_until_the_file_is_read() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let q = r.film(603);
    r.round().await;
    r.library_film(603, &[1920]);
    let kind = |k: &'static str| {
        r.store
            .db()
            .write_blocking(move |tx| {
                let c = tx.conn();
                c.execute("UPDATE media_stream SET kind = ?1", [k]).unwrap();
                Ok(())
            })
            .unwrap();
    };
    kind("audio");
    r.svc.evaluate_open().unwrap();
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
    kind("video");
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(q.id), RequestState::Available);
}

#[tokio::test]
async fn a_retry_never_goes_to_a_service_of_the_other_version() {
    for is_4k in [false, true] {
        let r = rig();
        if is_4k {
            r.svc
                .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
                .unwrap();
        }
        let q = r.film_in(is_4k);
        r.round().await;
        let old = r.get(q.id).arr_service_id.unwrap();
        // Somebody removes the film in Radarr, and an admin makes the connection one of the other version.
        r.world.lock().unwrap().movies.clear();
        r.later(700_000);
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.state(q.id), RequestState::Failed);
        r.svc
            .arr_update(&r.admin, old, input(ArrKind::Radarr, !is_4k, KEY))
            .unwrap();
        r.svc.retry(&r.admin, q.id).unwrap();
        r.round().await;
        assert_eq!(r.state(q.id), RequestState::Approved, "4K: {is_4k}");
        assert_eq!(r.count("POST /movie"), 1, "4K: {is_4k}");
        let which = if is_4k { "4K" } else { "HD" };
        let note = format!(
            "Es ist kein Radarr für {which} verbunden. Ein Admin muss es in den Einstellungen eintragen."
        );
        assert_eq!(r.get(q.id).error, Some(note));
        r.svc
            .arr_create(&r.admin, input(ArrKind::Radarr, is_4k, KEY))
            .unwrap();
        r.later(3_600_000);
        r.round().await;
        let q = r.get(q.id);
        assert_eq!(q.state, RequestState::Processing, "4K: {is_4k}");
        assert_ne!(q.arr_service_id, Some(old), "4K: {is_4k}");
    }
}

// During the first scan nothing is probed yet: what is here must not be loaded a second time.
#[tokio::test]
async fn with_a_4k_radarr_a_file_not_read_yet_is_hd_unless_a_name_says_4k() {
    for (library, dir, file, hd) in [
        ("Movies", "/films/Film (1999)", "Film.mkv", true),
        ("Movies", "/films/Film (1999)", "Film.1080p.mkv", true),
        ("Movies", "/films/24K Magic (2017)", "24K Magic.mkv", true),
        ("Movies", "/films/Film (1999)", "Film.2160p.mkv", false),
        ("Movies", "/films/Film (1999)", "Film.UHD.mkv", false),
        ("Movies", "/films4K/Film (1999)", "Film.mkv", false),
        ("Movies in 4K", "/films/Film (1999)", "Film.mkv", false),
        ("Movies", "/big/Film (1999)", "Film.mkv", false),
        ("Movies", "/bigger/Film (1999)", "Film.mkv", true),
    ] {
        let r = rig();
        let mut uhd = input(ArrKind::Radarr, true, KEY);
        uhd.root_folder = Some("/big/".into());
        r.svc.arr_create(&r.admin, uhd).unwrap();
        r.library_film(603, &[1920]);
        r.store
            .db()
            .write_blocking(move |tx| {
                let c = tx.conn();
                c.execute("DELETE FROM media_stream", []).unwrap();
                c.execute("UPDATE library SET name = ?1", [library])
                    .unwrap();
                c.execute("UPDATE dir SET path = ?1", [dir]).unwrap();
                c.execute("UPDATE file SET name = ?1", [file]).unwrap();
                Ok(())
            })
            .unwrap();
        let q = r.film(603);
        r.round().await;
        let here = r.state(q.id) == RequestState::Available;
        assert_eq!(here, hd, "{library}: {dir}/{file}");
        assert_eq!(r.count("POST /movie"), usize::from(!hd), "{dir}/{file}");
    }
}

#[tokio::test]
async fn what_a_4k_file_fulfilled_stays_so_when_a_4k_radarr_comes() {
    let r = rig();
    r.library_film(603, &[3840]);
    let hd = r.film(603);
    assert_eq!(hd.state, RequestState::Available);
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    r.later(2 * 3_600_000);
    r.svc.evaluate_open().unwrap();
    r.round().await;
    assert_eq!(r.state(hd.id), RequestState::Available);
    assert_eq!(r.count("POST /movie"), 0);
    let title = r.svc.title_status(RequestKind::Movie, 603).unwrap();
    assert!(title.in_library);
}

fn set_width(r: &Rig, width: i64) {
    r.store
        .db()
        .write_blocking(move |tx| {
            let c = tx.conn();
            c.execute("UPDATE media_stream SET width = ?1", [width])
                .unwrap();
            Ok(())
        })
        .unwrap();
}

// ---- the queue and the history ----

fn film_row(id: i64, tmdb: i64, download: &str) -> Value {
    json!({"id": 900 + id, "movieId": id, "downloadId": download, "size": 100.0, "sizeleft": 40.0, "status": "downloading", "movie": {"tmdbId": tmdb}})
}
fn film_failure(row: i64, id: i64, download: &str) -> Value {
    json!({"id": row, "movieId": id, "downloadId": download, "eventType": "downloadFailed", "data": {"message": "Aborted"}})
}

// Somebody deletes a request while the queue is being read: the others still get their progress and their failures.
#[tokio::test]
async fn a_request_deleted_during_the_poll_does_not_cost_the_others_theirs() {
    let r = rig();
    let (a, b, c) = (r.film(1), r.film(2), r.film(3));
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let arr = |q: Id| r.get(q).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.queue = vec![film_row(arr(b.id), 2, "own-b")];
        w.history = vec![film_failure(7, arr(c.id), "own-c")];
        let (svc, who) = (r.svc.clone(), r.admin);
        w.during_queue = Some(Box::new(move || svc.delete(&who, a.id).unwrap()));
    }
    let _ = r.svc.poll_queue().await;
    r.svc.poll_queue().await.unwrap();
    r.later(180_000); // so long Radarr may look for another release
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(b.id).progress, Some(60));
    assert_eq!(r.state(c.id), RequestState::Failed);
}

// The look at the queue ends early when Radarr hangs on a title. A failure it had just read is still said, whatever
// place its request has in the round.
#[tokio::test]
async fn a_failed_download_is_not_lost_when_the_service_hangs_on_another_title() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let (before, slow, after) = (r.film(1), r.film(2), r.film(3));
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    r.library_film(2, &[3840]);
    let arr = |q: &Request| r.get(q.id).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.history = vec![
            film_failure(8, arr(&after), "own-3"),
            film_failure(7, arr(&before), "own-1"),
        ];
        w.mute = true;
    }
    r.svc.poll_queue().await.unwrap();
    r.world.lock().unwrap().mute = false;
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    r.later(180_000); // so long Radarr may look for another release
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(before.id), RequestState::Failed);
    assert_eq!(r.state(after.id), RequestState::Failed);
    assert_eq!(r.state(slow.id), RequestState::Processing);
}

// The same in the very first round of a service: what fails after it is new, although that round ended early.
#[tokio::test]
async fn a_failure_after_a_first_round_that_hung_is_said() {
    let r = rig();
    r.svc
        .arr_create(&r.admin, input(ArrKind::Radarr, true, KEY))
        .unwrap();
    let (slow, film) = (r.film(1), r.film(2));
    r.round().await;
    r.library_film(1, &[3840]);
    r.world.lock().unwrap().mute = true;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(film.id).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.mute = false;
        w.history = vec![film_failure(9, id, "own-2")];
    }
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    r.later(180_000); // so long Radarr may look for another release
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(film.id), RequestState::Failed);
    assert_eq!(r.state(slow.id), RequestState::Processing);
}

// Somebody removes the title in Radarr itself (seen with the real 7.1.2: it only answers 404 from then on, and the request
// waited a week). It is said within ten minutes, a second try adds the title again, and an entry that was only made anew
// counts as there.
#[tokio::test]
async fn a_title_removed_in_the_service_by_hand_fails_the_request() {
    let r = rig();
    let (q, other) = (r.film(1), r.film(2));
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().movies.remove(&id).unwrap();
    // Radarr does not answer: that says nothing about the title.
    r.world.lock().unwrap().down = true;
    r.later(600_000);
    let _ = r.svc.poll_queue().await;
    assert_eq!(r.state(q.id), RequestState::Processing);
    r.world.lock().unwrap().down = false;
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
    let note = r.get(q.id).error.unwrap();
    assert!(note.contains("kennt diesen Titel nicht mehr"), "{note}");
    assert_eq!(r.state(other.id), RequestState::Processing);
    r.svc.retry(&r.admin, q.id).unwrap();
    r.round().await;
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
    // Removed and added again by hand: another number, the same film.
    let id = r.get(q.id).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        let x = w.movies.remove(&id).unwrap();
        w.add("movie", json!({"tmdbId": 90, "hasFile": false}));
        w.add("movie", x);
    }
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
}

// The film failed once before it was asked for (or before a retry): that is not this download.
#[tokio::test]
async fn a_failure_from_before_the_send_does_not_fail_the_new_download() {
    let r = rig();
    let other = r.film(1);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let own = r.world.lock().unwrap().add(
        "movie",
        json!({"tmdbId": 2, "monitored": true, "hasFile": false}),
    );
    r.world.lock().unwrap().history = vec![film_failure(50, own, "by-hand")];
    let q = r.film(2);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        (r.state(q.id), r.get(q.id).error),
        (RequestState::Processing, None)
    );
    assert_eq!(r.state(other.id), RequestState::Processing);
    // One after the send counts.
    r.world
        .lock()
        .unwrap()
        .history
        .insert(0, film_failure(51, own, "for-us"));
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
}

// Radarr looks on after a failure and finds another release hours later: the request loads again, and says so.
#[tokio::test]
async fn a_download_that_starts_after_the_request_failed_is_on_its_way_again() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().history = vec![film_failure(9, id, "first")];
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
    r.later(6 * 3_600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
    r.world.lock().unwrap().queue = vec![film_row(id, 603, "second")];
    r.svc.poll_queue().await.unwrap();
    let now = r.get(q.id);
    assert_eq!(
        (now.state, now.error, now.progress),
        (RequestState::Processing, None, Some(60))
    );
    // It left the queue without a file: the old failure is over, and the wait begins anew.
    r.world.lock().unwrap().queue.clear();
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
}

// ---- deleting ----

// The request goes, everything else stays: library, files, and what somebody else put into Radarr.
#[tokio::test]
async fn deleting_only_the_request_leaves_library_and_foreign_entries_alone_in_every_state() {
    let r = rig();
    let foreign = {
        let mut w = r.world.lock().unwrap();
        let id = w.add("movie", json!({"tmdbId": 77, "title": "Film 1", "monitored": true, "qualityProfileId": 9, "hasFile": false}));
        w.queue = vec![film_row(id, 77, "foreign")];
        w.history = vec![film_failure(5, id, "foreign-old")];
        (
            w.movies[&id].clone(),
            w.queue.clone(),
            w.history.clone(),
            id,
        )
    };
    let waiting = r
        .svc
        .create(
            &r.admin,
            NewRequest {
                kind: Some(RequestKind::Movie),
                tmdb_id: 1,
                title: "Film 1".into(),
                ..Default::default()
            },
        )
        .unwrap();
    r.svc.delete(&r.admin, waiting.id).unwrap();
    let declined = r.film(1);
    r.svc.decline(&r.admin, declined.id, None).unwrap();
    r.svc.delete(&r.admin, declined.id).unwrap();
    let approved = r.film(1);
    r.svc.delete(&r.admin, approved.id).unwrap();
    r.round().await;
    assert!(
        r.changes().is_empty(),
        "nothing was ever sent: {:?}",
        r.changes()
    );
    let done = r.film(1);
    r.round().await;
    r.library_film(1, &[1920]);
    r.svc.evaluate_open().unwrap();
    assert_eq!(r.state(done.id), RequestState::Available);
    r.svc.delete(&r.admin, done.id).unwrap();
    assert!(r.store.movie_in_library(1).unwrap());
    assert!(
        !r.changes().iter().any(|c| c.starts_with("DELETE")),
        "{:?}",
        r.changes()
    );
    let w = r.world.lock().unwrap();
    assert_eq!(
        (
            w.movies[&foreign.3].clone(),
            w.queue.clone(),
            w.history.clone()
        ),
        (foreign.0, foreign.1, foreign.2)
    );
}

// Seerr's way: whoever takes back or declines a request that is loading leaves Radarr as it is, its own download too.
#[tokio::test]
async fn deleting_or_declining_a_loading_request_leaves_radarr_as_it_is() {
    for decline in [false, true] {
        let r = rig();
        let q = r.film(603);
        r.round().await;
        let own = r.get(q.id).arr_id.unwrap();
        let all = |r: &Rig| {
            let w = r.world.lock().unwrap();
            (w.movies.clone(), w.queue.clone(), w.history.clone())
        };
        {
            let mut w = r.world.lock().unwrap();
            let foreign = w.add("movie", json!({"tmdbId": 77, "monitored": true}));
            w.queue = vec![film_row(own, 603, "own"), film_row(foreign, 77, "foreign")];
            w.history = vec![film_failure(5, foreign, "foreign-old")];
        }
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.get(q.id).progress, Some(60));
        let (before, calls) = (all(&r), r.changes().len());
        if decline {
            r.svc.decline(&r.admin, q.id, None).unwrap();
        }
        r.svc.delete(&r.admin, q.id).unwrap();
        r.round().await;
        r.svc.poll_queue().await.unwrap();
        assert_eq!(all(&r), before);
        assert_eq!(r.changes().len(), calls);
    }
}

// A film somebody added by hand is searched for the request, its settings stay as they are.
#[tokio::test]
async fn a_watched_film_added_by_hand_keeps_its_settings() {
    let r = rig();
    let own = json!({"tmdbId": 5, "monitored": true, "qualityProfileId": 9, "rootFolderPath": "/own", "tags": [8], "hasFile": false});
    let id = r.world.lock().unwrap().add("movie", own);
    let before = r.world.lock().unwrap().movies[&id].clone();
    let q = r.film(5);
    r.round().await;
    assert_eq!(r.get(q.id).arr_id, Some(id));
    assert_eq!(r.world.lock().unwrap().movies[&id], before);
    assert_eq!(r.changes(), ["POST /command MoviesSearch"]);
}

/// Radarr as it is once its search is over: the film is out, watched, without a file.
fn out_now(r: &Rig, available: bool) {
    for m in r.world.lock().unwrap().movies.values_mut() {
        m["isAvailable"] = json!(available);
    }
}
const NOTHING: &str = "Die Suche hat nichts Passendes gefunden.";

// Radarr searches and takes nothing (seen with the real 7.1.2: a release on its blocklist, a profile that wants something else,
// an indexer only for searches by hand). The request said nothing for a week.
#[tokio::test]
async fn a_search_that_found_nothing_is_said_and_can_be_repeated() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    out_now(&r, true);
    let look = async || r.svc.poll_queue().await.unwrap();
    look().await;
    assert_eq!(r.get(q.id).error, None, "it has only just been sent");
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().commands =
        vec![json!({"name": "MoviesSearch", "status": "started", "body": {"movieIds": [id]}})];
    r.later(120_000);
    look().await;
    assert_eq!(r.get(q.id).error, None, "it still searches");
    r.world.lock().unwrap().commands[0]["status"] = json!("completed");
    look().await;
    let said = r.get(q.id);
    assert_eq!(
        (said.state, said.error.as_deref()),
        (RequestState::Processing, Some(NOTHING))
    );
    // It stays, and Radarr is not asked every round.
    r.world.lock().unwrap().reads.clear();
    for _ in 0..3 {
        r.later(30_000);
        look().await;
    }
    assert_eq!(r.get(q.id).error.as_deref(), Some(NOTHING));
    assert_eq!(r.titles_read(), 0);
    // Search again: the same entry is searched once more, and the note is gone.
    r.svc.retry(&r.admin, q.id).unwrap();
    r.round().await;
    look().await;
    let sent = r.get(q.id);
    assert_eq!(
        (sent.state, sent.error, sent.arr_id),
        (RequestState::Processing, None, Some(id))
    );
    assert_eq!(r.count("POST /command MoviesSearch"), 1);
    assert_eq!(r.count("POST /movie"), 1);
    // Nothing again, then somebody takes a release by hand in Radarr.
    r.later(120_000);
    look().await;
    assert_eq!(r.get(q.id).error.as_deref(), Some(NOTHING));
    r.world.lock().unwrap().queue = vec![film_row(id, 603, "by-hand")];
    look().await;
    let loads = r.get(q.id);
    assert_eq!((loads.error, loads.progress), (None, Some(60)));
}

#[tokio::test]
async fn a_search_without_a_find_is_not_said_of_what_waits_on_purpose() {
    // Not out yet; held back by a delay profile; imported, only the library is late.
    for case in ["not out", "delay", "imported"] {
        let r = rig();
        let q = r.film(603);
        r.round().await;
        out_now(&r, case != "not out");
        let id = r.get(q.id).arr_id.unwrap();
        {
            let mut w = r.world.lock().unwrap();
            if case == "delay" {
                w.queue = vec![
                    json!({"id": 9, "movieId": id, "size": 100.0, "sizeleft": 100.0, "status": "delay", "movie": {"tmdbId": 603}}),
                ];
            }
            if case == "imported" {
                w.movies.get_mut(&id).unwrap()["hasFile"] = json!(true);
            }
        }
        for _ in 0..3 {
            r.later(600_000);
            r.svc.poll_queue().await.unwrap();
            assert_eq!(
                (r.state(q.id), r.get(q.id).error),
                (RequestState::Processing, None),
                "{case}"
            );
        }
        assert!(
            r.svc.retry(&r.admin, q.id).is_err(),
            "{case}: only what found nothing is searched again"
        );
    }
}

// The person who asked reads it too, in the same plain words.
#[tokio::test]
async fn who_asked_reads_that_nothing_was_found() {
    let r = rig();
    let anna = Actor {
        id: Id::from_bytes([2; 16]),
        admin: false,
    };
    let n = NewRequest {
        kind: Some(RequestKind::Movie),
        tmdb_id: 603,
        title: "Film 603".into(),
        ..Default::default()
    };
    let q = r.svc.create(&anna, n).unwrap();
    r.svc.approve(&r.admin, q.id).unwrap();
    r.round().await;
    out_now(&r, true);
    r.later(120_000);
    r.svc.poll_queue().await.unwrap();
    let own = r.svc.get(&anna, q.id).unwrap();
    assert_eq!(own.error.as_deref(), Some(NOTHING));
    assert!(r.svc.retry(&anna, q.id).is_err());
}

// Radarr's own words, as 7.1.2 answers `/release` (text) and as newer versions do (`{reason, type}`).
#[tokio::test]
async fn the_reason_radarr_took_nothing_stands_on_the_request() {
    let no = |why: Value| json!({"title": "x", "rejected": true, "rejections": why});
    let cases = [
        (
            vec![
                no(json!(["Unknown Movie. Unable to identify correct movie"])),
                no(json!([
                    "WEBDL-480p is not wanted in profile",
                    "Not enough seeders: 0"
                ])),
                no(json!(["Release is blocklisted"])),
            ],
            Some("Radarr sagt: Release is blocklisted"),
        ),
        (
            vec![no(
                json!([{"reason": "German is wanted, but found English", "type": "permanent"}]),
            )],
            Some("Radarr sagt: German is wanted, but found English"),
        ),
        (
            vec![
                no(json!(["Release is blocklisted"])),
                json!({"title": "y", "rejected": false, "rejections": []}),
            ],
            Some("Bei der Suche von Hand zeigt Radarr aber etwas an."),
        ),
        (vec![no(json!(["Wrong movie"]))], None),
        (vec![], None),
    ];
    for (found, why) in cases {
        let r = rig();
        let anna = Actor {
            id: Id::from_bytes([2; 16]),
            admin: false,
        };
        let n = NewRequest {
            kind: Some(RequestKind::Movie),
            tmdb_id: 603,
            title: "Film 603".into(),
            ..Default::default()
        };
        let q = r.svc.create(&anna, n).unwrap();
        r.svc.approve(&r.admin, q.id).unwrap();
        r.round().await;
        out_now(&r, true);
        r.world.lock().unwrap().releases = found;
        let asked = || {
            let w = r.world.lock().unwrap();
            w.reads.iter().filter(|p| *p == "/release").count()
        };
        r.later(120_000);
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.get(q.id).error.as_deref(), Some(NOTHING));
        assert_eq!(asked(), 0, "said at once, the reason comes after it");
        let want = why.map_or(NOTHING.to_owned(), |w| format!("{NOTHING} {w}"));
        for _ in 0..4 {
            r.svc.poll_queue().await.unwrap();
            assert_eq!(r.get(q.id).error.as_deref(), Some(want.as_str()));
            r.later(600_000);
        }
        assert_eq!(asked(), 1, "every answer costs the indexers a search");
        // Who asked reads it without the service's words.
        let own = r.svc.get(&anna, q.id).unwrap();
        assert_eq!(own.error.as_deref(), Some(NOTHING));
        // A new search may have a new reason.
        r.svc.retry(&r.admin, q.id).unwrap();
        r.round().await;
        assert_eq!(r.get(q.id).error, None);
        r.later(120_000);
        for _ in 0..2 {
            r.svc.poll_queue().await.unwrap();
        }
        assert_eq!(r.get(q.id).error.as_deref(), Some(want.as_str()));
        assert_eq!(asked(), 2);
    }
}

/// Sonarr with ten episodes of season 1, and what it says of season 5: files, and episodes that are out.
fn fifth(r: &Rig, files: u64, out: u64) {
    let season = |n: u32, files: u64, out: u64| json!({"seasonNumber": n, "monitored": true, "statistics": {"episodeFileCount": files, "episodeCount": out}});
    r.world.lock().unwrap().entry = Some(json!({
        "statistics": {"episodeFileCount": 10 + files, "episodeCount": 10 + out},
        "seasons": [season(1, 10, 10), season(5, files, out)],
    }));
}

// Seen with "The Lincoln Lawyer": the other seasons are there, and nobody said that nothing was found for the one asked for.
#[tokio::test]
async fn a_season_that_found_nothing_says_so_and_why_whatever_the_others_have() {
    let no = |why: Value| json!({"title": "x", "rejected": true, "rejections": why});
    let cases = [
        (
            vec![
                no(json!(["Unknown Series"])),
                no(json!(["Wrong season"])),
                no(json!(["Episode wasn't requested: 1x01"])),
                no(json!(["Unable to parse episodes from release name"])),
                no(json!([
                    "WEBDL-480p is not wanted in profile",
                    "Not enough seeders: 0"
                ])),
                no(json!([{"reason": "German is wanted, but found English", "type": "permanent"}])),
            ],
            Some("Sonarr sagt: German is wanted, but found English"),
        ),
        (
            vec![json!({"title": "y", "rejected": false, "rejections": []})],
            Some("Bei der Suche von Hand zeigt Sonarr aber etwas an."),
        ),
        (vec![no(json!(["Wrong season"]))], None),
        (vec![], None),
    ];
    for (found, why) in cases {
        let r = rig();
        let q = r.show(&[(5, 10)]);
        r.round().await;
        fifth(&r, 0, 10);
        r.world.lock().unwrap().releases = found;
        r.later(120_000);
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.get(q.id).error.as_deref(), Some(NOTHING));
        let want = why.map_or(NOTHING.to_owned(), |w| format!("{NOTHING} {w}"));
        for _ in 0..3 {
            r.svc.poll_queue().await.unwrap();
            assert_eq!(r.get(q.id).error.as_deref(), Some(want.as_str()));
            r.later(600_000);
        }
        let asked = r.world.lock().unwrap().searched_by_hand.clone();
        assert_eq!(asked, ["show 1 season 5"], "once, and only that season");
    }
}

#[tokio::test]
async fn a_season_that_is_not_out_or_has_come_found_nothing_to_complain_about() {
    // Not out yet, for much longer than a download may take; there already, only the library is late.
    for (files, out) in [(0, 0), (10, 10)] {
        let r = rig();
        let q = r.show(&[(5, 10)]);
        r.round().await;
        fifth(&r, files, out);
        for _ in 0..4 {
            r.later(3 * 86_400_000);
            r.svc.poll_queue().await.unwrap();
            let now = r.get(q.id);
            assert_eq!(
                (now.state, now.error),
                (RequestState::Processing, None),
                "{files} of {out}"
            );
        }
        assert!(r.world.lock().unwrap().searched_by_hand.is_empty());
    }
}

// A week without a download: it is given up, although another season of the show has files.
#[tokio::test]
async fn a_season_without_a_download_is_given_up_whatever_the_others_have() {
    let r = rig();
    let q = r.show(&[(5, 10)]);
    r.round().await;
    fifth(&r, 0, 10);
    r.svc.poll_queue().await.unwrap();
    r.later(8 * 86_400_000);
    r.svc.poll_queue().await.unwrap();
    let now = r.get(q.id);
    assert_eq!(
        (now.state, now.error.as_deref()),
        (RequestState::Failed, Some("Kein Download gefunden."))
    );
}

// The film ran in the cinema long ago, and Radarr waits for the disc: that is what the request says.
#[tokio::test]
async fn a_film_radarr_holds_back_is_not_out_yet() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    out_now(&r, false);
    let ahead = || r.svc.ahead(&[r.get(q.id)]).remove(0).whole.map(|n| n.on);
    assert_eq!(ahead(), None);
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().movies.get_mut(&id).unwrap()["digitalRelease"] =
        json!("2027-02-02T00:00:00Z");
    r.later(120_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(ahead(), Some(Some("2027-02-02".into())));
    assert_eq!(r.get(q.id).error, None);
    // It is out: Radarr looks for it, and the request says what comes of that.
    out_now(&r, true);
    r.later(600_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(ahead(), None);
    assert_eq!(r.get(q.id).error.as_deref(), Some(NOTHING));
}

// ---- deleting with files: only what is surely the title ----

#[derive(Clone, Copy, Debug)]
enum What {
    Film,
    Show,
    Season,
}

/// A sent request with its title in the service (number 1), files included, and in the library when it is a film.
async fn sent_with_files(what: What) -> (Rig, Id) {
    let r = rig();
    let q = match what {
        What::Film => r.film(603),
        What::Show | What::Season => r.show(&[(1, 2), (2, 2)]),
    };
    r.round().await;
    assert_eq!(r.get(q.id).arr_id, Some(1));
    if matches!(what, What::Film) {
        r.library_film(603, &[1920]);
    }
    {
        let mut w = r.world.lock().unwrap();
        if matches!(what, What::Film) {
            w.import(1, &[(0, 0)], "/media/Film/film.mkv", How::Fetched);
        } else {
            for n in 1..=2 {
                let path = format!("/media/Show/Season {n}/e1.mkv");
                w.import(1, &[(n, 1)], &path, How::Fetched);
            }
        }
    }
    (r, q.id)
}

/// Deletes with files, and says what the admin reads; the service, the library and the request must be as before.
async fn refused(r: &Rig, q: Id, what: What) -> String {
    let all = |r: &Rig| {
        let w = r.world.lock().unwrap();
        (
            w.movies.clone(),
            w.series.clone(),
            w.episodes.clone(),
            w.files.clone(),
        )
    };
    let (before, calls) = (all(r), r.changes().len());
    let seasons = matches!(what, What::Season).then(|| vec![1]);
    let answer = r.svc.delete_with_files(&r.admin, q, seasons).await;
    assert_eq!(all(r), before, "{what:?}");
    assert_eq!(r.changes().len(), calls, "{what:?}: {:?}", r.changes());
    assert!(r.svc.get(&r.admin, q).is_ok(), "{what:?}");
    if matches!(what, What::Film) {
        assert!(r.store.movie_in_library(603).unwrap());
    }
    let Err(EngineError::Invalid { message, .. }) = answer else {
        panic!("{what:?}: {answer:?}");
    };
    message
}

/// One test each for a film, a whole show and one season of it.
macro_rules! for_film_show_and_season {
    ($($check:ident)*) => {
        $(mod $check {
            use super::What;
            #[tokio::test]
            async fn film() {
                super::$check(What::Film).await;
            }
            #[tokio::test]
            async fn show() {
                super::$check(What::Show).await;
            }
            #[tokio::test]
            async fn season() {
                super::$check(What::Season).await;
            }
        })*
    };
}
for_film_show_and_season! {
    deleting_with_files_takes_the_title_whose_number_and_id_fit
    a_number_that_means_another_title_now_deletes_nothing
    a_service_that_does_not_name_the_title_deletes_nothing
    a_request_without_an_id_of_its_title_deletes_nothing
    a_service_that_does_not_answer_deletes_nothing_and_the_reason_is_told
}

async fn deleting_with_files_takes_the_title_whose_number_and_id_fit(what: What) {
    let (r, q) = sent_with_files(what).await;
    let seasons = matches!(what, What::Season).then(|| vec![1]);
    r.svc.delete_with_files(&r.admin, q, seasons).await.unwrap();
    let w = r.world.lock().unwrap();
    match what {
        // The entry stays, but nothing of it is looked for any more.
        What::Film => assert!(w.files.is_empty() && w.movies[&1]["monitored"] == false),
        What::Show => {
            assert!(w.files.is_empty() && w.episodes.values().all(|e| e["hasFile"] == false));
            let l = w.series[&1]["seasons"].as_array().unwrap();
            assert!(l.iter().all(|s| s["monitored"] == false));
        }
        What::Season => {
            assert_eq!(w.files.len(), 1);
            assert_eq!(w.files[0]["seasonNumber"], 2);
        }
    }
}

// The service was set up anew and gives the old number to somebody else's title.
async fn a_number_that_means_another_title_now_deletes_nothing(what: What) {
    let (r, q) = sent_with_files(what).await;
    {
        let mut w = r.world.lock().unwrap();
        for x in w.movies.values_mut() {
            x["tmdbId"] = json!(77);
        }
        for x in w.series.values_mut() {
            x["tvdbId"] = json!(77);
        }
    }
    let said = refused(&r, q, what).await;
    assert!(
        said.contains("anderer Titel") && said.contains("nichts gelöscht"),
        "{said}"
    );
}

async fn a_service_that_does_not_name_the_title_deletes_nothing(what: What) {
    for (status, body) in [
        (200, json!({"id": 1, "title": "Film 603"})),
        (200, json!({"id": 1, "tmdbId": 0, "tvdbId": 0})),
        (200, json!({"tmdbId": 603, "tvdbId": 371_980})),
        (200, json!({"id": 2, "tmdbId": 603, "tvdbId": 371_980})),
        (200, json!([])),
        (404, json!({"message": "NotFound"})),
    ] {
        let (r, q) = sent_with_files(what).await;
        r.world.lock().unwrap().one = Some((status, body));
        let said = refused(&r, q, what).await;
        assert!(said.contains("nichts gelöscht"), "{said}");
    }
}

async fn a_request_without_an_id_of_its_title_deletes_nothing(what: What) {
    let (r, q) = sent_with_files(what).await;
    r.store
        .db()
        .write_blocking(|tx| {
            tx.conn()
                .execute(
                    "UPDATE request SET tmdb_id = NULL WHERE media_kind = 'movie'",
                    [],
                )
                .unwrap();
            tx.conn()
                .execute("UPDATE request SET tvdb_id = NULL", [])
                .unwrap();
            Ok(())
        })
        .unwrap();
    let said = refused(&r, q, what).await;
    assert!(said.contains("nichts gelöscht"), "{said}");
}

async fn a_service_that_does_not_answer_deletes_nothing_and_the_reason_is_told(what: What) {
    let (r, q) = sent_with_files(what).await;
    r.world.lock().unwrap().down = true;
    assert!(refused(&r, q, what).await.starts_with("Keine Verbindung"));
    let (r, q) = sent_with_files(what).await;
    r.world.lock().unwrap().one = Some((503, json!({})));
    assert!(refused(&r, q, what).await.contains("Fehler 503"));
}

// ---- queue pages and seasons ----

#[tokio::test]
async fn a_download_behind_200_others_is_still_seen() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    let id = r.get(q.id).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.queue = (0..250)
            .map(|n| film_row(5000 + n, 9000 + n, "foreign"))
            .collect();
        w.queue.push(film_row(id, 603, "own"));
    }
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q.id).progress, Some(60));
}

// The second page does not come: that is no answer, never "not in the queue any more".
#[tokio::test]
async fn a_queue_read_that_breaks_off_changes_nothing() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    let id = r.get(q.id).arr_id.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.queue = (0..250)
            .map(|n| film_row(5000 + n, 9000 + n, "foreign"))
            .collect();
        w.queue.push(film_row(id, 603, "own"));
    }
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.get(q.id).progress, Some(60));
    r.world.lock().unwrap().queue_ends_at = Some(2);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        (r.state(q.id), r.get(q.id).progress),
        (RequestState::Processing, Some(60))
    );
}

// Season 1 is somebody else's download and fails; the request is for season 2.
#[tokio::test]
async fn a_failure_of_another_season_does_not_fail_the_request() {
    let r = rig();
    let q = r.show(&[(2, 2)]);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().queue = vec![
        json!({"id": 1, "seriesId": id, "seasonNumber": 1, "downloadId": "foreign", "size": 100.0, "sizeleft": 100.0, "status": "failed", "trackedDownloadStatus": "error", "errorMessage": "broken"}),
        json!({"id": 2, "seriesId": id, "seasonNumber": 2, "downloadId": "own", "size": 100.0, "sizeleft": 40.0, "status": "downloading"}),
    ];
    r.svc.poll_queue().await.unwrap();
    assert_eq!(
        (r.state(q.id), r.get(q.id).progress),
        (RequestState::Processing, Some(60))
    );
}

// The same out of the history: a failed season 1 is not ours, a failed season 2 is.
#[tokio::test]
async fn a_failure_in_the_history_counts_for_its_own_season_only() {
    let r = rig();
    let q = r.show(&[(2, 2)]);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(q.id).arr_id.unwrap();
    let failed = |row: i64, season: u32| {
        json!({"id": row, "seriesId": id, "downloadId": format!("d{season}"), "eventType": "downloadFailed",
               "data": {"message": "Aborted"}, "episode": {"seasonNumber": season}})
    };
    r.world.lock().unwrap().history = vec![failed(7, 1)];
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
    r.world.lock().unwrap().history = vec![failed(9, 1), failed(8, 2), failed(7, 1)];
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
}

// Radarr holds the next release back (a delay profile): it is in the queue without a download id, and nothing failed.
#[tokio::test]
async fn a_replacement_that_waits_for_its_delay_does_not_fail_the_request() {
    let r = rig();
    let q = r.film(603);
    r.round().await;
    let id = r.get(q.id).arr_id.unwrap();
    r.world.lock().unwrap().queue = vec![film_row(id, 603, "first")];
    r.svc.poll_queue().await.unwrap();
    {
        let mut w = r.world.lock().unwrap();
        w.history.insert(0, film_failure(51, id, "first"));
        w.queue.clear();
    }
    r.svc.poll_queue().await.unwrap();
    let mut held = film_row(id, 603, "");
    held.as_object_mut().unwrap().remove("downloadId");
    held["status"] = json!("delay");
    r.world.lock().unwrap().queue = vec![held];
    for _ in 0..3 {
        r.later(180_000);
        r.svc.poll_queue().await.unwrap();
        assert_eq!(r.state(q.id), RequestState::Processing);
    }
}

// The next release of an episode came and was taken over between two looks: only the library is late.
#[tokio::test]
async fn a_failed_episode_is_over_when_sonarr_has_files_of_its_season() {
    let r = rig();
    let (q, other) = (r.show(&[(2, 2)]), 1);
    r.round().await;
    r.svc.poll_queue().await.unwrap();
    let id = r.get(q.id).arr_id.unwrap();
    let have = |season: u32| {
        let mut w = r.world.lock().unwrap();
        w.files = vec![json!({"id": 11, "seriesId": id, "seasonNumber": season})];
        w.history = vec![
            json!({"id": 9 + season, "seriesId": id, "downloadId": format!("d{season}"), "eventType": "downloadFailed",
                   "data": {"message": "Aborted"}, "episode": {"seasonNumber": 2}}),
        ];
    };
    have(2);
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Processing);
    assert_eq!(r.get(q.id).error, None);
    // Files of another season say nothing.
    have(other);
    r.world.lock().unwrap().history[0]["id"] = json!(50);
    r.svc.poll_queue().await.unwrap();
    r.later(180_000);
    r.svc.poll_queue().await.unwrap();
    assert_eq!(r.state(q.id), RequestState::Failed);
}
