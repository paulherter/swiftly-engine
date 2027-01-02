//! The Swiftly API, `/swiftly/v1` (ARCHITECTURE.md 2.7a): thin mapping over `engine-core`, the
//! same use cases the Jellyfin adapter calls. Mount it with `Router::nest("/swiftly/v1", router(..))`.

#[cfg(all(feature = "test-peer", not(debug_assertions)))]
compile_error!(
    "the `test-peer` feature lets a request choose its own address: never build it in release"
);

mod acoustid;
mod admin;
mod advanced;
mod arr_hooks;
mod auth;
mod bandwidth;
mod books_api;
mod collections;
mod cookie;
mod delete_requests;
mod discover;
pub mod error;
pub mod error_numbers;
mod etag;
mod ext_hooks;
mod extract;
mod gzip;
mod handlers;
mod identify;
mod images;
mod import;
mod import_jobs;
mod invites;
mod issues;
pub mod lan;
mod livetv;
mod livetv_hdhr;
mod livetv_user;
pub mod logring;
mod map;
mod me_settings;
mod music_api;
mod music_import;
mod music_requests;
mod music_switch;
mod music_wide;
mod music_world;
mod mw;
mod notices;
mod notifications;
#[cfg(feature = "openapi")]
mod openapi;
mod optimized;
mod play_audio;
mod playback;
mod playlist_import;
mod playlists;
mod plugins;
mod quickconnect;
mod remote;
mod request_cleanup;
mod requests;
mod requests_switch;
mod resume_from;
mod scrobbling;
mod watch_sync;
mod watchlist;
pub use requests_switch::{SeerrProxyOn, inject_link};
mod music_loudness;
mod music_sound;
pub mod outside;
mod play_history;
mod setup;
mod subtitles;
mod tasks;
mod title_delete;
mod tmdb_key;
mod transcoding;
mod update;
mod ws;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{MethodRouter, delete, get, patch, post, put};
use engine_core::Core;
use engine_domain::Id;
use swiftly_proto::v1::{HealthStatus, Problem, Severity};

pub use acoustid::{AcoustAdmin, AcoustStatus};
pub use arr_hooks::ArrHooks;
pub use engine_api_jellyfin::tasks::{
    CancelOutcome, NightWindow, RunOutcome, TaskFailure, TaskHost, TaskInfo, TaskRun, TaskState,
    TaskStats, TaskTrigger,
};
pub use ext_hooks::ExtHooks;
pub use import::{ImportRequest, ImportService, JellyfinImport};
pub use import_jobs::{
    Leaving as ImportLeaving, Patience as ImportPatience, Running as ImportRunning,
    Watch as ImportWatch,
};
pub use map::{cursor_to_string, parse_cursor};
pub use music_import::MusicImportSettings;
pub use music_switch::{CODE as MUSIC_NOT_SET_UP, MusicOn};
pub use mw::{plain_path, takes_long};
pub use plugins::PluginHost;
pub use setup::{
    Browse, BrowseEntry, FolderInfo, ImportSource, LibraryInput, MetadataChoice, ProbeFuture,
    SavedLibraries, SeerrProbe, SetupBackend, SetupDisabled,
};
pub use tasks::{BackupError, BackupHost, BackupInfo, RestoreInfo, SecondPlace};
pub use tmdb_key::TmdbKeyStore;
pub use update::{Fut, UpdateError, UpdateHost, UpdateProgress, UpdateView};
pub use ws::{LiveConfig, PreHello};

#[cfg(any(test, feature = "test-peer"))]
pub use engine_api_jellyfin::TestPeer;

/// Starts a library scan in the background. The server implements it over its scanner.
pub trait ScanTrigger: Send + Sync {
    /// Queues a scan of one library and returns at once.
    fn trigger(&self, library: Id);
    /// Starts a scan of only what these folders hold (a single title's refresh). Default: nothing.
    fn trigger_paths(&self, _paths: Vec<std::path::PathBuf>) {}
    /// Whether a folder of a library is there and holds something, by the scanner's own rule for
    /// an unplugged disk. Default: it has any entry.
    fn holds_media(&self, folder: &std::path::Path) -> bool {
        std::fs::read_dir(folder).is_ok_and(|mut d| d.next().is_some())
    }
    /// Is the disk of the library there that holds `folder`? `false`: the library knows folders, but
    /// its own is empty or gone, so whatever is written there lands in a bare mount point.
    fn ready(&self, _folder: &std::path::Path) -> bool {
        true
    }
}

/// A trigger that does nothing (tests, builds without a scanner).
pub struct NoScan;

impl ScanTrigger for NoScan {
    fn trigger(&self, _library: Id) {}
}

/// The problem the metadata job raises when TMDB turns the key down.
pub const TMDB_KEY_REFUSED: &str = "metadata_tmdb_key_refused";

/// The problems shown at `/health` and `/swiftly/v1/system`. The server fills it at start.
#[derive(Clone, Default)]
pub struct HealthBoard {
    problems: Arc<RwLock<Vec<Problem>>>,
    metadata: Arc<RwLock<Option<String>>>,
    /// A TMDB problem the metadata job raised at run time (refused key, no answers).
    tmdb: Arc<RwLock<Option<Problem>>>,
    /// Problems the maintenance loop raises and clears (keyed by id).
    runtime: Arc<RwLock<std::collections::BTreeMap<String, Problem>>>,
    lights: Arc<RwLock<std::collections::BTreeMap<String, swiftly_proto::v1::Light>>>,
}

impl HealthBoard {
    pub fn set(&self, problems: Vec<Problem>) {
        *self.problems.write().unwrap_or_else(|p| p.into_inner()) = problems;
    }

    /// The metadata job's status line (admin health only).
    pub fn set_metadata(&self, line: String) {
        *self.metadata.write().unwrap_or_else(|p| p.into_inner()) = Some(line);
    }

    pub fn metadata(&self) -> Option<String> {
        self.metadata
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Sets or clears the run-time TMDB problem.
    pub fn set_tmdb_problem(&self, problem: Option<Problem>) {
        *self.tmdb.write().unwrap_or_else(|p| p.into_inner()) = problem;
    }

    /// TMDB turned the key down (not an outage).
    pub fn tmdb_key_refused(&self) -> bool {
        self.tmdb
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|p| p.id == TMDB_KEY_REFUSED)
    }

    /// Sets (`Some`) or clears (`None`) a run-time problem under its key.
    pub fn set_runtime(&self, key: &str, problem: Option<Problem>) {
        let mut m = self.runtime.write().unwrap_or_else(|p| p.into_inner());
        match problem {
            Some(p) => m.insert(key.to_owned(), p),
            None => m.remove(key),
        };
    }

    /// Sets one traffic light of the admin health page.
    pub fn set_light(&self, id: &str, status: HealthStatus, line: impl Into<String>) {
        self.set_light_coded(id, status, line, None, &[]);
    }

    /// Like [`Self::set_light`], plus a `code` and its `args` so a client words the line in its language.
    pub fn set_light_coded(
        &self,
        id: &str,
        status: HealthStatus,
        line: impl Into<String>,
        code: Option<&str>,
        args: &[(&str, String)],
    ) {
        self.lights
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                id.to_owned(),
                swiftly_proto::v1::Light {
                    id: id.to_owned(),
                    status,
                    line: line.into(),
                    code: code.map(str::to_owned),
                    args: args
                        .iter()
                        .map(|(k, v)| ((*k).to_owned(), v.clone()))
                        .collect(),
                },
            );
    }

    /// Takes a light away that has nothing to say any more.
    pub fn clear_light(&self, id: &str) {
        self.lights
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
    }

    pub fn lights(&self) -> Vec<swiftly_proto::v1::Light> {
        self.lights
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect()
    }

    pub fn problems(&self) -> Vec<Problem> {
        let mut all = self
            .problems
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        all.extend(
            self.runtime
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .values()
                .cloned(),
        );
        if let Some(p) = self.tmdb.read().unwrap_or_else(|p| p.into_inner()).clone() {
            all.push(p);
        }
        all
    }

    /// Ids and severities only: what an anonymous caller may see.
    pub fn public(&self) -> Vec<swiftly_proto::v1::PublicProblem> {
        self.problems().iter().map(Into::into).collect()
    }

    pub fn status(&self) -> HealthStatus {
        let p = self.problems();
        if p.iter().any(|p| p.severity == Severity::Error) {
            HealthStatus::Broken
        } else if p.iter().all(|p| p.severity == Severity::Info) {
            HealthStatus::Ok
        } else {
            HealthStatus::Degraded
        }
    }
}

/// The switches that take a name out of `features()` while they are off: an app then shows no
/// QR code, no Wish page and no music requests instead of running into 403/404.
#[derive(Debug, Clone, Default)]
pub struct FeatureSwitches {
    /// `Core::quick_connect_enabled()`.
    pub quick_connect: bool,
    /// `Core::requests_enabled(..)` (the same value as `requestsEnabled`).
    pub requests: bool,
    /// Somebody who brings music is connected and on, and there is a music library (`/music/requests*` answer).
    pub music_requests: bool,
    /// The music switch: Soulseek, Usenet and their pages are there.
    pub music_fetch: bool,
    /// Deleting a title with its files is released, the requests are ours, and a Radarr or Sonarr is connected.
    pub delete_title: bool,
    /// People can ask for a title to be deleted (`/requests/deletions`): the requests are on and ours.
    pub delete_requests: bool,
    /// The hidden features that are on and released (books, scrobbling, ...).
    pub hidden: Vec<engine_core::advanced::Feature>,
}

/// Optional capabilities a client may rely on (`GET /system` `features`). Names are only ever
/// added; a switched-off one is absent (CLIENT-CONTRACT.md section 1). A client checks for a name
/// instead of comparing versions.
pub fn features(on: FeatureSwitches) -> Vec<String> {
    let mut f = vec![
        "play-plan",
        "play-plan-segments",
        "play-plan-trickplay",
        "play-plan-chapters",
        "ladder",
        "transcode-levels",
        "play-plan-levels",
        "bandwidth-test",
        "invites",
        "notifications",
        "playlists",
        // `/playlists/import`, `/playlists/{id}/missing`, `/music/request-groups`.
        "playlist-import",
        "import",
        "events-socket",
        "sync",
        "livetv",
        "remote-control",
        "syncplay",
        "unknown-enum-fallback",
        "music-import",
        "music-api",
        // The music pages of the browser. Once a hidden feature; older web files and apps ask for the name.
        "music-pages",
    ];
    if cfg!(feature = "openapi") {
        f.push("openapi");
    }
    if on.quick_connect {
        f.push("quick-connect");
    }
    if on.requests {
        f.push("requests");
        // `GET /discover/services`, and `service=` and `nextPage` of a row (built-in requests only).
        f.push("discover-services");
    }
    if on.music_requests {
        f.push("music-requests");
    }
    if on.music_fetch {
        f.push("music-fetch");
    }
    // Never `wish-delete-files` again: Swiftly Player 1.2.0 shows its entry to people who are no administrators.
    if on.delete_title {
        f.push("delete-title");
    }
    if on.delete_requests {
        f.push("delete-requests");
    }
    let mut f: Vec<String> = f.into_iter().map(str::to_owned).collect();
    // The hidden features of the beta: a name is there only while the feature is on.
    f.extend(on.hidden.iter().map(|x| x.name().to_owned()));
    f
}

/// The OpenAPI document of v1 as JSON (what `GET /openapi.json` serves).
#[cfg(feature = "openapi")]
pub fn openapi_document() -> serde_json::Value {
    openapi::document()
}

/// What `GET /system` reports besides the core config.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub version: String,
    pub started_at: i64,
}

/// The server's settings without secrets, for the support bundle. The server adds it as an
/// `axum::Extension` on the v1 router.
#[derive(Clone)]
pub struct SupportConfig(pub serde_json::Value);

#[derive(Clone)]
pub struct V1State {
    pub core: Core,
    pub health: HealthBoard,
    pub scan: Arc<dyn ScanTrigger>,
    pub info: Arc<ServerInfo>,
    /// Setup needs this token in `X-Swiftly-Setup-Token`, from every network (SECURITY.md 2.17).
    pub setup_token: Option<Arc<str>>,
    /// The file that holds the token; removed when setup completes.
    pub setup_token_file: Option<Arc<std::path::PathBuf>>,
}

/// Runs blocking repository work off the async threads.
pub async fn blocking<T, F>(core: &Core, f: F) -> Result<T, error::ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> engine_domain::Result<T> + Send + 'static,
{
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|_| error::ApiError(engine_domain::EngineError::Io("task failed".into())))?
        .map_err(error::ApiError)
}

type Entry = (&'static str, &'static [&'static str], MethodRouter<V1State>);

/// Every route once (relative to `/swiftly/v1`): `router` registers exactly this list and
/// `route_table` exposes it, so the SEC-60 test can not drift.
fn core_routes() -> Vec<Entry> {
    use handlers as h;
    let small = DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/health", &["GET"], get(h::health)),
        ("/system", &["GET"], get(h::system)),
        ("/system/health", &["GET"], get(h::admin_health)),
        (
            "/setup",
            &["POST"],
            post(h::setup).layer(small).fallback(h::setup_other),
        ),
        ("/auth/login", &["POST"], post(h::login).layer(small)),
        (
            "/auth/session",
            &["POST"],
            post(h::start_session).layer(small),
        ),
        ("/auth/logout", &["POST"], post(h::logout).layer(small)),
        ("/libraries", &["GET"], get(h::libraries)),
        ("/libraries/{id}/scan", &["POST"], post(h::scan_library)),
        ("/items", &["GET"], get(h::items)),
        ("/items/letters", &["GET"], get(h::item_letters)),
        ("/genres", &["GET"], get(h::video_genres)),
        ("/items/latest", &["GET"], get(h::items_latest)),
        ("/items/{id}", &["GET"], get(h::item)),
        ("/items/{id}/people", &["GET"], get(h::item_people)),
        ("/items/{id}/similar", &["GET"], get(h::item_similar)),
        ("/items/{id}/next", &["GET"], get(h::item_next)),
        ("/items/{id}/extras", &["GET"], get(h::item_extras)),
        ("/items/{id}/download", &["GET"], get(h::item_download)),
        ("/items/{id}/photo", &["GET"], get(h::item_photo)),
        ("/persons/{id}", &["GET"], get(h::person)),
        ("/sync", &["GET"], get(h::sync)),
        ("/home", &["GET"], get(h::home)),
        ("/events", &["GET"], get(ws::events)),
        (
            "/requests",
            &["GET", "POST"],
            get(requests::list).post(requests::create).layer(small),
        ),
        ("/requests/rights", &["GET"], get(requests::rights)),
        (
            "/requests/arr-options",
            &["GET"],
            get(requests::arr_options),
        ),
        (
            "/requests/{id}",
            &["GET", "PUT", "DELETE"],
            get(requests::get_one)
                .put(requests::update_one)
                .delete(requests::delete_one)
                .layer(small),
        ),
        (
            "/requests/{id}/approve",
            &["POST"],
            post(requests::approve).layer(small),
        ),
        (
            "/requests/{id}/decline",
            &["POST"],
            post(requests::decline).layer(small),
        ),
        ("/requests/{id}/retry", &["POST"], post(requests::retry)),
        (
            "/requests/{id}/mark-available",
            &["POST"],
            post(requests::mark_available).layer(small),
        ),
        (
            "/requests/{id}/complete",
            &["POST", "DELETE"],
            post(requests::complete)
                .delete(requests::not_complete)
                .layer(small),
        ),
        (
            "/requests/{id}/mark-unavailable",
            &["POST"],
            post(requests::mark_unavailable).layer(small),
        ),
        ("/discover/search", &["GET"], get(requests::search)),
        ("/discover/trending", &["GET"], get(requests::trending)),
        ("/discover/popular", &["GET"], get(requests::popular)),
        ("/discover/upcoming", &["GET"], get(requests::upcoming)),
        ("/discover/poster", &["GET"], get(requests::poster)),
        ("/discover/person/{id}", &["GET"], get(requests::person)),
        (
            "/discover/collection/{id}",
            &["GET"],
            get(requests::collection),
        ),
        (
            "/discover/{kind}/{id}/similar",
            &["GET"],
            get(requests::similar),
        ),
        (
            "/discover/{kind}/{id}/recommended",
            &["GET"],
            get(requests::recommended),
        ),
        (
            "/discover/tv/{id}/season/{season}",
            &["GET"],
            get(requests::season),
        ),
        ("/discover/{kind}/{id}", &["GET"], get(requests::detail)),
        (
            "/admin/arr",
            &["GET", "POST"],
            get(requests::arr_list)
                .post(requests::arr_create)
                .layer(small),
        ),
        (
            "/admin/arr/test",
            &["POST"],
            post(requests::arr_probe).layer(small),
        ),
        (
            "/admin/arr/{id}",
            &["PUT", "DELETE"],
            put(requests::arr_update)
                .delete(requests::arr_delete)
                .layer(small),
        ),
        (
            "/admin/arr/{id}/test",
            &["POST"],
            post(requests::arr_probe_saved),
        ),
        (
            "/admin/request-rights",
            &["GET", "PUT"],
            get(requests::get_rights)
                .put(requests::set_rights)
                .layer(small),
        ),
        (
            "/admin/request-quota",
            &["GET", "PUT"],
            get(requests::quota_defaults)
                .put(requests::set_quota_defaults)
                .layer(small),
        ),
        (
            "/admin/request-auto-approve",
            &["GET", "PUT"],
            get(requests::auto_approve)
                .put(requests::set_auto_approve)
                .layer(small),
        ),
        (
            "/admin/request-stuck",
            &["GET", "PUT"],
            get(requests::stuck_days)
                .put(requests::set_stuck_days)
                .layer(small),
        ),
        (
            "/admin/request-overrides",
            &["GET", "PUT"],
            get(requests::overrides)
                .put(requests::set_overrides)
                .layer(small),
        ),
        (
            "/admin/request-overrides/keywords",
            &["GET"],
            get(requests::keywords),
        ),
        (
            "/admin/request-blocklist",
            &["GET", "POST"],
            get(requests::blocklist)
                .post(requests::block_add)
                .layer(small),
        ),
        (
            "/admin/request-blocklist/{id}",
            &["DELETE"],
            axum::routing::delete(requests::block_remove),
        ),
        (
            "/admin/api-keys",
            &["GET", "POST"],
            get(admin::api_keys)
                .post(admin::api_key_create)
                .layer(small),
        ),
        (
            "/admin/api-keys/{id}",
            &["DELETE"],
            delete(admin::api_key_delete),
        ),
        ("/admin/activity", &["GET"], get(admin::activity)),
        ("/admin/overview", &["GET"], get(admin::overview)),
        (
            "/admin/server",
            &["GET", "PATCH"],
            get(admin::server).patch(admin::rename_server).layer(small),
        ),
        (
            "/admin/server-id",
            &["PUT"],
            axum::routing::put(admin::put_server_id).layer(small),
        ),
        (
            "/admin/support-bundle",
            &["GET"],
            get(admin::support_bundle),
        ),
        ("/admin/libraries", &["GET"], get(admin::libraries)),
        (
            "/admin/users",
            &["GET", "POST"],
            get(admin::users).post(admin::create_user).layer(small),
        ),
        ("/admin/tags", &["GET"], get(admin::tags)),
        (
            "/admin/users/{id}",
            &["PATCH", "DELETE"],
            patch(admin::patch_user)
                .delete(admin::delete_user)
                .layer(small),
        ),
        (
            "/admin/users/{id}/unlock",
            &["POST"],
            post(admin::unlock_user).layer(small),
        ),
        (
            "/admin/users/{id}/password",
            &["POST"],
            post(admin::set_user_password).layer(small),
        ),
        (
            "/admin/users/{id}/role",
            &["PUT"],
            axum::routing::put(admin::set_role).layer(small),
        ),
        (
            "/admin/users/{id}/devices/{device}",
            &["DELETE"],
            delete(admin::sign_out_device),
        ),
        (
            "/admin/import",
            &["POST"],
            post(import::unified).layer(small),
        ),
        (
            "/admin/import/libraries",
            &["GET", "POST"],
            get(import::libraries_waiting)
                .post(import::libraries)
                .layer(small),
        ),
        (
            "/admin/import/path-maps",
            &["POST"],
            post(import::path_maps).layer(small),
        ),
        ("/admin/import/detect", &["GET"], get(import::detect)),
        (
            "/admin/import/jobs/{id}",
            &["GET", "DELETE"],
            get(import_jobs::job).delete(import_jobs::leave),
        ),
        (
            "/admin/import/seerr",
            &["POST"],
            post(import::seerr).layer(small),
        ),
        (
            "/admin/import/jellyfin",
            &["POST"],
            post(import::jellyfin).layer(small),
        ),
        ("/search", &["GET"], get(playback::search)),
        (
            "/playback/capabilities",
            &["POST"],
            post(playback::capabilities).layer(small),
        ),
        (
            "/playback/prepare",
            &["POST"],
            post(playback::prepare).layer(small),
        ),
        (
            "/playback/plan",
            &["POST"],
            post(playback::plan).layer(small),
        ),
        (
            "/playback/{id}/progress",
            &["POST"],
            post(playback::progress).layer(small),
        ),
        (
            "/playback/{id}/stop",
            &["POST"],
            post(playback::stop).layer(small),
        ),
        (
            "/playback/{id}/encoding",
            &["DELETE"],
            delete(playback::stop_encoding).layer(small),
        ),
        ("/play/{id}/file", &["GET"], get(playback::play_file)),
        ("/play/{id}/subs/{name}", &["GET"], get(playback::play_sub)),
        (
            "/play/{id}/fonts/{index}",
            &["GET"],
            get(playback::play_font),
        ),
        (
            "/user-data/{id}",
            &["GET", "PATCH"],
            get(h::user_data_get).patch(h::user_data_patch).layer(small),
        ),
    ]
}

/// The shared table plus each area's own list.
fn routes() -> Vec<Entry> {
    let mut all = core_routes();
    all.extend(setup::routes());
    all.extend(tmdb_key::routes());
    all.extend(auth::routes());
    all.extend(images::routes());
    all.extend(me_settings::routes());
    all.extend(quickconnect::routes());
    all.extend(transcoding::routes());
    all.extend(play_history::routes());
    all.extend(resume_from::routes());
    all.extend(advanced::routes());
    all.extend(music_loudness::routes());
    all.extend(music_sound::routes());
    all.extend(requests_switch::routes());
    all.extend(watchlist::routes());
    all.extend(request_cleanup::routes());
    all.extend(music_requests::routes());
    all.extend(music_wide::routes());
    all.extend(music_world::routes());
    all.extend(music_import::routes());
    all.extend(acoustid::routes());
    all.extend(music_api::routes());
    all.extend(books_api::routes());
    all.extend(scrobbling::routes());
    all.extend(watch_sync::routes());
    all.extend(arr_hooks::routes());
    all.extend(ext_hooks::routes());
    all.extend(plugins::routes());
    all.extend(issues::routes());
    all.extend(notices::routes());
    all.extend(discover::routes());
    all.extend(optimized::routes());
    all.extend(tasks::routes());
    all.extend(title_delete::routes());
    all.extend(delete_requests::routes());
    all.extend(update::routes());
    all.extend(bandwidth::routes());
    all.extend(play_audio::routes());
    all.extend(invites::routes());
    all.extend(notifications::routes());
    all.extend(subtitles::routes());
    all.extend(playlist_import::routes());
    all.extend(playlists::routes());
    all.extend(collections::routes());
    all.extend(identify::routes());
    all.extend(livetv::routes());
    all.extend(livetv_hdhr::routes());
    all.extend(livetv_user::routes());
    all.extend(remote::routes());
    all.extend(outside::routes());
    #[cfg(feature = "openapi")]
    all.push(("/openapi.json", &["GET"], get(openapi::serve)));
    all
}

/// `(path, methods)` of every registered route, relative to the mount point.
pub fn route_table() -> Vec<(&'static str, &'static [&'static str])> {
    routes().into_iter().map(|(p, m, _)| (p, m)).collect()
}

pub fn router(state: V1State) -> Router {
    router_with_timeout(state, Duration::from_secs(30))
}

pub fn router_with_timeout(state: V1State, timeout: Duration) -> Router {
    router_with_live(state, timeout, LiveConfig::default())
}

/// Like [`router_with_timeout`], with the socket tunables and the published origin.
pub fn router_with_live(state: V1State, timeout: Duration, live: LiveConfig) -> Router {
    let mut r = Router::new();
    for (path, _, handler) in routes() {
        let handler = handler.route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            advanced::gate,
        ));
        let handler = if requests_switch::is_request_path(path) {
            handler.route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                requests_switch::gate,
            ))
        } else {
            handler
        };
        let handler = if let Some(needs) = music_switch::needs(path) {
            handler.route_layer(axum::middleware::from_fn_with_state(
                (state.clone(), needs),
                music_switch::gate,
            ))
        } else {
            handler
        };
        let handler = if path.starts_with("/play/{id}/") {
            handler.route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                playback::away_gate,
            ))
        } else {
            handler
        };
        r = r.route(path, handler);
    }
    r.fallback(handlers::unknown)
        .layer(axum::middleware::from_fn_with_state(timeout, mw::base))
        .layer(axum::middleware::from_fn(gzip::json))
        .layer(axum::Extension(live))
        .with_state(state)
}

#[cfg(test)]
mod health_board_tests {
    use super::*;

    #[test]
    fn runtime_problems_change_the_status_and_lights_are_listed() {
        let b = HealthBoard::default();
        assert_eq!(b.status(), HealthStatus::Ok);
        b.set_runtime(
            "backup_stale",
            Some(Problem {
                id: "backup_stale".into(),
                severity: Severity::Warning,
                message: "old".into(),
                fix: "wait".into(),
            }),
        );
        assert_eq!(b.status(), HealthStatus::Degraded);
        b.set_runtime("backup_stale", None);
        assert_eq!(b.status(), HealthStatus::Ok);
        b.set_light("disk", HealthStatus::Ok, "10 GB free");
        b.set_light("backup", HealthStatus::Degraded, "none yet");
        let ids: Vec<_> = b.lights().into_iter().map(|l| l.id).collect();
        assert_eq!(ids, ["backup", "disk"]);
    }
}
