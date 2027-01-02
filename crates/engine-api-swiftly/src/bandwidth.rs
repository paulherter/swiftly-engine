//! `GET /playback/bandwidth?size=`: a bounded download test (OPT-2). The body is `size` bytes of
//! noise; the time the whole body took to leave is the line speed of the caller, kept for the
//! night job's "seen under 10 Mbit" rule and answered back by `GET /playback/bandwidth/last`.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;
use swiftly_proto::v1::play::BandwidthLast;

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Query};
use crate::{Entry, V1State};

/// Most a test may send (the same ceiling as Jellyfin's `Playback/BitrateTest`).
const MAX_SIZE: u64 = 100_000_000;
const DEFAULT_SIZE: u64 = 2_000_000;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/playback/bandwidth", &["GET"], get(test)),
        ("/playback/bandwidth/last", &["GET"], get(last)),
    ]
}

#[derive(Deserialize)]
struct Params {
    size: Option<u64>,
}

async fn test(
    State(st): State<V1State>,
    a: Authed,
    V1Query(q): V1Query<Params>,
) -> Result<Response, ApiError> {
    let size = q.size.unwrap_or(DEFAULT_SIZE);
    if !(1..=MAX_SIZE).contains(&size) {
        return Err(invalid("size must be between 1 and 100000000"));
    }
    let mut res = Response::new(engine_api_jellyfin::bitrate_test_body(
        st.core.clone(),
        a.session.user.id,
        size,
    ));
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

async fn last(
    State(st): State<V1State>,
    a: Authed,
) -> Result<Json<BandwidthLast>, crate::error::ApiError> {
    let user = a.session.user.id;
    // From this network first; what was measured elsewhere is better than nothing for who asks.
    let here = crate::blocking(&st.core, move |c| Ok(c.line_of(user, &a.from))).await?;
    if here.is_some() {
        return Ok(Json(BandwidthLast {
            kbps: here,
            here: true,
        }));
    }
    let kbps = crate::blocking(&st.core, move |c| Ok(c.bandwidth_of(user))).await?;
    Ok(Json(BandwidthLast { kbps, here: false }))
}
