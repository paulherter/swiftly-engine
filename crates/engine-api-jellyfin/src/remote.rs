//! Remote control: `POST /Sessions/{id}/Playing`, `Playing/{command}`, `Command`,
//! `Command/{command}`, `System/{command}`, `Message`, `Viewing`. The message goes to the
//! target's `/socket` in Jellyfin's shape; a person controls their own devices, an
//! administrator any (the rule is in `Core::remote_target`). 204 even when the device has no
//! socket right now, like Jellyfin.

use std::collections::BTreeMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use engine_core::remote::PlayExtras;
use engine_domain::Id;
use serde_json::Value;

use crate::ci::PId;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

#[derive(serde::Deserialize)]
struct CmdPath {
    id: PId,
    command: String,
}

type ApiResult<T> = Result<T, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/sessions/{id}/playing", &["POST"], post(play)),
        (
            "/sessions/{id}/playing/{command}",
            &["POST"],
            post(playstate),
        ),
        (
            "/sessions/{id}/command",
            &["POST"],
            post(command).layer(small),
        ),
        (
            "/sessions/{id}/command/{command}",
            &["POST"],
            post(command_named),
        ),
        (
            "/sessions/{id}/system/{command}",
            &["POST"],
            post(command_named),
        ),
        (
            "/sessions/{id}/message",
            &["POST"],
            post(message).layer(small),
        ),
        ("/sessions/{id}/viewing", &["POST"], post(viewing)),
    ]
}

fn object(body: &Bytes) -> ApiResult<serde_json::Map<String, Value>> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err(bad_request("expected a JSON object")),
    }
}

fn field<'a>(o: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a Value> {
    o.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

async fn play(
    State(st): State<AppState>,
    a: Authed,
    Path(PId(id)): Path<PId>,
) -> ApiResult<StatusCode> {
    let q = &a.query;
    let items: Vec<Id> = q
        .get("itemids")
        .ok_or_else(|| bad_request("itemIds is required"))?
        .split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| Id::from_hex(p.trim()).map_err(|_| bad_request("invalid item id")))
        .collect::<Result<_, _>>()?;
    let command = q
        .get("playcommand")
        .ok_or_else(|| bad_request("playCommand is required"))?
        .to_owned();
    let num = |k: &str| q.get(k).and_then(|v| v.parse::<i64>().ok());
    let x = PlayExtras {
        start_position_ticks: num("startpositionticks"),
        media_source_id: q.get("mediasourceid").map(str::to_owned),
        audio_stream_index: num("audiostreamindex").and_then(|v| i32::try_from(v).ok()),
        subtitle_stream_index: num("subtitlestreamindex").and_then(|v| i32::try_from(v).ok()),
        start_index: num("startindex").and_then(|v| i32::try_from(v).ok()),
    };
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remote_play(&s, id, &items, &command, &x)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn playstate(
    State(st): State<AppState>,
    Path(CmdPath {
        id: PId(id),
        command,
    }): Path<CmdPath>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let ticks = a
        .query
        .get("seekpositionticks")
        .and_then(|v| v.parse::<i64>().ok());
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remote_playstate(&s, id, &command, ticks)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn command(
    State(st): State<AppState>,
    a: Authed,
    Path(PId(id)): Path<PId>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let o = object(&body)?;
    let name = field(&o, "name")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_request("Name is required"))?
        .to_owned();
    let args: BTreeMap<String, String> = field(&o, "arguments")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v.as_str().map_or_else(|| v.to_string(), str::to_owned),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    let s = a.session;
    blocking(&st.core, move |c| c.remote_command(&s, id, &name, args)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn command_named(
    State(st): State<AppState>,
    Path(CmdPath {
        id: PId(id),
        command: name,
    }): Path<CmdPath>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remote_command(&s, id, &name, BTreeMap::new())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn message(
    State(st): State<AppState>,
    a: Authed,
    Path(PId(id)): Path<PId>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let o = object(&body)?;
    let text_of = |k: &str| {
        field(&o, k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let (header, text) = (text_of("header"), text_of("text"));
    let timeout = field(&o, "timeoutms").and_then(Value::as_i64);
    let s = a.session;
    blocking(&st.core, move |c| {
        c.remote_message(&s, id, &header, &text, timeout)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn viewing(
    State(st): State<AppState>,
    a: Authed,
    Path(PId(id)): Path<PId>,
) -> ApiResult<StatusCode> {
    let q = &a.query;
    let get = |k: &str| {
        q.get(k)
            .map(str::to_owned)
            .ok_or_else(|| bad_request("itemType, itemId and itemName are required"))
    };
    let (t, i, n) = (get("itemtype")?, get("itemid")?, get("itemname")?);
    let s = a.session;
    blocking(&st.core, move |c| c.remote_viewing(&s, id, &t, &i, &n)).await?;
    Ok(StatusCode::NO_CONTENT)
}
