//! Address rules for targets. The one SSRF guard lives in `engine_requests::net` (http/https
//! only, no user name or password, no link-local or metadata address, LAN and loopback allowed
//! because automations often run at home); redirects are never followed and names are resolved
//! through the pinned resolver at send time (see `send.rs`).

use engine_domain::NotifyKind;
use engine_requests::net::check_fetch_url;
use swiftly_net::Url;

/// Checks the address an admin typed for a target of `kind`.
pub fn check_target_url(kind: NotifyKind, text: &str) -> Result<Url, String> {
    if text.len() > 2000 {
        return Err("the address is too long".into());
    }
    let url = check_fetch_url(text)?;
    match kind {
        NotifyKind::Webhook => {}
    }
    Ok(url)
}

/// What the admin API shows of an address: scheme, host and port, and the last four characters
/// of a long path. Never the query and never the whole path.
pub fn mask_url(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    let path = url.path();
    let tail: String = if path.chars().count() > 12 {
        let chars: Vec<char> = path.chars().collect();
        chars[chars.len() - 4..].iter().collect()
    } else {
        String::new()
    };
    format!("{}://{host}{port}/…{tail}", url.scheme())
}
