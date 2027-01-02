//! The handlers. Rules (rights, IDOR, quota, rate limits) live in `engine-requests` and `Core`.

use std::collections::HashMap;
use std::str::FromStr;

use axum::Json;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::header::{self, HeaderValue};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use engine_api_jellyfin::extract::Peer;
use engine_auth::ClientAuth;
use engine_core::{LoginRequest, Session};
use engine_domain::issues::{IssueStatus, IssueType};
use engine_domain::requests::{Request, RequestFilter, RequestKind, RequestState};
use engine_domain::{EngineError, Id};
use engine_requests::{Actor, IssueQuery, NewIssue, NewRequest, Requests};
use serde::Deserialize;
use serde_json::{Value, json};
use swiftly_proto::auth::RedactedString;

use crate::SeerrState;
use crate::json::{camelize, iso, media_from_id, num};
use crate::map::{
    issue_comment_json, issue_json, issue_view_json, media_info, permissions, request_row,
    user_json,
};

const COOKIE: &str = "connect.sid";
const MAX_LIST: usize = 5000;
/// The most requests the store hands out at once.
const LIST_PAGE: u32 = 200;

// ---- errors ----

/// An engine error in Seerr's error form `{status, message}`. Nothing internal is shown.
pub struct Fail(EngineError);

impl From<EngineError> for Fail {
    fn from(e: EngineError) -> Self {
        Fail(e)
    }
}

fn error_body(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({"status": status.as_u16(), "message": message})),
    )
        .into_response()
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        match self.0 {
            EngineError::NotFound => error_body(StatusCode::NOT_FOUND, "Not found."),
            EngineError::Forbidden | EngineError::Denied(_) | EngineError::Unauthenticated => {
                error_body(
                    StatusCode::FORBIDDEN,
                    "You do not have permission to access this endpoint.",
                )
            }
            EngineError::Invalid { field, message } => {
                error_body(StatusCode::BAD_REQUEST, &format!("{field}: {message}"))
            }
            EngineError::Overloaded { retry_after } => {
                let mut r = error_body(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The server is busy, try again shortly.",
                );
                if let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                r
            }
            EngineError::Busy { retry_after } => {
                let mut r = error_body(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many requests, wait a moment.",
                );
                if let Ok(v) = HeaderValue::from_str(&retry_after.as_secs().max(1).to_string()) {
                    r.headers_mut().insert(header::RETRY_AFTER, v);
                }
                r
            }
            // Seerr answers 403 for both a used-up quota and a blocklisted title.
            EngineError::Refused { code, .. } => error_body(
                StatusCode::FORBIDDEN,
                if code == "request_blocked" {
                    "This title is blocklisted."
                } else {
                    "Quota exceeded."
                },
            ),
            EngineError::External { .. } => error_body(
                StatusCode::BAD_GATEWAY,
                "The title database does not answer.",
            ),
            other => {
                tracing::warn!(error = %other, "seerr route failed");
                error_body(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.")
            }
        }
    }
}

type Res = Result<Response, Fail>;

fn ok(v: Value) -> Res {
    Ok(Json(v).into_response())
}

pub async fn unknown() -> Response {
    error_body(StatusCode::NOT_FOUND, "Not found.")
}

pub(crate) async fn blk<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, Fail> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Fail(EngineError::Io("task failed".into())))?
        .map_err(Fail)
}

// ---- who asks ----

pub struct Who(Peer);

impl FromRequestParts<SeerrState> for Who {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(p: &mut Parts, st: &SeerrState) -> Result<Self, Self::Rejection> {
        Ok(Who(Peer::of_request(p, &st.core)))
    }
}

/// True when the request came over HTTPS as far as we can trust it: the server ended the TLS itself, or the
/// socket peer is a trusted proxy (loopback or `trusted_proxies`) that says `X-Forwarded-Proto: https`. Any other client
/// can write that header, so it counts for nothing from them.
pub struct SecureHop(bool);

impl FromRequestParts<SeerrState> for SecureHop {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(p: &mut Parts, st: &SeerrState) -> Result<Self, Self::Rejection> {
        let trusted = st
            .core
            .is_trusted_proxy(engine_api_jellyfin::extract::socket_ip(p));
        let https = p
            .headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("https"));
        let own = p.extensions.get::<engine_auth::OverTls>().is_some();
        Ok(SecureHop(own || (trusted && https)))
    }
}

/// A signed-in call: the token from the cookie `connect.sid`, else `Authorization: Bearer`.
pub struct Authed {
    pub(crate) session: Session,
    pub(crate) actor: Actor,
}

fn cookie_token(h: &HeaderMap) -> Option<String> {
    h.get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, v)| *k == COOKIE && !v.is_empty())
        .map(|(_, v)| v.to_owned())
}

fn bearer_token(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, rest) = v.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| rest.trim().to_owned())
        .filter(|t| !t.is_empty())
}

impl FromRequestParts<SeerrState> for Authed {
    type Rejection = Fail;
    async fn from_request_parts(p: &mut Parts, st: &SeerrState) -> Result<Self, Fail> {
        let token = cookie_token(&p.headers)
            .or_else(|| bearer_token(&p.headers))
            .ok_or(Fail(EngineError::Unauthenticated))?;
        let Who(peer) = Who::from_request_parts(p, st)
            .await
            .map_err(|_| Fail(EngineError::Unauthenticated))?;
        let core = st.core.clone();
        let place = peer.place();
        let session = blk(move || core.authenticate_seerr(&token, Some(&peer.key))).await?;
        // Remote access, device rules and hours hold for cookies issued before they were set, too;
        // who is signed in and the sign-out answer at any hour.
        let path = p.uri.path();
        if path.ends_with("/auth/me") || path.ends_with("/auth/logout") {
            st.core.authorize_any_hour(&session, place).map_err(Fail)?;
        } else {
            st.core.authorize_request(&session, place).map_err(Fail)?;
        }
        let actor = Actor {
            id: session.user.id,
            admin: session.user.policy.is_administrator && !session.device.pin_login,
        };
        Ok(Authed { session, actor })
    }
}

// ---- auth ----

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct LoginBody {
    username: Option<String>,
    email: Option<String>,
    password: Option<String>,
}

fn session_cookie(token: &str, secure: bool) -> String {
    format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age=2592000{}",
        if secure { "; Secure" } else { "" }
    )
}

/// The ids a person is known by (own id plus kept aliases), read off the async worker.
pub(crate) async fn user_ids(core: &engine_core::Core, id: Id) -> Result<Vec<Id>, Fail> {
    let core = core.clone();
    blk(move || Ok(core.user_ids(id))).await
}

async fn user_of(svc: &Requests, session: &Session, actor: &Actor) -> Value {
    let (svc, a) = (svc.clone(), *actor);
    let rights = blk(move || svc.rights(&a)).await.unwrap_or_default();
    let mut u = user_json(
        session.user.id,
        &session.user.name,
        permissions(&rights, actor.admin),
    );
    u["createdAt"] = json!(iso(session.user.created_at));
    u["updatedAt"] = json!(iso(session.user.created_at));
    u
}

async fn sign_in(st: SeerrState, who: Peer, secure: SecureHop, b: LoginBody) -> Res {
    // Seerr's local login names the account by e-mail; here the e-mail field carries the name too.
    let name = b.username.or(b.email).unwrap_or_default();
    // One device per sign-in: a second phone must not log the first one out (a device row is
    // replaced on a new login of the same device id).
    let device_id = format!(
        "{}{}",
        engine_core::SEERR_DEVICE_PREFIX,
        engine_auth::fresh_id()
    );
    let place = who.place();
    let req = LoginRequest {
        username: name,
        password: b.password.map(RedactedString::new),
        client: ClientAuth {
            client: engine_core::SEERR_APP.into(),
            device: engine_core::SEERR_APP.into(),
            device_id,
            version: String::new(),
            token: None,
        },
        ip: who.key,
        local: who.local,
    };
    let core = st.core.clone();
    let ok = match blk(move || core.login_from(req, place)).await {
        Ok(ok) => ok,
        // A failed sign-in is 401 here, as in Seerr.
        Err(Fail(EngineError::Unauthenticated)) => {
            return Ok(error_body(
                StatusCode::UNAUTHORIZED,
                "Wrong name or password.",
            ));
        }
        Err(e) => return Err(e),
    };
    let actor = Actor {
        id: ok.user.id,
        admin: ok.user.policy.is_administrator && !ok.device.pin_login,
    };
    let session = Session {
        user: ok.user,
        device: ok.device,
    };
    let ids = user_ids(&st.core, session.user.id).await?;
    let body = match &st.up() {
        None => user_of(&st.svc, &session, &actor).await,
        Some(up) => match up.me(session.user.id, &session.user.name, &ids).await {
            Ok(v) => v,
            Err(e) => {
                // No half sign-in: the new device goes again, so the player sees the error.
                let core = st.core.clone();
                let _ = blk(move || core.logout(&session)).await;
                return Ok(e.into_response());
            }
        },
    };
    let mut res = Json(body).into_response();
    if let Ok(v) = HeaderValue::from_str(&session_cookie(ok.token.expose(), secure.0)) {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(res)
}

pub async fn login_jellyfin(
    State(st): State<SeerrState>,
    Who(peer): Who,
    secure: SecureHop,
    Json(b): Json<LoginBody>,
) -> Res {
    sign_in(st, peer, secure, b).await
}

pub async fn login_local(
    State(st): State<SeerrState>,
    Who(peer): Who,
    secure: SecureHop,
    Json(b): Json<LoginBody>,
) -> Res {
    sign_in(st, peer, secure, b).await
}

pub async fn me(State(st): State<SeerrState>, a: Authed) -> Res {
    if let Some(up) = &st.up() {
        let ids = user_ids(&st.core, a.session.user.id).await?;
        return Ok(
            match up.me(a.session.user.id, &a.session.user.name, &ids).await {
                Ok(v) => Json(v).into_response(),
                Err(e) => e.into_response(),
            },
        );
    }
    ok(user_of(&st.svc, &a.session, &a.actor).await)
}

pub async fn logout(State(st): State<SeerrState>, a: Authed) -> Res {
    let core = st.core.clone();
    let session = a.session;
    blk(move || core.logout(&session)).await?;
    let mut res = Json(json!({"status": "ok"})).into_response();
    res.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static("connect.sid=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0"),
    );
    Ok(res)
}

// ---- settings ----

/// `GET /status`: what the player asks first to learn that a Seerr answers at this address (it
/// looks for a `version`). Anonymous, like Seerr's own.
pub async fn status() -> Res {
    ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commitTag": "",
        "updateAvailable": false,
        "commitsBehind": 0,
        "restartRequired": false,
    }))
}

pub async fn settings_public(State(st): State<SeerrState>) -> Res {
    use engine_domain::requests::ArrKind;
    let (svc, core) = (st.svc.clone(), st.core.clone());
    let (ready, m4, t4, partial) = blk(move || {
        Ok((
            // The same answer as `requestsEnabled` of `GET /system`.
            core.requests_enabled(core.request_sources(false, crate::own_parts(&svc))),
            svc.has_arr(ArrKind::Radarr, true),
            svc.has_arr(ArrKind::Sonarr, true),
            svc.request_options()?.partial_seasons,
        ))
    })
    .await?;
    ok(json!({
        "initialized": ready,
        "applicationTitle": "Swiftly Engine",
        "applicationUrl": "",
        "hideAvailable": false,
        "hideBlocklisted": false,
        "localLogin": true,
        "mediaServerLogin": true,
        "movie4kEnabled": m4,
        "series4kEnabled": t4,
        "region": "",
        "originalLanguage": "",
        "partialRequestsEnabled": partial,
        "enableSpecialEpisodes": false,
        "cacheImages": false,
        "enablePushRegistration": false,
        "emailEnabled": false,
        "newPlexLogin": false,
        "mediaServerType": 2,
        "locale": "en",
    }))
}

pub async fn settings_discover(_a: Authed) -> Res {
    let rows: Vec<Value> = [
        (4, "Trending"),
        (5, "Popular Movies"),
        (6, "Movie Genres"),
        (7, "Upcoming Movies"),
        (9, "Popular Series"),
        (10, "Series Genres"),
        (11, "Upcoming Series"),
    ]
    .iter()
    .enumerate()
    .map(|(i, (t, title))| {
        json!({"id": i + 1, "type": t, "title": title, "isBuiltIn": true, "enabled": true, "order": i, "data": null})
    })
    .collect();
    ok(Value::Array(rows))
}

// ---- TMDB-backed reads ----

type Q = Query<HashMap<String, String>>;

fn page_of(q: &HashMap<String, String>) -> String {
    q.get("page")
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 500)
        .to_string()
}

fn pairs(v: &[(&str, String)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

const LISTS: [&str; 4] = ["results", "parts", "cast", "crew"];

/// The title an entry of a list stands for; `None` for a person or an entry without an id.
fn entry_title(it: &Value, default: Option<RequestKind>) -> Option<(RequestKind, i64)> {
    let kind = match it.get("mediaType").and_then(Value::as_str) {
        Some("movie") => RequestKind::Movie,
        Some("tv") => RequestKind::Tv,
        Some(_) => return None,
        None => default?,
    };
    Some((kind, it.get("id").and_then(Value::as_i64)?))
}

/// The age rule of the engine's own routes for one title: above the caller's limit = "not found".
async fn may_see(st: &SeerrState, a: &Authed, kind: RequestKind, id: i64) -> Result<(), Fail> {
    let policy = &a.session.user.policy;
    if st.svc.allowed_flags(policy, &[(kind, id)]).await == [true] {
        Ok(())
    } else {
        Err(Fail(EngineError::NotFound))
    }
}

/// Drops the titles above the caller's age limit from the lists of an answer.
async fn drop_too_old(st: &SeerrState, a: &Authed, v: &mut Value, default: Option<RequestKind>) {
    let policy = &a.session.user.policy;
    if !policy.limits_external_titles() {
        return;
    }
    for key in LISTS {
        let Some(list) = v.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        let mut items = std::mem::take(list);
        // A person in a search names their best known titles, too.
        for it in &mut items {
            if let Some(o) = it.as_object_mut() {
                o.remove("knownFor");
            }
        }
        let titles: Vec<_> = items
            .iter()
            .filter_map(|it| entry_title(it, default))
            .collect();
        let mut allowed = st.svc.allowed_flags(policy, &titles).await.into_iter();
        items.retain(|it| entry_title(it, default).is_none() || allowed.next() == Some(true));
        *list = items;
    }
}

/// Adds `mediaInfo` (and a missing `mediaType`) to every title in the lists of an answer.
async fn annotate(st: &SeerrState, a: &Authed, mut v: Value, default: Option<RequestKind>) -> Res {
    drop_too_old(st, a, &mut v, default).await;
    let svc = st.svc.clone();
    let who = a.actor;
    let v = blk(move || {
        for key in LISTS {
            let Some(Value::Array(items)) = v.get_mut(key) else {
                continue;
            };
            for it in items {
                let Some((kind, id)) = entry_title(it, default) else {
                    continue;
                };
                it["mediaType"] = json!(kind.as_str());
                if let Some(m) = media_info(&svc, &who, kind, id, None, None) {
                    it["mediaInfo"] = m;
                }
            }
        }
        Ok(v)
    })
    .await?;
    ok(v)
}

async fn list_of(
    st: &SeerrState,
    a: &Authed,
    tmdb_path: &str,
    query: Vec<(String, String)>,
    default: Option<RequestKind>,
) -> Res {
    let v = st.svc.tmdb_raw(&a.actor, tmdb_path, &query).await?;
    annotate(st, a, camelize(v), default).await
}

pub async fn search(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    let term = q
        .get("query")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if term.is_empty() || term.chars().count() > 200 {
        return Err(Fail(EngineError::invalid(
            "query",
            "use 1 to 200 characters",
        )));
    }
    let query = pairs(&[
        ("query", term),
        ("page", page_of(&q)),
        ("include_adult", "false".into()),
    ]);
    list_of(&st, &a, "search/multi", query, None).await
}

pub async fn trending(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    list_of(
        &st,
        &a,
        "trending/all/week",
        pairs(&[("page", page_of(&q))]),
        None,
    )
    .await
}

pub async fn movies(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    list_of(
        &st,
        &a,
        "discover/movie",
        pairs(&[("page", page_of(&q))]),
        Some(RequestKind::Movie),
    )
    .await
}

pub async fn tv(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    list_of(
        &st,
        &a,
        "discover/tv",
        pairs(&[("page", page_of(&q))]),
        Some(RequestKind::Tv),
    )
    .await
}

pub async fn movies_upcoming(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    list_of(
        &st,
        &a,
        "movie/upcoming",
        pairs(&[("page", page_of(&q))]),
        Some(RequestKind::Movie),
    )
    .await
}

pub async fn tv_upcoming(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    list_of(
        &st,
        &a,
        "tv/on_the_air",
        pairs(&[("page", page_of(&q))]),
        Some(RequestKind::Tv),
    )
    .await
}

async fn genre_slider(st: SeerrState, a: Authed, kind: RequestKind) -> Res {
    ok(st.svc.genre_slider(&a.actor, kind).await?)
}

pub async fn genreslider_movie(State(st): State<SeerrState>, a: Authed) -> Res {
    genre_slider(st, a, RequestKind::Movie).await
}

pub async fn genreslider_tv(State(st): State<SeerrState>, a: Authed) -> Res {
    genre_slider(st, a, RequestKind::Tv).await
}

fn positive(id: i64) -> Result<i64, Fail> {
    if id > 0 {
        Ok(id)
    } else {
        Err(Fail(EngineError::NotFound))
    }
}

async fn discover_with(
    st: &SeerrState,
    a: &Authed,
    kind: RequestKind,
    filter: &str,
    value: String,
    q: &HashMap<String, String>,
) -> Res {
    let path = format!("discover/{}", kind.as_str());
    list_of(
        st,
        a,
        &path,
        pairs(&[("page", page_of(q)), (filter, value)]),
        Some(kind),
    )
    .await
}

pub async fn movies_genre(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Movie,
        "with_genres",
        positive(id)?.to_string(),
        &q,
    )
    .await
}

pub async fn tv_genre(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Tv,
        "with_genres",
        positive(id)?.to_string(),
        &q,
    )
    .await
}

pub async fn movies_studio(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Movie,
        "with_companies",
        positive(id)?.to_string(),
        &q,
    )
    .await
}

pub async fn tv_network(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Tv,
        "with_networks",
        positive(id)?.to_string(),
        &q,
    )
    .await
}

pub async fn keyword_movies(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Movie,
        "with_keywords",
        positive(id)?.to_string(),
        &q,
    )
    .await
}

/// A language code in the path: two or three lowercase letters, checked while it is read.
#[derive(Deserialize)]
#[serde(try_from = "String")]
pub struct Lang(String);

impl TryFrom<String> for Lang {
    type Error = &'static str;
    fn try_from(code: String) -> Result<Self, Self::Error> {
        if (2..=3).contains(&code.len()) && code.chars().all(|c| c.is_ascii_lowercase()) {
            Ok(Lang(code))
        } else {
            Err("not a language code")
        }
    }
}

pub async fn movies_language(
    State(st): State<SeerrState>,
    a: Authed,
    Path(code): Path<Lang>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Movie,
        "with_original_language",
        code.0,
        &q,
    )
    .await
}

pub async fn tv_language(
    State(st): State<SeerrState>,
    a: Authed,
    Path(code): Path<Lang>,
    Query(q): Q,
) -> Res {
    discover_with(
        &st,
        &a,
        RequestKind::Tv,
        "with_original_language",
        code.0,
        &q,
    )
    .await
}

// ---- titles ----

/// The (season, episodes) pairs and the TVDB id of a TV answer (raw TMDB or camelized).
fn seasons_of(v: &Value) -> Vec<(u32, u32)> {
    v.get("seasons")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let n = u32::try_from(s.get("seasonNumber")?.as_u64()?).ok()?;
                    let c = u32::try_from(s.get("episodeCount")?.as_u64().unwrap_or(0)).ok()?;
                    Some((n, c))
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn title(st: SeerrState, a: Authed, kind: RequestKind, id: i64) -> Res {
    let path = format!("{}/{}", kind.as_str(), positive(id)?);
    let raw = st
        .svc
        .tmdb_raw(
            &a.actor,
            &path,
            &pairs(&[("append_to_response", "credits,external_ids".into())]),
        )
        .await?;
    may_see(&st, &a, kind, id).await?;
    let mut v = camelize(raw);
    let seasons = seasons_of(&v);
    let tvdb = v.pointer("/externalIds/tvdbId").and_then(Value::as_i64);
    let svc = st.svc.clone();
    let who = a.actor;
    let info = blk(move || Ok(media_info(&svc, &who, kind, id, Some(&seasons), tvdb))).await?;
    if let Some(m) = info {
        v["mediaInfo"] = m;
    }
    v["mediaType"] = json!(kind.as_str());
    ok(v)
}

pub async fn movie(State(st): State<SeerrState>, a: Authed, Path(id): Path<i64>) -> Res {
    title(st, a, RequestKind::Movie, id).await
}

pub async fn tv_detail(State(st): State<SeerrState>, a: Authed, Path(id): Path<i64>) -> Res {
    title(st, a, RequestKind::Tv, id).await
}

pub async fn tv_season(
    State(st): State<SeerrState>,
    a: Authed,
    Path((id, season)): Path<(i64, u32)>,
) -> Res {
    let path = format!("tv/{}/season/{season}", positive(id)?);
    let raw = st.svc.tmdb_raw(&a.actor, &path, &[]).await?;
    may_see(&st, &a, RequestKind::Tv, id).await?;
    ok(camelize(raw))
}

async fn related(
    st: SeerrState,
    a: Authed,
    kind: RequestKind,
    id: i64,
    what: &str,
    q: HashMap<String, String>,
) -> Res {
    let path = format!("{}/{}/{what}", kind.as_str(), positive(id)?);
    let query = pairs(&[("page", page_of(&q))]);
    let v = st.svc.tmdb_raw(&a.actor, &path, &query).await?;
    may_see(&st, &a, kind, id).await?;
    annotate(&st, &a, camelize(v), Some(kind)).await
}

pub async fn movie_recommendations(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    related(st, a, RequestKind::Movie, id, "recommendations", q).await
}

pub async fn movie_similar(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    related(st, a, RequestKind::Movie, id, "similar", q).await
}

pub async fn tv_recommendations(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    related(st, a, RequestKind::Tv, id, "recommendations", q).await
}

pub async fn tv_similar(
    State(st): State<SeerrState>,
    a: Authed,
    Path(id): Path<i64>,
    Query(q): Q,
) -> Res {
    related(st, a, RequestKind::Tv, id, "similar", q).await
}

pub async fn person(State(st): State<SeerrState>, a: Authed, Path(id): Path<i64>) -> Res {
    let path = format!("person/{}", positive(id)?);
    ok(camelize(st.svc.tmdb_raw(&a.actor, &path, &[]).await?))
}

pub async fn person_credits(State(st): State<SeerrState>, a: Authed, Path(id): Path<i64>) -> Res {
    let path = format!("person/{}/combined_credits", positive(id)?);
    list_of(&st, &a, &path, Vec::new(), None).await
}

pub async fn collection(State(st): State<SeerrState>, a: Authed, Path(id): Path<i64>) -> Res {
    let path = format!("collection/{}", positive(id)?);
    let mut v = camelize(st.svc.tmdb_raw(&a.actor, &path, &[]).await?);
    let kind = Some(RequestKind::Movie);
    let parts = |v: &Value| v["parts"].as_array().map_or(0, Vec::len);
    let before = parts(&v);
    drop_too_old(&st, &a, &mut v, kind).await;
    // Its name and pictures would show what the age limit hides.
    if before > 0 && parts(&v) == 0 {
        return Err(Fail(EngineError::NotFound));
    }
    annotate(&st, &a, v, kind).await
}

// ---- requests ----

/// Every request the caller may see (owner, or all for managers), newest first from the store,
/// which hands out one page at a time.
async fn visible_requests(st: &SeerrState, a: &Authed) -> Result<Vec<Request>, Fail> {
    let (svc, who, policy) = (st.svc.clone(), a.actor, a.session.user.policy.clone());
    blk(move || {
        let mut all: Vec<Request> = Vec::new();
        loop {
            let page = svc.list_within(
                &who,
                &policy,
                RequestFilter {
                    limit: LIST_PAGE,
                    offset: all.len() as u32,
                    ..RequestFilter::default()
                },
            )?;
            let last = page.len() < LIST_PAGE as usize;
            all.extend(page);
            if last || all.len() >= MAX_LIST {
                return Ok(all);
            }
        }
    })
    .await
}

fn matches_filter(r: &Request, f: &str) -> bool {
    use RequestState::*;
    match f {
        "pending" => r.state == Pending,
        "approved" => matches!(r.state, Approved | Processing | PartiallyAvailable),
        "processing" => matches!(r.state, Approved | Processing),
        "available" => matches!(r.state, Available | PartiallyAvailable),
        "completed" => r.state == Available,
        "unavailable" => r.state != Available,
        "failed" => r.state == Failed,
        "deleted" => false,
        _ => true,
    }
}

pub async fn request_list(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    let mut rows = visible_requests(&st, &a).await?;
    let filter = q.get("filter").map_or("all", String::as_str);
    let by: Option<i64> = q.get("requestedBy").and_then(|v| v.parse().ok());
    let kind = q
        .get("mediaType")
        .and_then(|k| RequestKind::from_str(k).ok());
    rows.retain(|r| {
        matches_filter(r, filter)
            && by.is_none_or(|b| num(r.user_id) == b)
            && kind.is_none_or(|k| r.kind == k)
    });
    let modified = q.get("sort").is_some_and(|s| s == "modified");
    rows.sort_by_key(|r| if modified { r.updated_at } else { r.created_at });
    if q.get("sortDirection").is_none_or(|d| d != "asc") {
        rows.reverse();
    }
    let take = q
        .get("take")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let skip = q
        .get("skip")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let total = rows.len();
    let (svc, who) = (st.svc.clone(), a.actor);
    let results = blk(move || {
        Ok(rows
            .iter()
            .skip(skip)
            .take(take)
            .map(|r| request_row(&svc, &who, r))
            .collect::<Vec<_>>())
    })
    .await?;
    ok(json!({
        "pageInfo": {"pages": total.div_ceil(take), "pageSize": take, "results": total, "page": skip / take + 1},
        "results": results,
    }))
}

pub async fn request_count(State(st): State<SeerrState>, a: Authed) -> Res {
    use RequestState::*;
    let rows = visible_requests(&st, &a).await?;
    let n = |f: &dyn Fn(&Request) -> bool| rows.iter().filter(|r| f(r)).count();
    ok(json!({
        "total": rows.len(),
        "movie": n(&|r| r.kind == RequestKind::Movie),
        "tv": n(&|r| r.kind == RequestKind::Tv),
        "pending": n(&|r| r.state == Pending),
        "approved": n(&|r| matches!(r.state, Approved | Processing | PartiallyAvailable)),
        "declined": n(&|r| r.state == Declined),
        "processing": n(&|r| matches!(r.state, Approved | Processing)),
        "available": n(&|r| matches!(r.state, Available | PartiallyAvailable)),
        "completed": n(&|r| r.state == Available),
    }))
}

/// Seerr's request number back to the request, among those the caller may see.
async fn find(st: &SeerrState, a: &Authed, n: i64) -> Result<Request, Fail> {
    visible_requests(st, a)
        .await?
        .into_iter()
        .find(|r| num(r.id) == n)
        .ok_or(Fail(EngineError::NotFound))
}

pub async fn request_get(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let r = find(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || Ok(request_row(&svc, &who, &r))).await?)
}

pub async fn request_delete(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let r = find(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    svc.take_back(&who, r.id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewBody {
    media_type: String,
    media_id: i64,
    seasons: Option<Value>,
    #[serde(default)]
    is4k: bool,
    profile_id: Option<i64>,
    root_folder: Option<String>,
    #[serde(default)]
    tags: Vec<i64>,
}

pub async fn request_create(
    State(st): State<SeerrState>,
    a: Authed,
    Json(b): Json<NewBody>,
) -> Res {
    let kind = RequestKind::from_str(&b.media_type)
        .map_err(|m| Fail(EngineError::invalid("mediaType", m)))?;
    if b.media_id <= 0 {
        return Err(Fail(EngineError::invalid("mediaId", "not valid")));
    }
    may_see(&st, &a, kind, b.media_id).await?;
    // "all" (or nothing) = every season; a list = those seasons.
    let seasons = match &b.seasons {
        Some(Value::Array(l)) => Some(
            l.iter()
                .map(|s| s.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect::<Option<Vec<u32>>>()
                .ok_or(Fail(EngineError::invalid("seasons", "not valid")))?,
        ),
        _ => None,
    };
    let n = NewRequest {
        is_4k: b.is4k,
        profile_id: b.profile_id,
        root_folder: b.root_folder,
        tags: b.tags,
        ..NewRequest::default()
    };
    let r = st
        .svc
        .request_title(&a.actor, kind, b.media_id, seasons, n)
        .await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    let row = blk(move || Ok(request_row(&svc, &who, &r))).await?;
    Ok((StatusCode::CREATED, Json(row)).into_response())
}

pub async fn request_approve(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let r = find(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    let r = blk(move || svc.approve(&who, r.id)).await?;
    st.svc.send_soon(&r);
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || Ok(request_row(&svc, &who, &r))).await?)
}

pub async fn request_decline(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let r = find(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || {
        let r = svc.decline(&who, r.id, None)?;
        Ok(request_row(&svc, &who, &r))
    })
    .await?)
}

pub async fn request_retry(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let r = find(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    let r = blk(move || svc.retry(&who, r.id)).await?;
    st.svc.send_soon(&r);
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || Ok(request_row(&svc, &who, &r))).await?)
}

pub async fn quota(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let (svc, who) = (st.svc.clone(), a.actor);
    let q = blk(move || {
        let target: Id = if num(who.id) == n {
            who.id
        } else {
            svc.user_ids(&who)?
                .into_iter()
                .find(|u| num(*u) == n)
                .ok_or(EngineError::NotFound)?
        };
        svc.quota(&who, target)
    })
    .await?;
    let part = |limit: Option<u32>, used: u32| {
        json!({
            "days": q.days,
            "limit": limit,
            "used": used,
            "remaining": limit.map(|l| l.saturating_sub(used)),
            "restricted": limit.is_some_and(|l| used >= l),
        })
    };
    ok(json!({"movie": part(q.movie_limit, q.movie_used), "tv": part(q.tv_limit, q.tv_used)}))
}

// ---- Radarr / Sonarr choices ----

async fn services(st: SeerrState, a: Authed, kind: engine_domain::requests::ArrKind) -> Res {
    let (svc, who) = (st.svc.clone(), a.actor);
    let list = blk(move || svc.arr_choices(&who, kind)).await?;
    ok(Value::Array(
        list.iter()
            .map(|s| {
                json!({
                    "id": num(s.id), "name": s.name, "is4k": s.is_4k, "isDefault": s.is_default,
                    "activeProfileId": s.profile_id, "activeDirectory": s.root_folder,
                })
            })
            .collect(),
    ))
}

pub async fn radarr_list(State(st): State<SeerrState>, a: Authed) -> Res {
    services(st, a, engine_domain::requests::ArrKind::Radarr).await
}

pub async fn sonarr_list(State(st): State<SeerrState>, a: Authed) -> Res {
    services(st, a, engine_domain::requests::ArrKind::Sonarr).await
}

pub async fn service_detail(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    use engine_domain::requests::ArrKind;
    let (svc, who) = (st.svc.clone(), a.actor);
    let found = blk(move || {
        let mut all = svc.arr_choices(&who, ArrKind::Radarr)?;
        all.extend(svc.arr_choices(&who, ArrKind::Sonarr)?);
        Ok(all.into_iter().find(|s| num(s.id) == n).map(|s| s.id))
    })
    .await?;
    let id = found.ok_or(Fail(EngineError::NotFound))?;
    let (s, p) = st.svc.arr_choice_detail(&a.actor, id).await?;
    ok(json!({
        "server": {"id": num(s.id), "name": s.name, "is4k": s.is_4k, "isDefault": s.is_default,
                   "activeProfileId": s.profile_id, "activeDirectory": s.root_folder},
        "profiles": p.profiles.iter().map(|x| json!({"id": x.id, "name": x.name})).collect::<Vec<_>>(),
        "rootFolders": p.root_folders.iter().map(|x| json!({"path": x.path})).collect::<Vec<_>>(),
        "tags": p.tags.iter().map(|x| json!({"id": x.id, "label": x.name})).collect::<Vec<_>>(),
    }))
}

// ---- media and issues ----

pub async fn media_delete(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let (kind, tmdb) = media_from_id(n).ok_or(Fail(EngineError::NotFound))?;
    let (svc, who) = (st.svc.clone(), a.actor);
    blk(move || svc.delete_title_requests(&who, kind, tmdb)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// The engine never deletes library files from the request screens.
pub async fn media_file_delete(_a: Authed, Path(_n): Path<i64>) -> Res {
    Ok(error_body(
        StatusCode::FORBIDDEN,
        "Library files are never deleted from here.",
    ))
}

/// Seerr's issue number back to the issue, among those the caller may see.
async fn find_issue(st: &SeerrState, a: &Authed, n: i64) -> Result<Id, Fail> {
    let (svc, who) = (st.svc.clone(), a.actor);
    blk(move || {
        let (all, _) = svc.list_issues(&who, &IssueQuery::default(), 0, usize::MAX)?;
        all.into_iter()
            .find(|i| num(i.id) == n)
            .map(|i| i.id)
            .ok_or(EngineError::NotFound)
    })
    .await
}

pub async fn issue_list(State(st): State<SeerrState>, a: Authed, Query(q): Q) -> Res {
    let take = q
        .get("take")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 100);
    let skip = q
        .get("skip")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let status = match q.get("filter").map(String::as_str) {
        Some("open") => Some(IssueStatus::Open),
        Some("resolved") => Some(IssueStatus::Resolved),
        _ => None,
    };
    let by: Option<i64> = q.get("createdBy").and_then(|v| v.parse().ok());
    let by_modified = q.get("sort").is_some_and(|s| s == "modified");
    let (svc, who) = (st.svc.clone(), a.actor);
    let body = blk(move || {
        // A number nobody has is "nobody": the list is empty, not everybody's.
        let created_by = match by {
            Some(n) if n == num(who.id) => Some(who.id),
            Some(n) => match svc.issue_user_ids(&who) {
                Ok(ids) => Some(ids.into_iter().find(|u| num(*u) == n).unwrap_or(Id::NIL)),
                Err(EngineError::Forbidden) => return Err(EngineError::Forbidden),
                Err(e) => return Err(e),
            },
            None => None,
        };
        let q = IssueQuery {
            status,
            created_by,
            by_modified,
        };
        let (rows, total) = svc.list_issues(&who, &q, skip, take)?;
        let results: Vec<Value> = rows
            .iter()
            .map(|i| {
                let comments = svc.issue(&who, i.id).map(|v| v.comments).unwrap_or_default();
                issue_json(&svc, &who, i, &comments)
            })
            .collect();
        Ok(json!({
            "pageInfo": {"pages": total.div_ceil(take), "pageSize": take, "results": total, "page": skip / take + 1},
            "results": results,
        }))
    })
    .await?;
    ok(body)
}

pub async fn issue_count(State(st): State<SeerrState>, a: Authed) -> Res {
    let (svc, who) = (st.svc.clone(), a.actor);
    let c = blk(move || svc.issue_counts(&who)).await?;
    ok(json!({
        "total": c.total, "video": c.video, "audio": c.audio, "subtitles": c.subtitles,
        "others": c.other, "open": c.open, "closed": c.resolved,
    }))
}

pub async fn issue_get(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let id = find_issue(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || {
        let v = svc.issue(&who, id)?;
        Ok(issue_view_json(&svc, &who, &v))
    })
    .await?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueBody {
    media_id: i64,
    issue_type: i64,
    message: String,
    #[serde(default)]
    problem_season: i64,
    #[serde(default)]
    problem_episode: i64,
    user_id: Option<i64>,
}

pub async fn issue_create(
    State(st): State<SeerrState>,
    a: Authed,
    Json(b): Json<IssueBody>,
) -> Res {
    let (kind, tmdb) =
        media_from_id(b.media_id).ok_or(Fail(EngineError::invalid("mediaId", "not valid")))?;
    let issue_type = IssueType::from_number(b.issue_type)
        .ok_or(Fail(EngineError::invalid("issueType", "use 1 to 4")))?;
    let season = u32::try_from(b.problem_season)
        .map_err(|_| Fail(EngineError::invalid("problemSeason", "not valid")))?;
    let episode = u32::try_from(b.problem_episode)
        .map_err(|_| Fail(EngineError::invalid("problemEpisode", "not valid")))?;
    let (svc, who) = (st.svc.clone(), a.actor);
    // A named user must be one the caller may name (managers only; an unknown number is 404).
    let on_behalf = match b.user_id {
        Some(n) if n != num(who.id) => {
            let svc = svc.clone();
            Some(
                blk(move || {
                    svc.issue_user_ids(&who)?
                        .into_iter()
                        .find(|u| num(*u) == n)
                        .ok_or(EngineError::NotFound)
                })
                .await?,
            )
        }
        _ => None,
    };
    let v = st
        .svc
        .create_issue(
            &a.actor,
            NewIssue {
                kind,
                tmdb_id: tmdb,
                issue_type,
                season,
                episode,
                message: b.message,
                on_behalf,
            },
        )
        .await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    let row = blk(move || Ok(issue_view_json(&svc, &who, &v))).await?;
    Ok((StatusCode::CREATED, Json(row)).into_response())
}

#[derive(Deserialize)]
pub struct MessageBody {
    message: String,
}

pub async fn issue_comment_add(
    State(st): State<SeerrState>,
    a: Authed,
    Path(n): Path<i64>,
    Json(b): Json<MessageBody>,
) -> Res {
    let id = find_issue(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || {
        let v = svc.comment_issue(&who, id, &b.message)?;
        Ok(issue_view_json(&svc, &who, &v))
    })
    .await?)
}

async fn issue_to(st: SeerrState, a: Authed, n: i64, status: IssueStatus) -> Res {
    let id = find_issue(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || {
        let v = svc.set_issue_status(&who, id, status)?;
        Ok(issue_view_json(&svc, &who, &v))
    })
    .await?)
}

pub async fn issue_resolved(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    issue_to(st, a, n, IssueStatus::Resolved).await
}

pub async fn issue_open(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    issue_to(st, a, n, IssueStatus::Open).await
}

pub async fn issue_delete(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let id = find_issue(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    blk(move || svc.delete_issue(&who, id)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Seerr's comment number back to the comment, among those the caller may see.
async fn find_comment(st: &SeerrState, a: &Authed, n: i64) -> Result<Id, Fail> {
    let (svc, who) = (st.svc.clone(), a.actor);
    blk(move || {
        let (all, _) = svc.list_issues(&who, &IssueQuery::default(), 0, usize::MAX)?;
        for i in all {
            if let Some(c) = svc
                .issue(&who, i.id)?
                .comments
                .into_iter()
                .find(|c| num(c.id) == n)
            {
                return Ok(c.id);
            }
        }
        Err(EngineError::NotFound)
    })
    .await
}

pub async fn comment_get(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let id = find_comment(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || Ok(issue_comment_json(&svc, &svc.issue_comment(&who, id)?))).await?)
}

pub async fn comment_put(
    State(st): State<SeerrState>,
    a: Authed,
    Path(n): Path<i64>,
    Json(b): Json<MessageBody>,
) -> Res {
    let id = find_comment(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    ok(blk(move || {
        let c = svc.edit_issue_comment(&who, id, &b.message)?;
        Ok(issue_comment_json(&svc, &c))
    })
    .await?)
}

pub async fn comment_delete(State(st): State<SeerrState>, a: Authed, Path(n): Path<i64>) -> Res {
    let id = find_comment(&st, &a, n).await?;
    let (svc, who) = (st.svc.clone(), a.actor);
    blk(move || svc.delete_issue_comment(&who, id)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
