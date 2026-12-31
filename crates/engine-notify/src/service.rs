//! The service the API and the server wiring use: manage targets (administrator only), send a
//! test message, and hand events to the background worker.

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, OnceLock};

use engine_domain::{EngineError, Id, NotifyEvent, NotifyKind, NotifyRepo, NotifyTarget, Result};
use engine_requests::crypto::Seal;
use serde::Serialize;
use tokio::sync::{Semaphore, mpsc};

use crate::guard::{check_target_url, mask_url};
use crate::message::{Msg, Notice, ServerFacts};
use crate::send::{self, Job, Outcome};
use crate::worker::{Input, Lookup, Schedule};

const MAX_TARGETS: usize = 20;
const MAX_NAME: usize = 80;

pub struct NotifyConfig {
    pub repo: Arc<dyn NotifyRepo>,
    pub seal: Seal,
    pub lookup: Arc<dyn Lookup>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub server: ServerFacts,
    pub schedule: Schedule,
}

pub(crate) struct Inner {
    pub repo: Arc<dyn NotifyRepo>,
    pub seal: Seal,
    pub lookup: Arc<dyn Lookup>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub server: ServerFacts,
    pub schedule: Schedule,
    pub client: reqwest::Client,
    pub tx: mpsc::UnboundedSender<Input>,
    pub rx: Mutex<Option<mpsc::UnboundedReceiver<Input>>>,
    pub pending: AtomicUsize,
    /// Deliveries waiting or running per target, so one dead target cannot starve the others.
    pub pending_by_target: Mutex<std::collections::HashMap<Id, usize>>,
    pub permits: Semaphore,
    pub listener: OnceLock<Arc<dyn Listener>>,
}

impl Inner {
    /// Who a message comes from, under the name of now.
    pub fn facts(&self) -> ServerFacts {
        let mut f = self.server.clone();
        if let Some(name) = self.lookup.server_name() {
            f.name = name;
        }
        f
    }
}

/// Hears every event of the webhooks. Both calls must return at once.
pub trait Listener: Send + Sync {
    fn wants(&self, event: NotifyEvent) -> bool;
    /// Can it take many more of these right now? New titles come by the thousand and wait for it.
    fn room(&self, _event: NotifyEvent) -> bool {
        true
    }
    /// `body` is what a webhook is sent; `user` and `item` are who and what it is about.
    fn hear(&self, event: NotifyEvent, user: Option<Id>, item: Option<Id>, body: serde_json::Value);
}

#[derive(Clone)]
pub struct Notify {
    pub(crate) inner: Arc<Inner>,
}

pub struct TargetInput {
    pub name: String,
    pub kind: String,
    pub url: String,
    pub events: Vec<String>,
    pub enabled: bool,
    pub language: Option<String>,
    pub poster_base: Option<String>,
}

#[derive(Default)]
pub struct TargetPatch {
    pub name: Option<String>,
    pub url: Option<String>,
    pub events: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub language: Option<String>,
    /// `Some("")` clears it.
    pub poster_base: Option<String>,
}

/// What the admin API shows of a target. The address is only ever the masked hint.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TargetView {
    pub id: Id,
    pub name: String,
    pub kind: &'static str,
    pub url_masked: String,
    pub events: Vec<&'static str>,
    /// The user whose own target this is; none for an admin's server target.
    pub user_id: Option<Id>,
    pub enabled: bool,
    pub language: String,
    pub poster_base: Option<String>,
    pub last_at: Option<i64>,
    pub last_ok: Option<bool>,
    pub last_message: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

impl From<&NotifyTarget> for TargetView {
    fn from(t: &NotifyTarget) -> Self {
        TargetView {
            id: t.id,
            name: t.name.clone(),
            kind: t.kind.as_str(),
            url_masked: t.url_hint.clone(),
            events: t.events.iter().map(|e| e.as_str()).collect(),
            user_id: t.user_id,
            enabled: t.enabled,
            language: t.language.clone(),
            poster_base: t.poster_base.clone(),
            last_at: t.last_at,
            last_ok: t.last_ok,
            last_message: t.last_message.clone(),
            created_at: t.created_at,
        }
    }
}

fn admin_only(admin: bool) -> Result<()> {
    if admin {
        Ok(())
    } else {
        Err(EngineError::Forbidden)
    }
}

fn clean_name(n: &str) -> Result<String> {
    let n: String = n.chars().filter(|c| !c.is_control()).collect();
    let n = n.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME {
        return Err(EngineError::invalid(
            "name",
            "give a name of 1 to 80 characters",
        ));
    }
    Ok(n.to_owned())
}

fn parse_events(list: &[String]) -> Result<Vec<NotifyEvent>> {
    let mut out: Vec<NotifyEvent> = Vec::new();
    for e in list {
        let ev =
            NotifyEvent::parse(e).ok_or_else(|| EngineError::invalid("events", "unknown event"))?;
        if !out.contains(&ev) {
            out.push(ev);
        }
    }
    if out.is_empty() {
        return Err(EngineError::invalid("events", "choose at least one event"));
    }
    out.sort();
    Ok(out)
}

fn language(l: Option<&str>) -> Result<String> {
    match l.map(str::trim) {
        None | Some("") => Ok("en".into()),
        Some(l @ ("en" | "de")) => Ok(l.to_owned()),
        Some(_) => Err(EngineError::invalid("language", "use en or de")),
    }
}

fn poster_base(p: Option<&str>) -> Result<Option<String>> {
    match p.map(str::trim) {
        None | Some("") => Ok(None),
        Some(t) => {
            engine_requests::net::check_fetch_url(t)
                .map_err(|m| EngineError::invalid("posterBase", &m))?;
            Ok(Some(t.trim_end_matches('/').to_owned()))
        }
    }
}

impl Notify {
    pub fn new(c: NotifyConfig) -> Notify {
        let (tx, rx) = mpsc::unbounded_channel();
        let client = send::client().unwrap_or_else(|_| reqwest::Client::new());
        let permits = Semaphore::new(c.schedule.concurrency.max(1));
        Notify {
            inner: Arc::new(Inner {
                repo: c.repo,
                seal: c.seal,
                lookup: c.lookup,
                clock: c.clock,
                server: c.server,
                schedule: c.schedule,
                client,
                tx,
                rx: Mutex::new(Some(rx)),
                pending: AtomicUsize::new(0),
                pending_by_target: Mutex::default(),
                permits,
                listener: OnceLock::new(),
            }),
        }
    }

    /// Somebody inside the server who hears the events as well (the plugins). Once.
    pub fn listen(&self, l: Arc<dyn Listener>) {
        let _ = self.inner.listener.set(l);
    }

    pub(crate) fn now(&self) -> i64 {
        (self.inner.clock)()
    }

    /// Hands a message to the worker (health problems, updates). Never blocks, never fails.
    pub fn submit(&self, msg: Msg) {
        let _ = self
            .inner
            .tx
            .send(Input::Notice(Notice::new(self.now(), msg)));
    }

    pub fn list(&self, admin: bool) -> Result<Vec<TargetView>> {
        admin_only(admin)?;
        Ok(self
            .inner
            .repo
            .list()?
            .iter()
            .map(TargetView::from)
            .collect())
    }

    pub fn get(&self, admin: bool, id: Id) -> Result<TargetView> {
        admin_only(admin)?;
        let t = self.inner.repo.get(id)?.ok_or(EngineError::NotFound)?;
        Ok(TargetView::from(&t))
    }

    /// The sealed secret and the hint for an input address.
    fn secret_of(kind: NotifyKind, text: &str) -> Result<(String, String)> {
        let url = check_target_url(kind, text).map_err(|m| EngineError::invalid("url", &m))?;
        Ok((url.as_str().to_owned(), mask_url(&url)))
    }

    fn create_for(&self, owner: Option<Id>, i: TargetInput) -> Result<TargetView> {
        let kind = NotifyKind::parse(&i.kind)
            .ok_or_else(|| EngineError::invalid("kind", "use webhook"))?;
        let events = parse_events(&i.events)?;
        if let Some(u) = owner {
            if kind == NotifyKind::Webhook {
                return Err(EngineError::invalid("kind", "choose another kind"));
            }
            if events.iter().any(|e| !e.for_users()) {
                return Err(EngineError::invalid(
                    "events",
                    "only request and issue events are open to users",
                ));
            }
            let own = self
                .inner
                .repo
                .list()?
                .iter()
                .filter(|t| t.user_id == Some(u))
                .count();
            if own >= MAX_OWN_TARGETS {
                return Err(EngineError::invalid("name", "at most 5 targets"));
            }
        } else if self.inner.repo.list()?.len() >= MAX_TARGETS {
            return Err(EngineError::invalid("name", "at most 20 targets"));
        }
        let (secret, hint) = Self::secret_of(kind, &i.url)?;
        let id = Id::from_bytes(rand::random());
        let t = NotifyTarget {
            id,
            name: clean_name(&i.name)?,
            kind,
            user_id: owner,
            url_sealed: self.inner.seal.seal(&secret, id.as_bytes()),
            url_hint: hint,
            events,
            enabled: i.enabled,
            language: language(i.language.as_deref())?,
            poster_base: poster_base(i.poster_base.as_deref())?,
            last_at: None,
            last_ok: None,
            last_message: None,
            created_at: self.now(),
        };
        self.inner.repo.insert(&t)?;
        Ok(TargetView::from(&t))
    }

    fn update_for(&self, owner: Option<Id>, id: Id, p: TargetPatch) -> Result<TargetView> {
        let mut t = self.inner.repo.get(id)?.ok_or(EngineError::NotFound)?;
        if owner.is_some() && t.user_id != owner {
            return Err(EngineError::NotFound);
        }
        if let Some(n) = &p.name {
            t.name = clean_name(n)?;
        }
        if let Some(u) = &p.url {
            let (secret, hint) = Self::secret_of(t.kind, u)?;
            t.url_sealed = self.inner.seal.seal(&secret, id.as_bytes());
            t.url_hint = hint;
        }
        if let Some(e) = &p.events {
            let events = parse_events(e)?;
            if owner.is_some() && events.iter().any(|e| !e.for_users()) {
                return Err(EngineError::invalid(
                    "events",
                    "only request and issue events are open to users",
                ));
            }
            t.events = events;
        }
        if let Some(en) = p.enabled {
            t.enabled = en;
        }
        if let Some(l) = &p.language {
            t.language = language(Some(l))?;
        }
        if let Some(b) = &p.poster_base {
            t.poster_base = poster_base(Some(b))?;
        }
        self.inner.repo.update(&t)?;
        Ok(TargetView::from(&t))
    }

    pub fn create(&self, admin: bool, i: TargetInput) -> Result<TargetView> {
        admin_only(admin)?;
        self.create_for(None, i)
    }

    pub fn update(&self, admin: bool, id: Id, p: TargetPatch) -> Result<TargetView> {
        admin_only(admin)?;
        self.update_for(None, id, p)
    }

    // ---- a user's own targets ("tell me when my request is there") ----

    pub fn list_own(&self, user: Id) -> Result<Vec<TargetView>> {
        Ok(self
            .inner
            .repo
            .list()?
            .iter()
            .filter(|t| t.user_id == Some(user))
            .map(TargetView::from)
            .collect())
    }

    pub fn create_own(&self, user: Id, i: TargetInput) -> Result<TargetView> {
        self.create_for(Some(user), i)
    }

    pub fn update_own(&self, user: Id, id: Id, p: TargetPatch) -> Result<TargetView> {
        self.update_for(Some(user), id, p)
    }

    pub fn delete_own(&self, user: Id, id: Id) -> Result<()> {
        match self.inner.repo.get(id)? {
            Some(t) if t.user_id == Some(user) => self.inner.repo.delete(id),
            _ => Err(EngineError::NotFound),
        }
    }

    pub async fn test_own(&self, user: Id, id: Id) -> Result<TestResult> {
        match self.inner.repo.get(id)? {
            Some(t) if t.user_id == Some(user) => self.test_target(t).await,
            _ => Err(EngineError::NotFound),
        }
    }

    pub fn delete(&self, admin: bool, id: Id) -> Result<()> {
        admin_only(admin)?;
        self.inner.repo.delete(id)
    }

    /// Sends one test message now (one attempt, 10 s) and records the result.
    pub async fn test(&self, admin: bool, id: Id) -> Result<TestResult> {
        admin_only(admin)?;
        let t = self.inner.repo.get(id)?.ok_or(EngineError::NotFound)?;
        self.test_target(t).await
    }

    async fn test_target(&self, t: NotifyTarget) -> Result<TestResult> {
        let id = t.id;
        let Some(url) = self.inner.seal.open(&t.url_sealed, id.as_bytes()) else {
            return Ok(TestResult {
                ok: false,
                message: "the saved address cannot be read; enter it again".into(),
            });
        };
        let notice = Notice::new(self.now(), Msg::Test);
        let out = send::deliver(
            &self.inner.client,
            Job {
                kind: t.kind,
                url: &url,
                notice: &notice,
                lang: &t.language,
                server: &self.inner.facts(),
                poster_base: t.poster_base.as_deref(),
            },
        )
        .await;
        let (ok, message) = match out {
            Outcome::Delivered(s) => (true, format!("delivered ({s})")),
            Outcome::Retry { message, .. } | Outcome::Fail(message) => (false, message),
        };
        let repo = Arc::clone(&self.inner.repo);
        let (at, m) = (self.now(), message.clone());
        let _ = tokio::task::spawn_blocking(move || repo.record_result(id, at, ok, &m)).await;
        Ok(TestResult { ok, message })
    }
}

const MAX_OWN_TARGETS: usize = 5;
