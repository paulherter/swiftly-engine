//! The web UI, embedded (ARCHITECTURE.md 2.10). The app is a single-page app with a hash
//! router, so only `index.html` needs a route: `/web/` and `/web/index.html`. Hashed files under
//! `_app/immutable/` never change and are cached for a year; everything else revalidates.
//! Every answer carries the security headers.

use axum::Router;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "dist/"]
struct Dist;

/// Where the app lives.
pub const MOUNT: &str = "/web";

pub const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval' https://www.gstatic.com; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob: https://image.tmdb.org; media-src 'self' blob:; worker-src 'self' blob:; connect-src 'self'; \
font-src 'self' blob: data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'";

pub const COOP: &str = "same-origin";
pub const COEP: &str = "require-corp";

const IMMUTABLE_PREFIX: &str = "_app/immutable/";

fn secure(mut r: Response) -> Response {
    let h = r.headers_mut();
    let set = |h: &mut axum::http::HeaderMap, k: HeaderName, v: &'static str| {
        h.insert(k, HeaderValue::from_static(v));
    };
    set(h, header::CONTENT_SECURITY_POLICY, CSP);
    set(h, header::REFERRER_POLICY, "no-referrer");
    set(h, header::X_FRAME_OPTIONS, "DENY");
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Cross-origin isolation (R9): SharedArrayBuffer for threaded WASM (libass, software decoders). Every file
    // the page loads is same-origin (posters are proxied), so `require-corp` blocks nothing of ours.
    set(
        h,
        HeaderName::from_static("cross-origin-opener-policy"),
        COOP,
    );
    set(
        h,
        HeaderName::from_static("cross-origin-embedder-policy"),
        COEP,
    );
    set(
        h,
        HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    );
    r
}

fn file(path: &str) -> Response {
    let Some(f) = Dist::get(path) else {
        return secure(StatusCode::NOT_FOUND.into_response());
    };
    let cache = if path.starts_with(IMMUTABLE_PREFIX) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mime = f.metadata.mimetype().to_owned();
    let mut r = Response::new(axum::body::Body::from(f.data.into_owned()));
    if let Ok(v) = HeaderValue::from_str(&mime) {
        r.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    secure(r)
}

async fn index() -> Response {
    file("index.html")
}

// Looks up the embedded web bundle (rust-embed), never the file system.
// rustfmt would move the allow marker off the signature line.
#[rustfmt::skip]
async fn asset(axum::extract::Path(path): axum::extract::Path<String>) -> Response { // lint-security: allow SEC-26
    if path.split('/').any(|s| s == ".." || s.is_empty()) {
        return secure(StatusCode::NOT_FOUND.into_response());
    }
    file(&path)
}

async fn to_slash() -> Response {
    secure(Redirect::permanent("/web/").into_response())
}

/// `GET /` opens the web interface (temporary: the place may change, the root stays the front door).
async fn root() -> Response {
    secure(Redirect::temporary("/web/").into_response())
}

/// Routes for `/`, `/web`, `/web/`, `/web/index.html` and the built files. Merge into the main router.
pub fn router() -> Router {
    Router::new()
        .route("/", get(root))
        .route("/web", get(to_slash))
        .route("/web/", get(index))
        .route("/web/index.html", get(index))
        .route("/web/{*path}", get(asset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn get_path(p: &str) -> Response {
        router()
            .oneshot(Request::get(p).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn assert_secure(r: &Response) {
        let h = r.headers();
        assert_eq!(h[header::CONTENT_SECURITY_POLICY], CSP);
        assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h["cross-origin-opener-policy"], "same-origin");
        assert_eq!(h["cross-origin-embedder-policy"], "require-corp");
        assert_eq!(h["cross-origin-resource-policy"], "same-origin");
    }

    #[tokio::test]
    async fn index_is_html_uncached_and_secured() {
        for p in ["/web/", "/web/index.html"] {
            let r = get_path(p).await;
            assert_eq!(r.status(), StatusCode::OK, "{p}");
            assert!(
                r.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with("text/html")
            );
            assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
            assert_secure(&r);
            let body = r.into_body().collect().await.unwrap().to_bytes();
            assert!(String::from_utf8_lossy(&body).contains("<html"));
        }
    }

    #[tokio::test]
    async fn bare_mount_redirects_and_unknown_is_404_with_headers() {
        let r = get_path("/web").await;
        assert_eq!(r.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(r.headers()[header::LOCATION], "/web/");
        assert_secure(&r);
        let r = get_path("/web/nope.js").await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        assert_secure(&r);
        assert_eq!(
            get_path("/web/a/../b").await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn the_root_redirects_to_the_web_interface() {
        let r = get_path("/").await;
        assert_eq!(r.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(r.headers()[header::LOCATION], "/web/");
        assert_secure(&r);
    }

    #[test]
    fn csp_never_allows_unsafe_eval() {
        assert!(!CSP.contains("'unsafe-eval'"));
        assert!(CSP.contains("frame-ancestors 'none'"));
    }

    #[test]
    fn csp_allows_no_inline_script_and_no_other_origin() {
        let dir = |name: &str| {
            CSP.split(';')
                .map(str::trim)
                .find(|d| d.starts_with(name))
                .unwrap_or_default()
                .to_owned()
        };
        let script = dir("script-src");
        // One script host: Google's Cast sender SDK (the Chromecast button); nothing inline, no wildcard.
        assert!(!script.contains("'unsafe-inline'"));
        assert_eq!(
            script,
            "script-src 'self' 'wasm-unsafe-eval' https://www.gstatic.com"
        );
        assert_eq!(dir("connect-src"), "connect-src 'self'");
        assert_eq!(dir("media-src"), "media-src 'self' blob:");
        // One image host more: TMDB (the thumbnails of "Bild wählen"). Music covers come through
        // the engine's own cover route, so the cover archive hosts are not listed.
        assert_eq!(
            dir("img-src"),
            "img-src 'self' data: blob: https://image.tmdb.org"
        );
        assert!(CSP.starts_with("default-src 'self';"));
        assert!(!CSP.contains('*'));
    }
}
