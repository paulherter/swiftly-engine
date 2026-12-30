//! One guarded GET channel to the admin-entered server. Same rules as the Arr and Seerr fetches:
//! http/https only, no user info in the address, link-local/metadata addresses refused (also when a
//! name resolves to one: the connection is pinned), redirects are never followed, answers are capped.
//! The token travels in a sensitive header and nowhere else: not in the URL, not in an error.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use engine_domain::{EngineError, Result};
use engine_requests::net::{PinnedResolver, parse_base_url};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use swiftly_net::Url;

use super::Flavor;

/// Largest single answer (a page of 500 items with paths is far below this).
const MAX_BODY: usize = 32 * 1024 * 1024;

/// A page of a very large library can take an old server more than a minute.
const ANSWER_WITHIN: Duration = Duration::from_secs(180);
/// The smallest page a list is asked in, after answers that were too slow or too large.
const SMALLEST: usize = 20;
/// How often in a row the same page is asked again.
const AGAIN: u32 = 3;

/// Why one answer did not come. A list asks again with a smaller page when that can help.
struct Miss {
    why: EngineError,
    again: bool,
}

impl From<EngineError> for Miss {
    fn from(why: EngineError) -> Miss {
        Miss { why, again: false }
    }
}

/// The text for a broken connection; never with the address.
fn broke(e: reqwest::Error) -> Miss {
    let (slow, closed) = (e.is_timeout(), e.is_connect());
    let e = e.without_url();
    Miss {
        why: err(if closed {
            format!("the server can not be reached: {e}")
        } else if slow {
            "the server took too long to answer".to_owned()
        } else {
            format!("the connection to the server broke off: {e}")
        }),
        again: !closed,
    }
}

pub fn err(msg: impl Into<String>) -> EngineError {
    EngineError::invalid("import_source", msg)
}

pub struct Api {
    client: reqwest::Client,
    base: Url,
    flavor: Flavor,
    short: Arc<AtomicU32>,
}

impl Api {
    /// `token` may be empty for the public probe.
    pub fn new(base: &str, token: &str, flavor: Flavor) -> Result<Api> {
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
            short: Arc::default(),
        })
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

    /// GET `path` (relative to the server address) and parse the JSON answer.
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.ask(path, query).await.map_err(|m| m.why)
    }

    async fn ask(&self, path: &str, query: &[(&str, String)]) -> std::result::Result<Value, Miss> {
        let url = self.url(path, query)?;
        let too_large = || Miss {
            why: err("the answer is too large"),
            again: true,
        };
        let mut res = self.client.get(url).send().await.map_err(broke)?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(err(
                "the server answered with a redirect; redirects are not followed, enter the final address",
            )
            .into());
        }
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
            return Err(Miss {
                why: refusal(self.flavor, status, &body),
                again: status >= 500,
            });
        }
        let mut v: Value = serde_json::from_slice(&body)
            .map_err(|_| err("the server did not answer with JSON"))?;
        pascal(&mut v);
        Ok(v)
    }

    /// How many lists ended before the number the server gave.
    pub fn short_lists(&self) -> u32 {
        self.short.load(Ordering::Relaxed)
    }

    /// Pages of an `Items` style list: calls `each` for every row, `limit` rows per request.
    /// A page that is too slow, too large or fails on the server is asked again, a quarter as long each time.
    /// `false`: the server gave fewer rows than it says there are.
    pub async fn pages(
        &self,
        path: &str,
        query: &[(&str, String)],
        mut limit: usize,
        mut each: impl FnMut(&Value),
    ) -> Result<bool> {
        let mut start = 0usize;
        let mut missed = 0u32;
        loop {
            let mut q: Vec<(&str, String)> = query.to_vec();
            q.push(("StartIndex", start.to_string()));
            q.push(("Limit", limit.to_string()));
            let page = match self.ask(path, &q).await {
                Ok(page) => page,
                Err(m) if m.again && missed < AGAIN => {
                    missed += 1;
                    limit = (limit / 4).max(SMALLEST);
                    tokio::time::sleep(Duration::from_millis(500) * missed).await;
                    continue;
                }
                Err(m) => return Err(m.why),
            };
            missed = 0;
            let rows = super::map::items_of(&page);
            rows.iter().for_each(&mut each);
            start += rows.len();
            let total = page
                .get("TotalRecordCount")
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

/// Jellyfin 10.11 writes JSON keys in camelCase, Emby and older Jellyfin in PascalCase: make every
/// key start with a capital, so the readers know one spelling.
pub fn pascal(v: &mut Value) {
    match v {
        Value::Object(m) => {
            let old = std::mem::take(m);
            for (k, mut x) in old {
                pascal(&mut x);
                let mut c = k.chars();
                let key = match c.next() {
                    Some(f) => f.to_uppercase().chain(c).collect(),
                    None => k,
                };
                m.insert(key, x);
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
