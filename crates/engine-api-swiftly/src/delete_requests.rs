//! "Löschen anfragen" under `/requests/deletions` (docs/API.md). Thin mapping over `engine_requests::Requests`, where every right is
//! checked. What is deleted after a yes, and how it is confirmed, is the same as in `title_delete`. With a Seerr connected the
//! requests are not ours, and these routes do not exist.

use axum::Json;
use axum::extract::{Extension, State};
use axum::routing::{get, post};
use engine_core::requests_switch::RequestBackend;
use engine_domain::delete_asks::{DeleteAsk, DeleteAskState};
use engine_domain::{EngineError, Id};
use engine_requests::{Actor, NewDeleteAsk, Requests, Sight};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::requests::{RawId, actor, backend, local_id};
use crate::title_delete::{Refused, read, sight};
use crate::{Entry, V1State, blocking};

type Svc = Extension<Requests>;
type Seerr = Option<Extension<std::sync::Arc<engine_api_seerr::Upstream>>>;
type Out = Result<Json<Value>, Refused>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    // As big as the one of `/items/{id}/delete`.
    let list_of_files = axum::extract::DefaultBodyLimit::max(1024 * 1024);
    vec![
        (
            "/requests/deletions",
            &["GET", "POST"],
            get(list).post(create).layer(small),
        ),
        ("/requests/deletions/item/{id}", &["GET"], get(of_item)),
        (
            "/requests/deletions/{id}/withdraw",
            &["POST"],
            post(withdraw),
        ),
        ("/requests/deletions/{id}/files", &["GET"], get(files)),
        (
            "/requests/deletions/{id}/approve",
            &["POST"],
            post(approve).layer(list_of_files),
        ),
        (
            "/requests/deletions/{id}/decline",
            &["POST"],
            post(decline).layer(small),
        ),
        ("/requests/deletions/{id}/done", &["POST"], post(done)),
    ]
}

/// The built-in service answers; with Seerr in charge these routes do not exist.
async fn builtin(st: &V1State, svc: &Requests, seerr: &Seerr) -> Result<(), ApiError> {
    if backend(st, svc, seerr.is_some()).await == RequestBackend::BuiltIn && svc.takes_delete_asks()
    {
        Ok(())
    } else {
        Err(ApiError(EngineError::NotFound))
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

/// The entries as the reader may see them: who asked and why is for who manages requests, everybody else reads their own part.
async fn shown(
    st: &V1State,
    svc: &Requests,
    who: Actor,
    asks: Vec<DeleteAsk>,
) -> Result<Vec<Value>, ApiError> {
    let (names, asks) = blk(svc, move |s| {
        let names = s.asker_names(&who, &asks)?;
        Ok((s.rights(&who)?.manage().then_some(names), asks))
    })
    .await?;
    blocking(&st.core, move |c| {
        Ok(asks
            .iter()
            .map(|x| {
                let own = x.asked_by(who.id);
                let seasons = match (&names, own) {
                    (None, Some(p)) => p.seasons.clone(),
                    _ => x.seasons(),
                };
                let mut v = json!({
                    "id": x.id.to_string(),
                    "itemId": x.item_id.to_string(),
                    "kind": x.kind,
                    "tmdbId": x.tmdb_id,
                    "title": x.title,
                    "year": x.year,
                    "state": x.state,
                    "seasons": seasons,
                    "own": own.is_some(),
                    "reason": own.and_then(|p| p.reason.clone()),
                    "answer": x.answer,
                    "createdAt": x.created_at,
                    "updatedAt": x.updated_at,
                });
                if let Some(artist) = &x.artist {
                    v["artist"] = json!(artist);
                }
                if let Some(names) = &names {
                    let people = x.people.iter().map(|p| {
                        json!({
                            "userId": p.user_id.to_string(),
                            "userName": names.get(&p.user_id).cloned().unwrap_or_default(),
                            "hasAvatar": c.avatar(p.user_id).is_some(),
                            "seasons": p.seasons,
                            "reason": p.reason,
                            "createdAt": p.at,
                        })
                    });
                    v["people"] = people.collect();
                }
                v
            })
            .collect())
    })
    .await
}

async fn one(st: &V1State, svc: &Requests, who: Actor, ask: DeleteAsk) -> Result<Value, ApiError> {
    let l = shown(st, svc, who, vec![ask]).await?;
    Ok(l.into_iter().next().unwrap_or_default())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    /// `open`, `deleted`, `declined` or `withdrawn`; nothing: all of them.
    state: Option<String>,
    /// Only what the person asked for, also for who manages requests.
    #[serde(default)]
    own: bool,
    /// With artists, albums and songs; an app from before these would not know them.
    #[serde(default)]
    music: bool,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn list(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Query(q): V1Query<ListQuery>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let state = match q.state.as_deref() {
        None | Some("") => None,
        Some(s) => Some(DeleteAskState::parse(s).ok_or_else(|| {
            EngineError::invalid("state", "use open, deleted, declined or withdrawn")
        })?),
    };
    let page = (
        q.offset.unwrap_or(0) as usize,
        q.limit.unwrap_or(50).clamp(1, 200) as usize,
    );
    let (who, see) = (actor(&a), sight(&st, &a));
    let (asks, total) = blk(&svc.0, move |s| {
        s.list_delete_asks(&who, state, (q.own, q.music), page, &see)
    })
    .await?;
    let asks = shown(&st, &svc.0, who, asks).await?;
    Ok(Json(json!({"deletions": asks, "total": total})))
}

/// A title this person can open right now; anything else is not there for them.
async fn open_item(st: &V1State, a: &Authed, id: &str) -> Result<Id, ApiError> {
    let id = local_id(id)?;
    let session = a.session.clone();
    blocking(&st.core, move |c| c.item_row(&session, id)).await?;
    Ok(id)
}

async fn of_item(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = open_item(&st, &a, &id).await?;
    let who = actor(&a);
    let (allowed, ask) = svc
        .0
        .delete_ask_of(&who, id, &sight(&st, &a))
        .await
        .map_err(Refused)?;
    let request = match ask {
        Some(x) => Some(one(&st, &svc.0, who, x).await?),
        None => None,
    };
    Ok(Json(json!({"allowed": allowed, "request": request})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateBody {
    item_id: String,
    #[serde(default)]
    seasons: Vec<u32>,
    reason: Option<String>,
}

async fn create(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Json(b): V1Json<CreateBody>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    // The right first: without it nobody learns whether the title is there.
    if !blk(&svc.0, move |s| Ok(s.rights(&who)?.may_ask_delete())).await? {
        return Err(EngineError::Forbidden.into());
    }
    let item = open_item(&st, &a, &b.item_id).await?;
    let new = NewDeleteAsk {
        item,
        seasons: b.seasons,
        reason: b.reason,
    };
    let ask = svc.0.ask_to_delete(&who, new, &sight(&st, &a)).await;
    Ok(Json(one(&st, &svc.0, who, ask.map_err(Refused)?).await?))
}

async fn withdraw(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = local_id(&id)?;
    let (who, see) = (actor(&a), sight(&st, &a));
    let ask = blk(&svc.0, move |s| s.withdraw_delete_ask(&who, id, &see)).await?;
    Ok(Json(one(&st, &svc.0, who, ask).await?))
}

#[derive(Deserialize)]
struct MusicBody {
    fingerprint: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclineBody {
    reason: Option<String>,
}

async fn decline(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    V1Json(b): V1Json<DeclineBody>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = local_id(&id)?;
    let (who, see) = (actor(&a), sight(&st, &a));
    let ask = blk(&svc.0, move |s| {
        s.decline_delete_ask(&who, id, b.reason.as_deref(), &see)
    })
    .await?;
    Ok(Json(one(&st, &svc.0, who, ask).await?))
}

async fn done(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = local_id(&id)?;
    let (who, see) = (actor(&a), sight(&st, &a));
    let ask = blk(&svc.0, move |s| s.delete_ask_done(&who, id, &see)).await?;
    Ok(Json(one(&st, &svc.0, who, ask).await?))
}

/// Which files of the music somebody asked about would go, for administrators.
async fn files(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    music: crate::music_requests::Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = local_id(&id)?;
    let (who, see) = (actor(&a), sight(&st, &a));
    let title = blk(&svc.0, move |s| s.music_of_ask(&who, id, &see)).await?;
    let plan = crate::music_requests::svc(music)?
        .delete_plan(&title)
        .await?;
    let v = serde_json::to_value(plan).map_err(|e| EngineError::Io(e.to_string()))?;
    Ok(Json(v))
}

/// The yes to a list of [`files`]: `{"fingerprint"}`. Answers how many files are gone, and the entry as it is now.
async fn approve_music(
    st: &V1State,
    svc: &Requests,
    music: engine_requests::MusicRequests,
    who: Actor,
    id: Id,
    see: Sight,
    seen: String,
) -> Out {
    let asks = svc.clone();
    // Whoever closes the page meanwhile does not leave it half done.
    let work = tokio::spawn(async move {
        let look = std::sync::Arc::clone(&see);
        let (title, claim) = blk(&asks, move |s| s.claim_music(&who, id, &look)).await?;
        let gone = music.delete_music(&title, &seen).await.map_err(ApiError)?;
        let n = gone.len();
        let ask = blk(&asks, move |s| {
            s.music_deleted(&who, claim, &title, &gone, &see)
        })
        .await?;
        Ok::<_, ApiError>((n, ask))
    });
    let (n, ask) = work
        .await
        .map_err(|_| EngineError::Io("task failed".into()))??;
    Ok(Json(json!({
        "done": ask.state == DeleteAskState::Deleted,
        "gone": n,
        "request": one(st, svc, who, ask).await?,
    })))
}

/// The body and the answer of `POST /items/{id}/delete`, and the entry as it is now.
async fn approve(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    music: crate::music_requests::Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    body: axum::body::Bytes,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let id = local_id(&id)?;
    let (who, see) = (actor(&a), sight(&st, &a));
    // Who may not learns nothing about the body.
    let is_music = {
        let see = std::sync::Arc::clone(&see);
        blk(&svc.0, move |s| {
            let ask = s.delete_ask(&who, id, &see)?;
            if who.admin {
                Ok(ask.kind.is_music())
            } else {
                Err(EngineError::Forbidden)
            }
        })
        .await?
    };
    if is_music {
        let b: MusicBody = serde_json::from_slice(&body)
            .map_err(|_| EngineError::invalid("fingerprint", "missing"))?;
        let music = crate::music_requests::svc(music)?;
        return approve_music(&st, &svc.0, music, who, id, see, b.fingerprint).await;
    }
    let b = read(&body)?;
    let (deleted, ask) = svc
        .0
        .approve_delete_ask(&who, id, (&b.fingerprint, &b.parts, &b.files), &see)
        .await
        .map_err(Refused)?;
    let mut v = serde_json::to_value(deleted).map_err(|e| EngineError::Io(e.to_string()))?;
    v["request"] = one(&st, &svc.0, who, ask).await?;
    Ok(Json(v))
}

/// For the sockets: an entry changed, and this person may know of it.
pub(crate) fn message(
    core: &engine_core::Core,
    svc: &Requests,
    session: &engine_core::Session,
    who: &Actor,
    id: Id,
) -> Option<Value> {
    let (core, session) = (core.clone(), session.clone());
    let see: Sight = std::sync::Arc::new(move |ids| core.closed_to(&session, ids));
    let ask = svc.delete_ask(who, id, &see).ok()?;
    Some(json!({"type": "delete_request", "id": id.to_string(), "state": ask.state}))
}
