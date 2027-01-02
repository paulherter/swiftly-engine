//! Deleting a title of the library with its files: `GET /items/{id}/delete-offer`, `GET /items/{id}/delete-preview` and `POST /items/{id}/delete`, for
//! administrators (docs/API.md). Every rule and every sentence lives in `engine_requests`; while this version keeps deleting shut
//! both answer `delete_locked`, and nobody is asked.

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use engine_core::requests_switch::RequestBackend;
use engine_domain::EngineError;
use engine_requests::{
    Actor, DeleteCode, Refusal, Requests, Said, Sight, TitleDeleted, TitlePreview,
};
use serde::Deserialize;
use serde_json::json;

use crate::error::{ApiError, current_request_id};
use crate::extract::{Authed, V1Path};
use crate::requests::{RawId, actor, backend, local_id};
use crate::{Entry, V1State};

type Svc = Extension<Requests>;
/// So many files can be confirmed at once.
const MOST_FILES: usize = 20_000;

type Seerr = Option<Extension<std::sync::Arc<engine_api_seerr::Upstream>>>;

pub(crate) fn routes() -> Vec<Entry> {
    // The ids of a show with very many seasons in every version, and of `MOST_FILES` files.
    let small = axum::extract::DefaultBodyLimit::max(1024 * 1024);
    vec![
        ("/items/{id}/delete-offer", &["GET"], get(offer)),
        ("/items/{id}/delete-preview", &["GET"], get(preview)),
        ("/items/{id}/delete", &["POST"], post(delete).layer(small)),
    ]
}

/// The answer to what was not done: the error body of v1, with the values of its sentence.
pub(crate) struct Refused(pub Refusal);

impl From<EngineError> for Refused {
    fn from(e: EngineError) -> Self {
        Refused(Refusal::Engine(e))
    }
}

impl From<ApiError> for Refused {
    fn from(e: ApiError) -> Self {
        e.0.into()
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let s = match self.0 {
            Refusal::Engine(e) => return ApiError(e).into_response(),
            Refusal::Said(s) => s,
        };
        let status = match s.code {
            DeleteCode::DeleteChanged | DeleteCode::DeleteRunning | DeleteCode::ListChanged => {
                StatusCode::CONFLICT
            }
            _ => StatusCode::BAD_REQUEST,
        };
        let number = delete_number(&s);
        tracing::warn!(number, code = s.code.as_str(), "delete refused");
        let body = json!({
            "code": s.code,
            "values": s.values,
            "message": message(&s),
            "requestId": current_request_id(),
            "number": number,
        });
        (status, Json(body)).into_response()
    }
}

/// The number of a refusal; a silent service or a wrong key has the one of that service.
fn delete_number(s: &Said) -> Option<&'static str> {
    let service = s.values.as_ref().and_then(|v| v.get("service")?.as_str());
    let what = match s.code {
        DeleteCode::ServiceSilent | DeleteCode::ServiceGone => "silent",
        DeleteCode::ServiceKey => "key",
        _ => "",
    };
    let case = format!("{}.{what}", service.unwrap_or_default().to_lowercase());
    crate::error_numbers::number(s.code.as_str(), &case)
}

/// The sentence for the person who asked for the delete. While another delete of the title runs "nothing was deleted" would be wrong,
/// and one sentence says it already.
fn message(s: &Said) -> String {
    match s.code {
        DeleteCode::DeleteRunning | DeleteCode::FilePlaceUnclear => s.text.clone(),
        _ => format!("{} Es wurde nichts gelöscht.", s.text),
    }
}

/// Who may, before anything else is looked at; then whether the requests are ours at all.
async fn gate(st: &V1State, svc: &Requests, seerr: &Seerr, who: &Actor) -> Result<(), Refused> {
    svc.may_delete_titles(who).map_err(Refused)?;
    if backend(st, svc, seerr.is_some()).await == RequestBackend::BuiltIn {
        Ok(())
    } else {
        Err(Refused(Refusal::elsewhere()))
    }
}

/// What the limits of the person hide: an administrator can have some, too. A key of the API sees everything.
pub(crate) fn sight(st: &V1State, a: &Authed) -> Sight {
    let (core, session) = (st.core.clone(), a.session.clone());
    std::sync::Arc::new(move |ids| core.closed_to(&session, ids))
}

/// Whether a page shows "Löschen" for this title.
async fn offer(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Result<Json<serde_json::Value>, Refused> {
    let who = actor(&a);
    gate(&st, &svc.0, &seerr, &who).await?;
    let id = local_id(&id).map_err(|e| e.0)?;
    let offered = svc.0.delete_offered(&who, id, &sight(&st, &a)).await;
    Ok(Json(json!({"offered": offered.map_err(Refused)?})))
}

async fn preview(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
) -> Result<Json<TitlePreview>, Refused> {
    let who = actor(&a);
    gate(&st, &svc.0, &seerr, &who).await?;
    let id = local_id(&id).map_err(|e| e.0)?;
    svc.0
        .preview_title(&who, id, &sight(&st, &a))
        .await
        .map(Json)
        .map_err(Refused)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Body {
    pub fingerprint: String,
    pub parts: Vec<String>,
    pub files: Vec<String>,
}

/// An app from before the list does not send what the person saw going: it deletes nothing, whatever else it says.
pub(crate) fn read(body: &[u8]) -> Result<Body, Refused> {
    let odd = |_| EngineError::invalid("body", "fingerprint, parts and files, nothing else");
    let v: serde_json::Value = serde_json::from_slice(body).map_err(odd)?;
    if v.as_object().is_some_and(|o| !o.contains_key("files")) {
        return Err(Refused(Refusal::without_list()));
    }
    let b: Body = serde_json::from_value(v).map_err(odd)?;
    if b.files.len() > MOST_FILES {
        return Err(EngineError::invalid("files", "at most 20,000").into());
    }
    Ok(b)
}

async fn delete(
    State(st): State<V1State>,
    a: Authed,
    svc: Svc,
    seerr: Seerr,
    V1Path(RawId(id)): V1Path<RawId>,
    body: axum::body::Bytes,
) -> Result<Json<TitleDeleted>, Refused> {
    let who = actor(&a);
    gate(&st, &svc.0, &seerr, &who).await?;
    let id = local_id(&id).map_err(|e| e.0)?;
    let b = read(&body)?;
    svc.0
        .delete_title(
            &who,
            id,
            &b.fingerprint,
            &b.parts,
            &b.files,
            &sight(&st, &a),
        )
        .await
        .map(Json)
        .map_err(Refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_without_the_list_is_named_before_anything_else() {
        let of = |v: serde_json::Value| read(v.to_string().as_bytes());
        for old in [
            json!({"fingerprint": "x", "parts": ["y"]}),
            json!({"parts": 3, "more": true}),
            json!({}),
        ] {
            let Err(Refused(Refusal::Said(s))) = of(old) else {
                panic!("taken, or refused for something else");
            };
            assert_eq!(s.code, DeleteCode::ListMissing);
        }
        assert!(of(json!({"fingerprint": "x", "parts": ["y"], "files": []})).is_ok());
        let many = vec!["a"; MOST_FILES + 1];
        for odd in [
            json!([]),
            json!({"fingerprint": "x", "parts": ["y"], "files": null}),
            json!({"fingerprint": "x", "parts": ["y"], "files": [1]}),
            json!({"fingerprint": "x", "parts": ["y"], "files": [], "more": 1}),
            json!({"fingerprint": "x", "parts": ["y"], "files": many}),
        ] {
            assert!(matches!(of(odd), Err(Refused(Refusal::Engine(_)))));
        }
    }

    #[test]
    fn nothing_deleted_is_said_once_and_never_while_a_delete_runs() {
        let of = |code: DeleteCode| {
            let said = Said {
                code,
                values: None,
                text: code.sentence().into(),
            };
            message(&said)
        };
        assert_eq!(
            of(DeleteCode::ServiceBusy),
            "{service} arbeitet gerade an diesem Titel. Warte einen Moment. Es wurde nichts gelöscht."
        );
        for code in [DeleteCode::DeleteRunning, DeleteCode::FilePlaceUnclear] {
            assert_eq!(of(code), code.sentence());
        }
    }
}
