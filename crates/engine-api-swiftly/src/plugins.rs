//! Plugins (`docs/plugins.md`), administrators only: `GET /admin/plugins`, `GET /admin/plugins/catalog` (what the sources
//! offer), `POST /admin/plugins/sources` and `DELETE /admin/plugins/sources/{id}`, `POST /admin/plugins/check` (get a plugin
//! from its source and look at it), `POST /admin/plugins` (yes to exactly the file that was checked),
//! `PATCH|DELETE /admin/plugins/{id}`. A file can not be sent in.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Query, State};
use engine_domain::EngineError;
use serde_json::{Map, Value};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

/// What the server provides. Every answer is the JSON the route returns as it is; no secret is in one.
pub trait PluginHost: Send + Sync {
    /// `{plugins: [...]}`.
    fn list(&self) -> engine_domain::Result<Value>;
    /// `{sources: [{id, name, address, own, error, plugins}]}`. `fresh`: ask the sources even when they were asked a moment ago.
    fn catalog(&self, fresh: bool) -> engine_domain::Result<Value>;
    fn add_source(&self, address: &str) -> engine_domain::Result<Value>;
    fn remove_source(&self, id: &str) -> engine_domain::Result<()>;
    /// What the plugin is and asks for, with `ticket` and `sha256`. Nothing is installed.
    fn check(&self, source: &str, plugin: &str) -> engine_domain::Result<Value>;
    fn install(&self, ticket: &str, sha256: &str) -> engine_domain::Result<Value>;
    fn update(
        &self,
        plugin: &str,
        enabled: Option<bool>,
        settings: Map<String, Value>,
    ) -> engine_domain::Result<Value>;
    fn remove(&self, plugin: &str) -> engine_domain::Result<()>;
}

pub(crate) fn routes() -> Vec<Entry> {
    let small = || DefaultBodyLimit::max(64 * 1024);
    vec![
        (
            "/admin/plugins",
            &["GET", "POST"],
            axum::routing::get(list).post(install).layer(small()),
        ),
        (
            "/admin/plugins/check",
            &["POST"],
            axum::routing::post(check).layer(small()),
        ),
        (
            "/admin/plugins/catalog",
            &["GET"],
            axum::routing::get(catalog).layer(small()),
        ),
        (
            "/admin/plugins/sources",
            &["POST"],
            axum::routing::post(add_source).layer(small()),
        ),
        (
            "/admin/plugins/sources/{id}",
            &["DELETE"],
            axum::routing::delete(remove_source).layer(small()),
        ),
        (
            "/admin/plugins/{id}",
            &["PATCH", "DELETE"],
            axum::routing::patch(update).delete(remove).layer(small()),
        ),
    ]
}

type Svc = Option<Extension<Arc<dyn PluginHost>>>;

/// `noted`: the line of the activity log, for what changes something.
async fn run<T: Send + 'static>(
    a: Authed,
    st: &V1State,
    svc: Svc,
    noted: Option<String>,
    f: impl FnOnce(Arc<dyn PluginHost>) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let s = a.session;
    let Some(Extension(svc)) = svc else {
        blocking(&st.core, move |c| c.require_admin(&s)).await?;
        return Err(ApiError(EngineError::NotFound));
    };
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let done = f(svc)?;
        if let Some(what) = noted {
            c.note_plugin(&s, &what);
        }
        Ok(done)
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    source: String,
    plugin: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSource {
    address: String,
}

#[derive(serde::Deserialize)]
pub struct Fresh {
    #[serde(default)]
    fresh: bool,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    ticket: String,
    sha256: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    enabled: Option<bool>,
    #[serde(default)]
    settings: Map<String, Value>,
}

async fn list(a: Authed, State(st): State<V1State>, svc: Svc) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, None, |p| p.list()).await?))
}

async fn check(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<Check>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        run(a, &st, svc, None, move |p| p.check(&b.source, &b.plugin)).await?,
    ))
}

async fn catalog(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    Query(q): Query<Fresh>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        run(a, &st, svc, None, move |p| p.catalog(q.fresh)).await?,
    ))
}

async fn add_source(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<NewSource>,
) -> Result<Json<Value>, ApiError> {
    // The server and the path, never what may be a key.
    let shown = b.address.split(['?', '#']).next().unwrap_or_default();
    let noted = format!("source {}", shown.trim());
    Ok(Json(
        run(a, &st, svc, Some(noted), move |p| p.add_source(&b.address)).await?,
    ))
}

async fn remove_source(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<String>, // lint-security: allow SEC-26 only compared with the sources in the list, no file is touched
) -> Result<Json<Value>, ApiError> {
    let noted = format!("source {id} removed");
    run(a, &st, svc, Some(noted), move |p| p.remove_source(&id)).await?;
    Ok(Json(serde_json::json!({"deleted": true})))
}

async fn install(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<Install>,
) -> Result<Json<Value>, ApiError> {
    let noted = format!("installed, sha256 {}", b.sha256);
    Ok(Json(
        run(a, &st, svc, Some(noted), move |p| {
            p.install(&b.ticket, &b.sha256)
        })
        .await?,
    ))
}

async fn update(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<String>, // lint-security: allow SEC-26 only the id of an installed plugin is taken, before any file is touched
    V1Json(b): V1Json<Change>,
) -> Result<Json<Value>, ApiError> {
    let noted = match b.enabled {
        Some(true) => format!("{id} on"),
        Some(false) => format!("{id} off"),
        None => format!("{id} settings"),
    };
    Ok(Json(
        run(a, &st, svc, Some(noted), move |p| {
            p.update(&id, b.enabled, b.settings)
        })
        .await?,
    ))
}

async fn remove(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Path(id): V1Path<String>, // lint-security: allow SEC-26 only the id of an installed plugin is taken, before any file is touched
) -> Result<Json<Value>, ApiError> {
    let noted = format!("{id} removed");
    run(a, &st, svc, Some(noted), move |p| p.remove(&id)).await?;
    Ok(Json(serde_json::json!({"deleted": true})))
}
