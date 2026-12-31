//! The sources: which there are, what they offer, and getting a file from one.
//!
//! A source is asked only when an administrator opens the page or picks a plugin. For every version
//! the first sha256 a source named is kept: another file behind the same version is an error.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use engine_domain::{EngineError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{MAX_FILE, Plugins, Row, held, sha};
use crate::Refusal;
use crate::manifest::{Manifest, version};
use crate::net::Web;
use crate::source::{Entry, Fetch, List, MAX_LIST, OWN, OWN_NAME, compare, list_address, public};

const KEY: &str = "plugin_sources";
const MAX_SOURCES: usize = 10;
/// How long a list counts as read.
const FRESH_MS: i64 = 10 * 60_000;
/// Versions and plugins whose sha256 is kept, per source.
const MAX_VERSIONS: usize = 10;
const MAX_SEEN: usize = 400;
/// The id of the folder of `SWIFTLY_PLUGINS_DEV_DIR`.
pub const DEVELOPMENT: &str = "development";
const MAX_FOLDER: usize = 50;

/// Where an installed plugin came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Origin {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Source {
    address: String,
    name: String,
    /// Plugin, version (as [`key`] writes it), sha256.
    #[serde(default)]
    seen: BTreeMap<String, BTreeMap<String, String>>,
}

impl Source {
    fn id(&self) -> String {
        source_id(&self.address)
    }

    fn origin(&self) -> Origin {
        Origin {
            id: self.id(),
            name: self.name.clone(),
        }
    }

    /// Keeps the sha256 of every version it has not seen yet.
    fn note(&mut self, l: &List) {
        self.name.clone_from(&l.name);
        for e in &l.plugins {
            let versions = self.seen.entry(e.id.clone()).or_default();
            versions
                .entry(key(&e.version))
                .or_insert_with(|| e.sha256.clone());
            while versions.len() > MAX_VERSIONS {
                let Some(old) = versions.keys().min_by(|a, b| compare(a, b)).cloned() else {
                    break;
                };
                versions.remove(&old);
            }
        }
        if self.seen.len() > MAX_SEEN {
            self.seen
                .retain(|id, _| l.plugins.iter().any(|e| e.id == *id));
        }
    }

    fn changed(&self, e: &Entry) -> bool {
        self.seen
            .get(&e.id)
            .and_then(|v| v.get(&key(&e.version)))
            .is_some_and(|s| *s != e.sha256)
    }
}

/// The id of the source with this address.
pub fn source_id(address: &str) -> String {
    sha(address.as_bytes())[..16].to_owned()
}

/// One way to write a version, so that `1.0` and `1.0.0` do not pass for two.
fn key(v: &str) -> String {
    let n = version(v).unwrap_or_default();
    n.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// How an entry stands to what is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    New,
    Installed,
    Update,
    TooNew,
    /// The same version with another file than before.
    Changed,
    /// Installed from another source.
    Elsewhere,
}

fn state(s: &Source, e: &Entry, rows: &[Row]) -> State {
    if e.too_new() {
        return State::TooNew;
    }
    if s.changed(e) {
        return State::Changed;
    }
    let Some(r) = rows.iter().find(|r| r.manifest.id == e.id) else {
        return State::New;
    };
    if r.source.id != s.id() {
        return State::Elsewhere;
    }
    match compare(&e.version, &r.manifest.version) {
        Ordering::Greater => State::Update,
        Ordering::Equal if e.sha256 != r.sha256 => State::Changed,
        _ => State::Installed,
    }
}

/// A file of the folder, or why it is no plugin.
type Read = std::result::Result<(Manifest, Vec<u8>), Refusal>;

/// The `.wasm` files of the folder somebody works in, by name.
fn folder(dir: &Path) -> Vec<(String, Read)> {
    let Ok(all) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = all
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "wasm") && p.is_file())
        .take(MAX_FOLDER)
        .collect();
    files.sort();
    let read = |p: &Path| {
        let bad = |e: std::io::Error| Refusal::Invalid(e.to_string());
        if std::fs::metadata(p).map_err(bad)?.len() > MAX_FILE as u64 {
            return Err(Refusal::Invalid("too large".into()));
        }
        let bytes = std::fs::read(p).map_err(bad)?;
        Ok((Manifest::of(&bytes)?, bytes))
    };
    files
        .iter()
        .map(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            (name.into_owned(), read(p))
        })
        .collect()
}

impl Plugins {
    fn sources(&self) -> Result<Vec<Source>> {
        let Some(v) = self.inner.c.settings.get(KEY)? else {
            return Ok(vec![Source {
                address: OWN.into(),
                name: OWN_NAME.into(),
                seen: BTreeMap::new(),
            }]);
        };
        serde_json::from_value(v).map_err(|e| {
            tracing::error!(error = %e, "the plugin sources can not be read, they are left alone");
            EngineError::Db("the plugin sources can not be read".into())
        })
    }

    fn save_sources(&self, s: &[Source]) -> Result<()> {
        self.inner.c.settings.set(KEY, json!(s), self.now())
    }

    fn fetch(&self) -> Result<Arc<dyn Fetch>> {
        if let Some(f) = &self.inner.c.fetch {
            return Ok(Arc::clone(f));
        }
        Ok(Arc::new(Web {
            net: self.runtime()?.net(),
            rt: tokio::runtime::Handle::current(),
        }))
    }

    fn read_list(&self, f: &dyn Fetch, address: &str, fresh: bool) -> Result<List> {
        let now = self.now();
        if !fresh
            && let Some((at, l)) = held(&self.inner.lists).get(address)
            && (0..FRESH_MS).contains(&(now - at))
        {
            return Ok(l.clone());
        }
        let l = List::of(&f.get(&public(address)?, MAX_LIST)?, address == OWN)?;
        held(&self.inner.lists).insert(address.to_owned(), (now, l.clone()));
        Ok(l)
    }

    /// Writes down what a source says now, and gives it back as it is known since the first time.
    fn noted(&self, address: &str, l: &List) -> Result<Source> {
        let _l = held(&self.inner.list);
        let mut all = self.sources()?;
        let s = all
            .iter_mut()
            .find(|s| s.address == address)
            .ok_or(EngineError::NotFound)?;
        let before = s.clone();
        s.note(l);
        let now = s.clone();
        if now != before {
            self.save_sources(&all)?;
        }
        Ok(now)
    }

    /// Every source and what it offers. Blocking; asks the sources unless they were asked a
    /// moment ago. One that does not answer does not hold up the others.
    pub fn catalog(&self, fresh: bool) -> Result<Value> {
        let (sources, fetch) = (self.sources()?, self.fetch()?);
        let read: Vec<Result<List>> = std::thread::scope(|scope| {
            let all: Vec<_> = sources
                .iter()
                .map(|s| scope.spawn(|| self.read_list(&*fetch, &s.address, fresh)))
                .collect();
            let broke = |_| Err(EngineError::Io("a source could not be read".into()));
            all.into_iter()
                .map(|t| t.join().unwrap_or_else(broke))
                .collect()
        });
        let rows = self.rows()?;
        let mut out = Vec::new();
        for (s, l) in sources.iter().zip(read) {
            let own = s.address == OWN;
            let mut v = json!({"id": s.id(), "name": s.name, "address": s.address, "own": own, "error": null, "plugins": []});
            match l.and_then(|l| Ok((self.noted(&s.address, &l)?, l))) {
                Ok((s, l)) => {
                    v["name"] = json!(s.name);
                    v["plugins"] = l
                        .plugins
                        .iter()
                        .map(|e| offer(e, state(&s, e, &rows)))
                        .collect();
                }
                // Taken away while it was read.
                Err(EngineError::NotFound) => continue,
                Err(EngineError::Conflict { code, .. }) => v["error"] = json!(code),
                Err(_) => v["error"] = json!("plugin_unreachable"),
            }
            out.push(v);
        }
        if let Some(dir) = &self.inner.c.development {
            out.push(self.development(dir, &rows));
        }
        Ok(json!({"sources": out}))
    }

    fn development(&self, dir: &Path, rows: &[Row]) -> Value {
        let one = |(file, read): (String, Read)| match read {
            Ok((m, bytes)) => {
                let row = rows.iter().find(|r| r.manifest.id == m.id);
                let state = match row {
                    None => "new",
                    Some(r) if r.source.id != DEVELOPMENT => "elsewhere",
                    Some(r) if r.sha256 == sha(&bytes) => "installed",
                    Some(_) => "update",
                };
                json!({"id": m.id, "name": m.name, "version": m.version, "author": m.author, "about": m.about, "aboutDe": m.about_de,
                    "events": m.events, "hosts": m.hosts, "rights": m.rights, "state": state})
            }
            Err(why) => {
                tracing::warn!(%file, ?why, "a file of the development folder is no plugin");
                json!({"id": "", "name": file, "version": "", "author": "", "about": "", "aboutDe": null,
                    "events": [], "hosts": [], "rights": [], "state": "invalid"})
            }
        };
        json!({"id": DEVELOPMENT, "name": "Development", "address": dir.to_string_lossy(), "own": false, "error": null,
            "plugins": folder(dir).into_iter().map(one).collect::<Vec<_>>()})
    }

    /// Adds a source once its list was read. Blocking.
    pub fn add_source(&self, typed: &str) -> Result<Value> {
        let address = list_address(typed)?.to_string();
        let l = self.read_list(&*self.fetch()?, &address, true)?;
        let _l = held(&self.inner.list);
        let mut all = self.sources()?;
        if all.iter().all(|s| s.address != address) {
            if all.len() >= MAX_SOURCES {
                return Err(EngineError::invalid("source", "at most 10 sources"));
            }
            let mut s = Source {
                address: address.clone(),
                name: l.name.clone(),
                seen: BTreeMap::new(),
            };
            s.note(&l);
            all.push(s);
            self.save_sources(&all)?;
        }
        let s = all.iter().find(|s| s.address == address);
        Ok(json!(s.map(Source::origin)))
    }

    /// Takes a source away. What was installed from it stays, without updates.
    pub fn remove_source(&self, id: &str) -> Result<()> {
        let _l = held(&self.inner.list);
        let mut all = self.sources()?;
        let before = all.len();
        all.retain(|s| s.id() != id);
        if all.len() == before {
            return Err(EngineError::NotFound);
        }
        self.save_sources(&all)
    }

    /// Gets a plugin from its source and says what it is and asks for. Nothing is installed.
    /// Blocking.
    pub fn check(&self, source: &str, plugin: &str) -> Result<Value> {
        if source == DEVELOPMENT {
            let dir = self.inner.c.development.as_deref();
            let (_, bytes) = folder(dir.ok_or(EngineError::NotFound)?)
                .into_iter()
                .filter_map(|(_, r)| r.ok())
                .find(|(m, _)| m.id == plugin)
                .ok_or(EngineError::NotFound)?;
            let origin = Origin {
                id: DEVELOPMENT.into(),
                name: "Development".into(),
            };
            return self.ask(bytes, origin);
        }
        let s = self
            .sources()?
            .into_iter()
            .find(|s| s.id() == source)
            .ok_or(EngineError::NotFound)?;
        let fetch = self.fetch()?;
        let l = self.read_list(&*fetch, &s.address, false)?;
        let s = self.noted(&s.address, &l)?;
        let e = l
            .plugins
            .iter()
            .find(|e| e.id == plugin)
            .ok_or(EngineError::NotFound)?;
        let rows = self.rows()?;
        match state(&s, e, &rows) {
            State::New | State::Update => {}
            // The file is gone after a move to another machine, for example.
            State::Installed if rows.iter().any(|r| r.sha256 == e.sha256) => {}
            State::Installed => return Err(EngineError::invalid("plugin", "older than here")),
            State::TooNew => return Err(Refusal::TooNew.into()),
            State::Changed => return Err(Refusal::Changed.into()),
            State::Elsewhere => return Err(Refusal::OtherSource.into()),
        }
        let file = public(&s.address)?
            .join(&e.file)
            .map_err(|_| Refusal::NoList("file".into()))?;
        let bytes = fetch.get(&public(file.as_str())?, MAX_FILE)?;
        if sha(&bytes) != e.sha256 {
            return Err(Refusal::Changed.into());
        }
        if !Manifest::of(&bytes)?.is_as_listed(e) {
            return Err(
                Refusal::Invalid("the list says something else than the file".into()).into(),
            );
        }
        self.ask(bytes, s.origin())
    }
}

fn offer(e: &Entry, state: State) -> Value {
    json!({"id": e.id, "name": e.name, "version": e.version, "author": e.author, "about": e.about, "aboutDe": e.about_de,
        "events": e.events, "hosts": e.hosts, "rights": e.rights, "state": state})
}
