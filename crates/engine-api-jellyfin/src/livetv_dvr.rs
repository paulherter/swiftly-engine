//! Jellyfin `LiveTv` recording routes (`Timers`, `SeriesTimers`, `Recordings`). The engine does not
//! record: watching Live TV stays, recording was removed. A client that asks still gets what
//! Jellyfin answers for a server without a recording service: empty lists, the plain defaults, and
//! 404 for one timer or recording by id and for every write. Timers and series timers keep
//! Jellyfin's right check (administrator or the recording right, else 403), so a person without it
//! learns nothing more than before.

use axum::Json;
use axum::extract::State;
use axum::routing::get;
use engine_domain::EngineError;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, Entry};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/livetv/timers",
            &["GET", "POST"],
            get(managed_empty).post(managed_gone),
        ),
        ("/livetv/timers/defaults", &["GET"], get(defaults)),
        (
            "/livetv/timers/{id}",
            &["GET", "POST", "DELETE"],
            get(managed_gone).post(managed_gone).delete(managed_gone),
        ),
        (
            "/livetv/seriestimers",
            &["GET", "POST"],
            get(managed_empty).post(managed_gone),
        ),
        (
            "/livetv/seriestimers/{id}",
            &["GET", "POST", "DELETE"],
            get(managed_gone).post(managed_gone).delete(managed_gone),
        ),
        ("/livetv/recordings", &["GET"], get(empty)),
        (
            "/livetv/recordings/{id}",
            &["GET", "DELETE"],
            get(gone).delete(gone),
        ),
        ("/livetv/recordings/folders", &["GET"], get(empty)),
        ("/livetv/recordings/groups", &["GET"], get(empty)),
        ("/livetv/recordings/series", &["GET"], get(empty)),
    ]
}

async fn empty(_a: Authed) -> Json<Value> {
    Json(json!({"TotalRecordCount": 0, "StartIndex": 0, "Items": []}))
}

async fn gone(_a: Authed) -> ApiError {
    ApiError(EngineError::NotFound)
}

/// Jellyfin's `LiveTvManagement` policy: an administrator or a person who holds the right.
fn may_manage(a: &Authed) -> Result<(), ApiError> {
    if a.session.is_admin() || a.session.user.policy.enable_live_tv_management {
        Ok(())
    } else {
        Err(ApiError(EngineError::Forbidden))
    }
}

async fn managed_empty(a: Authed) -> Result<Json<Value>, ApiError> {
    may_manage(&a)?;
    Ok(empty(a).await)
}

async fn managed_gone(a: Authed) -> ApiError {
    match may_manage(&a) {
        Err(e) => e,
        Ok(()) => gone(a).await,
    }
}

/// `Timers/Defaults`: the padding a new timer would start with (none, nothing records).
async fn defaults(State(st): State<AppState>, _a: Authed) -> Json<Value> {
    Json(json!({
        "Type": "SeriesTimer",
        "ServerId": st.core.config().server_id,
        "ServiceName": "Swiftly",
        "PrePaddingSeconds": 0,
        "PostPaddingSeconds": 0,
        "IsPrePaddingRequired": false,
        "IsPostPaddingRequired": false,
        "Priority": 0,
        "KeepUntil": "UntilDeleted",
        "KeepUpTo": 0,
        "RecordAnyChannel": false,
        "RecordAnyTime": true,
        "RecordNewOnly": true,
        "SkipEpisodesInLibrary": false,
        "Days": [],
    }))
}
