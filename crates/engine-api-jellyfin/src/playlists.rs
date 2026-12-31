//! Jellyfin `Playlists` routes (PL-1), answered the way Jellyfin 10.11 does: create returns
//! `{Id}`, add/move/remove/update answer 204, items carry `PlaylistItemId` (the entry id that
//! move and remove name). A playlist is private to its owner: anyone else gets 404.
//! `playlist_items_page` and `playlists_page` serve `Items` under a playlist and the playlists view.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use engine_domain::{Id, PlaylistMedia};
use serde_json::{Value, json};
use swiftly_proto::item::{BaseItemDto, QueryResult};

use crate::ci::PId;
use crate::dto::{self, Fields};
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/playlists", &["POST"], post(create)),
        ("/playlists/{id}", &["GET", "POST"], get(show).post(update)),
        (
            "/playlists/{id}/items",
            &["GET", "POST", "DELETE"],
            get(items).post(add).delete(remove),
        ),
        (
            "/playlists/{id}/items/{itemid}/move/{newindex}",
            &["POST"],
            post(move_item),
        ),
        ("/playlists/{id}/users", &["GET"], get(users)),
    ]
}

fn ci_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn body_json(body: &Bytes) -> ApiResult<Value> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(body).map_err(|_| bad_request("body is not JSON"))
}

fn ids_of(v: &Value) -> ApiResult<Vec<Id>> {
    match v {
        Value::Array(a) => a
            .iter()
            .map(|x| {
                x.as_str()
                    .and_then(|s| Id::from_hex(s).ok())
                    .ok_or_else(|| bad_request("invalid Ids"))
            })
            .collect(),
        _ => Ok(Vec::new()),
    }
}

/// `POST /Playlists`: name, ids and media type from the query (old clients) or the body.
async fn create(State(st): State<AppState>, mut a: Authed, body: Bytes) -> ApiResult<Json<Value>> {
    let b = body_json(&body)?;
    let name = a
        .query
        .get("name")
        .map(str::to_owned)
        .or_else(|| {
            ci_get(&b, "name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let mut ids = a.query.ids("ids")?;
    if ids.is_empty()
        && let Some(v) = ci_get(&b, "ids")
    {
        ids = ids_of(v)?;
    }
    let named = a.query.id("userid")?.or_else(|| {
        ci_get(&b, "userid")
            .and_then(Value::as_str)
            .and_then(|s| Id::from_hex(s).ok())
    });
    a.check_user(named).await?;
    let media = a
        .query
        .get("mediatype")
        .map(str::to_owned)
        .or_else(|| {
            ci_get(&b, "mediatype")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .and_then(|m| PlaylistMedia::parse(&m));
    let s = a.session;
    let p = blocking(&st.core, move |c| c.create_playlist(&s, &name, media, &ids)).await?;
    Ok(Json(json!({ "Id": p.id })))
}

/// `GET /Playlists/{id}`: the item ids (visible ones), no shares (owner only).
async fn show(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let pairs = blocking(&st.core, move |c| c.playlist_item_ids(&s, id)).await?;
    let ids: Vec<Id> = pairs.into_iter().map(|(_, item)| item).collect();
    Ok(Json(
        json!({ "OpenAccess": false, "Shares": [], "ItemIds": ids }),
    ))
}

/// `POST /Playlists/{id}`: rename (a `Users` or `IsPublic` change is not offered: private lists).
async fn update(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let b = body_json(&body)?;
    let name = ci_get(&b, "name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let s = a.session;
    blocking(&st.core, move |c| {
        c.playlist(&s, id)?;
        if let Some(n) = name {
            c.rename_playlist(&s, id, &n)?;
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /Playlists/{id}/Users`: nobody else (private lists).
async fn users(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    blocking(&st.core, move |c| c.playlist(&s, id).map(|_| ())).await?;
    Ok(Json(json!([])))
}

/// `GET /Playlists/{id}/Items`.
async fn items(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    playlist_items_page(&st, a, id).await
}

/// `POST /Playlists/{id}/Items?ids=..&position=..`.
async fn add(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<StatusCode> {
    a.check_user(a.query.id("userid")?).await?;
    let ids = a.query.ids("ids")?;
    let position = a
        .query
        .get("position")
        .map(|p| {
            p.parse::<i64>()
                .map_err(|_| bad_request("invalid position"))
        })
        .transpose()?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.add_to_playlist(&s, id, &ids, position).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /Playlists/{id}/Items?entryIds=..`.
async fn remove(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let entries = a.query.ids("entryids")?;
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remove_from_playlist(&s, id, &entries).map(|_| ())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /Playlists/{id}/Items/{entryId}/Move/{newIndex}`.
async fn move_item(
    State(st): State<AppState>,
    Path((PId(id), PId(entry), index)): Path<(PId, PId, i64)>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.move_playlist_entry(&s, id, entry, index)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The items of a playlist as `QueryResult` (`StartIndex`, `Limit`, `Fields`).
pub(crate) async fn playlist_items_page(
    st: &AppState,
    a: Authed,
    id: Id,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let start = a.query.u32("startindex")?.unwrap_or(0);
    let limit = a.query.u32("limit")?.unwrap_or(u32::MAX);
    let fields = Fields::parse(
        &a.query.list("fields"),
        &a.session.user.policy,
        a.session.is_admin(),
    );
    let s = a.session;
    // The songs say what file they are when the app asks, as in every other list.
    let sources = fields.media_sources || fields.media_streams || fields.path || fields.trickplay;
    let page = blocking(&st.core, move |c| {
        let mut page = c.playlist_items(&s, id, start, limit)?;
        if sources {
            c.load_sources(&s, page.items.iter_mut().map(|i| &mut i.view))?;
        }
        Ok(page)
    })
    .await?;
    let server = st.core.config().server_id;
    let items: Vec<BaseItemDto> = page
        .items
        .iter()
        .filter_map(|i| {
            let mut d = dto::item_dto(server, &i.view, &fields, false)?;
            d.playlist_item_id = Some(i.entry.to_string());
            Some(d)
        })
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: page.total.map_or(0, |t| t as i64),
        start_index: Some(i64::from(start)),
    }))
}

/// The caller's playlists as `Playlist` items (name filter, A to Z, `StartIndex`, `Limit`).
pub(crate) async fn playlists_page(
    st: &AppState,
    a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let start = a.query.u32("startindex")?.unwrap_or(0) as usize;
    let limit = a.query.u32("limit")?.map_or(usize::MAX, |l| l as usize);
    let term = a
        .query
        .get("searchterm")
        .filter(|t| !t.is_empty())
        .map(engine_domain::search_text::TitleSearch::new);
    let sorted = !a.query.list("sortby").is_empty();
    let desc = a
        .query
        .list("sortorder")
        .first()
        .is_some_and(|o| o.eq_ignore_ascii_case("descending"));
    let media = a.query.list("mediatypes");
    let s = a.session;
    let mut all = blocking(&st.core, move |c| c.playlists(&s)).await?;
    // A music app asks for `MediaTypes=Audio`: no playlist of films there.
    if !media.is_empty() {
        all.retain(|p| {
            let own = match p.media {
                engine_domain::PlaylistMedia::Audio => "audio",
                engine_domain::PlaylistMedia::Video => "video",
            };
            media.iter().any(|m| m.eq_ignore_ascii_case(own))
        });
    }
    if let Some(t) = &term {
        let mut near: Vec<(u32, _)> = all
            .into_iter()
            .filter_map(|p| Some((t.name(&p.name, false)?, p)))
            .collect();
        if !sorted {
            near.sort_by_key(|(n, _)| *n);
        }
        all = near.into_iter().map(|(_, p)| p).collect();
    }
    if desc {
        all.reverse();
    }
    let total = all.len() as i64;
    let server = st.core.config().server_id;
    let items = all
        .iter()
        .skip(start)
        .take(limit)
        .filter_map(|p| dto::playlist_dto(server, p))
        .collect();
    Ok(Json(QueryResult {
        items,
        total_record_count: total,
        start_index: Some(start as i64),
    }))
}

/// True when the caller owns a playlist with this id (decides how `Items?ParentId=` is answered).
pub(crate) async fn is_playlist(st: &AppState, a: &Authed, id: Id) -> bool {
    let s = a.session.clone();
    blocking(&st.core, move |c| c.playlist(&s, id).map(|_| ()))
        .await
        .is_ok()
}
