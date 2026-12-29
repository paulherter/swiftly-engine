//! The top of the library as Jellyfin shows it: the root folder ("Media Folders"), the views below
//! it (the libraries, "Collections" and "Playlists") and the way from an item up to the root.

use axum::Json;
use axum::extract::{Path, State};
use engine_core::Session;
use engine_domain::{EngineError, Id, ItemKind, ItemQuery};
use swiftly_proto::item::{BaseItemDto, QueryResult};

use crate::ci::PId;
use crate::dto;
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

type ApiResult<T> = Result<T, ApiError>;

pub async fn views(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let live = a.query.bool("includeexternalcontent") != Some(false);
    page(&st, a.session, live, 0, None).await
}

pub async fn views_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    let live = a.query.bool("includeexternalcontent") != Some(false);
    page(&st, a.session, live, 0, None).await
}

/// The person's views as a list answer (`/UserViews`, and `/Items` at the root); `live`: with Live TV.
pub(crate) async fn page(
    st: &AppState,
    s: Session,
    live: bool,
    start: u32,
    limit: Option<u32>,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    let items = blocking(&st.core, move |c| all(c, &s, live)).await?;
    Ok(Json(QueryResult {
        total_record_count: items.len() as i64,
        start_index: Some(i64::from(start)),
        items: items
            .into_iter()
            .skip(start as usize)
            .take(limit.map_or(usize::MAX, |n| n as usize))
            .collect(),
    }))
}

/// The libraries, then "Live TV", "Collections" and "Playlists" when the person has any, like Jellyfin.
fn all(c: &engine_core::Core, s: &Session, live: bool) -> engine_domain::Result<Vec<BaseItemDto>> {
    let server = c.config().server_id;
    let mut items: Vec<BaseItemDto> = c
        .views(s)?
        .iter()
        .filter_map(|l| dto::view_dto(server, l))
        .collect();
    if live {
        items.extend(crate::livetv::view(c, s)?);
    }
    let sets = c.items(
        s,
        ItemQuery {
            kinds: vec![ItemKind::Collection],
            recursive: true,
            limit: 1,
            ..ItemQuery::default()
        },
    )?;
    if !sets.items.is_empty() {
        items.extend(dto::collections_view_dto(server));
    }
    if !c.playlists(s).unwrap_or_default().is_empty() {
        items.extend(dto::playlists_view_dto(server));
    }
    Ok(items)
}

/// The root folder, a library or one of the made-up views as an item; `None` for other ids.
pub(crate) fn view_item(
    c: &engine_core::Core,
    s: &Session,
    id: Id,
) -> engine_domain::Result<Option<BaseItemDto>> {
    let server = c.config().server_id;
    if id == dto::root_id() {
        return Ok(dto::root_dto(server));
    }
    if id == dto::collections_view_id() {
        return Ok(dto::collections_view_dto(server));
    }
    if id == dto::live_tv_view_id() {
        return crate::livetv::view(c, s);
    }
    if id == dto::playlists_view_id() {
        return Ok(dto::playlists_view_dto(server));
    }
    Ok(c.views(s)?
        .iter()
        .find(|l| l.id == id)
        .and_then(|l| dto::view_dto(server, l)))
}

/// `GET /Items/Root`.
pub async fn root(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(a.query.id("userid")?).await?;
    root_answer(&st)
}

/// `GET /Users/{id}/Items/Root`.
pub async fn root_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<BaseItemDto>> {
    a.check_user(Some(uid)).await?;
    root_answer(&st)
}

fn root_answer(st: &AppState) -> ApiResult<Json<BaseItemDto>> {
    dto::root_dto(st.core.config().server_id)
        .map(Json)
        .ok_or_else(|| EngineError::NotFound.into())
}

/// `GET /Items/{id}/Ancestors`: the parents of an item from the nearest up (season, series), then
/// its library and the root folder. 404 when the person may not see the item.
pub async fn ancestors(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let server = c.config().server_id;
        let mut out = Vec::new();
        if id == dto::root_id() {
            return Ok(out);
        }
        if view_item(c, &s, id)?.is_none() {
            if c.playlist(&s, id).is_ok() {
                out.extend(dto::playlists_view_dto(server));
            } else {
                let item = c.item(&s, id)?;
                let fields = dto::Fields::default();
                let mut parent = item.row.parent_id;
                // Three levels at most (series, season, episode); the bound only stops a loop.
                for _ in 0..16 {
                    let Some(up) = parent.and_then(|p| c.item(&s, p).ok()) else {
                        break;
                    };
                    out.extend(dto::item_dto(server, &up, &fields, false));
                    parent = up.row.parent_id;
                }
                if item.row.kind == ItemKind::Collection {
                    out.extend(dto::collections_view_dto(server));
                } else {
                    out.extend(view_item(c, &s, item.row.library_id)?);
                }
            }
        }
        out.extend(dto::root_dto(server));
        Ok(out)
    })
    .await?;
    Ok(Json(out))
}
