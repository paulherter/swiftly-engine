//! Removing media of a request (Seerr parity): `POST /requests/{id}/delete-files` (admin) and the
//! optional "delete after watching" rule: `GET|PUT /admin/request-cleanup` and the dry list
//! `GET /admin/request-cleanup/due`. What `engine_requests::Released` keeps shut is refused: the rule's routes answer 404 like a
//! route that does not exist, and a delete with files says so in a sentence. Every rule lives in `engine_requests::Requests`. They answer
//! only while Swiftly Wish holds the requests (a Seerr behind them does its own deleting).

use axum::Json;
use axum::extract::{Extension, FromRequestParts, State};
use axum::http::request::Parts;
use axum::routing::{get, post};
use engine_core::requests_switch::RequestBackend;
use engine_domain::EngineError;
use engine_domain::requests::CleanupRules;
use engine_requests::Requests;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::requests::{RawId, actor, backend, local_id};
use crate::{Entry, V1State};

type Svc = Extension<Requests>;
type Seerr = Option<Extension<std::sync::Arc<engine_api_seerr::Upstream>>>;
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(1024);
    vec![
        (
            "/requests/{id}/delete-files",
            &["POST"],
            post(delete_files).layer(small),
        ),
        (
            "/admin/request-cleanup",
            &["GET", "PUT"],
            get(rules).put(set_rules).layer(small),
        ),
        ("/admin/request-cleanup/due", &["GET"], get(due)),
    ]
}

/// The use cases, on the rule's routes only while the rule is released. Read before the body: a locked rule has no opinion on it.
struct Rule(Requests);

impl<S: Send + Sync> FromRequestParts<S> for Rule {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        parts
            .extensions
            .get::<Requests>()
            .filter(|r| r.released().after_watching)
            .cloned()
            .map(Rule)
            .ok_or(ApiError(EngineError::NotFound))
    }
}

async fn builtin(st: &V1State, svc: &Requests, seerr: &Seerr) -> Result<(), ApiError> {
    if backend(st, svc, seerr.is_some()).await == RequestBackend::BuiltIn {
        Ok(())
    } else {
        Err(ApiError(EngineError::NotFound))
    }
}

fn ok<T: serde::Serialize>(v: &T) -> Out {
    Ok(Json(
        serde_json::to_value(v).map_err(|e| ApiError(EngineError::Io(e.to_string())))?,
    ))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteBody {
    /// Shows only: drop just these seasons and keep the request.
    seasons: Option<Vec<u32>>,
}

/// `POST /requests/{id}/delete-files`: the admin deletes the request with the files that came through it (Radarr or Sonarr
/// delete them one by one, then they leave the library). With `seasons` only those seasons go. `deleted` tells whether a file
/// went, `kept` how many files stay because they are not surely the request's own, `requestRemoved` whether the request is gone.
async fn delete_files(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    body: axum::body::Bytes,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let (who, id) = (actor(&a), local_id(&id)?);
    let b: DeleteBody = if body.iter().all(u8::is_ascii_whitespace) {
        DeleteBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError(EngineError::invalid("body", "the seasons are not valid")))?
    };
    let seasons = b.seasons;
    let done = svc.0.delete_with_files(&who, id, seasons).await?;
    Ok(Json(
        json!({"deleted": done.files, "kept": done.kept, "requestRemoved": done.request}),
    ))
}

async fn blk<T: Send + 'static>(
    svc: &Requests,
    f: impl FnOnce(&Requests) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let svc = svc.clone();
    tokio::task::spawn_blocking(move || f(&svc))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

async fn rules(State(st): State<V1State>, a: Authed, svc: Rule, seerr: Seerr) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.cleanup_rules_view(&who)).await?)
}

async fn set_rules(
    State(st): State<V1State>,
    a: Authed,
    svc: Rule,
    seerr: Seerr,
    V1Json(b): V1Json<CleanupRules>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.set_cleanup_rules(&who, b)).await?)
}

async fn due(State(st): State<V1State>, a: Authed, svc: Rule, seerr: Seerr) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let rows = blk(&svc.0, move |s| s.cleanup_due(&who)).await?;
    Ok(Json(json!({ "titles": rows })))
}
