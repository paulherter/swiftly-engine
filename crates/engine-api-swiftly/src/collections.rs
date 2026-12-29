//! Collection editing for administrators (COLL-1): `POST /admin/collections`,
//! `PATCH/DELETE /admin/collections/{id}`, `POST /admin/collections/{id}/items` (add) and
//! `POST /admin/collections/{id}/items/remove`. Reading a collection stays `GET /items?collection=`.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{patch, post};
use engine_domain::Id;
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(1024 * 1024);
    vec![
        ("/admin/collections", &["POST"], post(create).layer(small)),
        (
            "/admin/collections/{id}",
            &["PATCH", "DELETE"],
            patch(rename).delete(remove).layer(small),
        ),
        (
            "/admin/collections/{id}/items",
            &["POST"],
            post(add).layer(small),
        ),
        (
            "/admin/collections/{id}/items/remove",
            &["POST"],
            post(take_out).layer(small),
        ),
    ]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    name: String,
    #[serde(default)]
    item_ids: Vec<Id>,
}

#[derive(Serialize)]
struct Created {
    id: Id,
}

async fn create(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<CreateBody>,
) -> Result<(StatusCode, Json<Created>), ApiError> {
    let s = a.session;
    let id = blocking(&st.core, move |c| {
        c.create_collection(&s, &b.name, &b.item_ids)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

#[derive(Deserialize)]
struct RenameBody {
    name: String,
}

async fn rename(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<RenameBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.rename_collection(&s, id, &b.name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_collection(&s, id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdsBody {
    item_ids: Vec<Id>,
}

#[derive(Serialize)]
struct Added {
    added: u32,
}

#[derive(Serialize)]
struct Removed {
    removed: u32,
}

async fn add(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<IdsBody>,
) -> Result<Json<Added>, ApiError> {
    let s = a.session;
    let added = blocking(&st.core, move |c| c.add_to_collection(&s, id, &b.item_ids)).await?;
    Ok(Json(Added { added }))
}

async fn take_out(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<IdsBody>,
) -> Result<Json<Removed>, ApiError> {
    let s = a.session;
    let removed = blocking(&st.core, move |c| {
        c.remove_from_collection(&s, id, &b.item_ids)
    })
    .await?;
    Ok(Json(Removed { removed }))
}
