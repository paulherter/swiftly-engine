//! Proxy mode routes: sign-in and `auth/me` answer from the engine session, everything else goes
//! to the real Seerr as the signed-in user's mapped account.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};

use crate::SeerrState;
use crate::handlers::{self as h, Authed};
use crate::upstream::{Call, safe_path};

pub fn routes() -> Router<SeerrState> {
    Router::new()
        .route("/auth/jellyfin", post(h::login_jellyfin))
        .route("/auth/local", post(h::login_local))
        .route("/auth/me", get(h::me))
        .route("/auth/logout", post(h::logout))
        // The engine answers for itself: the player asks this before anything else.
        .route("/status", get(h::status))
        .route("/settings/public", get(public_settings))
        .fallback(forward)
}

fn plain(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(serde_json::json!({"status": status.as_u16(), "message": message})),
    )
        .into_response()
}

fn call_of(req: Request) -> Option<Call> {
    let (parts, body) = req.into_parts();
    let pq = parts.uri.path_and_query().map(|p| p.as_str().to_owned())?;
    safe_path(&pq).then_some(Call {
        method: parts.method,
        path_and_query: pq,
        headers: parts.headers,
        body,
    })
}

/// The one anonymous route: the public settings, sent without any credentials.
async fn public_settings(State(st): State<SeerrState>, req: Request) -> Response {
    let (Some(up), Some(call)) = (st.up(), call_of(req)) else {
        return plain(StatusCode::NOT_FOUND, "Not found.");
    };
    up.forward(call, None).await
}

async fn forward(State(st): State<SeerrState>, a: Authed, req: Request) -> Response {
    let Some(up) = st.up() else {
        return plain(StatusCode::NOT_FOUND, "Not found.");
    };
    // The auth routes belong to the engine; whatever else sits under /auth/ is not for Seerr.
    let path = req.uri().path();
    if path == "/auth" || path.starts_with("/auth/") {
        return plain(StatusCode::NOT_FOUND, "Not found.");
    }
    let Some(call) = call_of(req) else {
        return plain(StatusCode::BAD_REQUEST, "Bad path.");
    };
    let (id, name) = (a.session.user.id, a.session.user.name.clone());
    let ids = match crate::handlers::user_ids(&st.core, id).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let seerr_id = match up.seerr_user(id, &name, &ids).await {
        Ok(n) => n,
        Err(e) => return e.into_response(),
    };
    // A user with an age limit gets only what the library rule lets through.
    let policy = &a.session.user.policy;
    if policy.limits_external_titles() {
        return crate::guard::forward(&up, policy, call, seerr_id).await;
    }
    up.forward(call, Some(seerr_id)).await
}
