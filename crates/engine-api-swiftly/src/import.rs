//! `POST /admin/import/jellyfin`: move from Jellyfin, given the path of a COPY of its `jellyfin.db`
//! Admin only. `dryRun` (the default) reports without writing.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::Extension;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use engine_core::Core;
use engine_domain::{EngineError, Id};
use serde::Deserialize;
use serde_json::Value;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};
use crate::{V1State, blocking};

/// What the server provides: runs the importer over its own store and returns the report as JSON.
pub trait JellyfinImport: Send + Sync {
    fn run(
        &self,
        db_file: &Path,
        path_maps: Vec<(String, String)>,
        dry_run: bool,
        images_dir: Option<&Path>,
    ) -> engine_domain::Result<Value>;
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBody {
    // Named `db_file`, not `path`: an admin names a file to READ once; nothing is served from it (SEC-26).
    db_file: String,
    #[serde(default = "yes")]
    dry_run: bool,
    /// `[{"from": "/media", "to": "/data"}]`: the mount names of the old server and of this one.
    #[serde(default)]
    path_maps: Vec<PathMap>,
    /// Folder with COPIES of the Jellyfin users' picture files (`<name>/profile.png` like Jellyfin's `users` folder, or `<user-id>.png`).
    #[serde(default)]
    images_dir: Option<String>,
    /// Answers `202 {job}` when it is not through after a while; `GET /admin/import/jobs/{id}` has the rest.
    #[serde(default)]
    background: bool,
}

#[derive(Deserialize)]
pub struct PathMap {
    from: String,
    to: String,
}

/// How long a caller that said `background` waits for one answer. Browsers and reverse proxies give up on a silent
/// answer after about a minute, and reading a large old server takes many.
#[derive(Clone, Copy)]
pub struct Patience(pub Duration);

impl Default for Patience {
    fn default() -> Self {
        Patience(Duration::from_secs(20))
    }
}

/// How long the result of a finished job can still be fetched.
const KEPT: Duration = Duration::from_secs(600);

type Done = Option<(Instant, engine_domain::Result<Value>)>;
type Jobs = Mutex<HashMap<String, tokio::sync::watch::Receiver<Done>>>;

fn jobs() -> &'static Jobs {
    static JOBS: OnceLock<Jobs> = OnceLock::new();
    JOBS.get_or_init(Jobs::default)
}

/// The reason goes to the log too: whoever helps from afar sees only that. The readers never put a key, a token or an
/// address with a sign-in into an error.
fn told(what: &str, e: &EngineError) {
    tracing::warn!(error = %e, "{what} failed");
}

/// Runs `f` off the async threads and answers with its report. With `background` the answer never takes longer than
/// `patience`: the work goes on as a job.
async fn answer<F>(
    st: &V1State,
    what: &'static str,
    background: bool,
    patience: Option<Extension<Patience>>,
    f: F,
) -> Result<Response, ApiError>
where
    F: FnOnce(&Core) -> engine_domain::Result<Value> + Send + 'static,
{
    if !background {
        let out = blocking(&st.core, f).await;
        return Ok(Json(out.inspect_err(|e| told(what, &e.0))?).into_response());
    }
    let id = engine_auth::fresh_id().to_string();
    let (tx, rx) = tokio::sync::watch::channel::<Done>(None);
    {
        let mut all = jobs().lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|_, r| {
            r.borrow()
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() < KEPT)
        });
        all.insert(id.clone(), rx.clone());
    }
    let core = st.core.clone();
    tokio::spawn(async move {
        let out = blocking(&core, f).await.map_err(|e| e.0);
        if let Err(e) = &out {
            told(what, e);
        }
        let _ = tx.send(Some((Instant::now(), out)));
    });
    waited(id, rx, patience).await
}

async fn waited(
    id: String,
    mut rx: tokio::sync::watch::Receiver<Done>,
    patience: Option<Extension<Patience>>,
) -> Result<Response, ApiError> {
    let Patience(limit) = patience.map(|Extension(p)| p).unwrap_or_default();
    let out = match tokio::time::timeout(limit, rx.wait_for(Option::is_some)).await {
        Err(_) => {
            return Ok(
                (StatusCode::ACCEPTED, Json(serde_json::json!({ "job": id }))).into_response(),
            );
        }
        Ok(Ok(done)) => done.as_ref().map(|(_, out)| out.clone()),
        Ok(Err(_)) => None,
    };
    let out = out.unwrap_or_else(|| Err(EngineError::Io("the job stopped unexpectedly".into())));
    Ok(Json(out.map_err(ApiError)?).into_response())
}

/// `GET /admin/import/jobs/{id}`: the answer of the call that started it, or `202 {job}` again while it still runs.
pub async fn job(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    patience: Option<Extension<Patience>>,
    V1Path(id): V1Path<String>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let rx = jobs()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&id)
        .cloned();
    waited(id, rx.ok_or(ApiError(EngineError::NotFound))?, patience).await
}

fn yes() -> bool {
    true
}

pub async fn jellyfin(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn JellyfinImport>>>,
    patience: Option<Extension<Patience>>,
    V1Json(b): V1Json<ImportBody>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    if b.db_file.len() > 4096 || !Path::new(&b.db_file).is_absolute() {
        return Err(ApiError(EngineError::invalid(
            "dbFile",
            "give the absolute path of the copied jellyfin.db, inside <config>/import",
        )));
    }
    if let Some(d) = &b.images_dir
        && (d.len() > 4096 || !Path::new(d).is_absolute())
    {
        return Err(ApiError(EngineError::invalid(
            "imagesDir",
            "give the absolute path of the folder with the copied user pictures, inside <config>/import",
        )));
    }
    if b.path_maps.len() > 32 {
        return Err(ApiError(EngineError::invalid("pathMaps", "too many")));
    }
    let maps = b.path_maps.into_iter().map(|m| (m.from, m.to)).collect();
    let (file, dry, images) = (b.db_file, b.dry_run, b.images_dir);
    answer(&st, "the import", b.background, patience, move |_| {
        svc.run(
            Path::new(&file),
            maps,
            dry,
            images.as_deref().map(Path::new),
        )
    })
    .await
}

// ---- IMP-4: one route for every source ----

/// What `POST /admin/import` and `POST /admin/import/path-maps` hand to the server, already checked
/// for shape. The server checks the paths against its import folder.
pub struct ImportRequest {
    /// `jellyfin`, `emby` or `plex`.
    pub source: String,
    /// `file` (a database copy) or `api` (a running server).
    pub mode: String,
    /// The database file (`file`) or the server address (`api`).
    pub location: String,
    /// Admin API key or Plex token (`api`); never logged, never answered back.
    pub token: Option<String>,
    pub path_maps: Vec<(String, String)>,
    pub dry_run: bool,
    pub images_dir: Option<String>,
    pub favourites_from_ratings: bool,
    /// Old libraries that must not come over (`source` in the libraries report).
    pub leave_out: Vec<Id>,
}

/// What the server provides for the unified import.
pub trait ImportService: Send + Sync {
    /// Reads the source and imports (dry run by default); returns the report.
    fn run(&self, req: ImportRequest) -> engine_domain::Result<Value>;
    /// Takes over the libraries of the source (dry run by default). Returns the report and the
    /// libraries that must be scanned now.
    fn libraries(&self, _req: ImportRequest) -> engine_domain::Result<(Value, Vec<Id>)> {
        Err(EngineError::NotFound)
    }
    /// Libraries that were taken over are still being read: a real import would answer 429.
    fn waiting(&self) -> engine_domain::Result<bool> {
        Ok(false)
    }
    /// Looks for mounted data folders and servers on this host.
    fn detect(&self) -> engine_domain::Result<Value>;
    /// Proposes path maps from sample paths of the source.
    fn suggest(&self, req: ImportRequest) -> engine_domain::Result<Value>;
    /// Moves from Seerr: reads it with the admin's API key (`url` and `key`, or the link saved
    /// in the setup when both are `None`), plans and, unless `dry_run`, writes.
    fn seerr(
        &self,
        _dry_run: bool,
        _url: Option<String>,
        _key: Option<String>,
    ) -> engine_domain::Result<Value> {
        Err(EngineError::NotFound)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeerrBody {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default = "yes")]
    dry_run: bool,
    /// Answers `202 {job}` when it is not through after a while; `GET /admin/import/jobs/{id}` has the rest.
    #[serde(default)]
    background: bool,
}

/// `POST /admin/import/seerr`: `{dryRun, url?, apiKey?}`; without url and key the link saved in
/// the setup is used. Answers the plan or the result as one report.
pub async fn seerr(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
    patience: Option<Extension<Patience>>,
    V1Json(b): V1Json<SeerrBody>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    let (url, key) = match (b.url, b.api_key) {
        (Some(u), Some(k)) if !u.trim().is_empty() && !k.trim().is_empty() => {
            if u.len() > 2048 || k.len() > 512 {
                return Err(bad("url", "too long"));
            }
            (Some(u), Some(k))
        }
        (None, None) => (None, None),
        _ => {
            return Err(bad(
                "apiKey",
                "give the address and the API key, or neither",
            ));
        }
    };
    let dry = b.dry_run;
    answer(
        &st,
        "the import from Seerr",
        b.background,
        patience,
        move |_| svc.seerr(dry, url, key),
    )
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedBody {
    source: String,
    /// Default: `file` when `dbFile` is given, else `api`.
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    db_file: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default = "yes")]
    dry_run: bool,
    #[serde(default)]
    path_maps: Vec<PathMap>,
    #[serde(default)]
    images_dir: Option<String>,
    #[serde(default)]
    favourites_from_ratings: bool,
    #[serde(default)]
    leave_out: Vec<Id>,
    /// Answers `202 {job}` when it is not through after a while; `GET /admin/import/jobs/{id}` has the rest.
    #[serde(default)]
    background: bool,
}

fn bad(field: &'static str, message: &'static str) -> ApiError {
    ApiError(EngineError::invalid(field, message))
}

impl UnifiedBody {
    fn into_request(self) -> Result<ImportRequest, ApiError> {
        if !["jellyfin", "emby", "plex"].contains(&self.source.as_str()) {
            return Err(bad("source", "use jellyfin, emby or plex"));
        }
        let mode = self.mode.unwrap_or_else(|| {
            if self.db_file.is_some() {
                "file"
            } else {
                "api"
            }
            .into()
        });
        let location = match mode.as_str() {
            "file" => {
                if self.source == "emby" {
                    return Err(bad(
                        "mode",
                        "Emby is imported through its address and an API key: use mode api",
                    ));
                }
                let f = self
                    .db_file
                    .ok_or_else(|| bad("dbFile", "needed for mode file"))?;
                if f.len() > 4096 || !Path::new(&f).is_absolute() {
                    return Err(bad(
                        "dbFile",
                        "give the absolute path of the copied database, inside <config>/import",
                    ));
                }
                f
            }
            "api" => {
                let u = self.url.ok_or_else(|| bad("url", "needed for mode api"))?;
                if u.len() > 2048 {
                    return Err(bad("url", "too long"));
                }
                match self.token.as_deref() {
                    Some(t) if !t.trim().is_empty() && t.len() <= 512 => {}
                    _ => return Err(bad("token", "give an administrator API key or token")),
                }
                u
            }
            _ => return Err(bad("mode", "use file or api")),
        };
        if let Some(d) = &self.images_dir
            && (d.len() > 4096 || !Path::new(d).is_absolute())
        {
            return Err(bad(
                "imagesDir",
                "give the absolute path of the folder with the copied user pictures, inside <config>/import",
            ));
        }
        if self.path_maps.len() > 32 {
            return Err(bad("pathMaps", "too many"));
        }
        if self.leave_out.len() > 1000 {
            return Err(bad("leaveOut", "too many"));
        }
        Ok(ImportRequest {
            source: self.source,
            mode,
            location,
            token: self.token,
            path_maps: self.path_maps.into_iter().map(|m| (m.from, m.to)).collect(),
            dry_run: self.dry_run,
            images_dir: self.images_dir,
            favourites_from_ratings: self.favourites_from_ratings,
            leave_out: self.leave_out,
        })
    }
}

async fn unified_with(
    a: Authed,
    st: V1State,
    svc: Option<Extension<Arc<dyn ImportService>>>,
    patience: Option<Extension<Patience>>,
    body: UnifiedBody,
    suggest: bool,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    let background = body.background;
    let req = body.into_request()?;
    answer(&st, "the import", background, patience, move |_| {
        if suggest {
            svc.suggest(req)
        } else {
            svc.run(req)
        }
    })
    .await
}

/// `POST /admin/import`: `{source, mode, dbFile | url + token, pathMaps, dryRun, ...}`.
pub async fn unified(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
    patience: Option<Extension<Patience>>,
    V1Json(b): V1Json<UnifiedBody>,
) -> Result<Response, ApiError> {
    unified_with(a, st, svc, patience, b, false).await
}

/// `POST /admin/import/libraries`: same body, takes over names, kinds, folders and language of the
/// old libraries (all but `leaveOut`) and starts their scan. Comes before `POST /admin/import`, which answers 429 until
/// that scan has the titles.
pub async fn libraries(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
    patience: Option<Extension<Patience>>,
    V1Json(b): V1Json<UnifiedBody>,
) -> Result<Response, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    let background = b.background;
    let req = b.into_request()?;
    let scan = Arc::clone(&st.scan);
    // Started in here: this runs to its end even when nobody waits for the answer any more.
    answer(
        &st,
        "reading the old libraries",
        background,
        patience,
        move |_| {
            let (out, new) = svc.libraries(req)?;
            for id in new {
                scan.trigger(id);
            }
            Ok(out)
        },
    )
    .await
}

/// `GET /admin/import/libraries`: `{waiting}`, true until the scan started above has the titles.
pub async fn libraries_waiting(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    let waiting = blocking(&st.core, move |_| svc.waiting()).await?;
    Ok(Json(serde_json::json!({ "waiting": waiting })))
}

/// `POST /admin/import/path-maps`: same body, answers `{suggestions: [{from, to, votes, sampled}]}`.
pub async fn path_maps(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
    patience: Option<Extension<Patience>>,
    V1Json(b): V1Json<UnifiedBody>,
) -> Result<Response, ApiError> {
    unified_with(a, st, svc, patience, b, true).await
}

/// `GET /admin/import/detect`: `{found: [{source, mode, location, version, name, users, titles, note}]}`.
pub async fn detect(
    a: Authed,
    axum::extract::State(st): axum::extract::State<V1State>,
    svc: Option<Extension<Arc<dyn ImportService>>>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.require_admin(&s)).await?;
    let Some(Extension(svc)) = svc else {
        return Err(ApiError(EngineError::NotFound));
    };
    Ok(Json(blocking(&st.core, move |_| svc.detect()).await?))
}
