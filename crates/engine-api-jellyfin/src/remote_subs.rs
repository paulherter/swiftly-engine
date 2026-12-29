//! Subtitle search at the outside source (SUBS-1), the Jellyfin routes of the OpenSubtitles
//! plugin: `GET /Items/{id}/RemoteSearch/Subtitles/{language}`, `POST
//! /Items/{id}/RemoteSearch/Subtitles/{subtitleId}` and `GET /Providers/Subtitles/Subtitles/{id}`.
//! Built in, no plugin. Administrators only; without an API key the search is simply empty.

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_subtitles::{SubId, Subtitles, lang};
use serde_json::{Value, json};

use crate::AppState;
use crate::ci::PId;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;

type ApiResult<T> = Result<T, ApiError>;

/// A language from the path: letters, at most one region part (`eng`, `en`, `pt-br`).
#[derive(Debug, Clone)]
pub struct PLang(String);

impl<'de> serde::Deserialize<'de> for PLang {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
            return Err(serde::de::Error::custom("bad language"));
        }
        Ok(PLang(s))
    }
}

/// A subtitle id from the path (`os.en.-.123`), typed so no free string reaches a handler.
#[derive(Debug, Clone)]
pub struct PSubId(SubId);

impl<'de> serde::Deserialize<'de> for PSubId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        SubId::parse(&s)
            .map(PSubId)
            .ok_or_else(|| serde::de::Error::custom("bad subtitle id"))
    }
}

type Svc = Option<Extension<Subtitles>>;

fn hit_json(h: &engine_subtitles::Hit) -> Value {
    let f = &h.found;
    json!({
        "ThreeLetterISOLanguageName": lang::three_letter(&f.language),
        "Id": h.id,
        "ProviderName": "OpenSubtitles",
        "Name": f.name,
        "Format": "srt",
        "Author": f.author,
        "Comment": f.comment,
        "DateCreated": f.uploaded,
        "CommunityRating": f.rating,
        "DownloadCount": f.downloads,
        "IsHashMatch": f.hash_match,
        "AiTranslated": f.ai_translated,
        "MachineTranslated": f.machine_translated,
        "Forced": f.forced,
        "HearingImpaired": f.hearing_impaired,
    })
}

pub async fn search(
    a: Authed,
    State(st): State<AppState>,
    Path((PId(id), PLang(language))): Path<(PId, PLang)>,
    svc: Svc,
) -> ApiResult<Json<Value>> {
    let Some(Extension(svc)) = svc else {
        return Ok(Json(json!([])));
    };
    // Without an API key there is nothing to ask: an empty list, as Jellyfin with no provider.
    if !svc.is_on() {
        return Ok(Json(json!([])));
    }
    let hits = svc
        .search(&st.core, &a.session, id, None, &[language])
        .await?;
    Ok(Json(Value::Array(hits.iter().map(hit_json).collect())))
}

pub async fn download(
    a: Authed,
    State(st): State<AppState>,
    Path((PId(id), PSubId(sub))): Path<(PId, PSubId)>,
    svc: Svc,
) -> ApiResult<StatusCode> {
    let Some(Extension(svc)) = svc else {
        return Err(bad_request(
            "subtitles from OpenSubtitles are not available",
        ));
    };
    svc.download(&st.core, &a.session, id, None, &sub).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn fetch(
    a: Authed,
    Path(PSubId(sub)): Path<PSubId>,
    svc: Svc,
) -> Result<Response, ApiError> {
    let Some(Extension(svc)) = svc else {
        return Err(bad_request(
            "subtitles from OpenSubtitles are not available",
        ));
    };
    let bytes = svc.bytes(&a.session, &sub).await?;
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-subrip"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(res)
}
