//! `GET|PATCH /admin/music-loudness`: the switch of the loudness night job (on by default). Admin
//! only. It is about the own music, so it is there without `SWIFTLY_MUSIC` too.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/music-loudness",
        &["GET", "PATCH"],
        axum::routing::get(show)
            .patch(patch)
            .layer(DefaultBodyLimit::max(1024)),
    )]
}

async fn show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let on = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        Ok(c.music_loudness_enabled())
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
    let on = blocking(&st.core, move |c| c.set_music_loudness(&s, b.enabled)).await?;
    Ok(Json(json!({"enabled": on})))
}
