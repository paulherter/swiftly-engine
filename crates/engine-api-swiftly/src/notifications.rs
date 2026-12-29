//! Notification targets (HOOK-1): `GET/POST /admin/notifications`, `PATCH/DELETE
//! /admin/notifications/{id}` and `POST /admin/notifications/{id}/test`. Thin mapping over
//! `engine_notify::Notify`; the address is only ever sent in (never back, only a masked hint).

use axum::Json;
use axum::extract::Extension;
use axum::routing::{get, patch, post};
use engine_domain::{EngineError, Id, NotifyEvent, NotifyKind};
use engine_notify::{Notify, TargetInput, TargetPatch};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Entry;
use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path};

type Svc = Extension<Notify>;
type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    vec![
        (
            "/admin/notifications",
            &["GET", "POST"],
            get(list).post(create).layer(small),
        ),
        (
            "/admin/notifications/{id}",
            &["PATCH", "DELETE"],
            patch(update).delete(remove).layer(small),
        ),
        ("/admin/notifications/{id}/test", &["POST"], post(test)),
        (
            "/notifications/mine",
            &["GET", "POST"],
            get(own_list).post(own_create).layer(small),
        ),
        (
            "/notifications/mine/{id}",
            &["PATCH", "DELETE"],
            patch(own_update).delete(own_remove).layer(small),
        ),
        ("/notifications/mine/{id}/test", &["POST"], post(own_test)),
    ]
}

fn admin(a: &Authed) -> bool {
    a.session.user.policy.is_administrator && !a.session.device.pin_login
}

async fn blk<T: Send + 'static>(
    svc: &Notify,
    f: impl FnOnce(&Notify) -> engine_domain::Result<T> + Send + 'static,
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

async fn list(a: Authed, svc: Svc) -> Out {
    let adm = admin(&a);
    let targets = blk(&svc.0, move |s| s.list(adm)).await?;
    Ok(Json(json!({
        "targets": targets,
        "kinds": NotifyKind::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "events": NotifyEvent::ALL.iter().map(|e| e.as_str()).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBody {
    name: String,
    kind: String,
    /// The address of the webhook.
    #[serde(default)]
    url: String,
    events: Vec<String>,
    #[serde(default = "yes")]
    enabled: bool,
    language: Option<String>,
    poster_base: Option<String>,
}

fn yes() -> bool {
    true
}

async fn create(a: Authed, svc: Svc, V1Json(b): V1Json<CreateBody>) -> Out {
    let adm = admin(&a);
    let v = blk(&svc.0, move |s| {
        s.create(
            adm,
            TargetInput {
                name: b.name,
                kind: b.kind,
                url: b.url,
                events: b.events,
                enabled: b.enabled,
                language: b.language,
                poster_base: b.poster_base,
            },
        )
    })
    .await?;
    ok(&v)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchBody {
    name: Option<String>,
    url: Option<String>,
    events: Option<Vec<String>>,
    enabled: Option<bool>,
    language: Option<String>,
    poster_base: Option<String>,
}

async fn update(a: Authed, svc: Svc, V1Path(id): V1Path<Id>, V1Json(b): V1Json<PatchBody>) -> Out {
    let adm = admin(&a);
    let v = blk(&svc.0, move |s| {
        s.update(
            adm,
            id,
            TargetPatch {
                name: b.name,
                url: b.url,
                events: b.events,
                enabled: b.enabled,
                language: b.language,
                poster_base: b.poster_base,
            },
        )
    })
    .await?;
    ok(&v)
}

async fn remove(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let adm = admin(&a);
    blk(&svc.0, move |s| s.delete(adm, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn test(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let r = svc.0.test(admin(&a), id).await.map_err(ApiError)?;
    ok(&r)
}

// ---- a user's own targets ----

async fn own_list(a: Authed, svc: Svc) -> Out {
    let me = a.session.user.id;
    let targets = blk(&svc.0, move |s| s.list_own(me)).await?;
    // Users may listen to the request and issue events only.
    let events: Vec<_> = NotifyEvent::ALL
        .iter()
        .filter(|e| e.for_users())
        .map(|e| e.as_str())
        .collect();
    let kinds: Vec<_> = NotifyKind::ALL
        .iter()
        // The webhook is an admin integration; users have no kind of their own yet.
        .filter(|k| !matches!(k, NotifyKind::Webhook))
        .map(|k| k.as_str())
        .collect();
    Ok(Json(
        json!({"targets": targets, "kinds": kinds, "events": events}),
    ))
}

async fn own_create(a: Authed, svc: Svc, V1Json(b): V1Json<CreateBody>) -> Out {
    let me = a.session.user.id;
    let v = blk(&svc.0, move |s| {
        s.create_own(
            me,
            TargetInput {
                name: b.name,
                kind: b.kind,
                url: b.url,
                events: b.events,
                enabled: b.enabled,
                language: b.language,
                poster_base: None,
            },
        )
    })
    .await?;
    ok(&v)
}

async fn own_update(
    a: Authed,
    svc: Svc,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<PatchBody>,
) -> Out {
    let me = a.session.user.id;
    let v = blk(&svc.0, move |s| {
        s.update_own(
            me,
            id,
            TargetPatch {
                name: b.name,
                url: b.url,
                events: b.events,
                enabled: b.enabled,
                language: b.language,
                poster_base: None,
            },
        )
    })
    .await?;
    ok(&v)
}

async fn own_remove(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let me = a.session.user.id;
    blk(&svc.0, move |s| s.delete_own(me, id)).await?;
    Ok(Json(json!({"deleted": true})))
}

async fn own_test(a: Authed, svc: Svc, V1Path(id): V1Path<Id>) -> Out {
    let r = svc
        .0
        .test_own(a.session.user.id, id)
        .await
        .map_err(ApiError)?;
    ok(&r)
}
