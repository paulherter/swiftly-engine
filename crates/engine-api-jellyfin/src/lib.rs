//! Jellyfin-compatible HTTP adapter (ARCHITECTURE.md 2.1, 2.7): thin mapping over `engine-core`.
//! Routes are registered in lower case; the [`ci::Rewrite`] service lower-cases the request path
//! and strips the `/jellyfin`, `/emby` and `/mediabrowser` prefixes before routing.

#[cfg(all(feature = "test-peer", not(debug_assertions)))]
compile_error!(
    "the `test-peer` feature lets a request choose its own address: never build it in release"
);

mod accounts;
mod arr;
pub mod big;
mod books;
mod browse;
pub mod ci;
pub mod dto;
pub mod error;
pub mod extract;
mod filters;
mod handlers;
mod hls;
pub use hls::serve_transcode_segment;
mod collections;
mod identify;
mod images;
mod livetv;
mod livetv_dvr;
mod livetv_hdhr;
mod music;
mod mw;
mod playlists;
pub mod redact;
mod remote;
mod remote_subs;
mod socket;
mod stream;
mod stubs;
mod subs;
mod syncplay;
pub mod tasks;
mod trickplay;
mod views;
pub use dto::performing_artist_id;
pub use handlers::serve_image;
pub use livetv::{
    parse_iso as parse_iso_ms, pct as pct_encode, serve_feed, serve_feed_file, serve_live_stream,
};
pub use music::converted_copy_response;
pub use music::cut_response as cue_cut_response;
pub use music::{performing_name, performing_tracks};
pub use socket::SocketConfig;
pub use stream::bitrate_test_body;
pub use stream::respond as stream_response;
pub use stream::{Opts as StreamOpts, respond_with as stream_response_with};

/// A WebVTT answer with the subtitle headers (used by the signed Swiftly route).
pub fn subtitle_response(sub: engine_core::subs::SubText) -> axum::response::Response {
    subs::answer(sub, false)
}

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{MethodRouter, delete, get, post};
use engine_core::Core;

use crate::ci::Rewrite;
use crate::error::ApiError;

#[cfg(any(test, feature = "test-peer"))]
pub use crate::extract::TestPeer;

/// What the server wires in for the admin routes that act on the process (scan, restart, disk).
/// Every method has a harmless default, so tests and builds without a scanner need nothing.
pub trait Hooks: Send + Sync {
    /// Starts a scan of one library and returns at once.
    fn scan_library(&self, _id: engine_domain::Id) {}
    /// Starts a scan of every library and returns at once.
    fn scan_all(&self) {}
    /// Starts a scan of only what these paths touch (Radarr/Sonarr `Library/Media/Updated`). The
    /// paths are checked to lie inside a library root already. Default: a scan of everything.
    fn scan_paths(&self, _paths: Vec<std::path::PathBuf>) {
        self.scan_all();
    }
    /// Starts a scan of the folder of the title with this provider id (Radarr/Sonarr
    /// `Library/Movies/Updated?tmdbId=`, `Library/Series/Updated?tvdbId=`). Nothing happens when
    /// no title carries the id, like Jellyfin. Default: nothing.
    fn scan_title(&self, _provider: engine_domain::Provider, _external_id: &str) {}
    /// Restarts the server; `false` when this build can not (the route then does nothing).
    fn restart(&self) -> bool {
        false
    }
    /// The data folder (`/config`).
    fn config_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// A `Library/Media/Updated` path that lies outside every library root (the connected app
    /// sees the media under another mount than the engine). Jellyfin ignores these too; the
    /// server may log and show it once.
    fn path_outside_libraries(&self, _path: &std::path::Path) {}
    /// A `Library/Media/Updated` path inside a library arrived: earlier mismatches are gone.
    fn path_inside_libraries(&self) {}
    /// Free bytes on the filesystem of a path.
    fn free_bytes(&self, _path: &std::path::Path) -> Option<u64> {
        None
    }
    /// The job runner behind `ScheduledTasks`; without one only the scan task is listed.
    fn task_host(&self) -> Option<tasks::SharedTasks> {
        None
    }
}

/// Hooks that do nothing.
pub struct NoHooks;

impl Hooks for NoHooks {}

#[derive(Clone)]
pub struct AppState {
    pub core: Core,
    pub socket: socket::SocketConfig,
    pub hooks: std::sync::Arc<dyn Hooks>,
}

/// Runs blocking repository work off the async threads.
pub async fn blocking<T, F>(core: &Core, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> engine_domain::Result<T> + Send + 'static,
{
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|_| ApiError(engine_domain::EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

/// [`Core::resolve_user`] off the async threads (it reads SQLite).
pub async fn resolve_user(
    core: &Core,
    id: engine_domain::Id,
) -> Result<engine_domain::Id, ApiError> {
    blocking(core, move |c| Ok(c.resolve_user(id))).await
}

/// The Quick Connect sweep: every 60 s expired codes go.
pub fn spawn_sweeper(core: Core) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            tick.tick().await;
            let c = core.clone();
            let _ = tokio::task::spawn_blocking(move || c.sweep()).await;
        }
    })
}

type Entry = (
    &'static str,
    &'static [&'static str],
    MethodRouter<AppState>,
);

/// Every route once: path, methods and handlers. `router` registers exactly this list and
/// `route_table` exposes it, so the SEC-60 test (anonymous set == the fixed list) can not drift.
fn core_routes() -> Vec<Entry> {
    use accounts as a;
    use handlers as h;
    let auth_limit = DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/health", &["GET"], get(h::health)),
        ("/system/info/public", &["GET"], get(h::public_info)),
        ("/system/ping", &["GET", "POST"], get(h::ping).post(h::ping)),
        ("/users/public", &["GET"], get(h::public_users)),
        (
            "/users/authenticatebyname",
            &["POST"],
            post(h::auth_by_name).layer(auth_limit),
        ),
        (
            "/users/authenticatewithquickconnect",
            &["POST"],
            post(h::auth_quick_connect).layer(auth_limit),
        ),
        ("/quickconnect/enabled", &["GET"], get(h::qc_enabled)),
        (
            "/quickconnect/initiate",
            &["GET", "POST"],
            get(h::qc_initiate).post(h::qc_initiate),
        ),
        ("/quickconnect/connect", &["GET"], get(h::qc_connect)),
        ("/branding/configuration", &["GET"], get(h::branding)),
        ("/branding/css", &["GET"], get(h::branding_css)),
        ("/branding/css.css", &["GET"], get(h::branding_css)),
        (
            "/items/{id}/images/{kind}",
            &["GET", "POST", "DELETE"],
            post(images::upload)
                .layer(axum::extract::DefaultBodyLimit::max(
                    images::UPLOAD_BODY_LIMIT,
                ))
                .get(h::image)
                .delete(images::delete),
        ),
        (
            "/items/{id}/images/{kind}/{index}",
            &["GET", "POST", "DELETE"],
            post(images::upload_indexed)
                .layer(axum::extract::DefaultBodyLimit::max(
                    images::UPLOAD_BODY_LIMIT,
                ))
                .get(h::image_indexed)
                .delete(images::delete_indexed),
        ),
        ("/system/info", &["GET"], get(h::system_info)),
        ("/sessions/logout", &["POST"], post(h::logout)),
        ("/quickconnect/authorize", &["POST"], post(h::qc_authorize)),
        ("/users/me", &["GET"], get(h::me)),
        (
            "/users/{id}",
            &["GET", "DELETE"],
            get(h::user).delete(a::user_delete),
        ),
        ("/userviews", &["GET"], get(views::views)),
        ("/users/{id}/views", &["GET"], get(views::views_of)),
        (
            "/items",
            &["GET", "DELETE"],
            get(h::items).delete(a::items_delete),
        ),
        ("/users/{id}/items", &["GET"], get(h::items_of)),
        ("/genres", &["GET"], get(h::genres)),
        ("/items/latest", &["GET"], get(a::latest)),
        ("/users/{id}/items/latest", &["GET"], get(a::latest_of)),
        ("/useritems/resume", &["GET"], get(h::resume)),
        ("/users/{id}/items/resume", &["GET"], get(h::resume_of)),
        (
            "/items/{id}",
            &["GET", "POST", "DELETE"],
            get(h::item)
                .delete(a::item_delete)
                .post(identify::update)
                .layer(DefaultBodyLimit::max(512 * 1024)),
        ),
        ("/users/{id}/items/{item}", &["GET"], get(h::item_of)),
        ("/shows/nextup", &["GET"], get(a::next_up)),
        ("/shows/{id}/seasons", &["GET"], get(h::seasons)),
        ("/shows/{id}/episodes", &["GET"], get(h::episodes)),
        (
            "/items/{id}/playbackinfo",
            &["GET", "POST"],
            get(h::playback_info).post(h::playback_info),
        ),
        ("/playback/bitratetest", &["GET"], get(h::bitrate_test)),
        ("/videos/{id}/stream", &["GET"], get(stream::stream_plain)),
        (
            "/videos/{id}/stream.{ext}",
            &["GET"],
            get(stream::stream_ext),
        ),
        ("/sessions/playing", &["POST"], post(h::playing_start)),
        (
            "/sessions/playing/progress",
            &["POST"],
            post(h::playing_progress),
        ),
        (
            "/sessions/playing/stopped",
            &["POST"],
            post(h::playing_stopped),
        ),
        (
            "/userplayeditems/{id}",
            &["POST", "DELETE"],
            post(a::played_post).delete(a::played_delete),
        ),
        (
            "/users/{uid}/playeditems/{id}",
            &["POST", "DELETE"],
            post(a::played_post_of).delete(a::played_delete_of),
        ),
        (
            "/userfavoriteitems/{id}",
            &["POST", "DELETE"],
            post(a::favorite_post).delete(a::favorite_delete),
        ),
        (
            "/users/{uid}/favoriteitems/{id}",
            &["POST", "DELETE"],
            post(a::favorite_post_of).delete(a::favorite_delete_of),
        ),
        (
            "/useritems/{id}/rating",
            &["POST", "DELETE"],
            post(a::rating_post).delete(a::rating_delete),
        ),
        (
            "/users/{uid}/items/{id}/rating",
            &["POST", "DELETE"],
            post(a::rating_post_of).delete(a::rating_delete_of),
        ),
        (
            "/useritems/{id}/userdata",
            &["GET", "POST"],
            get(a::userdata_get).post(a::userdata_post),
        ),
        (
            "/users/{uid}/items/{id}/userdata",
            &["GET", "POST"],
            get(a::userdata_get_of).post(a::userdata_post_of),
        ),
        (
            "/playingitems/{id}",
            &["POST", "DELETE"],
            post(a::playing_item_start).delete(a::playing_item_stop),
        ),
        (
            "/playingitems/{id}/progress",
            &["POST"],
            post(a::playing_item_progress),
        ),
        (
            "/users/{uid}/playingitems/{id}",
            &["POST", "DELETE"],
            post(a::playing_item_start_of).delete(a::playing_item_stop_of),
        ),
        (
            "/users/{uid}/playingitems/{id}/progress",
            &["POST"],
            post(a::playing_item_progress_of),
        ),
        ("/sessions/playing/ping", &["POST"], post(a::playing_ping)),
        ("/sessions", &["GET"], get(a::sessions)),
        (
            "/displaypreferences/{name}",
            &["GET", "POST"],
            get(h::display_get)
                .post(h::display_post)
                .layer(DefaultBodyLimit::max(32 * 1024)),
        ),
        (
            "/users/{id}/images/{kind}",
            &["GET", "POST", "DELETE"],
            get(h::user_image)
                .post(h::user_image_post)
                .delete(h::user_image_delete)
                .layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
        ),
        (
            "/userimage",
            &["GET", "POST", "DELETE"],
            get(h::user_image_get_q)
                .post(h::user_image_post_q)
                .delete(h::user_image_delete_q)
                .layer(DefaultBodyLimit::max(8 * 1024 * 1024)),
        ),
        ("/items/{id}/download", &["GET"], get(stream::download)),
        ("/items/{id}/file", &["GET", "HEAD"], get(stream::file)),
        ("/socket", &["GET"], get(socket::socket)),
        ("/sessions/capabilities", &["POST"], post(a::capabilities)),
        (
            "/sessions/capabilities/full",
            &["POST"],
            post(a::capabilities),
        ),
        (
            "/auth/keys",
            &["GET", "POST"],
            get(a::keys).post(a::key_create),
        ),
        ("/auth/keys/{key}", &["DELETE"], delete(a::key_delete)),
        ("/users/password", &["POST"], post(a::password_post)),
        ("/users/{id}/password", &["POST"], post(a::password_post_of)),
        ("/users/{id}/easypassword", &["POST"], post(a::pin_post_of)),
        ("/users/easypassword", &["POST"], post(a::pin_post)),
        ("/users/{id}/policy", &["POST"], post(a::policy_post_of)),
        ("/users/configuration", &["POST"], post(a::config_post)),
        (
            "/users/{id}/configuration",
            &["POST"],
            post(a::config_post_of),
        ),
        ("/users/new", &["POST"], post(a::user_new)),
        (
            "/devices",
            &["GET", "DELETE"],
            get(a::devices).delete(a::device_delete),
        ),
        (
            "/videos/activeencodings",
            &["DELETE"],
            delete(hls::active_encodings),
        ),
        (
            "/items/{id}/remotesearch/subtitles/{name}",
            &["GET"],
            get(remote_subs::search),
        ),
        (
            "/items/{id}/remotesearch/subtitles/{name}",
            &["POST"],
            post(remote_subs::download),
        ),
        (
            "/providers/subtitles/subtitles/{id}",
            &["GET"],
            get(remote_subs::fetch),
        ),
        (
            "/videos/{id}/{source}/subtitles/{index}/stream.{fmt}",
            &["GET"],
            get(subs::stream),
        ),
        (
            "/videos/{id}/{source}/subtitles/{index}/{ticks}/stream.{fmt}",
            &["GET"],
            get(subs::stream_at),
        ),
        ("/videos/{id}/master.m3u8", &["GET"], get(hls::master)),
        ("/audio/{id}/master.m3u8", &["GET"], get(hls::master)),
        ("/audio/{id}/main.m3u8", &["GET"], get(hls::main_playlist)),
        (
            "/audio/{id}/hls1/{playlist}/{seg}",
            &["GET"],
            get(hls::segment),
        ),
        ("/videos/{id}/main.m3u8", &["GET"], get(hls::main_playlist)),
        (
            "/videos/{id}/hls1/{playlist}/{seg}",
            &["GET"],
            get(hls::segment),
        ),
        (
            "/videos/{id}/trickplay/{width}/{file}",
            &["GET"],
            get(trickplay::tile_file),
        ),
        (
            "/mediasegments/{id}",
            &["GET"],
            get(trickplay::media_segments),
        ),
        ("/items/{id}/similar", &["GET"], get(h::similar)),
        // Swiftly Player's "similar artists" (and Jellyfin Web's "more like this" for albums).
        ("/artists/{id}/similar", &["GET"], get(h::similar)),
        ("/albums/{id}/similar", &["GET"], get(h::similar)),
        // Music (Finamp, Symfonium).
        ("/artists", &["GET"], get(music::artists)),
        ("/artists/albumartists", &["GET"], get(music::album_artists)),
        (
            "/artists/instantmix",
            &["GET"],
            get(music::instant_mix_query),
        ),
        ("/artists/{name}", &["GET"], get(music::artist)),
        ("/musicgenres", &["GET"], get(music::music_genres)),
        ("/musicgenres/{name}", &["GET"], get(music::music_genre)),
        ("/items/{id}/instantmix", &["GET"], get(music::instant_mix)),
        (
            "/artists/{id}/instantmix",
            &["GET"],
            get(music::instant_mix),
        ),
        ("/albums/{id}/instantmix", &["GET"], get(music::instant_mix)),
        ("/songs/{id}/instantmix", &["GET"], get(music::instant_mix)),
        (
            "/playlists/{id}/instantmix",
            &["GET"],
            get(music::instant_mix),
        ),
        (
            "/musicgenres/{id}/instantmix",
            &["GET"],
            get(music::instant_mix),
        ),
        ("/audio/{id}/lyrics", &["GET"], get(music::lyrics)),
        (
            "/audio/{id}/universal",
            &["GET", "HEAD"],
            get(music::universal),
        ),
        (
            "/audio/{id}/stream",
            &["GET", "HEAD"],
            get(music::universal),
        ),
        (
            "/audio/{id}/stream.{ext}",
            &["GET", "HEAD"],
            get(music::universal_ext),
        ),
        (
            "/items/remotesearch/movie",
            &["POST"],
            post(h::remote_search_movie).layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/items/remotesearch/series",
            &["POST"],
            post(h::remote_search_series).layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/items/remotesearch/musicalbum",
            &["POST"],
            post(h::remote_search_music_album).layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/items/remotesearch/musicartist",
            &["POST"],
            post(h::remote_search_music_artist).layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        (
            "/items/remotesearch/apply/{id}",
            &["POST"],
            post(h::remote_search_apply).layer(DefaultBodyLimit::max(16 * 1024)),
        ),
        ("/items/{id}/ancestors", &["GET"], get(views::ancestors)),
        ("/items/root", &["GET"], get(views::root)),
        ("/users/{id}/items/root", &["GET"], get(views::root_of)),
        (
            "/items/{id}/specialfeatures",
            &["GET"],
            get(h::special_features),
        ),
        (
            "/items/{id}/localtrailers",
            &["GET"],
            get(h::local_trailers),
        ),
        (
            "/users/{id}/items/{item}/specialfeatures",
            &["GET"],
            get(h::special_features_of),
        ),
        (
            "/users/{id}/items/{item}/localtrailers",
            &["GET"],
            get(h::local_trailers_of),
        ),
        // Browse, search and admin routes (P0-5).
        ("/items/counts", &["GET"], get(browse::items_counts)),
        (
            "/jellytwiggy/libraryresolutions",
            &["GET"],
            get(browse::library_resolutions),
        ),
        ("/items/filters", &["GET"], get(browse::items_filters)),
        ("/items/filters2", &["GET"], get(browse::items_filters2)),
        ("/items/suggestions", &["GET"], get(a::suggestions)),
        // Kodi (jellyfin-kodi) still calls the pre-10.9 spellings and the recommendation shelf.
        ("/users/{id}/suggestions", &["GET"], get(a::suggestions_of)),
        (
            "/movies/recommendations",
            &["GET"],
            get(browse::empty_array),
        ),
        ("/items/{id}/images", &["GET"], get(h::image_infos)),
        ("/items/{id}/refresh", &["POST"], post(browse::item_refresh)),
        ("/items/{id}/intros", &["GET"], get(browse::intros)),
        (
            "/users/{id}/items/{item}/intros",
            &["GET"],
            get(browse::intros_of),
        ),
        ("/shows/upcoming", &["GET"], get(a::upcoming)),
        ("/years", &["GET"], get(browse::years)),
        ("/years/{year}", &["GET"], get(browse::year)),
        ("/studios", &["GET"], get(browse::studios)),
        ("/studios/{name}", &["GET"], get(browse::studio)),
        ("/persons", &["GET"], get(browse::persons)),
        ("/persons/{name}", &["GET"], get(browse::person)),
        ("/search/hints", &["GET"], get(browse::search_hints)),
        ("/users", &["GET"], get(browse::users)),
        ("/library/refresh", &["POST"], post(browse::library_refresh)),
        (
            "/library/media/updated",
            &["POST"],
            post(browse::media_updated).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/library/movies/updated",
            &["POST"],
            post(browse::movies_updated).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/library/movies/added",
            &["POST"],
            post(browse::movies_updated).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/library/series/updated",
            &["POST"],
            post(browse::series_updated).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/library/series/added",
            &["POST"],
            post(browse::series_updated).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/notifications/admin",
            &["POST"],
            post(browse::notify_admin).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/system/activitylog/entries",
            &["GET"],
            get(browse::activity_entries),
        ),
        (
            "/system/configuration",
            &["GET"],
            get(browse::configuration),
        ),
        (
            "/system/configuration/{name}",
            &["GET"],
            get(browse::named_configuration),
        ),
        (
            "/library/mediafolders",
            &["GET"],
            get(browse::media_folders),
        ),
        (
            "/library/virtualfolders",
            &["GET"],
            get(browse::virtual_folders),
        ),
        ("/scheduledtasks", &["GET"], get(browse::tasks)),
        ("/scheduledtasks/{id}", &["GET"], get(browse::task)),
        (
            "/scheduledtasks/running/{id}",
            &["POST", "DELETE"],
            post(browse::task_start).delete(browse::task_stop),
        ),
        ("/system/logs", &["GET"], get(browse::logs)),
        ("/system/logs/log", &["GET"], get(browse::log_file)),
        ("/system/info/storage", &["GET"], get(browse::storage)),
        ("/system/restart", &["POST"], post(browse::restart)),
        ("/system/endpoint", &["GET"], get(browse::endpoint)),
        ("/plugins", &["GET"], get(browse::plugins)),
    ]
}

/// The shared table plus each area's own list.
fn routes() -> Vec<Entry> {
    let mut all = core_routes();
    all.extend(playlists::routes());
    all.extend(syncplay::routes());
    all.extend(remote::routes());
    all.extend(collections::routes());
    all.extend(identify::routes());
    all.extend(livetv::routes());
    all.extend(livetv_hdhr::routes());
    all.extend(livetv_dvr::routes());
    all.extend(arr::routes());
    all.extend(stubs::routes());
    all.extend(images::routes());
    all.extend(books::routes());
    all
}

/// `(path, methods)` of every registered route (paths in the registered, lower-case form).
pub fn route_table() -> Vec<(&'static str, &'static [&'static str])> {
    routes().into_iter().map(|(p, m, _)| (p, m)).collect()
}

/// The whole Jellyfin API as one `Router` (use it with `axum::serve` and
/// `into_make_service_with_connect_info::<SocketAddr>()`, or with `tower::ServiceExt::oneshot`).
/// Without connection info every client counts as REMOTE.
pub fn router(core: Core) -> Router {
    router_with_timeout(core, std::time::Duration::from_secs(30))
}

pub fn router_with_timeout(core: Core, timeout: std::time::Duration) -> Router {
    router_with_socket(core, timeout, SocketConfig::default())
}

/// Like [`router_with_timeout`], with the `/socket` tunables (tests shorten the debounce).
pub fn router_with_socket(
    core: Core,
    timeout: std::time::Duration,
    socket: SocketConfig,
) -> Router {
    router_with_hooks(core, timeout, socket, std::sync::Arc::new(NoHooks))
}

/// The full router with the server's [`Hooks`] (scan, restart, disk space).
pub fn router_with_hooks(
    core: Core,
    timeout: std::time::Duration,
    socket: SocketConfig,
    hooks: std::sync::Arc<dyn Hooks>,
) -> Router {
    let mut inner = Router::new();
    for (path, _, handler) in routes() {
        inner = inner.route(path, handler);
    }
    let inner = inner
        .fallback(handlers::unknown)
        .layer(axum::middleware::from_fn_with_state(timeout, mw::base))
        .with_state(AppState {
            core,
            socket,
            hooks,
        });
    Router::new().fallback_service(Rewrite(inner))
}
