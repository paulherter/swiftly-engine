//! One guarded GET/POST channel to a Plex server (or plex.tv). Same rules as the Emby/Jellyfin client: http/https only,
//! no user info in the address, link-local and metadata addresses refused (also by name: the connection is pinned),
//! redirects never followed, answers capped. The token goes in one sensitive header and nowhere else.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use engine_domain::{EngineError, Result};
use engine_requests::net::{PinnedResolver, parse_base_url};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use swiftly_net::Url;

const MAX_BODY: usize = 32 * 1024 * 1024;

pub fn err(msg: impl Into<String>) -> EngineError {
    EngineError::invalid("import_source", msg)
}

pub struct Api {
    client: reqwest::Client,
    base: Url,
    short: Arc<AtomicU32>,
}

impl Api {
    /// `token` may be empty (an unclaimed lab server answers without one).
    pub fn new(base: &str, token: &str) -> Result<Api> {
        let base = parse_base_url(base).map_err(|e| err(format!("server address: {e}")))?;
        let mut h = HeaderMap::new();
        h.insert("accept", HeaderValue::from_static("application/json"));
        h.insert(
            "x-plex-client-identifier",
            HeaderValue::from_static("swiftly-engine-import"),
        );
        h.insert(
            "x-plex-product",
            HeaderValue::from_static("Swiftly Engine import"),
        );
        if !token.trim().is_empty() {
            let mut t = HeaderValue::from_str(token.trim())
                .map_err(|_| err("the token has characters that are not allowed"))?;
            t.set_sensitive(true);
            h.insert("x-plex-token", t);
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(h)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| err(format!("cannot start the connection: {}", e.without_url())))?;
        Ok(Api {
            client,
            base,
            short: Arc::default(),
        })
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

    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.send(self.client.get(self.url(path, query)?)).await
    }

    /// Only plex.tv's home-user switch uses POST; the server itself is only ever read.
    pub async fn post(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.send(self.client.post(self.url(path, query)?)).await
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        let mut res = req
            .send()
            .await
            .map_err(|e| err(format!("the server did not answer: {}", e.without_url())))?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(err(
                "the server answered with a redirect; redirects are not followed, enter the final address",
            ));
        }
        if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(err("the answer is too large"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = res
            .chunk()
            .await
            .map_err(|e| err(format!("the answer broke off: {}", e.without_url())))?
        {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(err("the answer is too large"));
            }
            body.extend_from_slice(&chunk);
        }
        if !(200..300).contains(&status) {
            return Err(refusal(status));
        }
        serde_json::from_slice(&body).map_err(|_| err("the server did not answer with JSON"))
    }

    /// How many lists ended before the number the server gave.
    pub fn short_lists(&self) -> u32 {
        self.short.load(Ordering::Relaxed)
    }

    /// Pages of a `MediaContainer` list: `X-Plex-Container-Start` / `-Size`, until `totalSize` is reached
    /// or a page comes back empty. `each` sees every row of `key` ("Metadata", "Directory", ...).
    /// `false`: the server gave fewer rows than it says there are.
    pub async fn pages(
        &self,
        path: &str,
        query: &[(&str, String)],
        size: usize,
        mut each: impl FnMut(&Value),
    ) -> Result<bool> {
        let mut start = 0usize;
        loop {
            let mut q: Vec<(&str, String)> = query.to_vec();
            q.push(("X-Plex-Container-Start", start.to_string()));
            q.push(("X-Plex-Container-Size", size.to_string()));
            let page = self.get(path, &q).await?;
            let rows = rows_of(&page);
            rows.iter().for_each(&mut each);
            start += rows.len();
            let total = page
                .pointer("/MediaContainer/totalSize")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            if rows.is_empty() || total.is_some_and(|t| start >= t) || start > 5_000_000 {
                let whole = total.is_none_or(|t| start >= t) && start <= 5_000_000;
                if !whole {
                    self.short.fetch_add(1, Ordering::Relaxed);
                }
                return Ok(whole);
            }
        }
    }
}

/// The list inside a `MediaContainer` answer: `Metadata` (items, playlists, collections) or `Directory` (sections).
pub fn rows_of(page: &Value) -> &[Value] {
    let mc = page.get("MediaContainer");
    ["Metadata", "Directory", "Account"]
        .iter()
        .find_map(|k| mc.and_then(|m| m.get(*k)).and_then(Value::as_array))
        .map_or(&[], Vec::as_slice)
}

pub fn refusal(status: u16) -> EngineError {
    match status {
        401 | 403 => err(
            "the server refused the token: use the X-Plex-Token of the server owner (an administrator of the Plex account)",
        ),
        404 => err(
            "not found: this is not the address of a Plex Media Server (or its version is too old)",
        ),
        n => err(format!("the server answered with status {n}")),
    }
}
