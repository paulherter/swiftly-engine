//! `GET|PATCH|DELETE /admin/play-history`: the server switch for the play history that feeds the
//! yearly Replay (setting `stats.play_history`, default on), and the explicit wipe. Admin only.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/play-history",
        &["GET", "PATCH", "DELETE"],
        axum::routing::get(show)
            .patch(patch)
            .delete(wipe)
            .layer(DefaultBodyLimit::max(1024)),
    )]
}

async fn show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let on = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        Ok(c.play_history_on())
    })
    .await?;
    Ok(Json(json!({"enabled": on})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    enabled: bool,
}

async fn patch(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.set_play_history(&s, b.enabled)).await?;
    Ok(Json(json!({"enabled": b.enabled})))
}

async fn wipe(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let n = blocking(&st.core, move |c| c.clear_play_history(&s)).await?;
    Ok(Json(json!({"deleted": n})))
}
