//! Requests ("Anfragen"), discover and Arr admin routes (M7). Thin mapping over
//! `engine_requests::Requests`; every rule (rights, IDOR, quota) lives there, not here.

use axum::Json;
use std::sync::Arc;

use axum::extract::{Extension, State};
use engine_api_seerr::{Upstream, own_parts};
use engine_core::requests_switch::RequestBackend;
use engine_domain::requests::{
    ArrKind, Request, RequestFilter, RequestKind, RequestRights, RequestState,
};
use engine_domain::{EngineError, Id};
use engine_requests::discover::PictureSize;
use engine_requests::{Actor, ArrInput, NewRequest, Requests};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::V1State;

/// Every id a user is known by (a SQLite read, so off the async threads).
async fn user_ids_of(core: &engine_core::Core, user: Id) -> Result<Vec<Id>, ApiError> {
    crate::blocking(core, move |c| Ok(c.user_ids(user))).await
}
use crate::error::ApiError;
use crate::error_numbers::of_service;
use crate::extract::{Authed, V1Json, V1Path, V1Query};

type Svc = Extension<Requests>;
/// The Seerr link, present while a Seerr is connected and its proxy is on.
type Seerr = Option<Extension<Arc<Upstream>>>;

/// Who answers: the core decides from the sources, never the route.
pub(crate) async fn backend(st: &V1State, svc: &Requests, proxy: bool) -> RequestBackend {
    let own = own_parts(svc);
    crate::blocking(&st.core, move |c| {
        Ok(c.request_sources(proxy, own).backend())
    })
    .await
    .unwrap_or(RequestBackend::BuiltIn)
}

/// Is there somebody connected who could delete a title?
pub(crate) async fn own_deletes(svc: &Requests) -> bool {
    blk(svc, |s| Ok(s.deletes_titles())).await.unwrap_or(false)
}

fn seerr_down() -> ApiError {
    ApiError(EngineError::External {
        provider: "seerr".into(),
    })
}
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn actor(a: &Authed) -> Actor {
    Actor {
        id: a.session.user.id,
        admin: a.session.user.policy.is_administrator && !a.session.device.pin_login,
    }
}

async fn blk<T: Send + 'static>(
    svc: &Requests,
    f: impl FnOnce(&Requests) -> engine_domain::Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    let svc = svc.clone();
    tokio::task::spawn_blocking(move || f(&svc))
        .await
        .map_err(|_| ApiError(EngineError::Io("task failed".into())))?
        .map_err(ApiError)
}

fn ok<T: serde::Serialize>(v: &T) -> Out {
    Ok(Json(
        serde_json::to_value(v).map_err(|e| ApiError(EngineError::Io(e.to_string())))?,
    ))
}

pub fn request_json(r: &Request) -> Value {
    json!({
        "id": r.id.to_string(),
        "kind": r.kind,
        "state": r.state,
        "title": r.title,
        "year": r.year,
        "poster": r.poster,
        "is4k": r.is_4k,
        "tmdbId": r.tmdb_id,
        "tvdbId": r.tvdb_id,
        "userId": r.user_id.to_string(),
        "approvedBy": r.approved_by.map(|i| i.to_string()),
        "progress": r.progress,
        "error": r.error,
        "profileId": r.profile_id,
        "rootFolder": r.root_folder,
        "tags": r.tags,
        "seriesType": r.series_type,
        "languageProfileId": r.language_profile_id,
        "createdAt": r.created_at,
        "updatedAt": r.updated_at,
        "seasons": r.seasons.iter().map(|s| json!({"season": s.season, "state": s.state, "episodes": s.episodes})).collect::<Vec<_>>(),
    })
}

/// [`request_json`] of every row, with `notOut` for what is not out yet and `userName` for who manages the requests. Reads the database, so it runs off
/// the async threads.
fn named_json(svc: &Requests, who: &Actor, rows: &[Request]) -> Vec<Value> {
    let names = svc.names(who, rows);
    let more = svc.completed(rows).into_iter().zip(svc.searched_at(rows));
    rows.iter()
        .zip(svc.ahead(rows))
        .zip(more)
        .map(|((r, ahead), (completed, searched))| {
            let mut v = request_json(r);
            if completed {
                v["completed"] = json!(true);
            }
            if let Some(at) = searched {
                v["searchedAt"] = json!(at);
            }
            if let Some(out) = ahead.whole {
                v["notOut"] = json!(out);
            }
            for (s, row) in r
                .seasons
                .iter()
                .zip(v["seasons"].as_array_mut().into_iter().flatten())
            {
                if let Some(out) = ahead.seasons.get(&s.season) {
                    row["notOut"] = json!(out);
                }
            }
            if let Some(n) = names.get(&r.user_id) {
                v["userName"] = json!(n);
            }
            v
        })
        .collect()
}

/// The answer after a change of one request.
async fn changed(svc: &Requests, who: Actor, r: Request) -> Out {
    let v = blk(svc, move |s| {
        Ok(named_json(s, &who, std::slice::from_ref(&r)).remove(0))
    })
    .await?;
    Ok(Json(v))
}

/// The requests as the caller reads them: [`named_json`] with `hasAvatar` beside a name and with `itemId`, the page of the title in the library: only
/// once it is here, and only for who may open it.
pub(crate) fn requests_json_for(
    core: &engine_core::Core,
    session: &engine_core::Session,
    svc: &Requests,
    who: &Actor,
    rows: &[Request],
) -> Vec<Value> {
    let mut out = named_json(svc, who, rows);
    let mut pictures = std::collections::HashMap::new();
    for (v, r) in out.iter_mut().zip(rows) {
        if v.get("userName").is_some() {
            let has = pictures
                .entry(r.user_id)
                .or_insert_with(|| core.avatar(r.user_id).is_some());
            v["hasAvatar"] = json!(has);
        }
        if let Some(id) = svc
            .library_item(r)
            .filter(|id| core.item_row(session, *id).is_ok())
        {
            v["itemId"] = json!(id.to_string());
        }
        // Its number in Radarr or Sonarr is looked up after the move, and only while the library still lacks the title:
        // with one it certainly arrived here, without one nobody can say when it did.
        if r.arr_id.is_none() && engine_requests::came_from_seerr(r.id) {
            v["imported"] = json!(true);
        }
    }
    out
}

pub(crate) fn request_json_for(
    core: &engine_core::Core,
    session: &engine_core::Session,
    svc: &Requests,
    who: &Actor,
    r: &Request,
) -> Value {
    requests_json_for(core, session, svc, who, std::slice::from_ref(r)).remove(0)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    state: Option<String>,
    mine: Option<bool>,
    limit: Option<u32>,
    offset: Option<u32>,
}

pub async fn list(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Query(q): V1Query<ListQuery>,
) -> Out {
    let who = actor(&a);
    if backend(&st, &svc.0, seerr.is_some()).await == RequestBackend::Seerr {
        let Some(Extension(up)) = seerr else {
            return Err(seerr_down());
        };
        let state = match q.state.as_deref() {
            None | Some("") => None,
            Some(s) => Some(
                s.parse::<RequestState>()
                    .map_err(|m| ApiError(EngineError::invalid("state", m)))?
                    .as_str(),
            ),
        };
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let args = engine_api_seerr::ListArgs {
            state,
            mine: q.mine.unwrap_or(false),
            limit: q.limit.unwrap_or(50),
            offset: q.offset.unwrap_or(0),
        };
        let v = engine_api_seerr::list_requests(&up, &a.session, &ids, args).await?;
        return Ok(Json(v));
    }
    let state = match q.state.as_deref() {
        None | Some("") => None,
        Some(s) => Some(
            s.parse::<RequestState>()
                .map_err(|m| ApiError(EngineError::invalid("state", m)))?,
        ),
    };
    let f = RequestFilter {
        user: q.mine.unwrap_or(false).then_some(who.id),
        state,
        limit: q.limit.unwrap_or(50),
        offset: q.offset.unwrap_or(0),
    };
    svc.0.looked();
    let (core, session) = (st.core.clone(), a.session.clone());
    let rows = blk(&svc.0, move |s| {
        let rows = s.list_within(&who, &session.user.policy, f)?;
        Ok(requests_json_for(&core, &session, s, &who, &rows))
    })
    .await?;
    Ok(Json(json!({"requests": rows})))
}

#[derive(Deserialize)]
pub struct PosterQuery {
    // A TMDB poster path, checked by valid_poster_path before any fetch; never a local file.
    path: String, // lint-security: allow SEC-26
    /// `poster` (none named), `wide`, `person` or `still`: one fixed size each.
    #[serde(default)]
    size: PictureSize,
}

/// A poster through the engine: the browser's CSP allows no third-party picture host.
pub async fn poster(
    a: Authed,
    svc: Svc,
    V1Query(q): V1Query<PosterQuery>,
) -> Result<axum::response::Response, ApiError> {
    use axum::http::{HeaderValue, header};
    let bytes = svc.0.picture(&actor(&a), &q.path, q.size).await?;
    let ctype = if q.path.ends_with(".png") {
        "image/png"
    } else if q.path.ends_with(".webp") {
        "image/webp"
    } else {
        "image/jpeg"
    };
    let mut r = axum::response::Response::new(axum::body::Body::from(bytes));
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    r.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(r)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBody {
    kind: RequestKind,
    tmdb_id: i64,
    seasons: Option<Vec<u32>>,
    #[serde(default)]
    is4k: bool,
    profile_id: Option<i64>,
    root_folder: Option<String>,
    #[serde(default)]
    tags: Vec<i64>,
    series_type: Option<String>,
}

pub async fn create(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Json(b): V1Json<CreateBody>,
) -> Out {
    let who = actor(&a);
    if b.tmdb_id <= 0
        || b.series_type
            .as_deref()
            .is_some_and(|t| !matches!(t, "standard" | "anime" | "daily"))
    {
        return Err(ApiError(EngineError::invalid(
            "body",
            "tmdbId or seriesType is not valid",
        )));
    }
    if backend(&st, &svc.0, seerr.is_some()).await == RequestBackend::Seerr {
        let Some(Extension(up)) = seerr else {
            return Err(seerr_down());
        };
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let n = engine_api_seerr::NewRequest {
            movie: b.kind == RequestKind::Movie,
            tmdb_id: b.tmdb_id,
            seasons: b.seasons,
            is4k: b.is4k,
            profile_id: b.profile_id,
            root_folder: b.root_folder.as_deref(),
            tags: &b.tags,
        };
        let v = engine_api_seerr::create_request(&up, &a.session, &ids, n).await?;
        return Ok(Json(v));
    }
    let n = NewRequest {
        is_4k: b.is4k,
        profile_id: b.profile_id,
        root_folder: b.root_folder,
        tags: b.tags,
        series_type: b.series_type,
        ..NewRequest::default()
    };
    // Same age rule as the detail route: a title the user may not see cannot be requested.
    let allowed = svc
        .0
        .allowed_flags(&a.session.user.policy, &[(b.kind, b.tmdb_id)])
        .await;
    if allowed != [true] {
        return Err(ApiError(EngineError::NotFound));
    }
    not_closed(&st, &a, &svc.0, (b.kind, b.tmdb_id)).await?;
    let r = svc
        .0
        .request_title(&who, b.kind, b.tmdb_id, b.seasons, n)
        .await?;
    changed(&svc.0, who, r).await
}

pub async fn rights(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    let (r, left) = blk(&svc.0, move |s| Ok((s.rights(&who)?, s.quota_left(&who)?))).await?;
    let mut v = serde_json::to_value(r).map_err(|e| ApiError(EngineError::Io(e.to_string())))?;
    v["left"] = json!(left);
    Ok(Json(v))
}

/// The Seerr link when Seerr answers the request routes (the core decides), else `None`.
async fn via_seerr(
    st: &V1State,
    svc: &Requests,
    seerr: Seerr,
) -> Result<Option<Arc<Upstream>>, ApiError> {
    if backend(st, svc, seerr.is_some()).await != RequestBackend::Seerr {
        return Ok(None);
    }
    seerr.map(|Extension(u)| Some(u)).ok_or_else(seerr_down)
}

type Title = (RequestKind, i64);

/// Those of the titles the library has, but only where this person may not look (a closed library). To them a title like
/// that is not here.
pub(crate) async fn closed_to(
    st: &V1State,
    session: &engine_core::Session,
    svc: &Requests,
    titles: Vec<Title>,
) -> Result<std::collections::HashSet<Title>, ApiError> {
    if titles.is_empty() {
        return Ok(Default::default());
    }
    let (svc, session) = (svc.clone(), session.clone());
    crate::blocking(&st.core, move |c| {
        Ok(titles
            .into_iter()
            .filter(|(kind, id)| {
                let all = svc.library_items(*kind, *id);
                !all.is_empty() && !all.iter().any(|i| c.item_row(&session, *i).is_ok())
            })
            .collect())
    })
    .await
}

/// A title somebody may not open can not be asked for either: it is here, so nothing would come. It ends like a
/// blocked one, which does not say why.
pub(crate) async fn not_closed(
    st: &V1State,
    a: &Authed,
    svc: &Requests,
    title: Title,
) -> Result<(), ApiError> {
    if closed_to(st, &a.session, svc, vec![title])
        .await?
        .is_empty()
    {
        return Ok(());
    }
    Err(ApiError(engine_requests::title_blocked()))
}

/// The cards this person may see, marked with what they may know of the library.
async fn shown(
    st: &V1State,
    a: &Authed,
    svc: &Requests,
    found: Vec<engine_requests::Marked>,
) -> Result<Vec<engine_requests::Marked>, ApiError> {
    let mut out = svc.filter_marked(&a.session.user.policy, found).await;
    let here = out
        .iter()
        .filter(|m| m.in_library)
        .map(|m| (m.card.kind, m.card.tmdb_id))
        .collect();
    let closed = closed_to(st, &a.session, svc, here).await?;
    for m in &mut out {
        if closed.contains(&(m.card.kind, m.card.tmdb_id)) {
            m.not_here();
        }
    }
    Ok(out)
}

/// A request id as it is in the path: a number for Seerr, an id of ours for the built-in service.
#[derive(Deserialize)]
pub struct RawId(pub(crate) String);

pub(crate) fn local_id(s: &str) -> Result<Id, ApiError> {
    s.parse::<Id>().map_err(|_| ApiError(EngineError::NotFound))
}

pub async fn get_one(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let v = engine_api_seerr::act_on_request(
            &up,
            &a.session,
            &ids,
            &id,
            engine_api_seerr::Action::Get,
        )
        .await?;
        return Ok(Json(v));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    svc.0.looked();
    let (core, session) = (st.core.clone(), a.session.clone());
    let v = blk(&svc.0, move |s| {
        let r = s.get_within(&who, &session.user.policy, id)?;
        Ok(request_json_for(&core, &session, s, &who, &r))
    })
    .await?;
    Ok(Json(v))
}

pub async fn delete_one(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        engine_api_seerr::delete_request(&up, &a.session, &ids, &id).await?;
        return Ok(Json(json!({"deleted": true})));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    svc.0.take_back(&who, id).await?;
    Ok(Json(json!({"deleted": true})))
}

/// Optional body of `POST /requests/{id}/approve`: what the admin changes while approving.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApproveBody {
    server: Option<Id>,
    profile: Option<i64>,
    root: Option<String>,
    tags: Option<Vec<i64>>,
    seasons: Option<Vec<u32>>,
    language_profile: Option<i64>,
}

/// Films go to Radarr, shows to Sonarr: which of the two failed for this request.
async fn of_request(svc: &Requests, who: &Actor, id: Id, e: EngineError) -> EngineError {
    if !matches!(&e, EngineError::Invalid { field, .. } if field == "service" || field == "root") {
        return e;
    }
    let who = *who;
    match blk(svc, move |s| s.get(&who, id)).await.map(|r| r.kind) {
        Ok(RequestKind::Movie) => of_service(e, ArrKind::Radarr),
        Ok(RequestKind::Tv) => of_service(e, ArrKind::Sonarr),
        Err(_) => e,
    }
}

pub async fn approve(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    body: axum::body::Bytes,
) -> Out {
    let b: ApproveBody = if body.iter().all(u8::is_ascii_whitespace) {
        ApproveBody::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ApiError(EngineError::invalid("body", "the approval is not valid")))?
    };
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let v = engine_api_seerr::act_on_request(
            &up,
            &a.session,
            &ids,
            &id,
            engine_api_seerr::Action::Approve,
        )
        .await?;
        return Ok(Json(v));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    let o = engine_requests::ApproveOverrides {
        server: b.server,
        profile_id: b.profile,
        root_folder: b.root,
        tags: b.tags,
        seasons: b.seasons,
        language_profile_id: b.language_profile,
    };
    let r = match svc.0.approve_with(&who, id, o).await {
        Ok(r) => r,
        Err(e) => return Err(ApiError(of_request(&svc.0, &who, id, e).await)),
    };
    svc.0.send_soon(&r);
    changed(&svc.0, who, r).await
}

#[derive(Deserialize, Default)]
pub struct DeclineBody {
    reason: Option<String>,
    /// Also put the title on the blocklist (administrators only).
    #[serde(default)]
    block: bool,
}

pub async fn decline(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    V1Json(body): V1Json<DeclineBody>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let v = engine_api_seerr::act_on_request(
            &up,
            &a.session,
            &ids,
            &id,
            engine_api_seerr::Action::Decline,
        )
        .await?;
        return Ok(Json(v));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    if body.block && !who.admin {
        return Err(ApiError(EngineError::Forbidden));
    }
    let (reason, block) = (body.reason, body.block);
    let r = blk(&svc.0, move |s| {
        let r = s.decline(&who, id, reason.clone())?;
        if block {
            s.block_from_request(&who, id, reason)?;
        }
        Ok(r)
    })
    .await?;
    changed(&svc.0, who, r).await
}

pub async fn retry(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        let v = engine_api_seerr::act_on_request(
            &up,
            &a.session,
            &ids,
            &id,
            engine_api_seerr::Action::Retry,
        )
        .await?;
        return Ok(Json(v));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    let r = blk(&svc.0, move |s| s.retry(&who, id)).await?;
    svc.0.send_soon(&r);
    changed(&svc.0, who, r).await
}

/// `POST /requests/{id}/mark-available` (managers): the title is there.
pub async fn mark_available(a: Authed, svc: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (who, id) = (actor(&a), local_id(&id)?);
    let r = blk(&svc.0, move |s| s.mark_available(&who, id)).await?;
    changed(&svc.0, who, r).await
}

/// `POST /requests/{id}/mark-unavailable` (managers): the title is not there; it is sent again.
pub async fn mark_unavailable(a: Authed, svc: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (who, id) = (actor(&a), local_id(&id)?);
    let r = blk(&svc.0, move |s| s.mark_unavailable(&who, id)).await?;
    svc.0.send_soon(&r);
    changed(&svc.0, who, r).await
}

/// `POST /requests/{id}/complete` (administrators): nothing more has to come of it.
pub async fn complete(a: Authed, svc: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (who, id) = (actor(&a), local_id(&id)?);
    let r = blk(&svc.0, move |s| s.complete(&who, id)).await?;
    changed(&svc.0, who, r).await
}

/// `DELETE /requests/{id}/complete` (administrators): it stands as it did before.
pub async fn not_complete(a: Authed, svc: Svc, V1Path(RawId(id)): V1Path<RawId>) -> Out {
    let (who, id) = (actor(&a), local_id(&id)?);
    let r = blk(&svc.0, move |s| s.not_complete(&who, id)).await?;
    changed(&svc.0, who, r).await
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
    page: Option<u32>,
}

/// Seerr's answer to a discover call, when Seerr holds the requests.
async fn seerr_browse(
    st: &V1State,
    a: &Authed,
    up: &Upstream,
    what: engine_api_seerr::Browse<'_>,
) -> Out {
    let ids = user_ids_of(&st.core, a.session.user.id).await?;
    Ok(Json(
        engine_api_seerr::browse(up, &a.session, &ids, what).await?,
    ))
}

pub async fn search(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Query(q): V1Query<SearchQuery>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let what = engine_api_seerr::Browse::Search(&q.q, q.page.unwrap_or(1));
        return seerr_browse(&st, &a, &up, what).await;
    }
    let found = svc.0.find(&actor(&a), &q.q, q.page.unwrap_or(1)).await?;
    let results = shown(&st, &a, &svc.0, found.titles).await?;
    ok(&json!({"results": results, "people": found.people}))
}

pub async fn trending(State(st): State<V1State>, a: Authed, svc: Svc, seerr: Seerr) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        return seerr_browse(&st, &a, &up, engine_api_seerr::Browse::Trending).await;
    }
    let found = svc.0.trending(&actor(&a)).await?;
    ok(&json!({"results": shown(&st, &a, &svc.0, found).await?}))
}

#[derive(Deserialize)]
pub struct KindQuery {
    kind: RequestKind,
}

pub async fn popular(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Query(q): V1Query<KindQuery>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let what = engine_api_seerr::Browse::Popular(q.kind == RequestKind::Movie);
        return seerr_browse(&st, &a, &up, what).await;
    }
    let found = svc.0.popular(&actor(&a), q.kind).await?;
    ok(&json!({"results": shown(&st, &a, &svc.0, found).await?}))
}

pub async fn upcoming(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Query(q): V1Query<KindQuery>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let what = engine_api_seerr::Browse::Upcoming(q.kind == RequestKind::Movie);
        return seerr_browse(&st, &a, &up, what).await;
    }
    let found = svc.0.upcoming(&actor(&a), q.kind).await?;
    ok(&json!({"results": shown(&st, &a, &svc.0, found).await?}))
}

/// `GET /discover/{kind}/{id}`: the title as the catalogue knows it, with `itemId`, its page in the library, for who may
/// open that one.
pub async fn detail(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path((kind, id)): V1Path<(RequestKind, i64)>,
) -> Out {
    let up = via_seerr(&st, &svc.0, seerr).await?;
    let from_seerr = up.is_some();
    let (requests, session) = (svc.0.clone(), a.session.clone());
    let page = crate::blocking(&st.core, move |c| {
        let mut found = requests.library_items(kind, id).into_iter();
        Ok(found.find_map(|id| c.item_row(&session, id).ok()))
    })
    .await?;
    let found = if let Some(up) = up {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        engine_api_seerr::title_detail(&up, &a.session, &ids, kind == RequestKind::Movie, id)
            .await
            .map_err(ApiError::from)
    } else {
        catalogued(&st, &a, &svc.0, kind, id).await
    };
    let mut v = match (found, &page) {
        // What is here and open to them opens, whether they may ask for titles or the catalogue rates it too high.
        (Err(ApiError(EngineError::Forbidden | EngineError::NotFound)), Some(row)) => json!({
            "card": {"kind": kind, "tmdbId": id, "title": row.title, "year": row.year},
            "seasons": [], "seasonsHave": [], "inLibrary": true,
        }),
        (found, _) => found?,
    };
    // A Seerr says `inLibrary` only of what is here as a whole; the library itself knows better.
    if let Some(row) = page.filter(|_| from_seerr || v["inLibrary"] == true) {
        v["itemId"] = json!(row.id.to_string());
    }
    Ok(Json(v))
}

/// The title as the catalogue of the built-in service has it for this person.
async fn catalogued(
    st: &V1State,
    a: &Authed,
    svc: &Requests,
    kind: RequestKind,
    id: i64,
) -> Result<Value, ApiError> {
    // A title above the user's age limit (or without a known rating) is "not found".
    let allowed = svc
        .allowed_flags(&a.session.user.policy, &[(kind, id)])
        .await;
    if allowed != [true] {
        return Err(ApiError(EngineError::NotFound));
    }
    let closed = closed_to(st, &a.session, svc, vec![(kind, id)]).await?;
    let d = svc
        .detail_for(&actor(a), kind, id, !closed.is_empty())
        .await?;
    Ok(ok(&d)?.0)
}

/// `GET /discover/tv/{id}/season/{season}` -> `{season, episodes: [{number, title, overview?,
/// airDate?, runtimeMinutes?, still?}]}`: every episode the catalogue lists, here or not.
pub async fn season(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path((id, season)): V1Path<(i64, u32)>,
) -> Out {
    if let Some(up) = via_seerr(&st, &svc.0, seerr).await? {
        let ids = user_ids_of(&st.core, a.session.user.id).await?;
        return Ok(Json(
            engine_api_seerr::season_detail(&up, &a.session, &ids, id, season).await?,
        ));
    }
    let episodes = svc.0.season(&actor(&a), id, season).await?;
    // Like the detail: a title above the user's age limit is "not found", and so are its episodes.
    let policy = &a.session.user.policy;
    if svc.0.allowed_flags(policy, &[(RequestKind::Tv, id)]).await != [true] {
        return Err(ApiError(EngineError::NotFound));
    }
    ok(&json!({"season": season, "episodes": episodes}))
}

/// Built-in service only: with a Seerr proxy on, these pages do not exist (404), like rows.
async fn built_in_only(st: &V1State, svc: &Requests, seerr: Seerr) -> Result<(), ApiError> {
    if via_seerr(st, svc, seerr).await?.is_some() {
        return Err(ApiError(EngineError::NotFound));
    }
    Ok(())
}

/// `GET /discover/person/{id}` -> `{person, cast: [Card], crew: [Card]}`.
pub async fn person(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<i64>,
) -> Out {
    built_in_only(&st, &svc.0, seerr).await?;
    let p = svc.0.person(&actor(&a), id).await?;
    let (cast, crew) = (
        shown(&st, &a, &svc.0, p.cast).await?,
        shown(&st, &a, &svc.0, p.crew).await?,
    );
    ok(&json!({"person": p.person, "cast": cast, "crew": crew}))
}

/// `GET /discover/collection/{id}` -> `{collection, parts: [Card]}`.
pub async fn collection(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<i64>,
) -> Out {
    built_in_only(&st, &svc.0, seerr).await?;
    let c = svc.0.collection(&actor(&a), id).await?;
    let had_parts = !c.parts.is_empty();
    let parts = shown(&st, &a, &svc.0, c.parts).await?;
    // A collection whose every part is above the age limit is "not found": its name, text and
    // pictures would show it anyway.
    if had_parts && parts.is_empty() {
        return Err(ApiError(EngineError::NotFound));
    }
    ok(&json!({"collection": c.collection, "parts": parts}))
}

async fn related(
    st: V1State,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    (kind, id): (RequestKind, i64),
    recommended: bool,
) -> Out {
    built_in_only(&st, &svc.0, seerr).await?;
    let policy = &a.session.user.policy;
    // `related` checks the request right and the 30/min budget first, so the age check below
    // never costs a lookup for someone without the right.
    let found = svc.0.related(&actor(&a), kind, id, recommended).await?;
    // Like the detail: a title above the user's age limit is "not found", and so are its relatives.
    if svc.0.allowed_flags(policy, &[(kind, id)]).await != [true] {
        return Err(ApiError(EngineError::NotFound));
    }
    ok(&json!({"results": shown(&st, &a, &svc.0, found).await?}))
}

/// `GET /discover/{kind}/{id}/similar` -> `{results: [Card]}`.
pub async fn similar(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(p): V1Path<(RequestKind, i64)>,
) -> Out {
    related(st, a, svc, seerr, p, false).await
}

/// `GET /discover/{kind}/{id}/recommended` -> `{results: [Card]}`.
pub async fn recommended(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(p): V1Path<(RequestKind, i64)>,
) -> Out {
    related(st, a, svc, seerr, p, true).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrBody {
    kind: ArrKind,
    name: String,
    url: String,
    api_key: Option<String>,
    profile_id: Option<i64>,
    root_folder: Option<String>,
    #[serde(default)]
    is4k: bool,
    #[serde(default)]
    is_default: bool,
    #[serde(default)]
    tags: Vec<i64>,
    series_type: Option<String>,
    minimum_availability: Option<String>,
    #[serde(flatten)]
    extras: engine_domain::requests::ArrExtras,
}

impl From<ArrBody> for ArrInput {
    fn from(b: ArrBody) -> Self {
        ArrInput {
            kind: b.kind,
            name: b.name,
            url: b.url,
            api_key: b.api_key,
            profile_id: b.profile_id,
            root_folder: b.root_folder,
            is_4k: b.is4k,
            is_default: b.is_default,
            tags: b.tags,
            series_type: b.series_type,
            minimum_availability: b.minimum_availability,
            extras: b.extras,
        }
    }
}

pub async fn arr_list(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    ok(&json!({"services": blk(&svc.0, move |s| s.arr_list(&who)).await?}))
}

pub async fn arr_create(a: Authed, svc: Svc, V1Json(b): V1Json<ArrBody>) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.arr_create(&who, b.into())).await?)
}

pub async fn arr_update(
    a: Authed,
    svc: Svc,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<ArrBody>,
) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.arr_update(&who, id, b.into())).await?)
}

pub async fn arr_delete(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.arr_delete(&who, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeBody {
    kind: ArrKind,
    url: String,
    api_key: String,
}

/// Tests an address and key that are not saved yet.
pub async fn arr_probe(a: Authed, svc: Svc, V1Json(b): V1Json<ProbeBody>) -> Out {
    ok(&svc
        .0
        .arr_probe(&actor(&a), b.kind, &b.url, &b.api_key)
        .await
        .map_err(|e| of_service(e, b.kind))?)
}

/// Tests a saved connection; also lists its profiles, root folders and tags.
pub async fn arr_probe_saved(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let who = actor(&a);
    let e = match svc.0.arr_probe_saved(&who, id).await {
        Ok(p) => return ok(&p),
        Err(e) => e,
    };
    let saved = blk(&svc.0, move |s| s.arr_list(&who)).await?;
    Err(ApiError(
        match saved.iter().find(|s| s.id == id.to_string()) {
            Some(s) => of_service(e, s.kind),
            None => e,
        },
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RightsBody {
    user_id: Option<Id>,
    rights: RequestRights,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RightsQuery {
    user_id: Option<Id>,
}

/// `GET /admin/request-rights?userId=`: what the settings page edits (no `userId` = the default row).
pub async fn get_rights(a: Authed, svc: Svc, V1Query(q): V1Query<RightsQuery>) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.rights_view(&who, q.user_id)).await?)
}

pub async fn set_rights(a: Authed, svc: Svc, V1Json(b): V1Json<RightsBody>) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.set_rights(&who, b.user_id, &b.rights)).await?;
    Ok(Json(json!({"saved": true})))
}

/// `GET /admin/request-quota`: the quota a user without an own quota gets.
pub async fn quota_defaults(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    if !who.admin {
        return Err(ApiError(EngineError::Forbidden));
    }
    ok(&blk(&svc.0, |s| s.quota_defaults()).await?)
}

pub async fn set_quota_defaults(
    a: Authed,
    svc: Svc,
    V1Json(b): V1Json<engine_domain::requests::QuotaDefaults>,
) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.set_quota_defaults(&who, b)).await?;
    Ok(Json(json!({"saved": true})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditBody {
    seasons: Option<Vec<u32>>,
    profile_id: Option<i64>,
    root_folder: Option<String>,
    tags: Option<Vec<i64>>,
    series_type: Option<String>,
}

/// `PUT /requests/{id}`: edit a pending request. 409 when it is not pending any more.
pub async fn update_one(
    a: Authed,
    svc: Svc,
    V1Path(RawId(id)): V1Path<RawId>,
    V1Json(b): V1Json<EditBody>,
) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    if b.series_type
        .as_deref()
        .is_some_and(|t| !matches!(t, "standard" | "anime" | "daily"))
    {
        return Err(ApiError(EngineError::invalid("seriesType", "not valid")));
    }
    let (who, id) = (actor(&a), local_id(&id)?);
    let e = engine_requests::EditRequestNumbers {
        seasons: b.seasons,
        profile_id: b.profile_id,
        root_folder: b.root_folder,
        tags: b.tags,
        series_type: b.series_type,
    };
    match svc.0.edit(&who, id, e).await.map_err(ApiError) {
        Ok(r) => Ok(changed(&svc.0, who, r).await?.into_response()),
        Err(ApiError(EngineError::Invalid { field, .. })) if field == "state" => Ok((
            axum::http::StatusCode::CONFLICT,
            Json(json!({
                "code": "conflict",
                "message": "only a pending request can be edited",
                "requestId": crate::error::current_request_id(),
                "number": crate::error_numbers::number("conflict", ""),
            })),
        )
            .into_response()),
        Err(ApiError(e)) => Err(ApiError(of_request(&svc.0, &who, id, e).await)),
    }
}

/// A title, or a request that is there already, whose standard choices are wanted too.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct OptionsQuery {
    kind: Option<RequestKind>,
    tmdb_id: Option<i64>,
    request: Option<String>,
}

/// `GET /requests/arr-options`: the live choices for asking, approving and editing (managers). With
/// `?kind=&tmdbId=` also what a request of this title gets when nothing is chosen, with `?request=` what this request gets.
pub async fn arr_options(a: Authed, svc: Svc, V1Query(q): V1Query<OptionsQuery>) -> Out {
    let who = actor(&a);
    // The id of a Seerr is not one of ours: then the plain list.
    let request = q.request.and_then(|r| local_id(&r).ok());
    let services = match (request, q.kind, q.tmdb_id) {
        (Some(id), ..) => svc.0.arr_options_of(&who, id).await?,
        (None, Some(kind), Some(id)) => svc.0.arr_options_for(&who, kind, id).await?,
        _ => svc.0.arr_options(&who).await?,
    };
    ok(&json!({"services": services}))
}

/// `GET /admin/request-auto-approve`: "Anfragen automatisch freigeben", per kind.
pub async fn auto_approve(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    ok(&blk(&svc.0, move |s| s.auto_approve_view(&who)).await?)
}

pub async fn set_auto_approve(
    a: Authed,
    svc: Svc,
    V1Json(b): V1Json<engine_domain::requests::AutoApprove>,
) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.set_auto_approve(&who, b)).await?;
    ok(&b)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StuckBody {
    pub days: u32,
}

/// `GET /admin/request-stuck`: after how many days without a sign of the download a request fails.
pub async fn stuck_days(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    let days = blk(&svc.0, move |s| s.stuck_days_view(&who)).await?;
    ok(&json!({"days": days}))
}

pub async fn set_stuck_days(a: Authed, svc: Svc, V1Json(b): V1Json<StuckBody>) -> Out {
    let who = actor(&a);
    let days = b.days;
    blk(&svc.0, move |s| s.set_stuck_days(&who, days)).await?;
    ok(&json!({"days": days}))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverridesBody {
    pub rules: Vec<engine_requests::OverrideRule>,
}

/// `GET /admin/request-overrides`: the override rules, in order of precedence.
pub async fn overrides(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    let rules = blk(&svc.0, move |s| s.overrides_view(&who)).await?;
    ok(&json!({"rules": rules}))
}

#[derive(Deserialize)]
pub struct KeywordQuery {
    /// words to look for
    q: Option<String>,
    /// numbers a rule holds, with commas between them
    ids: Option<String>,
}

/// `GET /admin/request-overrides/keywords`: TMDB's keywords by their words (`q`), or the names of some (`ids`).
pub async fn keywords(a: Authed, svc: Svc, V1Query(q): V1Query<KeywordQuery>) -> Out {
    let who = actor(&a);
    let found = match (&q.q, &q.ids) {
        (Some(words), None) => svc.0.keywords(&who, words).await?,
        (None, Some(ids)) => {
            let ids = ids
                .split(',')
                .map(|x| x.trim().parse::<i64>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| ApiError(EngineError::invalid("ids", "numbers with commas")))?;
            svc.0.keyword_names(&who, &ids).await?
        }
        _ => return Err(ApiError(EngineError::invalid("q", "either q or ids"))),
    };
    ok(&json!({"keywords": found}))
}

/// `PUT /admin/request-overrides`: replaces all rules; the answer carries the saved ones (ids filled).
pub async fn set_overrides(a: Authed, svc: Svc, V1Json(b): V1Json<OverridesBody>) -> Out {
    let who = actor(&a);
    let rules = blk(&svc.0, move |s| s.set_overrides(&who, b.rules)).await?;
    ok(&json!({"rules": rules}))
}

fn block_json(e: &engine_domain::requests::BlockEntry) -> Value {
    json!({
        "id": e.id.to_string(),
        "kind": e.kind,
        "tmdbId": e.tmdb_id,
        "tvdbId": e.tvdb_id,
        "title": e.title,
        "reason": e.reason,
        "createdBy": e.created_by.to_string(),
        "createdAt": e.created_at,
    })
}

pub async fn blocklist(a: Authed, svc: Svc) -> Out {
    let who = actor(&a);
    let rows = blk(&svc.0, move |s| s.blocklist(&who)).await?;
    Ok(Json(
        json!({"entries": rows.iter().map(block_json).collect::<Vec<_>>()}),
    ))
}

/// Either a declined request (`requestId`) or a title (`kind`, `title`, `tmdbId`/`tvdbId`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockBody {
    request_id: Option<Id>,
    kind: Option<RequestKind>,
    tmdb_id: Option<i64>,
    tvdb_id: Option<i64>,
    title: Option<String>,
    reason: Option<String>,
}

pub async fn block_add(a: Authed, svc: Svc, V1Json(b): V1Json<BlockBody>) -> Out {
    let who = actor(&a);
    let e = blk(&svc.0, move |s| match b.request_id {
        Some(r) => s.block_from_request(&who, r, b.reason),
        None => s.block_add(
            &who,
            engine_requests::NewBlock {
                kind: b
                    .kind
                    .ok_or_else(|| EngineError::invalid("kind", "movie or tv"))?,
                tmdb_id: b.tmdb_id,
                tvdb_id: b.tvdb_id,
                title: b.title.unwrap_or_default(),
                reason: b.reason,
            },
        ),
    })
    .await?;
    Ok(Json(block_json(&e)))
}

pub async fn block_remove(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let who = actor(&a);
    blk(&svc.0, move |s| s.block_remove(&who, id)).await?;
    Ok(Json(json!({"deleted": true})))
}
