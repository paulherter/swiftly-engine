//! Packs the larger JSON answers for clients that take gzip: every episode of a long series is a few
//! hundred kilobytes, on the line it is a tenth of that. Pictures, streams and sign-ins pass untouched.

use std::io::Write;

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Below this an answer fits into one packet anyway.
const FROM: u64 = 1_400;
/// Above this the packing itself would be felt.
const CAP: usize = 16 * 1024 * 1024;
/// From here on the packing leaves the threads that answer everybody else.
const ASIDE: usize = 64 * 1024;

/// Whether the client takes gzip (named, and not with `q=0`).
fn takes_gzip(h: &HeaderMap) -> bool {
    h.get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|e| {
            let mut parts = e.split(';').map(str::trim);
            parts.next().is_some_and(|n| n.eq_ignore_ascii_case("gzip"))
                && !parts.any(|p| {
                    p.strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                        .is_some_and(|q| q <= 0.0)
                })
        })
}

/// Answers that hold a token are never packed: their length would say something about it.
fn holds_secrets(path: &str) -> bool {
    [
        "/auth/",
        "/play/",
        "/setup",
        "/quick",
        "/api-keys",
        "/invites",
    ]
    .iter()
    .any(|p| path.contains(p))
}

fn pack(b: &[u8]) -> Option<Vec<u8>> {
    let out = Vec::with_capacity(b.len() / 6);
    let mut z = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
    z.write_all(b).ok()?;
    z.finish().ok()
}

pub(crate) async fn json(req: Request, next: Next) -> Response {
    let wanted = takes_gzip(req.headers()) && !holds_secrets(req.uri().path());
    let res = next.run(req).await;
    let h = res.headers();
    let is_json = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.starts_with("application/json"));
    let size = res.body().size_hint().exact();
    if !wanted
        || !is_json
        || res.status() != StatusCode::OK
        || h.contains_key(header::CONTENT_ENCODING)
        || size.is_none_or(|n| n < FROM || n > CAP as u64)
    {
        return res;
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = to_bytes(body, CAP).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let packed = if bytes.len() > ASIDE {
        let b = bytes.clone();
        tokio::task::spawn_blocking(move || pack(&b))
            .await
            .ok()
            .flatten()
    } else {
        pack(&bytes)
    };
    let Some(packed) = packed else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let h = &mut parts.headers;
    h.remove(header::CONTENT_LENGTH);
    h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    h.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    Response::from_parts(parts, Body::from(packed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use http_body_util::BodyExt;
    use std::io::Read;
    use tower::ServiceExt;

    async fn ask(path: &str, encoding: &str) -> (Option<HeaderValue>, Vec<u8>) {
        let long = || async { axum::Json(vec!["Eine Folge"; 40_000]) };
        let app = Router::new()
            .route("/items", get(long))
            .route("/auth/users", get(long))
            .route("/short", get(|| async { axum::Json("ok") }))
            .route("/text", get(|| async { "x".repeat(9_000) }))
            .layer(axum::middleware::from_fn(json));
        let req = Request::get(path).header("accept-encoding", encoding);
        let r = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let packed = r.headers().get(header::CONTENT_ENCODING).cloned();
        let body = r.into_body().collect().await.unwrap().to_bytes();
        (packed, body.to_vec())
    }

    #[tokio::test]
    async fn a_long_answer_is_packed_for_who_takes_it() {
        let (none, plain) = ask("/items", "br, gzip;q=0").await;
        assert!(none.is_none());
        let (gz, body) = ask("/items", "gzip, deflate, br").await;
        assert_eq!(gz.unwrap(), "gzip");
        assert!(body.len() * 10 < plain.len());
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&body[..])
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out, plain);
    }

    #[tokio::test]
    async fn short_answers_sign_ins_and_other_kinds_stay_as_they_are() {
        for path in ["/short", "/auth/users", "/text"] {
            assert!(ask(path, "gzip").await.0.is_none(), "{path}");
        }
    }
}
