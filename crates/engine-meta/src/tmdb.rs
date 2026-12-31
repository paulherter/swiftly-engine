//! TMDB v3 client over `swiftly_net::HttpTransport`.
//!
//! Hosts are fixed (`api.themoviedb.org`, `image.tmdb.org`); every request is checked against that list
//! and must be https. Image paths from JSON are validated before they become a URL, so a foreign host
//! inside provider JSON is never fetched (SECURITY.md 2.7). The key is a `Secret`.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_domain::{CollectionRef, MetaPatch, PersonCredit, Provider, SeriesStatus};
use serde_json::Value;
use swiftly_net::redact::Secret;
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::date::{parse_date_ms, parse_year};

pub const API_HOST: &str = "api.themoviedb.org";
/// TVmaze: keyless, finds a show by its English or other alias, and names its TheTVDB and IMDb ids.
pub const TVMAZE_HOST: &str = "api.tvmaze.com";
pub const IMAGE_HOST: &str = "image.tmdb.org";
const APPEND: &str = "append_to_response";
const MAX_JSON: usize = 8 << 20;
const MAX_IMAGE: usize = 20 << 20;
const MAX_CAST: usize = 30;
/// So long after a plain call failed nobody asks TMDB for the parts of a title one by one; any
/// answer ends it.
const DOWN_FOR: Duration = Duration::from_secs(60);
/// Writers and producers of one title, each (a long series names dozens; Jellyfin keeps 15 of the crew).
const MAX_CREW: usize = 15;
/// Pictures come from a host of their own, so they go out this many times faster than questions.
const PICTURE_RATE: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TmdbError {
    #[error("not found")]
    NotFound,
    #[error("rate limited or overloaded")]
    RateLimited { retry_after: Option<Duration> },
    #[error("the key was refused")]
    BadKey,
    #[error("server error {0}")]
    Server(u16),
    #[error("network error")]
    Network,
    #[error("answer is not usable")]
    Parse,
    #[error("host not allowed")]
    HostNotAllowed,
}

impl TmdbError {
    /// Worth a retry later (backoff), as opposed to "no such thing".
    pub fn is_transient(&self) -> bool {
        !matches!(self, TmdbError::NotFound | TmdbError::Parse)
    }

    /// How long TMDB asked to be left alone.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            TmdbError::RateLimited { retry_after } => *retry_after,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Movie,
    Tv,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub id: i64,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub popularity: f64,
}

/// One picture TMDB offers (`kind`: `primary`, `backdrop` or `logo`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageHit {
    pub kind: &'static str,
    /// `/abc.jpg`, already checked by [`valid_image_path`].
    pub path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub language: Option<String>,
    pub rating: f64,
    pub votes: u32,
}

/// One answer, ready to apply.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Details {
    pub patch: MetaPatch,
    pub tmdb_id: Option<i64>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub logo: Option<String>,
    /// TMDB refused to say the age rating or the ids this time (not: there are none).
    pub unread: bool,
}

/// Spaces calls so that at most `per_second` go out per second.
pub struct Limiter {
    gap: Duration,
    next: Mutex<Instant>,
}

impl Limiter {
    pub fn new(per_second: u32) -> Self {
        Limiter {
            gap: Duration::from_secs(1) / per_second.max(1),
            next: Mutex::new(Instant::now()),
        }
    }
    pub async fn wait(&self) {
        let at = {
            let mut n = self.next.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let at = (*n).max(now);
            *n = at + self.gap;
            at
        };
        let d = at.saturating_duration_since(Instant::now());
        if !d.is_zero() {
            tokio::time::sleep(d).await;
        }
    }
}

/// One TVmaze episode: the title in the show's own language, the plot, the air date.
#[derive(Debug, Clone, PartialEq)]
pub struct TvmazeEpisode {
    pub title: String,
    pub overview: Option<String>,
}

/// A TVmaze answer: every name the show has there and the ids that lead to TMDB.
#[derive(Debug, Clone, PartialEq)]
pub struct TvmazeShow {
    pub names: Vec<String>,
    pub year: Option<i32>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
}

tokio::task_local! {
    /// The metadata language and country of the library the running call works for.
    static LIBRARY_LANG: (Option<String>, Option<String>);
}

/// Runs `f` with the language and country of a library: every TMDB call inside asks in that
/// language. `None` keeps the server's own.
pub async fn with_library_lang<F: std::future::Future>(
    language: Option<String>,
    country: Option<String>,
    f: F,
) -> F::Output {
    LIBRARY_LANG.scope((language, country), f).await
}

pub struct TmdbClient<T> {
    transport: T,
    key: Secret,
    language: String,
    country: String,
    limiter: Limiter,
    /// The queue of the pictures: a page full of posters never stands before a question.
    pictures: Limiter,
    /// English answers used when the localized text is empty, kept so one item costs one extra call.
    fallback: Mutex<std::collections::HashMap<String, Value>>,
    /// When a call without extras failed last, with no good answer since: it is TMDB, not one title.
    down: Mutex<Option<Instant>>,
}

impl<T> std::fmt::Debug for TmdbClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TmdbClient")
            .field("key", &self.key)
            .field("language", &self.language)
            .finish()
    }
}

/// A path like `/abc123.jpg`: one segment, safe characters, an image extension.
pub fn valid_image_path(p: &str) -> bool {
    let Some(rest) = p.strip_prefix('/') else {
        return false;
    };
    let Some((name, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && matches!(ext, "jpg" | "jpeg" | "png" | "webp")
}

/// `https://image.tmdb.org/t/p/<size><path>`; `None` for a path that is not a plain file name.
pub fn image_url(size: &str, path: &str) -> Option<Url> {
    if !valid_image_path(path) || !size.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Url::parse(&format!("https://{IMAGE_HOST}/t/p/{size}{path}")).ok()
}

fn host_allowed(u: &Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && matches!(u.host_str(), Some(API_HOST | IMAGE_HOST | TVMAZE_HOST))
}

/// A TMDB v4 "API Read Access Token" is a JWT; a v3 key is 32 hex characters.
pub fn is_v4_token(key: &str) -> bool {
    key.starts_with("eyJ") && key.split('.').count() == 3
}

impl<T: HttpTransport> TmdbClient<T> {
    pub fn new(transport: T, key: Secret, language: &str, country: &str) -> Self {
        Self::with_rate(transport, key, language, country, 25)
    }

    pub fn with_rate(
        transport: T,
        key: Secret,
        language: &str,
        country: &str,
        per_second: u32,
    ) -> Self {
        TmdbClient {
            transport,
            key,
            language: language.to_owned(),
            country: country.to_uppercase(),
            limiter: Limiter::new(per_second),
            pictures: Limiter::new(per_second.saturating_mul(PICTURE_RATE)),
            fallback: Mutex::new(std::collections::HashMap::new()),
            down: Mutex::new(None),
        }
    }

    /// A v4 read access token (a JWT) goes in the Authorization header (preferred, SEC-S7). A v3 key still works as a
    /// fallback in the query, with a warning at start-up. Neither is logged.
    fn bearer(&self) -> bool {
        is_v4_token(self.key.expose())
    }

    #[doc(hidden)]
    pub async fn get_for_test(&self, url: Url) -> Result<Vec<u8>, TmdbError> {
        self.get(url, MAX_JSON).await
    }

    async fn get(&self, url: Url, max: usize) -> Result<Vec<u8>, TmdbError> {
        self.get_checked(url, max, false).await
    }

    /// `image_only`: the answer must say it is a JPEG, PNG or WebP picture.
    async fn get_checked(
        &self,
        url: Url,
        max: usize,
        image_only: bool,
    ) -> Result<Vec<u8>, TmdbError> {
        if !host_allowed(&url) {
            return Err(TmdbError::HostNotAllowed);
        }
        if url.host_str() == Some(IMAGE_HOST) {
            self.pictures.wait().await;
        } else {
            self.limiter.wait().await;
        }
        let url_is_tmdb_api = url.host_str() == Some(API_HOST);
        let mut req = HttpRequest::new(Method::Get, url);
        // The key belongs to TMDB's API host only, never to the keyless TVmaze host.
        if self.bearer() && url_is_tmdb_api {
            req.set_header("Authorization", &format!("Bearer {}", self.key.expose()));
        }
        req.timeout = Some(Duration::from_secs(20));
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(|_| TmdbError::Network)?;
        // The transport follows redirects itself; the host that finally answered must be a provider
        // host too, or the answer is thrown away (SEC-31/32).
        if resp.url.as_ref().is_some_and(|u| !host_allowed(u)) {
            return Err(TmdbError::HostNotAllowed);
        }
        match resp.status {
            200..=299 => {}
            401 | 403 => return Err(TmdbError::BadKey),
            404 => return Err(TmdbError::NotFound),
            429 | 503 => {
                let retry_after = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .map(Duration::from_secs);
                return Err(TmdbError::RateLimited { retry_after });
            }
            s => return Err(TmdbError::Server(s)),
        }
        if resp.body.len() > max {
            return Err(TmdbError::Parse);
        }
        if image_only {
            let ct = resp.header("content-type").map(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
            });
            if !matches!(
                ct.as_deref(),
                Some("image/jpeg" | "image/png" | "image/webp")
            ) {
                return Err(TmdbError::Parse);
            }
        }
        Ok(resp.body)
    }

    pub(crate) async fn json(
        &self,
        path: &str,
        extra: &[(&str, &str)],
    ) -> Result<Value, TmdbError> {
        self.json_in(&self.lang(), path, extra).await
    }

    /// One TMDB GET as raw JSON for the Seerr-compatible routes. The caller has checked `path`.
    /// Several extras may come one by one, but they all come or the call fails.
    pub async fn raw_json(&self, path: &str, extra: &[(&str, &str)]) -> Result<Value, TmdbError> {
        let [(APPEND, parts)] = extra else {
            return self.json(path, extra).await;
        };
        if !parts.contains(',') {
            return self.json(path, extra).await;
        }
        let parts: Vec<&str> = parts.split(',').collect();
        let (v, missing) = self.with_parts(path, &parts, &[]).await?;
        if missing.is_empty() {
            Ok(v)
        } else {
            Err(TmdbError::Parse)
        }
    }

    /// Whether the configured language is not English, so an empty text may have an English one.
    pub(crate) fn wants_fallback(&self) -> bool {
        !self.lang().eq_ignore_ascii_case("en-US")
    }

    /// The same page in en-US, cached per path.
    async fn english(&self, path: &str) -> Option<Value> {
        if let Some(v) = self.fallback.lock().ok()?.get(path) {
            return Some(v.clone());
        }
        let v = self.json_in("en-US", path, &[]).await.ok()?;
        if let Ok(mut m) = self.fallback.lock() {
            if m.len() > 512 {
                m.clear();
            }
            m.insert(path.to_owned(), v.clone());
        }
        Some(v)
    }

    /// Fills an empty title, overview and tagline from the English page.
    async fn fill_english(&self, path: &str, tkey: &str, d: &mut Details) {
        if !self.wants_fallback() || (d.patch.overview.is_some() && d.patch.title.is_some()) {
            return;
        }
        if let Some(v) = self.english(path).await {
            if d.patch.title.is_none() {
                d.patch.title = text(&v[tkey]);
            }
            if d.patch.overview.is_none() {
                d.patch.overview = text(&v["overview"]);
            }
            if d.patch.tagline.is_none() {
                d.patch.tagline = text(&v["tagline"]);
            }
        }
    }

    async fn json_in(
        &self,
        language: &str,
        path: &str,
        extra: &[(&str, &str)],
    ) -> Result<Value, TmdbError> {
        let mut url =
            Url::parse(&format!("https://{API_HOST}/3/{path}")).map_err(|_| TmdbError::Parse)?;
        {
            let mut q = url.query_pairs_mut();
            // Fallback for existing installs: a v3 key still works (in the query, the only place TMDB
            // takes it), with a start-up warning to switch to the v4 token. No error or log line
            // carries the URL, so the key stays out of logs either way.
            if !self.bearer() {
                q.append_pair("api_key", self.key.expose());
            }
            q.append_pair("language", language);
            for (k, v) in extra {
                q.append_pair(k, v);
            }
        }
        let got = self.get(url, MAX_JSON).await;
        let plain = !extra.iter().any(|(k, _)| *k == APPEND);
        match &got {
            Ok(_) => self.set_down(None),
            Err(TmdbError::Server(500..) | TmdbError::Network) if plain => {
                self.set_down(Some(Instant::now()));
            }
            Err(_) => {}
        }
        let body = got?;
        serde_json::from_slice(&body).map_err(|e| {
            // Where the answer breaks, never what it says or where it was asked for.
            tracing::warn!(path, bytes = body.len(), error = %e, "TMDB sent no usable JSON");
            TmdbError::Parse
        })
    }

    fn set_down(&self, at: Option<Instant>) {
        *self.down.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }

    fn is_down(&self) -> bool {
        let at = *self.down.lock().unwrap_or_else(|e| e.into_inner());
        at.is_some_and(|t| t.elapsed() < DOWN_FOR)
    }

    /// One title with its `parts` (`append_to_response`), and the parts TMDB refused to hand out.
    /// For some titles it always answers the whole question with a server error, with "not found" or
    /// with something that is no JSON, and the same title asked for in another way well. Then the
    /// title is asked for alone and each part by itself: one extra call when that fails too, else
    /// one more per part. Every other error, and TMDB being down, stays the error it is.
    pub(crate) async fn with_parts<'p>(
        &self,
        path: &str,
        parts: &[&'p str],
        extra: &[(&str, &str)],
    ) -> Result<(Value, Vec<&'p str>), TmdbError> {
        let ask = |what: String| async move {
            let mut q = vec![(APPEND, what.as_str())];
            q.extend_from_slice(extra);
            self.json(path, &q).await
        };
        let down = self.is_down();
        let refused = match ask(parts.join(",")).await {
            Ok(v) => return Ok((v, Vec::new())),
            Err(e @ (TmdbError::NotFound | TmdbError::Parse)) => e,
            Err(e @ TmdbError::Server(500..)) if !down => e,
            Err(e) => return Err(e),
        };
        let mut v = self.json(path, &[]).await?;
        let title = match v.as_object_mut() {
            Some(title) if title.contains_key("id") => title,
            _ => return Err(refused),
        };
        let mut missing = Vec::new();
        for part in parts {
            match ask((*part).to_owned()).await {
                Ok(mut one) => {
                    for key in part.split(',') {
                        match one.get_mut(key).map(Value::take) {
                            Some(x) if !x.is_null() => {
                                title.insert(key.to_owned(), x);
                            }
                            _ => missing.push(key),
                        }
                    }
                }
                Err(TmdbError::Server(_) | TmdbError::NotFound | TmdbError::Parse) => {
                    missing.extend(part.split(','));
                }
                // Too many calls, a refused key, no network: half a title would look like a whole one.
                Err(e) => return Err(e),
            }
        }
        tracing::warn!(title = path, error = %refused, ?missing, "TMDB answers only in parts");
        Ok((v, missing))
    }

    pub async fn search(
        &self,
        kind: Kind,
        title: &str,
        year: Option<i32>,
    ) -> Result<Vec<SearchHit>, TmdbError> {
        self.search_in(&self.lang(), kind, title, year).await
    }

    /// The same search with another result language: TMDB names a show in that language, so a
    /// folder with the English title of a German show matches in `en-US`.
    pub(crate) async fn search_in(
        &self,
        language: &str,
        kind: Kind,
        title: &str,
        year: Option<i32>,
    ) -> Result<Vec<SearchHit>, TmdbError> {
        let (path, ykey, tkey, dkey) = match kind {
            Kind::Movie => ("search/movie", "year", "title", "release_date"),
            Kind::Tv => ("search/tv", "first_air_date_year", "name", "first_air_date"),
        };
        let y = year.map(|y| y.to_string());
        let mut extra = vec![("query", title), ("include_adult", "false")];
        if let Some(y) = &y {
            extra.push((ykey, y));
        }
        let v = self.json_in(language, path, &extra).await?;
        let otkey = if kind == Kind::Movie {
            "original_title"
        } else {
            "original_name"
        };
        Ok(v["results"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| {
                        Some(SearchHit {
                            id: r["id"].as_i64()?,
                            title: r[tkey].as_str()?.to_owned(),
                            original_title: r[otkey].as_str().map(str::to_owned),
                            year: r[dkey].as_str().and_then(parse_year),
                            popularity: r["popularity"].as_f64().unwrap_or(0.0),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Other titles TMDB knows for a movie or series (translations and aliases, any country).
    pub(crate) async fn alternative_titles(
        &self,
        kind: Kind,
        id: i64,
    ) -> Result<Vec<String>, TmdbError> {
        let (path, key) = match kind {
            Kind::Movie => (format!("movie/{id}/alternative_titles"), "titles"),
            Kind::Tv => (format!("tv/{id}/alternative_titles"), "results"),
        };
        let v = self.json(&path, &[]).await?;
        Ok(v[key]
            .as_array()
            .map(|a| a.iter().filter_map(|t| text(&t["title"])).collect())
            .unwrap_or_default())
    }

    /// The two-letter language of the library (`de` for `de-DE`).
    pub(crate) fn short_language(&self) -> String {
        self.lang().split('-').next().unwrap_or("en").to_owned()
    }

    /// The country of the server itself, as long as nobody chose one.
    pub fn country(&self) -> &str {
        &self.country
    }

    /// The language of this call: the library's when the call runs inside [`with_library_lang`],
    /// else the server's. A library country without a region in its language makes `de` + `AT`
    /// into `de-AT`.
    fn lang(&self) -> String {
        match LIBRARY_LANG.try_with(Clone::clone) {
            Ok((Some(l), c)) if !l.contains('-') => match c {
                Some(c) => format!("{l}-{c}"),
                None => l,
            },
            Ok((Some(l), _)) => l,
            _ => self.language.clone(),
        }
    }

    /// The country of this call (release certification): the library's or the server's.
    fn cty(&self) -> String {
        match LIBRARY_LANG.try_with(Clone::clone) {
            Ok((_, Some(c))) => c.to_uppercase(),
            _ => self.country.clone(),
        }
    }

    /// Which image languages TMDB should list: the library's, English and the ones without text.
    pub(crate) fn image_languages(&self) -> String {
        format!("{},en,null", self.short_language())
    }

    /// Poster, backdrop and logo chosen by our own rule (see [`best_image`]), not by TMDB's default.
    fn apply_image_order(&self, images: &Value, d: &mut Details) {
        let lang = self.short_language();
        let lang = lang.as_str();
        if let Some(p) = best_image(&images["posters"], lang, ImageKind::Poster) {
            d.poster = Some(p);
        }
        if let Some(b) = best_image(&images["backdrops"], lang, ImageKind::Backdrop) {
            d.backdrop = Some(b);
        }
        if let Some(l) = best_image(&images["logos"], lang, ImageKind::Logo) {
            d.logo = Some(l);
        }
    }

    async fn tvmaze_json(&self, path: &str, q: &[(&str, &str)]) -> Result<Value, TmdbError> {
        let mut url =
            Url::parse(&format!("https://{TVMAZE_HOST}/{path}")).map_err(|_| TmdbError::Parse)?;
        url.query_pairs_mut().extend_pairs(q);
        let body = self.get(url, MAX_JSON).await?;
        serde_json::from_slice(&body).map_err(|_| TmdbError::Parse)
    }

    /// Series TVmaze knows under this name, best first, with the aliases of the first few (the
    /// English name of a German show is an alias there, not on TMDB).
    pub(crate) async fn tvmaze_shows(&self, title: &str) -> Result<Vec<TvmazeShow>, TmdbError> {
        let v = self.tvmaze_json("search/shows", &[("q", title)]).await?;
        let mut out = Vec::new();
        for r in v.as_array().into_iter().flatten().take(3) {
            let s = &r["show"];
            let (Some(id), Some(name)) = (s["id"].as_i64(), text(&s["name"])) else {
                continue;
            };
            let mut names = vec![name];
            let akas = self.tvmaze_json(&format!("shows/{id}/akas"), &[]).await?;
            names.extend(
                akas.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| text(&a["name"])),
            );
            out.push(TvmazeShow {
                names,
                year: s["premiered"].as_str().and_then(parse_year),
                tvdb: s["externals"]["thetvdb"].as_i64(),
                imdb: text(&s["externals"]["imdb"]),
            });
        }
        Ok(out)
    }

    /// The TVmaze id of a series: by its TheTVDB or IMDb id when known, else by an exact name.
    pub async fn tvmaze_show_id(
        &self,
        tvdb: Option<i64>,
        imdb: Option<&str>,
        title: &str,
        year: Option<i32>,
    ) -> Result<Option<i64>, TmdbError> {
        let mut by_id: Vec<(&str, String)> = Vec::new();
        if let Some(t) = tvdb {
            by_id.push(("thetvdb", t.to_string()));
        }
        if let Some(i) = imdb {
            by_id.push(("imdb", i.to_owned()));
        }
        for (k, v) in by_id {
            if let Some(id) = self.tvmaze_lookup(k, &v).await? {
                return Ok(Some(id));
            }
        }
        let v = self.tvmaze_json("search/shows", &[("q", title)]).await?;
        for r in v.as_array().into_iter().flatten().take(3) {
            let s = &r["show"];
            let (Some(id), Some(name)) = (s["id"].as_i64(), text(&s["name"])) else {
                continue;
            };
            let y = s["premiered"].as_str().and_then(parse_year);
            let year_ok = match (year, y) {
                (Some(a), Some(b)) => (a - b).abs() <= 1,
                _ => true,
            };
            if year_ok && crate::matcher::same_title(&name, title) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// `lookup/shows?<key>=<value>`: TVmaze answers with a redirect to `/shows/<id>` (or the show
    /// itself); the redirect is read here, not followed, so the host list stays the only gate.
    async fn tvmaze_lookup(&self, key: &str, value: &str) -> Result<Option<i64>, TmdbError> {
        let mut url = Url::parse(&format!("https://{TVMAZE_HOST}/lookup/shows"))
            .map_err(|_| TmdbError::Parse)?;
        url.query_pairs_mut().append_pair(key, value);
        self.limiter.wait().await;
        let mut req = HttpRequest::new(Method::Get, url);
        req.timeout = Some(Duration::from_secs(20));
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(|_| TmdbError::Network)?;
        match resp.status {
            200..=299 => Ok(serde_json::from_slice::<Value>(&resp.body)
                .ok()
                .and_then(|v| v["id"].as_i64())),
            301 | 302 | 303 | 307 | 308 => Ok(resp
                .header("location")
                .and_then(|l| l.rsplit_once("/shows/"))
                .and_then(|(_, id)| id.split(['?', '/']).next()?.parse().ok())),
            404 => Ok(None),
            s => Err(TmdbError::Server(s)),
        }
    }

    /// An episode's own title (and plot) on TVmaze: by season and number, else by air date
    /// (`YYYY-MM-DD`). TVmaze names a German show's episodes in German without any key.
    pub async fn tvmaze_episode(
        &self,
        show: i64,
        season: u32,
        number: u32,
        air_date: Option<&str>,
    ) -> Result<Option<TvmazeEpisode>, TmdbError> {
        let (s, n) = (season.to_string(), number.to_string());
        let mut found = match self
            .tvmaze_json(
                &format!("shows/{show}/episodebynumber"),
                &[("season", &s), ("number", &n)],
            )
            .await
        {
            Ok(v) => Some(v),
            Err(TmdbError::NotFound) => None,
            Err(e) => return Err(e),
        };
        if found.is_none()
            && let Some(d) = air_date
        {
            match self
                .tvmaze_json(&format!("shows/{show}/episodesbydate"), &[("date", d)])
                .await
            {
                // one episode that day: a date is only trusted when it is unambiguous
                Ok(v) if v.as_array().is_some_and(|a| a.len() == 1) => found = Some(v[0].clone()),
                Ok(_) | Err(TmdbError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(found.and_then(|v| {
            let title = text(&v["name"]).filter(|t| !is_placeholder_title(t, number))?;
            Some(TvmazeEpisode {
                title,
                overview: v["summary"]
                    .as_str()
                    .map(strip_tags)
                    .filter(|t| !t.is_empty()),
            })
        }))
    }

    /// A TheTVDB series id to a TMDB series id.
    pub async fn find_tvdb(&self, tvdb: i64) -> Result<Option<i64>, TmdbError> {
        let v = self
            .json(&format!("find/{tvdb}"), &[("external_source", "tvdb_id")])
            .await?;
        Ok(v["tv_results"][0]["id"].as_i64())
    }

    /// An IMDb id to a TMDB movie or series.
    pub async fn find_imdb(&self, imdb: &str) -> Result<Option<(Kind, i64)>, TmdbError> {
        let v = self
            .json(&format!("find/{imdb}"), &[("external_source", "imdb_id")])
            .await?;
        if let Some(id) = v["movie_results"][0]["id"].as_i64() {
            return Ok(Some((Kind::Movie, id)));
        }
        Ok(v["tv_results"][0]["id"].as_i64().map(|id| (Kind::Tv, id)))
    }

    pub async fn details(&self, kind: Kind, id: i64) -> Result<Details, TmdbError> {
        let (path, rating) = match kind {
            Kind::Movie => (format!("movie/{id}"), "release_dates"),
            Kind::Tv => (format!("tv/{id}"), "content_ratings"),
        };
        let (v, missing) = self
            .with_parts(
                &path,
                &["credits", "images,videos", "external_ids", rating],
                &[
                    ("include_image_language", &self.image_languages()),
                    ("include_video_language", &self.image_languages()),
                ],
            )
            .await?;
        let mut d = parse_details(kind, &v, &self.cty());
        d.unread = missing.iter().any(|m| [rating, "external_ids"].contains(m));
        d.patch.trailers = crate::trailers::pick(&v["videos"], &self.short_language());
        self.apply_image_order(&v["images"], &mut d);
        let (tkey, short) = match kind {
            Kind::Movie => ("title", format!("movie/{id}")),
            Kind::Tv => ("name", format!("tv/{id}")),
        };
        self.fill_english(&short, tkey, &mut d).await;
        Ok(d)
    }

    pub async fn season(&self, tv_id: i64, season: u32) -> Result<Details, TmdbError> {
        let v = self
            .json(
                &format!("tv/{tv_id}/season/{season}"),
                &[
                    ("append_to_response", "images,credits"),
                    ("include_image_language", &self.image_languages()),
                ],
            )
            .await?;
        let mut d = Details::default();
        d.patch.title = text(&v["name"]);
        d.patch.overview = text(&v["overview"]);
        d.patch.premiere_at = v["air_date"].as_str().and_then(parse_date_ms);
        d.patch.year = v["air_date"].as_str().and_then(parse_year);
        d.patch.people = people_of(&v["credits"]);
        d.poster = image_path(&v["poster_path"]);
        d.tmdb_id = v["id"].as_i64();
        self.apply_image_order(&v["images"], &mut d);
        self.fill_english(&format!("tv/{tv_id}/season/{season}"), "name", &mut d)
            .await;
        Ok(d)
    }

    pub async fn episode(
        &self,
        tv_id: i64,
        season: u32,
        episode: u32,
    ) -> Result<Details, TmdbError> {
        let v = self
            .json(
                &format!("tv/{tv_id}/season/{season}/episode/{episode}"),
                &[
                    ("append_to_response", "images,credits"),
                    ("include_image_language", &self.image_languages()),
                ],
            )
            .await?;
        let mut d = Details::default();
        // "Folge 3" is what TMDB shows for an episode nobody has titled in this language.
        d.patch.title = text(&v["name"]).filter(|t| !is_placeholder_title(t, episode));
        d.patch.overview = text(&v["overview"]);
        d.patch.premiere_at = v["air_date"].as_str().and_then(parse_date_ms);
        d.patch.year = v["air_date"].as_str().and_then(parse_year);
        d.patch.runtime_ms = v["runtime"].as_i64().filter(|m| *m > 0).map(|m| m * 60_000);
        d.patch.community_rating = rating(&v);
        d.patch.people = people_of(&v["credits"]);
        d.backdrop = image_path(&v["still_path"]); // the episode still is its landscape image
        d.tmdb_id = v["id"].as_i64();
        if let Some(still) = best_image(
            &v["images"]["stills"],
            &self.short_language(),
            ImageKind::Still,
        ) {
            d.backdrop = Some(still);
        }
        self.fill_english(
            &format!("tv/{tv_id}/season/{season}/episode/{episode}"),
            "name",
            &mut d,
        )
        .await;
        // The English page may only say "Episode 3" either.
        d.patch.title = d
            .patch
            .title
            .take()
            .filter(|t| !is_placeholder_title(t, episode));
        Ok(d)
    }

    /// Absolute episode numbers of a series: TMDB's type 2 episode group when it has one, else the
    /// seasons' episode counts in order. Only a transient error (network, rate limit, key) fails.
    pub async fn absolute_map(
        &self,
        tv_id: i64,
    ) -> Result<crate::absolute::AbsoluteMap, TmdbError> {
        use crate::absolute::{AbsoluteMap, pick_absolute_group};
        match self.json(&format!("tv/{tv_id}/episode_groups"), &[]).await {
            Ok(list) => {
                if let Some(gid) = pick_absolute_group(&list) {
                    match self.json(&format!("tv/episode_group/{gid}"), &[]).await {
                        Ok(g) => {
                            if let Some(m) = AbsoluteMap::from_group(&g) {
                                return Ok(m);
                            }
                        }
                        Err(TmdbError::NotFound | TmdbError::Parse) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            Err(TmdbError::NotFound | TmdbError::Parse) => {}
            Err(e) => return Err(e),
        }
        let v = self.json(&format!("tv/{tv_id}"), &[]).await?;
        AbsoluteMap::from_tv_details(&v).ok_or(TmdbError::NotFound)
    }

    /// Every picture TMDB has for a title: posters, backdrops and logos with size, language and
    /// votes. Best first within each kind (the pick rule of [`best_image`]); at most 40 per kind.
    pub async fn images(&self, kind: Kind, id: i64) -> Result<Vec<ImageHit>, TmdbError> {
        let path = match kind {
            Kind::Movie => format!("movie/{id}/images"),
            Kind::Tv => format!("tv/{id}/images"),
        };
        let v = self
            .json(
                &path,
                &[("include_image_language", &self.image_languages())],
            )
            .await?;
        let wanted = self.short_language().to_owned();
        let mut out = Vec::new();
        for (key, ik, tag) in [
            ("posters", ImageKind::Poster, "primary"),
            ("backdrops", ImageKind::Backdrop, "backdrop"),
            ("logos", ImageKind::Logo, "logo"),
        ] {
            let mut list: Vec<ImageHit> = v[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    let p = e["file_path"].as_str().filter(|p| valid_image_path(p))?;
                    Some(ImageHit {
                        kind: tag,
                        path: p.to_owned(),
                        width: e["width"].as_u64().and_then(|w| u32::try_from(w).ok()),
                        height: e["height"].as_u64().and_then(|w| u32::try_from(w).ok()),
                        language: text(&e["iso_639_1"]),
                        rating: e["vote_average"].as_f64().unwrap_or(0.0),
                        votes: e["vote_count"]
                            .as_u64()
                            .and_then(|w| u32::try_from(w).ok())
                            .unwrap_or(0),
                    })
                })
                .collect();
            list.sort_by(|a, b| {
                let ra = image_language_rank(ik, a.language.as_deref(), &wanted);
                let rb = image_language_rank(ik, b.language.as_deref(), &wanted);
                rb.cmp(&ra)
                    .then(b.rating.total_cmp(&a.rating))
                    .then(b.votes.cmp(&a.votes))
            });
            list.truncate(40);
            out.extend(list);
        }
        Ok(out)
    }

    /// Downloads one image from the fixed image host. The path must pass [`valid_image_path`].
    pub async fn download_image(&self, size: &str, path: &str) -> Result<Vec<u8>, TmdbError> {
        let url = image_url(size, path).ok_or(TmdbError::HostNotAllowed)?;
        self.get_checked(url, MAX_IMAGE, true).await
    }
}

/// TVmaze summaries are small HTML (`<p>..</p>`): text only, entities of the common kind decoded.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `Folge 3`, `Episode 3`, `Épisode 3`: one word and the episode's own number.
pub(crate) fn is_placeholder_title(title: &str, number: u32) -> bool {
    let t = title.trim();
    // `TBA`, `TBD`, `To be announced`: no number, still no title.
    if swiftly_naming::is_generic_episode_title(t) && !t.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let Some((word, n)) = t.rsplit_once(char::is_whitespace) else {
        return false;
    };
    let word = word.trim().trim_end_matches(['.', ':']);
    n.trim().parse::<u32>() == Ok(number)
        && !word.is_empty()
        && word.chars().count() <= 14
        && word.chars().all(char::is_alphabetic)
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn image_path(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|p| valid_image_path(p))
        .map(str::to_owned)
}

fn rating(v: &Value) -> Option<f64> {
    let r = v["vote_average"].as_f64()?;
    (r > 0.0 && v["vote_count"].as_i64().unwrap_or(0) > 0).then_some((r * 10.0).round() / 10.0)
}

fn names(v: &Value) -> Option<Vec<String>> {
    let a = v.as_array()?;
    let out: Vec<String> = a.iter().filter_map(|x| text(&x["name"])).collect();
    (!out.is_empty()).then_some(out)
}

/// What an image is for; the pick rule differs by kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Poster,
    Backdrop,
    Logo,
    Still,
}

impl ImageKind {
    /// Backdrops and stills sit behind the UI: text-free art comes first.
    fn text_free_first(self) -> bool {
        matches!(self, ImageKind::Backdrop | ImageKind::Still)
    }

    /// Below this height (pixels) an image counts as too small; 0 = no limit.
    fn min_height(self) -> u64 {
        match self {
            ImageKind::Poster => 1000,
            ImageKind::Backdrop | ImageKind::Still => 720,
            ImageKind::Logo => 0,
        }
    }
}

/// Rank of an image's language for one kind (higher wins). Posters and logos: the library language,
/// English, no language, the rest. Backdrops and stills: no language, the library language, English,
/// the rest.
pub fn image_language_rank(kind: ImageKind, image_lang: Option<&str>, wanted: &str) -> u8 {
    let lang = image_lang.map(str::trim).filter(|l| !l.is_empty());
    let (is_wanted, is_en) = lang.map_or((false, false), |l| {
        (l.eq_ignore_ascii_case(wanted), l.eq_ignore_ascii_case("en"))
    });
    let tf = kind.text_free_first();
    if is_wanted {
        if tf { 2 } else { 3 }
    } else if lang.is_none() {
        if tf { 3 } else { 1 }
    } else if is_en {
        if tf { 1 } else { 2 }
    } else {
        0
    }
}

/// The best entry of a TMDB image list (`posters`, `backdrops`, `logos`, `stills`). Language rank
/// first (see [`image_language_rank`]), then vote average, vote count and pixel area; the first one
/// in TMDB's order wins a tie. An image below the kind's minimum height loses to any image of the
/// same or the next-lower language rank that is big enough, so tiny uploads never win.
pub fn best_image(list: &Value, wanted: &str, kind: ImageKind) -> Option<String> {
    type Score = (u8, f64, i64, u64);
    struct Cand {
        score: Score,
        big: bool,
        path: String,
    }
    fn better(a: &Score, b: &Score) -> bool {
        a.partial_cmp(b) == Some(std::cmp::Ordering::Greater)
    }
    let mut cands: Vec<Cand> = Vec::new();
    for i in list.as_array()? {
        let Some(path) = image_path(&i["file_path"]) else {
            continue;
        };
        let w = i["width"].as_u64().unwrap_or(0);
        let h = i["height"].as_u64().unwrap_or(0);
        cands.push(Cand {
            score: (
                image_language_rank(kind, i["iso_639_1"].as_str(), wanted),
                i["vote_average"].as_f64().unwrap_or(0.0),
                i["vote_count"].as_i64().unwrap_or(0),
                w * h,
            ),
            // No size in the answer: do not punish it.
            big: h == 0 || h >= kind.min_height(),
            path,
        });
    }
    let pick = |pool: &[&Cand]| -> Option<String> {
        let mut best: Option<&Cand> = None;
        for c in pool {
            if best.is_none_or(|b| better(&c.score, &b.score)) {
                best = Some(c);
            }
        }
        best.map(|c| c.path.clone())
    };
    let all: Vec<&Cand> = cands.iter().collect();
    let top = all.iter().copied().fold(None::<&Cand>, |b, c| match b {
        Some(b) if !better(&c.score, &b.score) => Some(b),
        _ => Some(c),
    })?;
    if top.big {
        return Some(top.path.clone());
    }
    let floor = top.score.0.saturating_sub(1);
    let big: Vec<&Cand> = all
        .iter()
        .copied()
        .filter(|c| c.big && c.score.0 >= floor)
        .collect();
    pick(&big).or_else(|| Some(top.path.clone()))
}

/// Pure parsing of a movie or series answer. A field that is missing or odd is left out, never an error.
pub fn parse_details(kind: Kind, v: &Value, country: &str) -> Details {
    let (tkey, otkey, dkey) = match kind {
        Kind::Movie => ("title", "original_title", "release_date"),
        Kind::Tv => ("name", "original_name", "first_air_date"),
    };
    let mut p = MetaPatch {
        title: text(&v[tkey]),
        original_title: text(&v[otkey]),
        overview: text(&v["overview"]),
        tagline: text(&v["tagline"]),
        year: v[dkey].as_str().and_then(parse_year),
        premiere_at: v[dkey].as_str().and_then(parse_date_ms),
        community_rating: rating(v),
        genres: names(&v["genres"]),
        // The studio of a series is its network, as in Jellyfin.
        studios: match kind {
            Kind::Tv => names(&v["networks"]).or_else(|| names(&v["production_companies"])),
            Kind::Movie => names(&v["production_companies"]),
        },
        ..MetaPatch::default()
    };
    p.runtime_ms = match kind {
        Kind::Movie => v["runtime"].as_i64(),
        Kind::Tv => v["episode_run_time"][0].as_i64(),
    }
    .filter(|m| *m > 0)
    .map(|m| m * 60_000);
    // Age rating of the library's country, else US.
    let rated = match kind {
        Kind::Movie => ["release_dates", "results"]
            .iter()
            .fold(v, |a, k| &a[*k])
            .as_array()
            .map(|a| {
                rating_for(a, country, |r| {
                    r["release_dates"]
                        .as_array()
                        .and_then(|d| d.iter().find_map(|x| text(&x["certification"])))
                })
            }),
        Kind::Tv => v["content_ratings"]["results"]
            .as_array()
            .map(|a| rating_for(a, country, |r| text(&r["rating"]))),
    };
    p.official_rating = rated.flatten();
    if kind == Kind::Tv {
        p.series_status = v["status"].as_str().and_then(SeriesStatus::parse);
    }
    p.people = people_of(&v["credits"]);
    let mut tmdb_id = v["id"].as_i64();
    if let Some(id) = tmdb_id {
        p.provider_ids.push((Provider::Tmdb, id.to_string()));
    } else {
        tmdb_id = None;
    }
    if let Some(i) = text(&v["external_ids"]["imdb_id"]).or_else(|| text(&v["imdb_id"])) {
        p.provider_ids.push((Provider::Imdb, i));
    }
    if let Some(t) = v["external_ids"]["tvdb_id"].as_i64() {
        p.provider_ids.push((Provider::Tvdb, t.to_string()));
    }
    if let (Some(id), Some(name)) = (
        v["belongs_to_collection"]["id"].as_i64(),
        text(&v["belongs_to_collection"]["name"]),
    ) {
        p.collection = Some(CollectionRef {
            tmdb_id: id.to_string(),
            name,
        });
    }
    let logo = v["images"]["logos"]
        .as_array()
        .and_then(|a| a.iter().find_map(|l| image_path(&l["file_path"])));
    Details {
        patch: p,
        tmdb_id,
        poster: image_path(&v["poster_path"]),
        backdrop: image_path(&v["backdrop_path"]),
        logo,
        unread: false,
    }
}

/// What a crew entry is here, as Jellyfin sorts them: the director, everybody of the writing
/// department and every kind of producer. The rest of the crew is left out.
fn crew_kind(c: &Value) -> Option<&'static str> {
    let job = c["job"].as_str()?;
    let department = |d: &str| {
        c["department"]
            .as_str()
            .is_some_and(|x| x.eq_ignore_ascii_case(d))
    };
    match job {
        "Director" => Some("director"),
        "Writer" | "Screenplay" => Some("writer"),
        "Producer" => Some("producer"),
        _ if department("writing") => Some("writer"),
        _ if department("production") && job.to_ascii_lowercase().contains("producer") => {
            Some("producer")
        }
        _ => None,
    }
}

/// Directors and writers, then the cast, then the guests of an episode (`guest_stars`), then the
/// producers. Nobody is named twice for the same thing.
pub(crate) fn people_of(credits: &Value) -> Option<Vec<PersonCredit>> {
    fn push(to: &mut Vec<PersonCredit>, c: &Value, kind: &str, role: Option<String>) {
        let Some(name) = text(&c["name"]) else {
            return;
        };
        let tmdb_id = c["id"].as_i64();
        let same = |p: &PersonCredit| {
            p.kind == kind && p.tmdb_id == tmdb_id && (tmdb_id.is_some() || p.name == name)
        };
        if !to.iter().any(same) {
            to.push(PersonCredit {
                name,
                kind: kind.into(),
                role,
                tmdb_id,
                profile: image_path(&c["profile_path"]),
            });
        }
    }
    let (mut people, mut producers) = (Vec::new(), Vec::new());
    for c in credits["crew"].as_array().into_iter().flatten() {
        let Some(kind) = crew_kind(c) else { continue };
        // The plain jobs say no more than the kind does.
        let role =
            text(&c["job"]).filter(|j| !matches!(j.as_str(), "Director" | "Writer" | "Screenplay"));
        let of_kind = |l: &[PersonCredit]| l.iter().filter(|p| p.kind == kind).count();
        match kind {
            "producer" if producers.len() < MAX_CREW => push(&mut producers, c, kind, role),
            "writer" if of_kind(&people) < MAX_CREW => push(&mut people, c, kind, role),
            "director" => push(&mut people, c, kind, role),
            _ => {}
        }
    }
    for (list, kind) in [("cast", "actor"), ("guest_stars", "guest")] {
        for c in credits[list]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_CAST)
        {
            push(&mut people, c, kind, text(&c["character"]));
        }
    }
    people.append(&mut producers);
    (!people.is_empty()).then_some(people)
}

fn rating_for(
    results: &[Value],
    country: &str,
    get: impl Fn(&Value) -> Option<String>,
) -> Option<String> {
    let by = |c: &str| {
        results
            .iter()
            .find(|r| r["iso_3166_1"].as_str() == Some(c))
            .and_then(&get)
    };
    by(country).or_else(|| by("US"))
}
