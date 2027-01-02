//! What is there of music from outside. The own library (browse, play, search, playlists, pictures) never asks here.
//!
//! - Requests are there for everybody as soon as a service for them is connected and on, unless the administrator turned
//!   requests off as a whole. On every server that service is Lidarr.
//! - Soulseek, Usenet and AcoustID, their admin pages and the lists of what they load are only there with the music switch
//!   (`SWIFTLY_MUSIC`, read at start, off by default).
//! - Where an administrator connects Lidarr and sets rights and limits is always there for administrators.
//!
//! What is not there answers 404 `music_not_set_up`, so an app can tell it from a missing thing. The one place for the code and
//! for the list of routes.

use axum::extract::{Extension, FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use engine_requests::MusicRequests;

use crate::V1State;
use crate::error::{Rejected, sentence};
use crate::extract::Authed;

pub const CODE: &str = "music_not_set_up";

/// Marker layer the server adds while the switch is on.
#[derive(Clone, Copy)]
pub struct MusicOn;

/// What a route needs to be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Needs {
    /// The music switch.
    Switch,
    /// Somebody who could bring music, or the switch.
    Service,
}

/// What the route pattern (relative to the mount) needs; `None`: it is always there.
pub(crate) fn needs(pattern: &str) -> Option<Needs> {
    let under = |bases: &[&str]| {
        bases.iter().any(|base| {
            pattern
                .strip_prefix(base)
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        })
    };
    if under(&[
        "/music/requests",
        "/music-requests",
        // Only things the library does not hold.
        "/music/cover",
        "/music/artist-picture",
        "/music/discover/new-releases",
    ]) {
        return Some(Needs::Service);
    }
    // How loud the own music is and what sounds alike has nothing to do with music from outside.
    let open = under(&[
        "/admin/music-loudness",
        "/admin/music-sound",
        "/admin/music-lidarr",
        "/admin/music-request-rights",
        "/admin/music-request-quota",
    ]);
    (under(&["/admin/music/acoustid"]) || pattern.starts_with("/admin/music-") && !open)
        .then_some(Needs::Switch)
}

/// A service for music requests is connected and on, there is a music library, and requests are not off for everybody.
pub(crate) async fn requests_there(st: &V1State, svc: Option<MusicRequests>) -> bool {
    let Some(svc) = svc else { return false };
    let core = st.core.clone();
    tokio::task::spawn_blocking(move || core.requests_switch_on() && svc.there())
        .await
        .unwrap_or(false)
}

/// Route layer on those routes. Who is not signed in reads 401 first, as on every other route.
pub(crate) async fn gate(
    State((st, needs)): State<(V1State, Needs)>,
    on: Option<Extension<MusicOn>>,
    svc: Option<Extension<MusicRequests>>,
    req: Request,
    next: Next,
) -> Response {
    if on.is_some()
        || needs == Needs::Service && requests_there(&st, svc.map(|Extension(s)| s)).await
    {
        return next.run(req).await;
    }
    let (mut parts, _) = req.into_parts();
    if let Err(e) = Authed::from_request_parts(&mut parts, &st).await {
        return e.into_response();
    }
    Rejected(
        StatusCode::NOT_FOUND,
        CODE,
        sentence(CODE).unwrap_or_default().into(),
    )
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::{Needs, needs};

    #[test]
    fn the_own_library_is_never_behind_the_switch() {
        for (path, _) in crate::route_table() {
            let music = path.contains("music");
            if !music {
                assert_eq!(needs(path), None, "{path}");
            }
        }
        let open: Vec<_> = crate::route_table()
            .into_iter()
            .map(|(p, _)| p)
            .filter(|p| p.contains("music") && needs(p).is_none())
            .collect();
        for p in [
            "/music",
            "/music/home",
            "/music/artists/{id}",
            "/music/albums/{id}",
            "/music/tracks/{id}/plan",
            "/music/search",
            "/music/playlists",
            "/music/queue",
            "/admin/music/apps-password",
            "/admin/music/import",
            "/admin/music-loudness",
            "/admin/music-sound",
            "/admin/music-lidarr",
            "/admin/music-lidarr/test",
            "/admin/music-request-rights",
            "/admin/music-request-quota",
        ] {
            assert!(open.contains(&p), "{p} must stay open");
        }
    }

    #[test]
    fn soulseek_and_usenet_need_the_switch_and_requests_a_service() {
        for (path, _) in crate::route_table() {
            if ["slskd", "usenet", "wanted", "quarantine", "acoustid"]
                .iter()
                .any(|w| path.contains(w))
            {
                assert_eq!(needs(path), Some(Needs::Switch), "{path}");
            }
            if path.starts_with("/music/requests") || path.starts_with("/music-requests") {
                assert_eq!(needs(path), Some(Needs::Service), "{path}");
            }
        }
    }
}
