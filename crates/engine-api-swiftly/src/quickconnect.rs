//! v1 Quick Connect: a TV shows a 6-digit code and a QR, a signed-in phone approves it, and the
//! TV's one long poll returns the session (one step fewer than Jellyfin's collect call).
//! Logic only follows Jellyfin's flow (initiate, code on the approving device, one collection);
//! the store, TTL (5 min), one approval and the limits live in `engine-auth` / `engine-core`.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use engine_auth::ClientAuth;
use engine_domain::EngineError;
use serde::Deserialize;
use swiftly_proto::v1 as w;

use crate::cookie::{Secure, WantsCookie};
use crate::error::ApiError;
use crate::extract::{Authed, PeerInfo, V1Json, V1Path};
use crate::handlers::{login_response, with_cookies};
use crate::{Entry, V1State, blocking};

/// How long one poll waits for the approval before it answers 204 and the client asks again.
const POLL_WAIT: Duration = Duration::from_secs(25);
const POLL_STEP: Duration = Duration::from_millis(400);

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/auth/quick-connect", &["POST"], post(initiate)),
        ("/auth/quick-connect/poll", &["POST"], post(poll)),
        ("/auth/quick-connect/{code}", &["GET"], get(info)),
        (
            "/auth/quick-connect/{code}/approve",
            &["POST"],
            post(approve),
        ),
        ("/auth/quick-connect/{code}/deny", &["POST"], post(deny)),
    ]
}

/// A code from the URL: exactly six digits, else the same 404 as an unknown code.
#[derive(Deserialize)]
struct Code(String);

impl Code {
    fn valid(self) -> Result<String, ApiError> {
        if self.0.len() == 6 && self.0.bytes().all(|b| b.is_ascii_digit()) {
            Ok(self.0)
        } else {
            Err(ApiError(EngineError::NotFound))
        }
    }
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The address the phone should talk to: the published origin, else the one the TV used.
fn origin(parts_headers: &HeaderMap, st_origin: Option<&str>, secure: bool) -> String {
    if let Some(o) = st_origin {
        return o.trim_end_matches('/').to_owned();
    }
    let host = parts_headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    format!("{}://{host}", if secure { "https" } else { "http" })
}

async fn initiate(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    Secure(secure): Secure,
    headers: HeaderMap,
    live: Option<axum::Extension<crate::LiveConfig>>,
    body: Bytes,
) -> Result<Json<w::QuickConnectStart>, ApiError> {
    let req: w::QuickConnectRequest = if body.iter().all(u8::is_ascii_whitespace) {
        w::QuickConnectRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| crate::error::invalid("body is not valid"))?
    };
    let client = ClientAuth {
        client: req.client.unwrap_or_else(|| "Swiftly".into()),
        device: req.device_name.unwrap_or_else(|| "Unknown device".into()),
        device_id: req.device_id.unwrap_or_default(),
        version: req.client_version.unwrap_or_default(),
        token: None,
    };
    let (ip, local) = (peer.key, peer.local);
    let p = blocking(&st.core, move |c| c.qc_initiate(&ip, local, &client)).await?;
    // Over HTTPS the TV came by the address for outside; at home the phone takes what the TV used.
    let published = live.as_ref().and_then(|l| {
        let fixed = l.0.published_origin.clone();
        fixed.or_else(|| l.0.live_origin.get().filter(|_| secure))
    });
    let qr = format!(
        "swiftly://quickconnect?server={}&code={}",
        pct(&origin(&headers, published.as_deref(), secure)),
        p.code
    );
    Ok(Json(w::QuickConnectStart {
        code: p.code,
        secret: p.secret,
        expires_at: p.created_at + 5 * 60_000,
        qr,
    }))
}

async fn poll(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    WantsCookie(web): WantsCookie,
    Secure(secure): Secure,
    V1Json(req): V1Json<w::QuickConnectPoll>,
) -> Result<Response, ApiError> {
    let secret = req.secret.expose().to_owned();
    let place = peer.place();
    let ip = peer.key;
    // One limited look (a wrong or dead secret ends here); the loop below only peeks.
    let (s2, ip2) = (secret.clone(), ip.clone());
    let (_, mut approved, _) = blocking(&st.core, move |c| c.qc_poll(&ip2, &s2)).await?;
    let deadline = tokio::time::Instant::now() + POLL_WAIT;
    while !approved {
        if tokio::time::Instant::now() >= deadline {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        tokio::time::sleep(POLL_STEP).await;
        let s2 = secret.clone();
        approved = blocking(&st.core, move |c| c.qc_peek(&s2)).await?;
    }
    let ok = blocking(&st.core, move |c| {
        c.qc_login(&ip, place, &secret, &ClientAuth::default())
    })
    .await?;
    let token = ok.token.expose().to_owned();
    let res = Json(login_response(&st, ok)).into_response();
    Ok(if web {
        with_cookies(res, crate::cookie::set_cookies(&token, secure))
    } else {
        res
    })
}

async fn info(
    State(st): State<V1State>,
    a: Authed,
    V1Path(code): V1Path<Code>,
) -> Result<Json<w::QuickConnectInfo>, ApiError> {
    let code = code.valid()?;
    let (s, c2) = (a.session, code.clone());
    let (client, approved, expires_at) = blocking(&st.core, move |c| c.qc_info(&s, &c2)).await?;
    Ok(Json(w::QuickConnectInfo {
        code,
        client: client.client,
        device_name: client.device,
        client_version: client.version,
        approved,
        expires_at,
    }))
}

/// Approving twice, or approving a dead code, is 404 (the caller is signed in, so 401 would lie).
async fn approve(
    State(st): State<V1State>,
    a: Authed,
    V1Path(code): V1Path<Code>,
) -> Result<StatusCode, ApiError> {
    let code = code.valid()?;
    let s = a.session;
    blocking(&st.core, move |c| c.qc_authorize(&s, &code)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn deny(
    State(st): State<V1State>,
    a: Authed,
    V1Path(code): V1Path<Code>,
) -> Result<StatusCode, ApiError> {
    let code = code.valid()?;
    let s = a.session;
    blocking(&st.core, move |c| c.qc_deny(&s, &code)).await?;
    Ok(StatusCode::NO_CONTENT)
}
