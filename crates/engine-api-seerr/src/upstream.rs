//! Proxy mode: an admin-configured Seerr next to the engine. Every signed-in player call is
//! forwarded to it as the user's own mapped Seerr account (`X-Api-Key` + `X-Api-User`), so the
//! player needs no second login. Only that one origin is ever contacted, redirects are not
//! followed, the key lives in a sensitive header value (never printed) and is never sent to the
//! player (SECURITY.md 2.7, 2.13b).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::requests::SeerrUserRepo;
use engine_domain::{EngineError, Id};
use engine_requests::net::{PinnedResolver, parse_base_url};
use futures_util::StreamExt;
use serde_json::{Value, json};

/// Largest request body sent on (the player sends small JSON) and largest answer passed back.
const MAX_UP: usize = 1024 * 1024;
const MAX_DOWN: usize = 16 * 1024 * 1024;
const PAGE: usize = 100;
const MAX_PAGES: usize = 100;
/// Where created accounts live; `.local` never routes, so no mail goes anywhere.
const EMAIL_DOMAIN: &str = "swiftly.local";

pub struct Upstream {
    /// `http://host:port[/prefix]` without a trailing slash.
    base: String,
    hash: String,
    key: HeaderValue,
    client: reqwest::Client,
    repo: Arc<dyn SeerrUserRepo>,
    /// One account creation at a time, so two first calls of a user make one Seerr user.
    create: tokio::sync::Mutex<()>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// What Seerr said about a title (rating, name), so a list of twenty costs twenty calls once.
    titles: std::sync::Mutex<std::collections::HashMap<(bool, i64), (i64, TitleInfo)>>,
}

/// How long a title's rating and name are remembered.
const TITLE_TTL_MS: i64 = 60 * 60 * 1000;
const TITLE_CACHE_MAX: usize = 4096;

/// The few facts about a title the engine itself needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleInfo {
    /// Age rating of the title: German first, then US; `None` when Seerr knows none.
    pub certification: Option<String>,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
}

/// The request as it came in.
pub struct Call {
    pub method: Method,
    pub path_and_query: String,
    pub headers: HeaderMap,
    pub body: Body,
}

impl Upstream {
    /// `url` is the admin's Seerr address (SSRF rules of the Arr fetches), `key` its API key.
    pub fn new(
        url: &str,
        key: &str,
        repo: Arc<dyn SeerrUserRepo>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<Self, String> {
        let base = parse_base_url(url)?;
        let base = base.as_str().trim_end_matches('/').to_owned();
        let mut key = HeaderValue::from_str(key.trim()).map_err(|_| "the API key is not valid")?;
        if key.is_empty() {
            return Err("the API key is empty".into());
        }
        key.set_sensitive(true);
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|e| e.without_url().to_string())?;
        let hash = blake3::hash(base.as_bytes()).to_hex()[..32].to_owned();
        Ok(Upstream {
            base,
            hash,
            key,
            client,
            repo,
            create: tokio::sync::Mutex::new(()),
            now,
            titles: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    pub fn server_hash(&self) -> &str {
        &self.hash
    }

    fn url(&self, path_and_query: &str) -> String {
        format!("{}/api/v1{}", self.base, path_and_query)
    }

    fn request(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        as_user: Option<i64>,
    ) -> reqwest::RequestBuilder {
        let mut b = self.client.request(method, self.url(path_and_query));
        if let Some(id) = as_user {
            b = b
                .header("x-api-key", self.key.clone())
                .header("x-api-user", id.to_string());
        }
        b
    }

    // ---- user mapping ----

    /// The Seerr account of this engine user; found or created the first time, then read from the
    /// mapping table.
    pub async fn seerr_user(&self, user: Id, name: &str, ids: &[Id]) -> Result<i64, UpstreamError> {
        let (repo, hash) = (Arc::clone(&self.repo), self.hash.clone());
        let known = blocking(move || repo.get(user, &hash)).await?;
        if let Some(id) = known {
            return Ok(id);
        }
        let _one = self.create.lock().await;
        // A concurrent first call may have finished while this one waited.
        let (repo, hash) = (Arc::clone(&self.repo), self.hash.clone());
        if let Some(id) = blocking(move || repo.get(user, &hash)).await? {
            return Ok(id);
        }
        let email = email_of(name, user);
        let id = match self.find(ids, &email).await? {
            Some(id) => id,
            None => match self.create_user(user, name, &email).await {
                Ok(id) => id,
                // Created by someone in the meantime: look again.
                Err(UpstreamError::Conflict) => {
                    self.find(ids, &email).await?.ok_or(UpstreamError::Bad)?
                }
                Err(e) => return Err(e),
            },
        };
        let (repo, hash, now) = (Arc::clone(&self.repo), self.hash.clone(), (self.now)());
        blocking(move || repo.set(user, &hash, id, now)).await?;
        Ok(id)
    }

    /// Forgets a mapping whose Seerr account is gone, so the next call makes a new one.
    pub async fn forget(&self, user: Id) {
        let (repo, hash) = (Arc::clone(&self.repo), self.hash.clone());
        let _ = blocking(move || repo.delete(user, &hash)).await;
    }

    /// `ids`: every id the user is known by (engine id plus old ids kept from an import); Seerr may hold
    /// any of them as `jellyfinUserId`.
    async fn find(&self, ids: &[Id], email: &str) -> Result<Option<i64>, UpstreamError> {
        let known: Vec<String> = ids.iter().map(Id::to_string).collect();
        let mut by_email = None;
        for page in 0..MAX_PAGES {
            let list = format!("/user?take={PAGE}&skip={}", page * PAGE);
            let (status, v) = self
                .json(reqwest::Method::GET, &list, Some(1), None)
                .await?;
            if !status.is_success() {
                return Err(UpstreamError::Bad);
            }
            let rows = v.get("results").and_then(Value::as_array);
            let rows = rows.map(Vec::as_slice).unwrap_or_default();
            for r in rows {
                let Some(id) = r.get("id").and_then(Value::as_i64) else {
                    continue;
                };
                let jid = r
                    .get("jellyfinUserId")
                    .and_then(Value::as_str)
                    .map(|s| s.replace('-', "").to_ascii_lowercase());
                if jid.as_deref().is_some_and(|j| known.iter().any(|k| k == j)) {
                    return Ok(Some(id));
                }
                let mail = r.get("email").and_then(Value::as_str).unwrap_or("");
                if mail.eq_ignore_ascii_case(email) {
                    by_email = Some(id);
                }
            }
            if rows.len() < PAGE {
                break;
            }
        }
        Ok(by_email)
    }

    /// When Seerr uses a media server (the engine itself), it imports the user by their media
    /// server id; otherwise a local user is created. Either way no `permissions` field is sent,
    /// so Seerr gives the new account its default permissions.
    async fn create_user(&self, user: Id, name: &str, email: &str) -> Result<i64, UpstreamError> {
        let import = json!({"jellyfinUserIds": [user.to_string()]});
        if let Ok((st, v)) = self
            .json(
                reqwest::Method::POST,
                "/user/import-from-jellyfin",
                Some(1),
                Some(import),
            )
            .await
            && st.is_success()
            && let Some(id) = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(|u| u.get("id"))
                .and_then(Value::as_i64)
                .filter(|n| *n > 0)
        {
            return Ok(id);
        }
        let body = json!({"email": email, "username": name.chars().take(64).collect::<String>()});
        let (status, v) = self
            .json(reqwest::Method::POST, "/user", Some(1), Some(body))
            .await?;
        if status == StatusCode::CONFLICT {
            return Err(UpstreamError::Conflict);
        }
        if !status.is_success() {
            return Err(UpstreamError::Bad);
        }
        v.get("id")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0)
            .ok_or(UpstreamError::Bad)
    }

    /// One small JSON call to Seerr as `as_user` (the admin id 1 for account lookups).
    async fn json(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        as_user: Option<i64>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), UpstreamError> {
        let mut b = self.request(method, path_and_query, as_user);
        if let Some(j) = body {
            b = b
                .header(header::CONTENT_TYPE, "application/json")
                .body(j.to_string());
        }
        let resp = b.send().await.map_err(down)?;
        let status = resp.status();
        if resp.content_length().is_some_and(|n| n > MAX_DOWN as u64) {
            return Err(UpstreamError::Bad);
        }
        let bytes = resp.bytes().await.map_err(down)?;
        if bytes.len() > MAX_DOWN {
            return Err(UpstreamError::Bad);
        }
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// `GET /auth/me` as the mapped user: the account the player shows. A vanished account
    /// (403/404) drops the mapping, so the next call creates it again.
    pub async fn me(&self, user: Id, name: &str, ids: &[Id]) -> Result<Value, UpstreamError> {
        for _ in 0..2 {
            let id = self.seerr_user(user, name, ids).await?;
            let (status, v) = self
                .json(reqwest::Method::GET, "/auth/me", Some(id), None)
                .await?;
            if status.is_success() && v.get("id").and_then(Value::as_i64) == Some(id) {
                return Ok(v);
            }
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND)
                || status.is_success()
            {
                self.forget(user).await;
            } else {
                break;
            }
        }
        Err(UpstreamError::Bad)
    }

    /// One small JSON call as a mapped user, for the engine's own rules (rating check, mapping).
    pub async fn call_json(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        as_user: i64,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), UpstreamError> {
        if !safe_path(path_and_query) {
            return Err(UpstreamError::Bad);
        }
        self.json(method, path_and_query, Some(as_user), body).await
    }

    /// Rating and name of a title, read from Seerr as `as_user` and remembered for an hour.
    pub async fn title_info(
        &self,
        movie: bool,
        id: i64,
        as_user: i64,
    ) -> Result<TitleInfo, UpstreamError> {
        let now = (self.now)();
        if let Ok(map) = self.titles.lock()
            && let Some((at, info)) = map.get(&(movie, id))
            && now - at < TITLE_TTL_MS
        {
            return Ok(info.clone());
        }
        let path = format!("/{}/{id}", if movie { "movie" } else { "tv" });
        let (status, v) = self
            .json(reqwest::Method::GET, &path, Some(as_user), None)
            .await?;
        if status == StatusCode::NOT_FOUND {
            return Err(UpstreamError::Missing);
        }
        if !status.is_success() {
            return Err(UpstreamError::Bad);
        }
        let info = title_info_of(&v, movie);
        if let Ok(mut map) = self.titles.lock() {
            if map.len() >= TITLE_CACHE_MAX {
                map.clear();
            }
            map.insert((movie, id), (now, info.clone()));
        }
        Ok(info)
    }

    // ---- forwarding ----

    /// Forwards one call. `as_user = None` sends no credentials (the public settings only).
    pub async fn forward(&self, call: Call, as_user: Option<i64>) -> Response {
        let Call {
            method,
            path_and_query,
            headers,
            body,
        } = call;
        let method = match method {
            Method::GET => reqwest::Method::GET,
            Method::POST => reqwest::Method::POST,
            Method::PUT => reqwest::Method::PUT,
            Method::DELETE => reqwest::Method::DELETE,
            _ => return fail(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed."),
        };
        let mut b = self.request(method.clone(), &path_and_query, as_user);
        for name in PASS_UP.iter() {
            if let Some(v) = headers.get(name) {
                b = b.header(name, v.clone());
            }
        }
        if method != reqwest::Method::GET {
            let mut total = 0usize;
            let stream = body.into_data_stream().map(move |chunk| match chunk {
                Ok(c) => {
                    total += c.len();
                    if total > MAX_UP {
                        Err(std::io::Error::other("request body too large"))
                    } else {
                        Ok(c)
                    }
                }
                Err(e) => Err(std::io::Error::other(e)),
            });
            b = b.body(reqwest::Body::wrap_stream(stream));
        }
        let resp = match b.send().await {
            Ok(r) => r,
            Err(e) => {
                let e = down(e);
                tracing::warn!(error = %e, "seerr upstream call failed");
                return e.into_response();
            }
        };
        let status = resp.status();
        if status.is_redirection() || resp.content_length().is_some_and(|n| n > MAX_DOWN as u64) {
            return UpstreamError::Bad.into_response();
        }
        let mut out = Response::builder().status(status);
        for name in PASS_DOWN.iter() {
            if let Some(v) = resp.headers().get(name) {
                out = out.header(name, v.clone());
            }
        }
        let mut total = 0usize;
        let stream = resp.bytes_stream().map(move |chunk| match chunk {
            Ok(c) => {
                total += c.len();
                if total > MAX_DOWN {
                    Err(std::io::Error::other("answer too large"))
                } else {
                    Ok(c)
                }
            }
            Err(e) => Err(std::io::Error::other(e.without_url().to_string())),
        });
        out.body(Body::from_stream(stream))
            .unwrap_or_else(|_| UpstreamError::Bad.into_response())
    }
}

/// Request headers handed on (everything else, cookies and credentials included, is dropped).
const PASS_UP: &[HeaderName] = &[
    header::ACCEPT,
    header::ACCEPT_LANGUAGE,
    header::CONTENT_TYPE,
];
/// Answer headers handed back (no `Set-Cookie`, no `Location`).
const PASS_DOWN: &[HeaderName] = &[
    header::CONTENT_TYPE,
    header::CONTENT_LANGUAGE,
    header::RETRY_AFTER,
];

#[derive(Debug)]
pub enum UpstreamError {
    /// Seerr does not answer.
    Down,
    /// Seerr answered something unusable.
    Bad,
    Conflict,
    /// Seerr has no such title.
    Missing,
    Engine(EngineError),
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpstreamError::Down => f.write_str("seerr does not answer"),
            UpstreamError::Bad => f.write_str("seerr answered something unusable"),
            UpstreamError::Conflict => f.write_str("seerr user exists"),
            UpstreamError::Missing => f.write_str("seerr has no such title"),
            UpstreamError::Engine(e) => write!(f, "{e}"),
        }
    }
}

impl From<EngineError> for UpstreamError {
    fn from(e: EngineError) -> Self {
        UpstreamError::Engine(e)
    }
}

/// A transport failure, without the address (it may carry the admin's URL).
fn down(e: reqwest::Error) -> UpstreamError {
    tracing::debug!(kind = %if e.is_timeout() { "timeout" } else if e.is_connect() { "connect" } else { "other" }, "seerr transport error");
    UpstreamError::Down
}

fn fail(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"status": status.as_u16(), "message": message})),
    )
        .into_response()
}

impl IntoResponse for UpstreamError {
    fn into_response(self) -> Response {
        match self {
            UpstreamError::Down => fail(
                StatusCode::BAD_GATEWAY,
                "The request service (Seerr) does not answer.",
            ),
            UpstreamError::Missing => fail(StatusCode::NOT_FOUND, "Not found."),
            UpstreamError::Engine(_) => {
                fail(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.")
            }
            UpstreamError::Bad | UpstreamError::Conflict => fail(
                StatusCode::BAD_GATEWAY,
                "The request service (Seerr) sent an answer that can not be used.",
            ),
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, UpstreamError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| UpstreamError::Engine(EngineError::Io("task failed".into())))?
        .map_err(UpstreamError::Engine)
}

pub use engine_requests::certification_of;

fn title_info_of(v: &Value, movie: bool) -> TitleInfo {
    let name = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default();
    let (title, date) = if movie {
        (name("title"), name("releaseDate"))
    } else {
        (name("name"), name("firstAirDate"))
    };
    TitleInfo {
        certification: certification_of(v, movie),
        title: title.to_owned(),
        year: date.get(..4).and_then(|y| y.parse().ok()),
        poster: v
            .get("posterPath")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

/// A stable, collision-free address for an engine user: a readable part of the name plus the
/// start of the user id, so two names that clean up the same still get different accounts.
fn email_of(name: &str, user: Id) -> String {
    let clean: String = name
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let id = user.to_string();
    format!("{clean}.{}@{EMAIL_DOMAIN}", &id[id.len() - 8..])
}

/// Paths that never reach Seerr: dot segments, backslashes, control characters, encoded slashes.
pub fn safe_path(path_and_query: &str) -> bool {
    let (path, _) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    if !path.starts_with('/') || path.bytes().any(|b| b < 0x21 || b == b'\\' || b == 0x7f) {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") || lower.contains("%00") {
        return false;
    }
    !lower
        .split('/')
        .any(|s| s == "." || s == ".." || s == "%2e" || s == "%2e%2e" || s == ".%2e" || s == "%2e.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(safe_path("/request?take=20&skip=0"));
        assert!(safe_path("/discover/movies/genre/28"));
        for bad in [
            "/a/../b",
            "/a/%2e%2e/b",
            "/a%2fb",
            "/a\\b",
            "/a b",
            "//x/..",
            "x",
        ] {
            assert!(!safe_path(bad), "{bad}");
        }
    }

    #[test]
    fn the_german_rating_wins_then_the_us_one() {
        let movie = json!({"releases": {"results": [
            {"iso_3166_1": "US", "release_dates": [{"certification": ""}, {"certification": "R"}]},
            {"iso_3166_1": "DE", "release_dates": [{"certification": "16"}]},
        ]}});
        assert_eq!(certification_of(&movie, true).as_deref(), Some("16"));
        let us_only = json!({"releases": {"results": [
            {"iso_3166_1": "DE", "release_dates": [{"certification": ""}]},
            {"iso_3166_1": "US", "release_dates": [{"certification": "R"}]},
        ]}});
        assert_eq!(certification_of(&us_only, true).as_deref(), Some("R"));
        let tv = json!({"contentRatings": {"results": [{"iso_3166_1": "US", "rating": "TV-MA"}]}});
        assert_eq!(certification_of(&tv, false).as_deref(), Some("TV-MA"));
        assert_eq!(certification_of(&json!({}), true), None);
        assert_eq!(certification_of(&tv, true), None);
    }

    #[test]
    fn emails_differ_for_names_that_clean_alike() {
        let a = Id::from_bytes([1; 16]);
        let b = Id::from_bytes([2; 16]);
        assert_ne!(email_of("a b", a), email_of("a-b", b));
        assert_eq!(email_of("Alice", a), email_of("Alice", a));
        assert!(email_of("Alice", a).ends_with("@swiftly.local"));
    }
}
