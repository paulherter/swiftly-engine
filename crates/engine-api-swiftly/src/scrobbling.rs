//! Scrobbling on the person's side and the admin's: `GET|PUT|DELETE /me/scrobbling`,
//! `POST /me/plays` (songs heard offline),
//! `POST /me/scrobbling/lastfm/start`, `GET /me/scrobbling/lastfm/callback` (where Last.fm sends the
//! browser back; the one-time state in the address is the proof), `GET|PUT /admin/scrobbling`.
//! Tokens go in and are stored sealed; they never come back.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Extension, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use engine_domain::{EngineError, ScrobbleService};
use engine_scrobble::{AccountView, AdminConfig, AdminPatch, Scrobbler};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::cookie::Secure;
use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Query};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    let small = DefaultBodyLimit::max(4 * 1024);
    vec![
        (
            "/me/scrobbling",
            &["GET", "PUT", "DELETE"],
            get(show).put(save).delete(unlink).layer(small),
        ),
        (
            "/me/scrobbling/lastfm/start",
            &["POST"],
            post(lastfm_start).layer(small),
        ),
        (
            "/me/scrobbling/lastfm/callback",
            &["GET"],
            get(lastfm_callback),
        ),
        (
            "/me/plays",
            &["POST"],
            post(plays).layer(DefaultBodyLimit::max(64 * 1024)),
        ),
        (
            "/admin/scrobbling",
            &["GET", "PUT"],
            get(admin_show).put(admin_save).layer(small),
        ),
    ]
}

type Svc = Option<Extension<Scrobbler>>;

fn svc(s: Svc) -> Result<Scrobbler, ApiError> {
    s.map(|Extension(s)| s)
        .ok_or(ApiError(EngineError::NotFound))
}

async fn off<T: Send + 'static>(
    f: impl FnOnce() -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn view(a: &AccountView, lastfm_ready: bool) -> Value {
    let available = match a.service {
        ScrobbleService::ListenBrainz => true,
        ScrobbleService::LastFm => lastfm_ready,
    };
    json!({
        "service": a.service.as_str(),
        "available": available,
        "linked": a.linked,
        "enabled": a.enabled,
        "username": a.username,
        "lastOkAt": a.last_ok_at,
        "lastError": a.last_error,
        "pending": a.pending,
    })
}

async fn answer(s: &Scrobbler, user: engine_domain::Id) -> Result<Json<Value>, ApiError> {
    let me = s.clone();
    let views = off(move || me.status(user)).await?;
    let ready = s.lastfm_available();
    Ok(Json(
        json!({ "services": views.iter().map(|v| view(v, ready)).collect::<Vec<_>>() }),
    ))
}

async fn show(a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    answer(&svc(s)?, a.session.user.id).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Save {
    listenbrainz_token: Option<String>,
    listenbrainz_enabled: Option<bool>,
    lastfm_enabled: Option<bool>,
}

async fn save(a: Authed, s: Svc, V1Json(b): V1Json<Save>) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let user = a.session.user.id;
    if let Some(t) = b.listenbrainz_token {
        s.link_listenbrainz(user, &t).await?;
    }
    for (service, on) in [
        (ScrobbleService::ListenBrainz, b.listenbrainz_enabled),
        (ScrobbleService::LastFm, b.lastfm_enabled),
    ] {
        if let Some(on) = on {
            let me = s.clone();
            off(move || me.set_enabled(user, service, on)).await?;
        }
    }
    answer(&s, user).await
}

#[derive(Deserialize)]
struct UnlinkQuery {
    service: Option<String>,
}

async fn unlink(
    a: Authed,
    s: Svc,
    V1Query(q): V1Query<UnlinkQuery>,
) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let user = a.session.user.id;
    let which: Vec<ScrobbleService> =
        match q.service.as_deref() {
            None => ScrobbleService::ALL.to_vec(),
            Some(n) => vec![ScrobbleService::parse(n).ok_or_else(|| {
                ApiError(EngineError::invalid("service", "listenbrainz or lastfm"))
            })?],
        };
    let me = s.clone();
    off(move || {
        for w in which {
            me.unlink(user, w)?;
        }
        Ok(())
    })
    .await?;
    answer(&s, user).await
}

fn host_of(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::HOST)?.to_str().ok()?;
    let ok = !v.is_empty()
        && v.len() <= 255
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    ok.then(|| v.to_owned())
}

async fn lastfm_start(
    a: Authed,
    s: Svc,
    Secure(secure): Secure,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let s = svc(s)?;
    let host = host_of(&headers).ok_or_else(|| {
        ApiError(EngineError::invalid(
            "host",
            "the request has no usable host",
        ))
    })?;
    let scheme = if secure { "https" } else { "http" };
    let cb = format!("{scheme}://{host}/swiftly/v1/me/scrobbling/lastfm/callback");
    let user = a.session.user.id;
    let url = off(move || s.lastfm_start(user, &cb)).await?;
    Ok(Json(json!({ "authUrl": url })))
}

#[derive(Deserialize)]
struct CallbackQuery {
    token: Option<String>,
    state: Option<String>,
}

fn page(status: StatusCode, title: &str, line: &str) -> Response {
    let body = format!(
        "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{title}</title><style>:root{{color-scheme:light dark}}body{{font:17px system-ui,sans-serif;display:grid;place-items:center;min-height:100vh;margin:0;padding:16px;text-align:center}}</style></head><body><main><h1>{title}</h1><p>{line}</p></main></body></html>"
    );
    let mut r = (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        ),
    );
    r
}

async fn lastfm_callback(s: Svc, Query(q): Query<CallbackQuery>) -> Response {
    let failed = |status| {
        page(
            status,
            "Verbinden fehlgeschlagen",
            "Starte das Verbinden mit Last.fm in der App noch einmal.",
        )
    };
    let Ok(s) = svc(s) else {
        return failed(StatusCode::NOT_FOUND);
    };
    let (Some(token), Some(state)) = (q.token, q.state) else {
        return failed(StatusCode::BAD_REQUEST);
    };
    match s.lastfm_callback(&state, &token).await {
        Ok(()) => page(
            StatusCode::OK,
            "Last.fm verbunden",
            "Deine Wiedergaben werden jetzt an Last.fm gesendet. Du kannst dieses Fenster schließen.",
        ),
        Err(EngineError::External { .. }) => failed(StatusCode::BAD_GATEWAY),
        Err(_) => failed(StatusCode::UNAUTHORIZED),
    }
}

const PLAYS_MAX: usize = 500;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Play {
    item_id: engine_domain::Id,
    /// Unix ms: when the song began.
    at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plays {
    plays: Vec<Play>,
}

/// `POST /me/plays`: songs heard to their end while the app was offline, each with its own time.
/// The same play sent again is known and counts once.
async fn plays(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<Plays>,
) -> Result<Json<Value>, ApiError> {
    if b.plays.len() > PLAYS_MAX {
        return Err(ApiError(EngineError::invalid("plays", "at most 500")));
    }
    if b.plays.iter().any(|p| p.at <= 0) {
        return Err(ApiError(EngineError::invalid("at", "Unix milliseconds")));
    }
    let s = a.session.clone();
    let (counted, known, missing) = blocking(&st.core, move |c| {
        let (mut counted, mut known, mut missing) = (0, 0, 0);
        for p in b.plays {
            match c.heard(&s, p.item_id, Some(p.at)) {
                Ok(true) => counted += 1,
                Ok(false) => known += 1,
                // Gone meanwhile: the app must not send it for ever.
                Err(EngineError::NotFound) => missing += 1,
                Err(e) => return Err(e),
            }
        }
        Ok((counted, known, missing))
    })
    .await?;
    Ok(Json(
        json!({ "counted": counted, "known": known, "missing": missing }),
    ))
}

fn admin_view(c: &AdminConfig) -> Value {
    json!({
        "lastfm": { "apiKey": c.lastfm_api_key, "secretSet": c.lastfm_secret_set },
        "listenbrainzUrl": c.listenbrainz_url,
        "lastfmUrl": c.lastfm_url,
    })
}

async fn admin_check(st: &V1State, a: &Authed) -> Result<(), ApiError> {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.require_admin(&s)).await
}

async fn admin_show(State(st): State<V1State>, a: Authed, s: Svc) -> Result<Json<Value>, ApiError> {
    admin_check(&st, &a).await?;
    let s = svc(s)?;
    let c = off(move || Ok(s.admin_config())).await?;
    Ok(Json(admin_view(&c)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AdminBody {
    lastfm_api_key: Option<String>,
    lastfm_api_secret: Option<String>,
    listenbrainz_url: Option<String>,
    lastfm_url: Option<String>,
}

async fn admin_save(
    State(st): State<V1State>,
    a: Authed,
    s: Svc,
    V1Json(b): V1Json<AdminBody>,
) -> Result<Json<Value>, ApiError> {
    admin_check(&st, &a).await?;
    let s = svc(s)?;
    let c = off(move || {
        s.set_admin_config(AdminPatch {
            lastfm_api_key: b.lastfm_api_key,
            lastfm_secret: b.lastfm_api_secret,
            listenbrainz_url: b.listenbrainz_url,
            lastfm_url: b.lastfm_url,
        })
    })
    .await?;
    Ok(Json(admin_view(&c)))
}
