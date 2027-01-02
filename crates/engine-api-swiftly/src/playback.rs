//! Playback and search on v1: capability profiles, the plan, play sessions, the signed file URL
//! and `GET /search` (ARCHITECTURE.md 2.7a, SECURITY.md 2.9).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use engine_core::subs::RawFormat;
use engine_core::subtitle_need_for;
use engine_core::{PlayExtra, ProgressKind};
use engine_domain::search_text::TitleSearch;
use engine_domain::{EngineError, Id, ItemKind, ItemQuery, StreamKind};
use serde::Deserialize;
use swiftly_proto::v1 as w;
use swiftly_proto::v1::play as p;
use swiftly_rules::chapter::{Chapter, ChapterBar};

use crate::error::{ApiError, invalid};
use crate::extract::{Authed, PeerInfo, V1Json, V1Path, V1Query};
use crate::{V1State, blocking, map};

pub async fn capabilities(
    State(st): State<V1State>,
    a: Authed,
    V1Json(caps): V1Json<p::Capabilities>,
) -> Json<p::CapabilitiesId> {
    Json(p::CapabilitiesId {
        capabilities_id: st.core.register_capabilities(a.session.user.id, caps),
    })
}

pub async fn prepare(
    State(st): State<V1State>,
    a: Authed,
    V1Json(req): V1Json<p::PrepareRequest>,
) -> Result<Json<p::PrepareResponse>, ApiError> {
    let s = a.session;
    let g = blocking(&st.core, move |c| {
        c.prepare_play(&s, req.item_id, req.file_id)
    })
    .await?;
    Ok(Json(p::PrepareResponse {
        play_session_id: g.session.id,
        file_id: g.session.file,
    }))
}

fn segment_kind(k: engine_domain::SegmentKind) -> p::SegmentKind {
    use engine_domain::SegmentKind as K;
    match k {
        K::Intro => p::SegmentKind::Intro,
        K::Recap => p::SegmentKind::Recap,
        K::Outro => p::SegmentKind::Outro,
        K::Preview => p::SegmentKind::Preview,
        K::Commercial => p::SegmentKind::Commercial,
        K::Unknown => p::SegmentKind::Unknown,
    }
}

fn file_url(id: &str, sig: &str) -> String {
    format!("/swiftly/v1/play/{id}/file?sig={sig}")
}

pub async fn plan(
    State(st): State<V1State>,
    a: Authed,
    V1Json(req): V1Json<p::PlanRequest>,
) -> Result<Json<p::PlanResponse>, ApiError> {
    Ok(Json(plan_for(&st, a.session, a.local, a.from, req).await?))
}

/// The plan of one item for one person.
pub(crate) async fn plan_for(
    st: &V1State,
    s: engine_core::Session,
    local: bool,
    from: String,
    mut req: p::PlanRequest,
) -> Result<p::PlanResponse, ApiError> {
    let out = blocking(&st.core, move |c| {
        let (caps_id, caps) = match (req.capabilities.clone(), req.capabilities_id.as_deref()) {
            (Some(inline), _) => {
                let id = c.register_capabilities(s.user.id, inline);
                let caps = c.capabilities(s.user.id, &id)?;
                (id, caps)
            }
            (None, Some(id)) => (id.to_owned(), c.capabilities(s.user.id, id)?),
            (None, None) => {
                return Err(EngineError::invalid(
                    "capabilities",
                    "send capabilities or capabilitiesId",
                ));
            }
        };
        // A client outside the LAN never gets more than the person's (or the server's) remote cap.
        let cap_bps =
            c.capped_bitrate(&s, local, req.max_bitrate_kbps.map(|k| u64::from(k) * 1000));
        let grant = match req.play_session_id.as_deref() {
            Some(id) => {
                let g = c.grant_of(&s, id)?;
                if g.session.item != req.item_id {
                    return Err(EngineError::invalid(
                        "playSessionId",
                        "belongs to another item",
                    ));
                }
                g
            }
            // A new session can push out one that runs: a question must not.
            None if req.probe => {
                return Err(EngineError::invalid(
                    "playSessionId",
                    "a probe needs a session",
                ));
            }
            None => {
                // A film in parts without a named file starts in the part that holds the place.
                if req.file_id.is_none()
                    && let Some(at) = req.start_ms.filter(|at| *at > 0)
                {
                    let parts = c.parts_of(&c.item_row(&s, req.item_id)?)?;
                    if let Some(p) = parts.get(engine_core::part_at(&parts, at)) {
                        req.file_id = Some(p.file_id);
                        req.start_ms = Some((at - p.offset_ms).max(0));
                    } else {
                        // The place in a longer cut goes on in that cut.
                        req.file_id = c.version_at_place(&s, req.item_id, at)?;
                    }
                }
                // A player with the whole list begins with the best file: the others are levels of it.
                let fit = cap_bps.filter(|_| !req.levels);
                c.prepare_play_limited(&s, req.item_id, req.file_id, fit)?
            }
        };
        let caps_max_height = caps.max_height;
        let known_line = c.line_of(s.user.id, &from);
        let line = req.max_bitrate_kbps.or(known_line);
        let free = (
            std::sync::Arc::clone(&caps),
            c.capped_bitrate(&s, local, None),
        );
        let screen = caps.display_width.zip(caps.display_height);
        let limit_asked = req
            .max_bitrate_kbps
            .map(|k| u64::from(k) * 1000)
            .or(caps.max_bitrate);
        let caps = match cap_bps {
            Some(cap) if caps.max_bitrate.is_none_or(|m| m > cap) => {
                let mut capped = (*caps).clone();
                capped.max_bitrate = Some(cap);
                std::sync::Arc::new(capped)
            }
            _ => caps,
        };
        req.max_bitrate_kbps = cap_bps.map(|b| u32::try_from(b / 1000).unwrap_or(u32::MAX));
        let (decision, source) = c.decide_plan_ask(
            &grant.session,
            &s,
            &caps,
            engine_core::PlanAsk {
                audio_index: req.audio_index,
                subtitle_index: req.subtitle_index,
                burn_subtitle: req.burn_subtitle,
                failed: &req.failed,
            },
        )?;
        let mut decision = decision;
        // The address of a player that takes no list.
        let converts = decision.method == p::PlayMethod::Transcode;
        let burning = decision.subtitle.as_ref().is_some_and(|x| {
            matches!(
                x.delivery,
                p::SubtitleDelivery::BurnedIn | p::SubtitleDelivery::NeedsTranscode
            )
        });
        let choice = if req.levels && !burning && req.failed.is_empty() {
            plan_levels(c, &s, &grant, &source, &mut decision, &req, line, &free)?
        } else {
            engine_core::levels::LevelPlan::default()
        };
        let own_audio = decision.audio_index.filter(|_| req.audio_index.is_none());
        if !req.probe {
            c.note_plan(&grant.session.id, decision.method, own_audio);
        }
        if !req.probe
            && (req.audio_index.is_some()
                || !matches!(
                    decision.method,
                    p::PlayMethod::DirectPlay | p::PlayMethod::NeedsPlayer
                ))
        {
            c.warm_index(&source.file);
        }
        let streams = source
            .info
            .as_ref()
            .map(|i| {
                i.streams
                    .iter()
                    .filter_map(|st| {
                        let kind = match st.kind? {
                            StreamKind::Video => "video",
                            StreamKind::Audio => "audio",
                            StreamKind::Subtitle => "subtitle",
                            _ => return None,
                        };
                        let subtitle = kind == "subtitle";
                        let bitmap = subtitle
                            && engine_core::subs::sub_kind(st) == engine_core::subs::SubKind::Image;
                        Some(p::PlanStream {
                            index: st.idx,
                            kind: kind.into(),
                            codec: st.codec.clone(),
                            language: st.language.clone(),
                            title: st.title.clone(),
                            channels: st.channels.filter(|_| kind == "audio"),
                            is_default: st.is_default,
                            is_forced: st.is_forced,
                            bitmap,
                            burn_in: subtitle
                                && subtitle_need_for(&caps, req.burn_subtitle, st)
                                    == Some(p::Reason::SubtitleBurnIn),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let fonts = source
            .info
            .as_ref()
            .map(|i| {
                i.streams
                    .iter()
                    .filter(|st| st.kind == Some(StreamKind::Attachment) && st.width.is_none())
                    .map(|st| p::PlanFont {
                        index: st.idx,
                        name: st.title.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Burn-in needs the live encode: the pre-made levels carry no subtitle.
        let burned = decision
            .subtitle
            .as_ref()
            .is_some_and(|s| s.delivery == p::SubtitleDelivery::BurnedIn);
        let needs_transcode = decision
            .subtitle
            .as_ref()
            .is_some_and(|s| s.delivery == p::SubtitleDelivery::NeedsTranscode);
        let wrong_colors = decision
            .reasons
            .contains(&p::Reason::DolbyVisionUnconvertible);
        let off_message =
            if wrong_colors && (needs_transcode || decision.method == p::PlayMethod::NeedsPlayer) {
                Some(engine_core::transcode::DV5_TEXT.to_owned())
            } else if needs_transcode {
                Some(
                    if c.transcoding_available() && !s.user.policy.enable_transcoding {
                        engine_core::tcswitch::SUBTITLE_NO_RIGHT_TEXT
                    } else if c.transcoding_available() {
                        engine_core::tcswitch::SUBTITLE_OFF_TEXT
                    } else {
                        engine_core::tcswitch::SUBTITLE_NO_FFMPEG_TEXT
                    }
                    .to_owned(),
                )
            } else if decision.method == p::PlayMethod::NeedsPlayer
                && decision.reasons.contains(&p::Reason::TranscodingNotAllowed)
            {
                Some(engine_core::tcswitch::NO_RIGHT_TEXT.to_owned())
            } else {
                decision
                    .reasons
                    .contains(&p::Reason::TranscodingOff)
                    .then(|| {
                        if source.disc_parts.is_empty() {
                            engine_core::tcswitch::OFF_TEXT
                        } else {
                            engine_core::tcswitch::DISC_OFF_TEXT
                        }
                        .to_owned()
                    })
            };
        // A pre-made version carries only the file's own sound: not when the person, or their
        // language, chose another track.
        let other_sound = (req.audio_index.is_some() || source.wished_audio().is_some())
            && decision.audio_index != source.native_audio();
        let premade = !burned && !other_sound;
        let optimized = premade && c.optimized_for_plan(grant.session.file, req.max_bitrate_kbps);
        if !req.probe {
            c.note_planned(
                &s,
                &grant.session,
                (&decision, &source),
                optimized,
                limit_asked,
                caps.max_bitrate,
            );
        }
        let levels = if !premade {
            Vec::new()
        } else {
            c.optimized_levels(grant.session.file)
        };
        let abr = !levels.is_empty()
            && req
                .max_bitrate_kbps
                .is_some_and(|k| k <= crate::optimized::LADDER_MAX_KBPS);
        let ladder_url = abr.then(|| crate::optimized::master_url(&grant.session.id, &grant.sig));
        let parts: Vec<p::PlanPart> = c
            .parts_of(&c.item_row(&s, req.item_id)?)?
            .into_iter()
            .map(|x| p::PlanPart {
                file_id: x.file_id,
                part_no: x.part_no,
                duration_ms: x.duration_ms,
                offset_ms: x.offset_ms,
            })
            .collect();
        let versions = if levels.is_empty() {
            Vec::new()
        } else {
            let mut v = vec![p::PlanVersion {
                id: "original".into(),
                kind: "original".into(),
                height: source
                    .info
                    .as_ref()
                    .and_then(|i| i.streams.iter().find_map(|s| s.height)),
                bitrate_kbps: source
                    .info
                    .as_ref()
                    .and_then(|i| i.bitrate)
                    .and_then(|b| u32::try_from(b / 1000).ok()),
            }];
            v.extend(levels.iter().map(|h| p::PlanVersion {
                id: format!("{h}p"),
                kind: "optimized".into(),
                height: Some(*h),
                bitrate_kbps: Some(engine_core::optimized::level_kbps(*h)),
            }));
            v
        };
        let item_id = grant.session.item;
        let file_id = grant.session.file;
        let segments = c
            .media_segments(&s, if parts.is_empty() { item_id } else { file_id }, &[])?
            .into_iter()
            .map(|m| p::PlanSegment {
                kind: segment_kind(m.kind),
                start_ms: m.start_ms,
                end_ms: m.end_ms,
            })
            .collect();
        let trickplay = c
            .trickplay_infos(&[file_id])
            .into_iter()
            .next()
            .map(|(_, i)| p::PlanTrickplay {
                width: i.width,
                height: i.height,
                tile_width: i.tile_width,
                tile_height: i.tile_height,
                thumbnail_count: i.thumbnail_count,
                interval_ms: i.interval_ms,
                url_template: format!(
                    "/Videos/{item_id}/trickplay/{}/{{index}}.jpg?MediaSourceId={file_id}",
                    i.width
                ),
            });
        // The rule of which chapters may show is the core's (`ChapterBar::usable`): sorted, no duplicate starts, none
        // for fewer than two or the uniform placeholder grid. The web draws what the plan carries.
        let marks: Vec<Chapter> = c
            .chapters(file_id)?
            .into_iter()
            .map(|(start_ms, name)| {
                Chapter::new(name.as_deref().unwrap_or(""), start_ms as f64 / 1000.0)
            })
            .collect();
        let chapters = ChapterBar::usable(&marks)
            .into_iter()
            .map(|m| p::PlanChapter {
                start_ms: (m.from * 1000.0).round() as i64,
                name: Some(m.name).filter(|n| !n.is_empty()),
            })
            .collect();
        Ok(p::PlanResponse {
            url: if optimized {
                crate::optimized::master_url(&grant.session.id, &grant.sig)
            } else if converts {
                crate::optimized::transcode_url(
                    &grant.session.id,
                    &grant.sig,
                    &engine_core::optimized::TranscodeParams {
                        max_kbps: req.max_bitrate_kbps,
                        max_height: shown_height(screen, source.info.as_ref(), caps_max_height),
                        audio_index: decision.audio_index.and_then(|n| i32::try_from(n).ok()),
                        subtitle_index: req.subtitle_index.and_then(|n| i32::try_from(n).ok()),
                        burn: burned,
                        start_ms: Some(
                            u32::try_from(req.start_ms.unwrap_or(0).max(0)).unwrap_or(0),
                        ),
                    },
                )
            } else {
                file_url(&grant.session.id, &grant.sig)
            },
            optimized,
            capabilities_id: caps_id,
            method: decision.method,
            reasons: decision.reasons,
            audio_index: decision.audio_index,
            file_id: grant.session.file,
            container: source
                .info
                .as_ref()
                .map(|i| i.container.clone())
                .unwrap_or_default(),
            duration_ms: source.info.as_ref().and_then(|i| i.duration_ms),
            start_ms: req.start_ms.unwrap_or(0).max(0),
            streams,
            fonts,
            subtitle: decision.subtitle,
            default_subtitle_index: source.starting_subtitle(None, decision.audio_index),
            message: off_message,
            versions,
            parts,
            ladder_url,
            levels_url: (!choice.levels.is_empty()).then(|| {
                let at = &grant.session.id;
                crate::optimized::levels_url(at, &grant.sig, &choice.ask)
            }),
            follow_line: choice.follow,
            levels: choice.levels.iter().map(plan_level).collect(),
            line_kbps: known_line.filter(|_| req.levels),
            segments,
            trickplay,
            chapters,
            expires_at: grant.session.expires_at,
            play_session_id: grant.session.id,
        })
    })
    .await?;
    Ok(out)
}

fn plan_level(l: &engine_core::levels::Level) -> p::PlanLevel {
    use engine_core::levels::LevelKind as K;
    p::PlanLevel {
        id: l.id(),
        kind: match l.kind {
            K::Original => "original",
            K::File => "file",
            K::Prepared => "prepared",
            K::Live => "live",
        }
        .into(),
        name: l.name(),
        width: l.width,
        height: l.height,
        bitrate_kbps: l.kbps,
        hdr: l.hdr,
        file_id: matches!(l.kind, K::Original | K::File).then_some(l.file),
    }
}

/// The levels of the film of this plan. Where they should play now, `decision` says what happens to the one that starts: `free` are
/// the capabilities and the limit of the person without the speed of the line, which decides nothing any more.
#[allow(clippy::too_many_arguments)]
fn plan_levels(
    c: &engine_core::Core,
    s: &engine_core::Session,
    grant: &engine_core::PlayGrant,
    source: &engine_core::SourceView,
    decision: &mut engine_core::Decision,
    req: &p::PlanRequest,
    line: Option<u32>,
    (caps, cap): &(std::sync::Arc<p::Capabilities>, Option<u64>),
) -> Result<engine_core::levels::LevelPlan, EngineError> {
    let mut open = (**caps).clone();
    open.max_bitrate = *cap;
    let (by_itself, _) = c.decide_plan_ask(
        &grant.session,
        s,
        &open,
        engine_core::PlanAsk {
            audio_index: req.audio_index,
            subtitle_index: req.subtitle_index,
            burn_subtitle: req.burn_subtitle,
            failed: &req.failed,
        },
    )?;
    let plays = matches!(
        by_itself.method,
        p::PlayMethod::DirectPlay | p::PlayMethod::DirectStream | p::PlayMethod::RemuxAudio
    );
    let ask = engine_core::levels::LevelAsk {
        audio: decision.audio_index,
        max_height: caps.max_height,
        max_kbps: cap.map(|b| u32::try_from(b / 1000).unwrap_or(u32::MAX)),
        start_ms: Some(u32::try_from(req.start_ms.unwrap_or(0).max(0)).unwrap_or(0)),
        ..Default::default()
    };
    let mut plan = c.plan_levels(s, source, grant.session.item, caps, ask, line, plays)?;
    plan.follow &= req.automatic;
    plan.ask.first_kbps = plan.start(line).map(|l| l.kbps);
    if plan.follow {
        if plan
            .start(line)
            .is_some_and(|l| l.kind != engine_core::levels::LevelKind::Live)
        {
            decision.method = p::PlayMethod::DirectStream;
            decision.reasons = if plays { by_itself.reasons } else { Vec::new() };
        }
        if !req.probe {
            c.warm_levels(s, grant.session.item, &plan.levels);
        }
    }
    Ok(plan)
}

/// The height a converted picture is made for: as large as the film is on that screen, at least 720 lines.
fn shown_height(
    screen: Option<(u32, u32)>,
    info: Option<&engine_domain::Tier1Info>,
    most: Option<u32>,
) -> Option<u32> {
    let film = info
        .and_then(|i| {
            i.streams
                .iter()
                .find(|s| s.kind == Some(engine_domain::StreamKind::Video))
        })
        .map(engine_domain::StreamRow::upright);
    let (Some((sw, sh)), Some((Some(w), Some(h)))) = (screen, film) else {
        return most;
    };
    if sw.min(sh).min(w).min(h) == 0 {
        return most;
    }
    // A phone is turned for the film: the long side of the one goes to the long side of the other.
    let (sw, sh) = if (sw > sh) == (w > h) {
        (sw, sh)
    } else {
        (sh, sw)
    };
    let fits = (u64::from(h) * u64::from(sw) / u64::from(w)).min(sh.into());
    let fits = u32::try_from(fits).unwrap_or(u32::MAX).max(720);
    if fits >= h {
        return most;
    }
    Some(most.map_or(fits, |m| m.min(fits)))
}

pub async fn progress(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(req): V1Json<p::ProgressRequest>,
) -> Result<StatusCode, ApiError> {
    if let Some(kbps) = req.line_kbps.filter(|k| (1..=10_000_000).contains(k)) {
        let (user, from) = (a.session.user.id, a.from.clone());
        blocking(&st.core, move |c| {
            c.line_record(user, &from, kbps);
            Ok(())
        })
        .await?;
    }
    report(
        st,
        a,
        id,
        ProgressKind::Progress,
        req.position_ms,
        req.paused,
        req.audio_index,
        req.subtitle_index,
    )
    .await
}

pub async fn stop(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
    V1Json(req): V1Json<p::StopRequest>,
) -> Result<StatusCode, ApiError> {
    report(
        st,
        a,
        id,
        ProgressKind::Stop,
        req.position_ms,
        false,
        None,
        None,
    )
    .await
}

/// `DELETE /playback/{id}/encoding`: ends the HLS encode of the caller's own play session so a
/// new one (other audio track, version or subtitle) can start. The play session itself stays.
/// Always 204: an unknown or foreign id looks the same as an encode that is already gone.
pub async fn stop_encoding(
    State(st): State<V1State>,
    a: Authed,
    V1Path(id): V1Path<Id>,
) -> Result<StatusCode, ApiError> {
    let s = a.session;
    blocking(&st.core, move |c| Ok(c.transcode_stop(&s, &id.to_string()))).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[allow(clippy::too_many_arguments)]
async fn report(
    st: V1State,
    a: Authed,
    id: Id,
    kind: ProgressKind,
    position_ms: i64,
    paused: bool,
    audio_index: Option<i32>,
    subtitle_index: Option<i32>,
) -> Result<StatusCode, ApiError> {
    if position_ms < 0 {
        return Err(invalid("positionMs is negative"));
    }
    let s = a.session;
    blocking(&st.core, move |c| {
        let extra = PlayExtra {
            paused,
            audio_index,
            subtitle_index,
            ..PlayExtra::default()
        };
        c.report_play(&s, &id.to_string(), kind, position_ms, extra)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct SigParams {
    sig: Option<String>,
    /// Where a subtitle that is not extracted yet is read, in ms (the player's position).
    start: Option<u64>,
}

/// Every signed play address (they carry no token, so `Authed` never sees them): not surely from home only while
/// the person may use the server there.
pub async fn away_gate(
    State(st): State<V1State>,
    PeerInfo(peer): PeerInfo,
    path: axum::extract::RawPathParams,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let place = peer.place();
    if place != engine_core::Place::Home {
        // Read as the handlers read it: dashes, capitals and percent signs name the same session. What is
        // no id at all is refused by them.
        let id = path
            .iter()
            .find(|(name, _)| *name == "id")
            .and_then(|(_, text)| Id::from_hex(text).ok());
        if let Some(id) = id
            && let Err(e) = blocking(&st.core, move |c| {
                c.authorize_play_from(&id.to_string(), place)
            })
            .await
        {
            return e.into_response();
        }
    }
    next.run(req).await
}

/// `GET /play/{id}/file?sig=`: Direct Play with Range. No token: the signature is the proof and
/// it is good for this play session's file only.
pub async fn play_file(
    State(st): State<V1State>,
    V1Path(id): V1Path<Id>,
    V1Query(q): V1Query<SigParams>,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let get = |n: header::HeaderName| h.get(n).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let (range, inm) = (get(header::RANGE), get(header::IF_NONE_MATCH));
    let if_range = get(header::IF_RANGE);
    let plan = blocking(&st.core, move |c| {
        c.open_signed(&id.to_string(), &sig, range.as_deref(), inm.as_deref())
    })
    .await?;
    // A place in the file that was here before is none in this one (it was replaced meanwhile).
    let opts = engine_api_jellyfin::StreamOpts {
        if_range,
        ..Default::default()
    };
    let mut res = engine_api_jellyfin::stream_response_with(plan, &opts).await?;
    let hd = res.headers_mut();
    hd.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

/// The format of a subtitle route (`3.vtt`, `3.ass`, `3.sup`): a stream index and one of three
/// extensions. Anything else fails to parse and never reaches a handler.
pub struct SubName(u32, SubExt);

#[derive(Clone, Copy)]
pub enum SubExt {
    Vtt,
    Raw(RawFormat),
}

fn digits(n: &str) -> Option<u32> {
    (!n.is_empty() && n.len() <= 6 && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())
        .flatten()
}

impl<'de> Deserialize<'de> for SubName {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = <&str>::deserialize(d)?;
        let (n, ext) = text
            .rsplit_once('.')
            .ok_or_else(|| serde::de::Error::custom("bad subtitle name"))?;
        let ext = match ext {
            "vtt" => SubExt::Vtt,
            "ass" => SubExt::Raw(RawFormat::Ass),
            "sup" => SubExt::Raw(RawFormat::Sup),
            _ => return Err(serde::de::Error::custom("bad subtitle name")),
        };
        digits(n)
            .map(|i| SubName(i, ext))
            .ok_or_else(|| serde::de::Error::custom("bad subtitle name"))
    }
}

/// `GET /play/{id}/subs/{index}.vtt|.ass|.sup?sig=`: a subtitle of the session's file as WebVTT,
/// as ASS text for JASSUB, or a PGS track as `.sup`. Same signature rule as the file; the index
/// must exist in that file (SECURITY.md 2.9).
pub async fn play_sub(
    State(st): State<V1State>,
    V1Path((id, SubName(index, ext))): V1Path<(Id, SubName)>,
    V1Query(q): V1Query<SigParams>,
    h: HeaderMap,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let start = q.start;
    let mut res = match ext {
        SubExt::Vtt => {
            let vtt = blocking(&st.core, move |c| {
                c.subtitle_signed(&id.to_string(), &sig, index, start)
            })
            .await?;
            engine_api_jellyfin::subtitle_response(vtt)
        }
        SubExt::Raw(RawFormat::Ass) => {
            let raw = blocking(&st.core, move |c| {
                c.subtitle_ass_signed(&id.to_string(), &sig, index)
            })
            .await?;
            raw_response(raw)
        }
        SubExt::Raw(RawFormat::Sup) => {
            let range = h
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let plan = blocking(&st.core, move |c| {
                c.subtitle_sup_signed(&id.to_string(), &sig, index, range.as_deref())
            })
            .await?;
            let mut res = engine_api_jellyfin::stream_response(plan).await?;
            keep_an_hour(res.headers_mut());
            res
        }
    };
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

/// `GET /play/{id}/fonts/{index}?sig=`: a font attached to the session's file.
pub async fn play_font(
    State(st): State<V1State>,
    V1Path((id, index)): V1Path<(Id, u32)>,
    V1Query(q): V1Query<SigParams>,
) -> Result<Response, ApiError> {
    let sig = q.sig.unwrap_or_default();
    let raw = blocking(&st.core, move |c| {
        c.font_signed(&id.to_string(), &sig, index)
    })
    .await?;
    let mut res = raw_response(raw);
    res.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(res)
}

fn raw_response(raw: engine_core::subs::RawFile) -> Response {
    let mut res = Response::new(axum::body::Body::from(raw.bytes));
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(raw.mime));
    keep_an_hour(h);
    res
}

fn keep_an_hour(h: &mut HeaderMap) {
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
}

// ---- search ----

#[derive(Deserialize, Default)]
pub struct SearchParams {
    q: Option<String>,
    /// Comma separated groups: `movie`, `series`, `episode`, `music`, `person`.
    kinds: Option<String>,
    limit: Option<u32>,
}

const SEARCH_MAX: u32 = 50;

pub async fn search(
    State(st): State<V1State>,
    a: Authed,
    V1Query(p): V1Query<SearchParams>,
) -> Result<Json<p::SearchResults>, ApiError> {
    let text = p.q.unwrap_or_default().trim().to_owned();
    if text.is_empty() || text.chars().count() > 200 {
        return Err(invalid("q must have 1 to 200 characters"));
    }
    let limit = p.limit.unwrap_or(10).clamp(1, SEARCH_MAX) as usize;
    let mut groups: Vec<&str> = match p.kinds.as_deref().filter(|k| !k.is_empty()) {
        Some(k) => k.split(',').map(str::trim).collect(),
        None => vec!["movie", "series", "episode", "music", "person"],
    };
    // `kinds=movie,movie` is one query, not two.
    let mut seen = std::collections::HashSet::new();
    groups.retain(|g| seen.insert(*g));
    if groups
        .iter()
        .any(|g| !["movie", "series", "episode", "music", "person"].contains(g))
    {
        return Err(invalid("unknown kind"));
    }
    let s = a.session;
    let groups2 = groups.iter().map(|g| (*g).to_owned()).collect::<Vec<_>>();
    let (found, people, series) = blocking(&st.core, move |c| {
        let search = TitleSearch::new(&text);
        let look = |typos: bool| -> Result<_, EngineError> {
            let mut out: Vec<(String, Vec<engine_core::ItemView>)> = Vec::new();
            let mut people = Vec::new();
            for g in &groups2 {
                let kinds: &[ItemKind] = match g.as_str() {
                    "movie" => &[ItemKind::Movie, ItemKind::Video],
                    "series" => &[ItemKind::Series],
                    "episode" => &[ItemKind::Episode],
                    "music" => &[ItemKind::Artist, ItemKind::Album, ItemKind::Track],
                    // People with a credit on something this user may see.
                    _ => {
                        people = c.find_persons(&s, &search, typos, limit)?;
                        continue;
                    }
                };
                let items = c.find_titles(&s, kinds, &search, typos, limit, false)?;
                out.push((g.clone(), items));
            }
            Ok((out, people))
        };
        let (mut out, mut people) = look(false)?;
        // Only when nothing at all is written like this: a guess never stands beside a hit.
        if people.is_empty() && out.iter().all(|(_, i)| i.is_empty()) && search.may_be_misspelled()
        {
            (out, people) = look(true)?;
        }
        let people = people
            .into_iter()
            .map(|h| p::PersonHit {
                image_tag: c.image(h.id, &["primary"], 0).ok().map(|i| i.tag),
                id: h.id,
                name: h.name,
                tmdb_id: h.tmdb_id,
            })
            .collect();
        let mut ids: Vec<Id> = out
            .iter()
            .flat_map(|(_, items)| items)
            .filter(|v| v.row.kind == ItemKind::Episode)
            .filter_map(|v| v.series.as_ref().map(|of| of.0))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let series = if ids.is_empty() {
            Vec::new()
        } else {
            c.items(
                &s,
                ItemQuery {
                    ids,
                    kinds: vec![ItemKind::Series],
                    limit: ItemQuery::MAX_LIMIT,
                    ..ItemQuery::default()
                },
            )?
            .items
        };
        Ok((out, people, series))
    })
    .await?;
    let episode_series =
        map::series_of_episodes(found.iter().flat_map(|(_, items)| items), &series);
    let mut res = p::SearchResults {
        movies: vec![],
        series: vec![],
        episodes: vec![],
        music: vec![],
        people,
        episode_series,
    };
    for (g, items) in found {
        let mapped: Vec<w::Item> = items.iter().map(map::item_view).collect();
        match g.as_str() {
            "movie" => res.movies = mapped,
            "series" => res.series = mapped,
            "episode" => res.episodes = mapped,
            _ => res.music = mapped,
        }
    }
    Ok(Json(res))
}

#[cfg(test)]
mod screen_tests {
    use super::shown_height;

    #[test]
    fn a_converted_picture_is_no_larger_than_the_screen() {
        let film = |w, h| engine_domain::Tier1Info {
            streams: vec![engine_domain::StreamRow {
                kind: Some(engine_domain::StreamKind::Video),
                width: Some(w),
                height: Some(h),
                ..Default::default()
            }],
            ..Default::default()
        };
        let of = |screen, w, h, most| shown_height(Some(screen), Some(&film(w, h)), most);
        assert_eq!(of((1366, 768), 1920, 1080, None), Some(768));
        assert_eq!(of((1920, 1080), 3840, 2160, None), Some(1080));
        assert_eq!(of((1920, 1080), 3840, 1600, None), Some(800));
        assert_eq!(of((1179, 2556), 3840, 2160, None), Some(1179));
        // No larger than the file, the app's own limit counts, and a tiny screen still gets a decent picture.
        assert_eq!(of((3840, 2160), 1920, 1080, None), None);
        assert_eq!(of((1920, 1080), 3840, 2160, Some(720)), Some(720));
        assert_eq!(of((800, 480), 1920, 1080, None), Some(720));
        assert_eq!(
            shown_height(None, Some(&film(3840, 2160)), Some(900)),
            Some(900)
        );
        assert_eq!(of((0, 0), 3840, 2160, None), None);
    }
}
