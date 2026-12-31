//! The wide picture for the head of an artist's page, from the Lidarr the admin connected. An artist of the library is
//! asked for by their item, one who is not here by their MusicBrainz id. Whoever may open the page may see it. 204: there
//! is none, or it cannot be had right now; the page keeps the head it has.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use engine_domain::music_requests::ArtistWideSource;
use engine_domain::{Id, Provider};

use crate::error::ApiError;
use crate::extract::{Authed, V1Path};
use crate::music_requests::{MbidPath, Svc, actor, blk, mbid_of, svc};
use crate::{Entry, V1State, blocking, music_api};

type Source = Option<Extension<Arc<dyn ArtistWideSource>>>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/music/artists/{id}/wide", &["GET"], get(here)),
        ("/music-requests/artists/{mbid}/wide", &["GET"], get(away)),
    ]
}

async fn answer(src: Source, mbid: Option<String>) -> Response {
    if let (Some(Extension(src)), Some(mbid)) = (src, mbid)
        && let Ok(Some(img)) = src.wide(mbid).await
    {
        return music_api::picture(img);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// `GET /music/artists/{id}/wide`: 404 when the person does not see the artist.
async fn here(
    State(st): State<V1State>,
    a: Authed,
    src: Source,
    V1Path(id): V1Path<Id>,
) -> Result<Response, ApiError> {
    let s = a.session;
    let mbid = blocking(&st.core, move |c| {
        // A guest has only a name.
        let Ok(id) = music_api::artist_or_name(c, &s, id)? else {
            return Ok(None);
        };
        Ok(music_api::mbid_of(
            &c.item(&s, id)?,
            Provider::MusicBrainzArtist,
        ))
    })
    .await?;
    Ok(answer(src, mbid).await)
}

/// `GET /music-requests/artists/{mbid}/wide`: for everybody who may request.
async fn away(
    a: Authed,
    s: Svc,
    src: Source,
    V1Path(MbidPath(id)): V1Path<MbidPath>,
) -> Result<Response, ApiError> {
    let (s, who) = (svc(s)?, actor(&a));
    blk(&s, move |s| s.may_search(&who)).await?;
    let id = mbid_of(&id)?;
    Ok(answer(src, Some(id)).await)
}
