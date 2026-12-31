//! Install, update, switch, remove, and the workers.
//!
//! Where plugins come from is in [`sources`].
//!
//! What is installed is one list in the settings table (`plugins`), so it is part of every backup.
//! The code (`<id>.wasm`) and the plugin's own store (`<id>.json`) are files in `plugins/` of the
//! config folder. A file that is not the one the administrator confirmed (sha256) is never run.
//!
//! Every plugin that is on has a worker with a bounded queue. Handing it an event never waits: a
//! full queue drops the event. After [`STRIKES`] failures in a row the plugin is switched off.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use engine_domain::{EngineError, NotifyEvent, Result, SettingRepo};
use engine_requests::crypto::Seal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use swiftly_net::Url;
use tokio::sync::{Semaphore, mpsc};

use crate::Refusal;
use crate::host::{Doer, Happened, Job, Kv, Level, Limits, Runtime, Turn, Why};
use crate::manifest::{FieldKind, Manifest};
use crate::names::is_ours;
use crate::net::Allowed;
use crate::source::{Fetch, OWN};

mod sources;

use sources::Origin;
pub use sources::{DEVELOPMENT, source_id};

/// Events waiting for one plugin.
pub const QUEUE: usize = 256;
/// Failures in a row until a plugin is switched off.
pub const STRIKES: u32 = 3;
/// Largest `.wasm` file.
pub const MAX_FILE: usize = 4 << 20;
const MAX_PLUGINS: usize = 20;
/// Plugins that compute at the same time.
const AT_ONCE: usize = 2;
/// Plugins that wait for an answer from the net beside them.
const WAITING: usize = 6;
const LOG_KEPT: usize = 100;
/// Files that wait for the administrator's yes, and how long.
const MAX_ASKED: usize = 3;
const ASKED_MS: i64 = 15 * 60_000;
const MAX_VALUE: usize = 2000;
/// Endings of the notes that are there while a plugin is translated, and while it runs.
const LOADING: &str = "loading";
const RUNNING: &str = "running";
const HOUR: Duration = Duration::from_secs(3600);
const KEY: &str = "plugins";
const TICK: Duration = Duration::from_millis(50);

pub struct PluginsConfig {
    pub settings: Arc<dyn SettingRepo>,
    pub seal: Seal,
    /// `plugins/` in the config folder. Made with the first install.
    pub dir: PathBuf,
    pub doer: Arc<dyn Doer>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub limits: Limits,
    /// How the lists and files of the sources are read; `None`: the real way.
    pub fetch: Option<Arc<dyn Fetch>>,
    /// A folder with `.wasm` files somebody works on (`SWIFTLY_PLUGINS_DEV_DIR`).
    pub development: Option<PathBuf>,
    /// Only for tests: their servers are on this machine.
    pub loopback: bool,
    /// Called when a plugin was switched off by itself, and when that is over (`why` is `None`).
    pub on_stop: Arc<dyn Fn(Stopped<'_>) + Send + Sync>,
}

pub struct Stopped<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub why: Option<Why>,
}

/// One installed plugin as it is stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Row {
    manifest: Manifest,
    sha256: String,
    size: usize,
    /// Only this source can update it: another one would get its settings and its store.
    source: Origin,
    enabled: bool,
    /// Set when it was switched off after failures.
    #[serde(default)]
    stopped: Option<Why>,
    #[serde(default)]
    values: BTreeMap<String, Value>,
    /// Secret settings, sealed (hex), and what may be shown of them.
    #[serde(default)]
    secrets: BTreeMap<String, (String, String)>,
    /// Settings whose address was at home when it was saved. All others have to stay public.
    #[serde(default)]
    home: BTreeSet<String>,
    installed_at: i64,
    updated_at: i64,
}

/// A change from the settings page. `settings`: null clears, a secret that is not named stays.
#[derive(Debug, Default)]
pub struct Patch {
    pub enabled: Option<bool>,
    pub settings: BTreeMap<String, Value>,
}

struct Asked {
    ticket: String,
    bytes: Vec<u8>,
    manifest: Manifest,
    sha256: String,
    source: Origin,
    at: i64,
}

/// A plugin that is on.
struct Live {
    events: Vec<NotifyEvent>,
    tx: mpsc::Sender<Happened>,
    on: Arc<AtomicBool>,
    values: Arc<Mutex<Values>>,
}

#[derive(Clone)]
struct Values {
    settings: Arc<BTreeMap<String, Value>>,
    allowed: Arc<Allowed>,
}

#[derive(Default)]
struct Memo {
    log: VecDeque<(i64, Level, String)>,
    dropped: u64,
    last: Option<(i64, bool)>,
}

struct Inner {
    c: PluginsConfig,
    /// Held from reading the list to writing it back, and while files change.
    list: Mutex<()>,
    asked: Mutex<Vec<Asked>>,
    live: RwLock<HashMap<String, Live>>,
    memo: Mutex<HashMap<String, Memo>>,
    /// The lists of the sources as they were read last.
    lists: Mutex<HashMap<String, (i64, crate::source::List)>>,
    runtime: OnceLock<std::result::Result<Runtime, String>>,
    at_once: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    closed: AtomicBool,
}

#[derive(Clone)]
pub struct Plugins {
    inner: Arc<Inner>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    s.len().is_multiple_of(2).then_some(())?;
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub(crate) fn sha(b: &[u8]) -> String {
    hex(Sha256::digest(b).as_slice())
}

/// Scheme, host and port of an address; the rest may be a key.
fn shown(u: &Url) -> String {
    let port = u.port().map_or(String::new(), |p| format!(":{p}"));
    format!(
        "{}://{}{port}",
        u.scheme(),
        u.host_str().unwrap_or_default()
    )
}

/// What a sealed value belongs to, so that it opens nowhere else.
fn aad(id: &str, key: &str) -> Vec<u8> {
    format!("plugin/{id}/{key}").into_bytes()
}

/// What the manifest asks for, in the words of the API.
fn asks(m: &Manifest) -> Value {
    json!({
        "id": m.id, "name": m.name, "version": m.version, "author": m.author, "about": m.about, "aboutDe": m.about_de,
        "events": m.events, "hosts": m.hosts, "rights": m.rights,
    })
}

impl Row {
    /// A setting it can not work without is empty.
    fn incomplete(&self) -> bool {
        self.manifest.settings.iter().any(|f| {
            f.required && !self.values.contains_key(&f.key) && !self.secrets.contains_key(&f.key)
        })
    }
}

impl Plugins {
    pub fn new(c: PluginsConfig) -> Plugins {
        Plugins {
            inner: Arc::new(Inner {
                c,
                list: Mutex::default(),
                asked: Mutex::default(),
                live: RwLock::default(),
                memo: Mutex::default(),
                lists: Mutex::default(),
                runtime: OnceLock::new(),
                at_once: Arc::new(Semaphore::new(AT_ONCE)),
                waiting: Arc::new(Semaphore::new(WAITING)),
                closed: AtomicBool::new(false),
            }),
        }
    }

    fn now(&self) -> i64 {
        (self.inner.c.clock)()
    }

    fn runtime(&self) -> Result<&Runtime> {
        let r = self
            .inner
            .runtime
            .get_or_init(|| Runtime::new(self.inner.c.loopback));
        r.as_ref().map_err(|e| {
            tracing::error!(error = %e, "the plugin runtime does not start");
            EngineError::Io("the plugin runtime does not start".into())
        })
    }

    /// An error is not an empty list: writing it back would lose all of it.
    fn rows(&self) -> Result<Vec<Row>> {
        let Some(v) = self.inner.c.settings.get(KEY)? else {
            return Ok(Vec::new());
        };
        serde_json::from_value(v).map_err(|e| {
            tracing::error!(error = %e, "the list of plugins can not be read, it is left alone");
            EngineError::Db("the list of plugins can not be read".into())
        })
    }

    fn save(&self, rows: &[Row]) -> Result<()> {
        self.inner.c.settings.set(KEY, json!(rows), self.now())
    }

    fn file(&self, id: &str, ending: &str) -> PathBuf {
        // `id` comes from a checked manifest: a-z, 0-9, - and _ only.
        self.inner.c.dir.join(format!("{id}.{ending}"))
    }

    /// Whole or not at all: a power cut leaves the file as it was.
    fn write(&self, id: &str, ending: &str, bytes: &[u8]) -> Result<()> {
        std::fs::create_dir_all(&self.inner.c.dir)?;
        let new = self.file(id, "new");
        let put = || {
            use std::io::Write;
            let mut f = std::fs::File::create(&new)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            std::fs::rename(&new, self.file(id, ending))
        };
        put().map_err(|e| {
            let _ = std::fs::remove_file(&new);
            EngineError::from(e)
        })
    }

    // ---- install and update ----

    /// Reads a file and says what it is and what it asks for. Nothing is installed or run.
    fn ask(&self, bytes: Vec<u8>, source: Origin) -> Result<Value> {
        if bytes.len() > MAX_FILE {
            return Err(Refusal::Invalid("too large".into()).into());
        }
        let manifest = Manifest::of(&bytes)?;
        let known = [source_id(OWN), DEVELOPMENT.to_owned()];
        if is_ours(&manifest.author) && !known.contains(&source.id) {
            return Err(Refusal::Invalid("the author is not us".into()).into());
        }
        self.runtime()?.compile(&bytes)?;
        let was = self
            .rows()?
            .into_iter()
            .find(|r| r.manifest.id == manifest.id);
        if was.as_ref().is_some_and(|r| r.source.id != source.id) {
            return Err(Refusal::OtherSource.into());
        }
        let (sha256, now) = (sha(&bytes), self.now());
        let ticket = hex(&rand::random::<[u8; 16]>());
        let mut answer = asks(&manifest);
        answer["ticket"] = json!(ticket);
        answer["sha256"] = json!(sha256);
        answer["size"] = json!(bytes.len());
        answer["settings"] = json!(manifest.settings);
        answer["replaces"] = was.map_or(Value::Null, |r| {
            let o = &r.manifest;
            let new = |now: &[String], before: &[String]| -> Vec<String> {
                now.iter().filter(|x| !before.contains(x)).cloned().collect()
            };
            let rights: Vec<_> = manifest.rights.iter().filter(|x| !o.may(**x)).collect();
            json!({"version": o.version, "author": o.author, "same": r.sha256 == sha256,
                "more": {"events": new(&manifest.events, &o.events), "hosts": new(&manifest.hosts, &o.hosts), "rights": rights,
                    "settings": manifest.settings.iter().filter(|f| !o.settings.iter().any(|b| b.key == f.key && b.kind == f.kind)).collect::<Vec<_>>()}})
        });
        let mut asked = held(&self.inner.asked);
        asked.retain(|a| (0..ASKED_MS).contains(&(now - a.at)));
        if asked.len() >= MAX_ASKED {
            asked.remove(0);
        }
        asked.push(Asked {
            ticket,
            bytes,
            manifest,
            sha256,
            source,
            at: now,
        });
        Ok(answer)
    }

    /// Installs exactly the file the administrator was asked about. A new plugin is off; an update
    /// keeps the switch, the settings and the store.
    pub fn install(&self, ticket: &str, sha256: &str) -> Result<Value> {
        let now = self.now();
        let a = {
            let mut asked = held(&self.inner.asked);
            asked.retain(|a| (0..ASKED_MS).contains(&(now - a.at)));
            let at = asked
                .iter()
                .position(|a| a.ticket == ticket && a.sha256 == sha256)
                .ok_or(Refusal::Expired)?;
            asked.remove(at)
        };
        let id = a.manifest.id.clone();
        let row = {
            let _l = held(&self.inner.list);
            let mut rows = self.rows()?;
            let at = rows.iter().position(|r| r.manifest.id == id);
            if at.is_none() && rows.len() >= MAX_PLUGINS {
                return Err(EngineError::invalid("plugin", "at most 20 plugins"));
            }
            if at.is_some_and(|i| rows[i].source.id != a.source.id) {
                return Err(Refusal::OtherSource.into());
            }
            let mut row = Row {
                manifest: a.manifest,
                sha256: a.sha256,
                size: a.bytes.len(),
                source: a.source,
                enabled: false,
                stopped: None,
                values: BTreeMap::new(),
                secrets: BTreeMap::new(),
                home: BTreeSet::new(),
                installed_at: now,
                updated_at: now,
            };
            if let Some(old) = at.map(|i| &rows[i]) {
                let kind =
                    |m: &Manifest, k: &str| m.settings.iter().find(|f| f.key == k).map(|f| f.kind);
                let stays = |k: &String| {
                    let new = kind(&row.manifest, k);
                    new.is_some() && new == kind(&old.manifest, k)
                };
                let values = old
                    .values
                    .clone()
                    .into_iter()
                    .filter(|(k, _)| stays(k))
                    .collect();
                let secrets = old
                    .secrets
                    .clone()
                    .into_iter()
                    .filter(|(k, _)| stays(k))
                    .collect();
                row.values = values;
                row.secrets = secrets;
                row.home = old.home.iter().filter(|k| stays(k)).cloned().collect();
                row.installed_at = old.installed_at;
                row.stopped = old.stopped;
                row.enabled = old.enabled && !row.incomplete();
            } else {
                // What an earlier plugin of this name left behind is not its own.
                let _ = std::fs::remove_file(self.file(&id, "json"));
            }
            // The version before runs on until both the file and the list are written.
            let before = at.and_then(|_| std::fs::read(self.file(&id, "wasm")).ok());
            self.write(&id, "wasm", &a.bytes)?;
            match at {
                Some(i) => rows[i] = row.clone(),
                None => rows.push(row.clone()),
            }
            if let Err(e) = self.save(&rows) {
                let back = match &before {
                    Some(b) => self.write(&id, "wasm", b).is_ok(),
                    None => std::fs::remove_file(self.file(&id, "wasm")).is_ok(),
                };
                tracing::warn!(plugin = %id, back, "a plugin was not installed, the one before stays");
                return Err(e);
            }
            self.go_off(&id);
            self.forget_ends(&id);
            if row.enabled {
                self.go_on(&row);
            }
            row
        };
        tracing::info!(plugin = %id, version = %row.manifest.version, sha256 = %row.sha256, "plugin installed");
        Ok(self.view(&row))
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let _l = held(&self.inner.list);
        let mut rows = self.rows()?;
        let at = rows
            .iter()
            .position(|r| r.manifest.id == id)
            .ok_or(EngineError::NotFound)?;
        self.go_off(id);
        let row = rows.remove(at);
        self.save(&rows)?;
        for ending in ["wasm", "json"] {
            let _ = std::fs::remove_file(self.file(id, ending));
        }
        self.forget_ends(id);
        held(&self.inner.memo).remove(id);
        self.told(&row, None);
        tracing::info!(plugin = %id, "plugin removed");
        Ok(())
    }

    // ---- the settings page ----

    pub fn list(&self) -> Result<Value> {
        let rows = self.rows()?;
        Ok(json!({"plugins": rows.iter().map(|r| self.view(r)).collect::<Vec<_>>()}))
    }

    /// What the page shows. A secret only says that it is there.
    fn view(&self, r: &Row) -> Value {
        let mut v = asks(&r.manifest);
        let settings: Vec<Value> = r
            .manifest
            .settings
            .iter()
            .map(|f| {
                let mut o = json!(f);
                o["set"] = json!(r.values.contains_key(&f.key) || r.secrets.contains_key(&f.key));
                o["value"] = r.values.get(&f.key).cloned().unwrap_or(Value::Null);
                o["shown"] = json!(r.secrets.get(&f.key).map(|(_, s)| s));
                o
            })
            .collect();
        v["settings"] = json!(settings);
        v["sha256"] = json!(r.sha256);
        v["size"] = json!(r.size);
        v["source"] = json!(r.source);
        v["enabled"] = json!(r.enabled);
        v["stopped"] = json!(r.stopped);
        v["incomplete"] = json!(r.incomplete());
        v["installedAt"] = json!(r.installed_at);
        v["updatedAt"] = json!(r.updated_at);
        let memo = held(&self.inner.memo);
        let m = memo.get(&r.manifest.id);
        v["dropped"] = json!(m.map_or(0, |m| m.dropped));
        v["lastAt"] = json!(m.and_then(|m| m.last).map(|l| l.0));
        v["lastOk"] = json!(m.and_then(|m| m.last).map(|l| l.1));
        let log: Vec<Value> = m
            .into_iter()
            .flat_map(|m| m.log.iter().rev())
            .map(|(at, level, text)| json!({"at": at, "level": level, "text": text}))
            .collect();
        v["log"] = json!(log);
        v
    }

    pub fn update(&self, id: &str, p: Patch) -> Result<Value> {
        let homes = self.homes(id, &p)?;
        let _l = held(&self.inner.list);
        let mut rows = self.rows()?;
        let row = rows
            .iter_mut()
            .find(|r| r.manifest.id == id)
            .ok_or(EngineError::NotFound)?;
        for (key, v) in p.settings {
            self.set(row, &key, v)?;
            match homes.get(&key) {
                Some(true) => row.home.insert(key),
                _ => row.home.remove(&key),
            };
        }
        if row.incomplete() {
            if p.enabled == Some(true) {
                return Err(Refusal::Incomplete.into());
            }
            row.enabled = false;
        }
        let was = row.stopped.take();
        match p.enabled {
            Some(on) => row.enabled = on,
            None => row.stopped = was,
        }
        let row = row.clone();
        self.save(&rows)?;
        let running = {
            let live = self
                .inner
                .live
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            live.get(id).is_some_and(|l| {
                *held(&l.values) = self.values(&row);
                l.on.load(Ordering::Acquire)
            })
        };
        if row.enabled && !running {
            // Somebody wants to try it again.
            self.forget_ends(id);
            self.go_on(&row);
        } else if !row.enabled {
            self.go_off(id);
        }
        if row.stopped.is_none() {
            self.told(&row, None);
        }
        Ok(self.view(&row))
    }

    /// Which of the addresses typed now are at home. Looks names up, so it comes before the lock.
    fn homes(&self, id: &str, p: &Patch) -> Result<BTreeMap<String, bool>> {
        let rows = self.rows()?;
        let row = rows
            .iter()
            .find(|r| r.manifest.id == id)
            .ok_or(EngineError::NotFound)?;
        let mut out = BTreeMap::new();
        for f in &row.manifest.settings {
            let text = p
                .settings
                .get(&f.key)
                .and_then(Value::as_str)
                .map(str::trim);
            let Some(text) = text.filter(|t| f.kind == FieldKind::Url && !t.is_empty()) else {
                continue;
            };
            let u = engine_requests::net::check_fetch_url(text)
                .map_err(|m| EngineError::invalid("url", m))?;
            let net = self.runtime()?.net();
            let home = tokio::runtime::Handle::current()
                .block_on(net.is_home(&u))
                .ok_or(Refusal::NoAddress)?;
            out.insert(f.key.clone(), home);
        }
        Ok(out)
    }

    fn set(&self, row: &mut Row, key: &str, v: Value) -> Result<()> {
        let wrong = || EngineError::invalid("settings", "not a value of this field");
        let kind = row
            .manifest
            .settings
            .iter()
            .find(|f| f.key == key)
            .map(|f| f.kind)
            .ok_or_else(|| EngineError::invalid("settings", "unknown field"))?;
        let empty = v.is_null() || v.as_str().is_some_and(|s| s.trim().is_empty());
        if empty {
            row.values.remove(key);
            row.secrets.remove(key);
            row.home.remove(key);
            return Ok(());
        }
        let fits = match kind {
            FieldKind::Switch => v.is_boolean(),
            FieldKind::Number => v.is_number(),
            _ => v.as_str().is_some_and(|s| s.len() <= MAX_VALUE),
        };
        if !fits {
            return Err(wrong());
        }
        if kind.is_secret() {
            let text = v.as_str().map(str::trim).ok_or_else(wrong)?;
            let show = if kind == FieldKind::Url {
                let u = engine_requests::net::check_fetch_url(text)
                    .map_err(|m| EngineError::invalid("url", m))?;
                shown(&u)
            } else {
                String::new()
            };
            let id = &row.manifest.id;
            let sealed = hex(&self.inner.c.seal.seal(text, &aad(id, key)));
            row.secrets.insert(key.to_owned(), (sealed, show));
        } else {
            row.values.insert(key.to_owned(), v);
        }
        Ok(())
    }

    /// The settings as the plugin reads them, and where they let it connect to.
    fn values(&self, row: &Row) -> Values {
        let mut all = row.values.clone();
        for (k, (sealed, _)) in &row.secrets {
            let open =
                unhex(sealed).and_then(|b| self.inner.c.seal.open(&b, &aad(&row.manifest.id, k)));
            if let Some(text) = open {
                all.insert(k.clone(), json!(text));
            }
        }
        let allowed = Allowed::new(&row.manifest, |k| {
            Some((all.get(k)?.as_str()?.to_owned(), row.home.contains(k)))
        });
        Values {
            settings: Arc::new(all),
            allowed: Arc::new(allowed),
        }
    }

    // ---- running ----

    /// Starts what is switched on. Call inside the runtime, once.
    pub fn start(&self) {
        let rows = match self.rows() {
            Ok(r) => r,
            Err(_) => return,
        };
        let rows = self.leave_out(rows);
        for r in &rows {
            if r.stopped.is_some() {
                self.told(r, r.stopped);
            }
            if r.enabled {
                self.go_on(r);
            }
        }
    }

    /// Switches off what the server was busy with when it ended, so that it does not end again and
    /// again. One translation is enough; an event may just have met a restart, so it takes
    /// [`STRIKES`] in a row.
    fn leave_out(&self, mut rows: Vec<Row>) -> Vec<Row> {
        let mut out = Vec::new();
        for r in rows.iter_mut().filter(|r| r.enabled) {
            let id = &r.manifest.id;
            let (before, busy) = self.ends(id);
            let ends = before + u32::from(busy);
            if self.file(id, LOADING).exists() || ends >= STRIKES {
                r.enabled = false;
                r.stopped = Some(Why::Server);
                out.push(id.clone());
            } else if busy {
                self.note_ends(id, ends, false);
            }
        }
        if !out.is_empty() {
            let _l = held(&self.inner.list);
            tracing::warn!(plugins = ?out, "the server ended while it was busy with these plugins; they are off");
            if self.save(&rows).is_ok() {
                out.iter().for_each(|id| self.forget_ends(id));
            }
        }
        rows
    }

    /// How often in a row the server ended during an event of this plugin, and whether one is
    /// running now.
    fn ends(&self, id: &str) -> (u32, bool) {
        let text = std::fs::read_to_string(self.file(id, RUNNING)).unwrap_or_default();
        let (n, busy) = text.split_once(' ').unwrap_or_default();
        (n.parse().unwrap_or(0), busy == "busy")
    }

    fn note_ends(&self, id: &str, n: u32, busy: bool) -> bool {
        let text = format!("{n} {}", if busy { "busy" } else { "idle" });
        std::fs::write(self.file(id, RUNNING), text).is_ok()
    }

    /// The server ends in good order: nothing starts any more, and a translation or an event it does
    /// not wait for is no crash.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
        let ids: Vec<String> = {
            let live = self.inner.live.read();
            let live = live.unwrap_or_else(PoisonError::into_inner);
            live.keys().cloned().collect()
        };
        for id in &ids {
            self.go_off(id);
            let _ = std::fs::remove_file(self.file(id, LOADING));
            if let (before, true) = self.ends(id) {
                self.note_ends(id, before, false);
            }
        }
    }

    fn forget_ends(&self, id: &str) {
        for ending in [LOADING, RUNNING] {
            let _ = std::fs::remove_file(self.file(id, ending));
        }
    }

    /// Does any plugin that is on want this event?
    pub fn wants(&self, e: NotifyEvent) -> bool {
        let live = self
            .inner
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        live.values().any(|l| l.events.contains(&e))
    }

    /// Has every plugin that wants this event half of its queue free? The other half is for what
    /// can not wait.
    pub fn room(&self, e: NotifyEvent) -> bool {
        let live = self
            .inner
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        live.values()
            .filter(|l| l.events.contains(&e))
            .all(|l| l.tx.capacity() > QUEUE / 2)
    }

    /// Hands an event to every plugin that wants it. Never waits.
    pub fn offer(&self, h: &Happened) {
        let live = self
            .inner
            .live
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        for (id, l) in live.iter().filter(|(_, l)| l.events.contains(&h.event)) {
            if let Err(mpsc::error::TrySendError::Full(_)) = l.tx.try_send(h.clone()) {
                self.dropped(id);
            }
        }
    }

    fn dropped(&self, id: &str) {
        let mut memo = held(&self.inner.memo);
        let m = memo.entry(id.to_owned()).or_default();
        m.dropped += 1;
        if m.dropped == 1 {
            tracing::warn!(plugin = %id, "a plugin is too slow; events are dropped");
        }
    }

    fn told(&self, row: &Row, why: Option<Why>) {
        (self.inner.c.on_stop)(Stopped {
            id: &row.manifest.id,
            name: &row.manifest.name,
            why,
        });
    }

    fn go_off(&self, id: &str) {
        let mut live = self
            .inner
            .live
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(l) = live.remove(id) {
            l.on.store(false, Ordering::Release);
        }
    }

    fn go_on(&self, row: &Row) {
        let id = row.manifest.id.clone();
        self.go_off(&id);
        let (tx, rx) = mpsc::channel(QUEUE);
        let on = Arc::new(AtomicBool::new(true));
        let values = Arc::new(Mutex::new(self.values(row)));
        let live = Live {
            events: row.manifest.wants(),
            tx,
            on: Arc::clone(&on),
            values: Arc::clone(&values),
        };
        self.inner
            .live
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, live);
        tokio::runtime::Handle::current().spawn(self.clone().work(row.clone(), rx, on, values));
    }

    /// The code, only if it is the file that was installed, and the store.
    fn read(&self, row: &Row) -> std::result::Result<(wasmtime::Module, Kv), Why> {
        let id = &row.manifest.id;
        let bytes = std::fs::read(self.file(id, "wasm")).map_err(|_| Why::File)?;
        if sha(&bytes) != row.sha256 {
            return Err(Why::File);
        }
        let mut noted = true;
        let module = self.runtime().map(|r| {
            let first = || {
                noted = !self.inner.closed.load(Ordering::Acquire)
                    && std::fs::write(self.file(id, LOADING), "").is_ok();
                noted
            };
            r.compile_after(&bytes, first).ok()
        });
        let _ = std::fs::remove_file(self.file(id, LOADING));
        if !noted {
            return Err(Why::Folder);
        }
        let module = module.ok().flatten().ok_or(Why::Load)?;
        let kv = match std::fs::read(self.file(id, "json")) {
            Ok(b) => serde_json::from_slice(&b).map_err(|_| Why::File)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Kv::new(),
            Err(_) => return Err(Why::File),
        };
        Ok((module, kv))
    }

    /// One plugin, one event after the other, until it is switched off.
    async fn work(
        self,
        row: Row,
        mut rx: mpsc::Receiver<Happened>,
        on: Arc<AtomicBool>,
        values: Arc<Mutex<Values>>,
    ) {
        let id = row.manifest.id.clone();
        let (me, r) = (self.clone(), row.clone());
        let read = tokio::task::spawn_blocking(move || me.read(&r)).await;
        let (module, kv) = match read.unwrap_or(Err(Why::Load)) {
            Ok(x) => x,
            Err(why) => return self.trip(&row, &on, why).await,
        };
        let (manifest, mut kv) = (Arc::new(row.manifest.clone()), Arc::new(kv));
        let mut strikes = 0;
        let mut hour = (Instant::now(), Duration::ZERO);
        while let Some(happened) = rx.recv().await {
            let computing = Arc::clone(&self.inner.at_once);
            let Ok(place) = Arc::clone(&computing).acquire_owned().await else {
                return;
            };
            let turn = Turn {
                computing,
                waiting: Arc::clone(&self.inner.waiting),
                place: Some(place),
            };
            if !on.load(Ordering::Acquire) {
                return;
            }
            if hour.0.elapsed() >= HOUR {
                hour = (Instant::now(), Duration::ZERO);
            }
            if hour.1 >= self.inner.c.limits.hour {
                self.dropped(&id);
                continue;
            }
            let v = held(&values).clone();
            let job = Job {
                manifest: Arc::clone(&manifest),
                happened,
                settings: v.settings,
                allowed: v.allowed,
                kv: Arc::clone(&kv),
                on: Arc::clone(&on),
            };
            let (me, m) = (self.clone(), module.clone());
            let rt = tokio::runtime::Handle::current();
            let of = id.clone();
            let mut run = tokio::task::spawn_blocking(move || {
                let r = me.runtime().map_err(|_| Why::Load)?;
                let (limits, doer) = (me.inner.c.limits.clone(), Arc::clone(&me.inner.c.doer));
                let before = me.ends(&of).0;
                if !me.note_ends(&of, before, true) {
                    return Err(Why::Folder);
                }
                // After the note: `close` looks for it once, and nothing starts behind its back.
                if me.inner.closed.load(Ordering::Acquire) {
                    me.note_ends(&of, before, false);
                    return Err(Why::Server);
                }
                let report = r.run_in_turn(&m, job, limits, doer, rt, Some(turn));
                let _ = std::fs::remove_file(me.file(&of, RUNNING));
                Ok(report)
            });
            let mut clock = tokio::time::interval(TICK);
            let report = loop {
                tokio::select! {
                    r = &mut run => break r.unwrap_or(Err(Why::Crash)),
                    _ = clock.tick() => if let Ok(r) = self.runtime() { r.tick() },
                }
            };
            if !on.load(Ordering::Acquire) {
                return;
            }
            let (mut result, log) = match report {
                Ok(r) => {
                    hour.1 += r.computed;
                    if let Some(new) = r.kv {
                        kv = Arc::new(new);
                        if !self.keep(&id, &kv, &on).await {
                            tracing::warn!(plugin = %id, "the store of a plugin was not written");
                        }
                    }
                    (r.result, r.log)
                }
                Err(why) => (Err(why), Vec::new()),
            };
            self.remember(&id, log, result.is_ok());
            if let Err(why) = result.as_mut() {
                strikes += 1;
                tracing::warn!(plugin = %id, why = ?why, strikes, "a plugin failed");
                if strikes >= STRIKES || *why == Why::Folder {
                    return self.trip(&row, &on, *why).await;
                }
            } else {
                strikes = 0;
            }
        }
    }

    /// Writes the store, unless the plugin was switched off or removed meanwhile.
    async fn keep(&self, id: &str, kv: &Arc<Kv>, on: &Arc<AtomicBool>) -> bool {
        let (me, id, kv, on) = (self.clone(), id.to_owned(), Arc::clone(kv), Arc::clone(on));
        tokio::task::spawn_blocking(move || {
            let _l = held(&me.inner.list);
            if !on.load(Ordering::Acquire) {
                return true;
            }
            serde_json::to_vec(&*kv).is_ok_and(|b| me.write(&id, "json", &b).is_ok())
        })
        .await
        .unwrap_or(false)
    }

    fn remember(&self, id: &str, log: Vec<(Level, String)>, ok: bool) {
        let now = self.now();
        let mut memo = held(&self.inner.memo);
        let m = memo.entry(id.to_owned()).or_default();
        m.last = Some((now, ok));
        m.log.extend(log.into_iter().map(|(l, t)| (now, l, t)));
        let over = m.log.len().saturating_sub(LOG_KEPT);
        m.log.drain(..over);
    }

    /// Switches a plugin off that does not work, and says why.
    async fn trip(&self, row: &Row, on: &Arc<AtomicBool>, why: Why) {
        let (me, row, on) = (self.clone(), row.clone(), Arc::clone(on));
        let id = row.manifest.id.clone();
        let done = tokio::task::spawn_blocking(move || {
            let _l = held(&me.inner.list);
            // Somebody switched it off or put another version there a moment before, or the server
            // ends: that is no fault of the plugin.
            if !on.load(Ordering::Acquire) || me.inner.closed.load(Ordering::Acquire) {
                return Ok(());
            }
            me.go_off(&row.manifest.id);
            let mut rows = me.rows()?;
            if let Some(r) = rows.iter_mut().find(|r| r.manifest.id == row.manifest.id) {
                r.enabled = false;
                r.stopped = Some(why);
                me.save(&rows)?;
            }
            me.told(&row, Some(why));
            Ok::<_, EngineError>(())
        })
        .await;
        match done {
            Ok(Ok(())) => tracing::warn!(plugin = %id, ?why, "a plugin was switched off"),
            _ => tracing::error!(plugin = %id, "a plugin was switched off, but that was not saved"),
        }
    }
}
