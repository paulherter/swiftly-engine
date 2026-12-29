//! Live TV admin, HDHomeRun (LIVE-7): find tuners in the network. Adding one is the usual
//! `POST /admin/livetv/tuners` with the `source` this route returns (`hdhomerun:<host>`).

use axum::Json;
use axum::extract::State;
use axum::routing::get;
use engine_domain::EngineError;
use engine_livetv::hdhomerun;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

use crate::error::ApiError;
use crate::extract::{Authed, V1Query};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![("/admin/livetv/hdhomerun/discover", &["GET"], get(discover))]
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverQuery {
    /// Ask this address instead of searching the network (a tuner in another subnet).
    address: Option<String>,
}

fn device_json(f: &hdhomerun::Found) -> Value {
    json!({
        "id": f.device.device_id, "name": f.device.friendly_name, "model": f.device.model_number,
        "address": f.base.host_str(), "source": hdhomerun::source_of(&f.base),
        "tunerCount": f.device.tuner_count,
    })
}

/// `GET /admin/livetv/hdhomerun/discover[?address=]`: the tuners found by broadcast (about two
/// seconds), or the one at `address`. Each has the `source` to add it with.
async fn discover(
    State(st): State<V1State>,
    a: Authed,
    V1Query(q): V1Query<DiscoverQuery>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let found = match q.address.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(text) => {
            let base = hdhomerun::parse_address(text)
                .map_err(|m| ApiError(EngineError::invalid("address", &m)))?;
            let device = hdhomerun::device_info(&base)
                .await
                .map_err(|m| ApiError(EngineError::invalid("address", &m)))?;
            vec![hdhomerun::Found { base, device }]
        }
        None => hdhomerun::discover(hdhomerun::broadcast_target(), Duration::from_secs(2), None)
            .await
            .map_err(|_| ApiError(EngineError::Io("search".into())))?,
    };
    Ok(Json(
        json!({"devices": found.iter().map(device_json).collect::<Vec<_>>()}),
    ))
}
