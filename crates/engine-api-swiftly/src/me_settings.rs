//! The signed-in user's own settings: `GET|PUT /me/settings`, `POST /me/password`,
//! `PUT|DELETE /me/avatar`. Every route works on the caller's own account only (no user id is
//! ever taken from the request); the data is the Jellyfin user configuration (core `my_settings`).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use engine_domain::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, AuthedBig, V1Json, V1Path};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        (
            "/me/settings",
            &["GET", "PUT"],
            get(show).put(save).layer(DefaultBodyLimit::max(4 * 1024)),
        ),
        (
            "/me/home-layout",
            &["GET", "PUT", "DELETE"],
            get(layout_show)
                .put(layout_save)
                .delete(layout_reset)
                .layer(DefaultBodyLimit::max(8 * 1024)),
        ),
        (
            "/me/password",
            &["POST"],
            post(password).layer(DefaultBodyLimit::max(4 * 1024)),
        ),
        (
            "/me/pin",
            &["POST"],
            post(pin).layer(DefaultBodyLimit::max(4 * 1024)),
        ),
        ("/me/sign-ins", &["GET"], get(sign_ins)),
        ("/me/sign-ins/{id}", &["DELETE"], delete(end_sign_in)),
        (
            "/me/avatar",
            &["PUT", "DELETE"],
            put(avatar_put)
                .delete(avatar_delete)
                .layer(DefaultBodyLimit::max(6 * 1024 * 1024)),
        ),
    ]
}

async fn show(a: Authed, State(st): State<V1State>) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(blocking(&st.core, move |c| c.my_settings(&s)).await?))
}

async fn save(
    a: Authed,
    State(st): State<V1State>,
    V1Json(patch): V1Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| c.set_my_settings(&s, &patch)).await?,
    ))
}

/// `GET /me/home-layout`: `{sections: [{id, hidden}]}` in show order; empty = the default order.
async fn layout_show(a: Authed, State(st): State<V1State>) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(blocking(&st.core, move |c| c.home_layout(&s)).await?))
}

/// `PUT /me/home-layout`: the whole list at once.
async fn layout_save(
    a: Authed,
    State(st): State<V1State>,
    V1Json(body): V1Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| c.set_home_layout(&s, Some(&body))).await?,
    ))
}

/// `DELETE /me/home-layout`: back to the default order.
async fn layout_reset(a: Authed, State(st): State<V1State>) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| c.set_home_layout(&s, None)).await?,
    ))
}

/// `GET /me/sign-ins`: `{signIns: [{id, name, app, lastSeenAt, current}]}`, the last used first.
/// (`/me/devices` are the phones that get notices.)
async fn sign_ins(a: Authed, State(st): State<V1State>) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    let here = s.device.id;
    let list = blocking(&st.core, move |c| c.own_sign_ins(&s)).await?;
    let rows: Vec<Value> = list
        .iter()
        .map(|d| {
            json!({"id": d.id, "name": d.name, "app": d.app, "lastSeenAt": d.last_seen_at, "current": d.id == here})
        })
        .collect();
    Ok(Json(json!({ "signIns": rows })))
}

/// `DELETE /me/sign-ins/{id}`: signs out one own device, also the one that asks.
async fn end_sign_in(
    a: Authed,
    State(st): State<V1State>,
    V1Path(id): V1Path<Id>,
) -> Result<Json<Value>, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.end_own_sign_in(&s, id)).await?;
    Ok(Json(json!({"signedOut": true})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PasswordBody {
    current: Option<String>,
    new: String,
}

/// The current password is checked by the core; every other device of the user is signed out.
async fn password(
    a: Authed,
    State(st): State<V1State>,
    V1Json(b): V1Json<PasswordBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let me = s.user.id;
    blocking(&st.core, move |c| {
        c.change_password(&s, me, b.current.as_deref(), &b.new, false)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PinBody {
    /// 4 to 6 digits; `null` removes the PIN.
    pin: Option<String>,
    /// The account password: needed whenever the account has one (like `/Users/{id}/EasyPassword`).
    current: Option<String>,
}

/// `POST /me/pin`: sets or clears the caller's easy PIN, with the same rules as the Jellyfin
/// route (core `set_pin`: password check, 4 to 6 digits, the lock is reset).
async fn pin(
    a: Authed,
    State(st): State<V1State>,
    V1Json(b): V1Json<PinBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let me = s.user.id;
    blocking(&st.core, move |c| {
        c.set_pin(&s, me, b.pin.as_deref(), b.current.as_deref())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The body is the picture itself (JPEG, PNG or WebP, at most 5 MiB).
async fn avatar_put(
    AuthedBig(a, place): AuthedBig,
    State(st): State<V1State>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let me = s.user.id;
    blocking(&st.core, move |c| {
        let _place = place;
        let bytes = engine_auth::avatar::upload_bytes(&body)?;
        c.set_avatar(&s, me, &bytes)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn avatar_delete(a: Authed, State(st): State<V1State>) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let me = s.user.id;
    blocking(&st.core, move |c| c.delete_avatar(&s, me)).await?;
    Ok(StatusCode::NO_CONTENT)
}
