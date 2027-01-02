//! The "Aufgaben" and "Sicherungen" admin pages: `GET /admin/tasks`, `POST /admin/tasks/{name}/run`
//! and `/cancel` over the server's real job runner, and the database backups (list, create now,
//! download, restore). Every route is administrator only. Without a runner or backup service
//! (tests, builds that have none) the lists are empty and the actions answer 404.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, extract::DefaultBodyLimit};
use engine_api_jellyfin::tasks::{
    CancelOutcome, NightWindow, RunOutcome, TaskHost, TaskInfo, TaskTrigger,
};
use engine_core::Session;
use engine_domain::EngineError;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

/// One database backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    /// The file name without `.db`; the only handle the routes accept.
    pub id: String,
    pub created_ms: i64,
    pub bytes: u64,
    /// `auto`, `manual`, `update` (before a new version) or `restore` (copy made before a restore).
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupError {
    /// A backup runs already.
    Busy,
    NotFound,
    /// The file is no usable backup; the text is German and shown to the admin.
    Invalid(String),
    Failed(String),
}

/// What the server answers after a restore was prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreInfo {
    /// The copy of the current database that was made first.
    pub safety_copy: BackupInfo,
}

/// The second place for the backups (`/backups`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondPlace {
    pub folder: String,
    /// `ok`, `missing`, `same_disk`, `full`, `not_writable`, `failed` or `no_answer`.
    pub state: &'static str,
    pub newest_ms: Option<i64>,
    /// Backups that are not in the first place (those of a lost server, say). They are downloaded
    /// and restored like the others.
    pub only_there: Vec<BackupInfo>,
}

/// The server's backup folder as the API sees it. All methods block.
pub trait BackupHost: Send + Sync {
    fn list(&self) -> Vec<BackupInfo>;
    /// How the second place is doing.
    fn second(&self) -> Option<SecondPlace> {
        None
    }
    /// The recovery code of this server, a secret.
    fn recovery_code(&self) -> Option<String> {
        None
    }
    /// The services whose stored key can not be read (a backup of another server was restored).
    fn unreadable(&self) -> Vec<String> {
        Vec::new()
    }
    /// Takes the recovery code of the old server and restarts. `false`: it is in use already.
    fn enter_code(&self, _code: &str) -> Result<bool, BackupError> {
        Err(BackupError::NotFound)
    }
    /// Hours between automatic backups and how many days/weeks are kept (for the page text).
    fn schedule(&self) -> (u64, usize, usize);
    fn create(&self) -> Result<BackupInfo, BackupError>;
    /// The file of a backup, for the download.
    fn file(&self, id: &str) -> Option<std::path::PathBuf>;
    /// Checks the backup, keeps the current database as a backup, stages the restore and asks the
    /// server to restart (it swaps the files at start).
    fn restore(&self, id: &str) -> Result<RestoreInfo, BackupError>;
}

/// The one path value of these routes: a task key or a backup name, matched against the host's
/// own list and never used as a path.
#[derive(Deserialize)]
struct Named {
    #[serde(alias = "name")]
    id: String,
}

type Tasks = Option<Extension<Arc<dyn TaskHost>>>;
type Backups = Option<Extension<Arc<dyn BackupHost>>>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/admin/tasks", &["GET"], get(list)),
        (
            "/admin/tasks/night-window",
            &["PUT"],
            put(set_window).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/tasks/{name}/run",
            &["POST"],
            post(run).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/tasks/{name}/cancel",
            &["POST"],
            post(cancel).layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/backups",
            &["GET", "POST"],
            get(backups)
                .post(backup_now)
                .layer(DefaultBodyLimit::max(1024)),
        ),
        (
            "/admin/backups/recovery-code",
            &["GET", "POST"],
            get(recovery_code)
                .post(enter_code)
                .layer(DefaultBodyLimit::max(1024)),
        ),
        ("/admin/backups/{id}/download", &["GET"], get(download)),
        (
            "/admin/backups/{id}/restore",
            &["POST"],
            post(restore).layer(DefaultBodyLimit::max(4 * 1024)),
        ),
    ]
}

async fn admin(st: &V1State, a: Authed) -> Result<(), ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await
}

/// A stable word for the group a task is shown under; the German `category` stays for old readers.
fn category_key(task: &str) -> &'static str {
    match task {
        "scan" | "metadata" => "library",
        "keyframes" | "subtitles" | "trickplay" | "segments" | "chapter-images" | "optimize" => {
            "media"
        }
        _ => "maintenance",
    }
}

/// When the task starts, as data a client can word in any language.
fn schedule_json(t: &TaskInfo) -> Value {
    match t.trigger {
        TaskTrigger::Interval { secs } => json!({"kind": "interval", "secs": secs}),
        TaskTrigger::Night { start_minute } => {
            json!({"kind": "night", "startMinute": start_minute, "window": t.trigger_window})
        }
        TaskTrigger::OnChange => json!({"kind": "change"}),
    }
}

fn task_json(t: &TaskInfo) -> Value {
    json!({
        "categoryKey": category_key(&t.key),
        "schedule": schedule_json(t),
        "key": t.key,
        "name": t.name,
        "description": t.description,
        "category": t.category,
        "trigger": t.trigger.as_str(),
        "triggerText": t.trigger_text,
        "state": t.state.as_str(),
        "progress": t.progress.map(|(done, total)| json!({ "done": done, "total": total })),
        "last": t.last.as_ref().map(|r| json!({
            "startedAt": r.started_ms,
            "durationMs": r.duration_ms,
            "ok": r.ok,
            "error": r.error,
            "errorText": r.error_text,
        })),
        "stats": t.stats.as_ref().map(|s| json!({
            "done": s.done,
            "todo": s.todo,
            "failed": s.failed,
            "failures": s.failures.iter().map(|f| json!({
                "title": f.title,
                "reason": f.reason,
                "reasonText": f.reason_text,
            })).collect::<Vec<_>>(),
            "nextWindow": t.next_ms,
            "countedAt": s.counted_ms,
        })),
        "warning": t.warning,
        "nextRunAt": t.next_ms,
        "canRun": t.can_run,
        "canCancel": t.can_cancel,
    })
}

/// `GET /admin/tasks`: the server's background jobs with trigger, last run and next run.
async fn list(State(st): State<V1State>, tasks: Tasks, a: Authed) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let (list, night) = match tasks {
        Some(Extension(h)) => tokio::task::spawn_blocking(move || (h.tasks(), h.night_window()))
            .await
            .map_err(|_| ApiError(EngineError::Io("task failed".into())))?,
        None => (Vec::new(), None),
    };
    Ok(Json(json!({
        "tasks": list.iter().map(task_json).collect::<Vec<_>>(),
        "nightWindow": night.map(window_json),
    })))
}

fn window_json(w: NightWindow) -> Value {
    json!({"startMinute": w.start_minute, "endMinute": w.end_minute, "fixed": w.fixed})
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WindowBody {
    start_minute: u32,
    end_minute: u32,
}

/// `PUT /admin/tasks/night-window`: when the night tasks run. Applies at once and is kept.
async fn set_window(
    State(st): State<V1State>,
    tasks: Tasks,
    a: Authed,
    V1Json(b): V1Json<WindowBody>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let w = blocking(&st.core, move |c| {
        c.require_admin(&s)?;
        let Some(Extension(h)) = tasks else {
            return Err(EngineError::NotFound);
        };
        h.set_night_window(b.start_minute, b.end_minute)?;
        c.audit(&s, "night-window", &(b.start_minute, b.end_minute));
        h.night_window().ok_or(EngineError::NotFound)
    })
    .await?;
    Ok(Json(window_json(w)))
}

/// `POST /admin/tasks/{name}/run`: starts the job once. 202 `{started: true}`; a job that runs
/// already answers 200 `{started: false, reason: "already_running"}` and nothing starts.
async fn run(
    State(st): State<V1State>,
    tasks: Tasks,
    V1Path(Named { id: name }): V1Path<Named>,
    a: Authed,
) -> Result<Response, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = tasks else {
        return Err(EngineError::NotFound.into());
    };
    let out = tokio::task::spawn_blocking(move || h.run(&name))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?;
    Ok(match out {
        RunOutcome::Started => {
            (StatusCode::ACCEPTED, Json(json!({ "started": true }))).into_response()
        }
        RunOutcome::AlreadyRunning => (
            StatusCode::OK,
            Json(json!({ "started": false, "reason": "already_running" })),
        )
            .into_response(),
        RunOutcome::Unknown => return Err(EngineError::NotFound.into()),
    })
}

/// `POST /admin/tasks/{name}/cancel`: stops a running job that can be stopped.
async fn cancel(
    State(st): State<V1State>,
    tasks: Tasks,
    V1Path(Named { id: name }): V1Path<Named>,
    a: Authed,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = tasks else {
        return Err(EngineError::NotFound.into());
    };
    let out = tokio::task::spawn_blocking(move || h.cancel(&name))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?;
    match out {
        CancelOutcome::Cancelled => Ok(Json(json!({ "cancelled": true }))),
        CancelOutcome::NotRunning => {
            Ok(Json(json!({ "cancelled": false, "reason": "not_running" })))
        }
        CancelOutcome::Unsupported => {
            Ok(Json(json!({ "cancelled": false, "reason": "unsupported" })))
        }
        CancelOutcome::Unknown => Err(EngineError::NotFound.into()),
    }
}

fn backup_json(b: &BackupInfo) -> Value {
    json!({
        "id": b.id,
        "createdAt": b.created_ms,
        "bytes": b.bytes,
        "reason": b.reason,
    })
}

/// `GET /admin/backups`: the backup files, newest first, the automatic schedule, the second place and
/// the services whose stored key can not be read.
async fn backups(
    State(st): State<V1State>,
    host: Backups,
    a: Authed,
) -> Result<Json<Value>, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Ok(Json(json!({ "backups": [], "available": false })));
    };
    let (mut list, second, locked, (every, daily, weekly)) =
        tokio::task::spawn_blocking(move || (h.list(), h.second(), h.unreadable(), h.schedule()))
            .await
            .map_err(|_| ApiError(EngineError::Io("task failed".into())))?;
    let there = second.as_ref().map_or(&[][..], |s| &s.only_there);
    list.extend_from_slice(there);
    list.sort_by_key(|b| std::cmp::Reverse(b.created_ms));
    let rows: Vec<Value> = list
        .iter()
        .map(|b| {
            let mut v = backup_json(b);
            v["place"] = json!(if there.contains(b) {
                "second"
            } else {
                "config"
            });
            v
        })
        .collect();
    Ok(Json(json!({
        "available": true,
        "backups": rows,
        "secondPlace": second.map(|s| json!({
            "folder": s.folder,
            "state": s.state,
            "newestAt": s.newest_ms,
        })),
        "unreadableKeys": locked,
        "everyHours": every,
        "keepDaily": daily,
        "keepWeekly": weekly,
    })))
}

/// `POST /admin/backups`: one backup now. 201 with the new file; 409 when one is being made.
async fn backup_now(
    State(st): State<V1State>,
    host: Backups,
    a: Authed,
) -> Result<Response, ApiError> {
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    let r = tokio::task::spawn_blocking(move || h.create())
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?;
    match r {
        Ok(b) => Ok((
            StatusCode::CREATED,
            Json(json!({ "backup": backup_json(&b) })),
        )
            .into_response()),
        Err(e) => Err(backup_error(e)),
    }
}

/// The words of the system, the database and the engine for a disk without room.
fn no_room(why: &str) -> bool {
    let why = why.to_lowercase();
    ["disk full", "disk is full", "no space left", "quota"]
        .iter()
        .any(|w| why.contains(w))
}

fn backup_error(e: BackupError) -> ApiError {
    match e {
        BackupError::NotFound => EngineError::NotFound.into(),
        BackupError::Busy => invalid("Es läuft schon eine Sicherung."),
        BackupError::Invalid(why) => invalid(&why),
        BackupError::Failed(why) if no_room(&why) => ApiError(EngineError::DiskFull),
        BackupError::Failed(_) => ApiError(EngineError::Io("backup failed".into())),
    }
}

#[derive(Deserialize)]
struct CodeBody {
    code: String,
}

/// `GET /admin/backups/recovery-code`: the code that makes the stored service keys readable again
/// after a restore on another machine. It is a secret; who asked goes to the activity log.
async fn recovery_code(
    State(st): State<V1State>,
    host: Backups,
    a: Authed,
) -> Result<Response, ApiError> {
    let who = a.session.clone();
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    let code = tokio::task::spawn_blocking(move || h.recovery_code())
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .ok_or(EngineError::NotFound)?;
    note(&st, who, "recovery code shown").await?;
    let mut res = Json(json!({ "code": code })).into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

/// `POST /admin/backups/recovery-code` with `{"code": "..."}`: the code of the old server. Answers
/// `{"restarting": true}`; `false` when this server uses it already.
async fn enter_code(
    State(st): State<V1State>,
    host: Backups,
    a: Authed,
    V1Json(body): V1Json<CodeBody>,
) -> Result<Json<Value>, ApiError> {
    let who = a.session.clone();
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    let new = tokio::task::spawn_blocking(move || h.enter_code(&body.code))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(backup_error)?;
    note(&st, who, "recovery code entered").await?;
    Ok(Json(json!({ "restarting": new })))
}

/// Who took or put back the data of everybody: the activity log.
async fn note(st: &V1State, who: Session, what: impl Into<String>) -> Result<(), ApiError> {
    let what = what.into();
    blocking(&st.core, move |c| {
        c.note_backup(&who, &what);
        Ok(())
    })
    .await
}

/// `GET /admin/backups/{id}/download`: the file itself.
async fn download(
    State(st): State<V1State>,
    host: Backups,
    V1Path(Named { id }): V1Path<Named>,
    a: Authed,
) -> Result<Response, ApiError> {
    let who = a.session.clone();
    admin(&st, a).await?;
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    let name = id.clone();
    let path = tokio::task::spawn_blocking(move || h.file(&name))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .ok_or(EngineError::NotFound)?;
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError(EngineError::NotFound))?;
    note(&st, who, format!("downloaded {id}")).await?;
    let len = file.metadata().await.map(|m| m.len()).ok();
    // 256 KB at a time: a backup can be gigabytes.
    let stream = futures_util::stream::unfold(file, |mut f| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 256 * 1024];
        match f.read(&mut buf).await {
            Ok(0) | Err(_) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(buf)), f))
            }
        }
    });
    let mut res = axum::body::Body::from_stream(stream).into_response();
    let h = res.headers_mut();
    if let Some(l) = len {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(l));
    }
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.sqlite3"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{id}.db\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreBody {
    /// Must be `true`: the page asks first, a bare POST restores nothing.
    confirm: bool,
}

/// `POST /admin/backups/{id}/restore` with `{"confirm": true}`: checks the file, keeps the
/// current database as a backup, and restarts the server, which then starts with the old data.
async fn restore(
    State(st): State<V1State>,
    host: Backups,
    V1Path(Named { id }): V1Path<Named>,
    a: Authed,
    V1Json(body): V1Json<RestoreBody>,
) -> Result<Json<Value>, ApiError> {
    let who = a.session.clone();
    admin(&st, a).await?;
    if !body.confirm {
        return Err(invalid("Bitte bestätige das Wiederherstellen."));
    }
    let Some(Extension(h)) = host else {
        return Err(EngineError::NotFound.into());
    };
    let name = id.clone();
    let r = tokio::task::spawn_blocking(move || h.restore(&id))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?;
    match r {
        Ok(info) => {
            note(&st, who, format!("restored {name}")).await?;
            Ok(Json(json!({
                "restarting": true,
                "safetyCopy": backup_json(&info.safety_copy),
            })))
        }
        Err(e) => Err(backup_error(e)),
    }
}
