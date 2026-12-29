//! Extension doors for administrators (plugin system option B, layer 1):
//! `GET|POST /admin/hooks/inbound`, `DELETE /admin/hooks/inbound/{id}` (an address other tools
//! call to start a fixed action) and `GET|POST /admin/hooks/scheduled`,
//! `DELETE /admin/hooks/scheduled/{id}`, `POST /admin/hooks/scheduled/{id}/run` (an outbound
//! webhook the server sends hourly or daily). The inbound call itself (`POST /hooks/{token}`,
//! no sign-in, the token is the key) lives in the server crate.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use engine_domain::{EngineError, Id};
use serde_json::Value;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

/// What the server provides. Every answer is the JSON the route returns as it is.
pub trait ExtHooks: Send + Sync {
    /// `{ "hooks": [{id, name, action, createdAt, lastUsedAt, lastResult}] }`; never a token.
    fn inbound_list(&self) -> engine_domain::Result<Value>;
    /// Makes a hook; the answer holds `token` and `url` once, never again. `action` is
    /// `{type: scan_all | scan_library | refresh_item, library?, item?}`.
    fn inbound_create(&self, name: &str, action: &Value) -> engine_domain::Result<Value>;
    fn inbound_delete(&self, id: Id) -> engine_domain::Result<()>;
    /// `{ "calls": [{id, name, url (masked), every, payload, lastRunAt, lastOk, lastMessage}] }`.
    fn scheduled_list(&self) -> engine_domain::Result<Value>;
    /// `every` is `hourly` or `daily`; `payload` an optional JSON object sent as `Payload`.
    fn scheduled_create(
        &self,
        name: &str,
        url: &str,
        every: &str,
        payload: Option<&Value>,
    ) -> engine_domain::Result<Value>;
    fn scheduled_delete(&self, id: Id) -> engine_domain::Result<()>;
    /// Sends the call now (blocking, at most about 15 s) and answers `{ok, message}`.
    fn scheduled_run(&self, id: Id) -> engine_domain::Result<Value>;
}

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/hooks/inbound",
            &["GET", "POST"],
            axum::routing::get(inbound_list)
                .post(inbound_create)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/admin/hooks/inbound/{id}",
            &["DELETE"],
            axum::routing::delete(inbound_delete),
        ),
        (
            "/admin/hooks/scheduled",
            &["GET", "POST"],
            axum::routing::get(scheduled_list)
                .post(scheduled_create)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        ),
        (
            "/admin/hooks/scheduled/{id}",
            &["DELETE"],
            axum::routing::delete(scheduled_delete),
        ),
        (
            "/admin/hooks/scheduled/{id}/run",
            &["POST"],
            axum::routing::post(scheduled_run),
        ),
    ]
}

type Svc = Option<Extension<Arc<dyn ExtHooks>>>;

async fn run<T: Send + 'static>(
    a: Authed,
    st: &V1State,
    svc: Svc,
    f: impl FnOnce(Arc<dyn ExtHooks>) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    blocking(&st.core, move |_| f(svc)).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewInbound {
    name: String,
    action: Value,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewScheduled {
    name: String,
    url: String,
    every: String,
    #[serde(default)]
    payload: Option<Value>,
}

async fn inbound_list(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, |s| s.inbound_list()).await?))
}

async fn inbound_create(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<NewInbound>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        run(a, &st, svc, move |s| s.inbound_create(&b.name, &b.action)).await?,
    ))
}

async fn inbound_delete(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    run(a, &st, svc, move |s| s.inbound_delete(id)).await?;
    Ok(Json(serde_json::json!({"deleted": true})))
}

async fn scheduled_list(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, |s| s.scheduled_list()).await?))
}

async fn scheduled_create(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<NewScheduled>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        run(a, &st, svc, move |s| {
            s.scheduled_create(&b.name, &b.url, &b.every, b.payload.as_ref())
        })
        .await?,
    ))
}

async fn scheduled_delete(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    run(a, &st, svc, move |s| s.scheduled_delete(id)).await?;
    Ok(Json(serde_json::json!({"deleted": true})))
}

async fn scheduled_run(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, move |s| s.scheduled_run(id)).await?))
}
