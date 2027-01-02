//! `/SyncPlay/*` (watch together). The group logic is `engine_core::syncplay`; the answers to
//! the clients travel over their `/socket` (`SyncPlayCommand`, `SyncPlayGroupUpdate`).
//! Access follows the user policy `SyncPlayAccess`.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use engine_core::syncplay::{QueueMode, Repeat, Report, Req, Shuffle};
use engine_domain::Id;
use serde_json::Value;

use crate::accounts::body_map;
use crate::ci::PId;
use crate::error::{ApiError, bad_request};
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;
type Build = fn(&Body) -> ApiResult<Req>;
type Body = std::collections::HashMap<String, Value>;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(256 * 1024);
    let mut v: Vec<Entry> = vec![
        ("/syncplay/new", &["POST"], post(new).layer(small)),
        ("/syncplay/join", &["POST"], post(join).layer(small)),
        ("/syncplay/leave", &["POST"], post(leave)),
        ("/syncplay/list", &["GET"], get(list)),
        ("/getutctime", &["GET"], get(utc_time)),
        ("/syncplay/{id}", &["GET"], get(one)),
    ];
    let reqs: [(&'static str, Build); 16] = [
        ("/syncplay/setnewqueue", set_new_queue),
        ("/syncplay/setplaylistitem", |m| {
            Ok(Req::SetPlaylistItem(id_of(m, "playlistitemid")?))
        }),
        ("/syncplay/removefromplaylist", remove),
        ("/syncplay/moveplaylistitem", |m| {
            Ok(Req::MovePlaylistItem {
                id: id_of(m, "playlistitemid")?,
                new_index: num(m, "newindex"),
            })
        }),
        ("/syncplay/queue", queue),
        ("/syncplay/unpause", |_| Ok(Req::Unpause)),
        ("/syncplay/pause", |_| Ok(Req::Pause)),
        ("/syncplay/stop", |_| Ok(Req::Stop)),
        ("/syncplay/seek", |m| Ok(Req::Seek(num(m, "positionticks")))),
        ("/syncplay/buffering", |m| Ok(Req::Buffer(report(m)?))),
        ("/syncplay/ready", |m| Ok(Req::Ready(report(m)?))),
        ("/syncplay/setignorewait", |m| {
            Ok(Req::IgnoreWait(
                m.get("ignorewait")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            ))
        }),
        ("/syncplay/nextitem", |m| {
            Ok(Req::NextItem(id_of(m, "playlistitemid")?))
        }),
        ("/syncplay/previousitem", |m| {
            Ok(Req::PreviousItem(id_of(m, "playlistitemid")?))
        }),
        ("/syncplay/setrepeatmode", |m| {
            Repeat::from_name(text(m, "mode"))
                .map(Req::SetRepeat)
                .ok_or_else(|| bad_request("invalid Mode"))
        }),
        ("/syncplay/setshufflemode", |m| {
            Shuffle::from_name(text(m, "mode"))
                .map(Req::SetShuffle)
                .ok_or_else(|| bad_request("invalid Mode"))
        }),
    ];
    for (path, build) in reqs {
        v.push((
            path,
            &["POST"],
            post(
                move |State(st): State<AppState>, a: Authed, body: Bytes| async move {
                    let req = build(&body_map(&body)?)?;
                    let s = a.session;
                    blocking(&st.core, move |c| c.syncplay_request(&s, req)).await?;
                    Ok::<_, ApiError>(StatusCode::NO_CONTENT)
                },
            )
            .layer(small),
        ));
    }
    v.push((
        "/syncplay/ping",
        &["POST"],
        post(
            |State(st): State<AppState>, a: Authed, body: Bytes| async move {
                let m = body_map(&body)?;
                let s = a.session;
                // Not in a group: nothing to measure (Jellyfin answers 204 as well).
                let _ = blocking(&st.core, move |c| {
                    c.syncplay_request(&s, Req::Ping(num(&m, "ping")))
                })
                .await;
                Ok::<_, ApiError>(StatusCode::NO_CONTENT)
            },
        )
        .layer(small),
    ));
    v
}

fn text<'a>(m: &'a Body, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// A whole number; `1e7` and `30000000.0` count too (browsers calculate ticks as floats).
fn num(m: &Body, k: &str) -> i64 {
    let v = m.get(k);
    v.and_then(Value::as_i64)
        .or_else(|| v.and_then(Value::as_f64).map(|f| f as i64))
        .unwrap_or(0)
}

fn id_of(m: &Body, k: &str) -> ApiResult<Id> {
    Id::from_hex(text(m, k)).map_err(|_| bad_request("invalid id"))
}

fn ids(m: &Body, k: &str) -> ApiResult<Vec<Id>> {
    match m.get(k) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .and_then(|s| Id::from_hex(s).ok())
                    .ok_or_else(|| bad_request("invalid id"))
            })
            .collect(),
        _ => Err(bad_request("expected a list of ids")),
    }
}

fn report(m: &Body) -> ApiResult<Report> {
    Ok(Report {
        when: parse_when(text(m, "when")),
        position_ticks: num(m, "positionticks"),
        is_playing: m.get("isplaying").and_then(Value::as_bool).unwrap_or(false),
        playlist_item: id_of(m, "playlistitemid")?,
    })
}

fn set_new_queue(m: &Body) -> ApiResult<Req> {
    Ok(Req::Play {
        items: ids(m, "playingqueue")?,
        index: num(m, "playingitemposition"),
        start_ticks: num(m, "startpositionticks"),
    })
}

fn remove(m: &Body) -> ApiResult<Req> {
    let flag = |k: &str| m.get(k).and_then(Value::as_bool).unwrap_or(false);
    Ok(Req::RemoveFromPlaylist {
        ids: ids(m, "playlistitemids")?,
        clear: flag("clearplaylist"),
        clear_playing: flag("clearplayingitem"),
    })
}

fn queue(m: &Body) -> ApiResult<Req> {
    let mode = if text(m, "mode").eq_ignore_ascii_case("QueueNext") {
        QueueMode::QueueNext
    } else {
        QueueMode::Queue
    };
    Ok(Req::Queue {
        items: ids(m, "itemids")?,
        mode,
    })
}

async fn new(State(st): State<AppState>, a: Authed, body: Bytes) -> ApiResult<Json<Value>> {
    let m = body_map(&body)?;
    let name = text(&m, "groupname").to_owned();
    let s = a.session;
    let info = blocking(&st.core, move |c| c.syncplay_new(&s, &name)).await?;
    keep_time(&st.core);
    Ok(Json(info))
}

/// The clock of the groups: runs while there is one and ends with the last, so a server on which
/// nobody watches together does nothing for it.
fn keep_time(core: &engine_core::Core) {
    if !core.syncplay_needs_ticks() {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let c = core.clone();
            if !matches!(
                tokio::task::spawn_blocking(move || c.syncplay_tick()).await,
                Ok(true)
            ) {
                return;
            }
        }
    });
}

async fn join(State(st): State<AppState>, a: Authed, body: Bytes) -> ApiResult<StatusCode> {
    let gid = id_of(&body_map(&body)?, "groupid")?;
    let s = a.session;
    blocking(&st.core, move |c| c.syncplay_join(&s, gid)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn leave(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    let s = a.session;
    blocking(&st.core, move |c| c.syncplay_leave(&s)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Vec<Value>>> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| c.syncplay_list(&s)).await?,
    ))
}

async fn one(
    State(st): State<AppState>,
    a: Authed,
    Path(PId(id)): Path<PId>,
) -> ApiResult<Json<Value>> {
    let s = a.session;
    Ok(Json(
        blocking(&st.core, move |c| c.syncplay_get(&s, id)).await?,
    ))
}

/// Jellyfin's `When`: ISO 8601 with a fraction. `parse_iso` counts whole seconds; the first
/// three fraction digits are added so a client at 12:00:00.750 is not 750 ms off.
pub(crate) fn parse_when(s: &str) -> i64 {
    let s = s.trim();
    let Some(base) = crate::livetv::parse_iso(s) else {
        return 0;
    };
    let frac: String = s
        .get(19..)
        .and_then(|r| r.strip_prefix('.'))
        .map(|r| r.chars().take_while(char::is_ascii_digit).take(3).collect())
        .unwrap_or_default();
    let ms = format!("{frac:0<3}").parse::<i64>().unwrap_or(0);
    base + ms
}

/// `GET /GetUtcTime`: clients measure their clock offset with it (Jellyfin `TimeSyncController`).
/// Anonymous as in Jellyfin: apps ask before they sign in, and it tells nothing but the time.
async fn utc_time(State(st): State<AppState>) -> Json<Value> {
    let received = st.core.now();
    Json(serde_json::json!({
        "RequestReceptionTime": swiftly_proto::time::format_unix_ms(received),
        "ResponseTransmissionTime": swiftly_proto::time::format_unix_ms(st.core.now().max(received)),
    }))
}

#[cfg(test)]
mod tests {
    use super::parse_when;

    #[test]
    fn when_keeps_the_milliseconds() {
        let whole = parse_when("2026-01-01T12:00:00Z");
        assert_eq!(parse_when("2026-01-01T12:00:00.750Z"), whole + 750);
        assert_eq!(parse_when("2026-01-01T12:00:00.0000000Z"), whole);
        assert_eq!(parse_when("2026-01-01T12:00:00.5+00:00"), whole + 500);
        assert_eq!(parse_when("nonsense"), 0);
    }
}
