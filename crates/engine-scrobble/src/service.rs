use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use engine_domain::{
    EngineError, Id, PlayNote, PlaySink, Result, SCROBBLE_WAIT_MAX_MS, ScrobbleAccount,
    ScrobbleJob, ScrobbleRepo, ScrobbleService, SettingRepo,
};
use engine_requests::crypto::Seal;
use engine_requests::net::{PinnedResolver, check_fetch_url};
use tokio::sync::{Notify, mpsc};

use crate::lastfm::{self, Keys};
use crate::listen::{Listen, TrackLookup, TrackMeta};
use crate::listenbrainz;
use crate::outcome::Outcome;
use crate::tracker::{Action, Tracker};

const DEFAULT_LB: &str = "https://api.listenbrainz.org";
const DEFAULT_LASTFM: &str = "https://ws.audioscrobbler.com/2.0/";
const DEFAULT_LASTFM_AUTH: &str = "https://www.last.fm/api/auth/";

const K_LASTFM_KEY: &str = "scrobble.lastfm.api_key";
const K_LASTFM_SECRET: &str = "scrobble.lastfm.secret";
const K_LB_URL: &str = "scrobble.listenbrainz.url";
const K_LASTFM_URL: &str = "scrobble.lastfm.url";

/// The age after which a listen is given up (Last.fm takes nothing older either).
const MAX_AGE_MS: i64 = 14 * 24 * 3_600_000;
const BATCH: u32 = 25;
const STATE_TTL_MS: i64 = 10 * 60_000;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

pub struct ScrobbleConfig {
    pub repo: Arc<dyn ScrobbleRepo>,
    /// Admin settings (the Last.fm key and secret, service addresses).
    pub settings: Arc<dyn SettingRepo>,
    pub lookup: Arc<dyn TrackLookup>,
    pub seal: Seal,
    /// Unix milliseconds.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub version: String,
}

struct Inner {
    cfg: ScrobbleConfig,
    http: Option<reqwest::Client>,
    tx: mpsc::UnboundedSender<PlayNote>,
    rx: Mutex<Option<mpsc::UnboundedReceiver<PlayNote>>>,
    tracker: Mutex<Tracker>,
    /// user -> (checked at, has an enabled link)
    linked: Mutex<HashMap<Id, (i64, bool)>>,
    metas: Mutex<HashMap<Id, Option<TrackMeta>>>,
    /// Last.fm sign-in in progress: state -> (user, expires at).
    pending: Mutex<HashMap<String, (Id, i64)>>,
    wake: Notify,
    refused: OnceLock<OnRefused>,
}

/// Told once when a service does not accept a link any more: the person and the service's name.
pub type OnRefused = Arc<dyn Fn(Id, &'static str) + Send + Sync>;

/// Cheap to clone.
#[derive(Clone)]
pub struct Scrobbler {
    inner: Arc<Inner>,
}

/// What the person sees of one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountView {
    pub service: ScrobbleService,
    pub linked: bool,
    pub enabled: bool,
    pub username: Option<String>,
    pub last_ok_at: Option<i64>,
    pub last_error: Option<String>,
    pub pending: u32,
}

/// The admin's side: the Last.fm application and the service addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminConfig {
    pub lastfm_api_key: Option<String>,
    pub lastfm_secret_set: bool,
    pub listenbrainz_url: String,
    pub lastfm_url: String,
}

/// `None` leaves a value, `Some("")` clears it back to the default.
#[derive(Debug, Clone, Default)]
pub struct AdminPatch {
    pub lastfm_api_key: Option<String>,
    pub lastfm_secret: Option<String>,
    pub listenbrainz_url: Option<String>,
    pub lastfm_url: Option<String>,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn aad(user: Id, service: ScrobbleService) -> Vec<u8> {
    format!("scrobble:{user}:{}", service.as_str()).into_bytes()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

pub fn md5_hex(data: &[u8]) -> String {
    use md5::{Digest, Md5};
    hex(&Md5::digest(data))
}

/// RFC 3986 percent-encoding of everything but unreserved characters.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn backoff_ms(attempts: u32) -> i64 {
    // 30 s, 1 min, 2 min ... at most 1 h.
    (30_000_i64 << attempts.min(7)).min(SCROBBLE_WAIT_MAX_MS)
}

fn external() -> EngineError {
    EngineError::External {
        provider: "scrobbling".into(),
    }
}

impl Scrobbler {
    pub fn new(cfg: ScrobbleConfig) -> Scrobbler {
        let http = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(SEND_TIMEOUT)
            .user_agent("Swiftly-Engine-Scrobbler")
            .build()
            .ok();
        let (tx, rx) = mpsc::unbounded_channel();
        Scrobbler {
            inner: Arc::new(Inner {
                cfg,
                http,
                tx,
                rx: Mutex::new(Some(rx)),
                tracker: Mutex::new(Tracker::default()),
                linked: Mutex::new(HashMap::new()),
                metas: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                wake: Notify::new(),
                refused: OnceLock::new(),
            }),
        }
    }

    fn now(&self) -> i64 {
        (self.inner.cfg.clock)()
    }

    /// Who tells the person that a link ended (once; a second call is ignored).
    pub fn on_refused(&self, f: OnRefused) {
        let _ = self.inner.refused.set(f);
    }

    /// Starts the report listener and the queue worker. Inside the runtime; a second call does nothing.
    pub fn spawn(&self) {
        let Some(mut rx) = lock(&self.inner.rx).take() else {
            return;
        };
        let me = self.clone();
        tokio::spawn(async move {
            while let Some(note) = rx.recv().await {
                me.handle(note).await;
            }
        });
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                me.run_queue_once().await;
                let wait = {
                    let repo = Arc::clone(&me.inner.cfg.repo);
                    let next = tokio::task::spawn_blocking(move || repo.queue_next_at())
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .flatten();
                    match next {
                        Some(t) => (t - me.now()).clamp(0, 60_000),
                        None => 60_000,
                    }
                };
                tokio::select! {
                    () = me.inner.wake.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(wait.unsigned_abs())) => {}
                }
            }
        });
    }

    async fn blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(Arc<dyn ScrobbleRepo>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let repo = Arc::clone(&self.inner.cfg.repo);
        tokio::task::spawn_blocking(move || f(repo))
            .await
            .map_err(|_| EngineError::Io("task failed".into()))?
    }

    fn forget_linked(&self, user: Id) {
        lock(&self.inner.linked).remove(&user);
    }

    async fn has_link(&self, user: Id) -> bool {
        let now = self.now();
        if let Some((at, v)) = lock(&self.inner.linked).get(&user).copied()
            && now - at < 30_000
        {
            return v;
        }
        let v = self
            .blocking(move |r| r.scrobble_accounts(user))
            .await
            .map(|a| a.iter().any(|a| a.enabled))
            .unwrap_or(false);
        lock(&self.inner.linked).insert(user, (now, v));
        v
    }

    async fn meta_of(&self, item: Id) -> Option<TrackMeta> {
        if let Some(m) = lock(&self.inner.metas).get(&item) {
            return m.clone();
        }
        let lookup = Arc::clone(&self.inner.cfg.lookup);
        let m = tokio::task::spawn_blocking(move || lookup.track(item))
            .await
            .ok()
            .flatten();
        let mut c = lock(&self.inner.metas);
        if c.len() > 2000 {
            c.clear();
        }
        c.insert(item, m.clone());
        m
    }

    /// One report of a music track. Public so tests drive it without the channel.
    pub async fn handle(&self, note: PlayNote) {
        if !self.has_link(note.user).await {
            return;
        }
        let Some(meta) = self.meta_of(note.item).await else {
            return;
        };
        let actions = lock(&self.inner.tracker).feed(&note, meta);
        for a in actions {
            match a {
                Action::NowPlaying(user, m) => {
                    let me = self.clone();
                    tokio::spawn(async move { me.now_playing(user, m).await });
                }
                Action::Scrobble(user, l) => self.queue(user, l).await,
            }
        }
    }

    async fn queue(&self, user: Id, l: Listen) {
        let Ok(payload) = serde_json::to_string(&l) else {
            return;
        };
        let now = self.now();
        let accounts = self
            .blocking(move |r| r.scrobble_accounts(user))
            .await
            .unwrap_or_default();
        for a in accounts.into_iter().filter(|a| a.enabled) {
            let mut id = [0u8; 16];
            rand::RngCore::fill_bytes(&mut rand::rng(), &mut id);
            let job = ScrobbleJob {
                id: Id::from_bytes(id),
                user_id: user,
                service: a.service,
                payload: payload.clone(),
                attempts: 0,
                next_at: now,
                created_at: now,
                last_error: None,
            };
            if let Err(e) = self.blocking(move |r| r.queue_push(&job)).await {
                tracing::warn!(error = %e, "could not queue a scrobble");
            }
        }
        self.inner.wake.notify_one();
    }

    async fn now_playing(&self, user: Id, m: TrackMeta) {
        let Some(http) = self.inner.http.as_ref() else {
            return;
        };
        let accounts = self
            .blocking(move |r| r.scrobble_accounts(user))
            .await
            .unwrap_or_default();
        for a in accounts.into_iter().filter(|a| a.enabled) {
            let Some(secret) = self
                .inner
                .cfg
                .seal
                .open(&a.secret_sealed, &aad(user, a.service))
            else {
                continue;
            };
            let outcome = match a.service {
                ScrobbleService::ListenBrainz => {
                    let body = listenbrainz::body_now(&m, &self.inner.cfg.version);
                    listenbrainz::submit(http, &self.lb_base(), &secret, &body).await
                }
                ScrobbleService::LastFm => {
                    let Some((key, shared)) = self.lastfm_keys() else {
                        continue;
                    };
                    let keys = Keys {
                        api_key: &key,
                        secret: &shared,
                    };
                    let p = lastfm::now_params(&m, &secret, &keys);
                    lastfm::send(http, &self.lastfm_base(), &p, &keys).await
                }
            };
            if !matches!(outcome, Outcome::Delivered) {
                // Now playing is a courtesy: no retry, no queue.
                tracing::debug!(service = a.service.as_str(), "now playing not delivered");
            }
        }
    }

    /// Sends every listen that is due. Returns how many it looked at.
    pub async fn run_queue_once(&self) -> usize {
        let now = self.now();
        let jobs = self
            .blocking(move |r| r.queue_due(now, BATCH))
            .await
            .unwrap_or_default();
        let n = jobs.len();
        for j in jobs {
            self.send_job(j).await;
        }
        n
    }

    async fn send_job(&self, j: ScrobbleJob) {
        let now = self.now();
        let (user, service, id) = (j.user_id, j.service, j.id);
        let account = self
            .blocking(move |r| r.scrobble_account(user, service))
            .await
            .ok()
            .flatten();
        let Some(a) = account.filter(|a| a.enabled) else {
            let _ = self.blocking(move |r| r.queue_done(id)).await;
            return;
        };
        let listen: Option<Listen> = serde_json::from_str(&j.payload).ok();
        let secret = self
            .inner
            .cfg
            .seal
            .open(&a.secret_sealed, &aad(user, service));
        let (Some(listen), Some(secret), Some(http)) = (listen, secret, self.inner.http.as_ref())
        else {
            let _ = self.blocking(move |r| r.queue_done(id)).await;
            return;
        };
        let outcome = match service {
            ScrobbleService::ListenBrainz => {
                let body = listenbrainz::body_single(&listen, &self.inner.cfg.version);
                listenbrainz::submit(http, &self.lb_base(), &secret, &body).await
            }
            ScrobbleService::LastFm => match self.lastfm_keys() {
                Some((key, shared)) => {
                    let keys = Keys {
                        api_key: &key,
                        secret: &shared,
                    };
                    let p = lastfm::scrobble_params(&listen, &secret, &keys);
                    lastfm::send(http, &self.lastfm_base(), &p, &keys).await
                }
                None => Outcome::Retry {
                    message: "Last.fm is not set up on this server".into(),
                    after: None,
                },
            },
        };
        match outcome {
            Outcome::Delivered => {
                let _ = self
                    .blocking(move |r| {
                        r.queue_done(id)?;
                        r.scrobble_set_state(user, service, true, Some(now), None)
                    })
                    .await;
            }
            Outcome::Retry { message, after } => {
                let attempts = j.attempts + 1;
                if now - j.created_at > MAX_AGE_MS {
                    let m = format!("given up: {message}");
                    let _ = self
                        .blocking(move |r| {
                            r.queue_done(id)?;
                            r.scrobble_set_state(user, service, true, None, Some(&m))
                        })
                        .await;
                    return;
                }
                let wait = after
                    .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
                    .max(backoff_ms(j.attempts));
                let next = now.saturating_add(wait);
                let _ = self
                    .blocking(move |r| {
                        r.queue_retry(id, attempts, next, &message)?;
                        r.scrobble_set_state(user, service, true, None, Some(&message))
                    })
                    .await;
            }
            Outcome::Fail(m) => {
                let _ = self
                    .blocking(move |r| {
                        r.queue_done(id)?;
                        r.scrobble_set_state(user, service, true, None, Some(&m))
                    })
                    .await;
            }
            Outcome::AuthRefused(m) => {
                // The service does not accept the link any more: stop sending, ask to link again.
                let _ = self
                    .blocking(move |r| {
                        r.queue_done(id)?;
                        r.scrobble_set_state(user, service, false, None, Some(&m))
                    })
                    .await;
                self.forget_linked(user);
                if let Some(tell) = self.inner.refused.get() {
                    tell(user, service.label());
                }
            }
        }
    }

    // ---- addresses and admin settings ----

    fn setting(&self, key: &str) -> Option<String> {
        self.inner
            .cfg
            .settings
            .get(key)
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.is_empty())
    }

    fn lb_base(&self) -> String {
        self.setting(K_LB_URL)
            .unwrap_or_else(|| DEFAULT_LB.to_owned())
    }

    fn lastfm_base(&self) -> String {
        self.setting(K_LASTFM_URL)
            .unwrap_or_else(|| DEFAULT_LASTFM.to_owned())
    }

    /// The web-auth page of the Last.fm-compatible service: the official one, or the address of
    /// a custom service with `/api/auth/`.
    fn lastfm_auth_base(&self) -> String {
        match self.setting(K_LASTFM_URL) {
            None => DEFAULT_LASTFM_AUTH.to_owned(),
            Some(u) => match check_fetch_url(&u) {
                Ok(url) => {
                    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
                    format!(
                        "{}://{}{port}/api/auth/",
                        url.scheme(),
                        url.host_str().unwrap_or("")
                    )
                }
                Err(_) => DEFAULT_LASTFM_AUTH.to_owned(),
            },
        }
    }

    /// The application key and the shared secret, when the admin has set both.
    fn lastfm_keys(&self) -> Option<(String, String)> {
        let key = self.setting(K_LASTFM_KEY)?;
        let sealed = unhex(&self.setting(K_LASTFM_SECRET)?)?;
        let secret = self
            .inner
            .cfg
            .seal
            .open(&sealed, b"scrobble:lastfm:secret")?;
        Some((key, secret))
    }

    pub fn lastfm_available(&self) -> bool {
        self.lastfm_keys().is_some()
    }

    pub fn admin_config(&self) -> AdminConfig {
        AdminConfig {
            lastfm_api_key: self.setting(K_LASTFM_KEY),
            lastfm_secret_set: self.setting(K_LASTFM_SECRET).is_some(),
            listenbrainz_url: self.lb_base(),
            lastfm_url: self.lastfm_base(),
        }
    }

    pub fn set_admin_config(&self, p: AdminPatch) -> Result<AdminConfig> {
        let now = self.now();
        let st = &self.inner.cfg.settings;
        let put = |key: &str, v: &str| -> Result<()> {
            if v.is_empty() {
                st.remove(key)
            } else {
                st.set(key, serde_json::Value::String(v.to_owned()), now)
            }
        };
        for (field, url) in [
            ("listenbrainzUrl", &p.listenbrainz_url),
            ("lastfmUrl", &p.lastfm_url),
        ] {
            if let Some(u) = url.as_deref().filter(|u| !u.is_empty())
                && let Err(e) = check_fetch_url(u)
            {
                return Err(EngineError::invalid(field, e));
            }
        }
        if let Some(k) = &p.lastfm_api_key {
            let k = k.trim();
            if k.len() > 128 || k.chars().any(char::is_control) {
                return Err(EngineError::invalid("apiKey", "this is not a Last.fm key"));
            }
            put(K_LASTFM_KEY, k)?;
        }
        if let Some(s) = &p.lastfm_secret {
            let s = s.trim();
            if s.len() > 128 || s.chars().any(char::is_control) {
                return Err(EngineError::invalid(
                    "apiSecret",
                    "this is not a Last.fm secret",
                ));
            }
            let v = if s.is_empty() {
                String::new()
            } else {
                hex(&self.inner.cfg.seal.seal(s, b"scrobble:lastfm:secret"))
            };
            put(K_LASTFM_SECRET, &v)?;
        }
        if let Some(u) = &p.listenbrainz_url {
            put(K_LB_URL, u.trim())?;
        }
        if let Some(u) = &p.lastfm_url {
            put(K_LASTFM_URL, u.trim())?;
        }
        Ok(self.admin_config())
    }

    // ---- links ----

    pub fn status(&self, user: Id) -> Result<Vec<AccountView>> {
        let accounts = self.inner.cfg.repo.scrobble_accounts(user)?;
        ScrobbleService::ALL
            .into_iter()
            .map(|service| {
                let a = accounts.iter().find(|a| a.service == service);
                Ok(AccountView {
                    service,
                    linked: a.is_some(),
                    enabled: a.is_some_and(|a| a.enabled),
                    username: a.and_then(|a| a.username.clone()),
                    last_ok_at: a.and_then(|a| a.last_ok_at),
                    last_error: a.and_then(|a| a.last_error.clone()),
                    pending: if a.is_some() {
                        self.inner.cfg.repo.queue_pending(user, service)?
                    } else {
                        0
                    },
                })
            })
            .collect()
    }

    fn store_link(
        &self,
        user: Id,
        service: ScrobbleService,
        secret: &str,
        username: Option<String>,
    ) -> Result<()> {
        self.inner.cfg.repo.scrobble_put_account(&ScrobbleAccount {
            user_id: user,
            service,
            secret_sealed: self.inner.cfg.seal.seal(secret, &aad(user, service)),
            username,
            enabled: true,
            linked_at: self.now(),
            last_ok_at: None,
            last_error: None,
        })?;
        self.forget_linked(user);
        Ok(())
    }

    /// Checks the token with ListenBrainz and stores it sealed.
    pub async fn link_listenbrainz(&self, user: Id, token: &str) -> Result<()> {
        let token = token.trim();
        if token.is_empty() || token.len() > 200 || token.chars().any(|c| c.is_whitespace()) {
            return Err(EngineError::invalid(
                "token",
                "this is not a ListenBrainz token",
            ));
        }
        let http = self.inner.http.as_ref().ok_or_else(external)?;
        match listenbrainz::validate(http, &self.lb_base(), token).await {
            Ok(Some(name)) => {
                let me = self.clone();
                let token = token.to_owned();
                tokio::task::spawn_blocking(move || {
                    me.store_link(user, ScrobbleService::ListenBrainz, &token, Some(name))
                })
                .await
                .map_err(|_| EngineError::Io("task failed".into()))?
            }
            Ok(None) => Err(EngineError::invalid(
                "token",
                "ListenBrainz does not know this token",
            )),
            Err(_) => Err(external()),
        }
    }

    /// The address the person opens at Last.fm. `callback` is our callback address; the state is
    /// added to it, and it comes back with the Last.fm token.
    pub fn lastfm_start(&self, user: Id, callback: &str) -> Result<String> {
        let (key, _) = self.lastfm_keys().ok_or_else(|| {
            EngineError::invalid("lastfm", "the administrator has not set up Last.fm yet")
        })?;
        let mut raw = [0u8; 24];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut raw);
        let state = hex(&raw);
        let now = self.now();
        {
            let mut p = lock(&self.inner.pending);
            p.retain(|_, (_, exp)| *exp > now);
            if p.len() > 1000 {
                p.clear();
            }
            p.insert(state.clone(), (user, now + STATE_TTL_MS));
        }
        let cb = format!("{callback}?state={state}");
        Ok(format!(
            "{}?api_key={}&cb={}",
            self.lastfm_auth_base(),
            percent_encode(&key),
            percent_encode(&cb)
        ))
    }

    /// The return from Last.fm: the state proves who started it (single use); the token becomes a session key.
    pub async fn lastfm_callback(&self, state: &str, token: &str) -> Result<()> {
        let now = self.now();
        let user = {
            let mut p = lock(&self.inner.pending);
            match p.remove(state) {
                Some((u, exp)) if exp > now => u,
                _ => return Err(EngineError::NotFound),
            }
        };
        let (key, shared) = self.lastfm_keys().ok_or_else(external)?;
        let http = self.inner.http.as_ref().ok_or_else(external)?;
        let keys = Keys {
            api_key: &key,
            secret: &shared,
        };
        let (sk, name) = lastfm::get_session(http, &self.lastfm_base(), token.trim(), &keys)
            .await
            .map_err(|o| match o {
                Outcome::Retry { .. } => external(),
                _ => EngineError::invalid("token", "Last.fm refused the sign-in"),
            })?;
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            me.store_link(user, ScrobbleService::LastFm, &sk, Some(name))
        })
        .await
        .map_err(|_| EngineError::Io("task failed".into()))?
    }

    /// Turns a link off or on without losing it.
    pub fn set_enabled(&self, user: Id, service: ScrobbleService, enabled: bool) -> Result<()> {
        if self
            .inner
            .cfg
            .repo
            .scrobble_account(user, service)?
            .is_none()
        {
            return Err(EngineError::NotFound);
        }
        self.inner
            .cfg
            .repo
            .scrobble_set_state(user, service, enabled, None, None)?;
        self.forget_linked(user);
        Ok(())
    }

    /// Removes the link and its queued listens.
    pub fn unlink(&self, user: Id, service: ScrobbleService) -> Result<()> {
        self.inner.cfg.repo.scrobble_delete_account(user, service)?;
        self.forget_linked(user);
        Ok(())
    }
}

impl PlaySink for Scrobbler {
    fn play(&self, note: PlayNote) {
        // A closed channel (shutdown) is fine.
        let _ = self.inner.tx.send(note);
    }
}
