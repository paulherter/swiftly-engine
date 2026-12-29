//! The answer envelope: XML (the default), `f=json` or `f=jsonp`.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Map, Value, json};

use crate::params::{Fail, Params};
use crate::xml;

/// The Subsonic API version this server speaks.
pub const API_VERSION: &str = "1.16.1";

#[derive(Debug, Clone)]
pub enum Format {
    Xml,
    Json,
    Jsonp(String),
}

impl Format {
    pub fn of(p: &Params) -> Format {
        match p.get("f").unwrap_or("xml") {
            "json" => Format::Json,
            "jsonp" => {
                // The callback goes into a script: letters, digits, `_`, `.` and `$` only.
                let cb = p.get("callback").unwrap_or("callback");
                if !cb.is_empty()
                    && cb.len() <= 64
                    && cb
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'))
                {
                    Format::Jsonp(cb.to_owned())
                } else {
                    Format::Json
                }
            }
            _ => Format::Xml,
        }
    }
}

/// The image tag when built by the Dockerfile (`SWIFTLY_VERSION`), else the crate version
/// (same rule as `engine_server::VERSION`, which this crate cannot depend on).
const SERVER_VERSION: &str = match option_env!("SWIFTLY_VERSION") {
    Some(v) => match v.as_bytes() {
        b"" | b"dev" => env!("CARGO_PKG_VERSION"),
        _ => v,
    },
    None => env!("CARGO_PKG_VERSION"),
};

fn envelope(status: &str, payload: Map<String, Value>) -> Value {
    let mut o = Map::new();
    o.insert("status".into(), json!(status));
    o.insert("version".into(), json!(API_VERSION));
    o.insert("type".into(), json!("Swiftly"));
    o.insert("serverVersion".into(), json!(SERVER_VERSION));
    o.insert("openSubsonic".into(), json!(true));
    o.extend(payload);
    Value::Object(o)
}

/// An `ok` answer; `payload` is an object whose members join the envelope.
pub fn ok(format: &Format, payload: Value) -> Response {
    let map = match payload {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    render(format, &envelope("ok", map))
}

pub fn failed(format: &Format, f: &Fail) -> Response {
    let mut m = Map::new();
    m.insert(
        "error".into(),
        json!({"code": f.code, "message": f.message}),
    );
    render(format, &envelope("failed", m))
}

fn render(format: &Format, env: &Value) -> Response {
    let (kind, body) = match format {
        Format::Xml => ("text/xml; charset=utf-8", xml::document(env)),
        Format::Json => (
            "application/json; charset=utf-8",
            json!({"subsonic-response": env}).to_string(),
        ),
        Format::Jsonp(cb) => (
            "application/javascript; charset=utf-8",
            format!("{cb}({})", json!({"subsonic-response": env})),
        ),
    };
    let mut res = Response::new(Body::from(body));
    *res.status_mut() = StatusCode::OK;
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}
