//! Extractors: the peer (LOCAL or REMOTE) and the signed-in session (Bearer token).

use std::net::IpAddr;

use axum::extract::FromRequestParts;
use axum::http::header;
use axum::http::request::Parts;
use engine_api_jellyfin::big::Place;
use engine_api_jellyfin::extract::Peer;
use engine_core::Session;
use engine_domain::EngineError;

use crate::V1State;
use axum::extract::{FromRequest, Request};
use serde::de::DeserializeOwned;

use crate::error::{ApiError, Rejected};

/// The one LOCAL/REMOTE decision is the Jellyfin adapter's `Peer::from_ip`; `X-Forwarded-For`
/// is not trusted. Without connection info the peer is the unspecified address: REMOTE.
pub struct PeerInfo(pub Peer);

impl FromRequestParts<V1State> for PeerInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &V1State,
    ) -> Result<Self, Self::Rejection> {
        Ok(PeerInfo(Peer::of_request(parts, &state.core)))
    }
}

/// A signed-in request. 401 without a valid `Authorization: Bearer <token>` or the web session cookie.
/// A cookie-authenticated request that is not GET/HEAD must carry the CSRF header and an own `Origin`
/// (else 403); the Bearer path is unchanged.
pub struct Authed {
    pub session: Session,
    /// The raw token (only to set the session cookie from an existing sign-in).
    pub token: String,
    /// The client is on the LAN (the Jellyfin adapter's `Peer` rule).
    pub local: bool,
    /// Where the request came from, as the line speeds are kept (`Core::line_of`).
    pub from: String,
}

impl FromRequestParts<V1State> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &V1State,
    ) -> Result<Self, Self::Rejection> {
        let bearer = parts.headers.get(header::AUTHORIZATION);
        let (token, via_cookie) = match bearer {
            Some(v) => {
                let t = v
                    .to_str()
                    .ok()
                    .and_then(|v| {
                        let (scheme, rest) = v.split_once(' ')?;
                        scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim())
                    })
                    .filter(|t| !t.is_empty())
                    .ok_or(ApiError(EngineError::Unauthenticated))?;
                (t.to_owned(), false)
            }
            None => (
                crate::cookie::session_cookie(parts)
                    .ok_or(ApiError(EngineError::Unauthenticated))?,
                true,
            ),
        };
        if via_cookie
            && !matches!(
                parts.method,
                axum::http::Method::GET | axum::http::Method::HEAD
            )
        {
            let given = parts
                .headers
                .get(crate::cookie::CSRF_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let origin_ok = parts
                .extensions
                .get::<crate::LiveConfig>()
                .is_none_or(|cfg| crate::ws::origin_ok(&parts.headers, cfg));
            if !origin_ok || !crate::cookie::same(given, &crate::cookie::csrf_for(&token)) {
                return Err(ApiError(EngineError::Forbidden));
            }
        }
        let PeerInfo(peer) = PeerInfo::from_request_parts(parts, state)
            .await
            .unwrap_or(PeerInfo(Peer::from_ip(IpAddr::from([0, 0, 0, 0]))));
        let (local, place) = (peer.local, peer.place());
        let core = state.core.clone();
        let t = token.clone();
        let from = peer.key.clone();
        let session = tokio::task::spawn_blocking(move || core.authenticate(&t, Some(&peer.key)))
            .await
            .map_err(|_| ApiError(EngineError::Io("join".into())))??;
        let path = parts.uri.path().to_ascii_lowercase();
        let path = path.strip_prefix("/swiftly/v1").unwrap_or(&path);
        if at_any_hour(&parts.method, path) {
            state.core.authorize_any_hour(&session, place)?;
        } else {
            state.core.authorize_request(&session, place)?;
        }
        if path == "/livetv" || path.starts_with("/livetv/") {
            state.core.authorize_live_tv(&session)?;
        }
        Ok(Authed {
            session,
            token,
            local,
            from,
        })
    }
}

/// [`Authed`] with the place for a large body (`engine_api_jellyfin::big`), taken before the body is read.
pub struct AuthedBig(pub Authed, pub Place);

impl FromRequestParts<V1State> for AuthedBig {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &V1State) -> Result<Self, ApiError> {
        let a = Authed::from_request_parts(parts, state).await?;
        let place = engine_api_jellyfin::big::place(a.session.user.id)?;
        Ok(AuthedBig(a, place))
    }
}

/// What an app may still do when the person's hours are over: see who is signed in, say where the
/// film stopped, give back what it holds, sign out.
fn at_any_hour(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    match path {
        "/me" => *method == Method::GET,
        "/auth/logout" => *method == Method::POST,
        _ => {
            let end = path
                .strip_prefix("/playback/")
                .and_then(|p| p.split_once('/'))
                .map(|(_, end)| end);
            (*method == Method::POST && end == Some("stop"))
                || (*method == Method::DELETE && end == Some("encoding"))
        }
    }
}

/// `Json` with the v1 error form on rejection (also 413 for a body over the limit).
pub struct V1Json<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for V1Json<T> {
    type Rejection = Rejected;

    async fn from_request(req: Request, state: &S) -> Result<Self, Rejected> {
        axum::Json::<T>::from_request(req, state)
            .await
            .map(|j| V1Json(j.0))
            .map_err(|r| Rejected::from_status(r.status()))
    }
}

pub struct V1Query<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for V1Query<T> {
    type Rejection = Rejected;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Rejected> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|q| V1Query(q.0))
            .map_err(|r| Rejected::from_status(r.status()))
    }
}

pub struct V1Path<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for V1Path<T> {
    type Rejection = Rejected;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Rejected> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|p| V1Path(p.0))
            .map_err(|r| Rejected::from_status(r.status()))
    }
}

/// Passes only while no admin exists; afterwards every setup request is 404, whatever the
/// method or body, and this runs before the body is read.
pub struct SetupOpen;

impl FromRequestParts<V1State> for SetupOpen {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &V1State) -> Result<Self, ApiError> {
        if parts.extensions.get::<crate::SetupDisabled>().is_some() {
            return Err(ApiError(EngineError::NotFound));
        }
        if crate::blocking(&state.core, |c| c.setup_required()).await? {
            Ok(SetupOpen)
        } else {
            Err(ApiError(EngineError::NotFound))
        }
    }
}

/// A private address that a container network puts in front of every client (Docker bridge
/// gateway `172.16.0.0/12` ending in `.1`, slirp4netns `10.0.2.2`). Then all clients look like
/// one IP, so LOCAL and per-IP limits mean little (SECURITY.md 2.21, SEC-98).
pub fn looks_like_gateway(peer: &Peer) -> bool {
    let Ok(ip) = peer.key.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let o = ip.octets();
    (o[0] == 172 && (16..32).contains(&o[1]) && o[3] == 1)
        || ip == std::net::Ipv4Addr::new(10, 0, 2, 2)
}
