//! Remote control on Swiftly v1: the same commands as Jellyfin's `Sessions/{id}/...`, under
//! `/sessions/{id}/...`. The target gets them on its `events` socket as
//! `{"type":"remote","messageType":...,"data":...}` (Jellyfin shape inside). A person controls
//! their own devices, an administrator any. The answer says how many sockets took the message.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use axum::routing::post;
use engine_core::remote::PlayExtras;
use engine_domain::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::extract::{Authed, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking};

#[derive(Deserialize)]
struct CmdPath {
    id: Id,
    command: String,
}

type Out = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(64 * 1024);
    vec![
        ("/sessions/{id}/playing", &["POST"], post(play).layer(small)),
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
        ("/sessions/{id}/command/{command}", &["POST"], post(named)),
        ("/sessions/{id}/system/{command}", &["POST"], post(named)),
        (
            "/sessions/{id}/message",
            &["POST"],
            post(message).layer(small),
        ),
        (
            "/sessions/{id}/viewing",
            &["POST"],
            post(viewing).layer(small),
        ),
    ]
}

fn delivered(n: usize) -> Json<Value> {
    Json(json!({"delivered": n}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayBody {
    item_ids: Vec<Id>,
    #[serde(default = "now_cmd")]
    play_command: String,
    start_position_ticks: Option<i64>,
    media_source_id: Option<String>,
    audio_stream_index: Option<i32>,
    subtitle_stream_index: Option<i32>,
    start_index: Option<i32>,
}

fn now_cmd() -> String {
    "PlayNow".to_owned()
}

async fn play(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<PlayBody>,
) -> Out {
    let s = a.session;
    let x = PlayExtras {
        start_position_ticks: b.start_position_ticks,
        media_source_id: b.media_source_id,
        audio_stream_index: b.audio_stream_index,
        subtitle_stream_index: b.subtitle_stream_index,
        start_index: b.start_index,
    };
    let n = blocking(&st.core, move |c| {
        c.remote_play(&s, id, &b.item_ids, &b.play_command, &x)
    })
    .await?;
    Ok(delivered(n))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeekQuery {
    seek_position_ticks: Option<i64>,
}

async fn playstate(
    State(st): State<V1State>,
    a: Authed,
    V1Path(CmdPath { id, command }): V1Path<CmdPath>,
    V1Query(q): V1Query<SeekQuery>,
) -> Out {
    let s = a.session;
    let n = blocking(&st.core, move |c| {
        c.remote_playstate(&s, id, &command, q.seek_position_ticks)
    })
    .await?;
    Ok(delivered(n))
}

#[derive(Deserialize)]
struct CommandBody {
    name: String,
    #[serde(default)]
    arguments: BTreeMap<String, String>,
}

async fn command(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<CommandBody>,
) -> Out {
    let s = a.session;
    let n = blocking(&st.core, move |c| {
        c.remote_command(&s, id, &b.name, b.arguments)
    })
    .await?;
    Ok(delivered(n))
}

async fn named(
    State(st): State<V1State>,
    a: Authed,
    V1Path(CmdPath { id, command: name }): V1Path<CmdPath>,
) -> Out {
    let s = a.session;
    let n = blocking(&st.core, move |c| {
        c.remote_command(&s, id, &name, BTreeMap::new())
    })
    .await?;
    Ok(delivered(n))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageBody {
    #[serde(default)]
    header: String,
    #[serde(default)]
    text: String,
    timeout_ms: Option<i64>,
}

async fn message(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<MessageBody>,
) -> Out {
    let s = a.session;
    let n = blocking(&st.core, move |c| {
        c.remote_message(&s, id, &b.header, &b.text, b.timeout_ms)
    })
    .await?;
    Ok(delivered(n))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ViewingBody {
    item_type: String,
    item_id: String,
    item_name: String,
}

async fn viewing(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(b): V1Json<ViewingBody>,
) -> Out {
    let s = a.session;
    let n = blocking(&st.core, move |c| {
        c.remote_viewing(&s, id, &b.item_type, &b.item_id, &b.item_name)
    })
    .await?;
    Ok(delivered(n))
}
