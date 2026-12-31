//! What the server says while it starts. The port is open before the database is, and after an update
//! the database may need a while to take its new shape: nobody should take that for a dead server.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// The `code` of the Swiftly API until the server is ready.
pub const STARTING: &str = "starting";

const DE: [&str; 2] = [
    "Swiftly startet",
    "Nach einem Update baut der Server zuerst seine Daten um. Das kann etwas dauern. Diese Seite lädt von selbst neu.",
];
const EN: [&str; 2] = [
    "Swiftly is starting",
    "After an update the server first converts its data. This can take a moment. This page reloads by itself.",
];

/// Every answer until `boot` has finished: 503 for all, a page for a browser, one word for `/health`
/// and the error shape of the Swiftly API for every app, on the Jellyfin and music routes too.
pub fn answer(req: &Request<Body>) -> Response {
    let path = req.uri().path();
    let own_api = path.contains("/swiftly/v1/");
    let browser = req.method() == Method::GET && says(req.headers(), header::ACCEPT, "text/html");
    let (kind, body) = if !own_api && browser {
        ("text/html; charset=utf-8", page(req.headers()))
    } else if !own_api && path.ends_with("/health") {
        ("text/plain; charset=utf-8", "Migrating".to_owned())
    } else {
        let body = serde_json::json!({
            "code": STARTING,
            "message": "Der Server startet gerade. Nach einem Update kann das etwas dauern.",
            "requestId": "",
            "number": "E208",
        });
        ("application/json", body.to_string())
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-store"),
            (header::RETRY_AFTER, "5"),
        ],
        body,
    )
        .into_response()
}

fn says(h: &HeaderMap, name: header::HeaderName, what: &str) -> bool {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains(what))
}

fn page(h: &HeaderMap) -> String {
    let german = h
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("de"));
    let (lang, [title, text]) = if german { ("de", DE) } else { ("en", EN) };
    format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"color-scheme\" content=\"dark\"><meta http-equiv=\"refresh\" content=\"5\">\
         <title>{title}</title><style>body{{margin:0;min-height:100vh;display:grid;place-content:center;\
         padding:24px;box-sizing:border-box;background:#0A0A0B;color:#fff;font:16px/1.5 system-ui,sans-serif;\
         text-align:center}}h1{{font-size:25px;font-weight:400;margin:0 0 8px}}p{{margin:0;max-width:26em}}\
         </style></head><body><main role=\"status\"><h1>{title}</h1><p>{text}</p></main></body></html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(path: &str, headers: &[(&str, &str)]) -> (Response, String) {
        let mut req = Request::builder().uri(path);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut r = answer(&req.body(Body::empty()).unwrap());
        assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.headers()["retry-after"], "5");
        assert_eq!(r.headers()["cache-control"], "no-store");
        let body = std::mem::replace(r.body_mut(), Body::empty());
        let bytes = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        (r, String::from_utf8(bytes.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn a_browser_reads_that_the_server_starts_and_asks_again() {
        let html = ("accept", "text/html,application/xhtml+xml");
        let (r, de) = ask("/web/", &[html, ("accept-language", "de-DE,de;q=0.9")]).await;
        assert_eq!(r.headers()["content-type"], "text/html; charset=utf-8");
        assert!(de.contains(DE[0]) && de.contains(DE[1]) && de.contains("lang=\"de\""));
        assert!(de.contains("http-equiv=\"refresh\""));
        let (_, en) = ask("/", &[html, ("accept-language", "en-US,de;q=0.5")]).await;
        assert!(en.contains(EN[0]) && !en.contains(DE[0]));
    }

    #[tokio::test]
    async fn an_app_reads_a_code_and_the_health_check_one_word() {
        for path in [
            "/swiftly/v1/system",
            "/swiftly/v1/health",
            "/System/Info/Public",
            "/Users/AuthenticateByName",
            "/jellyfin/Items",
            "/rest/ping.view",
        ] {
            let (r, body) = ask(path, &[("accept", "*/*")]).await;
            assert_eq!(r.headers()["content-type"], "application/json", "{path}");
            let j: serde_json::Value = serde_json::from_str(&body).expect(path);
            assert_eq!(j["code"], STARTING, "{path}");
            assert_eq!(j["number"], "E208", "{path}");
            assert!(j["message"].as_str().is_some_and(|m| !m.is_empty()));
        }
        for path in ["/health", "/jellyfin/health"] {
            let (_, body) = ask(path, &[("accept", "*/*")]).await;
            assert_eq!(body, "Migrating", "{path}");
        }
    }
}
