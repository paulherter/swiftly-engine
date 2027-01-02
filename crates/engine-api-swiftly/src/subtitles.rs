//! Subtitles from OpenSubtitles (SUBS-1), administrators only: `GET/PUT/DELETE /admin/subtitles`
//! (the settings; secrets go in, only masks come out), `POST /admin/subtitles/test`,
//! `GET /items/{id}/subtitles/search?language=en,de` and `POST /items/{id}/subtitles`
//! (`{subtitleId}`: download and save). Thin mapping over `engine_subtitles::Subtitles`.

use axum::Json;
use axum::extract::{Extension, State};
use axum::routing::{get, post};
use engine_domain::{EngineError, Id};
use engine_subtitles::{ConfigPatch, Hit, SubId, Subtitles};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State};

type Svc = Option<Extension<Subtitles>>;
type Out = Result<Json<Value>, ApiError>;

/// The biggest subtitle file taken (a styled one with a whole film of signs).
const SUB_FILE: usize = 8 * 1024 * 1024;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    vec![
        (
            "/admin/subtitles",
            &["GET", "PUT", "DELETE"],
            get(settings).put(configure).delete(clear).layer(small),
        ),
        ("/admin/subtitles/test", &["POST"], post(test)),
        ("/items/{id}/subtitles/search", &["GET"], get(search)),
        (
            "/items/{id}/subtitles",
            &["POST"],
            post(download).layer(small),
        ),
        (
            "/items/{id}/subtitles/file",
            &["POST"],
            post(upload).layer(axum::extract::DefaultBodyLimit::max(SUB_FILE)),
        ),
    ]
}

fn svc(s: Svc) -> Result<Subtitles, ApiError> {
    s.map(|e| e.0).ok_or_else(|| {
        ApiError(EngineError::invalid(
            "subtitles",
            "subtitles from OpenSubtitles are not available on this server",
        ))
    })
}

async fn blk<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

async fn settings(a: Authed, s: Svc) -> Out {
    let (svc, sess) = (svc(s)?, a.session);
    let st = blk(move || svc.status(&sess)).await?;
    Ok(Json(st.to_json()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigBody {
    api_key: Option<String>,
    username: Option<String>,
    password: Option<String>,
    location: Option<String>,
}

async fn configure(a: Authed, s: Svc, V1Json(b): V1Json<ConfigBody>) -> Out {
    let (svc, sess) = (svc(s)?, a.session);
    let st = svc
        .save(
            &sess,
            ConfigPatch {
                api_key: b.api_key,
                username: b.username,
                password: b.password,
                location: b.location,
            },
        )
        .await?;
    Ok(Json(st.to_json()))
}

async fn clear(a: Authed, s: Svc) -> Out {
    let (svc, sess) = (svc(s)?, a.session);
    blk(move || svc.clear(&sess)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn test(a: Authed, s: Svc) -> Out {
    let svc = svc(s)?;
    match svc.test(&a.session).await {
        Ok(message) => Ok(Json(json!({"ok": true, "message": message}))),
        Err(EngineError::Invalid { message, .. }) => {
            Ok(Json(json!({"ok": false, "message": message})))
        }
        Err(e) => Err(ApiError(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchParams {
    language: String,
    media_source_id: Option<Id>,
}

fn hit_json(h: &Hit) -> Value {
    let f = &h.found;
    json!({
        "subtitleId": h.id,
        "language": f.language,
        "language3": engine_subtitles::lang::three_letter(&f.language),
        "name": f.name,
        "format": "srt",
        "author": f.author,
        "comment": f.comment,
        "uploaded": f.uploaded,
        "rating": f.rating,
        "downloads": f.downloads,
        "hashMatch": f.hash_match,
        "aiTranslated": f.ai_translated,
        "machineTranslated": f.machine_translated,
        "forced": f.forced,
        "hearingImpaired": f.hearing_impaired,
    })
}

async fn search(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<SearchParams>,
) -> Out {
    let svc = svc(s)?;
    let langs: Vec<String> = p
        .language
        .split(',')
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    let hits = svc
        .search(&st.core, &a.session, id, p.media_source_id, &langs)
        .await
        .map_err(ApiError)?;
    Ok(Json(
        json!({"results": hits.iter().map(hit_json).collect::<Vec<_>>()}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DownloadBody {
    subtitle_id: String,
    media_source_id: Option<Id>,
}

async fn download(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<DownloadBody>,
) -> Out {
    let svc = svc(s)?;
    let sub = SubId::parse(&b.subtitle_id)
        .ok_or_else(|| ApiError(EngineError::invalid("subtitleId", "not a subtitle id")))?;
    let saved = svc
        .download(&st.core, &a.session, id, b.media_source_id, &sub)
        .await
        .map_err(ApiError)?;
    Ok(Json(json!({
        "saved": {"language": saved.language, "name": saved.name, "location": saved.location}
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadParams {
    language: String,
    media_source_id: Option<Id>,
}

/// `POST /items/{id}/subtitles/file?language=de`: the body is the file itself.
async fn upload(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<UploadParams>,
    body: axum::body::Bytes,
) -> Out {
    let (core, sess, file) = (&st.core, &a.session, body.to_vec());
    let saved = svc(s)?
        .upload(core, sess, id, p.media_source_id, &p.language, file)
        .await
        .map_err(ApiError)?;
    Ok(Json(json!({
        "saved": {"language": saved.language, "name": saved.name, "location": saved.location}
    })))
}
