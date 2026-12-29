//! Jellyfin `LiveTv` tuner-host routes (LIVE-7), the ones Jellyfin's own web client and Findroid
//! call to set up an HDHomeRun: `Tuners/Discover` (also spelt `Discvover`, as Jellyfin does),
//! `TunerHosts/Types`, `POST TunerHosts`, `DELETE TunerHosts?id=`. Administrators only.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use engine_domain::Id;
use engine_livetv::{Tuner, hdhomerun};
use serde_json::{Value, json};

use crate::ci::ci_json;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::handlers::admin_only;
use crate::{AppState, Entry, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/livetv/tuners/discover", &["GET"], get(discover)),
        ("/livetv/tuners/discvover", &["GET"], get(discover)),
        ("/livetv/tunerhosts/types", &["GET"], get(types)),
        ("/livetv/tunerhosts", &["POST"], post(add)),
        ("/livetv/tunerhosts", &["DELETE"], delete(remove)),
    ]
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// Jellyfin's `TunerHostInfo`.
fn host_info(id: Option<Id>, name: &str, url: &str, ty: &str, count: u32, device: &str) -> Value {
    json!({
        "Id": id, "Url": url, "Type": ty, "DeviceId": device, "FriendlyName": name,
        "ImportFavoritesOnly": false, "AllowHWTranscoding": false,
        "AllowFmp4TranscodingContainer": false, "AllowStreamSharing": true,
        "FallbackMaxStreamingBitrate": 30_000_000, "EnableStreamLooping": false,
        "Source": null, "TunerCount": count, "UserAgent": null, "IgnoreDts": true,
        "ReadAtNativeFramerate": false,
    })
}

fn tuner_info(t: &Tuner) -> Value {
    let (ty, url) = match hdhomerun::base_of(&t.source) {
        Some(b) => ("hdhomerun", b.as_str().trim_end_matches('/').to_owned()),
        None => ("m3u", engine_livetv::guard::mask_source(&t.source)),
    };
    host_info(Some(t.id), &t.name, &url, ty, 0, "")
}

/// `GET /LiveTv/Tuners/Discover?newDevicesOnly=`: devices found by broadcast.
async fn discover(State(st): State<AppState>, a: Authed) -> Result<Json<Value>, ApiError> {
    let new_only = a.query.bool("newdevicesonly").unwrap_or(false);
    let s = a.session;
    let known: Vec<String> = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        Ok(c.livetv_store()
            .and_then(|s| s.tuners())
            .map(|t| t.into_iter().map(|t| t.source).collect())
            .unwrap_or_default())
    })
    .await?;
    // No network or no answer is an empty list, never an error.
    let found = hdhomerun::discover(
        hdhomerun::broadcast_target(),
        Duration::from_millis(1500),
        None,
    )
    .await
    .unwrap_or_default();
    let out: Vec<Value> = found
        .iter()
        .filter(|f| !(new_only && known.contains(&hdhomerun::source_of(&f.base))))
        .map(|f| {
            let url = f.base.as_str().trim_end_matches('/');
            host_info(
                None,
                &f.device.friendly_name,
                url,
                "hdhomerun",
                f.device.tuner_count,
                &f.device.device_id,
            )
        })
        .collect();
    Ok(Json(Value::Array(out)))
}

/// `GET /LiveTv/TunerHosts/Types`.
async fn types(a: Authed) -> Result<Json<Value>, ApiError> {
    admin_only(&a)?;
    Ok(Json(json!([
        {"Name": "HD Homerun", "Value": "hdhomerun"},
        {"Name": "M3U Tuner", "Value": "m3u"},
    ])))
}

/// `POST /LiveTv/TunerHosts`: adds a tuner (`Type` `hdhomerun` with the device address in `Url`, or
/// `m3u` with a playlist address) and reads its channels in the background.
async fn add(State(st): State<AppState>, a: Authed, body: Bytes) -> Result<Json<Value>, ApiError> {
    let b: Value = ci_json(&body, &["Type", "Url", "FriendlyName", "Id"])?;
    let ty = b["Type"].as_str().unwrap_or("").to_ascii_lowercase();
    let url = b["Url"].as_str().unwrap_or("").trim().to_owned();
    let name = b["FriendlyName"].as_str().unwrap_or("").trim().to_owned();
    let s = a.session;
    let t = match ty.as_str() {
        "hdhomerun" => {
            let base = hdhomerun::parse_address(&url).map_err(|m| bad_request(&m))?;
            // The device names itself; a typed name wins.
            let device = hdhomerun::device_info(&base)
                .await
                .map_err(|m| bad_request(&m))?;
            let name = if name.is_empty() {
                device.friendly_name
            } else {
                name
            };
            let name = if name.is_empty() {
                "HDHomeRun".to_owned()
            } else {
                name
            };
            blocking(&st.core, move |c| {
                c.require_admin(&s)?;
                Ok(hdhomerun::add_tuner(c.livetv_store()?.as_ref(), &name, &base)?.0)
            })
            .await?
        }
        "m3u" => {
            let src = engine_livetv::guard::parse_source(&url).map_err(|m| bad_request(&m))?;
            if !matches!(src, engine_livetv::guard::Source::Url(_)) {
                return Err(bad_request(
                    "use an address starting with http:// or https://",
                ));
            }
            let name = if name.is_empty() {
                "M3U".to_owned()
            } else {
                name
            };
            blocking(&st.core, move |c| {
                c.require_admin(&s)?;
                let h = blake3::hash(format!("swiftly-m3u:{url}").as_bytes());
                let mut id = [0u8; 16];
                id.copy_from_slice(&h.as_bytes()[..16]);
                let mut t = Tuner {
                    id: Id::from_bytes(id),
                    name,
                    source: url,
                    allow_private: false,
                    allow_overlay: false,
                    refresh_minutes: 720,
                    last_ok: None,
                    last_error: None,
                    channel_count: 0,
                    preset: None,
                };
                let store = c.livetv_store()?;
                if let Some(old) = store.tuners()?.into_iter().find(|o| o.source == t.source) {
                    return Ok(old);
                }
                t.id = engine_livetv::store::free_tuner_id(store.as_ref(), t.id)?;
                store.add_tuner(t.clone())?;
                Ok(t)
            })
            .await?
        }
        _ => return Err(bad_request("Type must be hdhomerun or m3u")),
    };
    let core = st.core.clone();
    let id = t.id;
    tokio::spawn(async move {
        let Ok(store) = core.livetv_store().cloned() else {
            return;
        };
        let roots = core.livetv_file_roots();
        if let Err(e) = engine_livetv::refresh::refresh_tuner(&store, id, &roots, now_ms()).await {
            tracing::warn!("live tv tuner failed: {e}");
        }
    });
    Ok(Json(tuner_info(&t)))
}

/// `DELETE /LiveTv/TunerHosts?id=`.
async fn remove(State(st): State<AppState>, a: Authed) -> Result<StatusCode, ApiError> {
    // The gate first: a person without rights gets 403 whatever the query says.
    admin_only(&a)?;
    let id = a
        .query
        .id("id")?
        .ok_or_else(|| bad_request("id is missing"))?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        c.livetv_store()?.remove_tuner(id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
