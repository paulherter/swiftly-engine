//! A read-only look at a Seerr for the setup wizard: is it reachable, is the key accepted, which
//! media server is it set up with. Only `GET` calls, no redirects, the address passes the same
//! SSRF rules as the Arr fetches, the key goes in a sensitive header and into no log.

use std::sync::Arc;
use std::time::Duration;

use engine_requests::net::{PinnedResolver, parse_base_url};
use serde_json::Value;

/// What the probe found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Probe {
    pub ok: bool,
    pub version: Option<String>,
    /// `unreachable`, `key` or `url` when `ok` is false.
    pub reason: Option<&'static str>,
    /// `host:port` of Seerr's media server.
    pub media_server: Option<String>,
    /// The id Seerr stored for its media server.
    pub media_server_id: Option<String>,
}

fn fail(reason: &'static str) -> Probe {
    Probe {
        reason: Some(reason),
        ..Probe::default()
    }
}

const MAX_BODY: usize = 256 * 1024;

async fn get_json(
    c: &reqwest::Client,
    url: &str,
    key: Option<&reqwest::header::HeaderValue>,
) -> Result<(u16, Value), ()> {
    let mut r = c.get(url).header("accept", "application/json");
    if let Some(k) = key {
        r = r.header("x-api-key", k.clone());
    }
    let mut res = r.send().await.map_err(|_| ())?;
    let status = res.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| ())? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// `/api/v1/status` (no key needed: tells it is a Seerr and its version), then
/// `/api/v1/settings/jellyfin` with the key (an admin key: 401/403 means the key is wrong).
pub async fn probe(url: &str, key: &str) -> Probe {
    let Ok(base) = parse_base_url(url) else {
        return fail("url");
    };
    let base = base.as_str().trim_end_matches('/').to_owned();
    let Ok(mut key) = reqwest::header::HeaderValue::from_str(key.trim()) else {
        return fail("key");
    };
    key.set_sensitive(true);
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(PinnedResolver))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
    else {
        return fail("unreachable");
    };
    let status = match get_json(&client, &format!("{base}/api/v1/status"), None).await {
        Ok((200, v)) if v.get("version").is_some_and(Value::is_string) => v,
        // Something answered, but it is not a Seerr.
        Ok(_) => return fail("url"),
        Err(()) => return fail("unreachable"),
    };
    let version = status["version"].as_str().map(str::to_owned);
    let settings = match get_json(
        &client,
        &format!("{base}/api/v1/settings/jellyfin"),
        Some(&key),
    )
    .await
    {
        Ok((200, v)) => v,
        Ok((401 | 403, _)) => return fail("key"),
        Ok(_) => return fail("url"),
        Err(()) => return fail("unreachable"),
    };
    let host = settings["ip"].as_str().filter(|h| !h.is_empty());
    let media_server = host.map(|h| match settings["port"].as_u64() {
        Some(p) => format!("{h}:{p}"),
        None => h.to_owned(),
    });
    Probe {
        ok: true,
        version,
        reason: None,
        media_server,
        media_server_id: settings["serverId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    }
}
