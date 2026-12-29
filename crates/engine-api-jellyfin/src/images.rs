//! Picture upload and delete for administrators, answered the way Jellyfin's `ImageController`
//! does: `POST /Items/{id}/Images/{type}[/{index}]` (the body is the picture, base64 text as the
//! Jellyfin clients send it, or the raw file) and `DELETE` on the same path, both 204. The type,
//! index and bytes are checked in the core; no file path ever comes from the client. Also
//! `POST /Library/VirtualFolders/LibraryOptions` for the per-library switches.
//! (The GET routes of the same paths are in `lib.rs`.) Each area owns its own list so waves never
//! edit the shared table in lib.rs.

use axum::body::Bytes;
use axum::extract::Request;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde_json::Value;

use crate::ci::{PId, Word};
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

/// Room for a 20 MB picture as base64 text.
pub(crate) const UPLOAD_BODY_LIMIT: usize = 28 * 1024 * 1024;

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/library/virtualfolders/libraryoptions",
        &["POST"],
        post(library_options).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
    )]
}

type ApiResult<T> = Result<T, ApiError>;

pub(crate) async fn upload(
    State(st): State<AppState>,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    a: Authed,
    req: Request,
) -> ApiResult<StatusCode> {
    put(st, id, kind, None, a, req).await
}

pub(crate) async fn upload_indexed(
    State(st): State<AppState>,
    Path((PId(id), Word(kind), index)): Path<(PId, Word, u32)>,
    a: Authed,
    req: Request,
) -> ApiResult<StatusCode> {
    put(st, id, kind, Some(index), a, req).await
}

async fn put(
    st: AppState,
    id: engine_domain::Id,
    kind: String,
    index: Option<u32>,
    a: Authed,
    req: Request,
) -> ApiResult<StatusCode> {
    let s = a.session;
    // Administrator first: the body of anyone else is never read.
    let (s2, core) = (s.clone(), st.core.clone());
    blocking(&core, move |c| c.check_image_admin(&s2, id)).await?;
    let body = axum::body::to_bytes(req.into_body(), UPLOAD_BODY_LIMIT)
        .await
        .map_err(|_| bad_request("body too large or broken"))?;
    blocking(&st.core, move |c| {
        let bytes = engine_auth::avatar::upload_bytes(&body)?;
        c.upload_item_image(&s, id, &kind, index, &bytes)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete(
    State(st): State<AppState>,
    Path((PId(id), Word(kind))): Path<(PId, Word)>,
    a: Authed,
) -> ApiResult<StatusCode> {
    remove(st, id, kind, 0, a).await
}

pub(crate) async fn delete_indexed(
    State(st): State<AppState>,
    Path((PId(id), Word(kind), index)): Path<(PId, Word, u32)>,
    a: Authed,
) -> ApiResult<StatusCode> {
    remove(st, id, kind, index, a).await
}

async fn remove(
    st: AppState,
    id: engine_domain::Id,
    kind: String,
    index: u32,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_item_image(&s, id, &kind, index)).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// A Jellyfin `LibraryOptions` object of a library. The names Jellyfin has are used as they are;
/// `EnableIntroDetection` is the engine's own.
pub(crate) fn options_json(l: &engine_domain::Library) -> Value {
    let o = l.options;
    let nfo = |on: bool| if on { vec!["Nfo"] } else { vec![] };
    serde_json::json!({
        "PreferredMetadataLanguage": l.language.clone().unwrap_or_default(),
        "MetadataCountryCode": l.country.clone().unwrap_or_default(),
        "EnableRealtimeMonitor": o.watch,
        "SaveLocalMetadata": o.nfo_write,
        "MetadataSavers": nfo(o.nfo_write),
        "LocalMetadataReaderOrder": nfo(o.nfo_read),
        "EnableChapterImageExtraction": o.chapter_images,
        "ExtractChapterImagesDuringLibraryScan": o.chapter_images,
        "EnableTrickplayImageExtraction": o.trickplay,
        "ExtractTrickplayImagesDuringLibraryScan": o.trickplay,
        "EnableIntroDetection": o.intro_detection,
    })
}

/// The changes a Jellyfin `LibraryOptions` object asks for; keys that are missing change nothing.
pub(crate) fn options_patch(o: &Value) -> engine_core::media_edit::LibraryOptionsPatch {
    let b = |k: &str| field(o, k).and_then(Value::as_bool);
    let text = |k: &str| field(o, k).and_then(Value::as_str).map(str::to_owned);
    let has_nfo = |k: &str| {
        field(o, k).and_then(Value::as_array).map(|a| {
            a.iter()
                .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("nfo")))
        })
    };
    engine_core::media_edit::LibraryOptionsPatch {
        language: text("PreferredMetadataLanguage"),
        country: text("MetadataCountryCode"),
        nfo_read: has_nfo("LocalMetadataReaderOrder"),
        nfo_write: b("SaveLocalMetadata").or_else(|| has_nfo("MetadataSavers")),
        chapter_images: b("EnableChapterImageExtraction")
            .or_else(|| b("ExtractChapterImagesDuringLibraryScan")),
        trickplay: b("EnableTrickplayImageExtraction")
            .or_else(|| b("ExtractTrickplayImagesDuringLibraryScan")),
        intro_detection: b("EnableIntroDetection"),
        watch: b("EnableRealtimeMonitor"),
    }
}

/// `POST /Library/VirtualFolders/LibraryOptions` `{Id, LibraryOptions: {...}}`: the switches of
/// one library (language, country, real-time monitor, NFO read and save, chapter pictures,
/// trickplay, intro detection). What is not in the body stays as it is.
async fn library_options(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let v: Value = serde_json::from_slice(&body).map_err(|_| bad_request("body is not JSON"))?;
    let lib = field(&v, "Id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<engine_domain::Id>().ok())
        .ok_or_else(|| bad_request("Id is required"))?;
    let patch = field(&v, "LibraryOptions")
        .map(options_patch)
        .unwrap_or_default();
    let s = a.session;
    blocking(&st.core, move |c| {
        c.set_library_options(&s, lib, patch).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
