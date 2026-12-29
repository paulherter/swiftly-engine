use std::time::Duration;

/// The result of one attempt to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    /// Worth trying again later (network, 5xx, rate limit).
    Retry {
        message: String,
        after: Option<Duration>,
    },
    /// Never will work for this listen (a refused field): drop it.
    Fail(String),
    /// The service refuses the person's secret: stop and ask to link again.
    AuthRefused(String),
}

/// The longest wait a server may ask for.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

pub(crate) fn net_error(e: &reqwest::Error) -> Outcome {
    let message = if e.is_timeout() {
        "timeout after 10 s"
    } else if e.is_connect() {
        "could not connect"
    } else {
        "network error"
    };
    Outcome::Retry {
        message: message.into(),
        after: None,
    }
}

pub(crate) fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    resp.headers()
        .get("retry-after")
        .or_else(|| resp.headers().get("x-ratelimit-reset-in"))
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s).min(MAX_RETRY_AFTER))
}
