//! Request extractors: the client (auth header), the peer address and the signed-in session.

use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use engine_auth::{ClientAuth, parse_client_auth};
use engine_core::Session;
use engine_domain::EngineError;

use crate::AppState;
use crate::ci::Q;
use crate::error::ApiError;

fn header<'a>(parts: &'a Parts, name: &str) -> Option<&'a str> {
    parts.headers.get(name).and_then(|v| v.to_str().ok())
}

/// The `MediaBrowser` client data of a request, whatever header or query carried it.
pub fn client_auth(parts: &Parts, q: &Q) -> ClientAuth {
    let x_token = header(parts, "x-emby-token").or_else(|| header(parts, "x-mediabrowser-token"));
    // `api_key` in the query only where a player cannot send headers (SECURITY.md 2.2).
    let api_key = if api_key_allowed(&parts.method, parts.uri.path()) {
        q.get("api_key").or_else(|| q.get("apikey"))
    } else {
        None
    };
    let mut auth = parse_client_auth(
        header(parts, "authorization"),
        header(parts, "x-emby-authorization"),
        x_token,
        api_key,
    );
    // The web UI's session cookie reads pictures and streams (GET/HEAD only, SameSite=Strict); it never
    // authorizes a write here, and a header or `api_key` always wins (SEC-S10). Never the socket: a browser sends the
    // cookie along for pages of other services on the same host too, and a socket's answers are not held back by CORS.
    if auth.token.is_none()
        && !parts.uri.path().eq_ignore_ascii_case("/socket")
        && api_key_allowed(&parts.method, parts.uri.path())
        && let Some(c) = cookie_value(parts, SESSION_COOKIE)
    {
        auth.token = Some(swiftly_proto::auth::RedactedString::new(c));
    }
    auth
}

/// Every token a request may carry, for who only asks whether somebody is signed in: what it may open is
/// decided where it is opened ([`client_auth`] and the v1 API).
pub fn any_token(parts: &Parts) -> Option<String> {
    let bearer = header(parts, "authorization")
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, t)| t.trim().to_owned());
    bearer
        .or_else(|| {
            let t = client_auth(parts, &Q::of(&parts.uri)).token?;
            Some(t.expose().to_owned())
        })
        .or_else(|| cookie_value(parts, SESSION_COOKIE))
        .or_else(|| cookie_value(parts, "connect.sid")) // the Seerr API
        .filter(|t| !t.is_empty())
}

/// Name of the web UI's session cookie (HttpOnly, SameSite=Strict, Secure over HTTPS).
pub const SESSION_COOKIE: &str = "swiftly_session";

/// One cookie value from the `Cookie` header(s).
pub fn cookie_value(parts: &Parts, name: &str) -> Option<String> {
    parts
        .headers
        .get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, v)| *k == name && !v.is_empty())
        .map(|(_, v)| v.to_owned())
}

/// Viewer routes of Live TV (`/LiveTv/...`, `/LiveStreams/...`): they need the Live TV right.
fn is_live_tv_path(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.starts_with("/livetv/") || p == "/livetv" || p.starts_with("/livestreams/")
}

/// Routes that accept `api_key` / `ApiKey` in the query: media streams, images, subtitles.
/// Only for reads (GET/HEAD): a key in a URL never authorizes a write.
pub fn api_key_allowed(method: &axum::http::Method, path: &str) -> bool {
    matches!(*method, axum::http::Method::GET | axum::http::Method::HEAD)
        && (path.starts_with("/videos/")
            || path.starts_with("/livetv/livestreamfiles/")
            || path.starts_with("/audio/")
            || path.contains("/images/")
            || path.contains("/subtitles")
            || (path.starts_with("/items/")
                && (path.ends_with("/download") || path.ends_with("/file")))
            // Socket clients cannot set headers (SECURITY.md 2.15); the upgrade is a GET.
            || path == "/socket")
}

/// The item of a plain media request that a bound grant may open: GET/HEAD of
/// `/videos/{id}/stream[.ext]` or `/audio/{id}/universal|stream[.ext]`. Nothing else.
pub fn stream_item(parts: &Parts) -> Option<engine_domain::Id> {
    if !matches!(
        parts.method,
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        return None;
    }
    let path = parts.uri.path().to_ascii_lowercase();
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let [kind, id, last] = seg.as_slice() else {
        return None;
    };
    let base = last.split('.').next().unwrap_or("");
    let ok = match *kind {
        "videos" => base == "stream",
        "audio" => base == "stream" || *last == "universal",
        _ => false,
    };
    if !ok {
        return None;
    }
    engine_domain::Id::from_hex(id).ok()
}

/// The item and file of a subtitle request that a bound grant may open: GET/HEAD of
/// `/videos/{id}/{source}/subtitles/{index}[/{ticks}]/stream.{fmt}`. Nothing else.
pub fn subtitle_item(parts: &Parts) -> Option<(engine_domain::Id, engine_domain::Id)> {
    if !matches!(
        parts.method,
        axum::http::Method::GET | axum::http::Method::HEAD
    ) {
        return None;
    }
    let path = parts.uri.path().to_ascii_lowercase();
    let seg: Vec<&str> = path.trim_matches('/').split('/').collect();
    let ok_shape = match seg.as_slice() {
        ["videos", _, _, "subtitles", index, last] => {
            index.parse::<u32>().is_ok() && last.starts_with("stream.")
        }
        ["videos", _, _, "subtitles", index, ticks, last] => {
            index.parse::<u32>().is_ok()
                && ticks.parse::<u64>().is_ok()
                && last.starts_with("stream.")
        }
        _ => false,
    };
    if !ok_shape {
        return None;
    }
    let item = engine_domain::Id::from_hex(seg[1]).ok()?;
    let source = engine_domain::Id::from_hex(seg[2]).ok()?;
    Some((item, source))
}

/// The peer: a rate-limit key (IPv6 grouped by /64) and LOCAL or REMOTE. Forward headers count
/// only from a trusted proxy (`Core::client_addr`, SEC-18, SEC-49). Without connection info the
/// peer is the unspecified address: REMOTE.
#[derive(Debug, Clone)]
pub struct Peer {
    pub key: String,
    pub local: bool,
    /// The request comes from the server's own machine.
    pub loopback: bool,
    /// Forward headers came from a source that is not a trusted proxy.
    pub untrusted_forward: bool,
    /// LOCAL without proof (`engine_auth::ClientAddr::unsure`): what needs no password stays closed.
    pub unsure: bool,
    pub way: engine_auth::Way,
}

impl Peer {
    /// At home beyond doubt.
    pub fn surely_home(&self) -> bool {
        self.local && !self.unsure
    }

    pub fn place(&self) -> engine_core::Place {
        engine_core::Place::new(self.local, self.unsure.then_some(self.way))
    }

    pub fn from_ip(ip: IpAddr) -> Peer {
        Peer::from_client(engine_auth::ClientAddr {
            ip,
            local: engine_auth::is_private(ip),
            untrusted_forward: false,
            unsure: false,
            way: engine_auth::Way::Direct,
            in_range: false,
        })
    }

    pub fn from_client(c: engine_auth::ClientAddr) -> Peer {
        let ip = c.ip.to_canonical();
        let key = match ip {
            IpAddr::V4(v) => v.to_string(),
            IpAddr::V6(v) => {
                let s = v.segments();
                format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
            }
        };
        Peer {
            key,
            local: c.local,
            // Named by a proxy it is only the proxy's own machine.
            loopback: c.local && !c.unsure && ip.is_loopback(),
            untrusted_forward: c.untrusted_forward,
            unsure: c.local && c.unsure,
            way: c.way,
        }
    }

    /// The peer of a request, behind the core's trusted-proxy rules.
    pub fn of_request(parts: &Parts, core: &engine_core::Core) -> Peer {
        use engine_auth::Lost;
        let ip = socket_ip(parts);
        let forwarded = joined(parts, "forwarded");
        let xff = joined(parts, "x-forwarded-for");
        let mut client = client_addr(parts, core);
        if over_tls(parts) {
            return Peer::from_client(client);
        }
        let private = engine_auth::is_private(ip);
        if forwarded.is_none() && xff.is_none() {
            // No forward header at all: the private peer may be a proxy that keeps quiet about whom it
            // brings. What such a request still shows of it decides, and in doubt it is REMOTE.
            if private && let Some(sign) = quiet_proxy(parts) {
                // For this request only. The address may be Docker's gateway or a router that stands for
                // everybody at home, so one request must not decide about the next.
                client.local = false;
                if sign == Sign::Proxy {
                    core.note_lost_proxy(ip, Lost::Quiet);
                }
            }
        } else if client.in_range {
            core.note_lost_proxy(ip, Lost::Range);
        } else if !client.untrusted_forward {
            core.note_working_proxy(ip);
        } else if private {
            core.note_lost_proxy(ip, Lost::Unlisted);
        }
        let peer = Peer::from_client(client);
        if peer.surely_home() && !peer.loopback {
            core.note_surely_home(peer.way);
        }
        peer
    }
}

/// What a request without a forward header shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    /// A proxy brought it.
    Proxy,
    /// It asked for a name of the internet at the server's own port: a viewer may do so too.
    Name,
}

/// Signs of a proxy that sends no forward header: one of the other headers proxies add, HTTP/1.0
/// (older nginx speaks it to the server behind it unless told otherwise; browsers and apps do not), an
/// address nobody uses inside the home network, or what a browser says about its page.
fn quiet_proxy(parts: &Parts) -> Option<Sign> {
    const ADDED: [&str; 7] = [
        "via",
        "x-real-ip",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-forwarded-server",
        "cf-connecting-ip",
        "true-client-ip",
    ];
    if parts.version == axum::http::Version::HTTP_10
        || ADDED.iter().any(|h| parts.headers.contains_key(*h))
    {
        return Some(Sign::Proxy);
    }
    let host = parts
        .uri
        .authority()
        .map(|a| a.as_str())
        .or_else(|| parts.headers.get("host").and_then(|h| h.to_str().ok()))?;
    if page_elsewhere(parts, host) {
        return Some(Sign::Proxy);
    }
    let port = host.parse::<axum::http::uri::Authority>();
    let own_port = port.is_ok_and(|a| a.port().is_some());
    (!home_host(host)).then_some(if own_port { Sign::Name } else { Sign::Proxy })
}

/// Whether a browser shows that it called another address than `host`, the one that arrived here.
///
/// Browsers send `Sec-Fetch-Site` only over HTTPS or to their own machine (seen in Chromium, Firefox
/// and WebKit), and the engine speaks HTTP only: with any other `Host` something in between ended the
/// HTTPS. Requests of foreign pages and links on them are no sign.
fn page_elsewhere(parts: &Parts, host: &str) -> bool {
    let origin = header(parts, "origin");
    match header(parts, "sec-fetch-site") {
        Some(site) => {
            !own_machine(host)
                || (site.eq_ignore_ascii_case("same-origin")
                    && origin
                        .or_else(|| header(parts, "referer"))
                        .and_then(page_host)
                        .is_some_and(|(_, page)| !same_place(page, host)))
        }
        // A page on the internet without HTTPS. One with HTTPS and without the header is a player
        // hosted elsewhere that calls a server at home.
        None => origin
            .and_then(page_host)
            .is_some_and(|(https, page)| !https && !home_host(page)),
    }
}

/// Whether a web address is HTTPS, and its `host[:port]`; `None` for `null` and the schemes of apps.
fn page_host(url: &str) -> Option<(bool, &str)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let https = scheme.eq_ignore_ascii_case("https");
    if !https && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?;
    (!host.is_empty()).then_some((https, host))
}

/// The same `host[:port]`; the usual port may be missing on one side.
fn same_place(a: &str, b: &str) -> bool {
    let plain = |h: &str| {
        let h = h.trim();
        let h = h.strip_suffix(":443").or_else(|| h.strip_suffix(":80"));
        h.map(str::to_ascii_lowercase)
    };
    plain(a).unwrap_or_else(|| a.trim().to_ascii_lowercase())
        == plain(b).unwrap_or_else(|| b.trim().to_ascii_lowercase())
}

/// The name or address of a `Host` value, without port and brackets.
fn host_name(host: &str) -> &str {
    let h = host.trim();
    match h.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        // `name:port`; more than one colon is a bare IPv6 address.
        None if h.matches(':').count() == 1 => h.split(':').next().unwrap_or(""),
        None => h,
    }
}

/// `localhost` in all its spellings: the browser runs where the request arrives.
fn own_machine(host: &str) -> bool {
    let name = host_name(host);
    if let Ok(ip) = name.parse::<IpAddr>() {
        return ip.to_canonical().is_loopback() || ip.is_unspecified();
    }
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost")
}

/// Endings home routers, mDNS and private DNS give to names; `ts.net` is Tailscale's.
const HOME_ENDINGS: [&str; 10] = [
    ".local",
    ".localdomain",
    ".localhost",
    ".lan",
    ".home",
    ".home.arpa",
    ".internal",
    ".intranet",
    ".box",
    ".ts.net",
];

/// Whether a `Host` value is one of the home network: a private address, a bare name (`nas`, a
/// container) or a name with one of the endings above. `tv.example.org` is not.
pub fn home_host(host: &str) -> bool {
    let name = host_name(host);
    if let Ok(ip) = name.parse::<IpAddr>() {
        // `0.0.0.0` typed in on the server's own machine leads to it.
        return engine_auth::is_private(ip) || is_tailscale(ip) || ip.is_unspecified();
    }
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    !name.contains('.') || HOME_ENDINGS.iter().any(|e| name.ends_with(e))
}

/// `100.64.0.0/10`: the server's own address in a Tailscale network. The peer decides about it, not
/// the name it was called by.
pub fn is_tailscale(ip: IpAddr) -> bool {
    matches!(ip.to_canonical(), IpAddr::V4(v) if v.octets()[0] == 100 && v.octets()[1] & 0xc0 == 64)
}

/// The address of the socket peer (no forward headers); unspecified without connection info.
pub fn socket_ip(parts: &Parts) -> IpAddr {
    parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .or_else(|| test_peer(parts))
        .unwrap_or(IpAddr::from([0, 0, 0, 0]))
}

/// The own HTTPS port took the request.
fn over_tls(parts: &Parts) -> bool {
    parts.extensions.get::<engine_auth::OverTls>().is_some()
}

/// The address a request really comes from: the socket peer, or whom a trusted proxy names.
///
/// The own HTTPS port is there for outside and has no proxy in front. A router or Docker may show every
/// visitor there with an address of its own, also a trusted one, and then the headers are the visitor's own
/// words: they count for nothing, and nobody is at home.
pub fn client_addr(parts: &Parts, core: &engine_core::Core) -> engine_auth::ClientAddr {
    let ip = socket_ip(parts);
    if over_tls(parts) {
        let mut c = core.client_addr(ip, None, None);
        c.local = false;
        return c;
    }
    let forwarded = joined(parts, "forwarded");
    let xff = joined(parts, "x-forwarded-for");
    core.client_addr(ip, forwarded.as_deref(), xff.as_deref())
}

/// All values of a header, joined with a comma (a proxy may send several lines). One that is no text
/// still counts as sent; no address can be read from it.
fn joined(parts: &Parts, name: &str) -> Option<String> {
    let v: Vec<_> = parts
        .headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .collect();
    (!v.is_empty()).then(|| v.join(","))
}

impl FromRequestParts<AppState> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Peer::of_request(parts, &state.core))
    }
}

/// Lets tests pretend a request came from another address (feature `test-peer`, never in a
/// serving build).
#[cfg(any(test, feature = "test-peer"))]
#[derive(Debug, Clone, Copy)]
pub struct TestPeer(pub IpAddr);

#[cfg(any(test, feature = "test-peer"))]
fn test_peer(parts: &Parts) -> Option<IpAddr> {
    parts.extensions.get::<TestPeer>().map(|t| t.0)
}

#[cfg(not(any(test, feature = "test-peer")))]
fn test_peer(_: &Parts) -> Option<IpAddr> {
    None
}

/// Anonymous routes that still read the client data.
pub struct Client(pub ClientAuth);

impl FromRequestParts<AppState> for Client {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let q = Q::from_request_parts(parts, state)
            .await
            .unwrap_or_default();
        Ok(Client(client_auth(parts, &q)))
    }
}

/// A signed-in request: token from any accepted place, resolved to its session. 401 otherwise.
pub struct Authed {
    pub session: Session,
    pub client: ClientAuth,
    pub query: Q,
    core: engine_core::Core,
    peer_key: String,
    /// The client is on the LAN (private or loopback address, behind the trusted-proxy rules).
    pub local: bool,
    /// The client runs on the server's own machine.
    pub loopback: bool,
}

impl Authed {
    /// Remember, for the bound grant of token-less players (SECURITY.md), that this client at
    /// this address just asked for `item`. Only a request that carried its own token counts, so
    /// a grant never renews itself.
    pub fn grant_stream(&self, item: engine_domain::Id, source: Option<engine_domain::Id>) {
        if let Some(t) = self.client.token.as_ref() {
            self.core
                .stream_grant_add(&self.peer_key, t.expose(), item, source);
        }
    }

    /// Allow or deny naming `named` without acting as that user (stored per-user settings).
    pub async fn allow_user(&self, named: engine_domain::Id) -> Result<(), ApiError> {
        if named == self.session.user.id || self.session.user.policy.is_administrator {
            return Ok(());
        }
        let me = self.session.user.id;
        let same = crate::blocking(&self.core, move |c| Ok(c.resolve_user(named) == me)).await?;
        if same {
            Ok(())
        } else {
            Err(ApiError(EngineError::Forbidden))
        }
    }

    /// A `userId` the client names (path or query) must be the token's user unless admin (SEC-52).
    /// An administrator naming another user acts AS that user for the rest of the request: the
    /// session's user (library access, parental rules, watch data) becomes the named one, as in
    /// Jellyfin. The device stays the caller's own, so session tracking is not touched.
    /// The lookups are SQLite reads, so they run off the async threads.
    pub async fn check_user(&mut self, named: Option<engine_domain::Id>) -> Result<(), ApiError> {
        let Some(id) = named else { return Ok(()) };
        if id == self.session.user.id {
            return Ok(());
        }
        let session = self.session.clone();
        let acting = crate::blocking(&self.core, move |c| {
            // An old id kept from an import (Jellyfin GUID) names the same user.
            let target = c.resolve_user(id);
            if target == session.user.id {
                return Ok(None);
            }
            if !session.user.policy.is_administrator {
                return Err(EngineError::Forbidden);
            }
            let user = c.user(&session, target)?;
            if user.policy.is_disabled {
                return Err(EngineError::Forbidden);
            }
            Ok(Some(user))
        })
        .await?;
        if let Some(user) = acting {
            self.session.user = user;
        }
        Ok(())
    }
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let query = Q::from_request_parts(parts, state)
            .await
            .unwrap_or_default();
        let client = client_auth(parts, &query);
        let peer = Peer::from_request_parts(parts, state)
            .await
            .unwrap_or(Peer {
                key: String::new(),
                local: true,
                loopback: false,
                untrusted_forward: false,
                unsure: false,
                way: engine_auth::Way::Direct,
            });
        let token = match client.token.as_ref() {
            Some(t) => t.expose().to_owned(),
            // A player that cannot send a token (ExoPlayer): only a media request for an item this
            // same address just asked for with a token (bound grant, 6 h, memory only).
            None => grant_for_stream(parts, state, &query, &peer.key)
                .await
                .or_else(|| {
                    // An external subtitle file of the same title (its address has no token either).
                    let (item, source) = subtitle_item(parts)?;
                    state.core.stream_grant_token(&peer.key, item, Some(source))
                })
                .ok_or(ApiError(EngineError::Unauthenticated))?,
        };
        let peer_key = peer.key.clone();
        let (local, loopback, place) = (peer.local, peer.loopback, peer.place());
        let core = state.core.clone();
        let session =
            tokio::task::spawn_blocking(move || core.authenticate(&token, Some(&peer.key)))
                .await
                .map_err(|_| ApiError(EngineError::Io("join".into())))??;
        // Remote access, device rules and hours hold for tokens issued before they were set, too.
        if at_any_hour(&parts.method, parts.uri.path()) {
            state.core.authorize_any_hour(&session, place)?;
        } else {
            state.core.authorize_request(&session, place)?;
        }
        if is_live_tv_path(parts.uri.path()) {
            state.core.authorize_live_tv(&session)?;
        }
        Ok(Authed {
            session,
            client,
            query,
            core: state.core.clone(),
            peer_key,
            local,
            loopback,
        })
    }
}

/// What an app may still do when the person's hours are over: see who is signed in, say where the
/// film stopped, give back what it holds, sign out.
fn at_any_hour(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    match path {
        "/sessions/logout" | "/sessions/playing/stopped" | "/livestreams/close" => {
            *method == Method::POST
        }
        "/videos/activeencodings" => *method == Method::DELETE,
        _ => {
            *method == Method::GET
                && path
                    .strip_prefix("/users/")
                    .is_some_and(|u| u == "me" || engine_domain::Id::from_hex(u).is_ok())
        }
    }
}

/// The token of a bound grant for a token-less stream request. The path id may be the item id or
/// a media source id (JellyCon sends the source id), and `mediaSourceId` equal to the item id names
/// the first source.
async fn grant_for_stream(
    parts: &Parts,
    state: &AppState,
    query: &Q,
    peer: &str,
) -> Option<String> {
    let path_id = stream_item(parts)?;
    // A malformed mediaSourceId is refused, never read as "any source".
    let source = query.id("mediasourceid").ok()?;
    let named = source.filter(|s| *s != path_id);
    if let Some(t) = state.core.stream_grant_token(peer, path_id, named) {
        return Some(t);
    }
    let core = state.core.clone();
    let (item, source) = tokio::task::spawn_blocking(move || core.media_path_id(path_id, source))
        .await
        .ok()?
        .ok()?;
    if item == path_id {
        return None;
    }
    state.core.stream_grant_token(peer, item, source)
}

/// Item images: with a token (header, cookie or `api_key`) the token must be valid; without one the request
/// passes only while the server allows anonymous images (SEC-S1, default yes like Jellyfin).
/// `.0` is the signed-in session when a token came along (the visibility check needs it).
pub struct ImageAuth(pub Option<Session>);

impl FromRequestParts<AppState> for ImageAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let q = Q::from_request_parts(parts, state)
            .await
            .unwrap_or_default();
        if client_auth(parts, &q).token.is_none() {
            return if state.core.anonymous_images() {
                Ok(ImageAuth(None))
            } else {
                Err(ApiError(EngineError::Unauthenticated))
            };
        }
        let a = Authed::from_request_parts(parts, state).await?;
        Ok(ImageAuth(Some(a.session)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peers() {
        assert!(
            Peer::from_ip(
                "::ffff:192.168.1.5"
                    .parse()
                    .unwrap_or(IpAddr::from([0, 0, 0, 0]))
            )
            .local
        );
        assert!(
            !Peer::from_ip(
                "::ffff:8.8.8.8"
                    .parse()
                    .unwrap_or(IpAddr::from([0, 0, 0, 0]))
            )
            .local
        );
        assert!(!Peer::from_ip(IpAddr::from([0, 0, 0, 0])).local);
        assert!(Peer::from_ip(IpAddr::from([127, 0, 0, 1])).local);
        assert_eq!(
            Peer::from_ip(
                "::ffff:10.0.0.1"
                    .parse()
                    .unwrap_or(IpAddr::from([0, 0, 0, 0]))
            )
            .key,
            "10.0.0.1"
        );
    }

    #[test]
    fn a_name_of_the_internet_is_not_the_home_network() {
        for h in [
            "192.168.1.30:8096",
            "10.0.0.5",
            "127.0.0.1:8096",
            "[fd12::5]:8096",
            "[::1]",
            "100.100.1.2:8096",
            "nas",
            "swiftly-engine:8096",
            "localhost:8096",
            "NAS.local:8096",
            "tv.home.arpa",
            "swiftly.fritz.box:8096",
            concat!("nas.tail1234", ".ts.net"),
            "0.0.0.0:8096",
            "",
        ] {
            assert!(home_host(h), "{h}");
        }
        for h in [
            "tv.example.org",
            "TV.Example.org:443",
            "tv.example.org.",
            "203.0.113.9:8096",
            "[2001:db8::1]:8096",
            "nas.local.evil.example",
            "lan.example",
        ] {
            assert!(!home_host(h), "{h}");
        }
    }

    #[test]
    fn a_proxy_that_keeps_quiet_is_noticed() {
        let ask = |host: &str, extra: Option<(&str, &str)>, old: bool| {
            let mut r = axum::http::Request::builder().uri("/Users/Public");
            r = r.header("host", host);
            if let Some((k, v)) = extra {
                r = r.header(k, v);
            }
            if old {
                r = r.version(axum::http::Version::HTTP_10);
            }
            quiet_proxy(&r.body(()).unwrap().into_parts().0).is_some()
        };
        let home = "192.168.1.30:8096";
        assert!(!ask(home, None, false), "a browser at home");
        assert!(ask("tv.example.org", None, false), "called by its name");
        assert!(ask(home, None, true), "nginx with nothing but proxy_pass");
        for h in ["via", "x-real-ip", "x-forwarded-proto", "cf-connecting-ip"] {
            assert!(ask(home, Some((h, "x")), false), "{h}");
        }
    }

    #[test]
    fn a_browser_gives_a_proxy_away() {
        let ask = |headers: &[(&str, &str)]| {
            let mut r = axum::http::Request::builder().uri("/Users/Public");
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            quiet_proxy(&r.body(()).unwrap().into_parts().0).is_some()
        };
        let site = |v: &'static str| ("sec-fetch-site", v);
        let origin = |v: &'static str| ("origin", v);
        let nas = ("host", "192.168.1.30:8096");
        let own = ("host", "localhost:8096");
        for (h, want) in [
            // Browsers send Sec-Fetch-Site over HTTPS and to their own machine only.
            (vec![nas], false),
            (vec![nas, site("same-origin")], true),
            (vec![nas, site("cross-site")], true),
            (vec![own, site("same-origin")], false),
            (vec![("host", "127.0.0.1:8096"), site("none")], false),
            (vec![("host", "[::1]:8096"), site("none")], false),
            (vec![("host", "swiftly.localhost"), site("none")], false),
            // The page and the request name different places.
            (
                vec![own, site("same-origin"), origin("http://LOCALHOST:8096")],
                false,
            ),
            (
                vec![own, site("same-origin"), origin("https://tv.home.arpa")],
                true,
            ),
            (
                vec![own, site("same-origin"), origin("http://localhost:8443")],
                true,
            ),
            (
                vec![
                    own,
                    site("same-origin"),
                    ("referer", "https://tv.home.arpa/web/"),
                ],
                true,
            ),
            (
                vec![
                    ("host", "localhost"),
                    site("same-origin"),
                    origin("http://localhost:80"),
                ],
                false,
            ),
            // A foreign page or a link on one is no sign.
            (
                vec![own, site("cross-site"), origin("https://player.example")],
                false,
            ),
            (vec![nas, ("referer", "http://forum.example/x")], false),
            (vec![nas, origin("https://player.example")], false),
            (vec![nas, origin("capacitor://localhost")], false),
            (vec![nas, origin("null")], false),
            (vec![nas, origin("http://192.168.1.30:8096")], false),
            (vec![nas, origin("http://tv.example.org")], true),
        ] {
            assert_eq!(ask(&h), want, "{h:?}");
        }
    }

    #[test]
    fn an_unreadable_forward_header_is_still_there() {
        let v = axum::http::HeaderValue::from_bytes(b"\xff, 203.0.113.7").unwrap();
        let parts = axum::http::Request::builder()
            .header("x-forwarded-for", v)
            .body(())
            .unwrap()
            .into_parts()
            .0;
        let xff = joined(&parts, "x-forwarded-for");
        assert!(xff.is_some());
        let who = engine_auth::TrustedProxies::loopback_only().resolve(
            IpAddr::from([127, 0, 0, 1]),
            None,
            xff.as_deref(),
        );
        assert!(!who.local);
    }

    #[test]
    fn only_a_viewer_at_the_server_is_on_its_machine() {
        let c = |local| engine_auth::ClientAddr {
            ip: IpAddr::from([127, 0, 0, 1]),
            local,
            untrusted_forward: false,
            unsure: false,
            way: engine_auth::Way::Direct,
            in_range: false,
        };
        assert!(Peer::from_client(c(true)).loopback);
        assert!(!Peer::from_client(c(false)).loopback);
    }

    #[test]
    fn after_hours_only_the_way_out_is_open() {
        use axum::http::Method;
        let me = "/users/0a1b2c3d4e5f60718293a4b5c6d7e8f9";
        for (m, p) in [
            (Method::GET, "/users/me"),
            (Method::GET, me),
            (Method::POST, "/sessions/logout"),
            (Method::POST, "/sessions/playing/stopped"),
            (Method::DELETE, "/videos/activeencodings"),
        ] {
            assert!(at_any_hour(&m, p), "{m} {p}");
        }
        let views = format!("{me}/views");
        for (m, p) in [
            (Method::POST, me),
            (Method::GET, views.as_str()),
            (Method::GET, "/users"),
            (Method::GET, "/userviews"),
            (Method::POST, "/sessions/playing"),
            (Method::GET, "/socket"),
        ] {
            assert!(!at_any_hour(&m, p), "{m} {p}");
        }
    }

    #[test]
    fn api_key_scope() {
        use axum::http::Method;
        assert!(api_key_allowed(&Method::GET, "/videos/x/stream"));
        assert!(api_key_allowed(&Method::HEAD, "/items/x/images/primary"));
        assert!(!api_key_allowed(&Method::GET, "/items"));
        assert!(!api_key_allowed(&Method::GET, "/users/me"));
        assert!(!api_key_allowed(&Method::DELETE, "/videos/activeencodings"));
        assert!(!api_key_allowed(&Method::POST, "/items/x/images/primary"));
    }

    #[test]
    fn grant_routes() {
        use axum::http::Request;
        let id = "00000000000000000000000000000001";
        let item = |m: &str, p: &str| {
            let (parts, _) = Request::builder()
                .method(m)
                .uri(p)
                .body(())
                .unwrap()
                .into_parts();
            stream_item(&parts).is_some()
        };
        assert!(item("GET", &format!("/videos/{id}/stream")));
        assert!(item("GET", &format!("/Videos/{id}/stream.mkv?static=true")));
        assert!(item("HEAD", &format!("/audio/{id}/universal")));
        assert!(item("GET", &format!("/audio/{id}/stream.mp3")));
        assert!(!item("POST", &format!("/videos/{id}/stream")));
        assert!(!item("GET", &format!("/videos/{id}/master.m3u8")));
        assert!(!item("GET", &format!("/items/{id}/download")));
        assert!(!item("GET", &format!("/videos/{id}/stream/x")));
        assert!(!item("GET", &format!("/audio/{id}/lyrics")));
        let sub = |m: &str, p: &str| {
            let (parts, _) = Request::builder()
                .method(m)
                .uri(p)
                .body(())
                .unwrap()
                .into_parts();
            subtitle_item(&parts).is_some()
        };
        assert!(sub(
            "GET",
            &format!("/Videos/{id}/{id}/Subtitles/2/0/Stream.srt")
        ));
        assert!(sub(
            "GET",
            &format!("/videos/{id}/{id}/subtitles/2/stream.vtt")
        ));
        assert!(!sub(
            "POST",
            &format!("/videos/{id}/{id}/subtitles/2/stream.vtt")
        ));
        assert!(!sub(
            "GET",
            &format!("/videos/{id}/{id}/subtitles/x/stream.vtt")
        ));
        assert!(!sub("GET", &format!("/videos/{id}/{id}/attachments/2")));
    }
}
