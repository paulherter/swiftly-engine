//! The web UI, embedded (ARCHITECTURE.md 2.10). The app is a single-page app with a hash
//! router, so only `index.html` needs a route: `/web/` and `/web/index.html`. Hashed files under
//! `_app/immutable/` never change and are cached for a year; everything else revalidates.
//! Every answer carries the security headers.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Mutex, PoisonError};

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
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

/// Text files of the bundle, packed once on their first request and kept: about a quarter of the size on the line.
static PACKED: Mutex<Option<HashMap<String, (Bytes, String)>>> = Mutex::new(None);

fn packs(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default();
    ["js", "css", "html", "svg", "json", "webmanifest"].contains(&end)
}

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

/// The packed file and its type; `None` when there is no such file.
fn packed(path: &str) -> Option<(Bytes, String)> {
    let kept = || PACKED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = kept().as_ref().and_then(|m| m.get(path)) {
        return Some(f.clone());
    }
    let f = Dist::get(path)?;
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&f.data).ok()?;
    let out = (
        Bytes::from(z.finish().ok()?),
        f.metadata.mimetype().to_owned(),
    );
    // Only files of the bundle get here, so the map can not grow beyond it.
    kept()
        .get_or_insert_default()
        .insert(path.to_owned(), out.clone());
    Some(out)
}

fn file(path: &str, asked: &HeaderMap) -> Response {
    let mut r = whole_or_packed(path, takes_gzip(asked) && packs(path));
    if packs(path) {
        r.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    r
}

fn whole_or_packed(path: &str, gzip: bool) -> Response {
    let found = if gzip {
        packed(path)
    } else {
        Dist::get(path).map(|f| {
            let mime = f.metadata.mimetype().to_owned();
            (Bytes::from(f.data.into_owned()), mime)
        })
    };
    let Some((data, mime)) = found else {
        return secure(StatusCode::NOT_FOUND.into_response());
    };
    let cache = if path.starts_with(IMMUTABLE_PREFIX) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut r = Response::new(axum::body::Body::from(data));
    if gzip {
        r.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if let Ok(v) = HeaderValue::from_str(&mime) {
        r.headers_mut().insert(header::CONTENT_TYPE, v);
    }
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    secure(r)
}

async fn index(asked: HeaderMap) -> Response {
    file("index.html", &asked)
}

// Looks up the embedded web bundle (rust-embed), never the file system.
// rustfmt would move the allow marker off the signature line.
#[rustfmt::skip]
async fn asset(axum::extract::Path(path): axum::extract::Path<String>, asked: HeaderMap) -> Response { // lint-security: allow SEC-26
    if path.split('/').any(|s| s == ".." || s.is_empty()) {
        return secure(StatusCode::NOT_FOUND.into_response());
    }
    file(&path, &asked)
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
    async fn text_goes_out_packed_to_who_takes_it() {
        use std::io::Read;
        let ask = |encoding: &'static str| async move {
            let req = Request::get("/web/index.html").header("accept-encoding", encoding);
            let r = router()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(r.headers()[header::VARY], "Accept-Encoding");
            assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
            assert_secure(&r);
            let packed = r.headers().get(header::CONTENT_ENCODING).cloned();
            (
                packed,
                r.into_body().collect().await.unwrap().to_bytes().to_vec(),
            )
        };
        let (none, plain) = ask("br, gzip;q=0").await;
        assert!(none.is_none());
        // Twice: made, then kept.
        for _ in 0..2 {
            let (gz, body) = ask("gzip, deflate, br").await;
            assert_eq!(gz.unwrap(), "gzip");
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(&body[..])
                .read_to_end(&mut out)
                .unwrap();
            assert_eq!(out, plain);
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
