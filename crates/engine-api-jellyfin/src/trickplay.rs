//! Trickplay sheets and media segments (`TrickplayController`, `MediaSegmentsController`).
//! Both need a signed-in user (SEC-60) and answer 404 for items the user may not see (SEC-51).
//! `width` and `index` are integers; the file read is derived from them by the core, never from
//! request text.

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use engine_domain::{EngineError, SegmentKind};
use serde::Serialize;

use crate::ci::PId;
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

const MPEGURL: &str = "application/vnd.apple.mpegurl";

fn source(a: &Authed) -> Result<Option<engine_domain::Id>, ApiError> {
    a.query.id("mediasourceid")
}

/// `?MediaSourceId=..&api_key=..` for the sheet URLs in the playlist; only validated pieces. The
/// token is repeated only when this request itself carried it as `api_key`: a header client does
/// not get its token written into URLs (logs, referers).
fn suffix(a: &Authed, media_source: Option<engine_domain::Id>) -> String {
    let mut pairs: Vec<String> = Vec::new();
    if let Some(m) = media_source {
        pairs.push(format!("MediaSourceId={m}"));
    }
    let used_api_key = a
        .query
        .get("api_key")
        .or_else(|| a.query.get("apikey"))
        .is_some();
    if used_api_key
        && let Some(t) = a.client.token.as_ref().map(|t| t.expose())
        && !t.is_empty()
        && t.len() <= 128
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        pairs.push(format!("api_key={t}"));
    }
    if pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", pairs.join("&"))
    }
}

/// The last path part: `tiles.m3u8` or `{index}.jpg` with an integer index; nothing else parses.
#[derive(Debug, Clone, Copy)]
pub enum TileFile {
    Playlist,
    Sheet(u32),
}

impl<'de> serde::Deserialize<'de> for TileFile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s == "tiles.m3u8" {
            return Ok(TileFile::Playlist);
        }
        s.strip_suffix(".jpg")
            .filter(|n| !n.is_empty() && n.len() <= 9 && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse().ok())
            .map(TileFile::Sheet)
            .ok_or_else(|| serde::de::Error::custom("bad tile name"))
    }
}

pub async fn tile_file(
    State(st): State<AppState>,
    Path((PId(item), width, file)): Path<(PId, u32, TileFile)>,
    a: Authed,
) -> Result<Response, ApiError> {
    match file {
        TileFile::Playlist => tiles_playlist(st, item, width, a).await,
        TileFile::Sheet(i) => sheet(st, item, width, i, a).await,
    }
}

async fn tiles_playlist(
    st: AppState,
    item: engine_domain::Id,
    width: u32,
    a: Authed,
) -> Result<Response, ApiError> {
    let ms = source(&a)?;
    let s = a.session.clone();
    let set = blocking(&st.core, move |c| c.trickplay_set(&s, item, ms, width)).await?;
    st.core.trickplay_touch(&set);
    let body = engine_ffmpeg::trickplay::playlist(&set.info, &suffix(&a, ms));
    let mut r = Response::new(Body::from(body));
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(MPEGURL));
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    Ok(r)
}

async fn sheet(
    st: AppState,
    item: engine_domain::Id,
    width: u32,
    index: u32,
    a: Authed,
) -> Result<Response, ApiError> {
    let ms = source(&a)?;
    let s = a.session.clone();
    let file = blocking(&st.core, move |c| {
        c.trickplay_set(&s, item, ms, width)?.sheet(index)
    })
    .await?;
    let bytes = tokio::fs::read(&file)
        .await
        .map_err(|_| ApiError(EngineError::NotFound))?;
    let mut r = Response::new(Body::from(bytes));
    *r.status_mut() = StatusCode::OK;
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    Ok(r)
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct SegmentDto {
    id: engine_domain::Id,
    item_id: engine_domain::Id,
    #[serde(rename = "Type")]
    kind: &'static str,
    start_ticks: i64,
    end_ticks: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct SegmentPage {
    items: Vec<SegmentDto>,
    total_record_count: usize,
    start_index: u32,
}

pub async fn media_segments(
    State(st): State<AppState>,
    Path(PId(item)): Path<PId>,
    a: Authed,
) -> Result<Json<SegmentPage>, ApiError> {
    let kinds: Vec<SegmentKind> = a
        .query
        .get("includesegmenttypes")
        .map(|v| v.split(',').filter_map(SegmentKind::parse).collect())
        .unwrap_or_default();
    let s = a.session.clone();
    let segs = blocking(&st.core, move |c| c.media_segments(&s, item, &kinds)).await?;
    let items: Vec<SegmentDto> = segs
        .into_iter()
        .map(|m| SegmentDto {
            id: m.id,
            item_id: m.item_id,
            kind: m.kind.as_str(),
            start_ticks: m.start_ms.saturating_mul(10_000),
            end_ticks: m.end_ms.saturating_mul(10_000),
        })
        .collect();
    Ok(Json(SegmentPage {
        total_record_count: items.len(),
        items,
        start_index: 0,
    }))
}

/// `BaseItemDto.Trickplay` of the item's sources.
pub fn dto_map(
    infos: Vec<(engine_domain::Id, engine_ffmpeg::trickplay::Info)>,
) -> Option<
    std::collections::BTreeMap<
        String,
        std::collections::BTreeMap<String, swiftly_proto::item::TrickplayInfoDto>,
    >,
> {
    use swiftly_proto::item::TrickplayInfoDto;
    let m: std::collections::BTreeMap<_, _> = infos
        .into_iter()
        .map(|(f, i)| {
            let info = TrickplayInfoDto {
                width: i.width,
                height: i.height,
                tile_width: i.tile_width,
                tile_height: i.tile_height,
                thumbnail_count: i.thumbnail_count,
                interval: i.interval_ms,
                bandwidth: i.bandwidth,
            };
            (
                f.to_string(),
                std::collections::BTreeMap::from([(i.width.to_string(), info)]),
            )
        })
        .collect();
    (!m.is_empty()).then_some(m)
}
