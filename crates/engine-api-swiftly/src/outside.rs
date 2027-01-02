//! "Remote access", backend only: the own domain, the certificate and the proxy in front.
//! `GET|PUT /admin/outside`, `POST /admin/outside/check`, `POST|DELETE /admin/outside/proxy`: administrators only.
//! `GET /outside/probe/{nonce}` is how the server meets itself under its public address; it answers only to a
//! question the server asked a moment ago. Without the service (tests) the page says `available: false`.

use std::net::IpAddr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::http::request::Parts;
use axum::routing::{get, post};
use engine_core::Session;
use engine_domain::EngineError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json};
use crate::{Entry, Fut, V1State, blocking};

/// Who ends the HTTPS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tls {
    /// A reverse proxy in front, or nobody yet.
    #[default]
    Proxy,
    /// The server, with a certificate it gets and renews (Let's Encrypt).
    Own,
    /// The server, with certificate files the administrator keeps.
    Files,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    /// Empty: no address for outside.
    pub domain: Option<String>,
    pub tls: Option<Tls>,
    /// The person read and accepted the terms of Let's Encrypt. Needed once, for `own`.
    #[serde(default)]
    pub accept_terms: bool,
    pub cert_file: Option<String>,
    pub key_file: Option<String>,
}

/// Where a request came from, without believing any header.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub peer: IpAddr,
    /// The own HTTPS port took it.
    pub own_tls: bool,
    /// It carries `Forwarded` or `X-Forwarded-For`.
    pub names_client: bool,
    /// `X-Forwarded-Proto: https`.
    pub says_https: bool,
}

impl Arrival {
    pub fn of(parts: &Parts) -> Arrival {
        let has = |n: &str| parts.headers.contains_key(n);
        Arrival {
            peer: engine_api_jellyfin::extract::socket_ip(parts).to_canonical(),
            own_tls: parts.extensions.get::<engine_auth::OverTls>().is_some(),
            names_client: has("forwarded") || has("x-forwarded-for"),
            says_https: parts
                .headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("https")),
        }
    }
}

/// The server's own service as the API sees it. `Err` is the code of what is wrong with the input.
pub trait OutsideHost: Send + Sync {
    /// `via` is the request of the administrator who looks: it shows a proxy in front, too.
    fn view(&self, via: &Arrival) -> Value;
    fn change(&self, by: &str, change: Change) -> Result<(), &'static str>;
    /// Asks the public address, and tries the certificate again when that is allowed.
    fn check(&self) -> Fut<()>;
    /// Trusts exactly this address, and only when the server met the proxy there itself.
    fn trust(&self, via: &Arrival, address: IpAddr) -> Result<(), &'static str>;
    fn distrust(&self, address: IpAddr);
    /// The answer to a question the server asked itself; `None` for every other one.
    fn probe(&self, nonce: &str, arrival: Arrival) -> Option<String>;
}

type Host = Option<Extension<Arc<dyn OutsideHost>>>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/outside",
            &["GET", "PUT"],
            get(show).put(change).layer(DefaultBodyLimit::max(8192)),
        ),
        (
            "/admin/outside/check",
            &["POST"],
            post(check).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/outside/proxy",
            &["POST", "DELETE"],
            post(trust)
                .delete(distrust)
                .layer(DefaultBodyLimit::max(1024)),
        ),
        ("/outside/probe/{nonce}", &["GET"], get(probe)),
    ]
}

async fn admin(st: &V1State, a: Authed) -> Result<Session, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s).map(|()| s)).await
}

fn there(host: Host) -> Result<Arc<dyn OutsideHost>, ApiError> {
    host.map(|e| e.0)
        .ok_or_else(|| EngineError::NotFound.into())
}

async fn show(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    parts: Parts,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    Ok(Json(match host {
        Some(Extension(h)) => h.view(&Arrival::of(&parts)),
        None => json!({ "available": false }),
    }))
}

async fn change(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    parts: Parts,
    V1Json(b): V1Json<Change>,
) -> Result<Json<Value>, ApiError> {
    let s = admin(&st, a).await?;
    let h = there(host)?;
    let (h2, by) = (Arc::clone(&h), s.user.name.clone());
    // Certificate files are read from the disk.
    tokio::task::spawn_blocking(move || h2.change(&by, b))
        .await
        .map_err(|_| ApiError(EngineError::Io("join".into())))?
        .map_err(invalid)?;
    Ok(Json(h.view(&Arrival::of(&parts))))
}

async fn check(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    parts: Parts,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let h = there(host)?;
    h.check().await;
    Ok(Json(h.view(&Arrival::of(&parts))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proxy {
    address: IpAddr,
}

async fn trust(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    parts: Parts,
    V1Json(b): V1Json<Proxy>,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let h = there(host)?;
    let via = Arrival::of(&parts);
    h.trust(&via, b.address).map_err(invalid)?;
    Ok(Json(h.view(&via)))
}

async fn distrust(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    parts: Parts,
    V1Json(b): V1Json<Proxy>,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let h = there(host)?;
    h.distrust(b.address);
    Ok(Json(h.view(&Arrival::of(&parts))))
}

async fn probe(
    host: Host,
    Path(nonce): Path<String>, // lint-security: allow SEC-26 only hashed and compared, no file is touched
    parts: Parts,
) -> Result<String, ApiError> {
    there(host)?
        .probe(&nonce, Arrival::of(&parts))
        .ok_or_else(|| EngineError::NotFound.into())
}
