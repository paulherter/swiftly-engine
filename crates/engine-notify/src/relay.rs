//! The way of a notice to a phone whose app is closed: engine → relay (`relay/README.md`) → Apple.
//! The relay gets the handle it made for the phone itself and an encrypted envelope, nothing else.
//!
//! Everything that is sent goes through a small queue in the database and one thread of its own
//! with its own runtime. So a dead or slow relay costs no request, no scan and no shutdown a
//! moment, and a restart loses nothing. While the switch is off nothing is queued and nothing
//! leaves the server.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ed25519_dalek::{Signer, SigningKey};
use engine_domain::notice::{
    Notice, NoticeDevice, NoticeRepo, PUSH_GRACE_MS, PushJob, effective_prefs,
};
use engine_domain::{EngineError, Id, NotifyEvent, Result, SettingRepo};
use engine_requests::crypto::Seal;
use engine_requests::net::{PinnedResolver, parse_base_url};
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, watch};
use zeroize::Zeroizing;

use crate::envelope::{self, Content};
use crate::words::{Lang, words};

pub const DEFAULT_RELAY_URL: &str = "https://swiftlyplayer.com/relay";
/// Where the two private keys and the proof of work are kept, sealed with the master key.
const KEYS: &str = "notify.relay_keys_sealed";
const KEYS_AAD: &[u8] = b"notice-relay-keys";
const PUSH: &str = "/v1/push";
const ENGINES: &str = "/v1/engines";
const POW_BITS: u32 = 20;
/// Failures in a row after which the relay is left alone for a while.
const BREAKER: u32 = 5;
/// How often a call under way is asked whether it is still wanted.
const ASK_AGAIN: Duration = Duration::from_millis(250);
/// The longest `Retry-After` that is believed.
const MAX_WAIT_S: u64 = 86_400;
/// An answer of the relay is a line of JSON.
const MAX_ANSWER: usize = 4096;

#[derive(Debug, Clone)]
pub struct RelayTiming {
    /// How long an open app has to say that it got the notice itself.
    pub grace_ms: i64,
    /// The waits after a failed attempt; after the last one the push is given up.
    pub retry_ms: Vec<i64>,
    /// How long the relay is left alone after [`BREAKER`] failures.
    pub pause_ms: i64,
    /// A notice older than this is no news any more.
    pub keep_ms: i64,
    /// How often a phone whose person is outside its hours is looked at again.
    pub hours_ms: i64,
    /// One request; the relay itself waits up to twice 10 s for Apple.
    pub request: Duration,
}

impl Default for RelayTiming {
    fn default() -> Self {
        RelayTiming {
            grace_ms: PUSH_GRACE_MS,
            retry_ms: vec![5_000, 30_000, 300_000, 1_800_000, 10_800_000],
            pause_ms: 300_000,
            keep_ms: 86_400_000,
            hours_ms: 60_000,
            request: Duration::from_secs(25),
        }
    }
}

/// Whether a phone may get something right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Open,
    /// Outside the person's hours, or its title is closed to them: it waits.
    Later,
    /// The account or the device is switched off.
    Never,
}

/// Asked with a phone and a notice for it.
pub type AskGate = Arc<dyn Fn(&NoticeDevice, &Notice) -> Gate + Send + Sync>;

/// Asked for the relay's address.
pub type AskUrl = Arc<dyn Fn() -> Result<Option<String>> + Send + Sync>;

/// How it went last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayState {
    /// Nothing was sent since the start.
    Unused,
    Ok,
    Unreachable,
    /// Reachable, but this server's clock is off by this many seconds.
    WrongClock(i64),
    /// The relay refuses this server.
    Blocked,
}

pub struct RelayConfig {
    pub repo: Arc<dyn NoticeRepo>,
    pub settings: Arc<dyn SettingRepo>,
    pub seal: Seal,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// The relay's address; `None` while the switch is off. After an error nothing is sent and nothing
    /// is thrown away.
    pub url: AskUrl,
    pub gate: AskGate,
    /// Hears of every change of the state.
    pub on_state: Arc<dyn Fn(RelayState) + Send + Sync>,
    pub timing: RelayTiming,
}

#[derive(Serialize, Deserialize)]
struct Keys {
    /// Ed25519 seed: signs what goes to the relay.
    sign: String,
    /// X25519: the phone knows by it that a notice is from this engine.
    notice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pow: Option<String>,
}

struct Identity {
    sign: SigningKey,
    notice: Zeroizing<[u8; 32]>,
    notice_public: String,
    engine_id: String,
}

struct Mem {
    state: RelayState,
    failures: u32,
    paused_until: i64,
    /// The relay's clock minus ours, in seconds, once it complained.
    offset: i64,
    pow: Option<String>,
    /// The relay that the waits and failed attempts in the queue are about.
    about: Option<String>,
}

struct Inner {
    c: RelayConfig,
    id: Identity,
    client: reqwest::Client,
    mem: Mutex<Mem>,
    wake: Notify,
    stop: watch::Sender<bool>,
    stopped: AtomicBool,
}

/// Cheap to clone; clones share the queue and the state.
#[derive(Clone)]
pub struct Relay {
    i: Arc<Inner>,
}

/// The id the relay gives an engine: the first 16 bytes of SHA-256(public key), base32.
pub fn engine_id(public: &[u8; 32]) -> String {
    let hash = Sha256::digest(public);
    let mut out = String::with_capacity(26);
    let (mut bits, mut have) = (0u32, 0u32);
    for b in &hash[..16] {
        bits = (bits << 8) | u32::from(*b);
        have += 8;
        while have >= 5 {
            have -= 5;
            out.push(base32((bits >> have) & 31));
        }
        bits &= (1 << have) - 1;
    }
    if have > 0 {
        out.push(base32((bits << (5 - have)) & 31));
    }
    out
}

fn base32(v: u32) -> char {
    char::from(b"abcdefghijklmnopqrstuvwxyz234567"[v as usize & 31])
}

/// A number whose SHA-256 with the public key in front starts with 20 zero bits (about a million
/// tries, under a second). `None` when `stop` turned true.
pub fn proof_of_work(public: &[u8; 32], stop: &dyn Fn() -> bool) -> Option<String> {
    let base = Sha256::new_with_prefix(public);
    let mut n = 0u64;
    loop {
        let text = n.to_string();
        let mut h = base.clone();
        h.update(text.as_bytes());
        let hash = h.finalize();
        let head = u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]);
        if head >> (32 - POW_BITS) == 0 {
            return Some(text);
        }
        n += 1;
        if n.is_multiple_of(8192) && stop() {
            return None;
        }
    }
}

/// `X-Sig` of a request: the path is always the route, without the folder the relay lives in.
pub fn sign_request(key: &SigningKey, path: &str, ts: i64, body: &str) -> String {
    let hash: String = Sha256::digest(body.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let message = format!("swiftly-relay-v1\nPOST\n{path}\n{ts}\n{hash}");
    B64.encode(key.sign(message.as_bytes()).to_bytes())
}

/// An address an admin typed: https, or plain http to this very machine (an own proxy, a test).
pub fn check_relay_url(text: &str) -> std::result::Result<String, String> {
    let url = parse_base_url(text)?;
    let host = url.host_str().unwrap_or_default();
    let here = host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if url.scheme() != "https" && !here {
        return Err("use https://".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn key32(hex_text: &str) -> Option<[u8; 32]> {
    B64.decode(hex_text).ok()?.try_into().ok()
}

fn load_keys(c: &RelayConfig) -> Option<Keys> {
    let stored = c.settings.get(KEYS).ok()??;
    let blob = B64.decode(stored.as_str()?).ok()?;
    serde_json::from_str(&Zeroizing::new(c.seal.open(&blob, KEYS_AAD)?)).ok()
}

fn save_keys(c: &RelayConfig, k: &Keys) -> Result<()> {
    let text =
        Zeroizing::new(serde_json::to_string(k).map_err(|e| EngineError::Io(e.to_string()))?);
    let sealed = B64.encode(c.seal.seal(&text, KEYS_AAD));
    c.settings.set(KEYS, Value::String(sealed), (c.clock)())
}

/// What the relay said to one request.
#[derive(Debug, PartialEq)]
enum Answer {
    Ok,
    /// The phone is gone; since when, if Apple knows (Unix seconds).
    Gone(Option<i64>),
    /// Too many: come again in so many seconds.
    Wait {
        seconds: i64,
        /// Not only this phone, this whole server.
        everybody: bool,
    },
    UnknownEngine,
    BadClock(i64),
    Blocked,
    /// Never works; not repeated.
    Refused(String),
    /// Reachable, but this one did not get through (Apple, a used signature).
    Later(String),
    /// Not there or broken.
    Down(String),
    /// Not asked, or no longer of interest: the switch, the relay, the phone or what the person may
    /// get changed meanwhile.
    Off,
}

fn read_answer(status: u16, retry_after: Option<u64>, body: &str) -> Answer {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let word = v["error"].as_str().unwrap_or_default();
    // Only plain words of ours reach the log, never text a stranger's server chose.
    let said = format!("answered {status}");
    match status {
        200 if v.is_object() => Answer::Ok,
        401 => match word {
            "unknown_engine" => Answer::UnknownEngine,
            "bad_clock" => v["now"]
                .as_i64()
                .map_or(Answer::Refused(said), Answer::BadClock),
            "replayed" => Answer::Later(said),
            _ => Answer::Refused(said),
        },
        403 if word == "engine_blocked" => Answer::Blocked,
        410 if word == "device_gone" => Answer::Gone(v["since"].as_i64()),
        429 => Answer::Wait {
            seconds: retry_after
                .or_else(|| v["retryAfter"].as_u64())
                .unwrap_or(60)
                .clamp(1, MAX_WAIT_S) as i64,
            everybody: v["scope"] == "server",
        },
        502 if word == "apns" && v["retry"] == false => Answer::Refused(said),
        502 if word == "apns" => Answer::Later(said),
        // A relay answers these paths with JSON of its own; a web server without one says 404, a
        // moved one redirects, a login page says 200.
        200..=399 | 404 | 405 | 408 | 425 | 500..=599 => Answer::Down(said),
        _ => Answer::Refused(said),
    }
}

/// What to do after one push.
enum Next {
    Go,
    /// Leave the relay alone until the pause is over.
    Pause,
    /// Nothing more for this phone for now.
    Full,
    /// Something changed under way: look at this one again soon.
    Again,
}

/// How a queued notice stands right now.
enum Look {
    Go(Box<PushJob>),
    /// It waits for the person's hours or for its title.
    Later,
    /// Never any more.
    Drop,
}

impl Relay {
    /// Reads the engine's keys, or makes them at the first start.
    pub fn new(c: RelayConfig) -> Result<Relay> {
        let keys = match load_keys(&c) {
            Some(k) if key32(&k.sign).is_some() && key32(&k.notice).is_some() => k,
            old => {
                if old.is_some() || c.settings.get(KEYS)?.is_some() {
                    tracing::warn!(
                        "the keys for phone notices are unusable, phones register again"
                    );
                }
                let k = Keys {
                    sign: B64.encode(rand::random::<[u8; 32]>()),
                    notice: B64.encode(rand::random::<[u8; 32]>()),
                    pow: None,
                };
                save_keys(&c, &k)?;
                k
            }
        };
        let bad = || EngineError::Io("the keys for phone notices are unusable".into());
        let sign = SigningKey::from_bytes(&Zeroizing::new(key32(&keys.sign).ok_or_else(bad)?));
        let notice = Zeroizing::new(key32(&keys.notice).ok_or_else(bad)?);
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10).min(c.timing.request))
            .timeout(c.timing.request)
            .user_agent("Swiftly-Engine")
            .build()
            .map_err(|_| EngineError::Io("cannot start the HTTP client".into()))?;
        let id = Identity {
            notice_public: B64.encode(envelope::public_key(&notice)),
            engine_id: engine_id(&sign.verifying_key().to_bytes()),
            sign,
            notice,
        };
        let about = (c.url)().ok().flatten();
        Ok(Relay {
            i: Arc::new(Inner {
                id,
                client,
                mem: Mutex::new(Mem {
                    state: RelayState::Unused,
                    failures: 0,
                    paused_until: 0,
                    offset: 0,
                    pow: keys.pow,
                    about,
                }),
                wake: Notify::new(),
                stop: watch::Sender::new(false),
                stopped: AtomicBool::new(false),
                c,
            }),
        })
    }

    fn mem(&self) -> MutexGuard<'_, Mem> {
        self.i.mem.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn now(&self) -> i64 {
        (self.i.c.clock)()
    }

    fn url(&self) -> Result<Option<String>> {
        (self.i.c.url)()
    }

    /// The switch is on and it is still this relay. What cannot be read counts as no.
    fn still(&self, url: &str) -> bool {
        self.url().is_ok_and(|u| u.as_deref() == Some(url))
    }

    /// The engine's public key the app pins (X25519, base64url).
    pub fn notice_key(&self) -> &str {
        &self.i.id.notice_public
    }

    /// The engine's id at the relay; `None` while the switch is off.
    pub fn engine_id(&self) -> Option<&str> {
        self.url().ok()?.map(|_| self.i.id.engine_id.as_str())
    }

    pub fn state(&self) -> RelayState {
        self.mem().state
    }

    fn set_state(&self, s: RelayState) {
        let changed = std::mem::replace(&mut self.mem().state, s) != s;
        if changed {
            (self.i.c.on_state)(s);
        }
    }

    // ---- the queue ----

    /// A notice that raises an alert was written: queue it for the person's phones.
    pub fn queue(&self, n: &Notice) {
        // Queueing sends nothing: when the switch is not readable, the round asks again.
        if matches!(self.url(), Ok(None)) {
            return;
        }
        let now = self.now();
        let due = now + self.i.c.timing.grace_ms;
        match self.i.c.repo.queue_push(n.user_id, n.id, now, due) {
            Ok(0) => {}
            Ok(_) => self.i.wake.notify_one(),
            Err(e) => tracing::warn!(error = %e, "notice not queued for the phone"),
        }
    }

    /// The switch or the address changed: another relay starts with a clean slate.
    pub fn settings_changed(&self) {
        {
            let mut m = self.mem();
            (m.failures, m.paused_until, m.offset) = (0, 0, 0);
        }
        self.set_state(RelayState::Unused);
        // Off: here already, not only in the next round, so a quick off and on brings no burst.
        if matches!(self.url(), Ok(None))
            && let Err(e) = self.i.c.repo.drop_pushes_before(i64::MAX)
        {
            tracing::warn!(error = %e, "waiting notices not dropped");
        }
        self.i.wake.notify_one();
    }

    // ---- the thread ----

    /// Starts the one thread that talks to the relay.
    pub fn start(&self) {
        let me = self.clone();
        let started = std::thread::Builder::new()
            .name("notice-relay".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        rt.block_on(me.work());
                        // A name lookup that hangs must not hold the thread.
                        rt.shutdown_background();
                    }
                    Err(e) => tracing::error!(error = %e, "phone notices are off"),
                }
            });
        if let Err(e) = started {
            tracing::error!(error = %e, "phone notices are off");
        }
    }

    /// Ends the thread; a request that is under way is dropped and repeated after the next start.
    pub fn stop(&self) {
        self.i.stopped.store(true, Ordering::Relaxed);
        self.i.stop.send_replace(true);
    }

    fn is_stopped(&self) -> bool {
        self.i.stopped.load(Ordering::Relaxed)
    }

    async fn work(&self) {
        let mut stop = self.i.stop.subscribe();
        while !self.is_stopped() {
            let me = self.clone();
            // A task of its own: a bug in one round must not end all phone notices for good.
            let mut round = tokio::spawn(async move { me.run_due().await });
            let sleep = tokio::select! {
                r = &mut round => r.unwrap_or(Some(Duration::from_secs(60))),
                _ = stop.wait_for(|s| *s) => {
                    round.abort();
                    return;
                }
            };
            let nap = async {
                match sleep {
                    Some(d) => tokio::time::sleep(d).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = nap => {}
                () = self.i.wake.notified() => {}
                _ = stop.wait_for(|s| *s) => return,
            }
        }
    }

    /// Sends what is due. Answers when to look again: `None` = when something new is queued.
    pub async fn run_due(&self) -> Option<Duration> {
        self.round().await.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "phone notices: the queue is not readable");
            Some(Duration::from_secs(60))
        })
    }

    async fn round(&self) -> Result<Option<Duration>> {
        let repo = &self.i.c.repo;
        let t = &self.i.c.timing;
        let Some(url) = self.url()? else {
            // Also what was queued while the switch could not be read.
            repo.drop_pushes_before(i64::MAX)?;
            return Ok(None);
        };
        let start = self.now();
        // Another relay than last time. Here and not where the setting changes: a last answer of the
        // old one may come after that.
        if self.mem().about.as_deref() != Some(&url) {
            repo.forget_holds(start)?;
            let mut m = self.mem();
            (m.failures, m.paused_until, m.offset) = (0, 0, 0);
            m.about = Some(url.clone());
        }
        if repo.next_push_after(i64::MIN)?.is_none() {
            return Ok(None);
        }
        repo.drop_pushes_before(start - t.keep_ms)?;
        let mut after = None;
        let (mut held, mut again) = (false, false);
        // Phones the relay takes nothing for right now; this page still lists their other notices.
        let mut full = std::collections::HashSet::new();
        'all: loop {
            let page = repo.due_pushes(start, after, 50)?;
            for (notice, device) in &page {
                if self.is_stopped() {
                    return Ok(None);
                }
                if let Some(d) = self.pause_left() {
                    return Ok(Some(d));
                }
                after = Some((*notice, *device));
                if full.contains(device) {
                    continue;
                }
                // Read again now: the requests before this one took time, and meanwhile the app may
                // have opened, the person signed out or read the notice elsewhere.
                let job = match self.look(*notice, *device)? {
                    Look::Go(job) => *job,
                    Look::Later => {
                        held = true;
                        continue;
                    }
                    Look::Drop => {
                        repo.drop_push(*notice, *device)?;
                        continue;
                    }
                };
                // Another address or off: the next round begins with that.
                if !self.still(&url) {
                    return Ok(Some(Duration::from_millis(50)));
                }
                match self.push(&url, job).await? {
                    Next::Go => {}
                    Next::Full => {
                        full.insert(*device);
                    }
                    Next::Again => again = true,
                    Next::Pause => break 'all,
                }
            }
            if page.len() < 50 {
                break;
            }
        }
        if let Some(d) = self.pause_left() {
            return Ok(Some(d));
        }
        let now = self.now();
        // From the start of the round: what became due while it ran is due now.
        let next = repo.next_push_after(start)?.map(|at| at - now);
        let hours = held.then_some(t.hours_ms);
        // At most a minute, so a clock that is set back does not keep a notice for hours.
        Ok(next
            .into_iter()
            .chain(hours)
            .chain(again.then_some(1_000))
            .min()
            .map(|ms| Duration::from_millis(ms.clamp(50, 60_000) as u64)))
    }

    /// The rest of the pause, a minute at most.
    fn pause_left(&self) -> Option<Duration> {
        let now = self.now();
        let mut m = self.mem();
        // Further away than any pause: the clock was set back.
        if m.paused_until - now > MAX_WAIT_S as i64 * 1000 {
            m.paused_until = 0;
        }
        (m.paused_until > now)
            .then(|| Duration::from_millis((m.paused_until - now).clamp(50, 60_000) as u64))
    }

    fn look(&self, notice: i64, device: Id) -> Result<Look> {
        let Some(job) = self.i.c.repo.push_job(notice, device)? else {
            return Ok(Look::Drop);
        };
        if !self.still_wanted(&job)? {
            return Ok(Look::Drop);
        }
        Ok(match (self.i.c.gate)(&job.device, &job.notice) {
            Gate::Open => Look::Go(Box::new(job)),
            Gate::Later => Look::Later,
            Gate::Never => Look::Drop,
        })
    }

    /// Asked before every single call: the switch is on, it is still this relay, and the phone and
    /// the person are as they were when the message was made. What cannot be read counts as no.
    fn may_call(&self, url: &str, job: &PushJob) -> bool {
        !self.is_stopped()
            && self.still(url)
            && matches!(self.look(job.notice.id, job.device.id), Ok(Look::Go(now))
                if (&now.device.push, &now.device.lang) == (&job.device.push, &job.device.lang))
    }

    fn still_wanted(&self, job: &PushJob) -> Result<bool> {
        if job.notice.read_at.is_some()
            || job.device.push.is_none()
            || job.device.user_id != job.notice.user_id
        {
            return Ok(false);
        }
        if job.notice.event == NotifyEvent::Test {
            return Ok(true);
        }
        Ok(effective_prefs(&self.i.c.repo.prefs(job.notice.user_id)?)
            .iter()
            .any(|p| p.event == job.notice.event && p.alert))
    }

    fn seal(&self, job: &PushJob, key: &str) -> Option<String> {
        let n = &job.notice;
        let lang = job.device.lang.as_deref().map_or(Lang::De, Lang::of);
        let w = words(n.event, &n.args, lang);
        let text = |id: Option<Id>| id.map(|i| i.to_string());
        let content = Content {
            id: n.id,
            event: n.event.as_str().to_owned(),
            title: w.title,
            sub: w.sub,
            item_id: text(n.item_id),
            // Apps open this as a request to load something.
            request_id: text(n.request_id.filter(|_| !n.event.is_delete_request())),
            issue_id: text(n.issue_id),
            created_at: n.created_at,
        };
        envelope::seal(
            &self.i.id.notice,
            &envelope::device_key(key)?,
            &job.device.id.to_string(),
            &content.plaintext(),
        )
    }

    async fn push(&self, url: &str, job: PushJob) -> Result<Next> {
        let repo = &self.i.c.repo;
        let (notice, device) = (job.notice.id, job.device.id);
        let Some(to) = job.device.push.clone() else {
            return Ok(Next::Go);
        };
        let envelope = match &job.envelope {
            Some(e) => e.clone(),
            None => {
                let Some(e) = self.seal(&job, &to.key) else {
                    tracing::warn!("a phone's key does not work, its notice is not sent");
                    repo.drop_push(notice, device)?;
                    return Ok(Next::Go);
                };
                // Kept before it is sent: an attempt after a lost answer or a restart must be the
                // same message, else the phone shows it twice.
                if !repo.save_push_envelope(notice, &job.device, &e)? {
                    return Ok(Next::Again);
                }
                e
            }
        };
        let handle = json!(to.handle);
        let body = format!(r#"{{"device":{handle},"blob":{envelope}}}"#);
        let mut answer = self.signed(url, &body, &job).await;
        for _ in 0..2 {
            match answer {
                Answer::UnknownEngine => match self.register(url, &job).await {
                    Answer::Ok => answer = self.signed(url, &body, &job).await,
                    // The relay takes no new engines right now; that holds for every phone.
                    Answer::Wait { seconds, .. } => {
                        answer = Answer::Wait {
                            seconds,
                            everybody: true,
                        };
                    }
                    same @ (Answer::Down(_) | Answer::Off) => answer = same,
                    other => {
                        tracing::warn!(?other, "the relay did not take this server");
                        answer = Answer::Later("not registered".into());
                    }
                },
                // Its clock counts for the signature; the admin is told that ours is wrong.
                Answer::BadClock(now) if self.still(url) => {
                    let offset = now - self.now().div_euclid(1000);
                    // Under a minute is no wrong clock (it was corrected meanwhile).
                    self.mem().offset = if offset.abs() < 60 { 0 } else { offset };
                    answer = self.signed(url, &body, &job).await;
                }
                _ => break,
            }
        }
        // The word of a relay that is no longer ours says nothing about the one that is now.
        let ours = self.still(url);
        if !ours && answer != Answer::Ok {
            answer = Answer::Off;
        }
        let offset = self.mem().offset;
        if ours && !matches!(answer, Answer::Down(_) | Answer::Off) {
            self.mem().failures = 0;
            self.set_state(match answer {
                Answer::Blocked => RelayState::Blocked,
                _ if offset != 0 => RelayState::WrongClock(offset),
                _ => RelayState::Ok,
            });
        }
        match answer {
            Answer::Ok => repo.drop_push(notice, device)?,
            Answer::Off => return Ok(Next::Again),
            // The app got a new handle after the phone was given up: that one still counts.
            Answer::Gone(Some(since)) if to.set_at > since.saturating_mul(1000) => {
                self.again(&job)?;
            }
            Answer::Gone(_) => {
                repo.forget_device_push(device, &to.handle)?;
                // Still queued: the app sent a new handle while this request ran.
                if repo.push_job(notice, device)?.is_some() {
                    self.again(&job)?;
                }
            }
            Answer::Wait {
                seconds,
                everybody: true,
            } => {
                self.mem().paused_until = self.now() + seconds * 1000;
                return Ok(Next::Pause);
            }
            Answer::Wait { seconds, .. } => {
                repo.hold_pushes(device, self.now() + seconds * 1000)?;
                return Ok(Next::Full);
            }
            Answer::Blocked | Answer::Refused(_) => {
                tracing::warn!(?answer, "the relay refused a notice, it is not repeated");
                repo.drop_push(notice, device)?;
            }
            Answer::Later(_) | Answer::UnknownEngine | Answer::BadClock(_) => self.again(&job)?,
            Answer::Down(why) => {
                self.again(&job)?;
                let pause = {
                    let mut m = self.mem();
                    m.failures = m.failures.saturating_add(1);
                    let pause = m.failures >= BREAKER;
                    if pause {
                        m.paused_until = (self.i.c.clock)() + self.i.c.timing.pause_ms;
                    }
                    pause
                };
                tracing::debug!(why, "the relay did not answer");
                if pause {
                    self.set_state(RelayState::Unreachable);
                    return Ok(Next::Pause);
                }
            }
        }
        Ok(Next::Go)
    }

    /// The next attempt, or the end of this push; the inbox keeps the notice either way.
    fn again(&self, job: &PushJob) -> Result<()> {
        let repo = &self.i.c.repo;
        match self.i.c.timing.retry_ms.get(job.attempt as usize) {
            Some(wait) => repo.retry_push(
                job.notice.id,
                job.device.id,
                job.attempt + 1,
                self.now() + wait,
            ),
            None => repo.drop_push(job.notice.id, job.device.id),
        }
    }

    // ---- requests ----

    async fn signed(&self, url: &str, body: &str, job: &PushJob) -> Answer {
        if !self.may_call(url, job) {
            return Answer::Off;
        }
        let ts = self.now().div_euclid(1000) + self.mem().offset;
        let sig = sign_request(&self.i.id.sign, PUSH, ts, body);
        let headers = [
            ("X-Engine", self.i.id.engine_id.clone()),
            ("X-Ts", ts.to_string()),
            ("X-Sig", sig),
        ];
        self.while_wanted(url, job, self.post(url, PUSH, body, &headers))
            .await
    }

    /// Making a connection and waiting for Apple takes time, and the reason for the call can end
    /// meanwhile. Then it is dropped, as at the engine's end. Whether it still arrived does not matter:
    /// if it is wanted again, the same message goes out again.
    async fn while_wanted(
        &self,
        url: &str,
        job: &PushJob,
        call: impl Future<Output = Answer>,
    ) -> Answer {
        let ended = async {
            loop {
                tokio::time::sleep(ASK_AGAIN).await;
                if !self.may_call(url, job) {
                    return;
                }
            }
        };
        tokio::select! {
            a = call => a,
            () = ended => Answer::Off,
        }
    }

    async fn register(&self, url: &str, job: &PushJob) -> Answer {
        let public = self.i.id.sign.verifying_key().to_bytes();
        let kept = self.mem().pow.clone();
        let pow = match kept {
            Some(p) => p,
            None => {
                let Some(p) = proof_of_work(&public, &|| self.is_stopped()) else {
                    return Answer::Down("stopped".into());
                };
                let saved = save_keys(
                    &self.i.c,
                    &Keys {
                        sign: B64.encode(self.i.id.sign.to_bytes()),
                        notice: B64.encode(*self.i.id.notice),
                        pow: Some(p.clone()),
                    },
                );
                if let Err(e) = saved {
                    tracing::warn!(error = %e, "the proof of work is not kept");
                }
                self.mem().pow = Some(p.clone());
                p
            }
        };
        // The proof took a moment.
        if !self.may_call(url, job) {
            return Answer::Off;
        }
        let body = json!({"pub": B64.encode(public), "pow": pow}).to_string();
        self.while_wanted(url, job, self.post(url, ENGINES, &body, &[]))
            .await
    }

    async fn post(&self, url: &str, path: &str, body: &str, headers: &[(&str, String)]) -> Answer {
        let base = match check_relay_url(url) {
            Ok(u) => u,
            Err(e) => return Answer::Down(e),
        };
        let mut req = self
            .i
            .client
            .post(format!("{base}{path}"))
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_owned());
        for (k, v) in headers {
            req = req.header(*k, v);
        }
        let mut resp = match req.send().await {
            Ok(r) => r,
            Err(e) if e.is_timeout() => return Answer::Down("no answer in time".into()),
            Err(_) => return Answer::Down("not reachable".into()),
        };
        let status = resp.status().as_u16();
        let after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let mut text = Vec::new();
        while text.len() <= MAX_ANSWER {
            match resp.chunk().await {
                Ok(Some(c)) => text.extend_from_slice(&c),
                Ok(None) => break,
                // Whether it arrived is unknown; the same message again does no harm.
                Err(_) => return Answer::Down("the answer broke off".into()),
            }
        }
        text.truncate(MAX_ANSWER);
        read_answer(status, after, &String::from_utf8_lossy(&text))
    }
}
