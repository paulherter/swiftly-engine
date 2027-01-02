//! One guarded GET channel to the admin-entered server. Same rules as the Arr and Seerr fetches:
//! http/https only, no user info in the address, link-local/metadata addresses refused (also when a
//! name resolves to one: the connection is pinned), redirects are never followed, answers are capped.
//! The token travels in a sensitive header and nowhere else: not in the URL, not in an error.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use engine_domain::{EngineError, Result};
use engine_requests::net::{PinnedResolver, parse_base_url};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use swiftly_net::Url;
use tokio::sync::Semaphore;

use super::Flavor;
use super::ahead::Ahead;
use crate::progress::Progress;

/// Somebody waits in front of the sign-in.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(8);
/// The answer to a sign-in.
const MAX_SIGN_IN: usize = 1024 * 1024;
/// Largest single answer (a page of 500 items with paths is far below this).
const MAX_BODY: usize = 32 * 1024 * 1024;

/// A page of a very large library can take an old server more than a minute.
const ANSWER_WITHIN: Duration = Duration::from_secs(180);
/// The smallest page a list is asked in, after answers that were too slow or too large.
const SMALLEST: usize = 20;
/// How often in a row the same page is asked again.
const AGAIN: u32 = 3;
/// Requests at one time, until the server shows that this is too much for it.
pub const SIDE_BY_SIDE: usize = 4;
/// An answer that takes longer means the server has enough to do with one request at a time.
const SLOW: Duration = Duration::from_secs(45);
/// A first page that came within this time may be followed by larger ones.
const QUICK: Duration = Duration::from_secs(5);
/// The longest wait a server can ask for with `Retry-After`.
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// No list is longer than this.
const MOST_ROWS: usize = 5_000_000;

/// Why one answer did not come. A list asks again with a smaller page when that can help.
struct Miss {
    why: EngineError,
    again: bool,
    /// No other request ran meanwhile, so it was not the number of them.
    alone: bool,
    /// How long the server wants to be left alone.
    wait: Duration,
}

impl Miss {
    fn new(why: EngineError, again: bool) -> Miss {
        Miss {
            why,
            again,
            alone: true,
            wait: Duration::ZERO,
        }
    }
}

impl From<EngineError> for Miss {
    fn from(why: EngineError) -> Miss {
        Miss::new(why, false)
    }
}

/// The text for a broken connection; never with the address.
fn broke(e: reqwest::Error) -> Miss {
    let (slow, closed) = (e.is_timeout(), e.is_connect());
    let e = e.without_url();
    Miss::new(
        err(if closed {
            format!("the server can not be reached: {e}")
        } else if slow {
            "the server took too long to answer".to_owned()
        } else {
            format!("the connection to the server broke off: {e}")
        }),
        !closed,
    )
}

pub fn err(msg: impl Into<String>) -> EngineError {
    EngineError::invalid("import_source", msg)
}

pub struct Api {
    client: reqwest::Client,
    base: Url,
    flavor: Flavor,
    short: AtomicU32,
    turns: Semaphore,
    /// How many turns there are; one is left after the server had trouble.
    width: AtomicUsize,
    trouble: AtomicBool,
    pub progress: Progress,
}

/// One list to read: where it is and what is asked for.
pub type List = (String, Vec<(&'static str, String)>);

/// A page of a list and what it was asked with.
struct Page {
    start: usize,
    limit: usize,
    took: Duration,
    answer: std::result::Result<Value, Miss>,
}

impl Api {
    /// `token` may be empty for the public probe.
    pub fn new(base: &str, token: &str, flavor: Flavor, progress: Progress) -> Result<Api> {
        let base = parse_base_url(base).map_err(|e| err(format!("server address: {e}")))?;
        let mut headers = HeaderMap::new();
        headers.insert("accept", HeaderValue::from_static("application/json"));
        if !token.is_empty() {
            let token = token.trim();
            let secret = |v: &str| -> Result<HeaderValue> {
                let mut v = HeaderValue::from_str(v)
                    .ok()
                    .filter(|_| !token.contains('"'))
                    .ok_or_else(|| err("the token has characters that are not allowed"))?;
                v.set_sensitive(true);
                Ok(v)
            };
            headers.insert("x-emby-token", secret(token)?);
            // Jellyfin 12 refuses the short header unless its old sign-in is switched on again.
            if flavor == Flavor::Jellyfin {
                let full = format!("MediaBrowser Token=\"{token}\"");
                headers.insert("authorization", secret(&full)?);
            }
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(5))
            .timeout(ANSWER_WITHIN)
            .build()
            .map_err(|e| err(format!("cannot start the connection: {}", e.without_url())))?;
        Ok(Api {
            client,
            base,
            flavor,
            short: AtomicU32::new(0),
            turns: Semaphore::new(SIDE_BY_SIDE),
            width: AtomicUsize::new(SIDE_BY_SIDE),
            trouble: AtomicBool::new(false),
            progress,
        })
    }

    /// The address everything is asked of.
    pub fn server(&self) -> &str {
        self.base.as_str()
    }

    /// The address of a user's picture on this server (fetched later through the avatar guard).
    pub fn user_image_url(&self, user: &str) -> String {
        self.url(&format!("Users/{user}/Images/Primary"), &[])
            .map(|u| u.to_string())
            .unwrap_or_default()
    }

    fn url(&self, path: &str, query: &[(&str, String)]) -> Result<Url> {
        let mut u = self.base.clone();
        {
            let mut seg = u
                .path_segments_mut()
                .map_err(|()| err("server address: not a web address"))?;
            seg.pop_if_empty();
            for p in path.split('/').filter(|p| !p.is_empty()) {
                seg.push(p);
            }
        }
        if !query.is_empty() {
            let mut q = u.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
        }
        Ok(u)
    }

    /// Signs in with a name and a password and out again. The id of the account, or `None` when the server says no.
    pub async fn who(&self, name: &str, password: &str) -> Result<Option<String>> {
        let broke =
            |e: reqwest::Error| err(format!("the server does not answer: {}", e.without_url()));
        let me = format!(
            "MediaBrowser Client=\"Swiftly Engine\", Device=\"Swiftly Engine\", DeviceId=\"{}\", Version=\"1\"",
            engine_domain::model::ASKS_OLD_SERVER
        );
        let secret = |v: String| {
            let mut v = HeaderValue::from_str(&v).map_err(|_| err("the answer is not readable"))?;
            v.set_sensitive(true);
            Ok::<_, EngineError>(v)
        };
        let body = serde_json::json!({ "Username": name, "Pw": password }).to_string();
        let mut res = self
            .client
            .post(self.url("Users/AuthenticateByName", &[])?)
            .timeout(SIGN_IN_WITHIN)
            .header("authorization", secret(me.clone())?)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(broke)?;
        if !res.status().is_success() {
            return Ok(None);
        }
        let mut body = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(broke)? {
            if body.len() + chunk.len() > MAX_SIGN_IN {
                return Ok(None);
            }
            body.extend_from_slice(&chunk);
        }
        let mut v: Value = serde_json::from_slice(&body).unwrap_or_default();
        pascal(&mut v);
        // Nothing of this stays there.
        if let Some(token) = v.get("AccessToken").and_then(Value::as_str) {
            let out = self
                .client
                .post(self.url("Sessions/Logout", &[])?)
                .timeout(SIGN_IN_WITHIN)
                .header("authorization", secret(format!("{me}, Token=\"{token}\""))?)
                .send()
                .await;
            if out.is_err() {
                tracing::debug!("the sign-in on the old server could not be ended");
            }
        }
        let id = v.get("User").and_then(|u| u.get("Id"));
        Ok(id.and_then(Value::as_str).map(str::to_owned))
    }

    /// GET `path` (relative to the server address) and parse the JSON answer.
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        loop {
            match self.ask(path, query, whole).await {
                // Every such miss takes a turn away, so this ends.
                Err(m) if m.again && !m.alone => tokio::time::sleep(m.wait).await,
                answer => return answer.map_err(|m| m.why),
            }
        }
    }

    /// Asks when it is this request's turn.
    async fn ask(
        &self,
        path: &str,
        query: &[(&str, String)],
        parse: Parse,
    ) -> std::result::Result<Value, Miss> {
        self.fewer_turns();
        let turn = self.turns.acquire().await;
        let turn = turn.map_err(|_| err("the reader stopped unexpectedly"))?;
        self.progress.go_on()?;
        let others = || self.turns.available_permits() + 1 < self.width.load(Ordering::Relaxed);
        let before = others();
        let began = Instant::now();
        let answer = self.fetch(path, query, parse).await;
        let alone = !before && !others();
        if began.elapsed() > SLOW || matches!(&answer, Err(m) if m.again) {
            self.trouble.store(true, Ordering::Relaxed);
        }
        if self.trouble.load(Ordering::Relaxed) && self.width.load(Ordering::Relaxed) > 1 {
            turn.forget();
            self.width.fetch_sub(1, Ordering::Relaxed);
        }
        answer.map_err(|m| Miss { alone, ..m })
    }

    /// After trouble: takes away the turns nobody has right now.
    fn fewer_turns(&self) {
        if self.trouble.load(Ordering::Relaxed) {
            let spare = self.width.load(Ordering::Relaxed) - 1;
            let gone = self.turns.forget_permits(spare);
            self.width.fetch_sub(gone, Ordering::Relaxed);
        }
    }

    async fn fetch(
        &self,
        path: &str,
        query: &[(&str, String)],
        parse: Parse,
    ) -> std::result::Result<Value, Miss> {
        let url = self.url(path, query)?;
        let too_large = || Miss::new(err("the answer is too large"), true);
        let mut res = self.client.get(url).send().await.map_err(broke)?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(err(
                "the server answered with a redirect; redirects are not followed, enter the final address",
            )
            .into());
        }
        let wait = res.headers().get("retry-after");
        let wait = wait.and_then(|v| v.to_str().ok()?.trim().parse().ok());
        let wait = Duration::from_secs(wait.unwrap_or(0)).min(LONGEST_WAIT);
        let mut body = Vec::new();
        if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(too_large());
        }
        while let Some(chunk) = res.chunk().await.map_err(broke)? {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        if !(200..300).contains(&status) {
            let again = status >= 500 || status == 429;
            let miss = Miss::new(refusal(self.flavor, status, &body), again);
            return Err(Miss { wait, ..miss });
        }
        parse(&body).map_err(|_| err("the server did not answer with JSON").into())
    }

    /// How many lists ended before the number the server gave.
    pub fn short_lists(&self) -> u32 {
        self.short.load(Ordering::Relaxed)
    }

    async fn page(
        &self,
        path: &str,
        query: &[(&str, String)],
        start: usize,
        limit: usize,
        wait: Duration,
    ) -> Page {
        tokio::time::sleep(wait).await;
        let mut q: Vec<(&str, String)> = query.to_vec();
        // Pictures are never read from a list, and a person's state only where it is asked for.
        q.push(("EnableImages", "false".to_owned()));
        if !q.iter().any(|(k, _)| *k == "EnableUserData") {
            q.push(("EnableUserData", "false".to_owned()));
        }
        q.push(("StartIndex", start.to_string()));
        q.push(("Limit", limit.to_string()));
        let began = Instant::now();
        let answer = self.ask(path, &q, super::rows::page).await;
        Page {
            start,
            limit,
            took: began.elapsed(),
            answer,
        }
    }

    /// Pages of an `Items` style list: calls `each` for every row in the server's order.
    ///
    /// The first page tells how many rows there are; the next ones are asked for side by side, each
    /// exactly as it would be asked for after the one before it. As soon as a page is not as long as
    /// that takes, the rest is read one page after the other. `most` rows per page at most, when the
    /// first page came quickly. A page that is too slow, too large or fails on the server is asked
    /// again, a quarter as long each time, when it was not only the number of requests.
    /// `false`: the server gave fewer rows than it says there are.
    pub async fn pages(
        &self,
        path: &str,
        query: &[(&str, String)],
        most: usize,
        mut each: impl FnMut(&Value),
    ) -> Result<bool> {
        let all = |v: &Value| {
            each(v);
            true
        };
        self.read_list(path, query, most, SIDE_BY_SIDE, all).await
    }

    /// Reads only as far as `each` wants: `false` ends the list. No page is asked for that may turn
    /// out not to be needed.
    pub async fn pages_while(
        &self,
        path: &str,
        query: &[(&str, String)],
        most: usize,
        each: impl FnMut(&Value) -> bool,
    ) -> Result<bool> {
        self.read_list(path, query, most, 1, each).await
    }

    async fn read_list(
        &self,
        path: &str,
        query: &[(&str, String)],
        mut most: usize,
        at_once: usize,
        mut each: impl FnMut(&Value) -> bool,
    ) -> Result<bool> {
        let ask = |start, limit, wait| self.page(path, query, start, limit, wait);
        let mut limit = most.min(super::PAGE);
        let (mut start, mut missed) = (0usize, 0u32);
        let mut ahead = Ahead::new();
        // Where the next page to ask for starts, and whether pages are as long as expected.
        let (mut next, mut even) = (0usize, true);
        loop {
            if ahead.len() == 0 {
                ahead.push(ask(start, limit, Duration::ZERO));
                next = start;
            }
            let Some(page) = ahead.next().await else {
                continue;
            };
            if page.start != start {
                even = false;
                ahead.clear();
                continue;
            }
            let answer = match page.answer {
                Ok(answer) => answer,
                Err(m) if m.again && !m.alone => {
                    ahead.push_first(ask(start, page.limit, m.wait));
                    continue;
                }
                Err(m) if m.again && missed < AGAIN => {
                    missed += 1;
                    limit = (limit / 4).max(SMALLEST);
                    most = limit;
                    let wait = (Duration::from_millis(500) * missed).max(m.wait);
                    ahead.clear();
                    ahead.push(ask(start, limit, wait));
                    next = start;
                    continue;
                }
                Err(m) => return Err(m.why),
            };
            missed = 0;
            let rows = super::map::items_of(&answer);
            if !rows.iter().all(&mut each) {
                return Ok(true);
            }
            start += rows.len();
            let total = answer
                .get("TotalRecordCount")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            // A full page and just as many in all: some servers name the rows of the page there.
            if rows.len() == page.limit && total == Some(rows.len()) {
                even = false;
                ahead.clear();
                continue;
            }
            if rows.is_empty() || total.is_some_and(|t| start >= t) || start > MOST_ROWS {
                let whole = total.is_none_or(|t| start >= t) && start <= MOST_ROWS;
                if !whole {
                    self.short.fetch_add(1, Ordering::Relaxed);
                }
                return Ok(whole);
            }
            if ahead.len() == 0 {
                next = start;
                if rows.len() == limit && page.took < QUICK {
                    limit = most;
                }
            }
            // A server may give fewer rows a page than it is asked for.
            let step = if rows.len() < page.limit {
                rows.len()
            } else {
                limit
            };
            let end = total.unwrap_or(0).min(MOST_ROWS);
            let at_once = at_once.min(self.width.load(Ordering::Relaxed));
            while even && next < end && ahead.len() < at_once {
                ahead.push(ask(next, limit, Duration::ZERO));
                next += step;
            }
        }
    }

    /// Reads several short lists side by side: what `keep` makes of their rows, in the order of the
    /// lists. `done` hears how many are finished.
    pub async fn lists<T: Send + Unpin>(
        &self,
        lists: &[List],
        keep: impl Fn(usize, &Value) -> Option<T> + Sync,
        done: impl Fn(usize) + Send,
    ) -> Result<Vec<Vec<T>>> {
        let keep = &keep;
        let read = |at: usize| async move {
            let (path, query) = &lists[at];
            let mut out = Vec::new();
            self.pages(path, query, super::PAGE, |v| out.extend(keep(at, v)))
                .await?;
            Ok(out)
        };
        self.side_by_side(lists.len(), read, done).await
    }

    /// `make(0..n)`, a few at a time, answers in that order; the first error ends it.
    pub async fn side_by_side<'a, T, F>(
        &self,
        n: usize,
        make: impl Fn(usize) -> F + Send,
        done: impl Fn(usize) + Send,
    ) -> Result<Vec<T>>
    where
        T: Send + Unpin + 'a,
        F: Future<Output = Result<T>> + Send + 'a,
    {
        let mut ahead = Ahead::new();
        let mut out = Vec::with_capacity(n);
        let mut asked = 0;
        while out.len() < n {
            while asked < n && ahead.len() < SIDE_BY_SIDE {
                ahead.push(make(asked));
                asked += 1;
            }
            if let Some(answer) = ahead.next().await {
                out.push(answer?);
                done(out.len());
            }
        }
        Ok(out)
    }
}

/// How the text of an answer is read.
type Parse = fn(&[u8]) -> serde_json::Result<Value>;

fn whole(body: &[u8]) -> serde_json::Result<Value> {
    let mut v = serde_json::from_slice(body)?;
    pascal(&mut v);
    Ok(v)
}

/// Jellyfin 10.11 writes JSON keys in camelCase, Emby and older Jellyfin in PascalCase: make every
/// key start with a capital, so the readers know one spelling.
pub fn pascal(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let old = std::mem::take(m);
            for (k, mut x) in old {
                pascal(&mut x);
                m.insert(super::rows::capital(k), x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(pascal),
        _ => {}
    }
}

/// What a refusal means for the person who typed the token.
pub fn refusal(flavor: Flavor, status: u16, body: &[u8]) -> EngineError {
    let text = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_lowercase();
    if status == 402 || text.contains("premiere") {
        return err(
            "this server needs Emby Premiere for this part of its API; with Premiere, or from a copy of its data, the move works",
        );
    }
    match status {
        401 | 403 => err(match flavor {
            Flavor::Emby => {
                "the server refused the token: it must be an administrator API key (Emby asks for Emby Premiere to use API keys)"
            }
            Flavor::Jellyfin => "the server refused the token: it must be an administrator API key",
        }),
        404 => err(
            "not found: this is not the address of a Jellyfin or Emby server (or its version is too old)",
        ),
        n => err(format!("the server answered with status {n}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_case_keys_become_pascal_case_all_the_way_down() {
        let mut v = serde_json::json!({"items":[{"id":"a","providerIds":{"Tmdb":"1","imdb":"tt1"},"userData":{"isFavorite":true}}],"TotalRecordCount":1});
        pascal(&mut v);
        assert_eq!(v["Items"][0]["ProviderIds"]["Imdb"], "tt1");
        assert_eq!(v["Items"][0]["UserData"]["IsFavorite"], true);
        assert_eq!(v["TotalRecordCount"], 1);
    }
}
