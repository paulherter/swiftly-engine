//! AcoustID on the admin music page (D6): `GET /admin/music/acoustid` (status), `PUT
//! /admin/music/acoustid/key` (the admin's own AcoustID key, stored sealed, never returned),
//! `GET /admin/music/acoustid/unsure` (candidates below the score for automatic use) and
//! `POST /admin/music/acoustid/unsure/{id}/accept`. Only administrators.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::routing::{get, post};
use engine_domain::acoustid::{AcoustCounts, AcoustRow};
use engine_domain::{EngineError, Id, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

/// What the server tells about the AcoustID job.
#[derive(Debug, Clone, Default)]
pub struct AcoustStatus {
    pub key_set: bool,
    /// This ffmpeg can make fingerprints.
    pub fingerprints_possible: bool,
    /// `bad_key` or `unreachable` when the last lookup failed that way.
    pub problem: Option<String>,
    pub counts: AcoustCounts,
}

/// The server side of the AcoustID job: key, status, uncertain list, accept.
pub trait AcoustAdmin: Send + Sync {
    fn status(&self) -> Result<AcoustStatus>;
    /// Stores the key sealed; the job uses it from its next round on.
    fn set_key(&self, key: &str) -> Result<()>;
    fn unsure(&self, limit: u32) -> Result<Vec<AcoustRow>>;
    /// `false`: nothing uncertain for this file.
    fn accept(&self, file_id: Id) -> Result<bool>;
}

type Svc = Option<Extension<Arc<dyn AcoustAdmin>>>;
type Out = std::result::Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/admin/music/acoustid", &["GET"], get(show)),
        (
            "/admin/music/acoustid/key",
            &["PUT"],
            axum::routing::put(save_key).layer(DefaultBodyLimit::max(4 * 1024)),
        ),
        ("/admin/music/acoustid/unsure", &["GET"], get(unsure)),
        (
            "/admin/music/acoustid/unsure/{id}/accept",
            &["POST"],
            post(accept),
        ),
    ]
}

async fn admin(
    st: &V1State,
    a: &Authed,
    svc: Svc,
) -> std::result::Result<Arc<dyn AcoustAdmin>, ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    svc.map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

async fn run<T: Send + 'static>(
    f: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

async fn show(State(st): State<V1State>, a: Authed, svc: Svc) -> Out {
    let s = admin(&st, &a, svc).await?;
    let v = run(move || s.status()).await?;
    let c = v.counts;
    Ok(Json(json!({
        "keySet": v.key_set,
        "fingerprintsPossible": v.fingerprints_possible,
        "problem": v.problem,
        "matched": c.matched + c.accepted,
        "unsure": c.unsure,
        "noMatch": c.no_match,
        "failed": c.failed,
        "skipped": c.skipped,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct KeyBody {
    key: String,
}

/// AcoustID client keys are short letters and digits.
pub(crate) fn key_ok(k: &str) -> bool {
    (4..=64).contains(&k.len()) && k.chars().all(|c| c.is_ascii_alphanumeric())
}

async fn save_key(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    V1Json(b): V1Json<KeyBody>,
) -> Out {
    let s = admin(&st, &a, svc).await?;
    let key = b.key.trim().to_owned();
    if !key_ok(&key) {
        return Err(ApiError(EngineError::invalid(
            "key",
            "this is not an AcoustID key",
        )));
    }
    run(move || s.set_key(&key)).await?;
    Ok(Json(json!({ "keySet": true })))
}

async fn unsure(State(st): State<V1State>, a: Authed, svc: Svc) -> Out {
    let s = admin(&st, &a, svc).await?;
    let rows = run(move || s.unsure(200)).await?;
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let c = r.candidate.as_ref()?;
            Some(json!({
                "fileId": r.file_id.to_string(),
                "fileName": r.file_name,
                "score": c.score,
                "title": c.title,
                "artist": c.artist,
                "album": c.album,
                "recordingId": c.recording_id,
                "releaseId": c.release_id,
            }))
        })
        .collect();
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
struct RawId(String);

async fn accept(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    let s = admin(&st, &a, svc).await?;
    let id = id
        .parse::<Id>()
        .map_err(|_| ApiError(EngineError::NotFound))?;
    if run(move || s.accept(id)).await? {
        Ok(Json(json!({ "accepted": true })))
    } else {
        Err(ApiError(EngineError::NotFound))
    }
}

#[cfg(test)]
mod tests {
    use super::key_ok;

    #[test]
    fn keys_are_short_letters_and_digits() {
        assert!(key_ok("abcDEF1234"));
        assert!(!key_ok(""));
        assert!(!key_ok("abc"));
        assert!(!key_ok("two words"));
        assert!(!key_ok("key=1&x"));
    }
}
