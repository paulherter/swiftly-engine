//! The outside part of the watchlist and its auto-request (Seerr parity): `GET
//! /requests/watchlist`, `PUT|DELETE /requests/watchlist/{kind}/{id}`, `GET|PUT /requests/auto`
//! (the user's own switch) and `GET|PUT /admin/request-options` (what a show request may hold).
//! Every rule lives in `engine_requests::Requests`. The routes sit under `/requests`, so they
//! vanish together with the requests, and they answer only while Swiftly Wish holds the requests.

use axum::Json;
use axum::extract::{Extension, State};
use axum::routing::{get, put};
use engine_core::requests_switch::RequestBackend;
use engine_domain::EngineError;
use engine_domain::requests::{RequestKind, RequestOptions};
use engine_requests::{AutoOutcome, Requests};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::requests::{actor, backend, request_json};
use crate::{Entry, V1State};

type Svc = Extension<Requests>;
type Seerr = Option<Extension<std::sync::Arc<engine_api_seerr::Upstream>>>;
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(1024);
    vec![
        ("/requests/watchlist", &["GET"], get(list)),
        (
            "/requests/watchlist/{kind}/{id}",
            &["PUT", "DELETE"],
            put(add).delete(remove),
        ),
        (
            "/requests/auto",
            &["GET", "PUT"],
            get(auto_show).put(auto_set).layer(small),
        ),
        (
            "/admin/request-options",
            &["GET", "PUT"],
            get(options).put(set_options).layer(small),
        ),
    ]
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

/// The built-in service holds the watchlist; with a Seerr behind the requests these answer "not found".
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

async fn list(State(st): State<V1State>, a: Authed, svc: Svc, seerr: Seerr) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let policy = a.session.user.policy.clone();
    let (core, session) = (st.core.clone(), a.session.clone());
    let rows = blk(&svc.0, move |s| {
        let mut rows = s.watchlist_within(&who, &policy)?;
        for w in &mut rows {
            let Some(id) = w.item_id.as_deref().and_then(|id| id.parse().ok()) else {
                continue;
            };
            // It came: from now on it is marked like every title of the library. This one answer still names it, so that a
            // page that is open knows. One that is closed to the person is not here for them.
            match core.set_favorite(&session, id, true) {
                Ok(_) => match s.watchlist_remove(&who, w.kind, w.tmdb_id) {
                    Ok(()) | Err(EngineError::NotFound) => {}
                    Err(e) => return Err(e),
                },
                Err(EngineError::NotFound | EngineError::Forbidden) => w.not_here(),
                Err(e) => return Err(e),
            }
        }
        Ok(rows)
    })
    .await?;
    Ok(Json(json!({ "titles": rows })))
}

/// What the add answers about the request the watchlist may make: `off`, `requested` (with the
/// request), `blocked`, `limit` or `failed`.
fn auto_json(o: &AutoOutcome) -> Value {
    match o {
        AutoOutcome::Off => json!({"result": "off"}),
        AutoOutcome::Requested(r) => json!({"result": "requested", "request": request_json(r)}),
        AutoOutcome::Blocked => json!({"result": "blocked"}),
        AutoOutcome::Limit(m) => {
            json!({"result": "limit", "message": (!m.is_empty()).then_some(m)})
        }
        AutoOutcome::Busy => json!({"result": "busy"}),
        AutoOutcome::Failed => json!({"result": "failed"}),
    }
}

#[derive(Deserialize)]
struct Key {
    kind: RequestKind,
    id: i64,
}

async fn add(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(k): V1Path<Key>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    if k.id <= 0 {
        return Err(ApiError(EngineError::invalid("id", "not valid")));
    }
    // The same age rule as the detail route.
    let allowed = svc
        .0
        .allowed_flags(&a.session.user.policy, &[(k.kind, k.id)])
        .await;
    if allowed != [true] {
        return Err(ApiError(EngineError::NotFound));
    }
    crate::requests::not_closed(&st, &a, &svc.0, (k.kind, k.id)).await?;
    let r = svc.0.watchlist_add(&actor(&a), k.kind, k.id).await?;
    Ok(Json(json!({
        "kind": r.title.kind,
        "tmdbId": r.title.tmdb_id,
        "title": r.title.title,
        "added": r.added,
        "auto": auto_json(&r.auto),
    })))
}

async fn remove(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(k): V1Path<Key>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    blk(&svc.0, move |s| s.watchlist_remove(&who, k.kind, k.id)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn auto_show(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.auto_request_view(&who)).await?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AutoBody {
    enabled: bool,
}

async fn auto_set(a: Authed, svc: Svc, V1Json(b): V1Json<AutoBody>) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.set_auto_request(&who, b.enabled)).await?)
}

async fn options(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.request_options_view(&who)).await?)
}

async fn set_options(a: Authed, svc: Svc, V1Json(b): V1Json<RequestOptions>) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.set_request_options(&who, b)).await?;
    ok(&b)
}
