//! The OpenSubtitles REST API v1 (`api.opensubtitles.com`): search, login, download. Every call
//! goes through the pinned public resolver and the address guard of `engine_requests::net`, never
//! follows a redirect and never uses a proxy. Calls are spaced (the service allows about ten a
//! second, a login one a second); a 429 is waited out once when the wait is short. The daily
//! download quota is read from every download answer and refused early once it is used up.
//! Error texts never contain the API key, the password, a token or an address.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_domain::{EngineError, Result};
use engine_requests::net::{PublicResolver, check_fetch_url};
use serde_json::{Value, json};
use swiftly_net::Url;
use tokio::sync::Mutex as AsyncMutex;

use crate::lang;

pub const DEFAULT_BASE: &str = "https://api.opensubtitles.com/api/v1";
const USER_AGENT: &str = concat!("Swiftly-Engine v", env!("CARGO_PKG_VERSION"));
/// An answer of the API (JSON) is never larger than this.
const MAX_JSON: usize = 2 * 1024 * 1024;
/// A subtitle file is never larger than this.
const MAX_FILE: usize = 5 * 1024 * 1024;
/// A token lives 24 hours; we renew after 23.
const TOKEN_LIFE_MS: i64 = 23 * 3_600_000;
/// How many results one search returns at most.
const MAX_RESULTS: usize = 50;

#[derive(Debug, Clone)]
pub struct Timing {
    /// Minimum time between two calls.
    pub gap: Duration,
    /// Minimum time between two logins.
    pub login_gap: Duration,
    /// The longest `Retry-After` that is waited out (once) instead of reported.
    pub max_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            gap: Duration::from_millis(250),
            login_gap: Duration::from_millis(1100),
            max_wait: Duration::from_secs(3),
        }
    }
}

impl Timing {
    /// No spacing at all (tests).
    pub fn instant() -> Self {
        Timing {
            gap: Duration::ZERO,
            login_gap: Duration::ZERO,
            max_wait: Duration::from_secs(3),
        }
    }
}

/// What the admin entered. Never printed.
#[derive(Clone)]
pub struct Creds {
    pub api_key: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl std::fmt::Debug for Creds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Creds(..)")
    }
}

/// What one search asks for.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub episode: bool,
    /// Movie title, or series title for an episode (used only without an id).
    pub title: String,
    pub year: Option<i32>,
    pub imdb: Option<String>,
    pub tmdb: Option<String>,
    pub season: Option<u32>,
    pub episode_no: Option<u32>,
    pub hash: Option<String>,
    /// Two-letter codes.
    pub languages: Vec<String>,
}

/// One subtitle of a search result.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The OpenSubtitles file id (what `download` takes).
    pub file_id: u64,
    /// Two-letter language code.
    pub language: String,
    pub name: String,
    pub author: Option<String>,
    pub comment: Option<String>,
    pub uploaded: Option<String>,
    pub rating: Option<f64>,
    pub downloads: u64,
    pub hash_match: bool,
    pub ai_translated: bool,
    pub machine_translated: bool,
    pub forced: bool,
    pub hearing_impaired: bool,
}

/// A downloaded subtitle file (SRT).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub bytes: Vec<u8>,
    pub remaining: Option<i64>,
}

/// What the service says about the daily quota, as far as we know.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuotaInfo {
    pub remaining: Option<i64>,
    /// Human text of the renewal ("23 hours and 56 minutes").
    pub resets_in: Option<String>,
    /// True while downloads are refused locally until the quota renews.
    pub blocked: bool,
}

#[derive(Default)]
struct State {
    token: Option<(String, i64)>,
    remaining: Option<i64>,
    resets_in: Option<String>,
    blocked_until_ms: i64,
}

pub struct Api {
    http: reqwest::Client,
    base: String,
    timing: Timing,
    pace: AsyncMutex<Option<Instant>>,
    login_pace: AsyncMutex<Option<Instant>>,
    state: Mutex<State>,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
}

struct Reply {
    status: u16,
    body: Vec<u8>,
}

fn problem(text: impl Into<String>) -> EngineError {
    EngineError::invalid("subtitles", text)
}

/// A remote text for our own message: no control characters, short.
fn clip(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn message_of(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(clip))
        .unwrap_or_default()
}

/// Seconds out of "23 hours and 56 minutes" (or "1 hour", "5 minutes").
fn renewal_secs(text: &str) -> Option<u64> {
    let words: Vec<&str> = text.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let mut total = 0u64;
    let mut found = false;
    for w in words.windows(2) {
        let Ok(n) = w[0].parse::<u64>() else { continue };
        if w[1].starts_with("hour") {
            total += n.min(48) * 3600;
            found = true;
        } else if w[1].starts_with("minute") {
            total += n.min(59) * 60;
            found = true;
        }
    }
    found.then_some(total)
}

/// "in 23 hours and 56 minutes" out of the quota message, as the text after `renewed in`.
fn renewal_text(message: &str) -> Option<String> {
    let at = message.find("renewed in ")? + "renewed in ".len();
    let rest = &message[at..];
    let end = rest.find(" (").unwrap_or(rest.len());
    let t = rest[..end].trim().trim_end_matches('.');
    (!t.is_empty()).then(|| t.to_owned())
}

fn digits(id: &str) -> Option<String> {
    let d = id.trim().trim_start_matches("tt").trim_start_matches('0');
    (!d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.to_owned())
}

impl Api {
    /// `base` is the API address (tests point it at a fake server). An unusable one falls back to
    /// the real service.
    pub fn new(base: &str, timing: Timing, now: Box<dyn Fn() -> i64 + Send + Sync>) -> Api {
        let base = if check_fetch_url(base).is_ok() {
            base.trim_end_matches('/').to_owned()
        } else {
            DEFAULT_BASE.to_owned()
        };
        let http = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PublicResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(25))
            .user_agent(USER_AGENT)
            .build()
            .unwrap_or_default();
        Api {
            http,
            base,
            timing,
            pace: AsyncMutex::new(None),
            login_pace: AsyncMutex::new(None),
            state: Mutex::new(State::default()),
            now,
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forgets the login (the admin changed the credentials).
    pub fn forget_login(&self) {
        let mut s = self.st();
        s.token = None;
        s.blocked_until_ms = 0;
        s.remaining = None;
        s.resets_in = None;
    }

    pub fn quota(&self) -> QuotaInfo {
        let s = self.st();
        QuotaInfo {
            remaining: s.remaining,
            resets_in: s.resets_in.clone(),
            blocked: s.blocked_until_ms > (self.now)(),
        }
    }

    fn url(&self, path: &str, params: &[(&str, String)]) -> Result<Url> {
        let mut u = check_fetch_url(&format!("{}{path}", self.base))
            .map_err(|_| problem("the OpenSubtitles address is not usable"))?;
        if !params.is_empty() {
            let mut q = u.query_pairs_mut();
            for (k, v) in params {
                q.append_pair(k, v);
            }
        }
        Ok(u)
    }

    async fn wait_turn(&self, gate: &AsyncMutex<Option<Instant>>, gap: Duration) {
        let mut last = gate.lock().await;
        if let Some(t) = *last {
            let due = t + gap;
            let now = Instant::now();
            if due > now {
                tokio::time::sleep(due - now).await;
            }
        }
        *last = Some(Instant::now());
    }

    async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| net_error(&e))? {
            if out.len() + chunk.len() > cap {
                return Err(problem("OpenSubtitles sent an answer that is too large"));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// Sends a request (built again for the one retry). A 429 with a short `Retry-After` is waited
    /// out once; a longer one, or a second 429, is reported with the wait.
    async fn send(&self, build: impl Fn() -> reqwest::RequestBuilder, cap: usize) -> Result<Reply> {
        for attempt in 0..2 {
            self.wait_turn(&self.pace, self.timing.gap).await;
            let resp = build().send().await.map_err(|e| net_error(&e))?;
            let status = resp.status().as_u16();
            let wait = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok());
            if status == 429 {
                let secs = wait.unwrap_or(1);
                if attempt == 0 && Duration::from_secs(secs) <= self.timing.max_wait {
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                    continue;
                }
                return Err(problem(format!(
                    "OpenSubtitles says too many requests; try again in {secs} s"
                )));
            }
            let body = Self::read_capped(resp, cap).await?;
            return Ok(Reply { status, body });
        }
        Err(problem(
            "OpenSubtitles says too many requests; try again later",
        ))
    }

    fn keyed(&self, req: reqwest::RequestBuilder, c: &Creds) -> reqwest::RequestBuilder {
        req.header("Api-Key", c.api_key.as_str())
            .header("Accept", "application/json")
    }

    /// The text for an answer that is not a success.
    fn refuse(r: &Reply, what: &str) -> EngineError {
        let msg = message_of(&r.body);
        match r.status {
            401 => problem("OpenSubtitles refused the login: check the user name and password"),
            403 => problem(
                "OpenSubtitles refused the API key: it takes the key from \"API consumers\" in the profile on opensubtitles.com, not a login token",
            ),
            404 => EngineError::NotFound,
            400 | 406 | 410 | 422 => problem(if msg.is_empty() {
                format!("OpenSubtitles did not accept the {what}")
            } else {
                format!("OpenSubtitles did not accept the {what}: {msg}")
            }),
            _ => {
                tracing::warn!(status = r.status, "OpenSubtitles {what} failed");
                EngineError::External {
                    provider: "opensubtitles".into(),
                }
            }
        }
    }

    /// Logs in and returns the token; `None` when no user name is set (anonymous use).
    async fn token(&self, c: &Creds, renew: bool) -> Result<Option<String>> {
        let (Some(user), Some(pass)) = (&c.username, &c.password) else {
            return Ok(None);
        };
        if !renew {
            let s = self.st();
            if let Some((t, until)) = &s.token
                && *until > (self.now)()
            {
                return Ok(Some(t.clone()));
            }
        }
        self.wait_turn(&self.login_pace, self.timing.login_gap)
            .await;
        let url = self.url("/login", &[])?;
        let body = json!({"username": user, "password": pass}).to_string();
        let r = self
            .send(
                || {
                    self.keyed(self.http.post(url.as_str()), c)
                        .header("Content-Type", "application/json")
                        .body(body.clone())
                },
                MAX_JSON,
            )
            .await?;
        if r.status != 200 {
            return Err(Self::refuse(&r, "login"));
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|_| EngineError::External {
            provider: "opensubtitles".into(),
        })?;
        let token = v
            .get("token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| problem("OpenSubtitles did not return a login token"))?
            .to_owned();
        if let Some(n) = v
            .pointer("/user/remaining_downloads")
            .and_then(Value::as_i64)
        {
            self.st().remaining = Some(n);
        }
        self.st().token = Some((token.clone(), (self.now)() + TOKEN_LIFE_MS));
        Ok(Some(token))
    }

    /// Checks the key (and the login when there is one). The text says what was found.
    pub async fn check(&self, c: &Creds) -> Result<String> {
        // The login answers 403 to a key the service does not know.
        if self.token(c, true).await?.is_some() {
            let q = self.quota();
            return Ok(match q.remaining {
                Some(n) => format!("Connected and signed in; {n} downloads left today."),
                None => "Connected and signed in.".to_owned(),
            });
        }
        // Formats and searches are answered whatever the key is; only login and download look at it. A download that
        // names no file spends nothing: a wrong key is refused (403), a good one is told what is missing.
        let url = self.url("/download", &[])?;
        let r = self
            .send(
                || {
                    self.keyed(self.http.post(url.as_str()), c)
                        .header("Content-Type", "application/json")
                        .body("{}")
                },
                MAX_JSON,
            )
            .await?;
        if !matches!(r.status, 200 | 400 | 401 | 406 | 422) {
            return Err(Self::refuse(&r, "request"));
        }
        Ok("Connected. Without a user name the daily download limit is very low.".to_owned())
    }

    pub async fn search(&self, c: &Creds, q: &Query) -> Result<Vec<Found>> {
        let mut p: Vec<(&str, String)> = Vec::new();
        let (imdb, tmdb) = (
            q.imdb.as_deref().and_then(digits),
            q.tmdb.as_deref().and_then(digits),
        );
        let have_id = imdb.is_some() || tmdb.is_some();
        if q.episode {
            if let Some(i) = imdb {
                p.push(("parent_imdb_id", i));
            } else if let Some(t) = tmdb {
                p.push(("parent_tmdb_id", t));
            }
            if let Some(s) = q.season {
                p.push(("season_number", s.to_string()));
            }
            if let Some(e) = q.episode_no {
                p.push(("episode_number", e.to_string()));
            }
        } else if let Some(i) = imdb {
            p.push(("imdb_id", i));
        } else if let Some(t) = tmdb {
            p.push(("tmdb_id", t));
        }
        if let Some(h) = q.hash.as_ref().filter(|h| h.len() == 16) {
            p.push(("moviehash", h.to_ascii_lowercase()));
        }
        if !have_id && q.hash.is_none() {
            let t = clip(&q.title);
            if t.is_empty() {
                return Err(problem("this item has no title or id to search with"));
            }
            p.push(("query", t));
            if !q.episode
                && let Some(y) = q.year
            {
                p.push(("year", y.to_string()));
            }
        }
        let mut langs: Vec<String> = q
            .languages
            .iter()
            .filter_map(|l| lang::two_letter(l))
            .collect();
        langs.sort();
        langs.dedup();
        if !langs.is_empty() {
            p.push(("languages", langs.join(",")));
        }
        p.push((
            "type",
            if q.episode { "episode" } else { "movie" }.to_owned(),
        ));
        // The service wants the parameters sorted by name, in lower case.
        p.sort_by(|a, b| a.0.cmp(b.0));
        let url = self.url("/subtitles", &p)?;
        let r = self
            .send(|| self.keyed(self.http.get(url.as_str()), c), MAX_JSON)
            .await?;
        if r.status != 200 {
            return Err(Self::refuse(&r, "search"));
        }
        let v: Value = serde_json::from_slice(&r.body).map_err(|_| EngineError::External {
            provider: "opensubtitles".into(),
        })?;
        let mut out: Vec<Found> = v
            .get("data")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(parse_found).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| {
            b.hash_match
                .cmp(&a.hash_match)
                .then(b.downloads.cmp(&a.downloads))
        });
        out.truncate(MAX_RESULTS);
        Ok(out)
    }

    fn quota_text(&self) -> Option<String> {
        let s = self.st();
        let now = (self.now)();
        (s.blocked_until_ms > now).then(|| {
            let when = s
                .resets_in
                .as_deref()
                .map_or_else(String::new, |t| format!(" It renews in {t}."));
            format!("The OpenSubtitles download limit for today is used up.{when}")
        })
    }

    /// Downloads one subtitle as SRT.
    pub async fn download(&self, c: &Creds, file_id: u64) -> Result<Downloaded> {
        if let Some(t) = self.quota_text() {
            return Err(problem(t));
        }
        let mut token = self.token(c, false).await?;
        let url = self.url("/download", &[])?;
        let body = json!({"file_id": file_id, "sub_format": "srt"}).to_string();
        let mut renewed = false;
        let reply = loop {
            let tok = token.clone();
            let r = self
                .send(
                    || {
                        let req = self
                            .keyed(self.http.post(url.as_str()), c)
                            .header("Content-Type", "application/json")
                            .body(body.clone());
                        match &tok {
                            Some(t) => req.header("Authorization", format!("Bearer {t}")),
                            None => req,
                        }
                    },
                    MAX_JSON,
                )
                .await?;
            // An old token: log in once more and ask again.
            if r.status == 401 && token.is_some() && !renewed {
                renewed = true;
                token = self.token(c, true).await?;
                continue;
            }
            break r;
        };
        if reply.status == 406 {
            let msg = message_of(&reply.body);
            let resets = renewal_text(&msg);
            let secs = resets
                .as_deref()
                .and_then(renewal_secs)
                .unwrap_or(3600)
                .max(60);
            {
                let mut s = self.st();
                s.remaining = Some(0);
                s.resets_in.clone_from(&resets);
                s.blocked_until_ms = (self.now)() + i64::try_from(secs).unwrap_or(3600) * 1000;
            }
            return Err(problem(format!(
                "The OpenSubtitles download limit for today is used up.{}",
                resets.map_or_else(String::new, |t| format!(" It renews in {t}."))
            )));
        }
        if reply.status != 200 {
            return Err(Self::refuse(&reply, "download"));
        }
        let v: Value = serde_json::from_slice(&reply.body).map_err(|_| EngineError::External {
            provider: "opensubtitles".into(),
        })?;
        let remaining = v.get("remaining").and_then(Value::as_i64);
        let resets = v
            .get("reset_time")
            .and_then(Value::as_str)
            .map(clip)
            .filter(|t| !t.is_empty());
        {
            let mut s = self.st();
            s.remaining = remaining.or(s.remaining);
            s.resets_in.clone_from(&resets);
            if remaining == Some(0)
                && let Some(secs) = resets.as_deref().and_then(renewal_secs)
            {
                s.blocked_until_ms = (self.now)() + i64::try_from(secs).unwrap_or(3600) * 1000;
            }
        }
        let link = v
            .get("link")
            .and_then(Value::as_str)
            .ok_or_else(|| problem("OpenSubtitles did not return a download link"))?;
        let file_url = check_fetch_url(link)
            .map_err(|_| problem("OpenSubtitles returned a download link that is not usable"))?;
        let file = self
            .send(|| self.http.get(file_url.as_str()), MAX_FILE)
            .await?;
        if file.status != 200 {
            return Err(Self::refuse(&file, "download"));
        }
        if file.body.is_empty() || file.body.iter().take(512).any(|b| *b == 0) {
            return Err(problem(
                "OpenSubtitles returned a file that is not a subtitle",
            ));
        }
        Ok(Downloaded {
            bytes: file.body,
            remaining,
        })
    }
}

fn net_error(e: &reqwest::Error) -> EngineError {
    if e.is_timeout() {
        problem("OpenSubtitles did not answer in time")
    } else if e.is_connect() {
        problem("could not connect to OpenSubtitles")
    } else {
        problem("the connection to OpenSubtitles failed")
    }
}

fn parse_found(item: &Value) -> Option<Found> {
    let a = item.get("attributes")?;
    let file_id = a
        .get("files")?
        .as_array()?
        .first()?
        .get("file_id")?
        .as_u64()?;
    let language = lang::two_letter(a.get("language").and_then(Value::as_str)?)?;
    let text = |k: &str| {
        a.get(k)
            .and_then(Value::as_str)
            .map(clip)
            .filter(|s| !s.is_empty())
    };
    let flag = |k: &str| a.get(k).and_then(Value::as_bool).unwrap_or(false);
    let name = text("release")
        .or_else(|| {
            a.pointer("/files/0/file_name")
                .and_then(Value::as_str)
                .map(clip)
        })
        .unwrap_or_else(|| format!("subtitle {file_id}"));
    Some(Found {
        file_id,
        language,
        name,
        author: a
            .pointer("/uploader/name")
            .and_then(Value::as_str)
            .map(clip)
            .filter(|s| !s.is_empty()),
        comment: text("comments"),
        uploaded: text("upload_date"),
        rating: a.get("ratings").and_then(Value::as_f64),
        downloads: a.get("download_count").and_then(Value::as_u64).unwrap_or(0),
        hash_match: flag("moviehash_match"),
        ai_translated: flag("ai_translated"),
        machine_translated: flag("machine_translated"),
        forced: flag("foreign_parts_only"),
        hearing_impaired: flag("hearing_impaired"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_renewal_text_gives_seconds() {
        assert_eq!(
            renewal_secs("23 hours and 56 minutes"),
            Some(23 * 3600 + 56 * 60)
        );
        assert_eq!(renewal_secs("1 hour"), Some(3600));
        assert_eq!(renewal_secs("soon"), None);
        let m = "You have downloaded your allowed 20 subtitles for 24h.Your quota will be renewed in 23 hours and 56 minutes (2022-03-19 04:05:11 UTC)";
        assert_eq!(renewal_text(m).as_deref(), Some("23 hours and 56 minutes"));
    }

    #[test]
    fn ids_lose_their_prefix() {
        assert_eq!(digits("tt0133093").as_deref(), Some("133093"));
        assert_eq!(digits("603").as_deref(), Some("603"));
        assert_eq!(digits("tt"), None);
        assert_eq!(digits("abc"), None);
    }
}
