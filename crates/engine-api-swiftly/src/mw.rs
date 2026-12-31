//! Base middleware of v1: request id (also in error bodies), security headers, `no-store`,
//! CORS and the 30 s timeout (not for what may take long, see [`takes_long`]).

use std::sync::OnceLock;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::error::{REQUEST_ID, sentence};
use swiftly_proto::v1::ErrorBody;

/// The methods of the route table (plus OPTIONS), for the preflight answer: a route that uses
/// PUT or PATCH must be reachable from the web UI, and nothing else is promised.
fn allowed_methods() -> &'static str {
    static M: OnceLock<String> = OnceLock::new();
    M.get_or_init(|| {
        let mut all: Vec<&str> = crate::route_table()
            .into_iter()
            .flat_map(|(_, m)| m.iter().copied())
            .collect();
        all.push("OPTIONS");
        all.sort_unstable();
        all.dedup();
        all.join(", ")
    })
}

/// The `Origin` to echo in `Access-Control-Allow-Origin`: the server's own origin or the
/// published one (the same rule as the event socket). Any other web page gets no CORS headers
/// and so can not read answers or send credentials. Native apps send no `Origin` and need none.
fn allowed_origin(req: &Request) -> Option<HeaderValue> {
    let origin = req.headers().get(header::ORIGIN)?;
    let cfg = req.extensions().get::<crate::LiveConfig>()?;
    crate::ws::origin_ok(req.headers(), cfg).then(|| origin.clone())
}

/// `GET`/`HEAD`/`OPTIONS` of `/swiftly/v1/play/{id}/...?sig=<value>`: the one place any origin may read.
fn open_play_request(req: &Request) -> bool {
    let m = req.uri().path();
    let ok_method = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let signed = req.uri().query().is_some_and(|q| {
        q.split('&')
            .any(|kv| kv.strip_prefix("sig=").is_some_and(|v| !v.is_empty()))
    });
    ok_method
        && signed
        && (m.starts_with("/play/") || m.starts_with("/swiftly/v1/play/"))
        && !m.contains("..")
}

/// A response extension: the handler chose its own `Cache-Control` (immutable pictures) and the
/// base layer must not replace it with `no-store`.
#[derive(Clone, Copy)]
pub struct KeepCache;

/// Routes whose handler may legitimately take long before the head (a transcode waiting for its
/// first segment, a big export, a held live connection): they keep no request timeout, here and in the guard around
/// every API (engine-server's isolate.rs). One list: an inner limit once ended what the outer one let run.
pub fn takes_long(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.starts_with("/videos/")
        || p.starts_with("/audio/")
        || p.starts_with("/socket")
        || p.starts_with("/livestreams/")
        || p.contains("/images/")
        || p.contains("/stream")
        || p.contains("/download")
        || p.contains("/file")
        || p.contains("/hls")
        || p.contains("/play")
        || p.contains("/live")
        || p.contains("/subtitles")
        || p.contains("/trickplay")
        || p.contains("/transcode")
        || p.contains("/backup")
        || p.contains("/support-bundle")
        || p.contains("/export")
        || p.contains("/events")
        || p.contains("/import")
        // Taking out a large library.
        || p.contains("/admin/libraries/")
        || p.ends_with("/setup/libraries")
        || p.contains("/upload")
        // Loads a plugin from its address first.
        || p.ends_with("/plugins/check")
}

/// A path for the log: a long part or one with a digit may be the secret of a link and is left out.
pub fn plain_path(path: &str) -> String {
    let part = |p: &str| {
        let plain = p == "v1" || p.len() <= 24 && !p.bytes().any(|b| b.is_ascii_digit());
        if plain {
            p.to_owned()
        } else {
            "…".to_owned()
        }
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// The answer to a request that was ended: like every other error it says why.
fn too_slow(request_id: String) -> Response {
    let body = ErrorBody {
        code: "timed_out".into(),
        message: sentence("timed_out").unwrap_or_default().into(),
        request_id,
        number: crate::error_numbers::number("timed_out", "").map(Into::into),
        number_page: None,
    };
    (StatusCode::REQUEST_TIMEOUT, axum::Json(body)).into_response()
}

pub async fn base(State(limit): State<Duration>, req: Request, next: Next) -> Response {
    let id = engine_auth::fresh_id().to_string();
    let allow_origin = allowed_origin(&req);
    let open_play = open_play_request(&req);
    let method = req.method().clone();
    let mut res = if method == Method::OPTIONS {
        let mut r = StatusCode::NO_CONTENT.into_response();
        let h = r.headers_mut();
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(allowed_methods()),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Authorization, Content-Type, X-Swiftly-Setup-Token, X-CSRF-Token, X-Swiftly-Session"),
        );
        h.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("3600"),
        );
        r
    } else {
        let long = takes_long(req.uri().path());
        let asked = plain_path(req.uri().path());
        let run = REQUEST_ID.scope(id.clone(), next.run(req));
        if long {
            run.await
        } else {
            match tokio::time::timeout(limit, run).await {
                Ok(r) => r,
                Err(_) => {
                    tracing::warn!(%method, path = %asked, ?limit, request = %id, "a request took too long and was ended");
                    too_slow(id.clone())
                }
            }
        }
    };
    let keep_cache = res.extensions().get::<KeepCache>().is_some();
    let status = res.status();
    let h = res.headers_mut();
    if let Some(o) = allow_origin {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
    }
    // A cast receiver (another origin) reads a signed play address: the signature is the permission.
    if open_play
        && (method == Method::OPTIONS || status.is_success() || status == StatusCode::NOT_MODIFIED)
    {
        h.insert(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("*"),
        );
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"),
        );
        if method == Method::OPTIONS {
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, HEAD, OPTIONS"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Range"),
            );
        }
    }
    h.append(header::VARY, HeaderValue::from_static("Origin"));
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if !keep_cache {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if is_json(h) {
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
        );
    }
    // The Swiftly marker (CLIENT-CONTRACT.md section 12): one round trip tells an app that this is
    // a Swiftly engine, on the Jellyfin routes too. Jellyfin SDKs ignore unknown headers.
    h.insert(
        HeaderName::from_static(swiftly_proto::SWIFTLY_MARKER_HEADER),
        HeaderValue::from_static(swiftly_proto::SWIFTLY_MARKER_VALUE),
    );
    if let Ok(v) = HeaderValue::from_str(&id) {
        h.insert(HeaderName::from_static("x-request-id"), v);
    }
    res
}

/// JSON answers (also `problem+json`) get the strict policy; pictures and streams do not.
fn is_json(h: &axum::http::HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| {
            c.starts_with("application/json") || c.starts_with("application/problem+json")
        })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::routing::any;
    use tower::ServiceExt;

    async fn asked(path: &str) -> (StatusCode, String) {
        let slow = || async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "done"
        };
        let app = Router::new()
            .route("/admin/import", any(slow))
            .route("/admin/import/libraries", any(slow))
            .route("/items", any(slow))
            .layer(axum::middleware::from_fn_with_state(
                Duration::from_millis(50),
                base,
            ));
        let req = Request::post(path).body(Body::empty()).unwrap();
        let r = app.oneshot(req).await.unwrap();
        let status = r.status();
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// Beta 1 ended the look at a large old server after 30 s, with an empty answer.
    #[tokio::test]
    async fn a_move_from_an_old_server_is_never_ended_for_taking_long() {
        for path in ["/admin/import", "/admin/import/libraries"] {
            assert_eq!(asked(path).await, (StatusCode::OK, "done".into()), "{path}");
        }
    }

    #[tokio::test]
    async fn a_request_that_is_ended_says_why() {
        let (status, body) = asked("/items").await;
        assert_eq!(status, StatusCode::REQUEST_TIMEOUT);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["code"], "timed_out");
        assert_eq!(v["message"], sentence("timed_out").unwrap());
        assert_ne!(v["requestId"], "");
    }

    #[test]
    fn a_secret_in_a_path_is_not_logged() {
        assert_eq!(
            plain_path("/swiftly/v1/admin/import"),
            "/swiftly/v1/admin/import"
        );
        assert_eq!(plain_path("/invites/Ab3dEf"), "/invites/…");
        assert_eq!(
            plain_path("/invites/abcdefghijklmnopqrstuvwxyz"),
            "/invites/…"
        );
    }
}
