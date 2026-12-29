//! `GET|PATCH /admin/resume-from`: from where a film or an episode stands under "Continue watching" (setting
//! `playback.resume_from`, default 5 % as in Jellyfin). Admin only; every app and the browser follow it at once.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use engine_core::ResumeFrom;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/resume-from",
        &["GET", "PATCH"],
        axum::routing::get(show)
            .patch(patch)
            .layer(DefaultBodyLimit::max(1024)),
    )]
}

fn answer(from: &str) -> Json<Value> {
    Json(json!({"from": from, "choices": ResumeFrom::NAMES}))
}

async fn show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let from = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        Ok(c.resume_from_name())
    })
    .await?;
    Ok(answer(&from))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    from: String,
}

async fn patch(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let from = b.from.clone();
    blocking(&st.core, move |c| c.set_resume_from(&s, &from)).await?;
    Ok(answer(&b.from))
}
