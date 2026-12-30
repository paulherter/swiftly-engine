//! The `setup` area: the server side of the first-run wizard (steps 2 to 5 after `POST /setup`).
//!
//! Every route here needs an administrator session (cookie routes also the CSRF header, through
//! `Authed`). The wizard stays open for that admin until `POST /setup/complete` (the
//! `setup.pending` setting, see `Core::setup_pending`), so a reload resumes; the same routes
//! also serve the later Settings pages. `SWIFTLY_ALLOW_SETUP=false` makes every one of them (and
//! `POST /setup`) answer 404. What touches the disk or the network lives behind [`SetupBackend`]
//! (the server implements it), so folder rules and Seerr probes are tested where they run.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::extract::{DefaultBodyLimit, FromRequestParts, State};
use axum::http::request::Parts;
use axum::routing::{get, post, put};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Query};
use crate::{Entry, V1State, blocking};

/// Layer this extension to switch the whole setup area off (`SWIFTLY_ALLOW_SETUP=false`).
#[derive(Clone, Copy, Debug)]
pub struct SetupDisabled;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FolderInfo {
    pub path: String, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
    pub name: String,
    /// `movies`, `shows` or `music`.
    pub kind: String,
    pub video_count: u32,
    pub readable: bool,
    /// The old server did not show this folder: offered, but not ticked.
    pub left_out: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BrowseEntry {
    pub name: String,
    pub path: String, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
    pub readable: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Browse {
    /// `None` = the list of allowed roots.
    pub path: Option<String>, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
    /// The folder one level up; `None` at a root (the client then shows the root list).
    pub parent: Option<String>,
    pub entries: Vec<BrowseEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LibraryInput {
    pub path: String, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImportSource {
    pub kind: String,
    pub path: String, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
    pub version: String,
    pub users: u32,
    pub items: u32,
}

/// What a Seerr probe found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeerrProbe {
    pub ok: bool,
    pub version: Option<String>,
    /// `unreachable`, `key` or `url` when `ok` is false.
    pub reason: Option<&'static str>,
    /// `host:port` of the media server Seerr is set up with, when it said.
    pub media_server: Option<String>,
    /// The server id Seerr stored for its media server, when it said.
    pub media_server_id: Option<String>,
}

/// The libraries of one wizard step that have to be read now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedLibraries {
    pub created: Vec<Id>,
    /// Existing ones that got another kind.
    pub changed: Vec<Id>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct MetadataChoice {
    pub language: String,
    pub country: String,
    pub chosen: bool,
}

pub type ProbeFuture = Pin<Box<dyn Future<Output = SeerrProbe> + Send>>;

/// What the server provides to the wizard. Paths come from the client: every implementation
/// must keep them inside the allowed media roots (no `..`, no symlink out).
pub trait SetupBackend: Send + Sync {
    /// The folders found under the allowed roots.
    fn folders(&self) -> Result<Vec<FolderInfo>>;
    /// Sub-folders of an allowed folder; `None` lists the roots.
    fn browse(&self, path: Option<&Path>) -> Result<Browse>;
    /// Adds the libraries; a root that already is one keeps its library, which only takes the kind.
    /// `leave`: folders somebody unticked. They are no library any more and do not become one by themselves.
    fn save_libraries(&self, libs: Vec<LibraryInput>, leave: Vec<String>)
    -> Result<SavedLibraries>;
    /// Old servers' data found in the import folder.
    fn import_sources(&self) -> Result<Vec<ImportSource>>;
    fn save_metadata(&self, language: &str, country: &str, tmdb_key: Option<&str>) -> Result<()>;
    /// The language and country in use, and whether somebody chose them (here or by an import).
    fn metadata(&self) -> Result<MetadataChoice>;
    /// Stores the Seerr address and its key (the key sealed).
    fn seerr_save(&self, url: &str, key: &str) -> Result<()>;
    fn seerr_test(&self, url: String, key: String) -> ProbeFuture;
    /// The saved Seerr address (never the key), or `None` when nothing is saved.
    fn seerr_saved(&self) -> Result<Option<String>> {
        Ok(None)
    }
}

pub(crate) fn routes() -> Vec<Entry> {
    let small = DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/setup/detect", &["GET"], get(detect)),
        ("/setup/browse", &["GET"], get(browse)),
        (
            "/setup/libraries",
            &["PUT"],
            put(save_libraries).layer(small),
        ),
        ("/setup/detect/import", &["GET"], get(detect_import)),
        (
            "/setup/metadata",
            &["GET", "PUT"],
            get(metadata).put(save_metadata).layer(small),
        ),
        (
            "/setup/seerr/test",
            &["POST"],
            post(seerr_test).layer(small),
        ),
        (
            "/setup/seerr",
            &["GET", "PUT"],
            get(seerr_read).put(seerr_save).layer(small),
        ),
        ("/setup/complete", &["POST"], post(complete)),
    ]
}

/// An administrator, with the setup area switched on. Order: no session 401, not an admin 403,
/// then switched off (or no backend) 404.
pub(crate) struct SetupAdmin {
    session: engine_core::Session,
    backend: Arc<dyn SetupBackend>,
}

impl FromRequestParts<V1State> for SetupAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &V1State,
    ) -> std::result::Result<Self, ApiError> {
        let a = Authed::from_request_parts(parts, state).await?;
        let s = a.session.clone();
        blocking(&state.core, move |c| c.require_admin(&s)).await?;
        if parts.extensions.get::<SetupDisabled>().is_some() {
            return Err(ApiError(EngineError::NotFound));
        }
        let backend = parts
            .extensions
            .get::<Arc<dyn SetupBackend>>()
            .cloned()
            .ok_or(ApiError(EngineError::NotFound))?;
        Ok(SetupAdmin {
            session: a.session,
            backend,
        })
    }
}

async fn on_backend<T, F>(a: &SetupAdmin, f: F) -> std::result::Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&dyn SetupBackend) -> Result<T> + Send + 'static,
{
    let b = Arc::clone(&a.backend);
    tokio::task::spawn_blocking(move || f(&*b))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn bad(field: &'static str, msg: &str) -> ApiError {
    ApiError(EngineError::invalid(field, msg))
}

async fn detect(a: SetupAdmin) -> std::result::Result<Json<Value>, ApiError> {
    let folders = on_backend(&a, |b| b.folders()).await?;
    Ok(Json(json!({ "folders": folders })))
}

#[derive(Deserialize)]
struct BrowseQuery {
    path: Option<String>, // lint-security: allow SEC-26 (setup: resolved and kept inside the media roots by the backend)
}

async fn browse(
    a: SetupAdmin,
    V1Query(q): V1Query<BrowseQuery>,
) -> std::result::Result<Json<Browse>, ApiError> {
    let path = q.path.filter(|p| !p.is_empty());
    if let Some(p) = &path
        && (p.len() > 4096 || p.contains('\0'))
    {
        return Err(bad("path", "not a usable folder path"));
    }
    let out = on_backend(&a, move |b| b.browse(path.as_deref().map(Path::new))).await?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct LibrariesBody {
    libraries: Vec<LibraryInput>,
    /// Paths of folders that were offered and unticked.
    #[serde(default)]
    leave: Vec<String>,
}

async fn save_libraries(
    a: SetupAdmin,
    State(st): State<V1State>,
    V1Json(b): V1Json<LibrariesBody>,
) -> std::result::Result<Json<Value>, ApiError> {
    if b.libraries.len() > 64 || b.leave.len() > 1024 {
        return Err(bad("libraries", "too many folders"));
    }
    for l in &b.libraries {
        let n = l.name.trim().chars().count();
        if n == 0 || n > 128 || l.name.chars().any(char::is_control) {
            return Err(bad("name", "use 1 to 128 characters"));
        }
        if !matches!(
            l.kind.as_str(),
            "movies" | "shows" | "mixed" | "music" | "books" | "photos"
        ) {
            return Err(bad(
                "kind",
                "use movies, shows, mixed, music, books or photos",
            ));
        }
        if !l.path.starts_with('/') || l.path.len() > 4096 || l.path.contains('\0') {
            return Err(bad("path", "give the absolute path of a folder"));
        }
    }
    let usable = |p: &String| p.starts_with('/') && p.len() <= 4096 && !p.contains('\0');
    if !b.leave.iter().all(usable) {
        return Err(bad("leave", "give the absolute paths of folders"));
    }
    let (libs, leave) = (b.libraries, b.leave);
    let created = on_backend(&a, move |b| {
        let saved = b.save_libraries(libs, leave)?;
        for id in saved.created.iter().chain(&saved.changed) {
            st.scan.trigger(*id);
        }
        Ok(saved.created.len())
    })
    .await?;
    Ok(Json(json!({ "saved": true, "created": created })))
}

async fn detect_import(a: SetupAdmin) -> std::result::Result<Json<Value>, ApiError> {
    let sources = on_backend(&a, |b| b.import_sources()).await?;
    Ok(Json(json!({ "sources": sources })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetadataBody {
    #[serde(default)]
    language: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    tmdb_key: Option<String>,
}

fn code_ok(s: &str, max: usize) -> bool {
    s.len() <= max
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The one check for a TMDB key, for the wizard and for the settings page.
pub(crate) fn tmdb_key_ok(k: &str) -> bool {
    !k.is_empty() && k.len() <= 512 && !k.chars().any(|c| c.is_control() || c.is_whitespace())
}

async fn metadata(a: SetupAdmin) -> std::result::Result<Json<MetadataChoice>, ApiError> {
    Ok(Json(on_backend(&a, |b| b.metadata()).await?))
}

async fn save_metadata(
    a: SetupAdmin,
    V1Json(b): V1Json<MetadataBody>,
) -> std::result::Result<Json<Value>, ApiError> {
    if !code_ok(&b.language, 16) {
        return Err(bad("language", "use a language code such as de-DE"));
    }
    if !code_ok(&b.country, 8) {
        return Err(bad("country", "use a country code such as DE"));
    }
    let key = b
        .tmdb_key
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty());
    if let Some(k) = &key
        && !tmdb_key_ok(k)
    {
        return Err(bad("tmdbKey", "this is not a TMDB key"));
    }
    let (l, c) = (b.language, b.country);
    on_backend(&a, move |b| b.save_metadata(&l, &c, key.as_deref())).await?;
    Ok(Json(json!({ "saved": true })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeerrBody {
    url: String,
    api_key: String,
}

fn check_seerr(b: &SeerrBody) -> std::result::Result<(), ApiError> {
    if b.url.trim().is_empty() || b.url.len() > 2048 {
        return Err(bad("url", "give the address of your Seerr"));
    }
    let k = b.api_key.trim();
    if k.is_empty() || k.len() > 512 || k.chars().any(|c| c.is_control()) {
        return Err(bad("apiKey", "give the API key of your Seerr"));
    }
    Ok(())
}

/// What the old-Jellyfin hint tells the admin to change in Seerr (R-S2).
const SEERR_FIX_URL: &str = "http://swiftly-engine:8096";

async fn seerr_test(
    a: SetupAdmin,
    State(st): State<V1State>,
    V1Json(b): V1Json<SeerrBody>,
) -> std::result::Result<Json<Value>, ApiError> {
    check_seerr(&b)?;
    let own = st.core.config().server_id;
    let p = a
        .backend
        .seerr_test(b.url, b.api_key.trim().to_owned())
        .await;
    if !p.ok {
        return Ok(Json(
            json!({ "ok": false, "reason": p.reason.unwrap_or("unreachable") }),
        ));
    }
    // Seerr keeps the id of its media server: a different one means it still talks to the old Jellyfin.
    let old = p
        .media_server_id
        .as_deref()
        .and_then(|s| Id::from_hex(&s.replace('-', "")).ok())
        .is_some_and(|id| id != own);
    let mut out = json!({
        "ok": true,
        "version": p.version,
        "mediaServer": p.media_server,
        "pointsAtOldJellyfin": old,
    });
    if old {
        out["hint"] = json!("old_jellyfin");
        out["fixUrl"] = json!(SEERR_FIX_URL);
        out["message"] = json!(format!(
            "Seerr still uses your old Jellyfin. Change it in Seerr under Settings > Jellyfin to {SEERR_FIX_URL}"
        ));
    }
    Ok(Json(out))
}

/// `GET /setup/seerr`: whether a Seerr link is saved and its address. The key never leaves the server.
async fn seerr_read(a: SetupAdmin) -> std::result::Result<Json<Value>, ApiError> {
    let url = on_backend(&a, |b| b.seerr_saved()).await?;
    Ok(Json(json!({ "connected": url.is_some(), "url": url })))
}

async fn seerr_save(
    a: SetupAdmin,
    V1Json(b): V1Json<SeerrBody>,
) -> std::result::Result<Json<Value>, ApiError> {
    check_seerr(&b)?;
    let (u, k) = (b.url.trim().to_owned(), b.api_key.trim().to_owned());
    on_backend(&a, move |b| b.seerr_save(&u, &k)).await?;
    // The Seerr link is built at server start.
    Ok(Json(json!({ "saved": true, "restartRequired": true })))
}

async fn complete(
    a: SetupAdmin,
    State(st): State<V1State>,
) -> std::result::Result<Json<Value>, ApiError> {
    let s = a.session;
    let libs = blocking(&st.core, move |c| {
        c.set_setup_pending(false)?;
        c.allowed_libraries(&s)
    })
    .await?;
    // Everything that was set up is read now (a scan skips what is up to date).
    for l in libs {
        st.scan.trigger(l.id);
    }
    Ok(Json(json!({ "done": true })))
}
