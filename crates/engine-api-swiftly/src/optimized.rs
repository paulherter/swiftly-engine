//! The `optimized` area (OPT-1): `GET|PATCH /admin/optimized` (list, switch, cap, slow-line
//! people), `DELETE /admin/optimized/{fileId}`, `POST /admin/optimized/run-now`, and the signed
//! playback route `GET /play/{id}/optimized/{rest}` that serves the HLS ladder of a play session.

use axum::Json;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use engine_core::levels::LevelAsk;
use engine_core::optimized::{OptimizedPatch, OptimizedView, TranscodeParams};
use engine_domain::{Id, OptimizedState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/optimized",
            &["GET", "PATCH"],
            get(show)
                .patch(patch)
                .layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/admin/optimized/run-now",
            &["POST"],
            post(run_now).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/optimized/{id}",
            &["DELETE"],
            delete(remove).layer(DefaultBodyLimit::max(1024)),
        ),
        ("/play/{id}/optimized/{*rest}", &["GET"], get(serve)),
        ("/play/{id}/original/{*rest}", &["GET"], get(serve_original)),
        ("/play/{id}/levels/{*rest}", &["GET"], get(serve_levels)),
        (
            "/play/{id}/transcode/{*rest}",
            &["GET"],
            get(serve_transcode),
        ),
    ]
}

/// Under this line speed (kbit/s) the plan also hands out the ladder master for the player's ABR.
pub(crate) const LADDER_MAX_KBPS: u32 = 30_000;

/// The URL of the master playlist for a play session (the plan hands it out).
pub(crate) fn master_url(id: &str, sig: &str) -> String {
    format!("/swiftly/v1/play/{id}/optimized/master.m3u8?sig={sig}")
}

fn view_json(v: &OptimizedView) -> Value {
    json!({
        "enabled": v.enabled,
        "capPercent": v.cap_percent,
        "capBytes": v.cap_bytes,
        "usedBytes": v.used_bytes,
        "freeBytes": v.free_bytes,
        "slowUsers": v.slow_users,
        "runNowUntil": v.run_now_until,
        "versions": v.versions.iter().map(|x| json!({
            "fileId": x.file_id,
            "itemId": x.item_id,
            "state": match x.state { OptimizedState::Ready => "ready", OptimizedState::Failed => "failed" },
            "levels": x.levels,
            "bytes": x.bytes,
            "createdAt": x.created_at,
            "lastUsedAt": x.last_used_at,
            "error": x.error,
        })).collect::<Vec<_>>(),
    })
}

async fn show(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.optimized_view(&s)).await?;
    Ok(Json(view_json(&v)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PatchBody {
    enabled: Option<bool>,
    cap_percent: Option<u32>,
    slow_users: Option<Vec<Id>>,
}

/// `PATCH /admin/optimized`: only the named fields change; the job reads them on its next turn.
async fn patch(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<PatchBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let p = OptimizedPatch {
        enabled: b.enabled,
        cap_percent: b.cap_percent,
        slow_users: b.slow_users,
    };
    let v = blocking(&st.core, move |c| c.optimized_patch(&s, p)).await?;
    Ok(Json(view_json(&v)))
}

async fn run_now(State(st): State<V1State>, a: Authed) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        c.optimized_run_now(&s)?;
        c.optimized_view(&s)
    })
    .await?;
    Ok(Json(view_json(&v)))
}

async fn remove(
    State(st): State<V1State>,
    a: Authed,
    V1Path(file): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.optimized_delete(&s, file)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The plan's transcode URL: `/play/{id}/transcode/main.m3u8?sig=&maxKbps=&maxHeight=&audio=&sub=&startMs=&burn=`.
pub(crate) fn transcode_url(id: &str, sig: &str, p: &TranscodeParams) -> String {
    format!("/swiftly/v1/play/{id}/transcode/main.m3u8{}", p.suffix(sig))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TcQuery {
    sig: Option<String>,
    max_kbps: Option<u32>,
    max_height: Option<u32>,
    audio: Option<i32>,
    sub: Option<i32>,
    burn: Option<u8>,
    start_ms: Option<u32>,
}

/// `GET /play/{id}/transcode/main.m3u8?sig=` and `.../hls1/main/{n}.mp4?sig=`: a live H.264/AAC
/// transcode of the played file. No token: the signature is the proof, like the other levels.
/// `master.m3u8` with the same query lists the qualities a player may move between ([`Core::transcode_master_signed`]
/// in the core); the plan names `main.m3u8`, and a player that can switch asks for its neighbour.
/// A busy server answers 429 with Retry-After (never a 500), and running streams are untouched.
async fn serve_transcode(
    State(st): State<V1State>,
    // `rest` is parsed below into a fixed name or a segment number, never used as a path.
    V1Path((id, rest)): V1Path<(Id, String)>, // lint-security: allow SEC-26
    V1Query(q): V1Query<TcQuery>,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let p = TranscodeParams {
        max_kbps: q.max_kbps,
        max_height: q.max_height,
        audio_index: q.audio,
        subtitle_index: q.sub,
        burn: q.burn == Some(1),
        start_ms: q.start_ms,
    };
    let id = id.to_string();
    if rest == "main.m3u8" || rest == "master.m3u8" {
        let text = blocking(&st.core, move |c| match rest.as_str() {
            "main.m3u8" => c.transcode_playlist_signed(&id, &sig, &p),
            _ => c.transcode_master_signed(&id, &sig, &p),
        })
        .await?;
        let mut res = text.into_response();
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return Ok(res);
    }
    let (s, item, req) = blocking(&st.core, move |c| c.transcode_signed(&id, &sig, &p)).await?;
    let n: i64 = rest
        .strip_prefix("hls1/main/")
        .and_then(|r| r.strip_suffix(".mp4"))
        .and_then(|r| r.parse().ok())
        .filter(|n| (-1..1_000_000).contains(n))
        .ok_or(ApiError(engine_domain::EngineError::NotFound))?;
    engine_api_jellyfin::serve_transcode_segment(&st.core, s, item, req, n)
        .await
        .map_err(|e| ApiError(e.0))
}

#[derive(Deserialize)]
struct Sig {
    sig: Option<String>,
}

/// `GET /play/{id}/optimized/{rest}?sig=`: no token, the signature is the proof (like `/file`).
async fn serve(
    State(st): State<V1State>,
    // `rest` is whitelisted by safe_rest (level dir + fixed names only), never a free path.
    V1Path((id, rest)): V1Path<(Id, String)>, // lint-security: allow SEC-26
    V1Query(q): V1Query<Sig>,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let f = blocking(&st.core, move |c| {
        c.optimized_signed(&id.to_string(), &sig, &rest)
    })
    .await?;
    let mut res = f.body.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(f.content_type),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

/// `GET /play/{id}/original/main.m3u8?sig=` and `.../hls1/main/{n}.mp4?sig=`: the original file as
/// a copy-remux level of the ladder. No token: the signature is the proof, like the other levels.
async fn serve_original(
    State(st): State<V1State>,
    // `rest` is parsed below into a fixed name or a segment number, never used as a path.
    V1Path((id, rest)): V1Path<(Id, String)>, // lint-security: allow SEC-26
    V1Query(q): V1Query<Sig>,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let id = id.to_string();
    if rest == "main.m3u8" {
        let text = blocking(&st.core, move |c| c.original_playlist_signed(&id, &sig)).await?;
        let mut res = text.into_response();
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        return Ok(res);
    }
    // The signature is checked before the name, so an unsigned request always gets 401.
    let (s, item, req) = blocking(&st.core, move |c| c.original_signed(&id, &sig)).await?;
    let n: i64 = rest
        .strip_prefix("hls1/main/")
        .and_then(|r| r.strip_suffix(".mp4"))
        .and_then(|r| r.parse().ok())
        .filter(|n| (-1..1_000_000).contains(n))
        .ok_or(ApiError(engine_domain::EngineError::NotFound))?;
    engine_api_jellyfin::serve_transcode_segment(&st.core, s, item, req, n)
        .await
        .map_err(|e| ApiError(e.0))
}

/// The URL of the list with every quality of a film a player may move between.
pub(crate) fn levels_url(id: &str, sig: &str, ask: &LevelAsk) -> String {
    format!(
        "/swiftly/v1/play/{id}/levels/master.m3u8{}",
        ask.suffix(sig)
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LevelsQuery {
    sig: Option<String>,
    hevc: Option<u8>,
    hdr: Option<u8>,
    max_height: Option<u32>,
    max_kbps: Option<u32>,
    audio: Option<u32>,
    start_ms: Option<u32>,
    first: Option<u32>,
    stored: Option<u8>,
}

/// `GET /play/{id}/levels/master.m3u8?sig=` lists the qualities of the film; `.../levels/{file}/main.m3u8?sig=` and
/// `.../levels/{file}/hls1/main/{n}.mp4?sig=` are one file of it, its picture as it is. No token: the signature is the proof.
async fn serve_levels(
    State(st): State<V1State>,
    // `rest` is parsed below into fixed names, an id and a segment number, never used as a path.
    V1Path((id, rest)): V1Path<(Id, String)>, // lint-security: allow SEC-26
    V1Query(q): V1Query<LevelsQuery>,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let id = id.to_string();
    let audio = q.audio.and_then(|a| i32::try_from(a).ok());
    let gone = || ApiError(engine_domain::EngineError::NotFound);
    let list = |text: String| {
        let mut res = text.into_response();
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.apple.mpegurl"),
        );
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        res
    };
    if rest == "master.m3u8" {
        let ask = LevelAsk {
            hevc: q.hevc == Some(1),
            hdr: q.hdr == Some(1),
            max_height: q.max_height,
            max_kbps: q.max_kbps,
            audio: q.audio,
            start_ms: q.start_ms,
            first_kbps: q.first,
            stored: q.stored == Some(1),
        };
        let text = blocking(&st.core, move |c| c.levels_master_signed(&id, &sig, &ask)).await?;
        return Ok(list(text));
    }
    // The signature is checked before the name, so an unsigned request always gets 401.
    let (file, name) = rest.split_once('/').unwrap_or((rest.as_str(), ""));
    let file = file.parse::<Id>();
    if name == "main.m3u8"
        && let Ok(file) = file
    {
        let text = blocking(&st.core, move |c| {
            c.file_level_playlist_signed(&id, &sig, file, audio)
        })
        .await?;
        return Ok(list(text));
    }
    let of = *file.as_ref().unwrap_or(&Id::from_bytes([0; 16]));
    let (s, item, req) =
        blocking(&st.core, move |c| c.file_level_signed(&id, &sig, of, audio)).await?;
    let n: i64 = name
        .strip_prefix("hls1/main/")
        .and_then(|r| r.strip_suffix(".mp4"))
        .and_then(|r| r.parse().ok())
        .filter(|n| file.is_ok() && (-1..1_000_000).contains(n))
        .ok_or_else(gone)?;
    engine_api_jellyfin::serve_transcode_segment(&st.core, s, item, req, n)
        .await
        .map_err(|e| ApiError(e.0))
}
