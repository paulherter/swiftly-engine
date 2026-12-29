//! One guarded GET channel to the admin's Seerr (or Jellyseerr/Overseerr). Same rules as the other
//! import readers: http/https only, no user info, link-local/metadata addresses refused (the
//! connection is pinned), redirects never followed, answers capped. The API key travels in one
//! sensitive header (`X-Api-Key`) and nowhere else: not in the URL, not in an error.

use std::sync::{Arc, Mutex, PoisonError};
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

#[derive(Clone)]
pub struct Api {
    client: reqwest::Client,
    base: Url,
    short: Arc<Mutex<Vec<String>>>,
}

impl Api {
    pub fn new(base: &str, key: &str) -> Result<Api> {
        let base = parse_base_url(base).map_err(|e| err(format!("Seerr address: {e}")))?;
        let mut headers = HeaderMap::new();
        headers.insert("accept", HeaderValue::from_static("application/json"));
        let mut k = HeaderValue::from_str(key.trim())
            .map_err(|_| err("the API key has characters that are not allowed"))?;
        k.set_sensitive(true);
        headers.insert("x-api-key", k);
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(PinnedResolver))
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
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
                .map_err(|()| err("Seerr address: not a web address"))?;
            seg.pop_if_empty();
            for p in "api/v1"
                .split('/')
                .chain(path.split('/'))
                .filter(|p| !p.is_empty())
            {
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

    /// GET and parse JSON. `Ok(None)` for 404 (a route this Seerr version does not have).
    pub async fn get_opt(&self, path: &str, query: &[(&str, String)]) -> Result<Option<Value>> {
        let url = self.url(path, query)?;
        let mut res = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| err(format!("Seerr did not answer: {}", e.without_url())))?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(err(
                "Seerr answered with a redirect; redirects are not followed, enter the final address",
            ));
        }
        let mut body = Vec::new();
        if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
            return Err(err("the answer is too large"));
        }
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
        match status {
            404 => return Ok(None),
            401 | 403 => {
                return Err(err(
                    "Seerr refused the API key: it must be the key of an administrator",
                ));
            }
            s if !(200..300).contains(&s) => {
                return Err(err(format!("Seerr answered with status {s}")));
            }
            _ => {}
        }
        serde_json::from_slice(&body)
            .map(Some)
            .map_err(|_| err("Seerr did not answer with JSON: is this the address of a Seerr?"))
    }

    /// The lists that ended before the number Seerr gave.
    pub fn short_lists(&self) -> Vec<String> {
        let short = self.short.lock();
        short.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Pages `{pageInfo, results}` of 100 rows; calls `each` per row.
    pub async fn pages(
        &self,
        path: &str,
        query: &[(&str, String)],
        mut each: impl FnMut(&Value),
    ) -> Result<bool> {
        const TAKE: usize = 100;
        let mut skip = 0usize;
        loop {
            let mut q: Vec<(&str, String)> = query.to_vec();
            q.push(("take", TAKE.to_string()));
            q.push(("skip", skip.to_string()));
            let Some(page) = self.get_opt(path, &q).await? else {
                return Ok(false);
            };
            let rows = page
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            rows.iter().for_each(&mut each);
            skip += rows.len();
            let total = page
                .pointer("/pageInfo/results")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok());
            if rows.is_empty() || total.is_some_and(|t| skip >= t) || skip > 2_000_000 {
                if total.is_some_and(|t| skip < t) {
                    let mut short = self.short.lock().unwrap_or_else(PoisonError::into_inner);
                    short.push(path.to_owned());
                }
                return Ok(true);
            }
        }
    }
}
