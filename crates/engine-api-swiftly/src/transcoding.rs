//! The `transcoding` area: `GET|PATCH /admin/transcoding` (master switch, limits, what is being
//! converted now). Administrators only; writes pass the same cookie CSRF check as every other
//! admin write (the `Authed` extractor).

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use axum::routing::{get, post};
use engine_core::tcswitch::{HardwareView, TranscodingPatch, TranscodingView};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/transcoding",
            &["GET", "PATCH"],
            get(show)
                .patch(patch)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        ("/admin/transcoding/hardware", &["GET"], get(hardware)),
        (
            "/admin/transcoding/hardware/test",
            &["POST"],
            post(hardware_test).layer(DefaultBodyLimit::max(1024)),
        ),
    ]
}

fn detail<T: serde::Serialize>(d: &engine_core::tcswitch::Detail<T>) -> Value {
    json!({"own": d.own, "automatic": d.automatic})
}

fn view_json(v: &TranscodingView) -> Value {
    let d = &v.details;
    json!({
        "enabled": v.enabled,
        "available": v.available,
        "hwaccel": v.hwaccel,
        "limits": {
            "maxConcurrent": v.max_concurrent,
            "maxPerUser": v.max_per_user,
            "minFreeGb": v.min_free_gb,
            "hevcOutput": v.hevc_output,
            "effectiveMaxConcurrent": v.effective_max_concurrent,
            "effectiveMaxPerUser": v.effective_max_per_user,
            "appliesAtNextStart": true,
        },
        // Each value somebody may set for an unusual setup: `own` (null = nobody did) and what the server takes by itself.
        "details": {
            "maxConcurrent": detail(&d.max_concurrent),
            "maxPerUser": detail(&d.max_per_user),
            "minFreeGb": detail(&d.min_free_gb),
            "hevcOutput": detail(&d.hevc_output),
            "cards": d.cards.iter().map(|c| json!({"id": c.id, "name": c.name, "vendor": c.vendor})).collect::<Vec<_>>(),
        },
        "tuning": v.tuning,
        "foreignClientSeen": v.foreign_client_seen,
        "hint": !v.enabled && v.foreign_client_seen,
        "nowTranscoding": v.now_transcoding.iter().map(|j| json!({
            "user": j.user,
            "title": j.title,
            "kind": j.kind,
            "reason": j.reason,
            "reasons": j.reasons,
            "speed": j.speed,
            "runningSecs": j.running_secs,
        })).collect::<Vec<_>>(),
        "playDecisions": v.decisions.iter().map(|d| json!({
            "at": d.at,
            "user": d.user,
            "app": d.app,
            "title": d.title,
            "api": d.api,
            "method": d.method,
            "limitAsked": d.limit_asked,
            "limit": d.limit,
            "bitrate": d.bitrate,
            "bitrateSource": d.bitrate_source,
            "reasons": d.reasons,
            "conversionOn": d.conversion_on,
            "mayConvert": d.may_convert,
            "originalTaken": d.original_taken,
        })).collect::<Vec<_>>(),
    })
}

/// `GET /admin/transcoding`.
async fn show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.transcoding_view(&s)).await?;
    Ok(Json(view_json(&v)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    enabled: Option<bool>,
    max_concurrent: Option<u32>,
    max_per_user: Option<u32>,
    min_free_gb: Option<u32>,
    hevc_output: Option<bool>,
    /// Names out of `details` that go back to automatic.
    #[serde(default)]
    automatic: Vec<String>,
    /// Replaces the whole choice; `{}` is all automatic again.
    tuning: Option<engine_core::Tuning>,
}

/// `PATCH /admin/transcoding`: only the named fields change.
async fn patch(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let p = TranscodingPatch {
        enabled: b.enabled,
        max_concurrent: b.max_concurrent,
        max_per_user: b.max_per_user,
        min_free_gb: b.min_free_gb,
        hevc_output: b.hevc_output,
        automatic: b.automatic,
        tuning: b.tuning,
    };
    let v = blocking(&st.core, move |c| c.transcoding_patch(&s, p)).await?;
    Ok(Json(view_json(&v)))
}

fn hardware_json(v: &HardwareView) -> Value {
    json!({
        "available": v.available,
        "testing": v.testing,
        "active": v.active,
        // Applies at the next start of the server: the running transcoder keeps its choice.
        "appliesAtNextStart": true,
        "report": v.report,
    })
}

/// `GET /admin/transcoding/hardware`: the newest hardware report.
async fn hardware(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.transcoding_hardware(&s)).await?;
    Ok(Json(hardware_json(&v)))
}

/// `POST /admin/transcoding/hardware/test`: runs the test again in the background.
async fn hardware_test(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.transcoding_hardware_test(&s)).await?;
    Ok(Json(hardware_json(&v)))
}
