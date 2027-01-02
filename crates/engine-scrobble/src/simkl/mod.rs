//! Simkl: what a person watched, both ways, for films and episodes (api.simkl.org, AUTH V2, device
//! flow). The server asks for a code, the person allows it at simkl.com, both tokens are stored
//! sealed. The first look only counts; nothing changes before the person says yes.
//!
//! Simkl forbids timers: a sync starts when a play ends, a mark changes, a scan brought titles or
//! the person opens the start page, and asks `/sync/activities` before it reads a list. One call
//! after the other, for all people of this server together.

mod wire;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use engine_domain::{
    EngineError, Event, Id, Result, SettingRepo, ShelfTitle, WatchLink, WatchLinkState, WatchRef,
    WatchShelf, WatchSyncRepo,
};
use engine_requests::crypto::Seal;
use engine_requests::net::PinnedResolver;
use serde_json::Value;
use tokio::sync::{Notify, broadcast};

use crate::outcome::{Outcome, net_error, retry_after};
use crate::service::{OnRefused, lock, percent_encode};

pub const SERVICE: &str = "simkl";
const NAME: &str = "Simkl";
const API: &str = "https://api.simkl.com";
const SITE: &str = "https://simkl.com/";
const APP: &str = "swiftly-engine";
const K_CLIENT: &str = "watch_sync.simkl.client_id";
const SCOPE: &str = "media:read media:write";

const TIMEOUT: Duration = Duration::from_secs(90);
/// A first list with every episode of a big library.
const MAX_BODY: usize = 64 * 1024 * 1024;
/// Simkl takes one write a second.
const WRITE_GAP: Duration = Duration::from_millis(1100);
/// Titles in one write.
const BATCH: usize = 200;
/// Simkl asks media servers for at most one look each 15 minutes.
const LOOK_EVERY_MS: i64 = 15 * 60_000;
/// Several marks in a row become one write.
const SETTLE_MS: i64 = 20_000;
const DAY_MS: i64 = 86_400_000;
const LISTS: [&str; 5] = ["watching", "completed", "hold", "dropped", "plantowatch"];
const EPISODES: &str = "extended=full,full_anime_seasons,full_seasons_tmdb&episode_watched_at=yes";

pub struct SimklConfig {
    pub repo: Arc<dyn WatchSyncRepo>,
    pub settings: Arc<dyn SettingRepo>,
    pub shelf: Arc<dyn WatchShelf>,
    pub seal: Seal,
    /// Unix milliseconds.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub version: String,
    /// Tests only: an imitation of Simkl. `None`: the one fixed address.
    pub imitation: Option<String>,
}

/// Films and episodes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub films: u32,
    pub episodes: u32,
}

/// What the first sync would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Look {
    pub to_server: Count,
    pub to_simkl: Count,
}

/// The sign-in that waits for the person at simkl.com.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub user_code: String,
    pub url: String,
    pub ends_at: i64,
}

/// What the person sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimklView {
    /// The administrator has set the client id.
    pub available: bool,
    /// `unlinked`, `connecting`, `checking`, or a [`WatchLinkState`].
    pub state: &'static str,
    pub code: Option<Code>,
    pub look: Option<Look>,
    pub username: Option<String>,
    pub last_ok_at: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Default)]
struct Due {
    at: i64,
    /// Look at Simkl too, not only at what is new here.
    look: bool,
    /// Also when the last look is fresh.
    force: bool,
}

#[derive(Default)]
struct Person {
    looked_at: i64,
    /// Everything watched here up to then is sent; `None` since the start: compare all.
    sent_upto: Option<i64>,
    full_at: i64,
    failures: u32,
    /// The library has new titles: look for what waits.
    shelf_moved: bool,
}

struct Inner {
    c: SimklConfig,
    http: Option<reqwest::Client>,
    codes: Mutex<HashMap<Id, Code>>,
    looks: Mutex<HashMap<Id, Look>>,
    people: Mutex<HashMap<Id, Person>>,
    due: Mutex<HashMap<Id, Due>>,
    wake: Notify,
    /// One call at a time for the whole server.
    line: tokio::sync::Mutex<()>,
    /// Held while a link row is read and written back.
    row: Mutex<()>,
    refused: OnceLock<OnRefused>,
}

/// Cheap to clone.
#[derive(Clone)]
pub struct Simkl {
    i: Arc<Inner>,
}

/// The link ended while a sync ran: stop, there is nothing to report.
enum Stop {
    Gone,
    Failed(Outcome),
}

impl From<Outcome> for Stop {
    fn from(o: Outcome) -> Self {
        Stop::Failed(o)
    }
}

impl From<EngineError> for Stop {
    fn from(e: EngineError) -> Self {
        Stop::Failed(Outcome::Retry {
            message: e.to_string(),
            after: None,
        })
    }
}

type Step<T> = std::result::Result<T, Stop>;

fn aad(user: Id) -> Vec<u8> {
    format!("watch:{user}:{SERVICE}").into_bytes()
}

fn external() -> EngineError {
    EngineError::External {
        provider: SERVICE.into(),
    }
}

fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn count<'a>(titles: impl Iterator<Item = &'a ShelfTitle>) -> Count {
    let mut n = Count::default();
    for t in titles {
        if t.episode.is_some() {
            n.episodes += 1;
        } else {
            n.films += 1;
        }
    }
    n
}

/// The access and the refresh token and when the first one ends.
struct Tokens {
    access: String,
    refresh: String,
    ends_at: i64,
}

fn tokens(v: &Value, now: i64, old_refresh: Option<&str>) -> Option<Tokens> {
    let secs = v.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    Some(Tokens {
        access: text(v, "access_token")?,
        refresh: text(v, "refresh_token").or_else(|| old_refresh.map(str::to_owned))?,
        ends_at: now.saturating_add(secs.saturating_mul(1000)),
    })
}

impl Simkl {
    pub fn new(c: SimklConfig) -> Simkl {
        let http = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(TIMEOUT)
            .user_agent(format!("{APP}/{}", c.version))
            .build()
            .ok();
        Simkl {
            i: Arc::new(Inner {
                c,
                http,
                codes: Mutex::default(),
                looks: Mutex::default(),
                people: Mutex::default(),
                due: Mutex::default(),
                wake: Notify::new(),
                line: tokio::sync::Mutex::new(()),
                row: Mutex::new(()),
                refused: OnceLock::new(),
            }),
        }
    }

    /// Who tells the person that a link ended (once; a second call is ignored).
    pub fn on_refused(&self, f: OnRefused) {
        let _ = self.i.refused.set(f);
    }

    fn now(&self) -> i64 {
        (self.i.c.clock)()
    }

    async fn off<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let i = Arc::clone(&self.i);
        tokio::task::spawn_blocking(move || f(&i))
            .await
            .map_err(|_| EngineError::Io("task failed".into()))?
    }

    // ---- the administrator's side ----

    /// The id of the app at Simkl (public, not a secret).
    pub fn client_id(&self) -> Option<String> {
        self.i
            .c
            .settings
            .get(K_CLIENT)
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.is_empty())
    }

    pub fn set_client_id(&self, id: &str) -> Result<()> {
        let id = id.trim();
        if id.is_empty() {
            return self.i.c.settings.remove(K_CLIENT);
        }
        if id.len() > 200
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        {
            return Err(EngineError::invalid(
                "simklClientId",
                "this is not a Simkl client id",
            ));
        }
        let now = self.now();
        self.i.c.settings.set(K_CLIENT, Value::from(id), now)
    }

    // ---- the person's side ----

    pub fn view(&self, user: Id) -> Result<SimklView> {
        let link = self.i.c.repo.watch_link(user, SERVICE)?;
        let now = self.now();
        let code = lock(&self.i.codes)
            .get(&user)
            .filter(|c| c.ends_at > now)
            .cloned();
        let look = lock(&self.i.looks).get(&user).copied();
        let state = match &link {
            _ if code.is_some() => "connecting",
            None => "unlinked",
            Some(l) if l.state == WatchLinkState::Preview && look.is_none() => "checking",
            Some(l) => l.state.as_str(),
        };
        // After a restart nobody has counted yet. A look that failed has its own next time.
        if state == "checking"
            && !lock(&self.i.due).contains_key(&user)
            && lock(&self.i.people)
                .get(&user)
                .is_none_or(|p| p.failures == 0)
            && self.i.line.try_lock().is_ok()
        {
            self.nudge(user, 0, false);
        }
        Ok(SimklView {
            available: self.client_id().is_some(),
            state,
            look: look.filter(|_| state == WatchLinkState::Preview.as_str()),
            code,
            username: link.as_ref().and_then(|l| l.username.clone()),
            last_ok_at: link.as_ref().and_then(|l| l.last_ok_at),
            last_error: link.and_then(|l| l.last_error),
        })
    }

    /// Asks Simkl for a code. A task waits for the person's yes there.
    pub async fn start(&self, user: Id) -> Result<()> {
        let client = self.client_id().ok_or_else(|| {
            EngineError::invalid("simkl", "the administrator has not set up Simkl yet")
        })?;
        let form = [("client_id", client.as_str()), ("scope", SCOPE)];
        let v = match self.form("/oauth2/device", &form).await {
            Ok((200 | 201, v)) => v,
            Ok((401, _)) => {
                return Err(EngineError::invalid(
                    "simkl",
                    "Simkl does not know this client id",
                ));
            }
            _ => return Err(external()),
        };
        let (Some(device), Some(user_code)) = (text(&v, "device_code"), text(&v, "user_code"))
        else {
            return Err(external());
        };
        let secs = v.get("expires_in").and_then(Value::as_i64).unwrap_or(900);
        let code = Code {
            // The page opens in the person's browser: only ever Simkl's own.
            url: text(&v, "verification_uri_complete")
                .filter(|u| u.starts_with(SITE))
                .unwrap_or_else(|| format!("{SITE}pin?user_code={}", percent_encode(&user_code))),
            user_code,
            ends_at: self.now() + secs.clamp(30, 900) * 1000,
        };
        lock(&self.i.codes).insert(user, code.clone());
        let wait = v.get("interval").and_then(Value::as_u64).unwrap_or(5);
        let me = self.clone();
        tokio::spawn(async move {
            me.wait_for_yes(user, &client, &device, &code, wait.clamp(1, 60))
                .await;
        });
        Ok(())
    }

    /// The person gives up waiting.
    pub fn cancel(&self, user: Id) {
        lock(&self.i.codes).remove(&user);
    }

    async fn wait_for_yes(&self, user: Id, client: &str, device: &str, code: &Code, mut secs: u64) {
        let waits = || lock(&self.i.codes).get(&user) == Some(code) && self.now() < code.ends_at;
        loop {
            tokio::time::sleep(Duration::from_millis(secs * 1000 + 50)).await;
            if !waits() {
                break;
            }
            let form = [
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client),
                ("device_code", device),
            ];
            let (status, v) = match self.form("/oauth2/token", &form).await {
                Ok(a) => a,
                Err(_) => continue,
            };
            if let Some(t) = tokens(&v, self.now(), None).filter(|_| status < 300) {
                // A yes that comes after the person gave up is no yes.
                if waits() {
                    self.linked(user, t, &v).await;
                }
                break;
            }
            match v.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => {}
                Some("slow_down") => secs += 5,
                _ if status >= 500 || status == 429 => secs += 5,
                _ => break,
            }
        }
        let mut codes = lock(&self.i.codes);
        if codes.get(&user) == Some(code) {
            codes.remove(&user);
        }
    }

    async fn linked(&self, user: Id, t: Tokens, answer: &Value) {
        let can_write = text(answer, "scope").is_none_or(|s| s.contains("media:write"));
        let now = self.now();
        let sealed = self.sealed(user, &t);
        let done = self
            .off(move |i| {
                let _row = lock(&i.row);
                // Another account may stand behind the new link: what was known counts no more.
                i.c.repo.delete_watch_link(user, SERVICE)?;
                i.c.repo.put_watch_link(&WatchLink {
                    user_id: user,
                    service: SERVICE.into(),
                    secret_sealed: sealed,
                    expires_at: t.ends_at,
                    username: None,
                    state: if can_write {
                        WatchLinkState::Preview
                    } else {
                        WatchLinkState::Refused
                    },
                    snapshot: None,
                    linked_at: now,
                    last_ok_at: None,
                    last_error: None,
                })
            })
            .await;
        if let Err(e) = done {
            tracing::warn!(error = %e, "the link to Simkl was not stored");
            return;
        }
        lock(&self.i.looks).remove(&user);
        lock(&self.i.people).remove(&user);
        self.nudge(user, 0, true);
    }

    /// The yes to the numbers of the first look, or going on after a pause.
    pub fn resume(&self, user: Id) -> Result<()> {
        let counted = lock(&self.i.looks).contains_key(&user);
        let mut early = false;
        self.change(user, |l| match l.state {
            WatchLinkState::Refused => {}
            WatchLinkState::Preview if !counted => early = true,
            _ => l.state = WatchLinkState::On,
        })?;
        if early {
            return Err(EngineError::invalid(
                "simkl",
                "the numbers are not there yet",
            ));
        }
        self.sync_now(user);
        Ok(())
    }

    pub fn pause(&self, user: Id) -> Result<()> {
        self.change(user, |l| {
            if l.state == WatchLinkState::On {
                l.state = WatchLinkState::Paused;
            }
        })
    }

    pub fn sync_now(&self, user: Id) {
        self.nudge(user, 0, true);
    }

    /// Ends the link here and at Simkl. What is marked watched stays, here and there.
    pub async fn unlink(&self, user: Id) -> Result<()> {
        self.cancel(user);
        let link = self
            .off(move |i| {
                let _row = lock(&i.row);
                let l = i.c.repo.watch_link(user, SERVICE)?;
                i.c.repo.delete_watch_link(user, SERVICE)?;
                Ok(l)
            })
            .await?;
        lock(&self.i.looks).remove(&user);
        lock(&self.i.people).remove(&user);
        if let (Some((_, refresh)), Some(client)) =
            (link.and_then(|l| self.open(&l)), self.client_id())
        {
            let me = self.clone();
            tokio::spawn(async move {
                let form = [("client_id", client.as_str()), ("token", refresh.as_str())];
                let _ = me.form("/oauth2/revoke", &form).await;
            });
        }
        Ok(())
    }

    fn change(&self, user: Id, f: impl FnOnce(&mut WatchLink)) -> Result<()> {
        let _row = lock(&self.i.row);
        let mut l = self
            .i
            .c
            .repo
            .watch_link(user, SERVICE)?
            .ok_or(EngineError::NotFound)?;
        f(&mut l);
        self.i.c.repo.put_watch_link(&l)
    }

    fn sealed(&self, user: Id, t: &Tokens) -> Vec<u8> {
        let plain = format!("{}\n{}", t.access, t.refresh);
        self.i.c.seal.seal(&plain, &aad(user))
    }

    fn open(&self, l: &WatchLink) -> Option<(String, String)> {
        let plain = self.i.c.seal.open(&l.secret_sealed, &aad(l.user_id))?;
        let (a, r) = plain.split_once('\n')?;
        Some((a.to_owned(), r.to_owned()))
    }

    // ---- when to sync ----

    /// The person opened the start page.
    pub fn opened(&self, user: Id) {
        let fresh = lock(&self.i.people)
            .get(&user)
            .is_some_and(|p| self.now() - p.looked_at < LOOK_EVERY_MS);
        if !fresh && self.client_id().is_some() {
            let mut due = lock(&self.i.due);
            let d = due.entry(user).or_insert(Due {
                at: self.now(),
                ..Due::default()
            });
            d.look = true;
            drop(due);
            self.i.wake.notify_one();
        }
    }

    fn nudge(&self, user: Id, wait_ms: i64, force: bool) {
        let at = self.now() + wait_ms;
        let mut due = lock(&self.i.due);
        let d = due.entry(user).or_insert(Due {
            at,
            ..Due::default()
        });
        d.at = d.at.min(at);
        d.look |= force;
        d.force |= force;
        drop(due);
        self.i.wake.notify_one();
    }

    fn heard(&self, e: &Event) {
        match e {
            Event::UserDataChanged { user, .. } => self.nudge(*user, SETTLE_MS, false),
            // New titles: what was watched there may be here now.
            Event::LibraryChanged { added, .. } if !added.is_empty() => {
                let links = self.i.c.repo.watch_links(SERVICE).unwrap_or_default();
                for l in links.iter().filter(|l| l.state == WatchLinkState::On) {
                    lock(&self.i.people)
                        .entry(l.user_id)
                        .or_default()
                        .shelf_moved = true;
                    self.nudge(l.user_id, 3 * SETTLE_MS, false);
                }
            }
            _ => {}
        }
    }

    /// Starts the listener and the worker. Inside the runtime, once.
    pub fn spawn(&self, mut events: broadcast::Receiver<Event>) {
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(e) => {
                        let you = me.clone();
                        let _ = tokio::task::spawn_blocking(move || you.heard(&e)).await;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                me.run_due().await;
                let next = lock(&me.i.due).values().map(|d| d.at).min();
                let wait = next.map_or(3_600_000, |t| (t - me.now()).clamp(50, 3_600_000));
                tokio::select! {
                    () = me.i.wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(wait.unsigned_abs())) => {}
                }
            }
        });
    }

    /// Syncs everybody who is due. Public so tests drive it without the worker.
    pub async fn run_due(&self) {
        let now = self.now();
        let ready: Vec<(Id, Due)> = {
            let mut due = lock(&self.i.due);
            let ids: Vec<Id> = due
                .iter()
                .filter(|(_, d)| d.at <= now)
                .map(|(u, _)| *u)
                .collect();
            ids.into_iter()
                .filter_map(|u| Some((u, due.remove(&u)?)))
                .collect()
        };
        for (user, d) in ready {
            self.run(user, &d).await;
        }
    }

    async fn run(&self, user: Id, d: &Due) {
        let _line = self.i.line.lock().await;
        let link = self.off(move |i| i.c.repo.watch_link(user, SERVICE)).await;
        let Ok(Some(link)) = link else { return };
        let done = match link.state {
            WatchLinkState::Preview => self.first_look(&link).await,
            WatchLinkState::On => self.sync(&link, d).await,
            WatchLinkState::Paused | WatchLinkState::Refused => return,
        };
        let now = self.now();
        let (outcome, asked) = match done {
            Ok(asked) => (Outcome::Delivered, asked),
            Err(Stop::Gone) => return,
            Err(Stop::Failed(o)) => (o, true),
        };
        let (error, refused, retry) = match outcome {
            Outcome::Delivered => (None, false, None),
            Outcome::Retry { message, after } => (Some(message), false, Some(after)),
            Outcome::Fail(m) => (Some(m), false, None),
            Outcome::AuthRefused(m) => (Some(m), true, None),
        };
        let failures = {
            let mut people = lock(&self.i.people);
            let p = people.entry(user).or_default();
            p.failures = if error.is_some() { p.failures + 1 } else { 0 };
            p.failures
        };
        // Nothing was asked: nothing is known about the link.
        if asked {
            let (ok, e) = (error.is_none(), error.clone());
            let me = self.clone();
            let _ = self
                .off(move |_| {
                    me.change(user, |l| {
                        l.last_error = e;
                        if ok {
                            l.last_ok_at = Some(now);
                        }
                        if refused {
                            l.state = WatchLinkState::Refused;
                        }
                    })
                })
                .await;
        }
        if refused && let Some(tell) = self.i.refused.get() {
            tell(user, NAME);
        }
        if let Some(after) = retry {
            // One minute, two, four ... at most an hour.
            let back = (60_000_i64 << failures.saturating_sub(1).min(6)).min(3_600_000);
            let asked = after.map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
            let mut due = lock(&self.i.due);
            let at = now + back.max(asked);
            due.entry(user).or_insert(Due {
                at,
                look: d.look,
                force: d.force,
            });
        }
    }

    // ---- the sync ----

    /// Reads everything once and counts. Changes nothing here or there.
    async fn first_look(&self, link: &WatchLink) -> Step<bool> {
        let user = link.user_id;
        if link.snapshot.is_none() {
            let settings = self.get(link, concat!("/users", "/settings"), "").await?;
            let name = settings.get("user").and_then(|u| text(u, "name"));
            // Before the lists: what changes while they are read comes with the next look.
            let snapshot = self.get(link, "/sync/activities", "").await?;
            for kind in ["shows", "movies", "anime"] {
                for v in self.whole(link, kind).await? {
                    self.remember(link, &v).await?;
                }
            }
            self.write(link, move |l| {
                l.username = name;
                l.snapshot = Some(snapshot.to_string());
            })
            .await?;
        }
        let refs = self.refs(user).await?;
        let (here, _) = self.coming(user, &refs).await?;
        let there = self.going(user, &refs, 0).await?;
        let look = Look {
            to_server: count(here.iter().map(|(t, _)| t)),
            to_simkl: count(there.iter()),
        };
        lock(&self.i.people).entry(user).or_default().looked_at = self.now();
        lock(&self.i.looks).insert(user, look);
        Ok(true)
    }

    /// `false`: nothing to say, Simkl was not asked.
    async fn sync(&self, link: &WatchLink, d: &Due) -> Step<bool> {
        let user = link.user_id;
        let began = self.now();
        let (look, full, moved_shelf, since) = {
            let mut people = lock(&self.i.people);
            let p = people.entry(user).or_default();
            let full = p.sent_upto.is_none() || began - p.full_at > DAY_MS;
            (
                d.force || (d.look && began - p.looked_at >= LOOK_EVERY_MS),
                full,
                std::mem::take(&mut p.shelf_moved),
                if full { 0 } else { p.sent_upto.unwrap_or(0) },
            )
        };
        let new_there = look && self.pull(link).await?;
        if look {
            lock(&self.i.people).entry(user).or_default().looked_at = began;
        }
        let mut refs = self.refs(user).await?;
        if new_there || moved_shelf || full {
            let (mark, settled) = self.coming(user, &refs).await?;
            let marks: Vec<(Id, Option<i64>)> = mark.iter().map(|(t, at)| (t.item, *at)).collect();
            self.alive(link).await?;
            self.off(move |i| i.c.shelf.mark(user, &marks)).await?;
            self.settle(link, &mut refs, mark.iter().map(|(t, _)| t).chain(&settled))
                .await?;
        }
        let there = self.going(user, &refs, since).await?;
        for (n, part) in there.chunks(BATCH).enumerate() {
            if n > 0 {
                tokio::time::sleep(WRITE_GAP).await;
            }
            self.alive(link).await?;
            // Titles Simkl does not know come back as `not_found`: they count as settled too,
            // another try tomorrow would end the same way.
            self.post(link, "/sync/history", &wire::history(part))
                .await?;
            self.settle(link, &mut refs, part.iter()).await?;
        }
        let mut people = lock(&self.i.people);
        let p = people.entry(user).or_default();
        p.sent_upto = Some(began);
        if full {
            p.full_at = began;
        }
        Ok(look || !there.is_empty())
    }

    /// Reads what changed there since the last time. `true`: there may be something for here.
    async fn pull(&self, link: &WatchLink) -> Step<bool> {
        let old: Option<Value> = link
            .snapshot
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let new = self.get(link, "/sync/activities", "").await?;
        let Some((old, from)) = old.and_then(|o| {
            let from = text(&o, "all")?;
            Some((o, from))
        }) else {
            for kind in ["shows", "movies", "anime"] {
                for v in self.whole(link, kind).await? {
                    self.remember(link, &v).await?;
                }
            }
            self.write(link, move |l| l.snapshot = Some(new.to_string()))
                .await?;
            return Ok(true);
        };
        if old.get("all") == new.get("all") {
            return Ok(false);
        }
        let moved = wire::moved(&old, &new);
        if moved {
            let since = format!(
                "date_from={}&{EPISODES}&include_all_episodes=yes",
                percent_encode(&from)
            );
            let v = self.get(link, "/sync/all-items", &since).await?;
            self.remember(link, &v).await?;
        }
        self.write(link, move |l| l.snapshot = Some(new.to_string()))
            .await?;
        Ok(moved)
    }

    /// Every list of one kind; in parts when Simkl calls it too much for one answer.
    async fn whole(&self, link: &WatchLink, kind: &str) -> Step<Vec<Value>> {
        let all = format!("{EPISODES}&include_all_episodes=yes");
        let path = format!("/sync/all-items/{kind}");
        if let Some(v) = self.part(link, &path, &all).await? {
            return Ok(vec![v]);
        }
        let mut out = Vec::new();
        for list in LISTS {
            if kind == "movies" && matches!(list, "watching" | "hold") {
                continue;
            }
            let path = format!("{path}/{list}");
            let v = match self.part(link, &path, &all).await? {
                Some(v) => Some(v),
                None => {
                    let own = format!("{EPISODES}&include_all_episodes=original");
                    self.part(link, &path, &own).await?
                }
            };
            out.push(v.ok_or_else(|| Outcome::Fail("the list is too long".into()))?);
        }
        Ok(out)
    }

    /// `None`: too much for one answer.
    async fn part(&self, link: &WatchLink, path: &str, query: &str) -> Step<Option<Value>> {
        match self.get(link, path, query).await {
            Ok(v) => Ok(Some(v)),
            Err(Stop::Failed(Outcome::Fail(m))) if m == "max_items" => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Notes what is watched there and was not known.
    async fn remember(&self, link: &WatchLink, v: &Value) -> Step<()> {
        let refs = self.refs(link.user_id).await?;
        let mut new = HashMap::new();
        for group in wire::watched(v) {
            // Known under one of its ids: the others join it.
            let settled = group
                .iter()
                .any(|r| refs.get(&r.key).is_some_and(|k| !k.waiting));
            for mut r in group {
                if !refs.contains_key(&r.key) {
                    r.waiting = !settled;
                    new.insert(r.key.clone(), r);
                }
            }
        }
        self.put_refs(link, new.into_values().collect()).await
    }

    async fn refs(&self, user: Id) -> Step<HashMap<String, WatchRef>> {
        let all = self
            .off(move |i| i.c.repo.watch_refs(user, SERVICE))
            .await?;
        Ok(all.into_iter().map(|r| (r.key.clone(), r)).collect())
    }

    /// The titles here that Simkl holds as watched and nobody looked at yet: those to mark with
    /// their time, and those that need nothing.
    async fn coming(
        &self,
        user: Id,
        refs: &HashMap<String, WatchRef>,
    ) -> Step<(Vec<(ShelfTitle, Option<i64>)>, Vec<ShelfTitle>)> {
        let keys: Vec<String> = refs
            .values()
            .filter(|r| r.waiting)
            .map(|r| r.key.clone())
            .collect();
        if keys.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let found = self.off(move |i| i.c.shelf.find(user, &keys)).await?;
        let (mut mark, mut rest) = (Vec::new(), Vec::new());
        for t in found {
            let known = t.keys.iter().filter_map(|k| refs.get(k));
            let at = known.filter_map(|r| r.at).max();
            // Begun here after it was watched there: the person watches it again.
            let again = t.begun && t.last_played_at.is_some_and(|l| at.is_none_or(|a| l > a));
            if t.played || again {
                rest.push(t);
            } else {
                mark.push((t, at));
            }
        }
        Ok((mark, rest))
    }

    /// What was watched here and Simkl is not known to hold.
    async fn going(
        &self,
        user: Id,
        refs: &HashMap<String, WatchRef>,
        since: i64,
    ) -> Step<Vec<ShelfTitle>> {
        let mut all = self.off(move |i| i.c.shelf.watched(user, since)).await?;
        let mut seen = std::collections::HashSet::new();
        all.retain(|t| {
            !t.keys.iter().any(|k| refs.contains_key(k))
                && t.keys.first().is_some_and(|k| seen.insert(k.clone()))
        });
        Ok(all)
    }

    async fn settle<'a>(
        &self,
        link: &WatchLink,
        refs: &mut HashMap<String, WatchRef>,
        titles: impl Iterator<Item = &'a ShelfTitle>,
    ) -> Step<()> {
        let done: Vec<WatchRef> = titles
            .flat_map(|t| t.keys.iter().map(|k| (k, t.last_played_at)))
            .map(|(k, at)| WatchRef {
                key: k.clone(),
                at: refs.get(k).map_or(at, |r| r.at),
                waiting: false,
            })
            .collect();
        for r in &done {
            refs.insert(r.key.clone(), r.clone());
        }
        self.put_refs(link, done).await
    }

    /// The link is still the one this sync began with and was not paused.
    fn same(i: &Inner, link: &WatchLink) -> Result<Option<WatchLink>> {
        Ok(i.c
            .repo
            .watch_link(link.user_id, SERVICE)?
            .filter(|l| l.linked_at == link.linked_at && l.state == link.state))
    }

    async fn alive(&self, link: &WatchLink) -> Step<()> {
        let was = link.clone();
        match self.off(move |i| Self::same(i, &was)).await? {
            Some(_) => Ok(()),
            None => Err(Stop::Gone),
        }
    }

    async fn write(
        &self,
        link: &WatchLink,
        f: impl FnOnce(&mut WatchLink) + Send + 'static,
    ) -> Step<()> {
        let was = link.clone();
        let done = self
            .off(move |i| {
                let _row = lock(&i.row);
                let Some(mut l) = Self::same(i, &was)? else {
                    return Ok(false);
                };
                f(&mut l);
                i.c.repo.put_watch_link(&l)?;
                Ok(true)
            })
            .await?;
        if done { Ok(()) } else { Err(Stop::Gone) }
    }

    async fn put_refs(&self, link: &WatchLink, refs: Vec<WatchRef>) -> Step<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let was = link.clone();
        let done = self
            .off(move |i| {
                let _row = lock(&i.row);
                if Self::same(i, &was)?.is_none() {
                    return Ok(false);
                }
                i.c.repo.put_watch_refs(was.user_id, SERVICE, refs)?;
                Ok(true)
            })
            .await?;
        if done { Ok(()) } else { Err(Stop::Gone) }
    }

    // ---- calls ----

    fn base(&self) -> &str {
        self.i.c.imitation.as_deref().unwrap_or(API)
    }

    async fn send(
        &self,
        b: reqwest::RequestBuilder,
    ) -> std::result::Result<(u16, Option<Duration>, Value), Outcome> {
        let mut resp = b.send().await.map_err(|e| net_error(&e))?;
        let (status, after) = (resp.status().as_u16(), retry_after(&resp));
        let mut body = Vec::new();
        while let Some(part) = resp.chunk().await.map_err(|e| net_error(&e))? {
            if body.len() + part.len() > MAX_BODY {
                return Err(Outcome::Fail("the answer is too long".into()));
            }
            body.extend_from_slice(&part);
        }
        // Parsing tens of megabytes must not hold up the others.
        let v = tokio::task::spawn_blocking(move || serde_json::from_slice(&body))
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .unwrap_or(Value::Null);
        Ok((status, after, v))
    }

    async fn form(
        &self,
        path: &str,
        fields: &[(&str, &str)],
    ) -> std::result::Result<(u16, Value), Outcome> {
        let http = self.http()?;
        let body = fields
            .iter()
            .map(|(k, v)| format!("{k}={}", percent_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let b = http
            .post(format!("{}{path}", self.base()))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body);
        let (status, _, v) = self.send(b).await?;
        Ok((status, v))
    }

    fn http(&self) -> std::result::Result<&reqwest::Client, Outcome> {
        self.i
            .http
            .as_ref()
            .ok_or_else(|| Outcome::Fail("no connection to the outside".into()))
    }

    async fn get(&self, link: &WatchLink, path: &str, query: &str) -> Step<Value> {
        self.call(link, path, query, None).await
    }

    async fn post(&self, link: &WatchLink, path: &str, body: &Value) -> Step<Value> {
        self.call(link, path, "", Some(body.to_string())).await
    }

    async fn call(
        &self,
        link: &WatchLink,
        path: &str,
        query: &str,
        body: Option<String>,
    ) -> Step<Value> {
        let client = self.client_id().ok_or_else(no_client)?;
        let more = if query.is_empty() { "" } else { "&" };
        let url = format!(
            "{}{path}?client_id={}&app-name={APP}&app-version={}{more}{query}",
            self.base(),
            percent_encode(&client),
            percent_encode(&self.i.c.version),
        );
        let mut renewed = false;
        loop {
            let access = self.access(link, renewed).await?;
            let http = self.http()?;
            let b = match &body {
                Some(b) => http.post(&url).body(b.clone()),
                None => http.get(&url),
            };
            let b = b
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {access}"));
            let (status, after, v) = self.send(b).await?;
            let code = text(&v, "error").unwrap_or_default();
            return Err(Stop::Failed(match status {
                200..=299 => return Ok(v),
                401 if !renewed => {
                    renewed = true;
                    continue;
                }
                401 => Outcome::AuthRefused("Simkl does not accept the link any more".into()),
                // Another write of this person runs there.
                400 if code == "rate_limit" => busy(status, after),
                400 if code == "max_items" => Outcome::Fail(code),
                408 | 425 | 429 | 500..=599 => busy(status, after),
                412 => no_client(),
                _ => Outcome::Fail(format!("Simkl answered {status}")),
            }));
        }
    }

    /// The access token, renewed when it ends within a day or was refused.
    async fn access(&self, link: &WatchLink, renew: bool) -> Step<String> {
        let was = link.clone();
        let now_link = self
            .off(move |i| Self::same(i, &was))
            .await?
            .ok_or(Stop::Gone)?;
        let Some((access, refresh)) = self.open(&now_link) else {
            // The key file of the server is another one.
            return Err(Outcome::AuthRefused("the stored link can not be read".into()).into());
        };
        let now = self.now();
        if !renew && now_link.expires_at - now > DAY_MS {
            return Ok(access);
        }
        let client = self.client_id().ok_or_else(no_client)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", client.as_str()),
            ("refresh_token", refresh.as_str()),
        ];
        let (status, v) = self.form("/oauth2/token", &form).await?;
        if let Some(t) = tokens(&v, now, Some(&refresh)).filter(|_| status < 300) {
            let sealed = self.sealed(link.user_id, &t);
            self.write(link, move |l| {
                l.secret_sealed = sealed;
                l.expires_at = t.ends_at;
            })
            .await?;
            return Ok(t.access);
        }
        Err(Stop::Failed(match text(&v, "error").as_deref() {
            Some("invalid_grant") => {
                Outcome::AuthRefused("Simkl does not accept the link any more".into())
            }
            Some("invalid_client") => no_client(),
            _ => busy(status, None),
        }))
    }
}

fn busy(status: u16, after: Option<Duration>) -> Outcome {
    Outcome::Retry {
        message: format!("Simkl answered {status}"),
        after,
    }
}

/// The administrator's part is missing or wrong: the person's link is fine.
fn no_client() -> Outcome {
    Outcome::Retry {
        message: "Simkl is not set up on this server".into(),
        after: Some(Duration::from_secs(3600)),
    }
}
