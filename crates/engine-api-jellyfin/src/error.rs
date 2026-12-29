//! Jellyfin error shapes: 401/403/404 with an empty body, 400 as ProblemDetails, 429 with
//! `Retry-After`. Nothing internal ever reaches the body.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_domain::EngineError;

#[derive(Debug)]
pub struct ApiError(pub EngineError);

impl From<EngineError> for ApiError {
    fn from(e: EngineError) -> Self {
        ApiError(e)
    }
}

pub fn bad_request(detail: &str) -> ApiError {
    ApiError(EngineError::invalid("request", detail))
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self.0 {
            EngineError::NotFound | EngineError::Offline { .. } => {
                StatusCode::NOT_FOUND.into_response()
            }
            EngineError::Forbidden => StatusCode::FORBIDDEN.into_response(),
            // Jellyfin's SecurityException: 403 with the reason as plain text.
            EngineError::Denied(why) => (StatusCode::FORBIDDEN, why).into_response(),
            EngineError::Unauthenticated => StatusCode::UNAUTHORIZED.into_response(),
            EngineError::Invalid { message, .. } => {
                let body = serde_json::json!({
                    "type": "https://tools.ietf.org/html/rfc9110#section-15.5.1",
                    "title": "One or more validation errors occurred.",
                    "status": 400,
                    "detail": message,
                });
                let mut r = (StatusCode::BAD_REQUEST, body.to_string()).into_response();
                r.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/problem+json"),
                );
                r
            }
            EngineError::Overloaded { retry_after } => {
                let mut r = StatusCode::SERVICE_UNAVAILABLE.into_response();
                if let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                r
            }
            EngineError::External { provider }
                if provider == engine_livetv::hdhomerun::BUSY_PROVIDER =>
            {
                let mut r = (
                    StatusCode::SERVICE_UNAVAILABLE,
                    engine_livetv::hdhomerun::BUSY_TEXT,
                )
                    .into_response();
                r.headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                r
            }
            EngineError::Busy { retry_after } => {
                let secs = retry_after.as_secs().max(1);
                let mut r = (
                    StatusCode::TOO_MANY_REQUESTS,
                    "The server is busy. Try again shortly.",
                )
                    .into_response();
                if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                r
            }
            other => {
                tracing::error!(error = %other, "request failed");
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }
    }
}
