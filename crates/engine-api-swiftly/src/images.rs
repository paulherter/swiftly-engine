//! `GET /images/{id}/{kind}?tag&w&h&q`: item pictures with ETag/304 and immutable caching.
//! Decision S1: a token (Bearer or the session cookie) is needed, unless the compatibility switch
//! `anonymous_images` (default on) lets a token-less request through; a signed-in account never
//! gets a picture of an item it can not see (404). Same code path as the Jellyfin image route.

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use axum::response::Response;
use axum::routing::get;
use engine_core::Session;
use engine_domain::{EngineError, Id};
use serde::Deserialize;

use crate::error::ApiError;
use crate::extract::{Authed, V1Path, V1Query};
use crate::{Entry, V1State};

pub(crate) fn routes() -> Vec<Entry> {
    vec![("/images/{id}/{kind}", &["GET"], get(image))]
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Primary,
    Backdrop,
    Logo,
    Thumb,
    Banner,
    Art,
    Disc,
}

impl Kind {
    fn wire(&self) -> &'static str {
        match self {
            Kind::Primary => "primary",
            Kind::Backdrop => "backdrop",
            Kind::Logo => "logo",
            Kind::Thumb => "thumb",
            Kind::Banner => "banner",
            Kind::Art => "art",
            Kind::Disc => "disc",
        }
    }
}

#[derive(Deserialize)]
struct Params {
    /// The picture's tag from the item: the content under a tagged URL never changes.
    tag: Option<String>,
    w: Option<u32>,
    h: Option<u32>,
    /// JPEG/WebP quality 1-100 (the image service clamps it).
    q: Option<u32>,
}

/// A token when one is sent (it must then be valid); none only while the switch allows it.
struct MaybeSession(Option<Session>);

impl FromRequestParts<V1State> for MaybeSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &V1State) -> Result<Self, ApiError> {
        let has_token = parts.headers.contains_key(header::AUTHORIZATION)
            || crate::cookie::session_cookie(parts).is_some();
        if !has_token {
            return if state.core.anonymous_images() {
                Ok(MaybeSession(None))
            } else {
                Err(ApiError(EngineError::Unauthenticated))
            };
        }
        Ok(MaybeSession(Some(
            Authed::from_request_parts(parts, state).await?.session,
        )))
    }
}

async fn image(
    State(st): State<V1State>,
    MaybeSession(session): MaybeSession,
    V1Path((id, kind)): V1Path<(Id, Kind)>,
    V1Query(q): V1Query<Params>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let mut map = std::collections::HashMap::new();
    if let Some(t) = q.tag.filter(|t| !t.is_empty() && t.len() <= 128) {
        map.insert("tag".to_owned(), t);
    }
    // 0 is no size; the image service clamps big values.
    for (key, v) in [("maxwidth", q.w), ("maxheight", q.h), ("quality", q.q)] {
        if let Some(v) = v.filter(|v| *v > 0) {
            map.insert(key.to_owned(), v.to_string());
        }
    }
    engine_api_jellyfin::serve_image(
        st.core,
        session,
        id,
        kind.wire().to_owned(),
        0,
        map,
        headers,
    )
    .await
    .map_err(|e| ApiError(e.0))
    .map(|mut r| {
        // Only a good picture keeps its own cache rule; errors stay `no-store`.
        if r.status().is_success() || r.status() == axum::http::StatusCode::NOT_MODIFIED {
            r.extensions_mut().insert(crate::mw::KeepCache);
        }
        r
    })
}
