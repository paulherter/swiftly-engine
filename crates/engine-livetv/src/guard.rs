//! Address rules (the one SSRF guard lives in `engine_requests::net`; this file only decides who
//! may reach the LAN).
//!
//! * The tuner and guide addresses are typed by the admin: LAN is fine, link-local and metadata
//!   addresses never are, redirects are never followed, answers are capped.
//! * Such an address may hold a login (`http://user:password@host/...`). It is sent (Basic) with the
//!   list and with every stream and logo on the same scheme, host and port, and to nobody else.
//! * Stream addresses may redirect (many providers answer with one): `get_following` walks each hop
//!   itself and holds every one to the same rules; the HTTP client never follows on its own.
//! * A stream address inside an M3U is NOT typed by the admin. It may point into the LAN only
//!   when it lies on the same host as the tuner address the admin typed (HDHomeRun and friends),
//!   or when the admin switched "streams may lie in my network" on for that tuner (needed for a
//!   playlist file). Everything else must resolve to public addresses.
//! * A tuner that was there before addresses of an overlay network (100.64/10, Tailscale) counted as
//!   the own network keeps reaching them (`Tuner::allow_overlay`, set once by migration 0057).

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_requests::net::{
    OverlayResolver, PinnedResolver, PublicResolver, check_fetch_url, is_lan, is_overlay,
};
use swiftly_net::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Url(Url),
    File(PathBuf),
}

/// `http(s)://…` is an address; an absolute path is a file; anything else is refused.
pub fn parse_source(text: &str) -> Result<Source, String> {
    let t = text.trim();
    if t.starts_with("http://") || t.starts_with("https://") {
        typed_url(t).map(Source::Url)
    } else if t.starts_with('/') && !t.contains('\0') {
        Ok(Source::File(PathBuf::from(t)))
    } else {
        Err("use an address starting with http:// or https://, or a full file path".into())
    }
}

/// An address the admin typed: a login in it is fine, the rest obeys the rules for every address.
fn typed_url(text: &str) -> Result<Url, String> {
    let url = Url::parse(text).map_err(|_| "not a valid address".to_owned())?;
    let mut bare = url.clone();
    set_login(&mut bare, "", None);
    check_fetch_url(bare.as_str())?;
    Ok(url)
}

/// Only an address without a host takes none, and that one is refused anyway.
fn set_login(url: &mut Url, user: &str, password: Option<&str>) {
    let _ = url.set_username(user);
    let _ = url.set_password(password);
}

/// The address to ask for: with the login of the tuner when it lies on the very same server. The HTTP
/// client makes the header of it; the login never stands in the request line.
pub(crate) fn with_login(url: &Url, tuner: &Source) -> Url {
    let mut out = url.clone();
    if let Source::Url(t) = tuner
        && t.origin() == url.origin()
    {
        set_login(&mut out, t.username(), t.password());
    }
    out
}

/// The source of a stored tuner: like `parse_source`, but a preset tuner (`preset:<id>`) has no
/// address of its own; its streams are public hosts, so it counts as a file source for the LAN rule.
/// An HDHomeRun (`hdhomerun:<host>`) counts as its own host.
pub fn parse_tuner_source(text: &str) -> Result<Source, String> {
    if crate::preset::id_of_source(text).is_some() {
        Ok(Source::File(PathBuf::new()))
    } else if let Some(base) = crate::hdhomerun::base_of(text) {
        // An HDHomeRun streams from its own host: that host is the one the LAN rule allows.
        Ok(Source::Url(base))
    } else {
        parse_source(text)
    }
}

/// Stands for the part of an address that is not shown.
const HIDDEN: char = '…';

fn is_web(source: &str) -> bool {
    source.starts_with("http://") || source.starts_with("https://")
}

/// What is shown of a stored source. A login can stand anywhere in a web address (before the host,
/// in the path, behind the `?`), so only scheme, host and port are shown. A file path and a tuner
/// in the network hold none.
pub fn mask_source(text: &str) -> String {
    if !is_web(text) {
        return text.to_owned();
    }
    let Ok(url) = Url::parse(text) else {
        return HIDDEN.to_string();
    };
    let host = url.host_str().unwrap_or_default();
    let port = url.port().map_or(String::new(), |p| format!(":{p}"));
    let shown = format!("{}://{host}{port}/", url.scheme());
    if url.as_str() == shown {
        shown
    } else {
        format!("{shown}{HIDDEN}")
    }
}

/// An address made from what `mask_source` shows: nothing to connect to.
pub fn is_masked(text: &str) -> bool {
    is_web(text) && text.contains(HIDDEN)
}

/// Whether two sources lie on the same host, or both are files.
pub fn same_place(a: &str, b: &str) -> bool {
    match (parse_tuner_source(a), parse_tuner_source(b)) {
        (Ok(Source::Url(a)), Ok(Source::Url(b))) => host_of(&a) == host_of(&b),
        (Ok(Source::File(_)), Ok(Source::File(_))) => true,
        _ => false,
    }
}

/// How far an address from a playlist may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Public addresses only.
    Public,
    /// Public addresses and an overlay network, but nothing else at home.
    Overlay,
    /// The own network too.
    Own,
}

impl From<bool> for Reach {
    fn from(own: bool) -> Self {
        if own { Reach::Own } else { Reach::Public }
    }
}

/// A file source must lie inside one of the allowed folders (the data folder, library roots).
pub fn path_allowed(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(path).map_err(|_| "the file does not exist".to_owned())?;
    for r in roots {
        if let Ok(root) = std::fs::canonicalize(r)
            && real.starts_with(&root)
        {
            return Ok(real);
        }
    }
    Err("the file must lie in the data folder or in a library folder".into())
}

fn host_of(u: &Url) -> Option<String> {
    u.host_str()
        .map(|h| h.trim_matches(['[', ']']).to_ascii_lowercase())
}

/// How far this stream address may reach: the host of the list the admin typed is always fine.
fn reach_for(url: &Url, tuner: &Source, allowed: Reach) -> Reach {
    if matches!(tuner, Source::Url(t) if host_of(t) == host_of(url)) {
        Reach::Own
    } else {
        allowed
    }
}

/// Checks a stream address from an M3U and says which addresses its name may resolve to.
pub fn check_stream_url(
    text: &str,
    tuner: &Source,
    allowed: impl Into<Reach>,
) -> Result<(Url, Reach), String> {
    let url = check_fetch_url(text)?;
    let reach = reach_for(&url, tuner, allowed.into());
    if reach != Reach::Own
        && let Some(h) = host_of(&url)
        && let Ok(ip) = h.parse::<std::net::IpAddr>()
        && is_lan(ip)
        && !(reach == Reach::Overlay && is_overlay(ip))
    {
        return Err("the stream lies in your own network, but the tuner address does not (switch \"streams may lie in my network\" on)".into());
    }
    Ok((url, reach))
}

/// Sent with every fetch: Wikimedia (where many playlist logos live) refuses requests without one.
pub const USER_AGENT: &str = concat!("Swiftly-Engine/", env!("CARGO_PKG_VERSION"));

/// A client that never follows redirects and never uses a proxy.
pub fn client(reach: impl Into<Reach>, total: Option<Duration>) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8));
    if let Some(t) = total {
        b = b.timeout(t);
    }
    b = match reach.into() {
        Reach::Own => b.dns_resolver(std::sync::Arc::new(PinnedResolver)),
        Reach::Overlay => b.dns_resolver(std::sync::Arc::new(OverlayResolver)),
        Reach::Public => b.dns_resolver(std::sync::Arc::new(PublicResolver)),
    };
    b.build()
        .map_err(|_| "cannot start the connection".to_owned())
}

/// Most redirects one stream address may take.
pub const MAX_REDIRECTS: usize = 5;
/// What stream requests call themselves.
const STREAM_AGENT: &str = "SwiftlyEngine/1";

/// An answer that is no redirect, with the address it really came from (the base of a playlist).
#[derive(Debug)]
pub struct Fetched {
    pub response: reqwest::Response,
    pub url: Url,
}

/// Why a stream address gave no answer. The texts never hold the address (it carries a login).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The address, or one it redirects to, may not be fetched.
    Refused(String),
    /// Not reachable, no answer in time, or a redirect that leads nowhere.
    NoAnswer(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Refused(e) | FetchError::NoAnswer(e) => f.write_str(e),
        }
    }
}

/// GET of a stream address. Redirects are followed at most five times, each target checked like the
/// first address (`check_stream_url`, checked DNS). Cookies set on the way go back to the host that
/// set them. `wait` bounds the time to the headers over all hops, `total` the whole answer.
pub async fn get_following(
    text: &str,
    tuner: &Source,
    allowed: impl Into<Reach>,
    wait: Duration,
    total: Option<Duration>,
) -> Result<Fetched, FetchError> {
    tokio::time::timeout(wait, follow(text, tuner, allowed.into(), total))
        .await
        .map_err(|_| FetchError::NoAnswer("no answer in time".into()))?
}

async fn follow(
    text: &str,
    tuner: &Source,
    allowed: Reach,
    total: Option<Duration>,
) -> Result<Fetched, FetchError> {
    let no_answer = |e: &str| FetchError::NoAnswer(e.to_owned());
    let mut at = text.to_owned();
    // Host, `Secure`, `name=value`.
    let mut cookies: Vec<(Option<String>, bool, String)> = Vec::new();
    for _ in 0..=MAX_REDIRECTS {
        let (url, reach) = check_stream_url(&at, tuner, allowed).map_err(FetchError::Refused)?;
        let host = host_of(&url);
        let mut req = client(reach, total)
            .map_err(FetchError::NoAnswer)?
            .get(with_login(&url, tuner))
            .header(reqwest::header::USER_AGENT, STREAM_AGENT);
        let own: Vec<&str> = cookies
            .iter()
            .filter(|(h, secure, _)| *h == host && (!secure || url.scheme() == "https"))
            .map(|(_, _, c)| c.as_str())
            .collect();
        if !own.is_empty() {
            req = req.header(reqwest::header::COOKIE, own.join("; "));
        }
        let response = req
            .send()
            .await
            .map_err(|e| FetchError::NoAnswer(format!("not reachable: {}", e.without_url())))?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok(Fetched { response, url });
        }
        for c in response.headers().get_all(reqwest::header::SET_COOKIE) {
            let mut parts = c.to_str().unwrap_or_default().split(';');
            if let Some(pair) = parts.next().filter(|p| !p.trim().is_empty()) {
                let secure = parts.any(|p| p.trim().eq_ignore_ascii_case("secure"));
                let (pair, name) = (
                    pair.trim(),
                    pair.split('=').next().unwrap_or_default().trim(),
                );
                // A newer cookie of the same name replaces the older one.
                cookies.retain(|(h, _, c)| *h != host || c.split('=').next() != Some(name));
                cookies.push((host.clone(), secure, pair.to_owned()));
            }
        }
        at = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|l| url.join(l).ok())
            .ok_or_else(|| no_answer("a redirect without a target"))?
            .to_string();
    }
    Err(no_answer("too many redirects"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_rules() {
        let t = parse_source("http://192.168.1.50/lineup.m3u").unwrap();
        // Same host as the tuner: fine, any port.
        assert!(check_stream_url("http://192.168.1.50:5004/auto/v1", &t, false).is_ok());
        // Another LAN host: refused unless the admin allowed it.
        assert!(check_stream_url("http://192.168.1.99/x", &t, false).is_err());
        assert!(check_stream_url("http://192.168.1.99/x", &t, true).is_ok());
        // Never: metadata and link-local, even with the switch on.
        assert!(check_stream_url("http://169.254.169.254/latest", &t, true).is_err());
        // Public names are fine (resolver drops LAN answers later).
        assert!(check_stream_url("https://tv.example.org/a.m3u8", &t, false).is_ok());
        assert!(check_stream_url("file:///etc/passwd", &t, true).is_err());
        assert!(check_stream_url("http://u:p@host/x", &t, true).is_err());
    }

    #[test]
    fn a_source_the_admin_typed_may_lie_in_an_overlay_network() {
        // The list itself, and channels on the same machine, on any port.
        let t = parse_source("http://100.100.1.2:9191/list.m3u").unwrap();
        assert!(check_stream_url("http://100.100.1.2:8080/1.ts", &t, false).is_ok());
        let t = parse_source("http://box.overlay.example.org/list.m3u").unwrap();
        let (_, reach) =
            check_stream_url("http://box.overlay.example.org:8080/1", &t, false).unwrap();
        assert_eq!(reach, Reach::Own);
        // An address that only the list or a redirect names stays out.
        let t = parse_source("https://tv.example.org/list.m3u").unwrap();
        assert!(check_stream_url("http://100.100.1.2/1.ts", &t, false).is_err());
    }

    #[test]
    fn a_tuner_from_before_keeps_its_overlay_channels_and_gains_nothing_else() {
        let t = parse_source("https://tv.example.org/list.m3u").unwrap();
        let ok = |u: &str| check_stream_url(u, &t, Reach::Overlay).is_ok();
        assert!(ok("http://100.100.1.2/1.ts"));
        assert!(ok("https://tv.example.org/1.ts"));
        assert!(!ok("http://192.168.1.5/1.ts") && !ok("http://127.0.0.1/1.ts"));
        assert!(!ok("http://169.254.169.254/latest"));
    }

    #[test]
    fn sources() {
        assert!(matches!(parse_source("/config/a.m3u"), Ok(Source::File(_))));
        assert!(parse_source("ftp://x/y").is_err());
        assert!(parse_source("relative.m3u").is_err());
    }
}
