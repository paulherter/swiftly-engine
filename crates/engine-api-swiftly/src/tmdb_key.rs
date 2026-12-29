//! `GET|PUT|DELETE /admin/metadata/tmdb`: the TMDB key on the settings page. The key goes in and is
//! stored sealed; it never comes back, only whether one is set. `DELETE` forgets it.

use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::routing::get;
use engine_core::Session;
use engine_domain::{EngineError, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

/// Where the server keeps the sealed TMDB key (the same place the setup wizard writes to).
pub trait TmdbKeyStore: Send + Sync {
    fn is_set(&self) -> Result<bool>;
    /// True when this release has a key built in that is not switched off: TMDB runs on it whenever
    /// no own key is saved.
    fn built_in(&self) -> bool {
        false
    }
    /// Stores the key sealed. It applies at the next start.
    fn set(&self, key: &str) -> Result<()>;
    /// Forgets the saved key; without one this changes nothing. It applies at the next start.
    fn clear(&self) -> Result<()>;
}

pub(crate) fn routes() -> Vec<Entry> {
    vec![(
        "/admin/metadata/tmdb",
        &["GET", "PUT", "DELETE"],
        get(show)
            .put(save)
            .delete(forget)
            .layer(DefaultBodyLimit::max(4 * 1024)),
    )]
}

type Store = Option<Extension<Arc<dyn TmdbKeyStore>>>;

async fn admin_store(
    st: &V1State,
    a: &Authed,
    store: Store,
) -> std::result::Result<Arc<dyn TmdbKeyStore>, ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    store
        .map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

fn answer(set: bool, built_in: bool) -> Json<Value> {
    // The key is read once at the start, so a new one is used after the next restart.
    // `builtIn`: no own key, so TMDB runs on the key shipped with the release.
    Json(json!({ "set": set, "builtIn": built_in && !set, "appliesAtNextStart": true }))
}

async fn show(
    State(st): State<V1State>,
    a: Authed,
    store: Store,
) -> std::result::Result<Json<Value>, ApiError> {
    let s = admin_store(&st, &a, store).await?;
    let built_in = s.built_in();
    let set = tokio::task::spawn_blocking(move || s.is_set())
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))??;
    Ok(answer(set, built_in))
}

/// Who saved or removed the key, for the activity log.
async fn note(st: &V1State, who: Session, what: &'static str) -> std::result::Result<(), ApiError> {
    blocking(&st.core, move |c| {
        c.note_tmdb_key(&who, what);
        Ok(())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Body {
    key: String,
}

async fn save(
    State(st): State<V1State>,
    a: Authed,
    store: Store,
    V1Json(b): V1Json<Body>,
) -> std::result::Result<Json<Value>, ApiError> {
    let s = admin_store(&st, &a, store).await?;
    let key = b.key.trim().to_owned();
    if !crate::setup::tmdb_key_ok(&key) {
        return Err(ApiError(EngineError::invalid(
            "key",
            "this is not a TMDB key",
        )));
    }
    tokio::task::spawn_blocking(move || s.set(&key))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))??;
    note(&st, a.session, "saved").await?;
    Ok(answer(true, false))
}

async fn forget(
    State(st): State<V1State>,
    a: Authed,
    store: Store,
) -> std::result::Result<Json<Value>, ApiError> {
    let s = admin_store(&st, &a, store).await?;
    let built_in = s.built_in();
    let had_one = tokio::task::spawn_blocking(move || {
        let had_one = s.is_set()?;
        s.clear()?;
        Ok::<_, EngineError>(had_one)
    })
    .await
    .map_err(|_| ApiError(EngineError::Io("task failed".into())))??;
    if had_one {
        note(&st, a.session, "removed").await?;
    }
    Ok(answer(false, built_in))
}
