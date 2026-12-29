//! Issues ("Problem melden", R8): the Swiftly twin of Seerr's `/issue` routes, under
//! `/requests/issues`. Thin mapping over `engine_requests::Requests`; every right (create, view,
//! manage) is checked there. They answer from the built-in service only; with a Seerr connected
//! the issues live in Seerr (`/api/v1/issue`).

use axum::Json;
use axum::extract::{Extension, State};
use axum::routing::{get, post, put};
use engine_core::requests_switch::RequestBackend;
use engine_domain::issues::{Issue, IssueComment, IssueStatus, IssueType};
use engine_domain::requests::RequestKind;
use engine_domain::{EngineError, Id};
use engine_requests::{IssueQuery, IssueView, NewIssue, Requests};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::requests::{actor, backend};
use crate::{Entry, V1State, blocking};

type Svc = Extension<Requests>;
type Out = Result<Json<Value>, ApiError>;
/// Present while a Seerr is connected and its proxy is on.
type Seerr = Option<Extension<std::sync::Arc<engine_api_seerr::Upstream>>>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    vec![
        (
            "/requests/issues",
            &["GET", "POST"],
            get(list).post(create).layer(small),
        ),
        ("/requests/issues/count", &["GET"], get(count)),
        (
            "/requests/issues/comments/{id}",
            &["PUT", "DELETE"],
            put(comment_edit).delete(comment_delete).layer(small),
        ),
        (
            "/requests/issues/{id}",
            &["GET", "DELETE"],
            get(one).delete(remove),
        ),
        (
            "/requests/issues/{id}/comments",
            &["POST"],
            post(comment_add).layer(small),
        ),
        ("/requests/issues/{id}/resolve", &["POST"], post(resolve)),
        ("/requests/issues/{id}/reopen", &["POST"], post(reopen)),
    ]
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

/// The built-in service answers; with Seerr in charge these routes do not exist.
async fn builtin(st: &V1State, svc: &Requests, seerr: &Seerr) -> Result<(), ApiError> {
    if backend(st, svc, seerr.is_some()).await == RequestBackend::Seerr {
        return Err(ApiError(EngineError::NotFound));
    }
    Ok(())
}

fn comment_json(svc: &Requests, c: &IssueComment) -> Value {
    json!({
        "id": c.id.to_string(),
        "userId": c.user_id.to_string(),
        "userName": svc.issue_user_name(c.user_id),
        "message": c.message,
        "createdAt": c.created_at,
        "updatedAt": c.updated_at,
    })
}

fn issue_json(svc: &Requests, i: &Issue, comments: &[IssueComment]) -> Value {
    json!({
        "id": i.id.to_string(),
        "kind": i.kind,
        "tmdbId": i.tmdb_id,
        "title": i.title,
        "poster": i.poster,
        "type": i.issue_type.as_str(),
        "status": i.status.as_str(),
        "season": i.season,
        "episode": i.episode,
        "userId": i.user_id.to_string(),
        "userName": svc.issue_user_name(i.user_id),
        "modifiedBy": i.modified_by.map(|u| u.to_string()),
        "createdAt": i.created_at,
        "updatedAt": i.updated_at,
        "comments": comments.iter().map(|c| comment_json(svc, c)).collect::<Vec<_>>(),
    })
}

/// Says for the writer of every comment in `v` whether they have a picture (`hasAvatar`).
async fn with_pictures(st: &V1State, mut v: Value) -> Out {
    fn mark(c: &engine_core::Core, v: &mut Value) {
        for list in ["issues", "comments"] {
            for x in v
                .get_mut(list)
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                mark(c, x);
            }
        }
        if v.get("message").is_some() {
            let who = v
                .get("userId")
                .and_then(Value::as_str)
                .and_then(|t| t.parse::<Id>().ok());
            v["hasAvatar"] = json!(who.is_some_and(|u| c.avatar(u).is_some()));
        }
    }
    blocking(&st.core, move |c| {
        mark(c, &mut v);
        Ok(Json(v))
    })
    .await
}

fn view_json(svc: &Requests, v: &IssueView) -> Value {
    issue_json(svc, &v.issue, &v.comments)
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ListQuery {
    /// `open` or `resolved`; nothing = both.
    status: Option<String>,
    /// One reporter (those who see everybody's issues only).
    user: Option<Id>,
    /// `modified` = by last change, else by creation.
    sort: Option<String>,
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
    let who = actor(&a);
    let status = match q.status.as_deref() {
        None | Some("") => None,
        Some(s) => Some(
            IssueStatus::parse(s)
                .ok_or_else(|| ApiError(EngineError::invalid("status", "use open or resolved")))?,
        ),
    };
    let query = IssueQuery {
        status,
        created_by: q.user,
        by_modified: q.sort.as_deref() == Some("modified"),
    };
    let take = q.limit.unwrap_or(50).clamp(1, 200) as usize;
    let skip = q.offset.unwrap_or(0) as usize;
    let v = blk(&svc.0, move |s| {
        let (rows, total) = s.list_issues(&who, &query, skip, take)?;
        let issues: Vec<Value> = rows
            .iter()
            .map(|i| {
                let comments = s.issue(&who, i.id).map(|v| v.comments).unwrap_or_default();
                issue_json(s, i, &comments)
            })
            .collect();
        Ok(json!({"issues": issues, "total": total}))
    })
    .await?;
    with_pictures(&st, v).await
}

async fn count(State(st): State<V1State>, a: Authed, svc: Svc, seerr: Seerr) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let c = blk(&svc.0, move |s| s.issue_counts(&who)).await?;
    Ok(Json(json!({
        "total": c.total, "video": c.video, "audio": c.audio, "subtitles": c.subtitles,
        "other": c.other, "open": c.open, "resolved": c.resolved,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateBody {
    kind: RequestKind,
    tmdb_id: i64,
    #[serde(rename = "type")]
    issue_type: String,
    message: String,
    #[serde(default)]
    season: u32,
    #[serde(default)]
    episode: u32,
    /// Report in the name of this user (managers only).
    user: Option<Id>,
}

async fn create(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Json(b): V1Json<CreateBody>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let issue_type = IssueType::parse(&b.issue_type).ok_or_else(|| {
        ApiError(EngineError::invalid(
            "type",
            "use video, audio, subtitles or other",
        ))
    })?;
    let v = svc
        .0
        .create_issue(
            &actor(&a),
            NewIssue {
                kind: b.kind,
                tmdb_id: b.tmdb_id,
                issue_type,
                season: b.season,
                episode: b.episode,
                message: b.message,
                on_behalf: b.user,
            },
        )
        .await?;
    let svc = svc.0.clone();
    with_pictures(&st, view_json(&svc, &v)).await
}

async fn one(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let v = blk(&svc.0, move |s| Ok(view_json(s, &s.issue(&who, id)?))).await?;
    with_pictures(&st, v).await
}

async fn remove(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    blk(&svc.0, move |s| s.delete_issue(&who, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageBody {
    message: String,
}

async fn comment_add(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<MessageBody>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let v = blk(&svc.0, move |s| {
        Ok(view_json(s, &s.comment_issue(&who, id, &b.message)?))
    })
    .await?;
    with_pictures(&st, v).await
}

async fn status(st: V1State, a: Authed, svc: Svc, seerr: Seerr, id: Id, to: IssueStatus) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let v = blk(&svc.0, move |s| {
        Ok(view_json(s, &s.set_issue_status(&who, id, to)?))
    })
    .await?;
    with_pictures(&st, v).await
}

async fn resolve(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
) -> Out {
    status(st, a, svc, seerr, id, IssueStatus::Resolved).await
}

async fn reopen(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
) -> Out {
    status(st, a, svc, seerr, id, IssueStatus::Open).await
}

async fn comment_edit(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<MessageBody>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    let v = blk(&svc.0, move |s| {
        Ok(comment_json(
            s,
            &s.edit_issue_comment(&who, id, &b.message)?,
        ))
    })
    .await?;
    with_pictures(&st, v).await
}

async fn comment_delete(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(id): V1Path<Id>,
) -> Out {
    builtin(&st, &svc.0, &seerr).await?;
    let who = actor(&a);
    blk(&svc.0, move |s| s.delete_issue_comment(&who, id)).await?;
    Ok(Json(json!({"deleted": true})))
}
