//! Jellyfin `LiveTv` routes (LIVE-1): channel list, guide, programmes, and the live stream that
//! opens a channel as a copy: the bytes of the M3U address pass through, nothing is transcoded.
//! An HLS address (`.m3u8`) is passed through with its playlist rewritten to our own segment route.
//! Stream addresses go through the same guard as the tuner address (`engine_livetv::guard`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use engine_core::livetv::{
    LiveSource, is_segment_file, open_stream_target, seal_stream_target, segment_file,
};
use engine_core::transcode::ClientProfile;
use engine_core::{LIVE_FORMAT_CODE, LIVE_FORMAT_TEXT, LiveWatch};
use engine_domain::{EngineError, Id};
use engine_livetv::feed::is_hls;
use engine_livetv::guard::{FetchError, Source, get_following, parse_tuner_source};
use engine_livetv::tsinfo::Codecs;
use engine_livetv::{Channel, ProgramRow};
use serde_json::{Value, json};
use swiftly_proto::time::format_unix_ms;

use crate::ci::PId;
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, Entry, blocking};

type ApiResult<T> = Result<T, ApiError>;

/// Most programmes one answer carries.
const MAX_PROGRAMS: u32 = 5_000;
/// Largest HLS playlist rewritten.
const MAX_PLAYLIST: usize = 2 * 1024 * 1024;
/// A station that fails for a moment is answered for with its last playlist, at most this long:
/// a player gives up at the first refusal and then plays only what it has.
const KEPT_FOR: Duration = Duration::from_secs(30);
/// Playlists kept at most.
const KEPT_MAX: usize = 64;

/// An open stream id: 32 hex digits, as made by `Core::live_stream_open`.
#[derive(Debug, Clone)]
struct StreamId(String);

impl<'de> serde::Deserialize<'de> for StreamId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(StreamId(s.to_ascii_lowercase()))
        } else {
            Err(serde::de::Error::custom("not a stream id"))
        }
    }
}

/// The file part of a live stream address: `stream.ts`, `stream.m3u8` or `seg.ts` for the station's
/// own stream, `master.m3u8` and its files for a channel the engine turns into HLS.
#[derive(Debug, Clone, PartialEq, Eq)]
enum StreamFile {
    Stream,
    Segment,
    Feed,
    FeedFile(String),
}

impl<'de> serde::Deserialize<'de> for StreamFile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match String::deserialize(d)?.as_str() {
            "stream.ts" | "stream.m3u8" => Ok(StreamFile::Stream),
            f if is_segment_file(f) => Ok(StreamFile::Segment),
            "master.m3u8" => Ok(StreamFile::Feed),
            f if engine_ffmpeg::live::is_live_file(f) => Ok(StreamFile::FeedFile(f.to_owned())),
            _ => Err(serde::de::Error::custom("not a live stream file")),
        }
    }
}

pub(crate) fn routes() -> Vec<Entry> {
    vec![
        ("/livetv/info", &["GET"], get(info)),
        ("/livetv/guideinfo", &["GET"], get(guide_info)),
        ("/livetv/channels", &["GET"], get(channels)),
        ("/livetv/channels/{id}", &["GET"], get(channel)),
        (
            "/livetv/programs",
            &["GET", "POST"],
            get(programs_get).post(programs_post),
        ),
        ("/livetv/programs/recommended", &["GET"], get(recommended)),
        ("/livetv/programs/{id}", &["GET"], get(program)),
        ("/livestreams/open", &["POST"], post(live_open)),
        ("/livestreams/close", &["POST"], post(live_close)),
        (
            "/livetv/livestreamfiles/{stream}/{part}",
            &["GET"],
            get(stream_file),
        ),
    ]
}

fn ci_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

/// `2026-12-01T10:00:00.0000000Z` (any fraction, `Z` or `+hh:mm`) as Unix ms.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let digits: String = s.chars().take(19).filter(char::is_ascii_digit).collect();
    if digits.len() != 14 || s.len() < 19 {
        return None;
    }
    let zone = s
        .get(19..)?
        .trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let zone = match zone {
        "" | "Z" | "z" => String::new(),
        z if (z.starts_with('+') || z.starts_with('-')) && z.len() >= 5 => {
            format!(
                " {}{}{}",
                z.get(..1)?,
                z.get(1..3)?,
                z[1..]
                    .trim_start_matches(|c: char| c.is_ascii_digit())
                    .trim_start_matches(':')
                    .get(..2)?
            )
        }
        _ => return None,
    };
    engine_livetv::time::parse_xmltv_time(&format!("{digits}{zone}"))
}

fn user_data(id: Id, favorite: bool) -> Value {
    json!({"PlaybackPositionTicks": 0, "PlayCount": 0, "IsFavorite": favorite, "Played": false, "Key": id})
}

fn channel_dto(st: &AppState, c: &Channel, now: Option<&ProgramDto>, favorite: bool) -> Value {
    let mut v = json!({
        "Id": c.id,
        "Name": c.name,
        "Type": "TvChannel",
        "MediaType": "Video",
        "ChannelType": "TV",
        "ServerId": st.core.config().server_id,
        "IsFolder": false,
        "ImageTags": {},
        "BackdropImageTags": [],
        "UserData": user_data(c.id, favorite),
    });
    if st.core.livetv_logos().is_some() && engine_livetv::logo::has_logo(c) {
        let tag = c.logo.as_deref().map(engine_livetv::logo::tag_for);
        v["ImageTags"] = json!({"Primary": tag});
    }
    if let Some(n) = &c.number {
        v["Number"] = json!(n);
        v["ChannelNumber"] = json!(n);
    }
    if let Some(g) = &c.group {
        v["Genres"] = json!([g]);
    }
    if let Some(p) = now {
        v["CurrentProgram"] = p.0.clone();
    }
    v
}

struct ProgramDto(Value);

fn has(cats: &[String], words: &[&str]) -> bool {
    cats.iter().any(|c| {
        let c = c.to_lowercase();
        words.iter().any(|w| c.contains(w))
    })
}

fn program_dto(st: &AppState, p: &ProgramRow, ch: &Channel) -> ProgramDto {
    let movie = has(&p.categories, &["movie", "film", "kino"]);
    let mut v = json!({
        "Id": p.id,
        "ChannelId": ch.id,
        "ChannelName": ch.name,
        "ServerId": st.core.config().server_id,
        "Name": p.title,
        "Type": "Program",
        "StartDate": format_unix_ms(p.start),
        "EndDate": format_unix_ms(p.end),
        "RunTimeTicks": (p.end - p.start) * 10_000,
        "Genres": p.categories,
        "IsMovie": movie,
        "IsSeries": !movie && (p.episode.is_some() || p.subtitle.is_some()),
        "IsNews": has(&p.categories, &["news", "nachrichten"]),
        "IsSports": has(&p.categories, &["sport"]),
        "IsKids": has(&p.categories, &["kids", "children", "kinder"]),
        "IsPremiere": p.is_new,
        "IsRepeat": p.is_repeat,
        "IsLive": false,
        "ImageTags": {},
    });
    if let Some(t) = &p.subtitle {
        v["EpisodeTitle"] = json!(t);
    }
    if let Some(t) = &p.overview {
        v["Overview"] = json!(t);
    }
    if let Some(n) = p.season {
        v["ParentIndexNumber"] = json!(n);
    }
    if let Some(n) = p.episode {
        v["IndexNumber"] = json!(n);
    }
    ProgramDto(v)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// The Jellyfin tuner type name of a stored tuner source.
fn tuner_type(source: &str) -> &'static str {
    if engine_livetv::hdhomerun::is_source(source) {
        "hdhomerun"
    } else {
        "M3U"
    }
}

/// The "Live TV" view. Jellyfin shows it to a person with the Live TV right once a tuner exists;
/// here a channel this person may see has to exist, so a child gets no empty entry.
pub(crate) fn view(
    c: &engine_core::Core,
    s: &engine_core::Session,
) -> engine_domain::Result<Option<swiftly_proto::item::BaseItemDto>> {
    let any = !c.livetv_channels(s)?.is_empty();
    Ok(any
        .then(|| crate::dto::live_tv_view_dto(c.config().server_id))
        .flatten())
}

async fn info(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let uid = a.session.user.id;
    let s = a.session;
    // Who may see no channel gets the answer of a server without Live TV.
    let tuners = blocking(&st.core, move |c| match c.livetv_store() {
        Ok(store) if c.livetv_channels_allowed(&s) => store.tuners(),
        _ => Ok(Vec::new()),
    })
    .await?;
    let names: Vec<Value> = tuners
        .iter()
        .map(|t| {
            let ty = tuner_type(&t.source);
            json!({"Name": t.name, "Id": t.id, "Type": ty, "Status": "Ok", "SourceType": ty, "CanReset": false})
        })
        .collect();
    Ok(Json(json!({
        "Services": [{
            "Name": "Swiftly Engine", "HomePageUrl": "", "Status": "Ok", "StatusMessage": "",
            "Version": "1", "HasUpdateAvailable": false, "IsVisible": true, "Tuners": names,
        }],
        "IsEnabled": !tuners.is_empty(),
        "EnabledUsers": [uid],
    })))
}

async fn guide_info(State(st): State<AppState>, a: Authed) -> ApiResult<Json<Value>> {
    let s = a.session;
    let range = blocking(&st.core, move |c| match c.livetv_store() {
        Ok(store) if c.livetv_programs_allowed(&s) => store.guide_range(),
        _ => Ok(None),
    })
    .await?;
    let now = now_ms();
    let (s, e) = range.unwrap_or((now, now));
    Ok(Json(
        json!({"StartDate": format_unix_ms(s), "EndDate": format_unix_ms(e)}),
    ))
}

/// Guide id -> programme on air at `now` (one per guide id).
fn on_now(
    c: &engine_core::Core,
    s: &engine_core::Session,
    chans: &[Channel],
    now: i64,
) -> engine_domain::Result<HashMap<String, ProgramRow>> {
    let ids = guide_ids(chans);
    let rows = c.livetv_programs(s, &ids, now, now + 1, MAX_PROGRAMS)?;
    Ok(rows
        .into_iter()
        .filter(|p| p.start <= now && p.end > now)
        .map(|p| (p.xml_channel.clone(), p))
        .collect())
}

fn guide_ids(chans: &[Channel]) -> Vec<String> {
    let mut ids: Vec<String> = chans.iter().filter_map(|c| c.guide_id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids
}

async fn channels(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let start = a.query.u32("startindex")?.unwrap_or(0) as usize;
    let limit = a.query.u32("limit")?.map_or(usize::MAX, |l| l as usize);
    let with_now = a.query.bool("addcurrentprogram").unwrap_or(false);
    let fav_only = a.query.bool("isfavorite").unwrap_or(false);
    let fav_first = a.query.bool("enablefavoritesorting").unwrap_or(false);
    let session = a.session.clone();
    let (all, now_map) = blocking(&st.core, move |c| {
        let mut all = c.livetv_channels(&session)?;
        let ids: Vec<Id> = all.iter().map(|ch| ch.id).collect();
        let favs = c.livetv_favorites(&session, &ids)?;
        if fav_only {
            all.retain(|ch| favs.contains(&ch.id));
        } else if fav_first {
            // Stable: favourites first, the channel order kept inside both groups.
            all.sort_by_key(|ch| !favs.contains(&ch.id));
        }
        let slice: Vec<(Channel, bool)> = all
            .iter()
            .map(|ch| (ch.clone(), favs.contains(&ch.id)))
            .skip(start)
            .take(limit.min(5_000))
            .collect();
        let plain: Vec<Channel> = slice.iter().map(|(ch, _)| ch.clone()).collect();
        let now = if with_now {
            on_now(c, &session, &plain, now_ms())?
        } else {
            HashMap::new()
        };
        Ok((all.len(), (slice, now)))
    })
    .await
    .map(|(n, (slice, now))| ((n, slice), now))?;
    let (total, slice) = all;
    let items: Vec<Value> = {
        slice
            .iter()
            .map(|(c, fav)| {
                let p = c
                    .guide_id
                    .as_ref()
                    .and_then(|g| now_map.get(g))
                    .map(|p| program_dto(&st, p, c));
                channel_dto(&st, c, p.as_ref(), *fav)
            })
            .collect()
    };
    Ok(Json(
        json!({"Items": items, "TotalRecordCount": total, "StartIndex": start}),
    ))
}

async fn channel(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let session = a.session.clone();
    let (ch, fav) = blocking(&st.core, move |c| {
        let ch = c.livetv_channel(&session, id)?;
        let fav = match &ch {
            Some(ch) => c.livetv_favorites(&session, &[ch.id])?.contains(&ch.id),
            None => false,
        };
        Ok((ch, fav))
    })
    .await?;
    let ch = ch.ok_or(ApiError(EngineError::NotFound))?;
    Ok(Json(channel_dto(&st, &ch, None, fav)))
}

struct ProgramQuery {
    channels: Vec<Id>,
    min_end: Option<i64>,
    max_start: Option<i64>,
    limit: u32,
    start: u32,
    airing: Option<bool>,
}

async fn run_programs(st: &AppState, a: &Authed, q: ProgramQuery) -> ApiResult<Json<Value>> {
    let st2 = st.clone();
    let s = a.session.clone();
    let start = q.start;
    let (rows, total) = blocking(&st.core, move |c| {
        let now = now_ms();
        let mut chans = c.livetv_channels(&s)?;
        if !q.channels.is_empty() {
            chans.retain(|ch| q.channels.contains(&ch.id));
        }
        let (min_end, max_start) = match q.airing {
            Some(true) => (now, now + 1),
            _ => (
                q.min_end.unwrap_or(now),
                q.max_start.unwrap_or(now + 24 * 3_600_000),
            ),
        };
        let limit = q.limit.min(MAX_PROGRAMS) as usize;
        let time = (min_end, max_start);
        let (page, total) = c.livetv_program_page(&s, &chans, time, q.start as usize, limit)?;
        let rows: Vec<Value> = page
            .iter()
            .map(|(p, ch)| program_dto(&st2, p, &chans[*ch]).0)
            .collect();
        Ok((rows, total))
    })
    .await?;
    Ok(Json(
        json!({"Items": rows, "TotalRecordCount": total, "StartIndex": start}),
    ))
}

async fn programs_get(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let q = ProgramQuery {
        channels: a.query.known_ids("channelids"),
        min_end: a.query.get("minenddate").and_then(parse_iso),
        max_start: a.query.get("maxstartdate").and_then(parse_iso),
        limit: a.query.u32("limit")?.unwrap_or(MAX_PROGRAMS),
        start: a.query.u32("startindex")?.unwrap_or(0),
        airing: a.query.bool("isairing"),
    };
    run_programs(&st, &a, q).await
}

async fn programs_post(
    State(st): State<AppState>,
    a: Authed,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let v: Value = if body.iter().all(u8::is_ascii_whitespace) {
        Value::Null
    } else {
        serde_json::from_slice(&body).map_err(|_| crate::error::bad_request("body is not JSON"))?
    };
    let ids = match ci_get(&v, "channelids") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|s| Id::from_hex(s).map_err(|_| crate::error::bad_request("invalid ChannelIds")))
            .collect::<Result<Vec<_>, _>>()?,
        Some(Value::String(s)) => s
            .split(',')
            .filter(|p| !p.is_empty())
            .map(|s| Id::from_hex(s).map_err(|_| crate::error::bad_request("invalid ChannelIds")))
            .collect::<Result<Vec<_>, _>>()?,
        _ => a.query.known_ids("channelids"),
    };
    let date = |k: &str| ci_get(&v, k).and_then(Value::as_str).and_then(parse_iso);
    let q = ProgramQuery {
        channels: ids,
        min_end: date("minenddate"),
        max_start: date("maxstartdate"),
        limit: ci_get(&v, "limit")
            .and_then(Value::as_u64)
            .map_or(MAX_PROGRAMS, |n| u32::try_from(n).unwrap_or(MAX_PROGRAMS)),
        start: ci_get(&v, "startindex")
            .and_then(Value::as_u64)
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
        airing: ci_get(&v, "isairing").and_then(Value::as_bool),
    };
    run_programs(&st, &a, q).await
}

async fn recommended(State(st): State<AppState>, mut a: Authed) -> ApiResult<Json<Value>> {
    a.check_user(a.query.id("userid")?).await?;
    let airing = a.query.bool("isairing");
    let q = ProgramQuery {
        channels: Vec::new(),
        min_end: None,
        max_start: None,
        limit: a.query.u32("limit")?.unwrap_or(50),
        start: a.query.u32("startindex")?.unwrap_or(0),
        airing: if airing == Some(true) {
            Some(true)
        } else {
            None
        },
    };
    run_programs(&st, &a, q).await
}

/// Jellyfin looks the id up among everything it has, so an app that opens the page of a title through
/// this route gets the title.
async fn program(
    State(st): State<AppState>,
    Path(PId(id)): Path<PId>,
    a: Authed,
) -> ApiResult<Json<Value>> {
    let st2 = st.clone();
    let s = a.session.clone();
    let found = blocking(&st.core, move |c| match c.livetv_program(&s, id) {
        // Live TV is not set up.
        Err(EngineError::NotFound) => Ok(None),
        found => found,
    });
    let Some(p) = found.await? else {
        let Json(d) = crate::handlers::item(State(st), Path(PId(id)), a).await?;
        return serde_json::to_value(d)
            .map(Json)
            .map_err(|e| EngineError::Db(e.to_string()).into());
    };
    let s = a.session;
    let v = blocking(&st.core, move |c| {
        let chans = c.livetv_channels(&s)?;
        let ch = chans
            .iter()
            .find(|ch| ch.guide_id.as_deref() == Some(p.xml_channel.as_str()))
            .ok_or(EngineError::NotFound)?;
        Ok(program_dto(&st2, &p, ch).0)
    })
    .await?;
    Ok(Json(v))
}

// ---- live streams ------------------------------------------------------------------------

fn token_of(a: &Authed) -> Option<String> {
    a.client
        .token
        .as_ref()
        .map(|t| t.expose().to_owned())
        .filter(|t| {
            t.len() <= 128
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// The `MediaSources` entry of an open channel.
fn media_source(ch: &Channel, stream: &str, token: Option<&str>, watch: &LiveWatch) -> Value {
    let feed = watch.feed.is_some();
    let hls = feed || is_hls(&ch.url);
    let file = match (feed, hls) {
        (true, _) => "master.m3u8",
        (_, true) => "stream.m3u8",
        _ => "stream.ts",
    };
    let mut url = format!("/LiveTv/LiveStreamFiles/{stream}/{file}");
    if let Some(t) = token {
        url.push_str(&format!("?api_key={t}"));
    }
    let mut v = json!({
        "Id": ch.id,
        "Name": ch.name,
        "Path": "",
        "Protocol": "Http",
        "Type": "Default",
        "Container": if hls { "hls" } else { "mpegts" },
        "IsRemote": true,
        "IsInfiniteStream": true,
        "RequiresOpening": false,
        "RequiresClosing": true,
        "RequiresLooping": false,
        "SupportsProbing": false,
        "ReadAtNativeFramerate": false,
        "LiveStreamId": stream,
        "SupportsDirectPlay": false,
        "SupportsDirectStream": true,
        "SupportsTranscoding": true,
        "DirectStreamUrl": url,
        "TranscodingUrl": url,
        "TranscodingSubProtocol": if hls { "hls" } else { "http" },
        "TranscodingContainer": if hls { "m3u8" } else { "ts" },
        "MediaStreams": watch.codecs.as_ref().map(media_streams).unwrap_or_default(),
        "MediaAttachments": [],
        "Formats": [],
    });
    if feed {
        v["SupportsDirectStream"] = json!(false);
        v["TranscodingContainer"] = json!("ts");
        if let Some(o) = v.as_object_mut() {
            o.remove("DirectStreamUrl");
        }
    }
    v
}

/// The tracks of a channel as the station sends them.
fn media_streams(c: &Codecs) -> Vec<Value> {
    let main = c.main_audio().map(|t| t.pid);
    let video = c.video.iter().map(|t| (t, "Video", true));
    let audio = c.audio.iter().map(|t| (t, "Audio", Some(t.pid) == main));
    video
        .chain(audio)
        .enumerate()
        .map(|(i, (t, kind, default))| {
            let mut v = json!({
                "Index": i, "Type": kind, "Codec": t.codec, "IsDefault": default,
                "IsForced": false, "IsExternal": false, "IsInterlaced": false,
                "IsHearingImpaired": false, "IsTextSubtitleStream": false,
                "SupportsExternalStream": false, "DisplayTitle": t.codec.to_uppercase(),
            });
            if let Some(l) = &t.language {
                v["Language"] = json!(l);
            }
            v
        })
        .collect()
}

/// `Items/{id}/PlaybackInfo` for a channel: opens a stream (or re-answers for an open one).
/// `None` when the id is no channel. A programme id plays its channel. A client that says what it
/// plays (`profile`) gets the channel as HLS when it cannot take the station's own stream; the
/// Swiftly apps play every stream themselves and always get that one.
pub(crate) async fn playback_info(
    st: &AppState,
    a: &Authed,
    id: Id,
    open_id: Option<String>,
    profile: Option<&Value>,
) -> ApiResult<Option<Json<Value>>> {
    let s = a.session.clone();
    let token = token_of(a);
    let profile = profile
        .filter(|_| !engine_core::tcswitch::is_swiftly_client(&a.session.device.app))
        .map(ClientProfile::new)
        .unwrap_or_default();
    let res = blocking(&st.core, move |c| {
        if c.livetv_store().is_err() {
            return Ok(None);
        }
        let mut ch = c.livetv_channel(&s, id)?;
        if ch.is_none()
            && let Some(p) = c.livetv_program(&s, id)?
        {
            ch = c
                .livetv_channels(&s)?
                .into_iter()
                .find(|ch| ch.guide_id.as_deref() == Some(p.xml_channel.as_str()));
        }
        let Some(ch) = ch else { return Ok(None) };
        let stream = match open_id.filter(|o| c.live_stream_get(&s, o).is_ok()) {
            Some(o) => o,
            None => c.live_stream_open(&s, ch.id)?.0,
        };
        let src = c.live_stream_get(&s, &stream)?;
        Ok(Some((ch, stream, src, c.live_rules(&s))))
    })
    .await?;
    let Some((ch, stream, src, rules)) = res else {
        return Ok(None);
    };
    let play_session = format!("{:032x}", now_ms());
    let watch = st
        .core
        .live_watch(&a.session, &stream, &src, &profile, rules)
        .await;
    let watch = match watch {
        Ok(w) => w,
        Err(e) => {
            st.core.live_stream_close(&a.session, &stream);
            // Like a film this client cannot play: no source, and the reason.
            if matches!(e, EngineError::Refused { code, .. } if code == LIVE_FORMAT_CODE) {
                return Ok(Some(Json(json!({
                    "MediaSources": [],
                    "PlaySessionId": play_session,
                    "ErrorCode": "NoCompatibleStream",
                }))));
            }
            return Err(ApiError(e));
        }
    };
    Ok(Some(Json(json!({
        "MediaSources": [media_source(&ch, &stream, token.as_deref(), &watch)],
        "PlaySessionId": play_session,
    }))))
}

/// `POST /LiveStreams/Open`: Jellyfin web's way; the body names the channel (`ItemId`).
async fn live_open(State(st): State<AppState>, a: Authed, body: Bytes) -> ApiResult<Json<Value>> {
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let id = ci_get(&v, "itemid")
        .and_then(Value::as_str)
        .or_else(|| a.query.get("itemid"))
        .and_then(|s| Id::from_hex(s).ok())
        .ok_or_else(|| crate::error::bad_request("ItemId is missing"))?;
    let r = playback_info(&st, &a, id, None, ci_get(&v, "deviceprofile"))
        .await?
        .ok_or(ApiError(EngineError::NotFound))?;
    let src = r.0["MediaSources"][0].clone();
    if src.is_null() {
        return Err(crate::error::bad_request(LIVE_FORMAT_TEXT));
    }
    Ok(Json(json!({"MediaSource": src})))
}

async fn live_close(State(st): State<AppState>, a: Authed) -> ApiResult<StatusCode> {
    if let Some(id) = a.query.get("livestreamid").map(str::to_owned) {
        let s = a.session;
        blocking(&st.core, move |c| {
            c.live_stream_close(&s, &id);
            Ok(())
        })
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Resolves relative playlist lines against the playlist address and sends them through
/// `seg_url`, which makes the address of our own segment route for one absolute target.
fn rewrite_playlist(
    text: &str,
    base: &swiftly_net::Url,
    seg_url: &dyn Fn(&str) -> String,
) -> String {
    let wrap = |target: &str| -> Option<String> {
        let abs = base.join(target.trim()).ok()?;
        Some(seg_url(abs.as_str()))
    };
    let mut out = String::with_capacity(text.len() + 256);
    for line in text.lines() {
        let l = line.trim_end();
        if l.is_empty() {
            out.push('\n');
        } else if let Some(rest) = l.strip_prefix('#') {
            // `URI="..."` inside a tag (keys, init segments, renditions).
            match rest.find("URI=\"") {
                Some(i) => {
                    let start = i + 5;
                    match rest[start..].find('"') {
                        Some(len) => {
                            let uri = &rest[start..start + len];
                            let new = wrap(uri).unwrap_or_default();
                            out.push('#');
                            out.push_str(&rest[..start]);
                            out.push_str(&new);
                            out.push_str(&rest[start + len..]);
                        }
                        None => {
                            out.push('#');
                            out.push_str(rest);
                        }
                    }
                }
                None => {
                    out.push('#');
                    out.push_str(rest);
                }
            }
            out.push('\n');
        } else {
            if let Some(w) = wrap(l) {
                out.push_str(&w);
            }
            out.push('\n');
        }
    }
    out
}

pub fn pct(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(char::from(b));
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// `GET /LiveTv/LiveStreamFiles/{stream}/stream.ts|stream.m3u8|seg.ts?u=…&k=…`
async fn stream_file(
    State(st): State<AppState>,
    Path((StreamId(stream), file)): Path<(StreamId, StreamFile)>,
    a: Authed,
) -> ApiResult<Response> {
    let s = a.session.clone();
    let sid = stream.clone();
    let src = blocking(&st.core, move |c| c.live_stream_get(&s, &sid)).await?;
    let token = token_of(&a);
    let feed_url = |name: &str| {
        let key = token.as_deref().map(|t| format!("?api_key={t}"));
        format!(
            "/LiveTv/LiveStreamFiles/{stream}/{name}{}",
            key.unwrap_or_default()
        )
    };
    let target = match file {
        StreamFile::Feed => return serve_feed(&st.core, &stream, &src, feed_url).await,
        StreamFile::FeedFile(name) => return serve_feed_file(&st.core, &src, &name).await,
        StreamFile::Stream => None,
        StreamFile::Segment => {
            let u = a
                .query
                .get("u")
                .ok_or_else(|| crate::error::bad_request("u is missing"))?;
            // Only an address one of our own playlists named.
            let k = a.query.get("k").unwrap_or_default();
            Some(open_stream_target(&stream, u, k).ok_or(ApiError(EngineError::Forbidden))?)
        }
    };
    let seg_url = move |abs: &str| {
        let (u, k) = seal_stream_target(&stream, abs);
        let file = segment_file(abs);
        let mut u = format!("/LiveTv/LiveStreamFiles/{stream}/{file}?u={u}&k={k}");
        if let Some(t) = &token {
            u.push_str(&format!("&api_key={t}"));
        }
        u
    };
    serve_live_stream(&st.core, &src, target.as_deref(), &seg_url).await
}

/// The playlist of a channel the engine turns into HLS; `address` makes the address of one of its
/// files. Shared by both APIs, like `serve_live_stream`.
pub async fn serve_feed(
    core: &engine_core::Core,
    stream: &str,
    src: &LiveSource,
    address: impl Fn(&str) -> String,
) -> ApiResult<Response> {
    let text = core.live_playlist(stream, src, address).await?;
    let mut r = text.into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/vnd.apple.mpegurl"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

/// One file of such a playlist.
pub async fn serve_feed_file(
    core: &engine_core::Core,
    src: &LiveSource,
    name: &str,
) -> ApiResult<Response> {
    let path = core.live_file(src, name).ok_or(EngineError::NotFound)?;
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| EngineError::NotFound)?;
    let len = file
        .metadata()
        .await
        .map_err(|_| EngineError::NotFound)?
        .len();
    let mut r = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(file)));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(if name.ends_with(".ts") {
            "video/mp2t"
        } else {
            "video/mp4"
        }),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(r)
}

/// The last good playlist of an address: when, its text, and the address that answered.
type Kept = (Instant, String, swiftly_net::Url);

/// By tuner and address. The right to watch is checked before every look.
static KEPT: LazyLock<Mutex<HashMap<(Id, String), Kept>>> = LazyLock::new(Mutex::default);

fn keep_playlist(key: (Id, String), text: String, url: swiftly_net::Url) {
    let mut m = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    m.retain(|_, k| k.0.elapsed() < KEPT_FOR);
    if m.len() < KEPT_MAX || m.contains_key(&key) {
        m.insert(key, (Instant::now(), text, url));
    }
}

fn kept_playlist(key: &(Id, String)) -> Option<(String, swiftly_net::Url)> {
    let m = KEPT.lock().unwrap_or_else(|p| p.into_inner());
    let (at, text, url) = m.get(key)?;
    (at.elapsed() < KEPT_FOR).then(|| (text.clone(), url.clone()))
}

/// How every playlist starts, some of them after a byte order mark.
const PLAYLIST_HEAD: &[u8] = b"#EXTM3U";
const BOM: &[u8] = b"\xef\xbb\xbf";
const HEAD_WAIT: Duration = Duration::from_secs(5);

/// What a station answered.
enum Answer {
    Playlist(String, swiftly_net::Url),
    /// Anything else: its first bytes, the rest and its content type.
    Bytes(Bytes, engine_livetv::guard::Fetched, String),
}

/// Why it did not, and whether that may be over in a moment (no answer, 5xx).
struct NoStream {
    error: EngineError,
    passing: bool,
}

impl NoStream {
    fn tuner(passing: bool) -> Self {
        NoStream {
            error: EngineError::External {
                provider: "tuner".into(),
            },
            passing,
        }
    }
}

async fn ask_station(src: &LiveSource, address: &str, limit: Duration) -> Result<Answer, NoStream> {
    let tuner =
        parse_tuner_source(&src.tuner.source).unwrap_or(Source::File(std::path::PathBuf::new()));
    let mut got = get_following(address, &tuner, src.tuner.reach(), limit, None)
        .await
        .map_err(|e| {
            tracing::warn!("live stream not opened: {e}");
            match e {
                FetchError::Refused(_) => NoStream {
                    error: EngineError::Forbidden,
                    passing: false,
                },
                FetchError::NoAnswer(_) => NoStream::tuner(true),
            }
        })?;
    // The address that answered: the lines of a playlist are relative to it.
    let status = got.response.status();
    // An HDHomeRun answers 503 when all its tuners are in use: say so, do not fail vaguely.
    if engine_livetv::hdhomerun::is_source(&src.tuner.source)
        && engine_livetv::hdhomerun::is_busy_status(status.as_u16())
    {
        return Err(NoStream {
            error: EngineError::External {
                provider: engine_livetv::hdhomerun::BUSY_PROVIDER.into(),
            },
            passing: false,
        });
    }
    if !status.is_success() {
        return Err(NoStream::tuner(status.is_server_error()));
    }
    let ctype = got
        .response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut body = Vec::new();
    if !is_hls(got.url.as_str()) && !ctype.contains("mpegurl") {
        // Many a provider hands out a playlist and calls it text: its first line says what it is.
        while body.len() < PLAYLIST_HEAD.len() + BOM.len() {
            match tokio::time::timeout(HEAD_WAIT, got.response.chunk()).await {
                Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
                Ok(Err(_)) => return Err(NoStream::tuner(true)),
                // Its end, or a station that is slow to begin: the player waits for that itself.
                Ok(Ok(None)) | Err(_) => break,
            }
        }
        if !body
            .strip_prefix(BOM)
            .unwrap_or(&body)
            .trim_ascii_start()
            .starts_with(PLAYLIST_HEAD)
        {
            return Ok(Answer::Bytes(body.into(), got, ctype));
        }
    }
    while let Some(chunk) = got
        .response
        .chunk()
        .await
        .map_err(|_| NoStream::tuner(true))?
    {
        if body.len() + chunk.len() > MAX_PLAYLIST {
            return Err(NoStream::tuner(false));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Answer::Playlist(
        String::from_utf8_lossy(body.strip_prefix(BOM).unwrap_or(&body)).into_owned(),
        got.url,
    ))
}

/// Opens a live stream (the channel's address, or with `segment` one address of its playlist) and
/// passes the bytes through: an HLS playlist is rewritten so every line comes back through
/// `seg_url`. The caller has checked that `segment` is an address our own playlist named. Shared by the Jellyfin route above and the Swiftly API's signed stream route.
pub async fn serve_live_stream(
    core: &engine_core::Core,
    src: &LiveSource,
    segment: Option<&str>,
    seg_url: &(dyn Fn(&str) -> String + Sync),
) -> ApiResult<Response> {
    // Before the provider answers: a limit set meanwhile counts too.
    let running = core.running_channel(src);
    let address = segment.unwrap_or(&src.channel.url);
    let key = (src.tuner.id, address.to_owned());
    let kept = kept_playlist(&key);
    // A tuner that never answers must not hang the player, one that just did even less.
    let limit = Duration::from_secs(if kept.is_some() { 4 } else { 20 });
    let answer = match (ask_station(src, address, limit).await, kept) {
        (Ok(a), _) => {
            if let Answer::Playlist(text, url) = &a {
                keep_playlist(key, text.clone(), url.clone());
            }
            a
        }
        (Err(e), Some((text, url))) if e.passing => Answer::Playlist(text, url),
        (Err(e), _) => return Err(ApiError(e.error)),
    };
    let mut out = match answer {
        Answer::Playlist(text, target) => {
            let mut r = rewrite_playlist(&text, &target, seg_url).into_response();
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/vnd.apple.mpegurl"),
            );
            r
        }
        Answer::Bytes(first, got, ctype) => {
            let ct = if ctype.is_empty()
                || ctype.starts_with("text/")
                || ctype == "application/octet-stream"
            {
                "video/mp2t".to_owned()
            } else {
                ctype
            };
            let body = Body::from_stream(futures_util::stream::unfold(
                (Some(first).filter(|b| !b.is_empty()), got.response),
                |(first, mut r)| async move {
                    if let Some(b) = first {
                        return Some((Ok::<Bytes, std::io::Error>(b), (None, r)));
                    }
                    match r.chunk().await {
                        Ok(Some(b)) => Some((Ok(b), (None, r))),
                        _ => None,
                    }
                },
            ));
            // One endless answer: it asks for no right again, so it ends when the right does.
            let mut r = Response::new(crate::stream::while_allowed(body, running));
            if let Ok(v) = HeaderValue::from_str(&ct) {
                r.headers_mut().insert(header::CONTENT_TYPE, v);
            }
            r
        }
    };
    out.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    Ok(out)
}

/// The cached logo of a live channel as an image source; `None` when `id` is no channel.
/// A failed fetch is remembered by the cache for ten minutes.
pub(crate) async fn channel_logo(
    core: &engine_core::Core,
    id: Id,
    kind: &str,
    index: u32,
) -> Option<ApiResult<engine_core::ImageFile>> {
    let c = core.clone();
    let found = tokio::task::spawn_blocking(move || {
        let ch = c.livetv_channel_all(id).ok().flatten()?;
        let t = c.livetv_store().ok()?.tuner(ch.tuner).ok().flatten()?;
        Some((ch, t))
    })
    .await
    .ok()
    .flatten();
    let (ch, tuner) = found?;
    Some(logo_file(core, &ch, &tuner, kind, index).await)
}

/// `id` is a channel and `tag` is not the one of its logo.
pub(crate) fn logo_without_tag(core: &engine_core::Core, id: Id, tag: Option<&str>) -> bool {
    let Ok(Some(ch)) = core.livetv_channel_all(id) else {
        return false;
    };
    let own = ch.logo.as_deref().map(engine_livetv::logo::tag_for);
    own.is_none() || own.as_deref() != tag
}

async fn logo_file(
    core: &engine_core::Core,
    ch: &Channel,
    tuner: &engine_livetv::Tuner,
    kind: &str,
    index: u32,
) -> ApiResult<engine_core::ImageFile> {
    let cache = core.livetv_logos().ok_or(EngineError::NotFound)?;
    if !kind.eq_ignore_ascii_case("primary") || index != 0 || !engine_livetv::logo::has_logo(ch) {
        return Err(EngineError::NotFound.into());
    }
    let logo = cache.get(ch, tuner).await.map_err(|e| {
        tracing::debug!(channel = %ch.name, error = %e, "channel logo not available");
        EngineError::NotFound
    })?;
    let file = std::fs::File::open(&logo.path).map_err(|_| EngineError::NotFound)?;
    let size = file.metadata().map_err(|_| EngineError::NotFound)?.len();
    Ok(engine_core::ImageFile {
        file,
        size,
        tag: logo.tag,
        content_type: logo.content_type,
        path: logo.path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates() {
        assert_eq!(parse_iso("1970-01-01T00:00:01.0000000Z"), Some(1000));
        assert_eq!(parse_iso("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_iso("garbage"), None);
    }

    #[test]
    fn iso_dates_with_multibyte_characters_do_not_panic() {
        assert_eq!(parse_iso("2026-12-01T100000:ä"), None);
        assert_eq!(parse_iso("2026-12-01T10:00:00+aä00"), None);
        assert_eq!(parse_iso("2026-12-01T10:00:00ää"), None);
    }

    #[test]
    fn playlist_rewrite_stays_on_the_route() {
        let base = swiftly_net::Url::parse("http://h/a/b.m3u8").unwrap();
        let out = rewrite_playlist(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXTINF:4,\nseg1.ts\nhttp://h/x/seg2.ts\n",
            &base,
            &|abs| format!("/LiveTv/LiveStreamFiles/abc/seg?u={}&api_key=tok", pct(abs)),
        );
        assert!(out.contains(
            "URI=\"/LiveTv/LiveStreamFiles/abc/seg?u=http%3A%2F%2Fh%2Fa%2Fk.key&api_key=tok\""
        ));
        assert!(out.contains("seg?u=http%3A%2F%2Fh%2Fa%2Fseg1.ts&api_key=tok"));
        assert!(out.contains("seg?u=http%3A%2F%2Fh%2Fx%2Fseg2.ts"));
    }
}
