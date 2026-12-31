//! Invite links (IMP-4, R3 1.5): `POST /admin/invites` makes single-use links (seven days), the
//! anonymous `GET /invites/{token}` shows whom a link is for, `POST /invites/{token}/claim` sets
//! the first password. A used or expired link answers 410.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use engine_auth::ClientAuth;
use engine_core::{InviteError, InviteInfo, LoginRequest};
use engine_domain::{EngineError, Id};
use serde::{Deserialize, Serialize};
use swiftly_proto::auth::RedactedString;

use crate::error::{ApiError, current_request_id};
use crate::extract::{Authed, PeerInfo, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

const MAX_BULK: usize = 200;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    vec![
        ("/admin/invites", &["POST"], post(create).layer(small)),
        ("/invites/{token}", &["GET"], get(info)),
        (
            "/invites/{token}/claim",
            &["POST"],
            post(claim).layer(small),
        ),
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    user_ids: Vec<Id>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    user_id: Id,
    user_name: String,
    /// The secret: shown once, never stored (only its hash is).
    token: String,
    /// Web page of the link, relative to the server address. The web app lives at `/web/` with hash routes.
    link: String,
    /// What the QR code carries.
    qr: String,
    expires_at: i64,
}

#[derive(Serialize)]
struct CreatedList {
    invites: Vec<Created>,
}

async fn create(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<CreateBody>,
) -> Result<Json<CreatedList>, ApiError> {
    if b.user_ids.is_empty() || b.user_ids.len() > MAX_BULK {
        return Err(ApiError(EngineError::invalid(
            "userIds",
            "give 1 to 200 people",
        )));
    }
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let mut out = Vec::new();
        for id in b.user_ids {
            let (token, inv) = c.create_invite(&s, id)?;
            let name = c.user(&s, id)?.name;
            out.push(Created {
                user_id: id,
                user_name: name,
                link: format!("/web/#/claim?token={token}"),
                qr: engine_auth::invite::qr_payload(&token),
                token,
                expires_at: inv.expires_at,
            });
        }
        Ok(out)
    })
    .await?;
    Ok(Json(CreatedList { invites: out }))
}

/// A link from the URL; a value that cannot be a secret is the same 404 as an unknown one.
#[derive(Deserialize)]
struct Token(String);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    user_name: String,
    expires_at: i64,
}

fn gone() -> Response {
    let body = swiftly_proto::v1::ErrorBody {
        code: "invite_gone".into(),
        message: crate::error::sentence("invite_gone")
            .unwrap_or_default()
            .into(),
        request_id: current_request_id(),
        number: crate::error_numbers::number("invite_gone", "").map(Into::into),
        number_page: None,
    };
    (StatusCode::GONE, Json(body)).into_response()
}

fn shown(r: Result<InviteInfo, InviteError>) -> Response {
    match r {
        Ok(i) => Json(Shown {
            user_name: i.user_name,
            expires_at: i.expires_at,
        })
        .into_response(),
        Err(InviteError::Gone) => gone(),
        Err(InviteError::Engine(e)) => ApiError(e).into_response(),
    }
}

async fn info(State(st): State<V1State>, V1Path(t): V1Path<Token>) -> Result<Response, ApiError> {
    let r = blocking(&st.core, move |c| Ok(c.invite_info(&t.0))).await?;
    Ok(shown(r))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaimBody {
    password: String,
    /// With a `deviceId` the claim also signs the device in (the optional fields of
    /// `LoginRequest`) and answers the `LoginResponse`; without one the plain `{userName, expiresAt}`.
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    client: Option<String>,
    #[serde(default)]
    client_version: Option<String>,
}

async fn claim(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    V1Path(t): V1Path<Token>,
    V1Json(b): V1Json<ClaimBody>,
) -> Result<Response, ApiError> {
    let password = b.password;
    let pw = password.clone();
    let r = blocking(&st.core, move |c| Ok(c.claim_invite(&t.0, &pw))).await?;
    let Some(device_id) = b.device_id else {
        return Ok(shown(r));
    };
    let info = match r {
        Ok(i) => i,
        Err(_) => return Ok(shown(r)),
    };
    // The same walls as `POST /auth/login` (rate limit, lock, remote access, device rules).
    let client = ClientAuth {
        client: b.client.unwrap_or_else(|| "Swiftly".into()),
        device: b.device_name.unwrap_or_else(|| "Unknown device".into()),
        device_id,
        version: b.client_version.unwrap_or_default(),
        token: None,
    };
    let (ip, local) = (peer.key, peer.local);
    let ok = blocking(&st.core, move |c| {
        c.login(LoginRequest {
            username: info.user_name,
            password: Some(RedactedString::new(password)),
            client,
            ip,
            local,
        })
    })
    .await?;
    Ok(Json(crate::handlers::login_response(&st, ok)).into_response())
}
