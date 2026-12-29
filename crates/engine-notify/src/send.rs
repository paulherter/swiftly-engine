//! One delivery attempt. The client never follows a redirect, never uses a proxy, times out
//! after 10 s and resolves names through the pinned resolver (a name that answers with a
//! link-local or metadata address is refused, also at the moment of the connection). Error
//! texts never contain the address.

use std::time::Duration;

use engine_domain::NotifyKind;
use engine_requests::net::{PinnedResolver, check_fetch_url};
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};

use crate::message::{Notice, ServerFacts, render_webhook};

pub const TIMEOUT: Duration = Duration::from_secs(10);
/// A server may ask us to wait; we never wait longer than this for one retry.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered(u16),
    /// Worth trying again (network, timeout, 408/425/429/5xx).
    Retry {
        message: String,
        after: Option<Duration>,
    },
    /// Will never work (refused address, redirect, 4xx).
    Fail(String),
}

pub fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(std::sync::Arc::new(PinnedResolver))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(TIMEOUT)
        .user_agent("Swiftly-Engine-Notify")
        .build()
        .map_err(|_| "cannot start the HTTP client".to_owned())
}

pub struct Job<'a> {
    pub kind: NotifyKind,
    pub url: &'a str,
    pub notice: &'a Notice,
    pub lang: &'a str,
    pub server: &'a ServerFacts,
    pub poster_base: Option<&'a str>,
}

pub async fn deliver(client: &reqwest::Client, job: Job<'_>) -> Outcome {
    // The address is checked again right before use (an old row, a changed rule).
    let url = match check_fetch_url(job.url) {
        Ok(u) => u,
        Err(e) => return Outcome::Fail(format!("address refused: {e}")),
    };
    let req = client.post(url.as_str());
    let req = match job.kind {
        NotifyKind::Webhook => req
            .header(CONTENT_TYPE, "application/json")
            .body(render_webhook(job.notice, job.lang, job.server, job.poster_base).to_string()),
    };
    finish(req).await
}

/// One POST of a JSON body to an admin-made address (the scheduled external call). The same
/// guard as a webhook target: refused addresses, no redirect, no proxy, 10 s. One attempt; the
/// next scheduled run is the retry.
pub async fn post_json(client: &reqwest::Client, url: &str, body: &serde_json::Value) -> Outcome {
    let url = match check_fetch_url(url) {
        Ok(u) => u,
        Err(e) => return Outcome::Fail(format!("address refused: {e}")),
    };
    finish(
        client
            .post(url.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string()),
    )
    .await
}

async fn finish(req: reqwest::RequestBuilder) -> Outcome {
    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let message = if e.is_timeout() {
                "timeout after 10 s"
            } else if e.is_connect() {
                "could not connect"
            } else {
                "network error"
            };
            return Outcome::Retry {
                message: message.into(),
                after: None,
            };
        }
    };
    let status = resp.status().as_u16();
    let after = resp
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s).min(MAX_RETRY_AFTER));
    match status {
        200..=299 => Outcome::Delivered(status),
        300..=399 => Outcome::Fail(format!("answered {status}; redirects are not followed")),
        408 | 425 | 429 | 500..=599 => Outcome::Retry {
            message: format!("answered {status}"),
            after,
        },
        _ => Outcome::Fail(format!("answered {status}")),
    }
}
