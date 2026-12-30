//! Fixing a title by hand (IDENT-1, administrators only): search the provider for the right
//! title and re-match (`POST /admin/items/{id}/identify/search`, `POST /admin/items/{id}/identify`),
//! edit fields (`PATCH /admin/items/{id}`) and pick a provider picture
//! (`GET|POST /admin/items/{id}/remote-images`). Everything else is the core's work.

use axum::Json;
use axum::extract::Path;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use engine_core::identity::{EditPerson, EpisodeBatchEdit, ItemEdit, ListChange};
use engine_domain::{EngineError, Id, Provider};
use serde::Deserialize;
use swiftly_proto::v1 as w;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking};

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/admin/items/{id}", &["PATCH"], patch(edit).layer(small)),
        (
            "/admin/items/{id}/episodes",
            &["PATCH"],
            patch(edit_episodes).layer(small),
        ),
        (
            "/admin/items/{id}/identify/search",
            &["POST"],
            post(search).layer(small),
        ),
        (
            "/admin/items/{id}/identify",
            &["POST"],
            post(apply).layer(small),
        ),
        (
            "/admin/items/{id}/remote-images",
            &["GET", "POST"],
            get(images).post(set_image).layer(small),
        ),
        // Own pictures: the body is the raw file (JPEG, PNG, GIF or WebP, 20 MB at most).
        (
            "/admin/items/{id}/images/{kind}",
            &["PUT", "DELETE"],
            put(upload_image)
                .layer(axum::extract::DefaultBodyLimit::max(21 * 1024 * 1024))
                .delete(delete_image),
        ),
        (
            "/admin/items/{id}/images/{kind}/{index}",
            &["PUT", "DELETE"],
            put(upload_image_indexed)
                .layer(axum::extract::DefaultBodyLimit::max(21 * 1024 * 1024))
                .delete(delete_image_indexed),
        ),
        ("/admin/items/{id}/edit", &["GET"], get(edit_state)),
        (
            "/admin/items/{id}/refresh",
            &["POST"],
            post(refresh).layer(small),
        ),
        (
            "/admin/libraries/{id}",
            &["PATCH", "DELETE"],
            patch(rename_library).delete(remove_library).layer(small),
        ),
        (
            "/admin/libraries/{id}/options",
            &["GET", "PUT"],
            get(library_options).put(set_library_options).layer(small),
        ),
        (
            "/admin/libraries/{id}/save-nfo",
            &["PUT"],
            put(save_nfo).layer(small),
        ),
        (
            "/admin/libraries/{id}/missing",
            &["GET", "DELETE"],
            get(missing_titles).delete(remove_missing),
        ),
    ]
}

async fn search(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::IdentifySearchRequest>,
) -> Result<Json<w::IdentifyCandidates>, ApiError> {
    let s = a.session;
    let hits = blocking(&st.core, move |c| {
        c.identify_search(&s, id, b.name.as_deref(), b.year)
    })
    .await?;
    Ok(Json(w::IdentifyCandidates {
        candidates: hits
            .into_iter()
            .map(|h| w::IdentifyCandidate {
                provider: h.provider.as_str().to_owned(),
                id: h.external_id,
                title: h.title,
                year: h.year,
                overview: h.overview,
                kind: h.kind,
            })
            .collect(),
    }))
}

async fn apply(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::IdentifyRequest>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    if !b.provider.as_deref().is_none_or(|p| {
        p.eq_ignore_ascii_case("tmdb") || p.to_ascii_lowercase().starts_with("musicbrainz")
    }) {
        return Err(EngineError::invalid("provider", "only tmdb or musicbrainz").into());
    }
    blocking(&st.core, move |c| {
        c.identify_apply(&s, id, Provider::Tmdb, &b.id)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn edit(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(mut b): V1Json<w::ItemEditRequest>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        let tracks = b.tracks.take();
        let edit = ItemEdit {
            title: b.title,
            sort_title: b.sort_title,
            year: b.year,
            overview: b.overview,
            genres: b.genres,
            rating: b.community_rating,
            studios: b.studios,
            tags: b.tags,
            official_rating: b.official_rating,
            people: b.people.map(|p| {
                p.into_iter()
                    .map(|l| EditPerson {
                        name: l.name,
                        kind: l.kind,
                        role: l.role,
                    })
                    .collect()
            }),
            locked: b.locked_fields,
            album_artist: b.album_artist,
            disc: b.disc,
            number: b.track_number,
            track_artist: b.track_artist,
        };
        match tracks {
            Some(t) => c
                .edit_album_with_tracks(
                    &s,
                    id,
                    edit,
                    t.into_iter()
                        .map(|t| {
                            (
                                t.id,
                                ItemEdit {
                                    title: t.title,
                                    disc: t.disc,
                                    number: t.track_number,
                                    track_artist: t.track_artist,
                                    ..ItemEdit::default()
                                },
                            )
                        })
                        .collect(),
                )
                .map(|_| ()),
            None => c.edit_item(&s, id, edit, false).map(|_| ()),
        }
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// One shared change for several episodes of a season or series, in one transaction.
async fn edit_episodes(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::EpisodeBatchRequest>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let list = |c: Option<w::ListChangeRequest>| {
        c.map(|c| ListChange {
            add: c.add,
            remove: c.remove,
        })
    };
    let edit = EpisodeBatchEdit {
        genres: list(b.genres),
        studios: list(b.studios),
        tags: list(b.tags),
        official_rating: b.official_rating,
        rating: b.community_rating,
        lock: b.lock_fields,
        unlock: b.unlock_fields,
    };
    let ids = b.ids;
    blocking(&st.core, move |c| {
        c.edit_episodes(&s, id, ids, edit).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImagesParams {
    kind: Option<String>,
}

async fn images(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<ImagesParams>,
) -> Result<Json<w::RemoteImageList>, ApiError> {
    let s = a.session;
    let kind = p.kind.unwrap_or_default();
    let list = blocking(&st.core, move |c| c.remote_images_of(&s, id, &kind)).await?;
    Ok(Json(w::RemoteImageList {
        images: list
            .into_iter()
            .map(|i| w::RemoteImageOffer {
                kind: i.kind,
                url: i.url,
                thumb_url: i.thumb_url,
                width: i.width,
                height: i.height,
                language: i.language,
                rating: i.rating,
                votes: i.votes,
            })
            .collect(),
    }))
}

async fn set_image(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::SetRemoteImageRequest>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.set_item_image(&s, id, &b.kind, &b.url)).await?;
    Ok(StatusCode::NO_CONTENT)
}

type KindPath = Path<(String, String)>; // lint-security: allow SEC-26 the kind is checked by the core

async fn put_image(
    st: V1State,
    a: Authed,
    id: Id,
    kind: String,
    index: Option<u32>,
    req: axum::extract::Request,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let (s2, core) = (s.clone(), st.core.clone());
    blocking(&core, move |c| c.check_image_admin(&s2, id)).await?;
    let body = axum::body::to_bytes(req.into_body(), 21 * 1024 * 1024)
        .await
        .map_err(|_| EngineError::invalid("body", "too large or broken"))?;
    blocking(&st.core, move |c| {
        c.upload_item_image(&s, id, &kind, index, &body)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn upload_image(
    State(st): State<V1State>,
    a: Authed,
    Path((id, kind)): KindPath,
    req: axum::extract::Request,
) -> Result<StatusCode, ApiError> {
    let id = id.parse::<Id>().map_err(|_| EngineError::NotFound)?;
    put_image(st, a, id, kind, None, req).await
}

async fn upload_image_indexed(
    State(st): State<V1State>,
    a: Authed,
    Path((id, kind, index)): Path<(String, String, u32)>, // lint-security: allow SEC-26 parsed as an id, kind checked by the core
    req: axum::extract::Request,
) -> Result<StatusCode, ApiError> {
    let id = id.parse::<Id>().map_err(|_| EngineError::NotFound)?;
    put_image(st, a, id, kind, Some(index), req).await
}

async fn remove_image(
    st: V1State,
    a: Authed,
    id: String,
    kind: String,
    index: u32,
) -> Result<StatusCode, ApiError> {
    let id = id.parse::<Id>().map_err(|_| EngineError::NotFound)?;
    let s = a.session;
    blocking(&st.core, move |c| c.delete_item_image(&s, id, &kind, index)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_image(
    State(st): State<V1State>,
    a: Authed,
    Path((id, kind)): KindPath,
) -> Result<StatusCode, ApiError> {
    remove_image(st, a, id, kind, 0).await
}

async fn delete_image_indexed(
    State(st): State<V1State>,
    a: Authed,
    Path((id, kind, index)): Path<(String, String, u32)>, // lint-security: allow SEC-26 parsed as an id, kind checked by the core
) -> Result<StatusCode, ApiError> {
    remove_image(st, a, id, kind, index).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveNfo {
    enabled: bool,
}

/// `PUT /admin/libraries/{id}/save-nfo` `{"enabled": bool}`: write an NFO next to the media file
/// after a metadata edit, for this library (default off).
async fn save_nfo(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<SaveNfo>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.set_library_save_nfo(&s, id, b.enabled)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /admin/items/{id}/edit`: genres, studios, tags, cast and the locked fields.
async fn edit_state(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::ItemEditState>, ApiError> {
    let s = a.session;
    let d = blocking(&st.core, move |c| c.edit_details(&s, id)).await?;
    Ok(Json(w::ItemEditState {
        genres: d.genres,
        studios: d.studios,
        tags: d.tags,
        people: d
            .people
            .into_iter()
            .map(|p| w::EditPersonLine {
                name: p.name,
                kind: p.kind,
                role: p.role,
            })
            .collect(),
        locked_fields: d.locked,
    }))
}

/// `POST /admin/items/{id}/refresh` `{"replaceImages": bool}`: files are read again, metadata
/// is fetched again; fields locked by hand stay. 204 when it is queued.
async fn refresh(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::ItemRefreshRequest>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    let folders = blocking(&st.core, move |c| c.refresh_item(&s, id, b.replace_images)).await?;
    if !folders.is_empty() {
        st.scan.trigger_paths(folders);
    }
    Ok(StatusCode::NO_CONTENT)
}

fn options_view(l: &engine_domain::Library) -> w::LibraryOptionsView {
    w::LibraryOptionsView {
        language: l.language.clone(),
        country: l.country.clone(),
        nfo_read: l.options.nfo_read,
        nfo_write: l.options.nfo_write,
        chapter_images: l.options.chapter_images,
        trickplay: l.options.trickplay,
        intro_detection: l.options.intro_detection,
        watch: l.options.watch,
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LibraryBody {
    /// 1 to 128 characters, not the name of another library.
    name: String,
}

/// `PATCH /admin/libraries/{id}`: what the library is called; everything else stays.
async fn rename_library(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<LibraryBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let s = a.session;
    let name = blocking(&st.core, move |c| c.rename_library(&s, id, &b.name)).await?;
    Ok(Json(serde_json::json!({ "name": name })))
}

/// `DELETE /admin/libraries/{id}`: the library and its titles go, never a file. Its folders do not come back by themselves.
async fn remove_library(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.remove_library(&s, id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn library_options(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::LibraryOptionsView>, ApiError> {
    let s = a.session;
    let l = blocking(&st.core, move |c| c.library_settings(&s, id)).await?;
    Ok(Json(options_view(&l)))
}

async fn set_library_options(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<w::LibraryOptionsPatch>,
) -> Result<Json<w::LibraryOptionsView>, ApiError> {
    let s = a.session;
    let l = blocking(&st.core, move |c| {
        c.set_library_options(
            &s,
            id,
            engine_core::media_edit::LibraryOptionsPatch {
                language: b.language,
                country: b.country,
                nfo_read: b.nfo_read,
                nfo_write: b.nfo_write,
                chapter_images: b.chapter_images,
                trickplay: b.trickplay,
                intro_detection: b.intro_detection,
                watch: b.watch,
            },
        )
    })
    .await?;
    Ok(Json(options_view(&l)))
}

#[derive(Deserialize)]
struct MissingPage {
    offset: Option<u32>,
    limit: Option<u32>,
}

/// `GET /admin/libraries/{id}/missing`: the titles whose files are gone, latest first. `stamp`
/// stands for the whole list and is what a removal sends back.
async fn missing_titles(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(q): V1Query<MissingPage>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let s = a.session;
    let list = blocking(&st.core, move |c| {
        c.missing_titles(&s, id, q.offset.unwrap_or(0), q.limit.unwrap_or(50))
    })
    .await?;
    let titles: Vec<serde_json::Value> = list
        .titles
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "kind": t.kind.as_str(),
                "title": t.title,
                "year": t.year,
                "within": t.within,
                "missingSince": t.missing_since,
                "parts": t.parts,
                "edited": t.edited,
                "collected": t.collected,
            })
        })
        .collect();
    Ok(Json(serde_json::json!({
        "total": list.total,
        "stamp": list.stamp,
        "titles": titles,
    })))
}

#[derive(Deserialize)]
struct SeenList {
    stamp: String,
}

/// `DELETE /admin/libraries/{id}/missing?stamp=`: removes the entries of exactly that list, never
/// a file. 409 `missing_changed` when it is another list by now, 409 `scan_running` while the
/// library is read, 503 `offline` while one of its folders is not there or empty.
async fn remove_missing(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(q): V1Query<SeenList>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let s = a.session;
    let scan = std::sync::Arc::clone(&st.scan);
    let removed = blocking(&st.core, move |c| {
        c.remove_missing(&s, id, &q.stamp, |root| scan.holds_media(root))
    })
    .await?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}
