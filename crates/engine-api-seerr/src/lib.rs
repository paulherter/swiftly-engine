//! Seerr-compatible `/api/v1` (M7): the routes the Swiftly Player's `swiftly-seerr` client calls,
//! served from our own `engine-requests` and TMDB, so no Seerr has to be installed. Field names and
//! shapes follow Seerr's entities and routes (logic only). Mount with `Router::nest("/api/v1", ..)`.
//!
//! Sign-in is the engine's own (`Core::login`: same password check, same rate limit). The session
//! token travels in the cookie `connect.sid` (or `Authorization: Bearer`). An unsigned call is 403,
//! as Seerr answers it.

mod bridge;
mod guard;
mod handlers;
mod json;
mod map;
mod probe;
mod proxy;
mod upstream;

use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use engine_core::Core;
use engine_core::requests_switch::OwnParts;
use engine_domain::requests::RequestKind;
use engine_requests::Requests;

pub use bridge::{
    Action, Browse, ListArgs, NewRequest, act_on_request, browse, create_request, delete_request,
    list_requests, season_detail, title_detail,
};
pub use guard::BLOCKED_TEXT;
pub use json::{iso, media_from_id, media_id, num};
pub use map::perm;
pub use probe::{Probe, probe};
pub use upstream::{TitleInfo, Upstream};

#[cfg(any(test, feature = "test-peer"))]
pub use engine_api_jellyfin::TestPeer;

#[derive(Clone)]
pub struct SeerrState {
    pub core: Core,
    pub svc: Requests,
    /// The real Seerr to forward to (proxy mode), read at every call; empty = the built-in backend.
    pub link: SeerrLink,
}

impl SeerrState {
    pub fn up(&self) -> Option<Arc<Upstream>> {
        self.link.get()
    }
}

type Build = Box<dyn Fn() -> Option<Arc<Upstream>> + Send + Sync>;

struct LinkInner {
    up: RwLock<Option<Arc<Upstream>>>,
    build: Build,
    /// Build and swap happen under this lock: two changes at once end in the later one.
    swap: std::sync::Mutex<()>,
}

/// The Seerr connection, swapped while the server runs: the `requests.source` setting changes it
/// without a restart. `get` is what every call reads; `rebuild` runs the builder again (blocking:
/// it reads settings and opens the sealed key).
#[derive(Clone)]
pub struct SeerrLink(Arc<LinkInner>);

impl SeerrLink {
    /// `build` makes the upstream from the current settings (`None` = no proxy); it runs now
    /// and at every `rebuild`.
    pub fn new(build: impl Fn() -> Option<Arc<Upstream>> + Send + Sync + 'static) -> Self {
        let first = build();
        SeerrLink(Arc::new(LinkInner {
            up: RwLock::new(first),
            build: Box::new(build),
            swap: std::sync::Mutex::new(()),
        }))
    }

    /// A link that never changes.
    pub fn fixed(up: Option<Arc<Upstream>>) -> Self {
        SeerrLink(Arc::new(LinkInner {
            up: RwLock::new(up.clone()),
            build: Box::new(move || up.clone()),
            swap: std::sync::Mutex::new(()),
        }))
    }

    pub fn get(&self) -> Option<Arc<Upstream>> {
        self.0.up.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Builds again from the settings; returns whether a Seerr proxy is on now.
    pub fn rebuild(&self) -> bool {
        let _g = self.0.swap.lock().unwrap_or_else(|e| e.into_inner());
        let up = (self.0.build)();
        let on = up.is_some();
        *self.0.up.write().unwrap_or_else(|e| e.into_inner()) = up;
        on
    }
}

/// What the built-in requests have to work with, read now.
pub fn own_parts(svc: &Requests) -> OwnParts {
    OwnParts {
        radarr: svc.has_service(RequestKind::Movie),
        sonarr: svc.has_service(RequestKind::Tv),
        search: svc.can_search(),
    }
}

type Entry = (
    &'static str,
    &'static [&'static str],
    MethodRouter<SeerrState>,
);

/// Every route once, relative to `/api/v1`: `router` registers exactly this list and `route_table`
/// exposes it, so the anonymous-set test can not drift.
fn routes() -> Vec<Entry> {
    use axum::routing::{delete, get, post};
    use handlers as h;
    vec![
        ("/auth/jellyfin", &["POST"], post(h::login_jellyfin)),
        ("/auth/local", &["POST"], post(h::login_local)),
        ("/auth/me", &["GET"], get(h::me)),
        ("/auth/logout", &["POST"], post(h::logout)),
        ("/status", &["GET"], get(h::status)),
        ("/settings/public", &["GET"], get(h::settings_public)),
        ("/settings/discover", &["GET"], get(h::settings_discover)),
        ("/search", &["GET"], get(h::search)),
        ("/discover/trending", &["GET"], get(h::trending)),
        ("/discover/movies", &["GET"], get(h::movies)),
        ("/discover/tv", &["GET"], get(h::tv)),
        (
            "/discover/movies/upcoming",
            &["GET"],
            get(h::movies_upcoming),
        ),
        ("/discover/tv/upcoming", &["GET"], get(h::tv_upcoming)),
        (
            "/discover/genreslider/movie",
            &["GET"],
            get(h::genreslider_movie),
        ),
        ("/discover/genreslider/tv", &["GET"], get(h::genreslider_tv)),
        (
            "/discover/movies/genre/{id}",
            &["GET"],
            get(h::movies_genre),
        ),
        ("/discover/tv/genre/{id}", &["GET"], get(h::tv_genre)),
        (
            "/discover/movies/studio/{id}",
            &["GET"],
            get(h::movies_studio),
        ),
        ("/discover/tv/network/{id}", &["GET"], get(h::tv_network)),
        (
            "/discover/movies/language/{lang}",
            &["GET"],
            get(h::movies_language),
        ),
        (
            "/discover/tv/language/{lang}",
            &["GET"],
            get(h::tv_language),
        ),
        (
            "/discover/keyword/{id}/movies",
            &["GET"],
            get(h::keyword_movies),
        ),
        ("/movie/{id}", &["GET"], get(h::movie)),
        (
            "/movie/{id}/recommendations",
            &["GET"],
            get(h::movie_recommendations),
        ),
        ("/movie/{id}/similar", &["GET"], get(h::movie_similar)),
        ("/tv/{id}", &["GET"], get(h::tv_detail)),
        ("/tv/{id}/season/{season}", &["GET"], get(h::tv_season)),
        (
            "/tv/{id}/recommendations",
            &["GET"],
            get(h::tv_recommendations),
        ),
        ("/tv/{id}/similar", &["GET"], get(h::tv_similar)),
        ("/person/{id}", &["GET"], get(h::person)),
        (
            "/person/{id}/combined_credits",
            &["GET"],
            get(h::person_credits),
        ),
        ("/collection/{id}", &["GET"], get(h::collection)),
        (
            "/request",
            &["GET", "POST"],
            get(h::request_list).post(h::request_create),
        ),
        ("/request/count", &["GET"], get(h::request_count)),
        (
            "/request/{id}",
            &["GET", "DELETE"],
            get(h::request_get).delete(h::request_delete),
        ),
        ("/request/{id}/approve", &["POST"], post(h::request_approve)),
        ("/request/{id}/decline", &["POST"], post(h::request_decline)),
        ("/request/{id}/retry", &["POST"], post(h::request_retry)),
        ("/user/{id}/quota", &["GET"], get(h::quota)),
        ("/service/radarr", &["GET"], get(h::radarr_list)),
        ("/service/sonarr", &["GET"], get(h::sonarr_list)),
        ("/service/radarr/{id}", &["GET"], get(h::service_detail)),
        ("/service/sonarr/{id}", &["GET"], get(h::service_detail)),
        ("/media/{id}", &["DELETE"], delete(h::media_delete)),
        (
            "/media/{id}/file",
            &["DELETE"],
            delete(h::media_file_delete),
        ),
        (
            "/issue",
            &["GET", "POST"],
            get(h::issue_list).post(h::issue_create),
        ),
        ("/issue/count", &["GET"], get(h::issue_count)),
        (
            "/issue/{id}",
            &["GET", "DELETE"],
            get(h::issue_get).delete(h::issue_delete),
        ),
        ("/issue/{id}/comment", &["POST"], post(h::issue_comment_add)),
        ("/issue/{id}/resolved", &["POST"], post(h::issue_resolved)),
        ("/issue/{id}/open", &["POST"], post(h::issue_open)),
        (
            "/issueComment/{id}",
            &["GET", "PUT", "DELETE"],
            get(h::comment_get)
                .put(h::comment_put)
                .delete(h::comment_delete),
        ),
    ]
}

/// `(path, methods)` of every registered route, relative to the mount point.
pub fn route_table() -> Vec<(&'static str, &'static [&'static str])> {
    routes().into_iter().map(|(p, m, _)| (p, m)).collect()
}

pub fn router(core: Core, svc: Requests) -> Router {
    router_with(core, svc, None)
}

/// With an `Upstream` every call except the sign-in routes goes on to the real Seerr as the
/// user's mapped account; without one the built-in routes answer.
pub fn router_with(core: Core, svc: Requests, up: Option<Arc<Upstream>>) -> Router {
    router_linked(core, svc, SeerrLink::fixed(up))
}

/// Like [`router_with`], but the Seerr connection is read at every call, so the admin switch
/// moves between the built-in service and the proxy while the server runs.
pub fn router_linked(core: Core, svc: Requests, link: SeerrLink) -> Router {
    let state = SeerrState { core, svc, link };
    Router::new()
        .fallback({
            let state = state.clone();
            move |req: Request| {
                let state = state.clone();
                async move {
                    use tower::ServiceExt;
                    // One read of the link per call: the routes and their handlers agree on it.
                    let up = state.link.get();
                    let proxied = up.is_some();
                    let st = SeerrState {
                        link: SeerrLink::fixed(up),
                        ..state
                    };
                    let router = if proxied {
                        proxy::routes().with_state(st)
                    } else {
                        let mut own = Router::new();
                        for (path, _, handler) in routes() {
                            own = own.route(path, handler);
                        }
                        own.fallback(handlers::unknown).with_state(st)
                    };
                    router.oneshot(req).await.into_response()
                }
            }
        })
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(axum::middleware::from_fn_with_state(state.clone(), gate))
        .layer(axum::middleware::from_fn(base))
}

/// While requests are off every route answers like a server that is
/// not set up: `/settings/public` says `initialized: false`, the rest is "not found".
async fn gate(
    axum::extract::State(st): axum::extract::State<SeerrState>,
    req: Request,
    next: Next,
) -> Response {
    let core = st.core.clone();
    let on = tokio::task::spawn_blocking(move || core.requests_switch_on())
        .await
        .unwrap_or(false);
    if on {
        return next.run(req).await;
    }
    if req.uri().path().ends_with("/settings/public") {
        return (
            StatusCode::OK,
            axum::Json(serde_json::json!({"initialized": false})),
        )
            .into_response();
    }
    handlers::unknown().await
}

/// Security headers, `no-store` and the 30 s timeout.
async fn base(req: Request, next: Next) -> Response {
    let mut res = match tokio::time::timeout(Duration::from_secs(30), next.run(req)).await {
        Ok(r) => r,
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    let h = res.headers_mut();
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let json = h
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| {
            c.starts_with("application/json") || c.starts_with("application/problem+json")
        });
    if json {
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
        );
    }
    res
}
