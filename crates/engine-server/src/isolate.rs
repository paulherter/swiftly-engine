//! A panic costs one request or one job, never the server (OPS-1, G15).
//!
//! - [`install_panic_hook`] logs every panic (thread, place, message) through `tracing`.
//! - [`guard`] runs every request in its own task: a panicking handler answers 500 and the
//!   connection, the listener and every other request go on.
//! - [`guard_with`] (what `guard` uses) also adds the three plain security headers to every answer,
//!   sheds load (at most `max_in_flight` requests run until their response head is ready, the next
//!   gets `503` with `Retry-After`) and ends a handler that never answers (`handler_timeout`).
//!   Neither limit touches a body that is already streaming: a long download, HLS or music stream
//!   holds no permit and no timer once its headers are out.
//! - [`supervised`] runs one blocking background pass and turns a panic into `None`, so the loop
//!   around it carries on with the next pass.
//! - [`forever`] runs an async background loop and starts it again after a panic, so a bad answer
//!   from a tuner, Radarr or Lidarr costs one pass, never the loop until the next restart.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tower::ServiceExt;

/// Router-wide limits (see [`guard_with`]).
#[derive(Debug, Clone, Copy)]
pub struct ReqLimits {
    /// Requests in flight until their response head is ready. A normal home server (a few dozen
    /// devices) stays far below; the connection cap is 1,024.
    pub max_in_flight: usize,
    /// A handler that has not produced a response head after this long is cancelled (408).
    /// Streams, downloads, images and live routes are exempt (see [`exempt_from_timeout`]).
    pub handler_timeout: Duration,
}

impl Default for ReqLimits {
    fn default() -> Self {
        ReqLimits {
            max_in_flight: 512,
            handler_timeout: Duration::from_secs(300),
        }
    }
}

/// Routes whose handler may legitimately take long before the head (a transcode waiting for its
/// first segment, a big export, a held live connection): they keep no request timeout.
fn exempt_from_timeout(path: &str) -> bool {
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
        || p.contains("/upload")
}

/// The plain browser protections every answer carries unless a handler set its own.
fn add_security_headers(res: &mut Response) {
    let h = res.headers_mut();
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        // The web's connect page scans the QR code with the camera, so only this origin may use it.
        (
            "permissions-policy",
            "camera=(self), microphone=(), geolocation=(), payment=(), usb=()",
        ),
    ] {
        h.entry(HeaderName::from_static(name))
            .or_insert(HeaderValue::from_static(value));
    }
}

/// `503` + `Retry-After: 1` for a request the server has no room for right now.
fn overloaded() -> Response {
    let mut r = (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::RETRY_AFTER, "1"),
        ],
        "Server busy, try again in a moment",
    )
        .into_response();
    add_security_headers(&mut r);
    r
}

/// Logs panics as errors and keeps the process alive (the default hook prints to stderr only,
/// where the support bundle can not see it). Release builds unwind (no `panic = "abort"`).
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let place = info
            .location()
            .map_or_else(String::new, |l| format!("{}:{}", l.file(), l.line()));
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-text panic".into());
        tracing::error!(
            thread = thread.name().unwrap_or("unnamed"),
            at = %place,
            "panic: {msg}; the server keeps running"
        );
    }));
}

fn internal_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        "Internal error",
    )
        .into_response()
}

/// Wraps `router` so every request runs in its own task. A panic in the handler becomes a
/// `500 Internal error` for that request only.
pub fn guard(router: Router) -> Router {
    guard_with(router, ReqLimits::default())
}

/// [`guard`] with explicit limits.
pub fn guard_with(router: Router, limits: ReqLimits) -> Router {
    let permits = Arc::new(Semaphore::new(limits.max_in_flight));
    Router::new().fallback(move |req: Request<Body>| {
        let router = router.clone();
        let permits = Arc::clone(&permits);
        async move {
            let Ok(permit) = permits.try_acquire_owned() else {
                return overloaded();
            };
            let exempt = exempt_from_timeout(req.uri().path());
            let run = async move {
                // The permit lives until the response head is ready, never while a body streams.
                let res = if exempt {
                    router.oneshot(req).await.into_response()
                } else {
                    match tokio::time::timeout(limits.handler_timeout, router.oneshot(req)).await {
                        Ok(r) => r.into_response(),
                        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
                    }
                };
                drop(permit);
                res
            };
            let mut res = match tokio::spawn(run).await {
                Ok(res) => res,
                Err(e) => {
                    tracing::error!(error = %e, "a request handler panicked; answered 500");
                    internal_error()
                }
            };
            add_security_headers(&mut res);
            res
        }
    })
}

/// Runs one blocking pass of a background loop. `None` when it panicked (logged).
pub async fn supervised<T: Send + 'static>(
    name: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    match tokio::task::spawn_blocking(f).await {
        Ok(v) => Some(v),
        Err(e) => {
            tracing::error!(job = name, error = %e, "a background pass panicked; the next one runs as usual");
            None
        }
    }
}

/// Pause before a panicked background loop starts again.
const RESTART_AFTER: Duration = Duration::from_secs(30);

/// Runs the async loop `make` builds and builds it again after a panic (logged, then a pause).
/// A loop that returns normally ends for good.
pub fn forever<F, Fut>(name: &'static str, make: F) -> tokio::task::JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    forever_after(name, RESTART_AFTER, make)
}

fn forever_after<F, Fut>(
    name: &'static str,
    pause: Duration,
    mut make: F,
) -> tokio::task::JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        loop {
            match tokio::spawn(make()).await {
                Err(e) if e.is_panic() => {
                    tracing::error!(job = name, "a background loop panicked; it starts again");
                    tokio::time::sleep(pause).await;
                }
                _ => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use axum::routing::get;

    #[tokio::test]
    async fn a_panicked_loop_starts_again_and_a_finished_one_stays_ended() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let runs = Arc::new(AtomicU32::new(0));
        let r = Arc::clone(&runs);
        let h = forever_after("test loop", Duration::from_millis(5), move || {
            let n = r.fetch_add(1, Ordering::SeqCst);
            async move {
                if n < 2 {
                    panic!("bad answer {n}");
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(5), h)
            .await
            .expect("the loop ends after its third run")
            .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 3);
    }

    fn app(max: usize, timeout: Duration) -> Router {
        let r = Router::new()
            .route(
                "/park",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    "ok"
                }),
            )
            .route("/hang", get(std::future::pending::<&'static str>))
            .route(
                "/stream/hang",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    "late"
                }),
            )
            .route("/fast", get(|| async { "ok" }));
        guard_with(
            r,
            ReqLimits {
                max_in_flight: max,
                handler_timeout: timeout,
            },
        )
    }

    fn req(p: &str) -> Request<Body> {
        Request::get(p).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn limits_shed_load_with_503_and_retry_after() {
        let a = app(2, Duration::from_secs(5));
        let (a1, a2, a3) = (a.clone(), a.clone(), a.clone());
        let t1 = tokio::spawn(async move { a1.oneshot(req("/park")).await.unwrap() });
        let t2 = tokio::spawn(async move { a2.oneshot(req("/park")).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = std::time::Instant::now();
        let r = a3.oneshot(req("/fast")).await.unwrap();
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.headers()[header::RETRY_AFTER], "1");
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(t1.await.unwrap().status(), StatusCode::OK);
        assert_eq!(t2.await.unwrap().status(), StatusCode::OK);
        // The permits are back.
        assert_eq!(
            a.oneshot(req("/fast")).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn limits_cancel_a_hung_handler_but_not_a_stream_route() {
        let a = app(8, Duration::from_millis(100));
        let r = a.clone().oneshot(req("/hang")).await.unwrap();
        assert_eq!(r.status(), StatusCode::REQUEST_TIMEOUT);
        // A route on the exempt list may take longer than the limit.
        let r = a.oneshot(req("/stream/hang")).await.unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn headers_are_added_unless_the_handler_set_its_own() {
        let a = app(8, Duration::from_secs(5));
        let r = a.oneshot(req("/fast")).await.unwrap();
        let h = r.headers();
        assert_eq!(h["x-content-type-options"], "nosniff");
        assert_eq!(h["referrer-policy"], "no-referrer");
        assert!(
            h["permissions-policy"]
                .to_str()
                .unwrap()
                .contains("camera=(self)")
        );
    }
}
