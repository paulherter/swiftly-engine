//! Jellyfin `Collections` routes (COLL-1), answered the way Jellyfin 10.11's CollectionController
//! does: create returns `{Id}` (name, ids, optional parentId from the query), add and remove
//! answer 204 with `ids` from the query. Adding a title that is already in the box set is a
//! no-op; removing one that is not in it is too. Only administrators may edit.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde_json::{Value, json};

use crate::ci::PId;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/collections", &["POST"], post(create)),
        (
            "/collections/{id}/items",
            &["POST", "DELETE"],
            post(add).delete(remove),
        ),
    ]
}

/// `POST /Collections?name=..&ids=..`.
async fn create(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let name = a
        .query
        .get("name")
        .map(str::to_owned)
        .ok_or_else(|| bad_request("name is required"))?;
    let ids = a.query.ids("ids")?;
    let s = a.session;
    let id = blocking(&st.core, move |c| c.create_collection(&s, &name, &ids)).await?;
    Ok(Json(json!({ "Id": id })))
}

/// `POST /Collections/{id}/Items?ids=..`.
async fn add(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let ids = a.query.ids("ids")?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.add_to_collection(&s, id, &ids).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /Collections/{id}/Items?ids=..`.
async fn remove(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let ids = a.query.ids("ids")?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remove_from_collection(&s, id, &ids).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
