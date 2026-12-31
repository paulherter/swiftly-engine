//! OpenSubsonic API (`/rest`): the routes Symfonium, Feishin, Substreamer, DSub and the other
//! Subsonic music apps call, served from the engine's own music library. Mount it with
//! `Router::merge`; every endpoint answers both as `/rest/x` and `/rest/x.view`, for GET and
//! for a form POST, as XML or (`f=json`) JSON.
//!
//! Everything a person may see comes from the same `engine-core` queries the Jellyfin and Swiftly
//! APIs use (library access, parental rules, tags), under a session made from the credentials of
//! the request. There is no second rule set here. Audio is sent as the original file, or as
//! a converted copy when the app asks for a format or a bitrate and the person may convert.

mod apps;
mod auth;
mod browse;
mod keep;
mod lists;
mod map;
mod media;
mod params;
mod queue;
mod reply;
mod user;
mod xml;

use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::any;
use engine_core::{Core, Session};
use engine_domain::{EngineError, Id, Library, LibraryKind};
use serde::Deserialize;
use serde_json::{Value, json};

pub use apps::{AppPasswordInfo, AppPasswords, MAX_PER_USER, token_for};
pub use params::Fail;
use params::Params;
use reply::Format;

#[cfg(any(test, feature = "test-peer"))]
pub use engine_api_jellyfin::TestPeer;

/// Largest form body of a POST: a playlist of some twenty thousand songs, each named by its id.
const BODY_LIMIT: usize = 1024 * 1024;
/// A form has arrived by then. It is read before the sign-in, and the routes that stream have no other time limit.
const BODY_TIME: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone)]
pub struct SubState {
    pub core: Core,
    pub apps: AppPasswords,
    pub scan: Arc<dyn MusicScan>,
}

/// Searches the music folders for `startScan`; the server implements it over its scanner.
pub trait MusicScan: Send + Sync {
    /// Starts a scan of these libraries in the background and returns at once. While one runs
    /// nothing new starts.
    fn start(&self, libraries: Vec<Id>);
    /// A scan runs right now, whoever started it.
    fn running(&self) -> bool;
}

/// No scanner (tests, builds without one).
struct NoScan;

impl MusicScan for NoScan {
    fn start(&self, _: Vec<Id>) {}
    fn running(&self) -> bool {
        false
    }
}

/// The routes, to merge into the server's router.
pub fn router(core: Core, apps: AppPasswords) -> Router {
    router_with_scan(core, apps, Arc::new(NoScan))
}

/// [`router`] with the scanner behind `startScan` and `getScanStatus`.
pub fn router_with_scan(core: Core, apps: AppPasswords, scan: Arc<dyn MusicScan>) -> Router {
    Router::new()
        .route("/rest/{endpoint}", any(dispatch))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn(cors))
        .with_state(SubState { core, apps, scan })
}

/// CORS for browser clients (Feishin web, Airsonic-refix), as Navidrome answers it: any origin,
/// GET/POST/OPTIONS, the headers the preflight asks for, never credentials (the login travels in
/// the query or form, not in a cookie). The preflight is answered before routing and login.
async fn cors(req: Request, next: Next) -> Response {
    let asked = req
        .headers()
        .get(header::ACCESS_CONTROL_REQUEST_HEADERS)
        .cloned();
    let mut res = if req.method() == Method::OPTIONS {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(req).await
    };
    let h = res.headers_mut();
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        asked.unwrap_or_else(|| {
            HeaderValue::from_static("Authorization, Content-Type, X-Requested-With, Range")
        }),
    );
    h.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static(
            "Content-Length, Content-Range, Accept-Ranges, Content-Type, ETag",
        ),
    );
    h.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("3600"),
    );
    res
}

/// The last part of the path, as the endpoint name.
#[derive(Deserialize)]
struct Endpoint(String);

/// What a handler gives back.
pub(crate) enum Out {
    /// Members of the answer envelope.
    Data(Value),
    /// A finished answer (audio bytes, a picture).
    Raw(Response),
}

/// Everything a handler needs about the call.
pub(crate) struct Call {
    pub core: Core,
    pub apps: AppPasswords,
    pub scan: Arc<dyn MusicScan>,
    pub s: Session,
    pub p: Params,
    pub parts: Parts,
    /// The app is in the home network.
    pub local: bool,
}

/// Runs repository work off the async threads.
pub(crate) async fn blocking<T, F>(core: &Core, f: F) -> Result<T, Fail>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> Result<T, EngineError> + Send + 'static,
{
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|_| Fail::new(0, "The server could not answer this request"))?
        .map_err(Fail::from)
}

/// The music libraries the person may use and that are switched on.
pub(crate) fn music_libraries(core: &Core, s: &Session) -> Result<Vec<Library>, EngineError> {
    Ok(core
        .views(s)?
        .into_iter()
        .filter(|l| l.kind == LibraryKind::Music && l.music_enabled)
        .collect())
}

/// Who may call an endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Needs a sign-in like every call but no music library (`ping`, the licence, the extensions
    /// list answers without one).
    Open,
    /// A person signed in with a password, a token with an app password, or an API key, and a
    /// music library they may use.
    Person,
    /// The person's own session or password; an app password or an API key never manages itself.
    Owner,
}

/// Every endpoint the dispatcher serves (lower case, without `.view`) and who may call it. A name
/// that is not here answers 70 even when a `match` arm below exists, so a new endpoint cannot be
/// reached before it has an access class (tests/it/classes.rs checks both lists agree).
pub const ENDPOINTS: &[(&str, Access)] = &[
    ("getopensubsonicextensions", Access::Open),
    ("ping", Access::Open),
    ("getlicense", Access::Open),
    ("getmusicfolders", Access::Person),
    ("getindexes", Access::Person),
    ("getartists", Access::Person),
    ("getartist", Access::Person),
    ("getalbum", Access::Person),
    ("getsong", Access::Person),
    ("getmusicdirectory", Access::Person),
    ("getalbumlist", Access::Person),
    ("getalbumlist2", Access::Person),
    ("getrandomsongs", Access::Person),
    ("getgenres", Access::Person),
    ("getsongsbygenre", Access::Person),
    ("search3", Access::Person),
    ("search2", Access::Person),
    ("getstarred2", Access::Person),
    ("getstarred", Access::Person),
    ("getcoverart", Access::Person),
    ("getavatar", Access::Person),
    ("stream", Access::Person),
    ("download", Access::Person),
    ("getlyricsbysongid", Access::Person),
    ("scrobble", Access::Person),
    ("star", Access::Person),
    ("unstar", Access::Person),
    ("setrating", Access::Person),
    ("startscan", Access::Person),
    ("getplaylists", Access::Person),
    ("getplaylist", Access::Person),
    ("createplaylist", Access::Person),
    ("updateplaylist", Access::Person),
    ("deleteplaylist", Access::Person),
    ("getuser", Access::Person),
    ("getscanstatus", Access::Person),
    ("getartistinfo", Access::Person),
    ("getartistinfo2", Access::Person),
    ("getalbuminfo", Access::Person),
    ("getalbuminfo2", Access::Person),
    ("getsimilarsongs", Access::Person),
    ("getsimilarsongs2", Access::Person),
    ("getnowplaying", Access::Person),
    ("getbookmarks", Access::Person),
    ("createbookmark", Access::Person),
    ("deletebookmark", Access::Person),
    ("getplayqueue", Access::Person),
    ("saveplayqueue", Access::Person),
    ("getlyrics", Access::Person),
    ("getinternetradiostations", Access::Person),
    ("createinternetradiostation", Access::Person),
    ("updateinternetradiostation", Access::Person),
    ("deleteinternetradiostation", Access::Person),
    ("getshares", Access::Person),
    ("getpodcasts", Access::Person),
    ("getnewestpodcasts", Access::Person),
    ("getvideos", Access::Person),
    ("gettopsongs", Access::Person),
    ("swiftlycreateapppassword", Access::Owner),
    ("swiftlygetapppasswords", Access::Owner),
    ("swiftlydeleteapppassword", Access::Owner),
    ("jukeboxcontrol", Access::Person),
];

fn access_of(name: &str) -> Option<Access> {
    ENDPOINTS.iter().find(|(n, _)| *n == name).map(|(_, a)| *a)
}

async fn dispatch(
    State(st): State<SubState>,
    Path(Endpoint(raw)): Path<Endpoint>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let mut p = Params::from_query(parts.uri.query().unwrap_or(""));
    if parts.method == Method::POST {
        let form = axum::body::to_bytes(body, BODY_LIMIT);
        let Ok(form) = tokio::time::timeout(BODY_TIME, form).await else {
            return StatusCode::REQUEST_TIMEOUT.into_response();
        };
        if let Ok(bytes) = form
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            p.add_form(text);
        }
    }
    let format = Format::of(&p);
    let name = raw
        .strip_suffix(".view")
        .unwrap_or(&raw)
        .to_ascii_lowercase();
    match run(&st, &name, p, parts).await {
        Ok(Out::Data(v)) => reply::ok(&format, v),
        Ok(Out::Raw(r)) => r,
        Err(f) => reply::failed(&format, &f),
    }
}

async fn run(st: &SubState, name: &str, p: Params, parts: Parts) -> Result<Out, Fail> {
    if name == "getopensubsonicextensions" {
        return Ok(Out::Data(json!({"openSubsonicExtensions": [
            {"name": "apiKeyAuthentication", "versions": [1]},
            {"name": "formPost", "versions": [1]},
            {"name": "songLyrics", "versions": [1]},
        ]})));
    }
    let peer = engine_api_jellyfin::extract::Peer::of_request(&parts, &st.core);
    let manage = name.starts_with("swiftly") || access_of(name) == Some(Access::Owner);
    let (core, apps) = (st.core.clone(), st.apps.clone());
    let (pp, key, local, place) = (p, peer.key.clone(), peer.local, peer.place());
    let headers = parts.headers.clone();
    let s = tokio::task::spawn_blocking(move || {
        if manage {
            user::owner_session(&core, &apps, &headers, &pp, &key, place).map(|s| (s, pp))
        } else {
            auth::authenticate(&core, &apps, &pp, &key, place).map(|s| (s, pp))
        }
    })
    .await
    .map_err(|_| Fail::new(0, "The server could not answer this request"))??;
    let (s, p) = s;
    let Some(access) = access_of(name) else {
        return Err(Fail::new(70, "This endpoint is not supported"));
    };
    let call = Call {
        core: st.core.clone(),
        apps: st.apps.clone(),
        scan: Arc::clone(&st.scan),
        s,
        p,
        parts,
        local,
    };
    if access == Access::Person {
        let s2 = call.s.clone();
        let any = blocking(&call.core, move |c| music_libraries(c, &s2)).await?;
        if any.is_empty() {
            let served = blocking(&call.core, |c| c.music_served()).await?;
            return Err(Fail::new(
                0,
                if served {
                    "You have no access to music on this server."
                } else {
                    "Music is switched off on this server: no music library is turned on."
                },
            ));
        }
    }
    match name {
        "ping" => Ok(Out::Data(json!({}))),
        "getlicense" => Ok(Out::Data(json!({"license": {"valid": true}}))),
        "getmusicfolders" => browse::music_folders(&call).await,
        "getindexes" => browse::indexes(&call).await,
        "getartists" => browse::artists(&call).await,
        "getartist" => browse::artist(&call).await,
        "getalbum" => browse::album(&call).await,
        "getsong" => browse::song(&call).await,
        "getmusicdirectory" => browse::music_directory(&call).await,
        "getalbumlist" => lists::album_list(&call, false).await,
        "getalbumlist2" => lists::album_list(&call, true).await,
        "getrandomsongs" => lists::random_songs(&call).await,
        "getgenres" => lists::genres(&call).await,
        "getsongsbygenre" => lists::songs_by_genre(&call).await,
        "search3" => lists::search(&call, "searchResult3").await,
        "search2" => lists::search(&call, "searchResult2").await,
        "getstarred2" => lists::starred(&call, "starred2").await,
        "getstarred" => lists::starred(&call, "starred").await,
        "getcoverart" => media::cover_art(&call).await,
        "getavatar" => media::avatar(&call).await,
        "stream" => media::stream(&call, false).await,
        "download" => media::stream(&call, true).await,
        "getlyricsbysongid" => media::lyrics(&call).await,
        "scrobble" => user::scrobble(&call).await,
        "star" => user::star(&call, true).await,
        "unstar" => user::star(&call, false).await,
        "setrating" => user::set_rating(&call).await,
        "startscan" => browse::start_scan(&call).await,
        "getplaylists" => user::playlists(&call).await,
        "getplaylist" => user::playlist(&call).await,
        "createplaylist" => user::create_playlist(&call).await,
        "updateplaylist" => user::update_playlist(&call).await,
        "deleteplaylist" => user::delete_playlist(&call).await,
        "getuser" => user::get_user(&call).await,
        "getscanstatus" => browse::scan_status(&call).await,
        // Metadata some apps ask for after every album or artist: nothing to add.
        "getartistinfo" | "getartistinfo2" => browse::artist_info(&call, name.ends_with('2')).await,
        "getalbuminfo" | "getalbuminfo2" => Ok(Out::Data(json!({"albumInfo": {}}))),
        "getsimilarsongs" => lists::similar_songs(&call, "similarSongs").await,
        "getsimilarsongs2" => lists::similar_songs(&call, "similarSongs2").await,
        // Startup calls of Feishin and Symfonium for features the engine has not got: empty lists.
        "getnowplaying" => Ok(Out::Data(json!({"nowPlaying": {}}))),
        "getbookmarks" => keep::bookmarks(&call).await,
        "createbookmark" => keep::create_bookmark(&call).await,
        "deletebookmark" => keep::delete_bookmark(&call).await,
        "getplayqueue" => queue::get(&call).await,
        "saveplayqueue" => queue::save(&call).await,
        "getlyrics" => queue::plain_lyrics(&call).await,
        "getinternetradiostations" => keep::stations(&call).await,
        "createinternetradiostation" => keep::create_station(&call).await,
        "updateinternetradiostation" => keep::update_station(&call).await,
        "deleteinternetradiostation" => keep::delete_station(&call).await,
        "getshares" => Ok(Out::Data(json!({"shares": {}}))),
        "getpodcasts" => Ok(Out::Data(json!({"podcasts": {}}))),
        "getnewestpodcasts" => Ok(Out::Data(json!({"newestPodcasts": {}}))),
        "getvideos" => Ok(Out::Data(json!({"videos": {}}))),
        "gettopsongs" => queue::top_songs(&call).await,
        "swiftlycreateapppassword" => user::create_app_password(&call).await,
        "swiftlygetapppasswords" => user::list_app_passwords(&call).await,
        "swiftlydeleteapppassword" => user::delete_app_password(&call).await,
        // Navidrome answers a disabled jukebox with the generic error 0; Feishin keeps that code
        // silent (no toast) and treats the jukebox as not there.
        "jukeboxcontrol" => Err(Fail::new(0, "Jukebox is disabled")),
        _ => Err(Fail::new(70, "This endpoint is not supported")),
    }
}
