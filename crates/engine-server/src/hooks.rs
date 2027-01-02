//! Radarr, Sonarr and Lidarr tell the engine what they imported (INSTANT-1, I1): a "webhook"
//! connection calls `POST /swiftly/v1/hooks/{radarr|sonarr|lidarr}/{secret}` and the files
//! show up in the library at once, through a scan of just those paths.
//!
//! The secret in the address is the only key (the apps cannot sign in); a wrong one is 401.
//! Reported paths are the app's view of the disk: a saved path map (`from` -> `to`) translates
//! them, and without a map the folder is found by matching the path's tail against the library
//! roots (`arrmap`). A path that ends up outside every library root is ignored; nothing is ever
//! served from a reported path, it is only scanned.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use engine_db::Store;
use engine_domain::{EngineError, LibraryRepo, SettingRepo};
use serde_json::{Value, json};

use crate::arrmap::{Mapped, PathMapper};
use crate::scanner::PathQueue;

const SECRET_KEY: &str = "hooks.secret";
const MAPS_KEY: &str = "hooks.path_maps";
const LAST_KEY: &str = "hooks.last_call";
/// How long a "Grab" makes the watcher expect a file (the download may take a while).
const EXPECT_AFTER_GRAB_MS: i64 = 10 * 60 * 1000;
/// Paths one call may carry.
const MAX_PATHS: usize = 500;

static EXPECT_UNTIL_MS: AtomicI64 = AtomicI64::new(0);

/// True while a download is expected: a request is downloading or an app grabbed a release.
pub fn expecting() -> bool {
    EXPECT_UNTIL_MS.load(Ordering::Relaxed) > crate::now_ms()
}

/// Keeps `expecting` true for `ms` more milliseconds (never shortens it).
pub fn expect_for(ms: i64) {
    EXPECT_UNTIL_MS.fetch_max(crate::now_ms() + ms, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum App {
    Radarr,
    Sonarr,
    Lidarr,
}

impl App {
    fn parse(s: &str) -> Option<App> {
        match s {
            "radarr" => Some(App::Radarr),
            "sonarr" => Some(App::Sonarr),
            "lidarr" => Some(App::Lidarr),
            _ => None,
        }
    }
}

/// What a webhook body says, reduced to what matters here.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub event: String,
    /// Files that were added, renamed (old and new path) or deleted.
    pub files: Vec<String>,
    /// The title's own folder: used only when no file path came with the event.
    pub folders: Vec<String>,
    /// `movie.tmdbId` (Radarr) or `series.tmdbId` (Sonarr).
    pub tmdb_id: Option<i64>,
    /// `series.tvdbId` (Sonarr).
    pub tvdb_id: Option<i64>,
    /// `episodes[].seasonNumber` (Sonarr), sorted, distinct.
    pub seasons: Vec<u32>,
}

/// Events that can change what is on disk. `Grab`, `Test`, health and "added" events do not.
fn changes_disk(event: &str) -> bool {
    matches!(
        event.to_ascii_lowercase().as_str(),
        "download"
            | "upgrade"
            | "albumimport"
            | "import"
            | "importcomplete"
            | "rename"
            | "moviefiledelete"
            | "episodefiledelete"
            | "trackfiledelete"
            | "moviedelete"
            | "seriesdelete"
            | "artistdelete"
            | "albumdelete"
            | "retag"
            | "trackretag"
    )
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .and_then(|(_, v)| v.as_str())
        .filter(|s| !s.is_empty() && s.len() <= 4096)
}

fn number(v: &Value, key: &str) -> Option<i64> {
    field(v, key)?.as_i64().filter(|n| *n > 0)
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// The file objects of a body: `movieFile`, `episodeFile(s)`, `trackFile(s)` and the `renamed*`
/// lists, each an object or an array of objects.
const FILE_KEYS: [&str; 10] = [
    "movieFile",
    "movieFiles",
    "episodeFile",
    "episodeFiles",
    "trackFile",
    "trackFiles",
    "renamedMovieFiles",
    "renamedEpisodeFiles",
    "renamedTrackFiles",
    "deletedFiles",
];

pub fn parse(app: App, body: &Value) -> Parsed {
    let event = text(body, "eventType").unwrap_or_default().to_owned();
    let mut out = Parsed {
        event,
        ..Parsed::default()
    };
    let title_dir = match app {
        App::Radarr => field(body, "movie").and_then(|m| text(m, "folderPath")),
        App::Sonarr => field(body, "series").and_then(|s| text(s, "path")),
        App::Lidarr => field(body, "artist").and_then(|a| text(a, "path")),
    };
    if let Some(d) = title_dir {
        out.folders.push(d.to_owned());
    }
    let title = match app {
        App::Radarr => field(body, "movie"),
        App::Sonarr => field(body, "series"),
        App::Lidarr => None,
    };
    out.tmdb_id = title.and_then(|t| number(t, "tmdbId"));
    out.tvdb_id = title.and_then(|t| number(t, "tvdbId"));
    if let Some(Value::Array(eps)) = field(body, "episodes") {
        let mut s: Vec<u32> = eps
            .iter()
            .filter_map(|e| field(e, "seasonNumber")?.as_u64())
            .filter_map(|n| u32::try_from(n).ok())
            .collect();
        s.sort_unstable();
        s.dedup();
        out.seasons = s;
    }
    for key in FILE_KEYS {
        let Some(v) = field(body, key) else { continue };
        let list: Vec<&Value> = match v {
            Value::Array(a) => a.iter().collect(),
            Value::Object(_) => vec![v],
            _ => continue,
        };
        for f in list {
            for k in ["path", "previousPath"] {
                if let Some(p) = text(f, k) {
                    out.files.push(p.to_owned());
                }
            }
            // Older apps send only the part below the title folder.
            if text(f, "path").is_none()
                && let (Some(rel), Some(dir)) = (text(f, "relativePath"), title_dir)
            {
                out.files
                    .push(format!("{}/{rel}", dir.trim_end_matches('/')));
            }
            if let (Some(rel), Some(dir)) = (text(f, "previousRelativePath"), title_dir)
                && text(f, "previousPath").is_none()
            {
                out.files
                    .push(format!("{}/{rel}", dir.trim_end_matches('/')));
            }
        }
    }
    out.files.dedup();
    out
}

/// A path that is absolute and has only normal parts, else `None`.
fn clean(p: &str) -> Option<PathBuf> {
    let path = PathBuf::from(p);
    let ok = path.is_absolute()
        && !p.contains('\0')
        && !p.split('/').any(|s| s == "." || s == "..")
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
    ok.then_some(path)
}

/// Maps one reported path into a library root, `None` when nothing fits.
fn map_path(
    reported: &str,
    maps: &[(String, String)],
    roots: &[PathBuf],
    mapper: &PathMapper,
) -> Option<PathBuf> {
    let path = clean(reported)?;
    let inside = |p: &Path| roots.iter().any(|r| p.starts_with(r));
    for (from, to) in maps {
        let (Some(from), Some(to)) = (clean(from), clean(to)) else {
            continue;
        };
        if let Ok(rest) = path.strip_prefix(&from) {
            let mapped = to.join(rest);
            if inside(&mapped) {
                return Some(mapped);
            }
        }
    }
    if inside(&path) {
        return Some(path);
    }
    match mapper.map(&path, roots) {
        Mapped::Folder(f) => Some(f),
        Mapped::Ambiguous | Mapped::None => None,
    }
}

/// Wrong secrets one address may try before it is told to wait.
const FAILS_MAX: u32 = 10;
const FAILS_WINDOW_MS: i64 = 10 * 60_000;
/// Addresses kept at most (the oldest windows are dropped first).
const FAILS_KEEP: usize = 4096;

/// An IPv6 sender counts by its /64 (one home network), so a block of addresses is one address.
fn fail_key(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            std::net::IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

/// Counts wrong-secret calls per address: 10 in 10 minutes block that address for the rest of
/// the window. The attempted secret is never kept or logged.
#[derive(Default)]
struct FailGate(std::sync::Mutex<std::collections::HashMap<Option<std::net::IpAddr>, (i64, u32)>>);

impl FailGate {
    fn map(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<Option<std::net::IpAddr>, (i64, u32)>>
    {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `Some(seconds to wait)` while the address is blocked.
    fn blocked(&self, ip: Option<std::net::IpAddr>, now: i64) -> Option<u64> {
        let ip = ip.map(fail_key);
        let m = self.map();
        let (at, n) = *m.get(&ip)?;
        (n >= FAILS_MAX && now - at < FAILS_WINDOW_MS)
            .then(|| ((FAILS_WINDOW_MS - (now - at)) / 1000).max(1) as u64)
    }

    fn failed(&self, ip: Option<std::net::IpAddr>, now: i64) {
        let ip = ip.map(fail_key);
        let mut m = self.map();
        if m.len() >= FAILS_KEEP {
            m.retain(|_, (at, _)| now - *at < FAILS_WINDOW_MS);
            if m.len() >= FAILS_KEEP {
                // Keep every blocked address; only the ones still below the limit make room.
                m.retain(|_, (_, n)| *n >= FAILS_MAX);
            }
            if m.len() >= FAILS_KEEP && !m.contains_key(&ip) {
                return;
            }
        }
        let e = m.entry(ip).or_insert((now, 0));
        if now - e.0 >= FAILS_WINDOW_MS {
            *e = (now, 0);
        }
        e.1 += 1;
        if e.1 == FAILS_MAX {
            // Once per window and address; the address only, never what was tried.
            tracing::warn!(
                ip = ?ip,
                "a webhook address got {FAILS_MAX} wrong secrets: blocked for 10 minutes"
            );
        }
    }
}

pub struct HookService {
    fails: FailGate,
    /// Milliseconds that only pass, whatever the wall clock does.
    steady: Box<dyn Fn() -> i64 + Send + Sync>,
    store: Store,
    queue: PathQueue,
    mapper: PathMapper,
    requests: Option<engine_requests::Requests>,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Equal without leaking where the first difference is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

impl HookService {
    pub fn new(store: Store, queue: PathQueue) -> Self {
        HookService {
            fails: FailGate::default(),
            steady: Box::new(crate::now_ms),
            store,
            queue,
            mapper: PathMapper::default(),
            requests: None,
        }
    }

    /// The clock for the wait after wrong secrets; it must not jump.
    pub fn with_steady_clock(mut self, clock: Box<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.steady = clock;
        self
    }

    /// Swiftly Wish: a Radarr import closes the matching request at once.
    pub fn with_requests(mut self, r: engine_requests::Requests) -> Self {
        self.requests = Some(r);
        self
    }

    /// Remembers the last call that passed the secret check (shown in the settings).
    fn note_call(&self, app: App, event: &str) {
        let app = match app {
            App::Radarr => "radarr",
            App::Sonarr => "sonarr",
            App::Lidarr => "lidarr",
        };
        let event: String = event.chars().take(64).collect();
        let now = crate::now_ms();
        let _ = SettingRepo::set(
            &self.store,
            LAST_KEY,
            json!({"at": now, "app": app, "event": event}),
            now,
        );
    }

    /// The secret; made on first use and kept in the settings.
    fn secret(&self) -> engine_domain::Result<String> {
        if let Some(v) = SettingRepo::get(&self.store, SECRET_KEY)?
            && let Some(s) = v.as_str().filter(|s| s.len() >= 32)
        {
            return Ok(s.to_owned());
        }
        self.rotate_secret()
    }

    fn rotate_secret(&self) -> engine_domain::Result<String> {
        let bytes: [u8; 32] = rand::random();
        let s = hex(&bytes);
        SettingRepo::set(&self.store, SECRET_KEY, json!(s), crate::now_ms())?;
        Ok(s)
    }

    fn maps(&self) -> Vec<(String, String)> {
        SettingRepo::get(&self.store, MAPS_KEY)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value::<Vec<(String, String)>>(v).ok())
            .unwrap_or_default()
    }

    fn roots(&self) -> Vec<PathBuf> {
        LibraryRepo::list(&self.store)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|l| l.roots)
            .collect()
    }

    /// Handles one call. `Err(Unauthorized)` for a wrong secret; `Busy` for one once the caller's
    /// address tried too many of them.
    pub fn handle(
        &self,
        app: App,
        secret: &str,
        body: &[u8],
        from: Option<std::net::IpAddr>,
    ) -> Result<Value, EngineError> {
        // The right secret always counts: an address may stand for more than one caller, and the
        // wrong ones of somebody else must not hold up an import.
        let want = self.secret()?;
        if !same(&want, secret) {
            let now = (self.steady)();
            if let Some(wait) = self.fails.blocked(from, now) {
                return Err(EngineError::Busy {
                    retry_after: std::time::Duration::from_secs(wait),
                });
            }
            self.fails.failed(from, now);
            return Err(EngineError::Unauthenticated);
        }
        let v: Value = serde_json::from_slice(body)
            .map_err(|_| EngineError::invalid("body", "the body is not JSON"))?;
        let parsed = parse(app, &v);
        self.note_call(app, &parsed.event);
        if parsed.event.eq_ignore_ascii_case("test") {
            return Ok(json!({"ok": true, "event": "Test"}));
        }
        if parsed.event.eq_ignore_ascii_case("grab") {
            expect_for(EXPECT_AFTER_GRAB_MS);
            return Ok(json!({"ok": true, "accepted": 0, "event": parsed.event}));
        }
        if !changes_disk(&parsed.event) {
            return Ok(json!({"ok": true, "accepted": 0, "event": parsed.event}));
        }
        // The import happened: nothing is expected any more.
        EXPECT_UNTIL_MS.store(0, Ordering::Relaxed);
        let roots = self.roots();
        let maps = self.maps();
        let reported = if parsed.files.is_empty() {
            &parsed.folders
        } else {
            &parsed.files
        };
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut ignored = 0;
        for r in reported.iter().take(MAX_PATHS) {
            match map_path(r, &maps, &roots, &self.mapper) {
                Some(p) if !paths.contains(&p) => paths.push(p),
                Some(_) => {}
                None => {
                    ignored += 1;
                    tracing::warn!(
                        path = ?r,
                        "a webhook path is outside every library: set a path map in Settings > Libraries"
                    );
                }
            }
        }
        let accepted = paths.len();
        if !paths.is_empty() {
            self.queue.add(paths);
        }
        // Radarr imported a movie we can see: its request is closed now, not at the next loop turn.
        if accepted > 0
            && app == App::Radarr
            && matches!(
                parsed.event.to_ascii_lowercase().as_str(),
                "download" | "upgrade" | "import" | "importcomplete"
            )
            && let (Some(req), Some(tmdb)) = (&self.requests, parsed.tmdb_id)
            && let Err(e) = req.hook_movie_imported(tmdb)
        {
            tracing::warn!(error = %e, "a request could not be closed from a webhook");
        }
        Ok(json!({"ok": true, "event": parsed.event, "accepted": accepted, "ignored": ignored}))
    }
}

impl engine_api_swiftly::ArrHooks for HookService {
    fn show(&self) -> engine_domain::Result<Value> {
        let secret = self.secret()?;
        let url = |app: &str| format!("/swiftly/v1/hooks/{app}/{secret}");
        Ok(json!({
            "urls": {"radarr": url("radarr"), "sonarr": url("sonarr"), "lidarr": url("lidarr")},
            "pathMaps": self.maps().into_iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
            "lastCall": SettingRepo::get(&self.store, LAST_KEY).ok().flatten(),
        }))
    }

    fn set_path_maps(&self, maps: Vec<(String, String)>) -> engine_domain::Result<Value> {
        SettingRepo::set(&self.store, MAPS_KEY, json!(maps), crate::now_ms())?;
        engine_api_swiftly::ArrHooks::show(self)
    }

    fn rotate(&self) -> engine_domain::Result<Value> {
        self.rotate_secret()?;
        engine_api_swiftly::ArrHooks::show(self)
    }
}

/// The two parts of the address after `/hooks/`.
#[derive(serde::Deserialize)]
struct HookAddress {
    app: String,
    secret: String,
}

/// The address a call really comes from (behind a trusted proxy the one it names).
struct Caller(std::net::IpAddr);

impl axum::extract::FromRequestParts<(Arc<HookService>, engine_core::Core)> for Caller {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        (_, core): &(Arc<HookService>, engine_core::Core),
    ) -> Result<Self, Self::Rejection> {
        Ok(Caller(
            engine_api_jellyfin::extract::client_addr(parts, core).ip,
        ))
    }
}

async fn hook(
    State((svc, _)): State<(Arc<HookService>, engine_core::Core)>,
    UrlPath(addr): UrlPath<HookAddress>,
    Caller(from): Caller,
    body: Bytes,
) -> Response {
    let HookAddress { app, secret } = addr;
    let Some(app) = App::parse(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let work = tokio::task::spawn_blocking(move || svc.handle(app, &secret, &body, Some(from)));
    let out = match tokio::time::timeout(std::time::Duration::from_secs(30), work).await {
        Ok(out) => out,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    match out {
        Ok(Ok(v)) => axum::Json(v).into_response(),
        Ok(Err(EngineError::Unauthenticated)) => StatusCode::UNAUTHORIZED.into_response(),
        Ok(Err(EngineError::Busy { retry_after })) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                axum::http::header::RETRY_AFTER,
                retry_after.as_secs().to_string(),
            )],
        )
            .into_response(),
        Ok(Err(EngineError::Invalid { message, .. })) => {
            (StatusCode::BAD_REQUEST, message).into_response()
        }
        Ok(Err(_)) | Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The hook routes, to be merged into the server's router.
pub fn router(svc: Arc<HookService>, core: engine_core::Core) -> Router {
    Router::new()
        .route("/swiftly/v1/hooks/{app}/{secret}", post(hook))
        .layer(DefaultBodyLimit::max(512 * 1024))
        .with_state((svc, core))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radarr_download_names_the_file() {
        let v = json!({"eventType": "Download", "movie": {"folderPath": "/movies/Heat (1995)"},
            "movieFile": {"relativePath": "Heat.mkv", "path": "/movies/Heat (1995)/Heat.mkv"}});
        let p = parse(App::Radarr, &v);
        assert_eq!(p.event, "Download");
        assert_eq!(p.files, ["/movies/Heat (1995)/Heat.mkv"]);
        assert_eq!(p.folders, ["/movies/Heat (1995)"]);
    }

    #[test]
    fn an_old_radarr_body_with_only_a_relative_path_is_joined() {
        let v = json!({"eventType": "Download", "movie": {"folderPath": "/movies/Heat (1995)/"},
            "movieFile": {"relativePath": "Heat.mkv"}});
        assert_eq!(
            parse(App::Radarr, &v).files,
            ["/movies/Heat (1995)/Heat.mkv"]
        );
    }

    #[test]
    fn sonarr_rename_lists_old_and_new_path() {
        let v = json!({"eventType": "Rename", "series": {"path": "/tv/Show"},
            "renamedEpisodeFiles": [{"previousPath": "/tv/Show/S1/a.mkv", "path": "/tv/Show/S1/b.mkv"}]});
        let p = parse(App::Sonarr, &v);
        assert_eq!(p.files, ["/tv/Show/S1/b.mkv", "/tv/Show/S1/a.mkv"]);
    }

    #[test]
    fn lidarr_import_lists_every_track() {
        let v = json!({"eventType": "Download", "artist": {"path": "/music/A"},
            "trackFiles": [{"path": "/music/A/1.flac"}, {"path": "/music/A/2.flac"}]});
        assert_eq!(parse(App::Lidarr, &v).files.len(), 2);
    }

    #[test]
    fn only_disk_events_count() {
        assert!(
            changes_disk("Download") && changes_disk("MovieFileDelete") && changes_disk("Rename")
        );
        assert!(!changes_disk("Grab") && !changes_disk("HealthIssue") && !changes_disk("Test"));
    }

    #[test]
    fn explicit_maps_win_and_nothing_leaves_the_roots() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("media/Filme");
        std::fs::create_dir_all(&root).unwrap();
        let roots = vec![root.clone()];
        let maps = vec![("/movies".to_owned(), root.display().to_string())];
        let m = PathMapper::default();
        assert_eq!(
            map_path("/movies/Heat (1995)/Heat.mkv", &maps, &roots, &m),
            Some(root.join("Heat (1995)/Heat.mkv")),
            "a file that is not there yet is still mapped"
        );
        assert_eq!(map_path("/movies/../etc/passwd", &maps, &roots, &m), None);
        assert_eq!(map_path("relative/x.mkv", &maps, &roots, &m), None);
        assert_eq!(map_path("/elsewhere/x.mkv", &[], &roots, &m), None);
    }

    #[test]
    fn secrets_compare_exactly() {
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}

#[cfg(test)]
mod fail_gate_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    struct NoScan;
    impl crate::LibraryScanner for NoScan {
        fn scan_all(&self) {}
        fn scan_library(&self, _: engine_domain::Id) {}
        fn watch(&self) -> Box<dyn std::any::Any + Send> {
            Box::new(())
        }
    }

    /// The block counts the time that passes, not the wall clock (which can jump).
    #[test]
    fn a_blocked_address_waits_for_the_time_that_passes() {
        let time = Arc::new(AtomicI64::new(1_000));
        let t2 = Arc::clone(&time);
        let queue = PathQueue::new(Arc::new(NoScan), std::time::Duration::ZERO);
        let mut svc = HookService::new(Store::new(), queue);
        svc.steady = Box::new(move || t2.load(Ordering::SeqCst));
        let from = Some("10.0.0.1".parse().unwrap());
        let blocked = || {
            let r = svc.handle(App::Radarr, "wrong", b"{}", from);
            matches!(r, Err(EngineError::Busy { .. }))
        };
        for _ in 0..FAILS_MAX {
            assert!(!blocked());
        }
        assert!(blocked());
        time.fetch_add(FAILS_WINDOW_MS - 1, Ordering::SeqCst);
        assert!(blocked());
        time.fetch_add(1, Ordering::SeqCst);
        assert!(!blocked());
    }

    #[test]
    fn the_eleventh_wrong_secret_blocks_that_address_only_and_the_window_ends() {
        let g = FailGate::default();
        let a: Option<std::net::IpAddr> = Some("10.0.0.1".parse().unwrap());
        let b: Option<std::net::IpAddr> = Some("10.0.0.2".parse().unwrap());
        for _ in 0..FAILS_MAX {
            assert!(g.blocked(a, 1_000).is_none());
            g.failed(a, 1_000);
        }
        assert!(g.blocked(a, 2_000).is_some(), "10 wrong ones: blocked");
        assert!(g.blocked(b, 2_000).is_none(), "another address is not");
        assert!(
            g.blocked(a, 1_000 + FAILS_WINDOW_MS).is_none(),
            "the window ends"
        );
    }
}
