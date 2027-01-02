//! Jellyfin routes for user data, sessions, API keys, accounts and devices. Thin: each handler
//! checks the `userId` it was given (SEC-52) and calls one `engine-core` use case.

use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use engine_core::{DataPatch, NextUpQuery, PlayExtra, ProgressKind, ProgressReport, SessionView};
use engine_domain::{EngineError, Id, Policy};
use serde_json::{Value, json};
use swiftly_proto::item::{BaseItemDto, QueryResult, UserItemDataDto};
use swiftly_proto::time::format_unix_ms;

use crate::ci::{PId, PKey, Q};
use crate::dto::{self, Fields};
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, blocking};

type ApiResult<T> = Result<T, ApiError>;
type Data = Json<UserItemDataDto>;

const NO_ID: &str = "00000000000000000000000000000000";

// ---- played, favorite, rating ----

macro_rules! item_routes {
    ($new:ident, $legacy:ident, $inner:ident) => {
        pub async fn $new(
            State(st): State<AppState>,
            Path(PId(item)): Path<PId>,
            mut a: Authed,
        ) -> ApiResult<Data> {
            a.check_user(a.query.id("userid")?).await?;
            $inner(st, a, item).await
        }

        pub async fn $legacy(
            State(st): State<AppState>,
            Path((PId(uid), PId(item))): Path<(PId, PId)>,
            mut a: Authed,
        ) -> ApiResult<Data> {
            a.check_user(Some(uid)).await?;
            $inner(st, a, item).await
        }
    };
}

async fn data_of(st: &AppState, v: engine_core::ItemView) -> ApiResult<Data> {
    let _ = st;
    Ok(Json(dto::user_data(&v)))
}

async fn mark_played(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    // `datePlayed`: a listen that happened offline is counted at its own time.
    let at = a.query.get("dateplayed").and_then(crate::livetv::parse_iso);
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_played(&s, item, true, at)).await?;
    data_of(&st, v).await
}

async fn mark_unplayed(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_played(&s, item, false, None)).await?;
    data_of(&st, v).await
}

/// A live channel is not a library item: its favourite flag lives in the user data under `live:<id>`.
async fn live_favorite(st: &AppState, a: &Authed, item: Id, on: bool) -> ApiResult<Option<Data>> {
    let s = a.session.clone();
    let done = blocking(&st.core, move |c| c.livetv_set_favorite(&s, item, on)).await?;
    if !done {
        return Ok(None);
    }
    Ok(Some(Json(UserItemDataDto {
        playback_position_ticks: crate::dto::ticks(0),
        play_count: 0,
        is_favorite: on,
        played: false,
        key: item.to_string(),
        item_id: item,
        likes: None,
        rating: None,
        played_percentage: None,
        unplayed_item_count: None,
        last_played_date: None,
    })))
}

async fn mark_favorite(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    if let Some(d) = live_favorite(&st, &a, item, true).await? {
        return Ok(d);
    }
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_favorite(&s, item, true)).await?;
    data_of(&st, v).await
}

async fn unmark_favorite(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    if let Some(d) = live_favorite(&st, &a, item, false).await? {
        return Ok(d);
    }
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_favorite(&s, item, false)).await?;
    data_of(&st, v).await
}

async fn rate(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    let likes = a.query.bool("likes");
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_rating(&s, item, likes)).await?;
    data_of(&st, v).await
}

async fn unrate(st: AppState, a: Authed, item: Id) -> ApiResult<Data> {
    let s = a.session;
    let v = blocking(&st.core, move |c| c.set_rating(&s, item, None)).await?;
    data_of(&st, v).await
}

item_routes!(played_post, played_post_of, mark_played);
item_routes!(played_delete, played_delete_of, mark_unplayed);
item_routes!(favorite_post, favorite_post_of, mark_favorite);
item_routes!(favorite_delete, favorite_delete_of, unmark_favorite);
item_routes!(rating_post, rating_post_of, rate);
item_routes!(rating_delete, rating_delete_of, unrate);

/// Keys of a JSON object, lower-cased (the clients disagree on case).
fn lower(v: Value) -> HashMap<String, Value> {
    match v {
        Value::Object(m) => m.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect(),
        _ => HashMap::new(),
    }
}

pub(crate) fn body_map(body: &Bytes) -> ApiResult<HashMap<String, Value>> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(HashMap::new());
    }
    let v: Value = serde_json::from_slice(body).map_err(|_| bad_request("invalid JSON body"))?;
    // A client that posts `null` for "nothing" is fine.
    if v.is_null() {
        return Ok(HashMap::new());
    }
    if !v.is_object() {
        return Err(bad_request("expected an object"));
    }
    Ok(lower(v))
}

/// `POST /UserItems/{id}/UserData` (`UpdateUserItemDataDto`).
async fn patch_data(st: AppState, a: Authed, item: Id, body: Bytes) -> ApiResult<StatusCode> {
    let m = body_map(&body)?;
    let ticks = |k: &str| m.get(k).and_then(Value::as_i64).map(|t| t / 10_000);
    let mut patch = DataPatch {
        played: m.get("played").and_then(Value::as_bool),
        is_favorite: m.get("isfavorite").and_then(Value::as_bool),
        position_ms: ticks("playbackpositionticks"),
        play_count: m
            .get("playcount")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        rating: m.get("rating").map(Value::as_f64),
        // `null` clears the date, a date sets it (the player sends it to back-date a listen).
        last_played_at: match m.get("lastplayeddate") {
            Some(Value::Null) => Some(None),
            Some(Value::String(t)) => crate::livetv::parse_iso(t).map(Some),
            _ => None,
        },
        dismissed: false,
    };
    let s = a.session;
    blocking(&st.core, move |c| {
        let (item, position) = c.whole_film(item, None, patch.position_ms, false)?;
        patch.position_ms = position;
        c.patch_user_data(&s, item, patch)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /UserItems/{id}/UserData`: the user's own data of one item.
pub async fn userdata_get(
    State(st): State<AppState>,
    Path(PId(item)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Data> {
    a.check_user(a.query.id("userid")?).await?;
    let s = a.session;
    let v = blocking(&st.core, move |c| c.item(&s, item)).await?;
    data_of(&st, v).await
}

pub async fn userdata_get_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(item))): Path<(PId, PId)>,
    mut a: Authed,
) -> ApiResult<Data> {
    a.check_user(Some(uid)).await?;
    let s = a.session;
    let v = blocking(&st.core, move |c| c.item(&s, item)).await?;
    data_of(&st, v).await
}

pub async fn userdata_post(
    State(st): State<AppState>,
    Path(PId(item)): Path<PId>,
    mut a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    a.check_user(a.query.id("userid")?).await?;
    patch_data(st, a, item, body).await
}

pub async fn userdata_post_of(
    State(st): State<AppState>,
    Path((PId(uid), PId(item))): Path<(PId, PId)>,
    mut a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    a.check_user(Some(uid)).await?;
    patch_data(st, a, item, body).await
}

// ---- next up, latest ----

fn items(st: &AppState, views: &[engine_core::ItemView], fields: &Fields) -> Vec<BaseItemDto> {
    views
        .iter()
        .filter_map(|v| crate::handlers::list_dto(st, v, fields))
        .collect()
}

pub async fn next_up(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let q = NextUpQuery {
        series: a.query.id("seriesid")?,
        parent: a.query.id("parentid")?,
        limit: a.query.u32("limit")?.unwrap_or(20),
        start: a.query.u32("startindex")?.unwrap_or(0),
        enable_resumable: a.query.bool("enableresumable").unwrap_or(true),
        // Jellyfin `nextUpDateCutoff`: series last watched before it are left out.
        date_cutoff: a
            .query
            .get("nextupdatecutoff")
            .and_then(crate::livetv::parse_iso),
        rewatching: a.query.bool("enablerewatching").unwrap_or(false),
    };
    let start = i64::from(q.start);
    let fields = crate::handlers::list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let v = blocking(&st.core, move |c| c.next_up_ex(&s, &q)).await?;
    let v = crate::handlers::with_path_sources(&st, &who, &fields, v).await?;
    let list = items(&st, &v, &fields);
    Ok(Json(QueryResult {
        total_record_count: start + list.len() as i64,
        start_index: Some(start),
        items: list,
    }))
}

/// `GET /Shows/Upcoming`: episodes that premiere from yesterday on, soonest first.
pub async fn upcoming(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    let parent = a.query.id("parentid")?;
    let start = a.query.u32("startindex")?.unwrap_or(0);
    let limit = a.query.u32("limit")?.unwrap_or(20);
    let fields = crate::handlers::list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let v = blocking(&st.core, move |c| c.upcoming(&s, parent, start, limit)).await?;
    let v = crate::handlers::with_path_sources(&st, &who, &fields, v).await?;
    let list = items(&st, &v, &fields);
    Ok(Json(QueryResult {
        total_record_count: i64::from(start) + list.len() as i64,
        start_index: Some(i64::from(start)),
        items: list,
    }))
}

/// `GET /Items/Suggestions`: unfinished titles, a fresh mix per day. `Type` (or `MediaType`)
/// narrows the kinds; music albums are included by default.
pub async fn suggestions(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    suggestions_inner(st, a).await
}

pub async fn suggestions_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    suggestions_inner(st, a).await
}

async fn suggestions_inner(st: AppState, a: Authed) -> ApiResult<Json<QueryResult<BaseItemDto>>> {
    use engine_domain::ItemKind;
    // Both spellings: `Type=Movie&Type=Series` (SDKs) and `Type=Movie,Episode` (Kodi).
    let split = |k: &str| -> Vec<String> {
        a.query
            .list(k)
            .iter()
            .flat_map(|v| v.split(',').map(|t| t.trim().to_owned()))
            .collect()
    };
    let mut kinds = crate::dto::item_kinds(&split("type"));
    if kinds.is_empty() {
        for m in split("mediatype") {
            match m.to_ascii_lowercase().as_str() {
                "audio" => kinds.extend([ItemKind::Album, ItemKind::Track]),
                "video" => kinds.extend([ItemKind::Movie, ItemKind::Series]),
                _ => {}
            }
        }
    }
    let start = a.query.u32("startindex")?.unwrap_or(0);
    let limit = a.query.u32("limit")?.unwrap_or(10);
    let fields = crate::handlers::list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let v = blocking(&st.core, move |c| c.suggestions(&s, &kinds, start, limit)).await?;
    let v = crate::handlers::with_path_sources(&st, &who, &fields, v).await?;
    let list = items(&st, &v, &fields);
    Ok(Json(QueryResult {
        total_record_count: i64::from(start) + list.len() as i64,
        start_index: Some(i64::from(start)),
        items: list,
    }))
}

pub async fn latest(
    State(st): State<AppState>,
    mut a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    a.check_user(a.query.id("userid")?).await?;
    latest_inner(st, a).await
}

pub async fn latest_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    mut a: Authed,
) -> ApiResult<Json<Vec<BaseItemDto>>> {
    a.check_user(Some(uid)).await?;
    latest_inner(st, a).await
}

async fn latest_inner(st: AppState, a: Authed) -> ApiResult<Json<Vec<BaseItemDto>>> {
    let wants = a.query.list("includeitemtypes");
    let query = engine_core::LatestQuery {
        parent: a.query.id("parentid")?,
        limit: a.query.u32("limit")?.unwrap_or(20),
        group: a.query.bool("groupitems").unwrap_or(true),
        kinds: crate::dto::item_kinds(&wants),
        is_played: a.query.bool("isplayed"),
    };
    if query.kinds.is_empty() && !wants.is_empty() {
        return Ok(Json(Vec::new()));
    }
    let fields = crate::handlers::list_fields(&a);
    let (s, who) = (a.session.clone(), a.session);
    let v = blocking(&st.core, move |c| c.latest_of(&s, &query)).await?;
    let v = crate::handlers::with_path_sources(&st, &who, &fields, v).await?;
    Ok(Json(items(&st, &v, &fields)))
}

// ---- playing reports with player state ----

fn method_of(m: Option<swiftly_proto::PlayMethod>) -> Option<String> {
    m.and_then(|m| serde_json::to_value(m).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
}

pub fn extra_of(i: &swiftly_proto::playstate::PlaybackStartInfo) -> PlayExtra {
    PlayExtra {
        paused: i.is_paused,
        muted: i.is_muted,
        volume: i.volume_level,
        can_seek: i.can_seek,
        method: method_of(i.play_method),
        play_session_id: i.play_session_id.clone(),
        media_source: i.media_source_id,
        audio_index: i.audio_stream_index,
        subtitle_index: i.subtitle_stream_index,
        ..PlayExtra::default()
    }
}

/// What a music player adds to its reports so another device can show and steer its queue:
/// `RepeatMode`, `PlaybackOrder`, `PlaylistItemId` and `NowPlayingQueue` (`[{Id, PlaylistItemId}]`).
/// Read leniently from the raw body: a queue entry that makes no sense is skipped, never a failed
/// report.
pub fn with_queue(mut extra: PlayExtra, body: &[u8]) -> PlayExtra {
    let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(body) else {
        return extra;
    };
    let field = |name: &str| {
        o.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    };
    let word = |name: &str, allowed: &[&'static str]| {
        let v = field(name)?.as_str()?;
        allowed
            .iter()
            .find(|a| a.eq_ignore_ascii_case(v))
            .map(|a| (*a).to_owned())
    };
    extra.repeat_mode = word("RepeatMode", &["RepeatNone", "RepeatAll", "RepeatOne"]);
    extra.playback_order = word("PlaybackOrder", &["Default", "Shuffle"]);
    let entry = |v: &Value| {
        v.as_str()
            .filter(|t| !t.is_empty() && t.len() <= 64)
            .map(str::to_owned)
    };
    extra.playlist_item_id = field("PlaylistItemId").and_then(entry);
    if let Some(Value::Array(list)) = field("NowPlayingQueue") {
        extra.queue = list
            .iter()
            .filter_map(|e| {
                let id = Id::from_hex(e.get("Id")?.as_str()?).ok()?;
                Some((
                    id,
                    e.get("PlaylistItemId").and_then(entry).unwrap_or_default(),
                ))
            })
            .take(PlayExtra::MAX_QUEUE)
            .collect();
    }
    extra
}

fn i64_q(q: &Q, key: &str) -> Option<i64> {
    q.get(key).and_then(|v| v.parse().ok())
}

async fn playing_item(
    st: AppState,
    a: Authed,
    kind: ProgressKind,
    item: Id,
) -> ApiResult<StatusCode> {
    let q = &a.query;
    let extra = PlayExtra {
        paused: q.bool("ispaused").unwrap_or(false),
        muted: q.bool("ismuted").unwrap_or(false),
        volume: q.u32("volumelevel")?.and_then(|v| i32::try_from(v).ok()),
        can_seek: q.bool("canseek").unwrap_or(false),
        method: q.get("playmethod").map(str::to_owned),
        play_session_id: q.get("playsessionid").map(str::to_owned),
        media_source: q.id("mediasourceid").ok().flatten(),
        audio_index: i64_q(q, "audiostreamindex").and_then(|v| i32::try_from(v).ok()),
        subtitle_index: i64_q(q, "subtitlestreamindex").and_then(|v| i32::try_from(v).ok()),
        ..PlayExtra::default()
    };
    let position_ms = i64_q(q, "positionticks").map(|t| t / 10_000);
    let source = q.id("mediasourceid")?;
    let s = a.session;
    blocking(&st.core, move |c| {
        let (item, position_ms) =
            c.whole_film(item, source, position_ms, kind == ProgressKind::Start)?;
        let report = ProgressReport {
            kind,
            item,
            position_ms,
        };
        c.report_progress_ex(&s, report, extra)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

macro_rules! playing_routes {
    ($new:ident, $legacy:ident, $kind:expr) => {
        pub async fn $new(
            State(st): State<AppState>,
            Path(PId(item)): Path<PId>,
            a: Authed,
        ) -> ApiResult<StatusCode> {
            playing_item(st, a, $kind, item).await
        }

        pub async fn $legacy(
            State(st): State<AppState>,
            Path((PId(uid), PId(item))): Path<(PId, PId)>,
            mut a: Authed,
        ) -> ApiResult<StatusCode> {
            a.check_user(Some(uid)).await?;
            playing_item(st, a, $kind, item).await
        }
    };
}

playing_routes!(
    playing_item_start,
    playing_item_start_of,
    ProgressKind::Start
);
playing_routes!(
    playing_item_progress,
    playing_item_progress_of,
    ProgressKind::Progress
);
playing_routes!(playing_item_stop, playing_item_stop_of, ProgressKind::Stop);

/// `POST /Sessions/Playing/Ping?playSessionId=`: a paused player says it is still there, so its
/// conversion and its place in the session list stay.
pub async fn playing_ping(State(st): State<AppState>, a: Authed) -> StatusCode {
    if let Some(id) = a.query.get("playsessionid").filter(|v| !v.is_empty()) {
        st.core.playing_ping(&a.session, id);
    }
    StatusCode::NO_CONTENT
}

// ---- sessions ----

pub(crate) fn session_json(st: &AppState, v: &SessionView) -> Value {
    let server = st.core.server_id();
    let d = &v.device;
    let mut play_state = json!({
        "CanSeek": false, "IsPaused": false, "IsMuted": false,
        "RepeatMode": "RepeatNone", "PlaybackOrder": "Default",
    });
    let mut queue = Vec::new();
    let mut out = json!({
        "Id": d.id.to_string(),
        "UserId": d.user_id,
        "UserName": v.user_name,
        "Client": d.app,
        "DeviceId": d.device_id,
        "DeviceName": d.name,
        "ApplicationVersion": d.app_version,
        "LastActivityDate": format_unix_ms(d.last_seen_at),
        "LastPlaybackCheckIn": format_unix_ms(d.last_seen_at),
        "IsActive": true,
        "SupportsMediaControl": false,
        "SupportsRemoteControl": false,
        "HasCustomDeviceName": false,
        "ServerId": server,
        "PlayableMediaTypes": [],
        "SupportedCommands": [],
        "AdditionalUsers": [],
        "NowPlayingQueue": [],
        "NowPlayingQueueFullItems": [],
    });
    if let Some(ip) = &d.last_ip {
        out["RemoteEndPoint"] = json!(ip);
    }
    if let Some(c) = &v.caps {
        out["PlayableMediaTypes"] = json!(c.playable_media_types);
        out["SupportedCommands"] = json!(c.supported_commands);
        // As Jellyfin: a device takes remote control when it says so AND has its socket open.
        let control = c.supports_media_control && v.online;
        out["SupportsMediaControl"] = json!(control);
        out["SupportsRemoteControl"] = json!(control);
    }
    if let Some((np, view)) = &v.now_playing
        && let Some(item) = dto::item_dto(server, view, &Fields::default(), false)
    {
        play_state = json!({
            "PositionTicks": swiftly_proto::Ticks::from_ms(np.position_ms),
            "CanSeek": np.extra.can_seek,
            "IsPaused": np.extra.paused,
            "IsMuted": np.extra.muted,
            "RepeatMode": np.extra.repeat_mode.as_deref().unwrap_or("RepeatNone"),
            "PlaybackOrder": np.extra.playback_order.as_deref().unwrap_or("Default"),
        });
        queue = np
            .extra
            .queue
            .iter()
            .map(|(id, entry)| json!({"Id": id, "PlaylistItemId": entry}))
            .collect();
        if let Some(entry) = &np.extra.playlist_item_id {
            out["PlaylistItemId"] = json!(entry);
        }
        if let Some(vol) = np.extra.volume {
            play_state["VolumeLevel"] = json!(vol);
        }
        if let Some(m) = &np.extra.method {
            play_state["PlayMethod"] = json!(m);
        }
        if let Some(i) = np.extra.audio_index {
            play_state["AudioStreamIndex"] = json!(i);
        }
        if let Some(i) = np.extra.subtitle_index {
            play_state["SubtitleStreamIndex"] = json!(i);
        }
        out["NowPlayingItem"] = json!(item);
    }
    out["PlayState"] = play_state;
    out["NowPlayingQueue"] = json!(queue);
    out
}

pub async fn sessions(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Vec<Value>>> {
    let active = a
        .query
        .u32("activewithinseconds")?
        .map(|s| i64::from(s) * 1000);
    let device = a.query.get("deviceid").map(str::to_owned);
    let s = a.session;
    let list = blocking(&st.core, move |c| c.sessions(&s, active)).await?;
    Ok(Json(
        list.iter()
            .filter(|v| device.as_deref().is_none_or(|d| v.device.device_id == d))
            .map(|v| session_json(&st, v))
            .collect(),
    ))
}

/// `POST /Sessions/Capabilities(/Full)`: what the device can do, from the query (`Capabilities`)
/// or the body (`Capabilities/Full`). `/Sessions` then reports `SupportsRemoteControl` and the
/// command list, which is how a player finds the devices it may hand over to or control.
pub async fn capabilities(State(st): State<AppState>, a: Authed, body: Bytes) -> StatusCode {
    let m = body_map(&body).unwrap_or_default();
    let list = |key: &str| -> Vec<String> {
        match m.get(&key.to_lowercase()) {
            Some(Value::Array(l)) => l
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => a
                .query
                .get(&key.to_lowercase())
                .map(|t| {
                    t.split(',')
                        .map(|p| p.trim().to_owned())
                        .filter(|p| !p.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    };
    let control = m
        .get("supportsmediacontrol")
        .and_then(Value::as_bool)
        .or_else(|| a.query.bool("supportsmediacontrol"))
        .unwrap_or(false);
    let caps = engine_core::DeviceCaps {
        playable_media_types: list("PlayableMediaTypes"),
        supported_commands: list("SupportedCommands"),
        supports_media_control: control,
    };
    st.core.set_capabilities(&a.session, caps);
    StatusCode::NO_CONTENT
}

// ---- API keys ----

fn key_json(k: &engine_domain::ApiKey, token: &str) -> Value {
    json!({
        "Id": k.id.to_string(),
        "AccessToken": token,
        "DeviceId": "",
        "AppName": k.name,
        "AppVersion": "",
        "DeviceName": "",
        "UserId": NO_ID,
        "IsActive": true,
        "DateCreated": format_unix_ms(k.created_at),
        "DateLastActivity": format_unix_ms(k.last_used_at.unwrap_or(k.created_at)),
    })
}

pub async fn keys(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let s = a.session;
    let list = blocking(&st.core, move |c| {
        let keys = c.api_keys(&s)?;
        Ok(keys
            .into_iter()
            .map(|k| {
                let fresh = c.fresh_api_key(k.id).unwrap_or_default();
                (k, fresh)
            })
            .collect::<Vec<_>>())
    })
    .await?;
    let items: Vec<Value> = list.iter().map(|(k, t)| key_json(k, t)).collect();
    Ok(Json(json!({
        "Items": items, "TotalRecordCount": items.len(), "StartIndex": 0,
    })))
}

/// The key comes back once, in the body (Jellyfin answers 204 and lists it).
pub async fn key_create(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let app = a.query.get("app").unwrap_or("").to_owned();
    let s = a.session;
    let (row, key) = blocking(&st.core, move |c| c.create_api_key(&s, &app)).await?;
    Ok(Json(key_json(&row, key.expose())))
}

pub async fn key_delete(
    State(st): State<AppState>,
    Path(PKey(key)): Path<PKey>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_api_key(&s, &key)).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- users ----

fn text(m: &HashMap<String, Value>, k: &str) -> Option<String> {
    m.get(k).and_then(Value::as_str).map(str::to_owned)
}

async fn password_inner(st: AppState, a: Authed, user: Id, body: Bytes) -> ApiResult<StatusCode> {
    let m = body_map(&body)?;
    let reset = m
        .get("resetpassword")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let current = text(&m, "currentpw").or_else(|| text(&m, "currentpassword"));
    let new_pw = text(&m, "newpw")
        .or_else(|| text(&m, "newpassword"))
        .unwrap_or_default();
    let s = a.session;
    blocking(&st.core, move |c| {
        c.change_password(&s, user, current.as_deref(), &new_pw, reset)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn password_post(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let user = a.query.id("userid")?.unwrap_or(a.session.user.id);
    password_inner(st, a, user, body).await
}

pub async fn password_post_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let uid = crate::resolve_user(&st.core, uid).await?;
    password_inner(st, a, uid, body).await
}

async fn pin_inner(st: AppState, a: Authed, user: Id, body: Bytes) -> ApiResult<StatusCode> {
    let m = body_map(&body)?;
    let reset = m
        .get("resetpassword")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pin = text(&m, "newpw").filter(|p| !p.is_empty() && !reset);
    let current = text(&m, "currentpw").or_else(|| text(&m, "currentpassword"));
    let s = a.session;
    blocking(&st.core, move |c| {
        c.set_pin(&s, user, pin.as_deref(), current.as_deref())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn pin_post_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let uid = crate::resolve_user(&st.core, uid).await?;
    pin_inner(st, a, uid, body).await
}

pub async fn pin_post(State(st): State<AppState>, a: Authed, body: Bytes) -> ApiResult<StatusCode> {
    let user = a.session.user.id;
    pin_inner(st, a, user, body).await
}

async fn policy_inner(st: AppState, a: Authed, user: Id, body: Bytes) -> ApiResult<StatusCode> {
    let m = body_map(&body)?;
    let s = a.session;
    let edit = move |p: &mut Policy| -> engine_domain::Result<()> {
        let flag = |k: &str| m.get(k).and_then(Value::as_bool);
        if let Some(v) = flag("isadministrator") {
            p.is_administrator = v;
        }
        if let Some(v) = flag("isdisabled") {
            p.is_disabled = v;
        }
        if let Some(v) = flag("ishidden") {
            p.is_hidden = v;
        }
        if let Some(v) = flag("enableallfolders") {
            p.enable_all_folders = v;
        }
        if let Some(Value::Array(a)) = m.get("enabledfolders") {
            p.enabled_folders = a
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Id::from_hex(s).ok())
                .collect();
        }
        if let Some(v) = flag("enableremoteaccess") {
            p.enable_remote_access = v;
        }
        if let Some(v) = flag("enablemediaplayback") {
            p.enable_media_playback = v;
        }
        if let Some(v) = flag("enablevideoplaybacktranscoding") {
            p.enable_transcoding = v;
        }
        if let Some(v) = flag("enablecontentdownloading") {
            p.enable_content_downloading = v;
        }
        if let Some(v) = flag("enablelivetvaccess") {
            p.enable_live_tv_access = v;
        }
        let mut groups = None;
        if let Some(Value::Array(a)) = m.get("blockunrateditems") {
            let mut kinds: Vec<engine_domain::UnratedItem> = a
                .iter()
                .filter_map(Value::as_str)
                .filter_map(engine_domain::UnratedItem::from_name)
                .collect();
            let mut seen = Vec::new();
            kinds.retain(|k| {
                let fresh = !seen.contains(k);
                seen.push(*k);
                fresh
            });
            groups = Some(kinds);
        }
        // Jellyfin's score is about the age (FSK 6 → 6, R → 17); `rating_age` reads it back. Null clears it.
        let limit = match m.get("maxparentalrating") {
            Some(Value::Null) => Some(None),
            Some(v) => v.as_i64().map(|n| Some(n.clamp(0, 99).to_string())),
            None => None,
        };
        p.set_parental(limit, groups);
        if let Some(n) = m.get("remoteclientbitratelimit").and_then(Value::as_i64) {
            // Jellyfin: 0 or less means no limit of the person's own.
            p.remote_client_bitrate_limit = u32::try_from(n.max(0)).unwrap_or(u32::MAX);
        }
        if let Some(a) = m
            .get("syncplayaccess")
            .and_then(Value::as_str)
            .and_then(engine_domain::SyncPlayAccess::from_name)
        {
            p.sync_play_access = a;
        }
        apply_rights(&m, p)
    };
    blocking(&st.core, move |c| c.edit_policy(&s, user, edit)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The rights of Jellyfin's `UserPolicy` that the engine enforces beyond the basics: deletion,
/// session and lockout limits, tags, schedules, devices. `m` has lower-case keys.
fn apply_rights(m: &HashMap<String, Value>, p: &mut Policy) -> engine_domain::Result<()> {
    let flag = |k: &str| m.get(k).and_then(Value::as_bool);
    let strings = |k: &str| -> Option<Vec<String>> {
        match m.get(k) {
            Some(Value::Array(a)) => Some(
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect(),
            ),
            _ => None,
        }
    };
    if let Some(v) = flag("enablecontentdeletion") {
        p.enable_content_deletion = v;
    }
    if let Some(v) = strings("enablecontentdeletionfromfolders") {
        p.enable_content_deletion_from_folders =
            v.iter().filter_map(|s| Id::from_hex(s).ok()).collect();
    }
    if let Some(n) = m.get("maxactivesessions").and_then(Value::as_i64) {
        p.max_active_sessions = u32::try_from(n.max(0)).unwrap_or(u32::MAX);
    }
    if let Some(n) = m.get("loginattemptsbeforelockout").and_then(Value::as_i64) {
        // Jellyfin: -1 never locks, 0 is "the default" (3), anything above counts.
        p.login_attempts_before_lockout = match n {
            ..=-1 => -1,
            0 => 3,
            n => i32::try_from(n).unwrap_or(i32::MAX),
        };
    }
    if let Some(v) = strings("blockedtags") {
        p.blocked_tags = v;
    }
    if let Some(v) = strings("allowedtags") {
        p.allowed_tags = v;
    }
    if let Some(v) = flag("enablealldevices") {
        p.enable_all_devices = v;
    }
    if let Some(v) = strings("enableddevices") {
        p.enabled_devices = v;
    }
    if let Some(Value::Array(a)) = m.get("accessschedules") {
        let mut out = Vec::new();
        for e in a {
            let o = e
                .as_object()
                .ok_or_else(|| EngineError::invalid("AccessSchedules", "not an object"))?;
            let get = |k: &str| {
                o.iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(k))
                    .map(|(_, v)| v)
            };
            let day = get("dayofweek")
                .and_then(Value::as_str)
                .and_then(engine_domain::ScheduleDay::from_name)
                .ok_or_else(|| EngineError::invalid("DayOfWeek", "unknown day"))?;
            let hour = |k: &str| {
                get(k)
                    .and_then(Value::as_f64)
                    .filter(|h| (0.0..=24.0).contains(h))
                    .map(|h| (h * 60.0).round() as u32)
                    .ok_or_else(|| EngineError::invalid("StartHour", "not an hour of the day"))
            };
            out.push(engine_domain::AccessSchedule {
                day_of_week: day,
                start_minute: hour("starthour")?,
                end_minute: hour("endhour")?,
            });
        }
        p.access_schedules = out;
    }
    Ok(())
}

pub async fn policy_post_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let uid = crate::resolve_user(&st.core, uid).await?;
    policy_inner(st, a, uid, body).await
}

async fn config_inner(st: AppState, a: Authed, user: Id, body: Bytes) -> ApiResult<StatusCode> {
    let v: Value = serde_json::from_slice(&body).map_err(|_| bad_request("invalid JSON body"))?;
    let s = a.session;
    blocking(&st.core, move |c| c.set_user_config(&s, user, v)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn config_post_of(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let uid = crate::resolve_user(&st.core, uid).await?;
    config_inner(st, a, uid, body).await
}

pub async fn config_post(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let user = a.query.id("userid")?.unwrap_or(a.session.user.id);
    config_inner(st, a, user, body).await
}

pub async fn user_new(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<swiftly_proto::auth::UserDto>> {
    let m = body_map(&body)?;
    let name = text(&m, "name").unwrap_or_default();
    let password = text(&m, "password");
    let s = a.session;
    let d = blocking(&st.core, move |c| {
        let u = c.create_user(&s, &name, password.as_deref())?;
        Ok(dto::user_dto_for(c, &u))
    })
    .await?;
    Ok(Json(d))
}

pub async fn user_delete(
    State(st): State<AppState>,
    Path(PId(uid)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| c.delete_user(&s, c.resolve_user(uid))).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- devices ----

pub async fn devices(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let s = a.session;
    let list = blocking(&st.core, move |c| c.devices(&s)).await?;
    let items: Vec<Value> = list
        .iter()
        .map(|(d, user)| {
            json!({
                "Name": d.name,
                "Id": d.device_id,
                "LastUserName": user,
                "AppName": d.app,
                "AppVersion": d.app_version,
                "LastUserId": d.user_id,
                "DateLastActivity": format_unix_ms(d.last_seen_at),
            })
        })
        .collect();
    Ok(Json(json!({
        "Items": items, "TotalRecordCount": items.len(), "StartIndex": 0,
    })))
}

pub async fn device_delete(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    let id = a
        .query
        .get("id")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| bad_request("id is required"))?
        .to_owned();
    let s = a.session;
    blocking(&st.core, move |c| c.delete_device(&s, &id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /Items/{id}`: the item and its files, when the user's rights allow (403 otherwise).
pub async fn item_delete(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| delete_one(c, &s, id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A playlist is an item for Jellyfin apps: Finamp and the others delete a person's own one here.
/// Anything else is a file of the library and has its own rules.
fn delete_one(
    c: &engine_core::Core,
    s: &engine_core::Session,
    id: Id,
) -> engine_domain::Result<()> {
    match c.delete_playlist(s, id) {
        Err(EngineError::NotFound) => c.delete_item(s, id),
        done => done,
    }
}

/// `DELETE /Items?ids=a,b`: all or, at the first refusal, the ones before it.
pub async fn items_delete(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    let ids = a.query.ids("ids")?;
    let s = a.session;
    blocking(&st.core, move |c| {
        for id in ids {
            delete_one(c, &s, id)?;
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
