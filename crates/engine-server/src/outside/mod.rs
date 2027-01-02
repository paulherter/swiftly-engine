//! The way in from outside: the own domain, HTTPS by the server itself or by a reverse proxy in front.
//!
//! Nothing opens by itself: the HTTPS port listens only while an administrator has switched it on. The server
//! finds out how it is reached by asking its own public address for a number only it knows
//! (`/swiftly/v1/outside/probe`): who brings that question back is the proxy, whatever headers say.

mod acme;
pub mod tls;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use engine_api_jellyfin::extract::{home_host, is_tailscale};
use engine_api_swiftly::Fut;
use engine_api_swiftly::outside::{Arrival, Change, OutsideHost, Tls};
use engine_auth::{LiveOrigin, OverTls, same_host};
use engine_core::Core;
use engine_db::Store;
use engine_domain::{Id, SettingRepo, UserRepo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Notify, oneshot, watch};

use crate::clock::Clock;
use crate::config::Config;
use crate::serve::{self, Limits};
use tls::{Loaded, Shelf};

const KEY: &str = "remote.outside";
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// The public address is asked again after this long, and sooner while it does not answer.
const LOOK_EVERY: i64 = 6 * HOUR;
const LOOK_AGAIN: i64 = 15 * MINUTE;
/// Let's Encrypt allows five failed checks of a name in an hour and five equal certificates in a week.
/// The server stays below both, also when somebody presses the button or starts it again and again.
const TRIES_AN_HOUR: usize = 3;
const CERTS_A_WEEK: usize = 3;
/// The wait after the first, second ... failure in a row.
const WAITS: [i64; 5] = [15 * MINUTE, HOUR, 4 * HOUR, 12 * HOUR, DAY];
/// How long a browser may insist on HTTPS: short at first, longer once it worked for a month.
const HSTS_FIRST: u32 = 86_400;
const HSTS_LATER: u32 = 30 * 86_400;
const MAX_PROXIES: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Terms {
    at: i64,
    by: String,
}

/// What is stored. No key and no password is in it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Kept {
    /// `tv.example.org`, with a port when it is not 443; empty: no address for outside.
    domain: String,
    tls: Tls,
    terms: Option<Terms>,
    cert_file: String,
    key_file: String,
    proxies: Vec<IpAddr>,
    /// Since when this address is known to work.
    worked: Option<i64>,
    tries: Vec<i64>,
    issued: Vec<i64>,
    fails: usize,
    next_try: i64,
    /// Why the last try brought no certificate.
    failed: Option<String>,
}

impl Kept {
    fn host(&self) -> &str {
        self.domain.split(':').next().unwrap_or("")
    }

    fn serves_tls(&self) -> bool {
        !self.domain.is_empty() && self.tls != Tls::Proxy
    }

    fn origin(&self) -> String {
        format!("https://{}", self.domain)
    }
}

/// What is known only while the server runs.
#[derive(Default)]
struct Now {
    cert: Option<Loaded>,
    /// What is wrong with the certificate files or the port.
    trouble: Option<&'static str>,
    /// The last question to the public address: when, and what was wrong.
    looked: Option<(i64, Option<&'static str>)>,
    /// How that question came back.
    met: Option<Arrival>,
    weak: Vec<(Id, String)>,
    open: usize,
    /// By the hash of the password hash, so that each is looked at once.
    judged: HashMap<blake3::Hash, bool>,
}

/// What the tests set; the server takes the defaults.
#[derive(Clone, Debug, Default)]
pub struct Wiring {
    /// Listen only here instead of on every address.
    pub bind: Option<IpAddr>,
    /// Where the public address leads, instead of the DNS.
    pub leads_to: Option<SocketAddr>,
}

pub struct Outside {
    store: Store,
    core: Core,
    clock: Arc<dyn Clock>,
    origin: LiveOrigin,
    shelf: Shelf,
    dir: PathBuf,
    port: u16,
    acme_url: Option<String>,
    acme_root: Option<PathBuf>,
    wiring: Mutex<Wiring>,
    kept: Mutex<Kept>,
    now: Mutex<Now>,
    /// Questions on their way to the public address.
    asked: Mutex<HashMap<String, oneshot::Sender<Arrival>>>,
    secret: [u8; 32],
    /// Somebody from outside came by the public address (Unix ms).
    visited: AtomicI64,
    working: AtomicBool,
    busy: tokio::sync::Mutex<()>,
    /// The settings changed: the port opens or closes, and the address is asked.
    turned: Notify,
    wake: Notify,
    listening: watch::Sender<Option<SocketAddr>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `host[:port]` of what somebody typed, lower case and as the DNS writes it.
fn clean_domain(typed: &str) -> Result<String, &'static str> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(String::new());
    }
    let whole = if typed.contains("://") {
        typed.to_owned()
    } else {
        format!("https://{typed}")
    };
    let u = reqwest::Url::parse(&whole).map_err(|_| "domain_invalid")?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return Err("domain_invalid");
    }
    let host = u.host_str().ok_or("domain_invalid")?.trim_end_matches('.');
    let label = |l: &str| {
        !l.is_empty() && l.len() <= 63 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let letters = host
        .rsplit('.')
        .next()
        .is_some_and(|l| l.bytes().any(|b| b.is_ascii_alphabetic()));
    if host.len() > 253 || !host.contains('.') || !letters || !host.split('.').all(label) {
        return Err("domain_invalid");
    }
    // `http://tv.example.org:8096` names the port of the server itself, not one with HTTPS.
    Ok(match u.port() {
        Some(p) if u.scheme() == "https" => format!("{host}:{p}"),
        _ => host.to_owned(),
    })
}

impl Outside {
    pub fn new(
        store: &Store,
        core: &Core,
        cfg: &Config,
        clock: Arc<dyn Clock>,
        origin: LiveOrigin,
    ) -> Arc<Self> {
        let saved = SettingRepo::get(store, KEY).ok().flatten();
        let kept: Kept = match saved {
            Some(v) => serde_json::from_value(v).unwrap_or_else(|e| {
                tracing::warn!("the settings for outside can not be read: {e}");
                Kept::default()
            }),
            // Set by the environment before this page existed.
            None => Kept {
                domain: cfg
                    .published_origin()
                    .filter(|o| o.starts_with("https://"))
                    .and_then(|o| clean_domain(&o).ok())
                    .unwrap_or_default(),
                ..Kept::default()
            },
        };
        core.confirm_proxies(&kept.proxies);
        if kept.worked.is_some() && !kept.domain.is_empty() {
            origin.set(Some(kept.origin()));
        }
        let me = Outside {
            store: store.clone(),
            core: core.clone(),
            clock,
            origin,
            shelf: Shelf::default(),
            dir: cfg.config_dir.join("tls"),
            port: cfg.https_port,
            acme_url: cfg.acme_url.clone(),
            acme_root: cfg.acme_root.clone(),
            wiring: Mutex::default(),
            kept: Mutex::new(kept),
            now: Mutex::default(),
            asked: Mutex::default(),
            secret: rand::random(),
            visited: AtomicI64::new(0),
            working: AtomicBool::new(false),
            busy: tokio::sync::Mutex::new(()),
            turned: Notify::new(),
            wake: Notify::new(),
            listening: watch::channel(None).0,
        };
        me.load_cert();
        Arc::new(me)
    }

    /// Only for tests, before [`Outside::run`].
    pub fn wire(&self, w: Wiring) {
        *lock(&self.wiring) = w;
    }

    /// Where the own HTTPS listens right now.
    pub fn listens(&self) -> Option<SocketAddr> {
        *self.listening.borrow()
    }

    fn kept(&self) -> Kept {
        lock(&self.kept).clone()
    }

    fn edit<T>(&self, f: impl FnOnce(&mut Kept) -> T) -> T {
        let (out, v) = {
            let mut k = lock(&self.kept);
            let out = f(&mut k);
            (out, serde_json::to_value(&*k).unwrap_or_default())
        };
        if let Err(e) = SettingRepo::set(&self.store, KEY, v, self.clock.now_ms()) {
            tracing::warn!("the settings for outside were not stored: {e}");
        }
        out
    }

    fn cert_file(&self) -> PathBuf {
        self.dir.join("certificate.pem")
    }

    fn root_pem(&self) -> Option<Vec<u8>> {
        std::fs::read(self.acme_root.as_ref()?).ok()
    }

    fn read_files(&self, k: &Kept) -> Result<Loaded, &'static str> {
        let read = |p: &str| {
            let meta = std::fs::metadata(p).map_err(|_| "files_unreadable")?;
            if !meta.is_file() || meta.len() > 1 << 20 {
                return Err("files_unreadable");
            }
            std::fs::read(p).map_err(|_| "files_unreadable")
        };
        let (chain, key) = (
            read(&k.cert_file)?,
            zeroize::Zeroizing::new(read(&k.key_file)?),
        );
        let now = self.clock.now_ms();
        Loaded::read(&chain, &key, k.host(), self.root_pem().as_deref(), now)
    }

    /// Puts the certificate of the settings on the shelf: what is there already stays when the new one is no
    /// good.
    fn load_cert(&self) {
        let k = self.kept();
        let found = match k.tls {
            _ if k.domain.is_empty() => Ok(None),
            Tls::Proxy => Ok(None),
            Tls::Files => self.read_files(&k).map(Some),
            Tls::Own => match std::fs::read(self.cert_file()).map(zeroize::Zeroizing::new) {
                Ok(both) => {
                    let now = self.clock.now_ms();
                    let root = self.root_pem();
                    // Another domain or an expired one: a new one is fetched.
                    Ok(Loaded::read(&both, &both, k.host(), root.as_deref(), now).ok())
                }
                Err(_) => Ok(None),
            },
        };
        let mut n = lock(&self.now);
        match found {
            Ok(c) => {
                self.shelf
                    .show(k.host(), c.as_ref().map(|c| Arc::clone(&c.key)));
                n.cert = c;
                n.trouble = None;
            }
            Err(code) => n.trouble = Some(code),
        }
    }

    /// Opens and closes the HTTPS port and keeps the certificate fresh, until `stop` turns true.
    pub async fn run(
        self: Arc<Self>,
        router: Router,
        limits: Limits,
        mut stop: watch::Receiver<bool>,
    ) {
        let me = Arc::clone(&self);
        let tending = tokio::spawn(async move { me.tend_for_ever().await });
        let mut open: Option<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)> = None;
        loop {
            let wanted = self.kept().serves_tls();
            if !wanted && let Some((end, task)) = open.take() {
                let _ = end.send(());
                let _ = task.await;
                self.listening.send_replace(None);
                tracing::info!("the own HTTPS port is closed");
            }
            if wanted && open.is_none() {
                open = self.open(&router, limits).await;
            }
            tokio::select! {
                () = self.turned.notified() => {}
                // Somebody else may have left the port meanwhile.
                () = tokio::time::sleep(Duration::from_secs(30)), if wanted && open.is_none() => {}
                _ = stop.wait_for(|s| *s) => break,
            }
        }
        tending.abort();
        if let Some((end, task)) = open {
            let _ = end.send(());
            let _ = task.await;
        }
    }

    async fn open(
        &self,
        router: &Router,
        limits: Limits,
    ) -> Option<(oneshot::Sender<()>, tokio::task::JoinHandle<()>)> {
        let bind = lock(&self.wiring).bind;
        let listener = match bind {
            Some(ip) => tokio::net::TcpListener::bind((ip, self.port)).await,
            None => serve::bind(self.port).await,
        };
        let (listener, config) = match (listener, self.shelf.config()) {
            (Ok(l), Ok(c)) => (l, c),
            (l, _) => {
                let error = l.err().map(|e| e.to_string()).unwrap_or_default();
                tracing::warn!(
                    port = self.port,
                    error,
                    "the own HTTPS port can not be opened"
                );
                lock(&self.now).trouble = Some("port_busy");
                return None;
            }
        };
        {
            let mut n = lock(&self.now);
            n.trouble = n.trouble.filter(|t| *t != "port_busy");
        }
        let (end, ended) = oneshot::channel();
        self.listening.send_replace(listener.local_addr().ok());
        tracing::info!(port = self.port, "the own HTTPS port is open");
        let (router, config) = (router.clone(), Arc::new(config));
        let door = Arc::new(OnceLock::from(self.core.clone()));
        let task = tokio::spawn(async move {
            serve::serve_on(listener, router, limits, door, Some(config), async {
                let _ = ended.await;
            })
            .await;
        });
        Some((end, task))
    }

    async fn tend_for_ever(self: Arc<Self>) {
        // The main port listens already; the other one opens in the same moment.
        tokio::time::sleep(Duration::from_millis(200)).await;
        loop {
            self.tend(false).await;
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
        }
    }

    /// Looks after the certificate and asks the public address when it is time. `pressed`: at once.
    async fn tend(self: &Arc<Self>, pressed: bool) {
        let _one = self.busy.lock().await;
        let k = self.kept();
        if k.domain.is_empty() {
            return;
        }
        if k.serves_tls() {
            let mut l = self.listening.subscribe();
            let _ = tokio::time::timeout(Duration::from_secs(5), l.wait_for(Option::is_some)).await;
        }
        match k.tls {
            Tls::Proxy => {}
            Tls::Files => {
                let me = Arc::clone(self);
                let _ = tokio::task::spawn_blocking(move || me.load_cert()).await;
                if self.listens().is_none() {
                    lock(&self.now).trouble = Some("port_busy");
                }
            }
            Tls::Own => self.renew(pressed).await,
        }
        let due = {
            let n = lock(&self.now);
            let gap = |bad: bool| if bad { LOOK_AGAIN } else { LOOK_EVERY };
            let now = self.clock.now_ms();
            n.looked
                .is_none_or(|(at, bad)| at > now || now - at >= gap(bad.is_some()))
        };
        let can = !k.serves_tls() || (lock(&self.now).cert.is_some() && self.listens().is_some());
        if can && (pressed || due) {
            self.working.store(true, Ordering::Relaxed);
            self.look(&k).await;
        }
        self.working.store(false, Ordering::Relaxed);
        let me = Arc::clone(self);
        // Hashing takes its time; the page does not wait for it.
        tokio::task::spawn_blocking(move || me.judge_passwords());
    }

    async fn renew(self: &Arc<Self>, pressed: bool) {
        let now = self.clock.now_ms();
        if lock(&self.now).cert.as_ref().is_some_and(|c| !c.due(now)) {
            return;
        }
        if self.listens().is_none() {
            lock(&self.now).trouble = Some("port_busy");
            return;
        }
        let k = self.kept();
        // A time ahead of the clock is from before the clock was put right.
        let lately = |list: &[i64], span: i64| {
            list.iter()
                .filter(|t| **t <= now && now - **t < span)
                .count()
        };
        let waits = k.next_try > now && k.next_try - now <= DAY;
        let limit = k.failed.as_deref() == Some("acme_limit");
        // A fresh one that is nearly over already (an authority with odd clocks) is no reason to ask again at once.
        let fresh = lately(&k.issued, DAY) > 0 && k.fails == 0;
        if (waits && (!pressed || limit)) || (fresh && !pressed && lock(&self.now).cert.is_some()) {
            return;
        }
        for (list, span, most) in [
            (&k.tries, HOUR, TRIES_AN_HOUR),
            (&k.issued, 7 * DAY, CERTS_A_WEEK),
        ] {
            if lately(list, span) >= most {
                let first = list.iter().filter(|t| now - **t < span).min();
                let next = first.map_or(now + span, |t| t + span).min(now + DAY);
                self.edit(|k| {
                    k.next_try = k.next_try.max(next);
                    k.failed.get_or_insert_with(|| "acme_limit".into());
                });
                return;
            }
        }
        // A name that leads nowhere costs no try.
        if !self.resolves(&k).await {
            self.edit(|k| k.failed = Some("no_dns".into()));
            return;
        }
        // Written down before the question: a server that falls over on the way does not ask for ever.
        self.edit(|k| {
            k.tries.retain(|t| *t <= now && now - *t < DAY);
            k.tries.push(now);
        });
        tracing::info!("asking for a certificate");
        self.working.store(true, Ordering::Relaxed);
        let order = acme::Order {
            host: k.host(),
            server: self.acme_url.as_deref(),
            root: self.acme_root.as_deref(),
            dir: &self.dir,
            shelf: &self.shelf,
        };
        let got = match acme::issue(&order).await {
            Ok((chain, key)) => self.take(&k, &chain, zeroize::Zeroizing::new(key)).await,
            Err(code) => Err(code),
        };
        let now = self.clock.now_ms();
        if !self.still_wants(&k) {
            // Changed on the way: neither the certificate nor a failure says anything about the new name.
            self.wake.notify_one();
            return;
        }
        match got {
            Ok(()) => {
                tracing::info!("the certificate is there");
                self.edit(|k| {
                    (k.fails, k.next_try, k.failed) = (0, 0, None);
                });
                lock(&self.now).looked = None;
            }
            Err(code) => self.edit(|k| {
                let wait = if code == "acme_limit" {
                    DAY
                } else {
                    WAITS[k.fails.min(WAITS.len() - 1)]
                };
                k.fails += 1;
                k.next_try = now + wait;
                k.failed = Some(code.to_owned());
            }),
        }
    }

    /// A new certificate takes the place of the old one only when a browser would accept it.
    async fn take(
        self: &Arc<Self>,
        k: &Kept,
        chain: &str,
        key: zeroize::Zeroizing<String>,
    ) -> Result<(), &'static str> {
        let now = self.clock.now_ms();
        self.edit(|k| {
            k.issued.retain(|t| *t <= now && now - *t < 7 * DAY);
            k.issued.push(now);
        });
        let host = k.host().to_owned();
        let both = zeroize::Zeroizing::new(format!("{}\n{}", chain.trim_end(), key.as_str()));
        let (me, asked) = (Arc::clone(self), k.clone());
        tokio::task::spawn_blocking(move || {
            let root = me.root_pem();
            let new = Loaded::read(
                both.as_bytes(),
                both.as_bytes(),
                &host,
                root.as_deref(),
                now,
            )
            .map_err(|_| "acme_unproven")?;
            // Held until the new one is in place: a change of the domain puts its own in after that.
            let mut n = lock(&me.now);
            if !me.still_wants(&asked) {
                return Err("acme_unproven");
            }
            if !new.trusted && n.cert.as_ref().is_some_and(|c| c.until > now) {
                return Err("acme_unproven");
            }
            acme::write_private(&me.cert_file(), both.as_bytes()).map_err(|_| "disk")?;
            me.shelf.show(&host, Some(Arc::clone(&new.key)));
            n.cert = Some(new);
            n.trouble = None;
            Ok(())
        })
        .await
        .map_err(|_| "disk")?
    }

    /// Whether the settings still ask for what `k` asked for.
    fn still_wants(&self, k: &Kept) -> bool {
        let now = lock(&self.kept);
        now.domain == k.domain && now.tls == k.tls
    }

    async fn resolves(&self, k: &Kept) -> bool {
        if lock(&self.wiring).leads_to.is_some() {
            return true;
        }
        let look = tokio::net::lookup_host((k.host(), 443));
        let found = tokio::time::timeout(Duration::from_secs(10), look).await;
        found.is_ok_and(|r| r.is_ok_and(|mut a| a.next().is_some()))
    }

    /// Asks the public address for the number only this server knows.
    async fn look(&self, k: &Kept) {
        let found = self.ask(k).await;
        let now = self.clock.now_ms();
        let (bad, met) = match found {
            Ok(a) => (None, Some(a)),
            // Many routers lead nobody from inside back in. Who came from outside proves the way.
            Err("no_answer") if now - self.visited.load(Ordering::Relaxed) < DAY => (None, None),
            Err(code) => (Some(code), None),
        };
        // Changed on the way: the answer is about an address nobody wants any more.
        if !self.still_wants(k) {
            return;
        }
        {
            let mut n = lock(&self.now);
            n.looked = Some((now, bad));
            if met.is_some() || bad.is_some() {
                n.met = met;
            }
        }
        if bad.is_none() {
            self.works();
        }
    }

    fn works(&self) {
        let now = self.clock.now_ms();
        if self.kept().worked.is_none() {
            self.edit(|k| k.worked = Some(now));
        }
        self.origin.set(Some(self.kept().origin()));
    }

    async fn ask(&self, k: &Kept) -> Result<Arrival, &'static str> {
        if !self.resolves(k).await {
            return Err("no_dns");
        }
        let mut b = reqwest::Client::builder()
            .user_agent("Swiftly-Engine")
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(10));
        if let Some(to) = lock(&self.wiring).leads_to {
            b = b.resolve(k.host(), to);
        }
        if let Some(c) = self
            .root_pem()
            .and_then(|p| reqwest::Certificate::from_pem(&p).ok())
        {
            b = b.tls_certs_merge([c]);
        }
        let http = b.build().map_err(|_| "no_answer")?;
        let nonce = blake3::Hash::from(rand::random::<[u8; 32]>()).to_string();
        let (tx, rx) = oneshot::channel();
        lock(&self.asked).insert(nonce.clone(), tx);
        let url = format!("{}/swiftly/v1/outside/probe/{nonce}", k.origin());
        let answer = async {
            let r = http.get(url).send().await.map_err(|e| why(&e))?;
            if r.status() == StatusCode::BAD_GATEWAY || r.status() == StatusCode::GATEWAY_TIMEOUT {
                return Err("proxy_lost");
            }
            if r.status() != StatusCode::OK || r.content_length().is_none_or(|n| n > 200) {
                return Err("other_server");
            }
            let text = r.text().await.map_err(|_| "no_answer")?;
            if text != self.answer(&nonce) {
                return Err("other_server");
            }
            rx.await.map_err(|_| "other_server")
        }
        .await;
        lock(&self.asked).remove(&nonce);
        answer
    }

    fn answer(&self, nonce: &str) -> String {
        blake3::keyed_hash(&self.secret, nonce.as_bytes()).to_string()
    }

    /// The proxy the server met, or the one this administrator came through: `(address, is it trusted)`.
    fn proxy(&self, via: &Arrival) -> Option<(IpAddr, &'static str)> {
        let met = lock(&self.now).met.clone();
        let found = met
            .filter(|m| !m.own_tls)
            .or_else(|| (via.names_client && !via.own_tls).then(|| via.clone()))?;
        let state = if !found.names_client {
            "quiet"
        } else if self.core.is_trusted_proxy(found.peer) {
            "trusted"
        } else {
            "new"
        };
        Some((found.peer, state))
    }

    /// Accounts whose password anybody would try first. Only the hash is stored, so the usual ones are tried
    /// here, each hash once.
    fn judge_passwords(&self) {
        let Ok(users) = UserRepo::list(&self.store) else {
            return;
        };
        let users: Vec<_> = users
            .into_iter()
            .filter(|u| !u.policy.is_disabled)
            .collect();
        let open = users.iter().filter(|u| u.open_at_home()).count();
        let mut weak = Vec::new();
        for u in users.iter().filter(|u| u.may_be_away()) {
            let Some(hash) = &u.password_hash else {
                continue;
            };
            let id = blake3::hash(format!("{}\n{hash}", u.name).as_bytes());
            let known = lock(&self.now).judged.get(&id).copied();
            let bad = match known {
                Some(b) => b,
                None => {
                    // Too much to do right now: this account waits for the next minute.
                    let Ok(tried) = easy_passwords(&u.name)
                        .iter()
                        .map(|p| engine_auth::try_verify_password(hash, p))
                        .collect::<Result<Vec<_>, _>>()
                    else {
                        continue;
                    };
                    let bad = tried.contains(&true);
                    lock(&self.now).judged.insert(id, bad);
                    bad
                }
            };
            if bad {
                weak.push((u.id, u.name.clone()));
            }
        }
        let mut n = lock(&self.now);
        (n.weak, n.open) = (weak, open);
    }

    /// What is wrong, the first that has to be mended.
    fn trouble(&self, k: &Kept) -> Option<String> {
        let n = lock(&self.now);
        let now = self.clock.now_ms();
        if let Some(t) = n.trouble.filter(|_| k.serves_tls()) {
            return Some(t.into());
        }
        // A certificate that still holds: the failed renewal is tried again, people notice nothing.
        let holds = n.cert.as_ref().is_some_and(|c| c.until - now > 7 * DAY);
        if k.tls == Tls::Own && !holds && k.failed.is_some() {
            return k.failed.clone();
        }
        n.looked.and_then(|(_, bad)| bad).map(Into::into)
    }

    /// The HTTPS of the server is up with a certificate browsers accept, and somebody reached it.
    fn proven_tls(&self) -> Option<(Kept, i64)> {
        let k = self.kept();
        let since = k.worked.filter(|_| k.serves_tls())?;
        let now = self.clock.now_ms();
        let good = lock(&self.now)
            .cert
            .as_ref()
            .is_some_and(|c| c.trusted && c.until > now);
        (good && self.listens().is_some()).then_some((k, since))
    }

    fn note_visitor(self: &Arc<Self>) {
        let now = self.clock.now_ms();
        let before = self.visited.swap(now, Ordering::Relaxed);
        if now - before > HOUR {
            let me = Arc::clone(self);
            tokio::task::spawn_blocking(move || {
                me.works();
                // "No answer" from inside is settled by this visitor.
                let mut n = lock(&me.now);
                if let Some((_, bad)) = &mut n.looked
                    && *bad == Some("no_answer")
                {
                    *bad = None;
                }
            });
        }
    }
}

fn easy_passwords(name: &str) -> Vec<String> {
    let low = name.to_lowercase();
    let mut all = vec![name.to_owned(), format!("{low}1"), format!("{low}123"), low];
    all.extend(
        [
            "1234",
            "12345",
            "123456",
            "12345678",
            "123456789",
            "password",
            "passwort",
            "admin",
            "admin123",
            "qwertz",
            "qwertz123",
            "qwerty",
            "qwerty123",
            "jellyfin",
            "swiftly",
            "changeme",
        ]
        .map(String::from),
    );
    all.dedup();
    all
}

/// Why the public address gave no answer.
fn why(e: &reqwest::Error) -> &'static str {
    let mut at: Option<&dyn std::error::Error> = Some(e);
    while let Some(x) = at {
        let text = x.to_string().to_ascii_lowercase();
        if text.contains("certificate") || text.contains("tls") || text.contains("handshake") {
            return "bad_certificate";
        }
        at = x.source();
    }
    "no_answer"
}

/// On the outside of every route. Over HTTP somebody from the internet is led to HTTPS once that is proven;
/// over HTTPS the browser is told to stay there.
pub async fn front(State(o): State<Arc<Outside>>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_canonical());
    let foreign = peer.is_some_and(|ip| !engine_auth::is_private(ip) && !is_tailscale(ip));
    if req.extensions().get::<OverTls>().is_none() {
        let passed_on = ["forwarded", "x-forwarded-for", "x-real-ip", "via"]
            .iter()
            .any(|h| req.headers().contains_key(*h));
        if !passed_on
            && req.version() != axum::http::Version::HTTP_10
            && ((foreign && !home_host(&host)) || o.origin.is_host(&host))
            && let Some((k, _)) = o.proven_tls()
        {
            let rest = req.uri().path_and_query().map_or("/", |p| p.as_str());
            let to = HeaderValue::from_str(&format!("{}{rest}", k.origin()));
            return match to {
                Ok(to) => {
                    (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, to)]).into_response()
                }
                Err(_) => StatusCode::BAD_REQUEST.into_response(),
            };
        }
        return next.run(req).await;
    }
    let own = same_host(&o.kept().domain, &host);
    if foreign && own {
        o.note_visitor();
    }
    let mut r = next.run(req).await;
    // It counts for the name on every port, so never when the name is shared with others.
    if own
        && let Some((k, since)) = o.proven_tls()
        && !k.domain.contains(':')
    {
        let long = o.clock.now_ms() - since > 30 * DAY;
        let age = if long { HSTS_LATER } else { HSTS_FIRST };
        if let Ok(v) = HeaderValue::from_str(&format!("max-age={age}")) {
            r.headers_mut().insert(header::STRICT_TRANSPORT_SECURITY, v);
        }
    }
    r
}

/// The [`Outside`] as the API holds it.
pub struct Handle(pub Arc<Outside>);

impl OutsideHost for Handle {
    fn view(&self, via: &Arrival) -> Value {
        let o = &self.0;
        let k = o.kept();
        let trouble = o.trouble(&k);
        let proxy = o.proxy(via);
        let n = lock(&o.now);
        let ok = matches!(n.looked, Some((_, None)));
        let state = if k.domain.is_empty() {
            "off"
        } else if o.working.load(Ordering::Relaxed) {
            "checking"
        } else if trouble.is_some() {
            "wrong"
        } else if ok {
            "ok"
        } else {
            "checking"
        };
        json!({
            "available": true,
            "domain": k.domain,
            "tls": k.tls,
            "state": state,
            "reason": trouble,
            "checkedAt": n.looked.map(|(at, _)| at),
            "validUntil": n.cert.as_ref().filter(|_| k.serves_tls()).map(|c| c.until),
            "nextTry": (k.tls == Tls::Own && k.next_try > o.clock.now_ms()).then_some(k.next_try),
            "termsAccepted": k.terms.is_some(),
            "certFile": k.cert_file,
            "keyFile": k.key_file,
            "httpsPort": o.port,
            "proxy": proxy.map(|(a, state)| json!({ "address": a, "state": state })),
            "trusted": k.proxies,
            "weak": n.weak.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
            "open": n.open,
        })
    }

    fn change(&self, by: &str, c: Change) -> Result<(), &'static str> {
        let o = &self.0;
        let was = o.kept();
        let mut k = was.clone();
        if let Some(d) = &c.domain {
            k.domain = clean_domain(d)?;
        }
        if let Some(t) = c.tls {
            k.tls = t;
        }
        if let Some(p) = c.cert_file {
            k.cert_file = p.trim().to_owned();
        }
        if let Some(p) = c.key_file {
            k.key_file = p.trim().to_owned();
        }
        if k.domain.is_empty() {
            k.tls = Tls::Proxy;
        }
        match k.tls {
            Tls::Proxy => {}
            Tls::Own => {
                if k.domain.contains(':') {
                    return Err("domain_port");
                }
                if home_host(&k.domain) && o.acme_url.is_none() {
                    return Err("domain_home");
                }
                if c.accept_terms && k.terms.is_none() {
                    let (at, by) = (o.clock.now_ms(), by.to_owned());
                    k.terms = Some(Terms { at, by });
                }
                if k.terms.is_none() {
                    return Err("terms");
                }
            }
            Tls::Files => {
                o.read_files(&k)?;
            }
        }
        let other = k.domain != was.domain || k.tls != was.tls;
        o.edit(|now| {
            (now.domain, now.tls, now.terms) = (k.domain, k.tls, k.terms);
            (now.cert_file, now.key_file) = (k.cert_file, k.key_file);
            if other {
                (now.worked, now.fails, now.failed) = (None, 0, None);
                // A limit of the authority outlives a change of mind.
                if was.failed.as_deref() != Some("acme_limit") {
                    now.next_try = 0;
                } else {
                    now.failed = was.failed.clone();
                }
            }
        });
        if other {
            o.origin.set(None);
            o.visited.store(0, Ordering::Relaxed);
            let mut n = lock(&o.now);
            (n.looked, n.met) = (None, None);
        }
        o.load_cert();
        o.turned.notify_one();
        o.wake.notify_one();
        Ok(())
    }

    fn check(&self) -> Fut<()> {
        let o = Arc::clone(&self.0);
        Box::pin(async move {
            o.turned.notify_one();
            // A certificate takes up to minutes: the page looks again meanwhile.
            let work = tokio::spawn(async move { o.tend(true).await });
            let _ = tokio::time::timeout(Duration::from_secs(12), work).await;
        })
    }

    fn trust(&self, via: &Arrival, address: IpAddr) -> Result<(), &'static str> {
        let o = &self.0;
        let address = address.to_canonical();
        if o.proxy(via) != Some((address, "new")) {
            return Err("proxy_not_met");
        }
        let list = o.edit(|k| {
            if !k.proxies.contains(&address) && k.proxies.len() < MAX_PROXIES {
                k.proxies.push(address);
            }
            k.proxies.clone()
        });
        o.core.confirm_proxies(&list);
        o.core.note_working_proxy(address);
        Ok(())
    }

    fn distrust(&self, address: IpAddr) {
        let o = &self.0;
        let list = o.edit(|k| {
            k.proxies.retain(|p| *p != address.to_canonical());
            k.proxies.clone()
        });
        o.core.confirm_proxies(&list);
    }

    fn probe(&self, nonce: &str, arrival: Arrival) -> Option<String> {
        let waiting = lock(&self.0.asked).remove(nonce)?;
        let _ = waiting.send(arrival);
        Some(self.0.answer(nonce))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_taken_as_people_type_it() {
        for (typed, want) in [
            ("tv.example.org", "tv.example.org"),
            (" HTTPS://TV.Example.org/web/ ", "tv.example.org"),
            ("https://tv.example.org:8443", "tv.example.org:8443"),
            ("http://tv.example.org:8096", "tv.example.org"),
            ("tv.example.org.", "tv.example.org"),
            ("büro.example.org", "xn--bro-hoa.example.org"),
            ("", ""),
        ] {
            assert_eq!(clean_domain(typed).as_deref(), Ok(want), "{typed}");
        }
        for bad in [
            "nas",
            "192.168.1.5",
            "[::1]",
            "a b.de",
            "u:p@tv.example.org",
            "ftp://x.de",
            "x_y.de",
        ] {
            assert!(clean_domain(bad).is_err(), "{bad}");
        }
    }
}
