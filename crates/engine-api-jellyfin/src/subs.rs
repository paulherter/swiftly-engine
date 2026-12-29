//! `GET /Videos/{id}/{mediaSourceId}/Subtitles/{index}/[{startTicks}/]Stream.{vtt|srt}`: a text
//! subtitle (inside the file or a file next to it) as WebVTT or SRT. Auth like the stream routes
//! (header or `api_key`, GET/HEAD only). Ids and the index are typed; the bytes come from rows
//! and from `engine-core`, never from a path in the request.

use axum::extract::{Path, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

use crate::ci::{PId, Word};
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

pub async fn stream(
    State(st): State<AppState>,
    Path((PId(item), PId(source), index, fmt)): Path<(PId, PId, u32, Word)>,
    a: Authed,
) -> Result<Response, ApiError> {
    serve(st, item, source, index, None, fmt, a).await
}

/// The same with a start position (`{ticks}`, 100 ns): cues are not shifted (times stay absolute,
/// clients seek themselves); the position says where a track that is not extracted yet is read.
pub async fn stream_at(
    State(st): State<AppState>,
    Path((PId(item), PId(source), index, ticks, fmt)): Path<(PId, PId, u32, u64, Word)>,
    a: Authed,
) -> Result<Response, ApiError> {
    serve(st, item, source, index, Some(ticks / 10_000), fmt, a).await
}

async fn serve(
    st: AppState,
    item: engine_domain::Id,
    source: engine_domain::Id,
    index: u32,
    start_ms: Option<u64>,
    fmt: Word,
    a: Authed,
) -> Result<Response, ApiError> {
    let srt = match fmt.0.as_str() {
        "vtt" => false,
        "srt" => true,
        _ => return Err(ApiError(engine_domain::EngineError::NotFound)),
    };
    let s = a.session;
    let sub = blocking(&st.core, move |c| {
        c.subtitle_at(&s, item, Some(source), index, start_ms)
    })
    .await?;
    Ok(answer(sub, srt))
}

/// The answer for a subtitle: a slice (not extracted yet) is not cached and says which seconds it
/// covers in `X-Subtitle-Partial: from-to`, so a client that asks again gets more, or the whole
/// track once it is extracted.
pub fn answer(sub: engine_core::subs::SubText, srt: bool) -> Response {
    let mut res = body(sub.text, srt);
    if let Some((from, to)) = sub.partial {
        let h = res.headers_mut();
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Ok(v) = HeaderValue::from_str(&format!("{from}-{to}")) {
            h.insert("x-subtitle-partial", v);
            h.insert(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                HeaderValue::from_static("x-subtitle-partial"),
            );
        }
    }
    res
}

/// A subtitle answer: the text, its type, no sniffing, private cache.
pub fn body(vtt: String, srt: bool) -> Response {
    let (text, ty) = if srt {
        (
            engine_ffmpeg::subs::vtt_to_srt(&vtt),
            "application/x-subrip; charset=utf-8",
        )
    } else {
        (vtt, "text/vtt; charset=utf-8")
    };
    let mut res = text.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ty));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}
