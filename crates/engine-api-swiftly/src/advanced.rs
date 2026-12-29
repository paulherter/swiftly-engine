//! The hidden "Advanced" switch of the beta: `GET|PUT /admin/advanced`, and the gate that makes the
//! routes of a hidden feature answer 404 (see `engine_core::advanced`).

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use engine_core::advanced::Feature;
use engine_domain::EngineError;
use engine_requests::Requests;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/advanced",
        &["GET", "PUT"],
        axum::routing::get(show)
            .put(set)
            .layer(DefaultBodyLimit::max(1024)),
    )]
}

/// The feature a path (relative to the mount) belongs to, `None` for everything that is always there.
pub(crate) fn feature_of(path: &str) -> Option<Feature> {
    let under =
        |base: &str| path == base || path.strip_prefix(base).is_some_and(|r| r.starts_with('/'));
    let any = |bases: &[&str]| bases.iter().any(|b| under(b));
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    Some(if any(&["/me/scrobbling", "/admin/scrobbling"]) {
        Feature::Scrobbling
    } else if under("/admin/optimized") {
        Feature::Optimized
    } else if under("/books") {
        Feature::Books
    } else if under("/admin/livetv/presets") {
        Feature::ChannelPacks
    } else if under("/admin/request-cleanup")
        || matches!(seg.as_slice(), ["requests", _, "delete-files"])
    {
        Feature::WishCleanup
    } else if any(&["/admin/request-overrides", "/requests/auto"]) {
        Feature::WishOverrides
    } else if any(&["/admin/hooks/inbound", "/admin/hooks/scheduled"]) {
        Feature::Hooks
    } else {
        return None;
    })
}

/// Layered on every route: a hidden feature's route does not exist (404, the same body as an
/// unknown path).
pub(crate) async fn gate(State(st): State<V1State>, req: Request, next: Next) -> Response {
    if let Some(f) = feature_of(req.uri().path()) {
        match blocking(&st.core, move |c| Ok(c.feature_on(f))).await {
            Ok(true) => {}
            Ok(false) => return ApiError(EngineError::NotFound).into_response(),
            Err(e) => return e.into_response(),
        }
    }
    next.run(req).await
}

type Svc = Option<Extension<Requests>>;

/// The hidden features that are on and that this version has: `wish-cleanup` is offered only once deleting with files is released.
pub(crate) fn offered(c: &engine_core::Core, svc: &Svc) -> Vec<Feature> {
    let files = svc.as_ref().is_some_and(|s| s.released().with_files);
    let mut on = c.features_on();
    on.retain(|f| *f != Feature::WishCleanup || files);
    on
}

fn view(c: &engine_core::Core, svc: &Svc) -> Value {
    json!({
        "enabled": c.advanced_on(),
        "features": offered(c, svc).iter().map(|f| f.name()).collect::<Vec<_>>(),
    })
}

async fn show(State(st): State<V1State>, a: Authed, svc: Svc) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            c.require_admin(&s)?;
            Ok(view(c, &svc))
        })
        .await?,
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body {
    enabled: bool,
}

async fn set(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    V1Json(b): V1Json<Body>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| {
            c.set_advanced(&s, b.enabled)?;
            Ok(view(c, &svc))
        })
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_map_to_their_feature() {
        assert_eq!(feature_of("/auth/oidc/start"), None);
        assert_eq!(
            feature_of("/admin/livetv/presets/x"),
            Some(Feature::ChannelPacks)
        );
        assert_eq!(feature_of("/livetv/channels/abc"), None);
        assert_eq!(
            feature_of("/requests/abc/delete-files"),
            Some(Feature::WishCleanup)
        );
        assert_eq!(feature_of("/requests/abc"), None);
        assert_eq!(feature_of("/books/1/play"), Some(Feature::Books));
        assert_eq!(feature_of("/bookshelf"), None);
        assert_eq!(feature_of("/admin/hooks"), None);
        assert_eq!(feature_of("/admin/advanced"), None);
    }
}
