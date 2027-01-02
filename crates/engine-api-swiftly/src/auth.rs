//! `/me` and `/auth/users`. Login, session start and logout live in `handlers.rs` (shared table).

use axum::Json;
use axum::extract::State;
use axum::routing::get;
use swiftly_proto::v1 as w;

use crate::error::ApiError;
use crate::extract::{Authed, PeerInfo};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/me", &["GET"], get(me)),
        ("/auth/users", &["GET"], get(users)),
    ]
}

/// The signed-in account and the device behind the token.
async fn me(a: Authed) -> Json<w::Me> {
    let s = a.session;
    Json(w::Me {
        user: w::User {
            id: s.user.id,
            name: s.user.name.clone(),
            is_admin: s.is_admin(),
            can_download: s.user.policy.enable_content_downloading,
        },
        device_id: s.device.device_id.clone(),
        device_name: s.device.name.clone(),
        parental_rating: s.user.policy.parental_rating.clone(),
    })
}

/// The accounts for the "who is watching" screen. Anonymous, but only for a LOCAL peer whose place the
/// server is sure of (the typed sign-in shuts nobody out): a REMOTE
/// peer gets an empty list, so names do not leak and nothing tells it whether an account exists.
async fn users(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
) -> Result<Json<Vec<w::PublicUser>>, ApiError> {
    let place = peer.place();
    let list = blocking(&st.core, move |c| {
        Ok(c.public_users_from(place)?
            .into_iter()
            .map(|u| w::PublicUser {
                id: u.id,
                has_password: u.asks_password(),
                has_pin: u.pin_hash.is_some(),
                has_avatar: c.avatar(u.id).is_some(),
                name: u.name,
            })
            .collect())
    })
    .await?;
    Ok(Json(list))
}
