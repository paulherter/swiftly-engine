//! Case-insensitive input (ARCHITECTURE.md 2.1): the path is lower-cased before routing (all
//! routes are registered in lower case), `/jellyfin`, `/emby` and `/mediabrowser` prefixes are
//! stripped, query keys and JSON body keys are matched ignoring case.

use std::convert::Infallible;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{FromRequestParts, Query};
use axum::http::request::Parts;
use axum::http::{Request, Uri};
use axum::response::Response;
use engine_domain::Id;
use serde::de::DeserializeOwned;
use tower::Service;

use crate::error::{ApiError, bad_request};

/// The path as the client sent it (for the log of unknown routes).
#[derive(Debug, Clone)]
pub struct OriginalPath(pub String);

#[derive(Clone)]
pub struct Rewrite<S>(pub S);

pub const PREFIXES: [&str; 3] = ["/jellyfin", "/emby", "/mediabrowser"];

pub fn rewrite_path(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    let mut p = lower.as_str();
    for prefix in PREFIXES {
        if let Some(rest) = p.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            p = rest;
            break;
        }
    }
    let p = p.trim_end_matches('/');
    if p.is_empty() {
        "/".to_owned()
    } else {
        p.to_owned()
    }
}

impl<S> Service<Request<Body>> for Rewrite<S>
where
    S: Service<Request<Body>, Response = Response, Error = Infallible>,
{
    type Response = Response;
    type Error = Infallible;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, mut req: Request<Body>) -> Self::Future {
        let original = req.uri().path().to_owned();
        let new_path = rewrite_path(&original);
        let pq = match req.uri().query() {
            Some(q) => format!("{new_path}?{q}"),
            None => new_path,
        };
        let mut parts = req.uri().clone().into_parts();
        if let Ok(pq) = pq.parse() {
            parts.path_and_query = Some(pq);
            if let Ok(uri) = Uri::from_parts(parts) {
                *req.uri_mut() = uri;
            }
        }
        req.extensions_mut().insert(OriginalPath(original));
        self.0.call(req)
    }
}

/// Parsed query with case-insensitive keys; comma lists and repeated keys both work.
#[derive(Debug, Clone, Default)]
pub struct Q(Vec<(String, String)>);

impl Q {
    pub fn of(uri: &axum::http::Uri) -> Q {
        Q(Query::<Vec<(String, String)>>::try_from_uri(uri)
            .map(|q| q.0)
            .unwrap_or_default())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .flat_map(|(_, v)| v.split(','))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// A list the way Jellyfin sends names (`Genres`, `Studios`, `Tags`): only `|` separates, a
    /// comma is part of the name ("Action, Adventure").
    pub fn pipe_list(&self, key: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key))
            .flat_map(|(_, v)| v.split('|'))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// Every parameter as sent.
    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn id(&self, key: &str) -> Result<Option<Id>, ApiError> {
        match self.get(key).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => Id::from_hex(v)
                .map(Some)
                .map_err(|_| bad_request(&format!("invalid {key}"))),
        }
    }

    pub fn ids(&self, key: &str) -> Result<Vec<Id>, ApiError> {
        self.list(key)
            .iter()
            .map(|v| Id::from_hex(v).map_err(|_| bad_request(&format!("invalid {key}"))))
            .collect()
    }

    /// Like [`Q::ids`] for a filter: a value that is no id is left out, as in Jellyfin. When none is
    /// left the answer is an id nothing has, so a list asked for one bad id is empty, never full.
    pub fn known_ids(&self, key: &str) -> Vec<Id> {
        let raw = self.list(key);
        let ids: Vec<Id> = raw.iter().filter_map(|v| Id::from_hex(v).ok()).collect();
        if ids.is_empty() && !raw.is_empty() {
            return vec![Id::from_bytes([0; 16])];
        }
        ids
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.get(key)
            .and_then(|v| match v.to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            })
    }

    pub fn u32(&self, key: &str) -> Result<Option<u32>, ApiError> {
        match self.get(key).filter(|v| !v.is_empty()) {
            None => Ok(None),
            Some(v) => v
                .parse()
                .map(Some)
                .map_err(|_| bad_request(&format!("invalid {key}"))),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Q {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Q::of(&parts.uri))
    }
}

/// The whole numbers in the bodies of `PlaybackInfo` and the play reports.
const NUMBER_KEYS: [&str; 7] = [
    "MaxStreamingBitrate",
    "StartTimeTicks",
    "AudioStreamIndex",
    "SubtitleStreamIndex",
    "MaxAudioChannels",
    "PositionTicks",
    "VolumeLevel",
];

/// Parses a JSON body with case-insensitive top-level keys. `known` are the canonical
/// (PascalCase) names; every key that matches one ignoring case is renamed to it.
/// An empty body is `{}`.
///
/// Whole numbers sent as text are read as numbers, as Jellyfin does: its web client sends the
/// chosen sound and subtitle track as `"1"` and `"-1"` when a film is started from its page.
pub fn ci_json<T: DeserializeOwned>(body: &[u8], known: &[&str]) -> Result<T, ApiError> {
    let mut value: serde_json::Value = if body.iter().all(u8::is_ascii_whitespace) {
        serde_json::Value::Object(Default::default())
    } else {
        serde_json::from_slice(body).map_err(|_| bad_request("invalid JSON body"))?
    };
    if let serde_json::Value::Object(map) = &mut value {
        let keys: Vec<String> = map.keys().cloned().collect();
        for k in keys {
            if let Some(canon) = known.iter().find(|c| c.eq_ignore_ascii_case(&k))
                && *canon != k
                && let Some(v) = map.remove(&k)
            {
                map.entry((*canon).to_owned()).or_insert(v);
            }
        }
        for key in NUMBER_KEYS {
            // An empty text is "not set" in Jellyfin.
            match map.get_mut(key) {
                Some(serde_json::Value::String(s)) if s.is_empty() => {
                    map.remove(key);
                }
                Some(v) => {
                    if let Some(n) = v.as_str().and_then(|s| s.parse::<i64>().ok()) {
                        *v = n.into();
                    }
                }
                None => {}
            }
        }
    }
    serde_json::from_value(value).map_err(|e| bad_request(&e.to_string()))
}

/// A path id: 32 hex digits, dashes tolerated. Not a string, so no handler takes a free path.
#[derive(Debug, Clone, Copy)]
pub struct PId(pub Id);

impl<'de> serde::Deserialize<'de> for PId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Id::from_hex(&s).map(PId).map_err(serde::de::Error::custom)
    }
}

/// An API key from the path: 1 to 200 printable ASCII characters, never a file path.
#[derive(Debug, Clone)]
pub struct PKey(pub String);

impl<'de> serde::Deserialize<'de> for PKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty() || s.len() > 200 || !s.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(serde::de::Error::custom("bad key"));
        }
        Ok(PKey(s))
    }
}

/// A short lower-case word from the path (image type, container extension): `[a-z0-9]{1,16}`.
#[derive(Debug, Clone)]
pub struct Word(pub String);

impl<'de> serde::Deserialize<'de> for Word {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty() || s.len() > 16 || !s.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(serde::de::Error::custom("bad word"));
        }
        Ok(Word(s.to_ascii_lowercase()))
    }
}

/// A name from the path (studio, person, task id): 1 to 200 characters, no control characters,
/// never a file path (no `/`, `\`, or `..`).
#[derive(Debug, Clone)]
pub struct PName(pub String);

impl<'de> serde::Deserialize<'de> for PName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let bad = s.is_empty()
            || s.chars().count() > 200
            || s.chars().any(|c| c.is_control() || c == '/' || c == '\\')
            || s.contains("..");
        if bad {
            return Err(serde::de::Error::custom("bad name"));
        }
        Ok(PName(s))
    }
}
