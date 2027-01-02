//! Playlists over v1 (PL-1): list, get (paged items), create, rename, delete, add, move, remove.
//! Every call is the signed-in person's own; a stranger's playlist answers 404.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use engine_core::list_rule::ListRule;
use engine_domain::{EngineError, Id, Playlist, PlaylistMedia};
use serde::{Deserialize, Serialize};
use swiftly_proto::v1 as w;

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking, map};

const MAX_PAGE: u32 = 500;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(1024 * 1024);
    vec![
        (
            "/playlists",
            &["GET", "POST"],
            get(list).post(create).layer(small),
        ),
        (
            "/playlists/{id}",
            &["GET", "PATCH", "DELETE"],
            get(show).patch(rename).delete(remove).layer(small),
        ),
        ("/playlists/{id}/items", &["POST"], post(add).layer(small)),
        (
            "/playlists/{id}/items/remove",
            &["POST"],
            post(remove_entries).layer(small),
        ),
        (
            "/playlists/{id}/items/{entry}/move",
            &["POST"],
            post(move_entry).layer(small),
        ),
    ]
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistOut {
    id: Id,
    name: String,
    /// `audio` or `video`.
    media: &'static str,
    item_count: u32,
    created_at: i64,
    updated_at: i64,
    /// It fills itself by a rule; its titles cannot be added, moved or taken out.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    auto: bool,
}

fn out(p: &Playlist) -> PlaylistOut {
    PlaylistOut {
        id: p.id,
        name: p.name.clone(),
        media: match p.media {
            PlaylistMedia::Audio => "audio",
            PlaylistMedia::Video => "video",
        },
        item_count: p.entry_count,
        created_at: p.created_at,
        updated_at: p.updated_at,
        auto: p.rule.is_some(),
    }
}

fn invalid(msg: &str) -> ApiError {
    ApiError(EngineError::invalid("request", msg))
}

#[derive(Serialize)]
struct List {
    playlists: Vec<PlaylistOut>,
}

async fn list(State(st): State<V1State>, a: Authed) -> Result<Json<List>, ApiError> {
    let s = a.session;
    let all = blocking(&st.core, move |c| c.playlists(&s)).await?;
    Ok(Json(List {
        playlists: all.iter().map(out).collect(),
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    name: String,
    /// `audio` or `video`; left out = decided by the first item.
    media: Option<String>,
    #[serde(default)]
    item_ids: Vec<Id>,
    /// What fills the list from now on, in place of `itemIds`.
    rule: Option<ListRule>,
}

async fn create(
    State(st): State<V1State>,
    a: Authed,
    V1Json(b): V1Json<CreateBody>,
) -> Result<(StatusCode, Json<PlaylistOut>), ApiError> {
    let media = match b.media.as_deref() {
        None => None,
        Some(m) => Some(PlaylistMedia::parse(m).ok_or_else(|| invalid("media is audio or video"))?),
    };
    let s = a.session;
    if let Some(rule) = b.rule {
        if !b.item_ids.is_empty() || media == Some(PlaylistMedia::Audio) {
            return Err(invalid("rule stands alone, for films and episodes"));
        }
        let p = blocking(&st.core, move |c| {
            c.create_rule_playlist(&s, &b.name, &rule)
        })
        .await?;
        return Ok((StatusCode::CREATED, Json(out(&p))));
    }
    let p = blocking(&st.core, move |c| {
        c.create_playlist(&s, &b.name, media, &b.item_ids)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(out(&p))))
}

#[derive(Deserialize)]
struct PageParams {
    cursor: Option<String>,
    limit: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    /// Names this place in the playlist (move and remove use it); the same item may appear twice.
    entry_id: Id,
    item: w::Item,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    playlist: PlaylistOut,
    items: Vec<Row>,
    next_cursor: Option<String>,
    /// Items the person can see right now (entries of missing or hidden items are not counted).
    total: u64,
}

async fn show(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Query(p): V1Query<PageParams>,
) -> Result<Json<Shown>, ApiError> {
    let start = match p.cursor.as_deref() {
        None | Some("") => 0,
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| invalid("cursor is not valid"))?,
    };
    let limit = p.limit.unwrap_or(100).clamp(1, MAX_PAGE);
    let s = a.session;
    let (pl, page) = blocking(&st.core, move |c| {
        Ok((c.playlist(&s, id)?, c.playlist_items(&s, id, start, limit)?))
    })
    .await?;
    let total = page.total.unwrap_or(0);
    let got = u32::try_from(page.items.len()).unwrap_or(u32::MAX);
    let next = start.saturating_add(got);
    Ok(Json(Shown {
        playlist: out(&pl),
        items: page
            .items
            .iter()
            .map(|i| Row {
                entry_id: i.entry,
                item: map::item_view(&i.view),
            })
            .collect(),
        next_cursor: (got > 0 && u64::from(next) < total).then(|| format!("o{next}")),
        total,
    }))
}

#[derive(Deserialize)]
struct RenameBody {
    name: String,
}

async fn rename(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<RenameBody>,
) -> Result<Json<PlaylistOut>, ApiError> {
    let s = a.session;
    let p = blocking(&st.core, move |c| c.rename_playlist(&s, id, &b.name)).await?;
    Ok(Json(out(&p)))
}

async fn remove(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_playlist(&s, id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddBody {
    item_ids: Vec<Id>,
    /// Where the items go (0 = front); left out = the end.
    position: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Added {
    entry_ids: Vec<Id>,
}

async fn add(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<AddBody>,
) -> Result<Json<Added>, ApiError> {
    let s = a.session;
    let entry_ids = blocking(&st.core, move |c| {
        c.add_to_playlist(&s, id, &b.item_ids, b.position)
    })
    .await?;
    Ok(Json(Added { entry_ids }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveBody {
    entry_ids: Vec<Id>,
}

async fn remove_entries(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<RemoveBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remove_from_playlist(&s, id, &b.entry_ids).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct EntryPath {
    id: Id,
    entry: Id,
}

#[derive(Deserialize)]
struct MoveBody {
    /// The place the entry ends at, counted over the items the person sees (0 = first).
    index: i64,
}

async fn move_entry(
    State(st): State<V1State>,
    a: Authed,
    V1Path(p): V1Path<EntryPath>,
    V1Json(b): V1Json<MoveBody>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.move_playlist_entry(&s, p.id, p.entry, b.index)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
