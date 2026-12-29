//! `GET /play/{id}/audio/{index}?sig=`: one audio track of the play session's file as a cached
//! Matroska copy, for the web player's experimental side-audio path. The
//! default way to play such a file is the server's audio-only AAC; this route is only called when
//! the user turned the experiment on and the page has its decoder.

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use axum::routing::get;
use engine_domain::Id;
use serde::Deserialize;

use crate::Entry;
use crate::error::ApiError;
use crate::extract::{V1Path, V1Query};
use crate::{V1State, blocking};

#[derive(Deserialize, Default)]
pub struct SigOnly {
    sig: Option<String>,
}

pub async fn play_audio(
    State(st): State<V1State>,
    V1Path((id, index)): V1Path<(Id, u32)>,
    V1Query(q): V1Query<SigOnly>,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let range = h
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let plan = blocking(&st.core, move |c| {
        c.audio_signed(&id.to_string(), &sig, index, range.as_deref())
    })
    .await?;
    let mut res = engine_api_jellyfin::stream_response(plan).await?;
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

pub(crate) fn routes() -> Vec<Entry> {
    vec![("/play/{id}/audio/{index}", &["GET"], get(play_audio))]
}
