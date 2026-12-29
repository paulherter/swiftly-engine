//! `GET|PUT /admin/hooks`, `POST /admin/hooks/rotate`: the address a Radarr, Sonarr or Lidarr
//! calls when a download is imported, and the path map between their folders and ours.
//! The hook routes themselves (`/hooks/{app}/{secret}`) live in the server crate: they have
//! no sign-in, the secret in the address is the key.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use engine_domain::EngineError;
use serde::Deserialize;
use serde_json::Value;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

/// What the server provides: the secret, the address parts and the saved path map.
pub trait ArrHooks: Send + Sync {
    /// `{ "urls": {radarr, sonarr, lidarr}, "pathMaps": [{from, to}] }`; the paths are relative
    /// to the server's own address.
    fn show(&self) -> engine_domain::Result<Value>;
    /// Replaces the path map (already checked for shape).
    fn set_path_maps(&self, maps: Vec<(String, String)>) -> engine_domain::Result<Value>;
    /// Makes a new secret; the old addresses stop working.
    fn rotate(&self) -> engine_domain::Result<Value>;
}

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/hooks",
            &["GET", "PUT"],
            axum::routing::get(show)
                .put(put_maps)
                .layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/admin/hooks/rotate",
            &["POST"],
            axum::routing::post(rotate),
        ),
    ]
}

type Svc = Option<Extension<Arc<dyn ArrHooks>>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapsBody {
    path_maps: Vec<MapRow>,
}

#[derive(Deserialize)]
pub struct MapRow {
    from: String,
    to: String,
}

fn invalid(message: &'static str) -> ApiError {
    ApiError(EngineError::invalid("pathMaps", message))
}

fn check(maps: Vec<MapRow>) -> Result<Vec<(String, String)>, ApiError> {
    if maps.len() > 32 {
        return Err(invalid("too many"));
    }
    let mut out = Vec::new();
    for m in maps {
        for p in [&m.from, &m.to] {
            let path = std::path::Path::new(p);
            if p.len() > 4096
                || p.contains('\0')
                || !path.is_absolute()
                || p.split('/').any(|s| s == ".." || s == ".")
            {
                return Err(invalid("use absolute folders without . or .."));
            }
        }
        out.push((m.from, m.to));
    }
    Ok(out)
}

async fn run<T: Send + 'static>(
    a: Authed,
    st: &V1State,
    svc: Svc,
    f: impl FnOnce(Arc<dyn ArrHooks>) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    blocking(&st.core, move |_| f(svc)).await
}

pub async fn show(a: Authed, State(st): State<V1State>, svc: Svc) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, |s| s.show()).await?))
}

pub async fn put_maps(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
    V1Json(b): V1Json<MapsBody>,
) -> Result<Json<Value>, ApiError> {
    let maps = check(b.path_maps)?;
    Ok(Json(
        run(a, &st, svc, move |s| s.set_path_maps(maps)).await?,
    ))
}

pub async fn rotate(
    a: Authed,
    State(st): State<V1State>,
    svc: Svc,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(run(a, &st, svc, |s| s.rotate()).await?))
}
