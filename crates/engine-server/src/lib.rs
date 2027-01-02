//! `swiftly-engine`: config, start checks, database safety, scanner wiring and serving.
//! ARCHITECTURE.md 2.13, 2.14, SECURITY.md 2.17, 2.19.

mod acoustid;
pub mod admit;
pub mod advanced;
mod arrmap;
mod arrscan;
pub mod backups;
pub mod cachelimit;
pub mod checks;
pub mod cli;
pub mod clock;
pub mod config;
pub mod dbsafe;
pub mod detect;
mod discovery;
mod disks;
pub mod env_import;
mod ext_hooks;
pub mod gate;
mod hooks;
mod imgwarm;
pub mod isolate;
mod jellyfin_import;
mod livetv;
pub mod logring_writer;
pub mod loudness;
mod media_host;
pub mod mediajobs;
pub(crate) mod meta;
pub mod mixprep;
mod music_scan;
pub mod net;
mod newlib;
mod notify;
pub mod ops;
pub mod optimize;
pub mod outside;
mod pictures;
mod plugins;
pub mod privdrop;
pub mod recovery;
pub mod requests;
pub mod scanner;
mod scrobble;
pub mod second;
mod seerr;
pub mod selfupdate;
pub mod serve;
pub mod setup_backend;
pub mod setup_token;
mod soundprint;
pub mod starting;
pub mod taskdefs;
pub mod tasks;
mod watch_shelf;
pub mod watchdog;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use engine_api_swiftly::{HealthBoard, ScanTrigger, ServerInfo, V1State};
use engine_core::{Core, CoreConfig, Repos};
use engine_db::Store;
use engine_domain::{Id, LibraryRepo, NewLibrary, SettingRepo};
use swiftly_proto::v1::{HealthStatus, Problem, Severity};

pub use config::Config;
pub use meta::tmdb_key_from_path;
pub use scanner::{LibraryScanner, ScannerFactory, default_scanner};

/// The image tag when built by the Dockerfile (`SWIFTLY_VERSION`), else the crate version.
pub const VERSION: &str = match option_env!("SWIFTLY_VERSION") {
    Some(v) => match v.as_bytes() {
        b"" | b"dev" => env!("CARGO_PKG_VERSION"),
        _ => v,
    },
    None => env!("CARGO_PKG_VERSION"),
};

/// A booted server: the router to serve plus what keeps the background work alive.
pub struct App {
    pub router: Router,
    pub health: HealthBoard,
    pub core: Option<Core>,
    /// Set when the first full scan has finished.
    pub initial_scan_done: Arc<AtomicBool>,
    pub boot_time: Duration,
    /// The token that setup from outside (or behind a gateway IP) needs; `None` once an admin exists.
    pub setup_token: Option<Arc<str>>,
    store: Option<Store>,
    new_libs: Option<Arc<newlib::NewLibraries>>,
    _scan_stop: Option<std::sync::mpsc::Sender<()>>,
    _meta: Option<meta::MetaRuntime>,
    _media_jobs: Option<mediajobs::MediaJobs>,
    _acoustid: Option<acoustid::AcoustJob>,
    _loudness: Option<loudness::LoudnessJob>,
    _sound: Option<soundprint::SoundJob>,
    _mixprep: Option<mixprep::MixPrep>,
    images: Option<engine_images::ImageService>,
    requests: Option<engine_requests::Requests>,
    seerr_link: Option<engine_api_seerr::SeerrLink>,
    music_requests: Option<engine_requests::MusicRequests>,
    /// Charts and songs outside the library.
    song_catalog: Option<Arc<dyn engine_domain::music_requests::SongCatalog>>,
    playlist_imports: Option<engine_requests::playlist_import::PlaylistImports>,
    /// `SWIFTLY_MUSIC`.
    music_switch: bool,
    notify: Option<engine_notify::Notify>,
    scrobbler: Option<engine_scrobble::Scrobbler>,
    simkl: Option<engine_scrobble::simkl::Simkl>,
    notices: Option<engine_notify::Notices>,
    maintenance: Option<Arc<ops::Maintenance>>,
    pub watchdog: watchdog::Watchdog,
    /// What the UDP 7359 discovery answer needs; `None` when discovery is off or the server is broken.
    discovery: Option<DiscoverySettings>,
    ext_hooks: Option<Arc<ext_hooks::ExtService>>,
    plugins: Option<engine_plugins::Plugins>,
    updates: Option<Arc<selfupdate::Updates>>,
    outside: Option<Arc<outside::Outside>>,
    passing: bool,
}

/// The parts of the settings the discovery socket needs.
struct DiscoverySettings {
    port: u16,
    published_url: Option<String>,
    bind: std::net::SocketAddr,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// `/health`: `Healthy` (200) like Jellyfin; warnings are added as lines; a broken server
/// answers 503 with the lines.
async fn health_text(State(board): State<HealthBoard>) -> Response {
    let problems = board.public();
    let status = if board.status() == HealthStatus::Broken {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let mut body = String::from(if status == StatusCode::OK {
        "Healthy"
    } else {
        "Unhealthy"
    });
    for p in &problems {
        body.push('\n');
        body.push_str(&p.id);
    }
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn log_problems(problems: &[Problem]) {
    for p in problems {
        match p.severity {
            Severity::Info => tracing::info!("{}", checks::line(p)),
            Severity::Error => tracing::error!("{}", checks::line(p)),
            Severity::Warning | Severity::Unknown => tracing::warn!("{}", checks::line(p)),
        }
    }
}

/// What a browser shows instead of the web page while the server can not start: what to do, in
/// sentences. Only our own fix lines; what went wrong (it can name paths) is in the log.
async fn broken_text(State(board): State<HealthBoard>) -> Response {
    let mut body = String::from("Swiftly Engine can not start.\n");
    for p in board.problems() {
        if p.severity == Severity::Error {
            body.push('\n');
            body.push_str(&p.fix);
            body.push('\n');
        }
    }
    body.push_str("\nThe log says more: docker compose logs swiftly-engine\n");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// Only `/health` and a plain 503 that carries the fix lines.
/// `passing`: see [`App::trouble_passes`].
fn broken_app(passing: bool, health: HealthBoard, started: Instant) -> App {
    let router = Router::new()
        .route("/health", get(health_text))
        .fallback(broken_text)
        .with_state(health.clone());
    App {
        router,
        health,
        core: None,
        initial_scan_done: Arc::new(AtomicBool::new(false)),
        boot_time: started.elapsed(),
        setup_token: None,
        store: None,
        new_libs: None,
        _scan_stop: None,
        _meta: None,
        _media_jobs: None,
        _acoustid: None,
        _loudness: None,
        _sound: None,
        _mixprep: None,
        images: None,
        requests: None,
        seerr_link: None,
        music_requests: None,
        song_catalog: None,
        playlist_imports: None,
        music_switch: false,
        notify: None,
        scrobbler: None,
        simkl: None,
        notices: None,
        updates: None,
        outside: None,
        passing,
        maintenance: None,
        watchdog: watchdog::Watchdog::new(Arc::new(clock::SystemClock)),
        discovery: None,
        ext_hooks: None,
        plugins: None,
    }
}

struct Trigger(Arc<dyn LibraryScanner>);

/// Tells the scanner about a finished slskd album folder.
struct ScanFolder(Arc<dyn LibraryScanner>);

impl engine_requests::ImportTrigger for ScanFolder {
    fn ready(&self, folder: &std::path::Path) -> bool {
        self.0.reachable(folder)
    }

    fn scan(&self, folder: std::path::PathBuf) {
        let s = Arc::clone(&self.0);
        let _ = std::thread::Builder::new()
            .name("scan-slskd".into())
            .spawn(move || s.scan_paths(&[folder]));
    }
}

impl ScanTrigger for Trigger {
    fn ready(&self, folder: &std::path::Path) -> bool {
        self.0.reachable(folder)
    }

    fn trigger(&self, library: Id) {
        let s = Arc::clone(&self.0);
        let _ = std::thread::Builder::new()
            .name("scan-library".into())
            .spawn(move || s.scan_library(library));
    }

    fn trigger_paths(&self, paths: Vec<std::path::PathBuf>) {
        let s = Arc::clone(&self.0);
        let _ = std::thread::Builder::new()
            .name("scan-paths".into())
            .spawn(move || s.scan_paths(&paths));
    }

    fn holds_media(&self, folder: &std::path::Path) -> bool {
        self.0.reachable(folder)
            && engine_scan::holds_nothing(folder, &[]).is_ok_and(|nothing| !nothing)
    }
}

/// What the Jellyfin routes `Library/Refresh`, `Items/{id}/Refresh` and `System/Info/Storage` use.
struct JfHooks {
    scanner: Arc<dyn LibraryScanner>,
    paths: scanner::PathQueue,
    config_dir: std::path::PathBuf,
    health: HealthBoard,
    outside: scanner::OutsideLog,
    mapper: arrmap::PathMapper,
    store: Store,
    tasks: tasks::TaskBoard,
}

impl engine_api_jellyfin::Hooks for JfHooks {
    fn scan_title(&self, provider: engine_domain::Provider, external_id: &str) {
        let paths = arrscan::folders_for(&self.store, provider, external_id);
        if !paths.is_empty() {
            self.paths.add(paths);
        }
    }
    fn path_inside_libraries(&self) {
        self.outside.clear(&self.health);
    }
    fn path_outside_libraries(&self, path: &std::path::Path) {
        let roots: Vec<std::path::PathBuf> = LibraryRepo::list(&self.store)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|l| l.roots)
            .collect();
        match self.mapper.map(path, &roots) {
            arrmap::Mapped::Folder(folder) => {
                self.outside.mapped(path, &folder, &self.health);
                self.paths.add(vec![folder]);
            }
            arrmap::Mapped::Ambiguous => {
                self.outside.report(path, &self.health, true);
            }
            arrmap::Mapped::None => {
                self.outside.report(path, &self.health, false);
            }
        }
    }
    fn scan_library(&self, id: Id) {
        Trigger(Arc::clone(&self.scanner)).trigger(id);
    }
    fn scan_all(&self) {
        let s = Arc::clone(&self.scanner);
        let _ = std::thread::Builder::new()
            .name("scan-all".into())
            .spawn(move || s.scan_all());
    }
    fn scan_paths(&self, paths: Vec<std::path::PathBuf>) {
        self.paths.add(paths);
    }
    fn config_dir(&self) -> Option<std::path::PathBuf> {
        Some(self.config_dir.clone())
    }
    fn free_bytes(&self, path: &std::path::Path) -> Option<u64> {
        checks::free_bytes(path)
    }
    fn task_host(&self) -> Option<engine_api_jellyfin::tasks::SharedTasks> {
        Some(Arc::new(self.tasks.clone()))
    }
}

/// The id the apps remember this server by. Order: the saved setting (also set by
/// `PUT /admin/server-id`), then `SWIFTLY_SERVER_ID` at the very first start (a Jellyfin id taken
/// over in Compose), else a fresh one. A saved id always wins over the env, so a later change
/// of the env never moves an id under running apps (reason: same rule as the route).
/// The first full scan. A panic in it is logged, and the scan counts as done anyway, so the
/// image prewarm and the watcher still start.
fn run_initial_scan(s: &dyn LibraryScanner, done: &AtomicBool) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.scan_all())).is_err() {
        tracing::error!("the first scan of all libraries panicked");
    }
    done.store(true, Ordering::SeqCst);
}

/// An emptied cache: the pictures made from media files come back batch by batch, while the watcher
/// already runs, until none is left or the app is dropped.
fn restore_lost_pictures(s: &dyn LibraryScanner, stop: &std::sync::mpsc::Receiver<()>) {
    use std::sync::mpsc::TryRecvError::Empty;
    while matches!(stop.try_recv(), Err(Empty)) && s.restore_pictures() {}
}

fn server_id(store: &Store) -> Id {
    server_id_with(store, std::env::var("SWIFTLY_SERVER_ID").ok().as_deref())
}

fn server_id_with(store: &Store, env: Option<&str>) -> Id {
    if let Ok(Some(v)) = SettingRepo::get(store, "server_id")
        && let Some(id) = v.as_str().and_then(|s| Id::from_hex(s).ok())
    {
        return id;
    }
    let from_env = env.and_then(|s| Id::from_hex(s.trim()).ok());
    if env.is_some() && from_env.is_none() {
        tracing::warn!("SWIFTLY_SERVER_ID is not a GUID (32 hex digits); a new server id is made");
    }
    let id = from_env.unwrap_or_else(engine_auth::fresh_id);
    let _ = SettingRepo::set(
        store,
        "server_id",
        serde_json::Value::String(id.to_string()),
        now_ms(),
    );
    id
}

/// The libraries the config asks for: the `SWIFTLY_LIBRARIES` override, else every top folder
/// of the media dir that is no shelf of books or photos.
fn wanted_libraries(cfg: &Config, problems: &mut Vec<Problem>) -> Vec<detect::LibrarySpec> {
    match &cfg.libraries {
        Some(text) => detect::parse_override(text).unwrap_or_else(|e| {
            problems.push(checks::problem(
                "libraries_env_invalid",
                Severity::Warning,
                e,
                "Fix SWIFTLY_LIBRARIES or remove it to detect libraries automatically.",
            ));
            Vec::new()
        }),
        None => {
            let mut found = detect::detect(&cfg.media_dir);
            // What is left out here gets its log line from the first look of `newlib`.
            found.retain(|s| detect::adds_itself(s.kind));
            found
        }
    }
}

/// Creates the libraries in `specs` that do not exist yet (and lets sniffed types follow their
/// content). Returns the ids of the libraries it created.
fn apply_libraries(
    store: &Store,
    cfg: &Config,
    specs: Vec<detect::LibrarySpec>,
    problems: &mut Vec<Problem>,
) -> Vec<Id> {
    let mut created = Vec::new();
    let existing = LibraryRepo::list(store).unwrap_or_default();
    let left_out = engine_import::left_out_folders(store).unwrap_or_default();
    for s in specs {
        let root = match detect::check_root(&s.root, &[&cfg.config_dir, &cfg.cache_dir]) {
            Ok(r) => r,
            Err(why) => {
                problems.push(checks::problem(
                    "library_rejected",
                    Severity::Warning,
                    format!(
                        "The folder {} can not be a library: {why}.",
                        s.root.display()
                    ),
                    "Mount your media at /media and keep it apart from /config and /cache.",
                ));
                continue;
            }
        };
        let s = detect::LibrarySpec { root, ..s };
        if let Some(l) = existing.iter().find(|l| l.roots.contains(&s.root)) {
            // Self-healing: a library whose type was guessed from its content follows the
            // content (a folder typed "shows" that also holds movies becomes mixed). Types
            // that a folder name, SWIFTLY_LIBRARIES or a person in the wizard chose are never
            // touched.
            let sniffed = cfg.libraries.is_none()
                && detect::kind_from_name(&l.name).is_none()
                && !l.kind_chosen;
            let guessable = |k: engine_domain::LibraryKind| {
                use engine_domain::LibraryKind as K;
                matches!(k, K::Movies | K::Shows | K::Mixed)
            };
            if sniffed && l.kind != s.kind && guessable(l.kind) && guessable(s.kind) {
                match LibraryRepo::set_kind(store, l.id, s.kind) {
                    Ok(()) => tracing::info!(
                        name = %l.name, from = l.kind.as_str(), to = s.kind.as_str(),
                        "library type updated from its content"
                    ),
                    Err(e) => {
                        tracing::warn!(name = %l.name, error = %e, "library type not updated")
                    }
                }
            }
            continue;
        }
        if cfg.libraries.is_none() && left_out.contains(&s.root) {
            continue;
        }
        // Another library has this folder already, whole or in part (taken over from an old
        // server, say `/media/x/films`): boot must not put its own on top.
        if cfg.libraries.is_none()
            && existing
                .iter()
                .flat_map(|l| &l.roots)
                .any(|r| r.starts_with(&s.root) || s.root.starts_with(r))
        {
            continue;
        }
        let new = NewLibrary {
            name: s.name.clone(),
            kind: s.kind,
            roots: vec![s.root.clone()],
            language: None,
            country: None,
            music_enabled: s.kind == engine_domain::LibraryKind::Music,
            now: now_ms(),
        };
        match LibraryRepo::create(store, new) {
            Ok(l) => {
                tracing::info!(name = %l.name, kind = l.kind.as_str(), root = %s.root.display(), "library added");
                created.push(l.id);
            }
            Err(e) => problems.push(checks::problem(
                "library_rejected",
                Severity::Warning,
                format!(
                    "The folder {} can not be used as a library: {e}.",
                    s.root.display()
                ),
                "Check the folder and its permissions.",
            )),
        }
    }
    created
}

/// Remux and transcode need a working ffmpeg; without one every playback stays Direct Play.
/// Hardware is detected here (test encodes, cached in `<cache>/hwaccel.json`).
fn transcoder(
    cfg: &Config,
    settings: &engine_core::settings::Settings,
) -> Option<engine_ffmpeg::TranscodeManager> {
    let version = std::process::Command::new(&cfg.ffmpeg)
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let first = String::from_utf8_lossy(&version.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned();
    // The full hardware test takes seconds: a fresh install starts with software and switches
    // when the test ends, so the server is ready at once.
    let (hw, probe) = match engine_ffmpeg::cached(
        &cfg.ffmpeg,
        std::path::Path::new("/dev/dri"),
        &cfg.cache_dir,
    ) {
        Ok(hw) => (hw, false),
        Err(_) => (engine_ffmpeg::HwInfo::none("unprobed"), true),
    };
    tracing::info!(ffmpeg = %first, hwaccel = %hw.kind, testing = probe, "transcoding available");
    // While the first test runs, a render node is the best guess for the automatic limits.
    let has_gpu = if probe {
        std::fs::read_dir("/dev/dri").is_ok_and(|d| {
            d.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
        })
    } else {
        hw.kind != "none"
    };
    let limits = resolve_limits(settings, has_gpu, |k| std::env::var(k).ok());
    let m = engine_ffmpeg::TranscodeManager::new(
        cfg.ffmpeg.clone(),
        cfg.ffprobe.clone(),
        cfg.cache_dir.clone(),
        hw,
        limits,
    );
    m.spawn_reaper(std::time::Duration::from_secs(5));
    if probe {
        m.start_hardware_test(false);
    }
    Some(m)
}

/// The limits: the automatic ones (from the hardware), then the explicit settings
/// (`transcoding.*`, only when one was stored: an advanced choice), then the environment
/// (`SWIFTLY_TRANSCODE_MAX_CONCURRENT`, `_MAX_PER_USER`, `_MIN_FREE_GB`), which wins so existing
/// setups keep working.
pub fn resolve_limits(
    settings: &engine_core::settings::Settings,
    hw: bool,
    env: impl Fn(&str) -> Option<String>,
) -> engine_ffmpeg::Limits {
    use engine_core::settings::Key;
    let mut l = engine_ffmpeg::Limits::auto(hw);
    let pick = |key: Key, var: &str| -> Option<u32> {
        env(var)
            .and_then(|v| v.trim().parse::<u32>().ok())
            .or_else(|| {
                settings
                    .is_set(key)
                    .unwrap_or(false)
                    .then(|| settings.get_u32(key).ok())
                    .flatten()
            })
    };
    if let Some(n) = pick(
        Key::TranscodingMaxConcurrent,
        "SWIFTLY_TRANSCODE_MAX_CONCURRENT",
    )
    .filter(|n| *n > 0)
    {
        l.heavy_global = n as usize;
    }
    if let Some(n) =
        pick(Key::TranscodingMaxPerUser, "SWIFTLY_TRANSCODE_MAX_PER_USER").filter(|n| *n > 0)
    {
        l.heavy_per_user = n as usize;
    }
    if let Some(n) = pick(Key::TranscodingMinFreeGb, "SWIFTLY_TRANSCODE_MIN_FREE_GB") {
        l.min_free_bytes = u64::from(n) << 30;
    }
    l
}

/// The settings for the support bundle: everything except secrets and names of people.
pub fn support_config(cfg: &Config) -> serde_json::Value {
    let mut v = serde_json::to_value(cfg).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        for k in ["admin_user", "admin_password", "admin_password_file"] {
            o.remove(k);
        }
    }
    v
}

/// Builds everything. Never fails: a server that can not work still starts and says why at
/// `/health` (one clear message instead of a crash loop).
pub fn boot(cfg: &Config, scanner: ScannerFactory) -> App {
    boot_full(cfg, scanner, meta::tmdb_key(), meta::builtin_key())
}

/// How long a server that can not work waits before it looks again.
pub const AGAIN: Duration = Duration::from_secs(10);

/// [`boot`], and again for as long as the reason is one that passes (a full disk, a folder that is not there yet): nobody
/// has to start the server by hand once there is room. `show` gets every app, also the ones that only say what is wrong.
/// `again`: how long it waits before each new look; `None`: one try.
pub fn boot_until_it_works(cfg: &Config, again: Option<Duration>, show: impl Fn(&App)) -> App {
    loop {
        let app = boot(cfg, default_scanner());
        show(&app);
        let Some(wait) = again.filter(|_| !app.works() && app.trouble_passes()) else {
            return app;
        };
        loop {
            std::thread::sleep(wait);
            // Only a look, so that the log does not say the same thing every few seconds.
            let now = checks::run(cfg);
            if !now.iter().any(|p| p.severity == Severity::Error) {
                break;
            }
        }
        tracing::info!("what kept the server from starting has passed, it starts");
    }
}

/// Like [`boot`] with the TMDB key given (tests pass `None` so no network is ever used).
pub fn boot_with_key(
    cfg: &Config,
    scanner: ScannerFactory,
    tmdb_key: Option<swiftly_net::redact::Secret>,
) -> App {
    boot_full(cfg, scanner, tmdb_key, None)
}

/// [`boot_with_key`] plus the key built into the release (used last, after an own and a saved key).
fn boot_full(
    cfg: &Config,
    scanner: ScannerFactory,
    tmdb_key: Option<swiftly_net::redact::Secret>,
    builtin_key: Option<swiftly_net::redact::Secret>,
) -> App {
    let started = Instant::now();
    let health = HealthBoard::default();
    let mut problems = checks::run(cfg);
    if problems.iter().any(|p| p.severity == Severity::Error) {
        log_problems(&problems);
        let passing = checks::passing(&problems);
        health.set(problems);
        return broken_app(passing, health, started);
    }
    let store = match dbsafe::open_with_restore(cfg, &mut problems) {
        Ok(s) => s,
        Err(e) => {
            problems.push(checks::problem(
                "database_open_failed",
                Severity::Error,
                format!("The database can not be opened: {e}."),
                "Check that /config is writable and not full, then restart.",
            ));
            log_problems(&problems);
            let passing = checks::passing(&problems);
            health.set(problems);
            return broken_app(passing, health, started);
        }
    };
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: server_id(&store),
            server_name: cfg.server_name.clone(),
            quick_connect_enabled: true,
        },
    )
    .with_default_language(meta::server_language())
    .without_books_and_photos()
    .with_meta(Arc::new(store.clone()))
    .with_segments(Arc::new(store.clone()))
    .with_optimized(Arc::new(store.clone()))
    .with_music_affinity(Arc::new(store.clone()))
    .with_music_sound(Arc::new(store.clone()))
    .with_follows(Arc::new(store.clone()))
    .with_invites(Arc::new(store.clone()))
    .with_old_server(Arc::new(jellyfin_import::OldSignIn(store.clone())))
    .with_activity(Arc::new(store.clone()))
    .with_playlists(Arc::new(store.clone()))
    .with_livetv(
        Arc::new(store.clone()),
        vec![cfg.config_dir.clone(), cfg.config_dir.join("livetv")],
    )
    .with_livetv_logos(cfg.cache_dir.join("livelogos"))
    .with_trickplay_cache(cfg.cache_dir.clone())
    .with_avatar_dir(cfg.config_dir.join("avatars"))
    // Frame grabs, TMDB downloads and resized copies; nothing else below /cache is served.
    .with_image_dir(cfg.cache_dir.join("thumbs"))
    .with_image_dir(cfg.cache_dir.join("tmdb"))
    .with_image_dir(cfg.cache_dir.join("images"))
    // Chapter pictures made at night, and the pictures an administrator uploaded (kept with the
    // configuration: they are not a cache).
    .with_image_dir(cfg.cache_dir.join("chapters"))
    .with_image_dir(cfg.config_dir.join("uploads"))
    .with_upload_dir(cfg.config_dir.join("uploads"))
    // Subtitles from OpenSubtitles that are kept away from the media folders (SUBS-1).
    .with_subtitle_dir(cfg.config_dir.join("subtitles"));
    if let Err(e) = core.init_transcoding_setting() {
        tracing::warn!(error = %e, "could not initialise transcoding.enabled");
    }
    core.apply_tuning();
    match core.init_requests_source() {
        Ok(true) => tracing::info!("the old requests switch was folded into requests.source"),
        Ok(false) => {}
        Err(e) => {
            tracing::warn!(error = %e, "could not fold requests.enabled into requests.source")
        }
    }
    advanced::init(&core, &store, !cfg.livetv_presets.trim().is_empty());
    if let Err(e) = core.init_convert_limits() {
        tracing::warn!(error = %e, "could not set up the video conversion limits");
    }

    livetv::enable_presets(&core, &cfg.livetv_presets);
    let core = core.with_host_zone(gate::zone_name(
        std::env::var("TZ").ok().as_deref(),
        std::path::Path::new("/etc"),
    ));
    core.warn_unknown_time_zone();
    let core = match transcoder(cfg, &core.settings()) {
        Some(t) => core.with_transcoder(t),
        None => core,
    };
    let images = engine_images::ImageService::new(
        cfg.cache_dir.join("images"),
        engine_images::default_permits(),
    )
    .with_max_bytes(cfg.cache_images_max_gb.saturating_mul(1 << 30));
    // `SWIFTLY_ANONYMOUS_IMAGES=false` is copied into the settings once; after that they decide.
    let anonymous_images =
        env_import::anonymous_images(&core.settings(), cfg.anonymous_images, now_ms());
    let neighbours = engine_auth::NeighbourWatch::live();
    if neighbours.with(engine_auth::Neighbours::is_active) {
        tracing::info!(
            "container network: another container without X-Forwarded-For counts as not at home"
        );
    }
    if neighbours.with(engine_auth::Neighbours::is_unsure) {
        tracing::warn!(
            "can not tell who is at home in this container network: the account list, the PIN and \
             accounts without a password stay closed (docs/FAQ.md)"
        );
    }
    let mut core = core
        .with_image_service(images.clone())
        .with_anonymous_images(anonymous_images)
        .with_trusted_proxies(
            engine_auth::TrustedProxies::parse(&cfg.trusted_proxies).unwrap_or_else(|e| {
                tracing::warn!("trusted_proxies ignored: {e}");
                engine_auth::TrustedProxies::loopback_only()
            }),
        )
        .with_neighbours(Arc::clone(&neighbours));

    let wd = watchdog::Watchdog::new(Arc::new(clock::SystemClock));
    // Every background job reports its runs here (Aufgaben page, Jellyfin ScheduledTasks).
    let tasks = tasks::TaskBoard::new(Arc::new(clock::SystemClock), Some(store.clone()));
    let maintenance = Arc::new(
        ops::Maintenance::new(
            store.clone(),
            cfg.clone(),
            Arc::new(clock::SystemClock),
            health.clone(),
            wd.clone(),
        )
        .with_tasks(tasks.clone())
        .with_neighbours(neighbours),
    );
    let initial_scan_done = Arc::new(AtomicBool::new(false));
    // Night window, new titles by day, pause while anyone plays (gate.rs).
    let night = engine_domain::SettingRepo::get(&store, gate::WINDOW_KEY)
        .ok()
        .flatten();
    let gate = gate::Gate::from_env(
        Arc::new(clock::SystemClock),
        Arc::clone(&initial_scan_done),
        night.as_ref().and_then(serde_json::Value::as_str),
    );
    scanner::set_full_scan_gate({
        let g = Arc::clone(&gate);
        Arc::new(move || g.in_window())
    });
    scanner::set_used_since({
        let (g, devices) = (Arc::clone(&gate), store.clone());
        Arc::new(move |since| g.used_since(&devices, since))
    });
    // Metadata: NFO and local images always, TMDB with a key.
    let wake = meta::MetaWake::default();
    // No key in the environment or a file: the one saved on the settings page (or by the wizard).
    // The key from the environment or a key file is copied into the settings once; after that the
    // saved key decides (the settings page changes it).
    let tmdb_key = env_import::tmdb_key(&store, &cfg.config_dir, tmdb_key, now_ms());
    // Also on a start with a saved key: removing that one leads back to the built-in key.
    let has_builtin = meta::builtin_is_next(tmdb_key.as_ref(), builtin_key.as_ref());
    let picked = meta::pick_key(
        tmdb_key,
        || {
            let m = requests::load_master_key(&cfg.config_dir).ok()?;
            setup_backend::stored_tmdb(&store, &m).map(swiftly_net::redact::Secret::new)
        },
        builtin_key,
    );
    let uses_builtin = picked
        .as_ref()
        .is_some_and(|(_, s)| *s == meta::KeySource::BuiltIn);
    let tmdb_key = picked.map(|(k, _)| k);
    let has_key = tmdb_key.is_some();
    let discover_key = tmdb_key.clone();
    if uses_builtin {
        tracing::info!(
            "TMDB is on with the key built into this release; your own key (SWIFTLY_TMDB_KEY or the settings page) replaces it, SWIFTLY_TMDB_BUILTIN=off turns it off"
        );
    }
    if !has_key {
        problems.push(checks::problem(
            "metadata_no_key",
            Severity::Info,
            "TMDB is off: titles and pictures come from NFO files and images next to your media.",
            "Set SWIFTLY_TMDB_KEY (or SWIFTLY_TMDB_KEY_FILE) to add TMDB data.",
        ));
    }
    core = core.with_poster_wishes(wake.poster_wishes());
    wake.set_window_source({
        let g = Arc::clone(&gate);
        move || g.permit() == gate::Permit::Any
    });
    let meta_setup = meta::start(
        engine_meta::MetaEnv::from_one(store.clone(), cfg.cache_dir.join("tmdb"), Arc::new(now_ms)),
        tmdb_key,
        &wake,
        {
            let health = health.clone();
            move |line| health.set_metadata(line)
        },
        {
            let health = health.clone();
            move |p| health.set_tmdb_problem(p)
        },
        Some(tasks.clone()),
    );
    let mut meta_runtime = None;
    if let Some(m) = meta_setup {
        if let Some(id) = m.identifier {
            core = core.with_identifier(id);
        }
        if let Some(id) = m.music_identifier {
            core = core.with_music_identifier(id);
        }
        meta_runtime = Some(m.runtime);
    }

    // After every Core::with_*: the optimizer holds a clone, and with_* only works on an unshared Core.
    let media_jobs = mediajobs::start(
        store.clone(),
        cfg,
        wd.clone(),
        Arc::clone(&gate),
        health.clone(),
        Some(Arc::new(optimize::Optimizer::new(
            core.clone(),
            store.clone(),
            cfg,
        ))),
        Some(tasks.clone()),
        Some(core.hub().subscribe()),
    );

    // First admin from the environment (the NAS .env), else the local setup route.
    if core.setup_required().unwrap_or(false)
        && let (Some(u), Some(p)) = (&cfg.admin_user, cfg.admin_password_value())
    {
        match core.create_first_admin_from_env(u, p.expose()) {
            Ok(_) => tracing::info!(user = %u, "admin created from SWIFTLY_ADMIN_USER"),
            Err(e) => problems.push(checks::problem(
                "admin_env_invalid",
                Severity::Warning,
                format!("The admin from SWIFTLY_ADMIN_USER was not created: {e}."),
                "Use a password of at least 8 characters.",
            )),
        }
    }
    // Every administrator waits for a first password: nobody can hand out a link, only the command line helps.
    if let Ok(people) = engine_domain::UserRepo::list(&store) {
        let admins = || people.iter().filter(|u| u.policy.is_administrator);
        if admins().next().is_some() && admins().all(engine_domain::User::password_missing) {
            tracing::warn!(
                "no administrator has a password, so nobody can sign in as one: stop the server and run `swiftly-engine admin reset-password <name>`"
            );
        }
    }
    let mut setup_token_file: Option<std::sync::Arc<std::path::PathBuf>> = None;
    if !cfg.allow_setup && core.setup_required().unwrap_or(false) {
        problems.push(checks::problem(
            "setup_disabled_no_admin",
            Severity::Warning,
            "Setup is switched off (SWIFTLY_ALLOW_SETUP=false) and no administrator exists.",
            "Set SWIFTLY_ADMIN_USER and SWIFTLY_ADMIN_PASSWORD, or turn SWIFTLY_ALLOW_SETUP back on.",
        ));
    }
    let setup_token: Option<Arc<str>> = if cfg.allow_setup && core.setup_required().unwrap_or(false)
    {
        let t = format!("{}{}", engine_auth::fresh_id(), engine_auth::fresh_id());
        // Never printed: `docker logs` must not be enough to claim the server.
        match setup_token::write(&cfg.config_dir, &t) {
            Ok(p) => {
                tracing::info!("setup token is in {}", p.display());
                setup_token_file = Some(std::sync::Arc::new(p));
            }
            Err(e) => {
                tracing::error!(error = %e, "setup token file could not be written");
                problems.push(checks::problem(
                    "setup_token_unwritable",
                    Severity::Error,
                    format!("The setup token could not be written to the config folder: {e}."),
                    "Make the config folder writable for the server, then restart it.",
                ));
            }
        }
        Some(t.into())
    } else {
        setup_token::remove_stale(&cfg.config_dir);
        None
    };

    let boot_specs = wanted_libraries(cfg, &mut problems);
    let boot_roots: Vec<std::path::PathBuf> = boot_specs.iter().map(|s| s.root.clone()).collect();
    apply_libraries(&store, cfg, boot_specs, &mut problems);

    {
        let c = core.clone();
        scanner::set_heavy_gate(Arc::new(move || c.heavy_transcode_active()));
    }
    {
        let c = core.clone();
        wake.set_playing_source(move |now| c.someone_playing(now));
    }
    let (warm_tx, warm_rx) = imgwarm::channel();
    let scanner: Arc<dyn LibraryScanner> = Arc::new(meta::WakingScanner {
        inner: scanner(
            &store,
            cfg,
            Arc::new(gate::NewTitleTap {
                inner: Arc::new(core.hub().clone()),
                gate: Arc::clone(&gate),
                warm: Some(warm_tx.clone()),
            }) as Arc<dyn engine_domain::EventSink>,
        ),
        wake: wake.clone(),
    });
    taskdefs::register(taskdefs::Parts {
        board: tasks.clone(),
        cfg: cfg.clone(),
        gate: Arc::clone(&gate),
        maintenance: Arc::clone(&maintenance),
        scanner: Arc::clone(&scanner),
        wake,
        events: core.hub().subscribe(),
    });
    {
        let c = core.clone();
        gate.set_playing_source(move |now| c.someone_playing(now));
        let c = core.clone();
        let s = store.clone();
        gate.set_watchable_source(move |ids| {
            use engine_domain::{ItemKind, ItemRepo};
            let rows = ItemRepo::by_ids(&s, ids).unwrap_or_default();
            let video = |i: &engine_domain::Id| {
                rows.get(i)
                    .is_some_and(|r| matches!(r.kind, ItemKind::Movie | ItemKind::Episode))
            };
            ids.iter().copied().filter(video).collect()
        });
        // Where the speed of reading can not be seen it can not be kept low either.
        gate.set_converting_source(move || c.converts_now() || !engine_ffmpeg::proc::can_pace());
    }
    let mixprep = mixprep::start(core.clone(), Arc::clone(&gate), tasks.clone());
    imgwarm::start(
        core.clone(),
        Arc::clone(&gate),
        Arc::clone(&initial_scan_done),
        warm_rx,
    );
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    {
        let (s, done) = (Arc::clone(&scanner), Arc::clone(&initial_scan_done));
        let wd = wd.clone();
        let _ = std::thread::Builder::new()
            .name("scanner".into())
            .spawn(move || {
                // Scanner threads (and the ffprobe they start) run at the lowest priority.
                gate::lower_priority();
                // A scan has no stop hook: the watchdog only reports one that is silent for 6 h.
                let guard = wd.watch("scan", "all libraries", 6 * 3600);
                run_initial_scan(s.as_ref(), &done);
                drop(guard);
                let _ = warm_tx.send(());
                let _watch = s.watch();
                restore_lost_pictures(s.as_ref(), &stop_rx);
                // Parked until the app is dropped; the handle stops the watcher with it.
                let _ = stop_rx.recv();
            });
    }

    let master = match requests::load_master_key(&cfg.config_dir) {
        Ok(k) => k,
        Err(e) => {
            problems.push(checks::problem(
                "master_key_unusable",
                Severity::Error,
                format!("The key file for stored Radarr/Sonarr keys is unusable: {e}."),
                "Fix or restore keys/master.key in the config folder, then restart.",
            ));
            log_problems(&problems);
            let passing = checks::passing(&problems);
            health.set(problems);
            return broken_app(passing, health, started);
        }
    };
    // SWIFTLY_SEERR_URL / _KEY_FILE: copied into the settings once, then the settings decide.
    env_import::seerr(
        &store,
        &master,
        std::env::var("SWIFTLY_SEERR_URL").ok(),
        std::env::var_os("SWIFTLY_SEERR_KEY_FILE").map(std::path::PathBuf::from),
        now_ms(),
    );
    log_problems(&problems);
    health.set(problems);
    // AcoustID (D6): identifies badly tagged tracks at night, with the admin's own key.
    let acoustid_host = acoustid::AcoustHost::new(&store, &master, &cfg.ffmpeg);
    let acoustid_job = cfg
        .music
        .then(|| acoustid::start(Arc::clone(&acoustid_host), cfg, Arc::clone(&gate)));
    // Loudness (R2) of the own music, also without `SWIFTLY_MUSIC`: until the admin switches
    // `music.loudness` off.
    let loudness_job = loudness::start(store.clone(), cfg.ffmpeg.clone(), Arc::clone(&gate));
    // What the songs sound like, for the radio and "similar": until `music.sound` is off.
    let sound_job = soundprint::start(
        core.clone(),
        store.clone(),
        cfg.ffmpeg.clone(),
        Arc::clone(&gate),
    );
    let requests = requests::build(
        &store,
        Arc::new(core.hub().clone()) as Arc<dyn engine_domain::EventSink>,
        &master,
        discover_key,
        Arc::new(now_ms),
    );
    let hub_sink = || Arc::new(core.hub().clone()) as Arc<dyn engine_domain::EventSink>;
    let (music_catalog, music_albums) = meta::music_search(&cfg.cache_dir).unzip();
    let songs_info = music_albums.clone();
    let music_requests = requests::build_music(
        &store,
        hub_sink(),
        &master,
        Arc::new(now_ms),
        // SWIFTLY_MUSIC: without it neither Soulseek nor Usenet is there.
        music_albums.filter(|_| cfg.music),
        Arc::new(ScanFolder(Arc::clone(&scanner))),
    )
    .with_slskd_verify(Arc::new(engine_media::FfprobeProbe::new(
        &cfg.ffprobe,
        &cfg.ffmpeg,
    )))
    .with_usenet_verify(Arc::new(engine_media::FfprobeProbe::new(
        &cfg.ffprobe,
        &cfg.ffmpeg,
    )));
    // Single songs through Lidarr only need the release list of MusicBrainz.
    let music_requests = match songs_info {
        Some(info) => music_requests.with_songs(info, Arc::new(ScanFolder(Arc::clone(&scanner)))),
        None => music_requests,
    };
    let playlist_imports = engine_requests::playlist_import::PlaylistImports::new(
        Arc::new(store.clone()),
        music_requests.clone(),
        meta::playlist_songs(),
        Arc::new(now_ms),
    );
    scanner::set_held_back({
        let m = music_requests.clone();
        Arc::new(move |path| m.holds_back(path))
    });
    let new_release_catalog = meta::new_release_catalog();
    let notices_svc = notify::build_notices(
        &store,
        hub_sink(),
        Arc::new(now_ms),
        &core,
        &health,
        &master,
    );
    let notify_svc = notify::build(&store, &master, VERSION, Arc::new(now_ms));
    let scrobbler = scrobble::build(&store, &master, Arc::new(now_ms));
    core.set_play_sink(Arc::new(scrobbler.clone()));
    let simkl = watch_shelf::build(&store, &core, &master, Arc::new(now_ms));
    let refused: engine_scrobble::OnRefused = {
        let n = notices_svc.clone();
        Arc::new(move |user, service| n.on_account_refused(user, service))
    };
    scrobbler.on_refused(Arc::clone(&refused));
    simkl.on_refused(refused);
    let subtitles_svc = engine_subtitles::Subtitles::new(engine_subtitles::SubtitlesConfig {
        settings: Arc::new(store.clone()) as Arc<dyn engine_domain::SettingRepo>,
        seal: engine_requests::crypto::Seal::new(&master),
        clock: Arc::new(now_ms),
        base_url: None,
        timing: engine_subtitles::Timing::default(),
    });
    let subsonic_apps = engine_api_opensubsonic::AppPasswords::new(
        Arc::new(store.clone()) as Arc<dyn engine_domain::SettingRepo>,
        &master,
        Arc::new(now_ms),
    );
    core.set_password_vault(Arc::new(subsonic_apps.clone()));
    let live_origin = engine_auth::LiveOrigin::default();
    let outside = outside::Outside::new(
        &store,
        &core,
        cfg,
        Arc::new(clock::SystemClock),
        live_origin.clone(),
    );
    let v1 = engine_api_swiftly::router_with_live(
        V1State {
            core: core.clone(),
            health: health.clone(),
            scan: Arc::new(Trigger(Arc::clone(&scanner))),
            info: Arc::new(ServerInfo {
                version: VERSION.into(),
                started_at: now_ms(),
            }),
            setup_token: setup_token.clone(),
            setup_token_file,
        },
        Duration::from_secs(30),
        engine_api_swiftly::LiveConfig {
            published_origin: cfg.published_origin(),
            live_origin: live_origin.clone(),
            ..engine_api_swiftly::LiveConfig::default()
        },
    );
    let v1 = v1.layer(axum::Extension(engine_api_swiftly::lan::LanConfig {
        port: Some(cfg.port),
        published_url: cfg.published_url.clone(),
    }));
    let v1 = v1.layer(axum::Extension(
        Arc::new(outside::Handle(Arc::clone(&outside)))
            as Arc<dyn engine_api_swiftly::outside::OutsideHost>,
    ));
    // The Seerr connection follows the `requests.source` setting while the server runs.
    let seerr_link = engine_api_seerr::SeerrLink::new({
        let (core, store, master) = (core.clone(), store.clone(), master.clone());
        move || {
            if core.seerr_proxy_allowed() {
                seerr::upstream(&store, &master)
            } else {
                None
            }
        }
    });
    let v1 = v1
        .layer(axum::Extension(requests.clone()))
        .layer(axum::Extension(notify_svc.clone()))
        .layer(axum::Extension(scrobbler.clone()))
        .layer(axum::Extension(simkl.clone()))
        .layer(axum::Extension(engine_api_swiftly::MusicImportSettings(
            Arc::new(store.clone()) as Arc<dyn engine_domain::SettingRepo>,
        )))
        .layer(axum::Extension(notices_svc.clone()))
        .layer(axum::Extension(subtitles_svc.clone()));
    let v1 = v1
        .layer(axum::Extension(music_requests.clone()))
        .layer(axum::Extension(playlist_imports.clone()))
        .layer(axum::Extension(meta::wide_pictures(
            music_requests.clone(),
            &cfg.cache_dir,
        )));
    let v1 = if cfg.music {
        v1.layer(axum::Extension(engine_api_swiftly::MusicOn))
    } else {
        v1
    };
    // `inject_link` reads the extension, so it sits inside the layer that adds it.
    let v1 = match music_catalog {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let v1 = match new_release_catalog {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let v1 = match meta::top_artist_catalog() {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let v1 = match meta::music_covers(&cfg.cache_dir) {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let song_catalog = meta::song_catalog(&cfg.cache_dir);
    let v1 = match song_catalog.clone() {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let v1 = match meta::artist_pictures(&cfg.cache_dir) {
        Some(c) => v1.layer(axum::Extension(c)),
        None => v1,
    };
    let v1 = v1
        .layer(axum::middleware::from_fn(engine_api_swiftly::inject_link))
        .layer(axum::Extension(seerr_link.clone()));
    // After the scan of reported files the requests look at the library at once (a series closes
    // here); while downloads remain the scanner keeps expecting files.
    let after_scan = {
        let req = requests.clone();
        Arc::new(move || {
            let _ = req.evaluate_open();
            if req.has_downloads().unwrap_or(false) {
                hooks::expect_for(90_000);
            }
        })
    };
    let hook_svc = Arc::new(
        hooks::HookService::new(
            store.clone(),
            scanner::PathQueue::reported(Arc::clone(&scanner), Duration::from_millis(250))
                .with_done(after_scan),
        )
        .with_steady_clock({
            let core = core.clone();
            Box::new(move || core.steady_now())
        })
        .with_requests(requests.clone()),
    );
    let v1 = v1.layer(axum::Extension(
        Arc::clone(&hook_svc) as Arc<dyn engine_api_swiftly::ArrHooks>
    ));
    let ext_svc = ext_hooks::ExtService::new(
        store.clone(),
        core.clone(),
        Arc::clone(&scanner),
        &master,
        tasks.clone(),
    );
    let v1 = v1.layer(axum::Extension(
        Arc::clone(&ext_svc) as Arc<dyn engine_api_swiftly::ExtHooks>
    ));
    let plugins_svc = plugins::build(
        &store,
        &master,
        cfg,
        &core,
        &notices_svc,
        &notify_svc,
        &health,
    );
    let v1 = v1.layer(axum::Extension(
        Arc::new(plugins::Host(plugins_svc.clone())) as Arc<dyn engine_api_swiftly::PluginHost>,
    ));
    let v1 = v1
        .layer(axum::Extension(
            Arc::new(tasks.clone()) as Arc<dyn engine_api_jellyfin::tasks::TaskHost>
        ))
        .layer(axum::Extension(Arc::new(backups::Backups {
            store: store.clone(),
            cfg: cfg.clone(),
            clock: Arc::new(clock::SystemClock),
            tasks: tasks.clone(),
            maintenance: Arc::clone(&maintenance),
            restart: backups::terminate_self(),
        })
            as Arc<dyn engine_api_swiftly::BackupHost>));
    let updates = selfupdate::Updates::new(
        store.clone(),
        cfg.clone(),
        Arc::new(clock::SystemClock),
        selfupdate::Wiring {
            playing: {
                let g = Arc::clone(&gate);
                Arc::new(move || g.permit() == gate::Permit::Hold)
            },
            scanning: {
                let t = tasks.clone();
                Arc::new(move || t.is_running("scan") || t.is_running("backup"))
            },
            offset: gate::system_offset(),
            window: match selfupdate::window_from_env() {
                Some(w) => Arc::new(move || w),
                None => {
                    let g = Arc::clone(&gate);
                    Arc::new(move || g.window())
                }
            },
            playing_now: {
                let c = core.clone();
                Arc::new(move || c.someone_playing(now_ms()))
            },
            probe: Arc::new(selfupdate::says_version),
            announce: {
                let notices = notices_svc.clone();
                Arc::new(move |version: String| {
                    let notices = notices.clone();
                    let _ = std::thread::Builder::new()
                        .name("update-notice".into())
                        .spawn(move || notices.on_update_available(&version));
                })
            },
            restart: backups::terminate_self(),
            key: engine_update::release_key(),
            image: std::env::var("SWIFTLY_IMAGE_VERSION").unwrap_or_else(|_| VERSION.to_owned()),
            launcher: std::env::var_os("SWIFTLY_LAUNCHER").is_some(),
        },
        VERSION,
    );
    let v1 = v1.layer(axum::Extension(
        Arc::new(selfupdate::Handle(Arc::clone(&updates)))
            as Arc<dyn engine_api_swiftly::UpdateHost>,
    ));
    let v1 = v1.layer(axum::Extension(engine_api_swiftly::SupportConfig(
        support_config(cfg),
    )));
    let v1 = v1.layer(axum::Extension(
        acoustid_host as Arc<dyn engine_api_swiftly::AcoustAdmin>,
    ));
    let v1 = v1.layer(axum::Extension(Arc::new(
        setup_backend::TmdbStore::new(&store, &master, Arc::new(now_ms)).with_built_in(has_builtin),
    )
        as Arc<dyn engine_api_swiftly::TmdbKeyStore>));
    // The wizard's server side; `SWIFTLY_ALLOW_SETUP=false` switches every setup route off.
    let v1 = if cfg.allow_setup {
        v1.layer(axum::Extension(
            Arc::new(setup_backend::Backend::new(store.clone(), cfg, &master))
                as Arc<dyn engine_api_swiftly::SetupBackend>,
        ))
    } else {
        v1.layer(axum::Extension(engine_api_swiftly::SetupDisabled))
    };
    let importer = Arc::new(jellyfin_import::Importer(
        store.clone(),
        cfg.config_dir.join("avatars"),
        cfg.config_dir.clone(),
        engine_import::OwnServer {
            id: Some(server_id(&store).to_string()),
            port: Some(cfg.port),
        },
        master.clone(),
        media_host::MediaHost::new(cfg),
        engine_import::Kept::default(),
        engine_meta::MetaEnv::from_one(store.clone(), cfg.cache_dir.join("tmdb"), Arc::new(now_ms)),
        core.clone(),
    ));
    let v1 = v1
        .layer(axum::Extension(
            Arc::<jellyfin_import::Importer>::clone(&importer)
                as Arc<dyn engine_api_swiftly::JellyfinImport>,
        ))
        .layer(axum::Extension(
            importer as Arc<dyn engine_api_swiftly::ImportService>,
        ));
    let router = Router::new()
        .route("/health", get(health_text))
        .with_state(health.clone())
        .merge(hooks::router(hook_svc, core.clone()))
        .merge(ext_hooks::router(Arc::clone(&ext_svc)))
        .nest("/swiftly/v1", v1)
        .merge(engine_web::router())
        .merge(engine_api_opensubsonic::router_with_scan(
            core.clone(),
            subsonic_apps,
            Arc::new(music_scan::MusicScans::new(
                Arc::clone(&scanner),
                tasks.clone(),
            )),
        ))
        .nest(
            "/api/v1",
            engine_api_seerr::router_linked(core.clone(), requests.clone(), seerr_link.clone()),
        )
        .fallback_service(engine_api_jellyfin::router_with_hooks(
            core.clone(),
            Duration::from_secs(30),
            engine_api_jellyfin::SocketConfig::default(),
            Arc::new(JfHooks {
                scanner: Arc::clone(&scanner),
                paths: scanner::PathQueue::new(Arc::clone(&scanner), Duration::from_millis(1500)),
                config_dir: cfg.config_dir.clone(),
                health: health.clone(),
                outside: scanner::OutsideLog::default(),
                mapper: arrmap::PathMapper::default(),
                store: store.clone(),
                tasks: tasks.clone(),
            }),
        ))
        .layer(axum::Extension(subtitles_svc))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&outside),
            outside::front,
        ));
    App {
        outside: Some(outside),
        router,
        health,
        core: Some(core),
        initial_scan_done,
        boot_time: started.elapsed(),
        setup_token,
        new_libs: newlib::NewLibraries::new(&store, cfg, Arc::clone(&scanner), boot_roots),
        store: Some(store),
        _scan_stop: Some(stop_tx),
        _meta: meta_runtime,
        _media_jobs: Some(media_jobs),
        _acoustid: acoustid_job,
        _loudness: Some(loudness_job),
        _sound: Some(sound_job),
        _mixprep: Some(mixprep),
        images: Some(images),
        requests: Some(requests),
        seerr_link: Some(seerr_link),
        music_requests: Some(music_requests),
        song_catalog,
        playlist_imports: Some(playlist_imports),
        music_switch: cfg.music,
        notify: Some(notify_svc),
        scrobbler: Some(scrobbler),
        simkl: Some(simkl),
        notices: Some(notices_svc),
        maintenance: Some(maintenance),
        watchdog: wd,
        discovery: cfg.discovery.then(|| DiscoverySettings {
            port: cfg.port,
            published_url: cfg.published_url.clone(),
            bind: ([0, 0, 0, 0], discovery::PORT).into(),
        }),
        ext_hooks: Some(ext_svc),
        plugins: Some(plugins_svc),
        updates: Some(updates),
        passing: false,
    }
}

impl App {
    /// Starts the async background jobs (Quick Connect sweep, nightly backup). Call inside the runtime.
    pub fn start_background(&self) {
        if let Some(core) = &self.core {
            engine_api_jellyfin::spawn_sweeper(core.clone());
        }
        if let Some(images) = &self.images {
            images.spawn_maintenance(Duration::from_secs(600));
        }
        if let (Some(req), Some(core), Some(link)) = (&self.requests, &self.core, &self.seerr_link)
        {
            requests::spawn_loop(req.clone(), core.clone(), link.clone());
        }
        if let (Some(p), Some(core)) = (&self.playlist_imports, &self.core) {
            requests::spawn_playlist_loop(p.clone(), core.clone());
        }
        if let (Some(m), Some(core)) = (&self.music_requests, &self.core) {
            requests::spawn_music_loop(m.clone(), core.hub(), self.music_switch);
        }
        if let (Some(m), Some(c)) = (&self.music_requests, &self.song_catalog) {
            requests::spawn_chart_loop(m.clone(), Arc::clone(c));
        }
        if let (Some(n), Some(core), Some(store)) = (&self.notify, &self.core, &self.store) {
            notify::spawn(n, core.hub(), self.health.clone(), store.clone(), VERSION);
        }
        if let Some(s) = &self.scrobbler {
            s.spawn();
        }
        if let (Some(s), Some(core)) = (&self.simkl, &self.core) {
            s.spawn(core.hub().subscribe());
        }
        if let (Some(n), Some(core)) = (&self.notices, &self.core) {
            n.spawn(core.hub().subscribe());
            if let Some(r) = n.relay() {
                r.start();
            }
        }
        if let Some(e) = &self.ext_hooks {
            e.spawn_loop();
        }
        if let Some(p) = &self.plugins {
            p.start();
        }
        if let Some(u) = &self.updates {
            u.spawn();
        }
        discovery::spawn(self);
        livetv::spawn(self);
        let Some(store) = self.store.clone() else {
            return;
        };
        if let Some(core) = &self.core {
            // A finished scan becomes a line in the activity log.
            let (core, mut rx) = (core.clone(), core.hub().subscribe());
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(engine_domain::Event::ScanProgress {
                            library,
                            state: engine_domain::ScanState::Done { stats },
                            ..
                        }) => {
                            let c = core.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                c.log_scan_done(library, &stats);
                            })
                            .await;
                        }
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        if let Some(core) = &self.core {
            // A commit wakes the sockets, which then pull `sync` (ARCHITECTURE.md 2.7a).
            let (hub, mut rx) = (core.hub().clone(), store.db().watch_committed_seq());
            tokio::spawn(async move {
                hub.bump(*rx.borrow());
                while rx.changed().await.is_ok() {
                    hub.bump(*rx.borrow());
                }
            });
        }
        if let Some(n) = self.new_libs.clone() {
            // A new top folder under the media dir becomes a library within about a minute.
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    let n = Arc::clone(&n);
                    let _ = isolate::supervised("new libraries", move || {
                        n.check();
                    })
                    .await;
                }
            });
        }
        if let Some(m) = self.maintenance.clone() {
            let wd = self.watchdog.clone();
            tokio::spawn(async move {
                // First pass after a minute (the backup waits for the first scan's writes), then
                // every minute: backups, database care, caches and the watchdog.
                tokio::time::sleep(Duration::from_secs(60)).await;
                loop {
                    let m2 = Arc::clone(&m);
                    let _ = isolate::supervised("maintenance", move || m2.run_due()).await;
                    wd.check();
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        }
    }

    /// Looks for top folders under the media dir that appeared since boot (or the last check),
    /// creates their libraries and scans them (blocking). Returns how many libraries it made.
    /// The background loop calls this every minute; tests call it directly.
    pub fn check_new_libraries(&self) -> usize {
        self.new_libs.as_ref().map_or(0, |n| n.check())
    }

    /// The own domain and HTTPS; `None` when the server is broken.
    pub fn outside(&self) -> Option<&Arc<outside::Outside>> {
        self.outside.as_ref()
    }

    /// The update service, for tests.
    #[doc(hidden)]
    pub fn updates(&self) -> Option<&Arc<selfupdate::Updates>> {
        self.updates.as_ref()
    }

    /// The database handle, for tests that change libraries behind the server's back.
    #[doc(hidden)]
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// False for the server that only says what is wrong (`broken_app`).
    #[must_use]
    pub fn works(&self) -> bool {
        self.core.is_some()
    }

    /// The server does not work for a reason that passes (disk, rights, a lock) and says nothing
    /// about the version.
    #[must_use]
    pub fn trouble_passes(&self) -> bool {
        self.passing
    }

    /// After [`App::close`]: when an update waits, the last copy of the database for it.
    pub fn hand_over(&self) {
        if let Some(u) = &self.updates {
            u.hand_over();
        }
    }

    /// Checkpoints and closes the database (after the listener is down).
    pub fn close(&self) {
        if let Some(p) = &self.plugins {
            p.close();
        }
        self.watchdog.cancel_all();
        if let Some(r) = self.notices.as_ref().and_then(|n| n.relay()) {
            r.stop();
        }
        if let Some(s) = &self.store {
            s.db().close();
        }
    }
}

#[cfg(test)]
mod initial_scan_tests {
    use super::*;

    struct Broken;
    impl LibraryScanner for Broken {
        fn scan_all(&self) {
            panic!("scanner broke");
        }
        fn scan_library(&self, _: Id) {}
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    /// Has lost pictures for some batches.
    struct Lost(std::sync::atomic::AtomicU32);
    impl LibraryScanner for Lost {
        fn scan_all(&self) {}
        fn scan_library(&self, _: Id) {}
        fn restore_pictures(&self) -> bool {
            self.0.fetch_sub(1, Ordering::SeqCst) > 1
        }
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    /// Knows folders of the library, but its disk is away.
    struct Away;
    impl LibraryScanner for Away {
        fn scan_all(&self) {}
        fn scan_library(&self, _: Id) {}
        fn reachable(&self, _: &std::path::Path) -> bool {
            false
        }
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    /// Only the import folder the server made in the mount point is there: the scan calls such a
    /// library offline, so nothing may be removed from it either.
    #[test]
    fn a_folder_the_scan_calls_away_holds_no_media() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("Swiftly Import")).unwrap();
        assert!(Trigger(Arc::new(Broken)).holds_media(d.path()));
        assert!(!Trigger(Arc::new(Away)).holds_media(d.path()));
    }

    /// Removing missing titles asks this first: the bare mount point of an unplugged disk may hold
    /// what a file manager or a NAS left there.
    #[test]
    fn a_folder_with_only_hidden_files_holds_no_media() {
        let d = tempfile::tempdir().unwrap();
        let t = Trigger(Arc::new(Broken));
        assert!(!t.holds_media(&d.path().join("gone")));
        std::fs::write(d.path().join(".DS_Store"), b"1").unwrap();
        std::fs::create_dir(d.path().join("@eaDir")).unwrap();
        assert!(!t.holds_media(d.path()));
        std::fs::create_dir(d.path().join("Heat")).unwrap();
        assert!(t.holds_media(d.path()));
    }

    #[test]
    fn lost_pictures_are_made_until_none_is_left_or_the_app_stops() {
        let lost = Arc::new(Lost(3.into()));
        let s = meta::WakingScanner {
            inner: Arc::clone(&lost) as Arc<dyn LibraryScanner>,
            wake: meta::MetaWake::default(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        restore_lost_pictures(&s, &rx);
        assert_eq!(lost.0.load(Ordering::SeqCst), 0);
        lost.0.store(3, Ordering::SeqCst);
        drop(tx);
        restore_lost_pictures(&s, &rx);
        assert_eq!(lost.0.load(Ordering::SeqCst), 3, "stopped");
    }

    #[test]
    fn a_panicking_first_scan_still_counts_as_done() {
        let done = AtomicBool::new(false);
        run_initial_scan(&Broken, &done);
        assert!(done.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod server_id_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const THEIRS: &str = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";

    fn store(dir: &std::path::Path) -> Store {
        Store::open(&dir.join("engine.db"), engine_db::DbOptions::default()).unwrap()
    }

    #[test]
    fn env_id_is_used_at_first_start_and_saved_then_the_env_never_moves_it() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        let first = server_id_with(&s, Some(THEIRS));
        assert_eq!(first, Id::from_hex(THEIRS).unwrap());
        // A later, different env value changes nothing: the saved id wins.
        assert_eq!(server_id_with(&s, Some("f".repeat(32).as_str())), first);
        assert_eq!(server_id_with(&s, None), first);
    }

    #[test]
    fn a_bad_env_value_falls_back_to_a_fresh_id() {
        let d = tempfile::tempdir().unwrap();
        let s = store(d.path());
        let id = server_id_with(&s, Some("not a guid"));
        assert_ne!(id, Id::from_hex(THEIRS).unwrap());
        assert_eq!(server_id_with(&s, None), id);
    }
}

#[cfg(test)]
mod builtin_key_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The whole start with the key of the release and nothing else (a placeholder; the library is
    /// empty and nothing runs in the background, so nobody is asked anything).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_built_in_key_alone_reaches_the_requests() {
        for built_in in [true, false] {
            let d = tempfile::tempdir().unwrap();
            for sub in ["media", "config"] {
                std::fs::create_dir_all(d.path().join(sub)).unwrap();
            }
            let cfg = Config {
                config_dir: d.path().join("config"),
                cache_dir: d.path().join("cache"),
                media_dir: d.path().join("media"),
                ffprobe: "ffprobe".into(),
                ffmpeg: "ffmpeg".into(),
                discovery: false,
                ..Config::default()
            };
            let key = built_in.then(|| swiftly_net::redact::Secret::new("eyJplace.holder.only"));
            let app = boot_full(&cfg, default_scanner(), None, key);
            assert_eq!(app.requests.as_ref().unwrap().can_search(), built_in);
        }
    }
}

#[cfg(test)]
mod limits_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use engine_core::settings::{Key, Settings};

    fn settings(dir: &std::path::Path) -> Settings {
        let store = Store::open(&dir.join("engine.db"), engine_db::DbOptions::default()).unwrap();
        Settings::new(Arc::new(store))
    }

    /// No stored value: the limits are exactly the hardware's automatic ones, whatever the settings
    /// defaults are. A stored value (an advanced choice) wins, the environment wins over both.
    #[test]
    fn limits_follow_the_hardware_until_a_value_is_stored() {
        let d = tempfile::tempdir().unwrap();
        let st = settings(d.path());
        let none = |_: &str| None;
        for hw in [false, true] {
            let auto = engine_ffmpeg::Limits::auto(hw);
            let l = resolve_limits(&st, hw, none);
            assert_eq!(l.heavy_global, auto.heavy_global);
            assert_eq!(l.heavy_per_user, auto.heavy_per_user);
            assert_eq!(l.min_free_bytes, auto.min_free_bytes);
        }
        st.set_u32(Key::TranscodingMaxConcurrent, 5, 1).unwrap();
        st.set_u32(Key::TranscodingMaxPerUser, 3, 1).unwrap();
        st.set_u32(Key::TranscodingMinFreeGb, 7, 1).unwrap();
        let l = resolve_limits(&st, true, none);
        assert_eq!((l.heavy_global, l.heavy_per_user), (5, 3));
        assert_eq!(l.min_free_bytes, 7 << 30);
        let l = resolve_limits(&st, true, |k| {
            (k == "SWIFTLY_TRANSCODE_MAX_CONCURRENT").then(|| "9".to_owned())
        });
        assert_eq!(l.heavy_global, 9);
    }
}
