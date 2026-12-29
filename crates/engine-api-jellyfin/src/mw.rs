//! Base middleware: request id, security headers, `no-store` on JSON, CORS (SECURITY.md 2.10,
//! 2.11), the 30 s timeout (streams and images exempt) and the redacted request log.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::redact::redact_query;

const ALLOW_HEADERS: &str =
    "Authorization, X-Emby-Authorization, X-Emby-Token, X-MediaBrowser-Token, Content-Type";

/// Streams and images run as long as the client reads; everything else has the time limit.
fn exempt_from_timeout(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.starts_with("/videos/") || p.starts_with("/audio/") || p.contains("/images/")
}

/// Jellyfin answers every origin (`AllowAnyOrigin`, any method and header) and never allows
/// credentials: third-party web clients (Jellyfin Web forks, Seerr's browser) depend on that, and
/// the token travels in a header, not a cookie. Same here: `*`, no credentials.
const ALLOW_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, HEAD, OPTIONS";

fn cors(h: &mut HeaderMap) {
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
}

pub async fn base(State(limit): State<Duration>, req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().map(redact_query).unwrap_or_default();
    let id = engine_auth::fresh_id().to_string();
    let mut res = if method == Method::OPTIONS {
        // CORS preflight, answered before routing; no credentials mode.
        let mut r = StatusCode::NO_CONTENT.into_response();
        let h = r.headers_mut();
        h.insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static(ALLOW_METHODS),
        );
        h.insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static(ALLOW_HEADERS),
        );
        h.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("3600"),
        );
        r
    } else if exempt_from_timeout(&path) {
        next.run(req).await
    } else {
        match tokio::time::timeout(limit, next.run(req)).await {
            Ok(r) => r,
            Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
        }
    };
    let h = res.headers_mut();
    cors(h);
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    // The Swiftly marker (CLIENT-CONTRACT.md section 12): one round trip tells an app that this is
    // a Swiftly engine, on the Jellyfin routes too. Jellyfin SDKs ignore unknown headers.
    h.insert(
        HeaderName::from_static(swiftly_proto::SWIFTLY_MARKER_HEADER),
        HeaderValue::from_static(swiftly_proto::SWIFTLY_MARKER_VALUE),
    );
    if let Ok(v) = HeaderValue::from_str(&id) {
        h.insert(HeaderName::from_static("x-request-id"), v);
    }
    let json = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| {
            c.starts_with("application/json") || c.starts_with("application/problem+json")
        });
    if json {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
        );
    }
    let path = crate::redact::redact_path(&path);
    tracing::debug!(%method, %path, %query, status = res.status().as_u16(), request_id = %id, "request");
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use tower::ServiceExt;

    async fn slow() -> &'static str {
        tokio::time::sleep(Duration::from_millis(300)).await;
        "late"
    }

    #[tokio::test]
    async fn slow_requests_time_out_but_streams_and_images_do_not() {
        let app = Router::new()
            .route("/slow", get(slow))
            .route("/videos/x/stream", get(slow))
            .route("/items/x/images/primary", get(slow))
            .layer(axum::middleware::from_fn_with_state(
                Duration::from_millis(50),
                base,
            ));
        let call = |uri: &'static str| {
            let app = app.clone();
            async move {
                app.oneshot(
                    Request::builder()
                        .uri(uri)
                        .body(axum::body::Body::empty())
                        .unwrap_or_default(),
                )
                .await
                .map(|r| r.status())
            }
        };
        assert_eq!(call("/slow").await.ok(), Some(StatusCode::REQUEST_TIMEOUT));
        assert_eq!(call("/videos/x/stream").await.ok(), Some(StatusCode::OK));
        assert_eq!(
            call("/items/x/images/primary").await.ok(),
            Some(StatusCode::OK)
        );
    }
}
