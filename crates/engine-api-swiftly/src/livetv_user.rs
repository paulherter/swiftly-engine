//! Live TV for people (LIVE-3): the channel line-up with groups and favourites, the guide, one
//! programme, and the play plan of a channel. The admin side is `livetv.rs`.
//!
//! Where it lives: the line-up and its rules (duplicates, groups, which entry plays) are
//! `engine_livetv::lineup`, the person's rights and the open streams are `engine_core::livetv`;
//! this file only reads the query, asks the core and writes the wire types.
//!
//! A channel stream is passed through by `GET /livetv/streams/{stream}/{file}?sig=`: the
//! signature in the plan is the proof (no device token in the URL), the bytes come from
//! `engine_api_jellyfin::serve_live_stream`, the same code the Jellyfin route uses.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use engine_core::Core;
use engine_core::livetv::{is_segment_file, open_stream_target, seal_stream_target, segment_file};
use engine_core::transcode::ClientProfile;
use engine_domain::{EngineError, Id};
use engine_livetv::ProgramRow;
use engine_livetv::feed::is_hls;
use engine_livetv::hub::{Mode, is_live_file};
use engine_livetv::lineup::{self, Health, LineupChannel};
use serde::Deserialize;
use swiftly_proto::livetv as w;
use swiftly_proto::v1::play::PlayMethod;

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, PeerInfo, V1Json, V1Path, V1Query};
use crate::{Entry, V1State, blocking};

/// Channels per page: default and largest.
const CHANNELS_DEFAULT: usize = 100;
const CHANNELS_MAX: usize = 500;
/// Guide rows (channels) per page: default and largest.
const GUIDE_DEFAULT: usize = 20;
const GUIDE_MAX: usize = 100;
/// The guide window: default length and the longest allowed.
const WINDOW_DEFAULT_MS: i64 = 3 * 3_600_000;
const WINDOW_MAX_MS: i64 = 48 * 3_600_000;
/// Most programmes one channel contributes to one guide page.
const PER_CHANNEL_MAX: u32 = 400;

pub(crate) fn routes() -> Vec<Entry> {
    let small = axum::extract::DefaultBodyLimit::max(16 * 1024);
    vec![
        ("/livetv", &["GET"], get(info)),
        ("/livetv/channels", &["GET"], get(channels)),
        ("/livetv/channels/{id}", &["GET"], get(channel)),
        (
            "/livetv/channels/{id}/favorite",
            &["PUT", "DELETE"],
            put(favorite_on).delete(favorite_off),
        ),
        ("/livetv/groups", &["GET"], get(groups)),
        ("/livetv/guide", &["GET"], get(guide)),
        ("/livetv/programs/{id}", &["GET"], get(program)),
        ("/livetv/plan", &["POST"], post(plan).layer(small)),
        ("/livetv/streams/{stream}", &["DELETE"], delete(close)),
        (
            "/livetv/streams/{stream}/{file}",
            &["GET"],
            get(stream_file),
        ),
    ]
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

// ---- reading the line-up ------------------------------------------------------------------

/// Everything one answer needs about the person's line-up.
struct View {
    lineup: Vec<LineupChannel>,
    favorites: HashSet<Id>,
    health: HashMap<Id, Health>,
    programs_ok: bool,
    logos: bool,
}

fn view(c: &Core, s: &engine_core::Session) -> engine_domain::Result<View> {
    let lineup = c.livetv_lineup(s)?;
    let favorites = c.livetv_lineup_favorites(s, &lineup)?;
    Ok(View {
        health: c.livetv_health()?,
        programs_ok: c.livetv_programs_allowed(s),
        logos: c.livetv_logos().is_some(),
        lineup,
        favorites,
    })
}

fn health_of(h: Option<Health>) -> Option<w::StreamHealth> {
    h.map(|h| match h {
        Health::Dead => w::StreamHealth::Dead,
        Health::Geo => w::StreamHealth::Geo,
    })
}

fn kind_of(k: lineup::ProgramKind) -> w::ProgramKind {
    match k {
        lineup::ProgramKind::Movie => w::ProgramKind::Movie,
        lineup::ProgramKind::Series => w::ProgramKind::Series,
        lineup::ProgramKind::News => w::ProgramKind::News,
        lineup::ProgramKind::Sports => w::ProgramKind::Sports,
        lineup::ProgramKind::Kids => w::ProgramKind::Kids,
        lineup::ProgramKind::Other => w::ProgramKind::Other,
    }
}

fn program_dto(p: &ProgramRow, channel: Id, with_overview: bool) -> w::LiveProgram {
    w::LiveProgram {
        id: p.id,
        channel_id: channel,
        title: p.title.clone(),
        subtitle: p.subtitle.clone(),
        overview: if with_overview {
            p.overview.clone()
        } else {
            None
        },
        start_ms: p.start,
        end_ms: p.end,
        categories: p.categories.clone(),
        kind: kind_of(lineup::program_kind(
            &p.categories,
            p.episode.is_some() || p.subtitle.is_some(),
        )),
        season: p.season,
        episode: p.episode,
        is_new: p.is_new,
        is_repeat: p.is_repeat,
    }
}

fn channel_dto(
    v: &View,
    l: &LineupChannel,
    airing: Option<(Option<&ProgramRow>, Option<&ProgramRow>)>,
) -> w::LiveChannel {
    let logo_member = l
        .logo_from
        .filter(|_| v.logos)
        .and_then(|id| l.members.iter().find(|m| m.id == id));
    let tag = logo_member
        .and_then(|m| m.logo.as_deref())
        .map(engine_livetv::logo::tag_for);
    let (now, next) = airing.unwrap_or((None, None));
    w::LiveChannel {
        id: l.id,
        number: l.number.clone(),
        name: l.name.clone(),
        logo_url: logo_member
            .zip(tag.as_ref())
            .map(|(m, t)| format!("/swiftly/v1/images/{}/primary?tag={t}", m.id)),
        logo_tag: tag,
        groups: l.groups.clone(),
        favorite: v.favorites.contains(&l.id),
        now: now.map(|p| program_dto(p, l.id, false)),
        next: next.map(|p| program_dto(p, l.id, false)),
        health: health_of(lineup::channel_health(l, &v.health)),
        alternates: l
            .members
            .iter()
            .skip(1)
            .map(|m| w::LiveAlternate {
                id: m.id,
                name: m.name.clone(),
                health: health_of(v.health.get(&m.id).copied()),
            })
            .collect(),
    }
}

/// Per line-up channel id: the programme on air and the one after it.
type OnAir = HashMap<Id, (Option<ProgramRow>, Option<ProgramRow>)>;

/// On air now and the programme after it, per line-up channel (by id). One small query per channel.
fn airing(
    c: &Core,
    s: &engine_core::Session,
    chans: &[&LineupChannel],
    now: i64,
) -> engine_domain::Result<OnAir> {
    let mut out = HashMap::new();
    for l in chans {
        let Some(g) = l.guide_id() else { continue };
        let rows = c.livetv_programs(s, &[g.to_owned()], now, now + 24 * 3_600_000, 2)?;
        let mut it = rows.into_iter();
        let first = it.next();
        let entry = match first {
            Some(p) if p.start <= now => (Some(p), it.next()),
            Some(p) => (None, Some(p)),
            None => continue,
        };
        out.insert(l.id, entry);
    }
    Ok(out)
}

// ---- queries ------------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelQuery {
    /// Only this group (case ignored).
    group: Option<String>,
    /// `true`: only favourites.
    favorite: Option<bool>,
    /// Name contains (letters and digits only, case ignored).
    q: Option<String>,
    /// `false` leaves `now` and `next` out (faster). Default true.
    now: Option<bool>,
    limit: Option<u32>,
    cursor: Option<String>,
}

fn offset(cursor: Option<&str>) -> Result<usize, ApiError> {
    match cursor {
        None | Some("") => Ok(0),
        Some(c) => c
            .strip_prefix('o')
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| invalid("cursor is not one this server made")),
    }
}

fn page_limit(l: Option<u32>, default: usize, max: usize) -> usize {
    l.map_or(default, |l| l as usize).clamp(1, max)
}

/// The line-up channels that match the filters, in guide order.
fn matching<'a>(v: &'a View, q: &ChannelQuery) -> Vec<&'a LineupChannel> {
    let want =
        q.q.as_deref()
            .map(engine_livetv::ingest::norm_name)
            .filter(|w| !w.is_empty());
    v.lineup
        .iter()
        .filter(|l| {
            q.group.as_deref().is_none_or(|g| l.in_group(g.trim()))
                && (q.favorite != Some(true) || v.favorites.contains(&l.id))
                && want
                    .as_deref()
                    .is_none_or(|w| engine_livetv::ingest::norm_name(&l.name).contains(w))
        })
        .collect()
}

// ---- handlers -----------------------------------------------------------------------------

async fn info(State(st): State<V1State>, a: Authed) -> Result<Json<w::LiveInfo>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        let range = match c.livetv_store() {
            Ok(store) if c.livetv_programs_allowed(&s) => store.guide_range()?,
            _ => None,
        };
        Ok(w::LiveInfo {
            enabled: !v.lineup.is_empty(),
            channels: u32::try_from(v.lineup.len()).unwrap_or(u32::MAX),
            groups: u32::try_from(lineup::group_counts(&v.lineup).len()).unwrap_or(u32::MAX),
            favorites: u32::try_from(v.favorites.len()).unwrap_or(u32::MAX),
            guide_from_ms: range.map(|r| r.0),
            guide_to_ms: range.map(|r| r.1),
        })
    })
    .await?;
    Ok(Json(out))
}

async fn channels(
    State(st): State<V1State>,
    a: Authed,
    V1Query(q): V1Query<ChannelQuery>,
) -> Result<Json<w::LiveChannelPage>, ApiError> {
    let start = offset(q.cursor.as_deref())?;
    let limit = page_limit(q.limit, CHANNELS_DEFAULT, CHANNELS_MAX);
    let with_now = q.now.unwrap_or(true);
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        let all = matching(&v, &q);
        let page: Vec<&LineupChannel> = all.iter().skip(start).take(limit).copied().collect();
        let on_air = if with_now && v.programs_ok {
            airing(c, &s, &page, now_ms())?
        } else {
            HashMap::new()
        };
        let items = page
            .iter()
            .map(|l| {
                let now_next = on_air.get(&l.id).map(|(n, x)| (n.as_ref(), x.as_ref()));
                channel_dto(&v, l, now_next)
            })
            .collect();
        let end = start.saturating_add(limit);
        Ok(w::LiveChannelPage {
            items,
            next_cursor: (end < all.len()).then(|| format!("o{end}")),
            total: u32::try_from(all.len()).unwrap_or(u32::MAX),
        })
    })
    .await?;
    Ok(Json(out))
}

async fn channel(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::LiveChannel>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        let l = v
            .lineup
            .iter()
            .find(|l| l.has_member(id))
            .ok_or(EngineError::NotFound)?;
        let on_air = if v.programs_ok {
            airing(c, &s, &[l], now_ms())?
        } else {
            HashMap::new()
        };
        let now_next = on_air.get(&l.id).map(|(n, x)| (n.as_ref(), x.as_ref()));
        Ok(channel_dto(&v, l, now_next))
    })
    .await?;
    Ok(Json(out))
}

async fn set_favorite(
    st: V1State,
    a: Authed,
    id: Id,
    on: bool,
) -> Result<Json<w::LiveChannel>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let l = c
            .livetv_lineup_channel(&s, id)?
            .ok_or(EngineError::NotFound)?;
        c.livetv_set_lineup_favorite(&s, &l, on)?;
        let v = view(c, &s)?;
        let l = v
            .lineup
            .iter()
            .find(|x| x.id == l.id)
            .ok_or(EngineError::NotFound)?;
        Ok(channel_dto(&v, l, None))
    })
    .await?;
    Ok(Json(out))
}

async fn favorite_on(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::LiveChannel>, ApiError> {
    set_favorite(st, a, id, true).await
}

async fn favorite_off(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::LiveChannel>, ApiError> {
    set_favorite(st, a, id, false).await
}

async fn groups(State(st): State<V1State>, a: Authed) -> Result<Json<w::LiveGroupList>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        Ok(w::LiveGroupList {
            groups: lineup::group_counts(&v.lineup)
                .into_iter()
                .map(|(name, n)| w::LiveGroup {
                    name,
                    channels: u32::try_from(n).unwrap_or(u32::MAX),
                })
                .collect(),
            favorites: u32::try_from(v.favorites.len()).unwrap_or(u32::MAX),
            total: u32::try_from(v.lineup.len()).unwrap_or(u32::MAX),
        })
    })
    .await?;
    Ok(Json(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GuideQuery {
    /// Window start, ms since 1970. Default: now.
    from: Option<i64>,
    /// Window end. Default: `from` + 3 h; at most 48 h after `from`.
    to: Option<i64>,
    group: Option<String>,
    favorite: Option<bool>,
    q: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
}

async fn guide(
    State(st): State<V1State>,
    a: Authed,
    V1Query(q): V1Query<GuideQuery>,
) -> Result<Json<w::LiveGuidePage>, ApiError> {
    let from = q.from.unwrap_or_else(now_ms);
    let to = q.to.unwrap_or(from.saturating_add(WINDOW_DEFAULT_MS));
    if to <= from || to.saturating_sub(from) > WINDOW_MAX_MS {
        return Err(invalid("the window is longer than 0 and at most 48 hours"));
    }
    let start = offset(q.cursor.as_deref())?;
    let limit = page_limit(q.limit, GUIDE_DEFAULT, GUIDE_MAX);
    let filter = ChannelQuery {
        group: q.group,
        favorite: q.favorite,
        q: q.q,
        now: None,
        limit: None,
        cursor: None,
    };
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        let all = matching(&v, &filter);
        let rows = all
            .iter()
            .skip(start)
            .take(limit)
            .map(|l| {
                let programs = match l.guide_id() {
                    Some(g) if v.programs_ok => c
                        .livetv_programs(&s, &[g.to_owned()], from, to, PER_CHANNEL_MAX)?
                        .iter()
                        .map(|p| program_dto(p, l.id, false))
                        .collect(),
                    _ => Vec::new(),
                };
                Ok(w::LiveGuideRow {
                    channel: channel_dto(&v, l, None),
                    programs,
                })
            })
            .collect::<engine_domain::Result<Vec<_>>>()?;
        let end = start.saturating_add(limit);
        Ok(w::LiveGuidePage {
            from_ms: from,
            to_ms: to,
            rows,
            next_cursor: (end < all.len()).then(|| format!("o{end}")),
            total: u32::try_from(all.len()).unwrap_or(u32::MAX),
        })
    })
    .await?;
    Ok(Json(out))
}

async fn program(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<Json<w::LiveProgramDetail>, ApiError> {
    let s = a.session;
    let out = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        if !v.programs_ok {
            return Err(EngineError::NotFound);
        }
        let p = c.livetv_program(&s, id)?.ok_or(EngineError::NotFound)?;
        let l = v
            .lineup
            .iter()
            .find(|l| l.guide_id() == Some(p.xml_channel.as_str()))
            .ok_or(EngineError::NotFound)?;
        let now = now_ms();
        Ok(w::LiveProgramDetail {
            program: program_dto(&p, l.id, true),
            channel: channel_dto(&v, l, None),
            on_air: p.start <= now && p.end > now,
        })
    })
    .await?;
    Ok(Json(out))
}

async fn plan(
    State(st): State<V1State>,
    a: Authed,
    V1Json(req): V1Json<w::LivePlanRequest>,
) -> Result<Json<w::LivePlan>, ApiError> {
    let s = a.session.clone();
    let profile = req
        .accept
        .map(|x| ClientProfile::plain(x.containers, x.video_codecs, x.audio_codecs));
    let (mut out, src, rules) = blocking(&st.core, move |c| {
        let v = view(c, &s)?;
        let l = v
            .lineup
            .iter()
            .find(|l| l.has_member(req.channel_id))
            .ok_or(EngineError::NotFound)?;
        // An alternate's id as `channelId` asks for that very stream.
        let ask = req
            .source_id
            .or_else(|| (req.channel_id != l.id).then_some(req.channel_id));
        if let Some(own) = req.source_id
            && !l.has_member(own)
        {
            return Err(EngineError::invalid(
                "sourceId",
                "not a stream of this channel",
            ));
        }
        let opened = c.livetv_open(&s, l, ask)?;
        let hls = is_hls(&opened.source.channel.url);
        let file = if hls { "stream.m3u8" } else { "stream.ts" };
        let on_air = if v.programs_ok {
            airing(c, &s, &[l], now_ms())?
        } else {
            HashMap::new()
        };
        let now_next = on_air.get(&l.id).map(|(n, x)| (n.as_ref(), x.as_ref()));
        let plan = w::LivePlan {
            url: format!(
                "/swiftly/v1/livetv/streams/{}/{file}?sig={}",
                opened.stream, opened.sig
            ),
            stream_id: opened.stream,
            method: PlayMethod::DirectStream,
            expires_at: opened.expires_at,
            container: if hls { "hls" } else { "mpegts" }.into(),
            is_live: true,
            source_id: opened.source.channel.id,
            channel: channel_dto(&v, l, now_next),
        };
        Ok((plan, opened.source, c.live_rules(&s)))
    })
    .await?;
    if let Some(p) = profile {
        let watch = st
            .core
            .live_watch(&a.session, &out.stream_id, &src, &p, rules)
            .await;
        match watch {
            Ok(watch) => {
                if let Some(mode) = watch.feed {
                    out.url = out
                        .url
                        .replace("/stream.m3u8?", "/live.m3u8?")
                        .replace("/stream.ts?", "/live.m3u8?");
                    out.container = "hls".into();
                    out.method = match mode {
                        Mode::Copy => PlayMethod::RemuxAudio,
                        Mode::Convert => PlayMethod::Transcode,
                    };
                }
            }
            Err(e) => {
                st.core.live_stream_close(&a.session, &out.stream_id);
                return Err(e.into());
            }
        }
    }
    Ok(Json(out))
}

/// An open stream's id: 32 hex digits, as `Core::live_stream_open` makes them. Anything else
/// fails to parse and never reaches a handler (a path value is never a file name, SEC-26).
struct StreamId(String);

impl<'de> Deserialize<'de> for StreamId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(StreamId(s.to_ascii_lowercase()))
        } else {
            Err(serde::de::Error::custom("not a stream id"))
        }
    }
}

/// The file part of a stream address: the station's own stream, or the engine's HLS of it.
#[derive(Clone, PartialEq, Eq)]
enum StreamFile {
    Stream,
    Segment,
    Feed,
    FeedFile(String),
}

impl<'de> Deserialize<'de> for StreamFile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match String::deserialize(d)?.as_str() {
            "stream.ts" | "stream.m3u8" => Ok(StreamFile::Stream),
            f if is_segment_file(f) => Ok(StreamFile::Segment),
            "live.m3u8" => Ok(StreamFile::Feed),
            f if is_live_file(f) => Ok(StreamFile::FeedFile(f.to_owned())),
            _ => Err(serde::de::Error::custom("not a live stream file")),
        }
    }
}

async fn close(
    State(st): State<V1State>,
    a: Authed,
    V1Path(StreamId(id)): V1Path<StreamId>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| {
        c.live_stream_close(&s, &id);
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct StreamParams {
    sig: Option<String>,
    /// For `seg`: the sealed address of the playlist line.
    u: Option<String>,
    /// For `seg`: the signature the engine wrote beside `u`.
    k: Option<String>,
}

/// `GET /livetv/streams/{stream}/stream.ts|stream.m3u8|seg.ts?sig=`: no token, the signature is the
/// proof and is good for this open stream only.
async fn stream_file(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    V1Path((StreamId(stream), file)): V1Path<(StreamId, StreamFile)>,
    V1Query(q): V1Query<StreamParams>,
) -> Result<Response, ApiError> {
    let sealed = match file {
        StreamFile::Segment => Some(q.u.ok_or_else(|| invalid("u is missing"))?),
        _ => None,
    };
    let sig = q.sig.unwrap_or_default();
    let (sid, sg) = (stream.clone(), sig.clone());
    let src = blocking(&st.core, move |c| {
        c.live_stream_verify(&sid, &sg, peer.place())
    })
    .await?;
    // Only an address one of our own playlists named.
    let segment = sealed
        .map(|u| {
            open_stream_target(&stream, &u, q.k.as_deref().unwrap_or_default())
                .ok_or(ApiError(EngineError::Forbidden))
        })
        .transpose()?;
    let (sid2, sig2) = (stream.clone(), sig.clone());
    let seg_url = move |abs: &str| {
        let (u, k) = seal_stream_target(&stream, abs);
        let file = segment_file(abs);
        format!("/swiftly/v1/livetv/streams/{stream}/{file}?u={u}&k={k}&sig={sig}")
    };
    let served = match &file {
        StreamFile::Feed => {
            engine_api_jellyfin::serve_feed(&st.core, &sid2, &src, |name| {
                format!("/swiftly/v1/livetv/streams/{sid2}/{name}?sig={sig2}")
            })
            .await
        }
        StreamFile::FeedFile(name) => {
            engine_api_jellyfin::serve_feed_file(&st.core, &src, name).await
        }
        _ => {
            engine_api_jellyfin::serve_live_stream(&st.core, &src, segment.as_deref(), &seg_url)
                .await
        }
    };
    let mut res = served.map_err(|e| ApiError(e.0))?;
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}
