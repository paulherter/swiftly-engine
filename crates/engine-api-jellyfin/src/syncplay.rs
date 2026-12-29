//! `/SyncPlay/*` (watch together) is not part of the engine. Jellyfin apps still ask, so every
//! route answers a signed-in person the way Jellyfin answers one whose `SyncPlayAccess` is `None`:
//! 403. The user policy says `None` too (see `dto`), so the apps hide the button.

use axum::Json;
use axum::extract::State;
use axum::routing::{MethodRouter, get, post};
use engine_domain::EngineError;
use serde_json::Value;

use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, Entry};

/// What the user policy says for everybody.
pub(crate) const ACCESS: &str = "None";

pub(crate) fn routes() -> Vec<Entry> {
    let reading = ["/syncplay/list", "/syncplay/{id}"];
    let writing = [
        "/syncplay/new",
        "/syncplay/join",
        "/syncplay/leave",
        "/syncplay/setnewqueue",
        "/syncplay/setplaylistitem",
        "/syncplay/removefromplaylist",
        "/syncplay/moveplaylistitem",
        "/syncplay/queue",
        "/syncplay/unpause",
        "/syncplay/pause",
        "/syncplay/stop",
        "/syncplay/seek",
        "/syncplay/buffering",
        "/syncplay/ready",
        "/syncplay/setignorewait",
        "/syncplay/nextitem",
        "/syncplay/previousitem",
        "/syncplay/setrepeatmode",
        "/syncplay/setshufflemode",
        "/syncplay/ping",
    ];
    let mut v: Vec<Entry> = vec![("/getutctime", &["GET"], get(utc_time))];
    let (g, p): (MethodRouter<AppState>, MethodRouter<AppState>) = (get(refused), post(refused));
    v.extend(reading.map(|path| -> Entry { (path, &["GET"], g.clone()) }));
    v.extend(writing.map(|path| -> Entry { (path, &["POST"], p.clone()) }));
    v
}

/// 401 without a sign-in (the extractor), else 403.
async fn refused(_a: Authed) -> ApiError {
    EngineError::Forbidden.into()
}

/// `GET /GetUtcTime`: clients measure their clock offset with it (Jellyfin `TimeSyncController`).
/// Anonymous as in Jellyfin: apps ask before they sign in, and it tells nothing but the time.
async fn utc_time(State(st): State<AppState>) -> Json<Value> {
    let received = st.core.now();
    Json(serde_json::json!({
        "RequestReceptionTime": swiftly_proto::time::format_unix_ms(received),
        "ResponseTransmissionTime": swiftly_proto::time::format_unix_ms(st.core.now().max(received)),
    }))
}
