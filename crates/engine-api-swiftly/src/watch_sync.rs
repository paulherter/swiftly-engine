//! What a person watched, kept equal with Simkl: `GET|PUT|DELETE /me/watch-sync`,
//! `POST /me/watch-sync/simkl/start` (asks for the code the person allows at simkl.com) and
//! `GET|PUT /admin/watch-sync` (the id of the app at Simkl). Tokens never leave the server.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::routing::{get, post};
use engine_domain::{EngineError, Id};
use engine_scrobble::simkl::{Count, Simkl};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    let small = DefaultBodyLimit::max(4 * 1024);
    vec![
        (
            "/me/watch-sync",
            &["GET", "PUT", "DELETE"],
            get(show).put(save).delete(unlink).layer(small),
        ),
        (
            "/me/watch-sync/simkl/start",
            &["POST"],
            post(start).layer(small),
        ),
        (
            "/admin/watch-sync",
            &["GET", "PUT"],
            get(admin_show).put(admin_save).layer(small),
        ),
    ]
}

type Svc = Option<Extension<Simkl>>;

fn svc(s: Svc) -> Result<Simkl, ApiError> {
    s.map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

async fn off<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn counted(c: Count) -> Value {
    json!({ "films": c.films, "episodes": c.episodes })
}

async fn answer(s: Simkl, user: Id) -> Result<Json<Value>, ApiError> {
    let v = off(move || s.view(user)).await?;
    Ok(Json(json!({ "services": [{
        "service": engine_scrobble::simkl::SERVICE,
        "available": v.available,
        "state": v.state,
        "username": v.username,
        "code": v.code.as_ref().map(|c| &c.user_code),
        "url": v.code.as_ref().map(|c| &c.url),
        "codeEndsAt": v.code.as_ref().map(|c| c.ends_at),
        "toServer": v.look.map(|l| counted(l.to_server)),
        "toService": v.look.map(|l| counted(l.to_simkl)),
        "lastOkAt": v.last_ok_at,
        "lastError": v.last_error,
    }] })))
}

async fn show(a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    answer(svc(s)?, a.session.user.id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Save {
    /// `true`: the yes to the numbers, or going on; `false`: pause.
    simkl_enabled: Option<bool>,
    #[serde(default)]
    sync_now: bool,
}

async fn save(a: Authed, s: Svc, V1Json(b): V1Json<Save>) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let user = a.session.user.id;
    let me = s.clone();
    off(move || {
        match b.simkl_enabled {
            Some(true) => me.resume(user)?,
            Some(false) => me.pause(user)?,
            None => {}
        }
        if b.sync_now {
            me.sync_now(user);
        }
        Ok(())
    })
    .await?;
    answer(s, user).await
}

async fn start(a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let user = a.session.user.id;
    s.start(user).await.map_err(ApiError)?;
    answer(s, user).await
}

async fn unlink(a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let user = a.session.user.id;
    s.unlink(user).await.map_err(ApiError)?;
    answer(s, user).await
}

async fn admin_check(st: &V1State, a: &Authed) -> Result<(), ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.require_admin(&s)).await
}

async fn admin_answer(s: Simkl) -> Result<Json<Value>, ApiError> {
    let id = off(move || Ok(s.client_id())).await?;
    Ok(Json(json!({ "simklClientId": id })))
}

async fn admin_show(State(st): State<V1State>, a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    admin_check(&st, &a).await?;
    admin_answer(svc(s)?).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdminBody {
    simkl_client_id: String,
}

async fn admin_save(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Json(b): V1Json<AdminBody>,
) -> Result<Json<Value>, ApiError> {
    admin_check(&st, &a).await?;
    let s = svc(s)?;
    let me = s.clone();
    off(move || me.set_client_id(&b.simkl_client_id)).await?;
    admin_answer(s).await
}
