//! `ETag` and `If-None-Match` for the music JSON reads (CLIENT-CONTRACT.md section 8): a client that
//! asks again with the tag it got gets `304` and an empty body when nothing changed, so opening a
//! screen a second time costs one tiny answer. The tag is a hash of the body: correct for every
//! route, whatever changed behind it.

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Bodies above this go out without a tag (music answers are small; a stream or a huge list is not hashed).
const CAP: usize = 8 * 1024 * 1024;

/// The tag of a body: weak (`W/`), 64 bits of its BLAKE3 hash.
fn tag_of(body: &[u8]) -> String {
    let hex = blake3::hash(body).to_hex();
    format!("W/\"{}\"", &hex.as_str()[..16])
}

/// True when one of the `If-None-Match` values names `tag` (weak comparison; `*` is ignored: the
/// answer always exists, and a client that sends it has nothing cached to save).
fn matches(headers: &HeaderMap, tag: &str) -> bool {
    let opaque = tag.strip_prefix("W/").unwrap_or(tag);
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .filter(|t| *t != "*")
        .any(|t| t.strip_prefix("W/").unwrap_or(t) == opaque)
}

fn is_json(h: &HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.starts_with("application/json"))
}

fn keep_headers(h: &mut HeaderMap, tag: &str) {
    if let Ok(v) = HeaderValue::from_str(tag) {
        h.insert(header::ETAG, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
}

/// A layer for the music `GET` routes: a `200` JSON answer gets `ETag` and
/// `Cache-Control: private, no-cache` (always ask again), and a matching `If-None-Match` turns it
/// into `304` with the same `ETag`. Writes, errors, pictures and streams pass untouched.
pub(crate) async fn revalidate(req: Request, next: Next) -> Response {
    if req.method() != Method::GET {
        return next.run(req).await;
    }
    let asked = req.headers().clone();
    let res = next.run(req).await;
    if res.status() != StatusCode::OK
        || !is_json(res.headers())
        || res.headers().contains_key(header::ETAG)
    {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    if body.size_hint().upper().is_none_or(|n| n > CAP as u64) {
        return Response::from_parts(parts, body);
    }
    let Ok(bytes) = to_bytes(body, CAP).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let tag = tag_of(&bytes);
    if matches(&asked, &tag) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        keep_headers(r.headers_mut(), &tag);
        r.extensions_mut().insert(crate::mw::KeepCache);
        return r;
    }
    keep_headers(&mut parts.headers, &tag);
    parts.extensions.insert(crate::mw::KeepCache);
    Response::from_parts(parts, Body::from(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(v).unwrap());
        h
    }

    #[test]
    fn the_tag_follows_the_body_and_is_weak() {
        let a = tag_of(b"{\"a\":1}");
        assert!(a.starts_with("W/\"") && a.ends_with('"'));
        assert_eq!(a, tag_of(b"{\"a\":1}"));
        assert_ne!(a, tag_of(b"{\"a\":2}"));
    }

    #[test]
    fn if_none_match_is_read_as_a_list_weakly_and_a_star_is_ignored() {
        let tag = tag_of(b"x");
        assert!(matches(&asked(&tag), &tag));
        let bare = tag.strip_prefix("W/").unwrap();
        assert!(matches(&asked(bare), &tag));
        assert!(matches(&asked(&format!("\"other\", {tag}")), &tag));
        assert!(!matches(&asked("\"other\""), &tag));
        assert!(!matches(&asked("*"), &tag));
        assert!(!matches(&HeaderMap::new(), &tag));
    }
}
