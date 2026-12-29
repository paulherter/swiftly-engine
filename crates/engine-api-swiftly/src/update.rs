//! The "Aktualisieren" admin page, backend only: `GET|PUT /admin/update`,
//! `POST /admin/update/check` and `POST /admin/update/run`. Administrators only. Without an update service (tests, builds that
//! have none) the answer says `available: false` and the actions answer 404.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::routing::{get, post};
use engine_domain::EngineError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json};
use crate::{Entry, V1State, blocking};

/// What the admin page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateView {
    pub current: String,
    pub latest: Option<String>,
    /// `current`, `outdated`, `unknown`, `off`, `needs_image`, `failed` or `ready` (downloaded, restart pending).
    pub state: &'static str,
    /// Why the state is what it is (`disabled`, `no_source`, `check_failed`, `bad_signature`, ...).
    pub reason: Option<&'static str>,
    /// Unix ms of the last look at the release list.
    pub checked_at: Option<i64>,
    pub release_url: Option<String>,
    /// The daily check is on.
    pub check: bool,
    /// Automatic updates at night are on.
    pub auto: bool,
    /// The version that is downloaded and waits for the restart, or the newest this container can run.
    pub downloaded: Option<String>,
    /// A version the launcher gave up on (it did not start).
    pub failed_version: Option<String>,
    /// The oldest image the newest release runs on, when it needs a newer image than this one.
    pub needs_image: Option<String>,
    /// While automatic updates are on and a newer version waits: why it has not run yet
    /// (`too_new`, `waiting_for_night`, `playing`, `busy`, `blocked`, `unavailable`).
    pub auto_wait: Option<&'static str>,
    /// An update runs right now.
    pub progress: Option<UpdateProgress>,
}

/// How far a running update is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateProgress {
    /// `downloading`, `checking`, `saving` (the database copy) or `restarting`.
    pub phase: &'static str,
    /// Bytes of the download; 0 when not known.
    pub done: u64,
    pub total: u64,
}

/// Why an action was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// German text for the admin.
    Refused(String),
    Failed(String),
}

pub type Fut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The server's update service as the API sees it.
pub trait UpdateHost: Send + Sync {
    fn view(&self) -> UpdateView;
    /// Changes the switches; `None` leaves one as it is.
    fn set(&self, check: Option<bool>, auto: Option<bool>) -> UpdateView;
    /// Looks at the release list now (at most once a minute; a second call returns the last result).
    fn check_now(&self) -> Fut<UpdateView>;
    /// Starts the update in the background; the view shows its progress.
    fn run(&self) -> Fut<Result<UpdateView, UpdateError>>;
}

type Host = Option<Extension<Arc<dyn UpdateHost>>>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/admin/update",
            &["GET", "PUT"],
            get(show).put(change).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/update/check",
            &["POST"],
            post(check).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/update/run",
            &["POST"],
            post(run).layer(DefaultBodyLimit::max(1024)),
        ),
    ]
}

async fn admin(st: &V1State, a: Authed) -> Result<(), ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await
}

fn json_of(v: &UpdateView) -> Value {
    json!({
        "available": true,
        "current": v.current,
        "latest": v.latest,
        "state": v.state,
        "reason": v.reason,
        "checkedAt": v.checked_at,
        "releaseUrl": v.release_url,
        "check": v.check,
        "auto": v.auto,
        "downloaded": v.downloaded,
        "failedVersion": v.failed_version,
        "needsImage": v.needs_image,
        "autoWait": v.auto_wait,
        "progress": v.progress.as_ref().map(|p| json!({"phase": p.phase, "done": p.done, "total": p.total})),
    })
}

async fn show(State(st): State<V1State>, host: Host, a: Authed) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Ok(Json(json!({ "available": false })));
    };
    Ok(Json(json_of(&h.view())))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    check: Option<bool>,
    auto: Option<bool>,
}

async fn change(
    State(st): State<V1State>,
    host: Host,
    a: Authed,
    V1Json(b): V1Json<Change>,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    Ok(Json(json_of(&h.set(b.check, b.auto))))
}

async fn check(State(st): State<V1State>, host: Host, a: Authed) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    Ok(Json(json_of(&h.check_now().await)))
}

/// `POST /admin/update/run`: starts the update (download, checks, database snapshot, restart) and
/// answers at once; `GET /admin/update` shows how far it is and why it failed. Pressing again while
/// it runs changes nothing. 400 with a German sentence when there is nothing to start.
async fn run(State(st): State<V1State>, host: Host, a: Authed) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    match h.run().await {
        Ok(v) => {
            let mut j = json_of(&v);
            j["started"] = json!(true);
            Ok(Json(j))
        }
        Err(UpdateError::Refused(why)) => Err(invalid(&why)),
        Err(UpdateError::Failed(_)) => Err(ApiError(EngineError::Io("update failed".into()))),
    }
}
