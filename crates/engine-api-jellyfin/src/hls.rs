//! HLS fMP4 routes of the Jellyfin API (`DynamicHlsController` names): `master.m3u8`,
//! `main.m3u8`, `hls1/{playlist}/{n}.{container}` (`-1` is the init segment). Every query value
//! is parsed into a number, an id or a fixed enum before it goes anywhere; nothing is copied
//! into the playlists as text except the validated pieces (SECURITY.md 2.6).

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use engine_core::audio_out::tightest;
use engine_core::transcode::{Aud, TranscodeReq, Vid};
use engine_domain::EngineError;
use engine_ffmpeg::manager::valid_session_id;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::ci::{PId, Word};
use crate::error::ApiError;
use crate::extract::Authed;
use crate::{AppState, blocking};

/// The last path part `{n}.mp4`: `0`, `17`, or `-1` for the init segment.
#[derive(Debug, Clone, Copy)]
pub struct SegNum(pub i64);

impl<'de> serde::Deserialize<'de> for SegNum {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let full = String::deserialize(d)?;
        // `{n}.{container}`: the container is checked, then dropped (segments are always fMP4).
        let (s, ext) = full
            .rsplit_once('.')
            .ok_or_else(|| serde::de::Error::custom("no extension"))?;
        if !matches!(ext, "mp4" | "m4s" | "m4a") {
            return Err(serde::de::Error::custom("bad container"));
        }
        match s.parse::<i64>() {
            Ok(n) if (-1..=1_000_000).contains(&n) => Ok(SegNum(n)),
            _ => Err(serde::de::Error::custom("bad segment number")),
        }
    }
}

const MPEGURL: &str = "application/vnd.apple.mpegurl";

fn first_token(s: Option<&str>) -> Option<String> {
    s.and_then(|v| v.split(',').next())
        .map(|t| t.trim().to_ascii_lowercase())
}

/// Typed request plus the query suffix that carries the validated values into child URLs.
pub struct Typed {
    pub req: TranscodeReq,
    pub suffix: String,
}

/// `song_rate`: the bitrate of a song that is asked for without an `AudioBitrate`.
pub fn typed(a: &Authed, require_session: bool, song_rate: Option<u32>) -> Result<Typed, ApiError> {
    let bad = |f: &str| ApiError(EngineError::invalid(f, "bad value"));
    let media_source = a.query.id("mediasourceid")?;
    let play_session = match a.query.get("playsessionid") {
        Some(s) if valid_session_id(s) => s.to_owned(),
        Some(_) => return Err(bad("PlaySessionId")),
        None if require_session => return Err(bad("PlaySessionId")),
        None => engine_auth::fresh_id().to_string(),
    };
    let video = match first_token(a.query.get("videocodec")).as_deref() {
        Some("copy") => Some(Vid::Copy),
        Some("h264") => Some(Vid::H264),
        Some("hevc" | "h265") => Some(Vid::Hevc),
        _ => None,
    };
    let audio = match first_token(a.query.get("audiocodec")).as_deref() {
        Some("copy") => Some(Aud::Copy),
        Some("aac") => Some(Aud::Aac),
        _ => None,
    };
    let audio_index = a
        .query
        .u32("audiostreamindex")?
        .and_then(|n| i32::try_from(n).ok());
    let subtitle_index = a
        .query
        .u32("subtitlestreamindex")?
        .and_then(|n| i32::try_from(n).ok());
    let max_bitrate = a.query.u32("videobitrate")?;
    let max_height = a.query.u32("maxheight")?;
    // Jellyfin's addresses carry the limit under any of these names; the smallest counts.
    let mut max_channels: Option<u8> = None;
    for k in [
        "maxaudiochannels",
        "transcodingmaxaudiochannels",
        "transcodingaudiochannels",
    ] {
        let n = a.query.u32(k)?.filter(|n| *n > 0);
        let n = n.map(|n| u8::try_from(n).unwrap_or(u8::MAX));
        max_channels = tightest([max_channels, n]);
    }
    let audio_bitrate = a.query.u32("audiobitrate")?.or(song_rate);
    // Our own: where the player will begin. It stays in the child addresses, so that a session that is opened again
    // from one of them is the same.
    let start_ms = a.query.u32("startms")?;
    // `MaxAudioSampleRate` is what `Audio/{id}/universal` calls it.
    let hz = |k: &str| Ok::<_, ApiError>(a.query.u32(k)?.filter(|n| *n > 0));
    let max_sample_rate = tightest([hz("audiosamplerate")?, hz("maxaudiosamplerate")?]);
    let mut pairs: Vec<(&str, String)> = vec![("PlaySessionId", play_session.clone())];
    if let Some(m) = media_source {
        pairs.push(("MediaSourceId", m.to_string()));
    }
    match video {
        Some(Vid::Copy) => pairs.push(("VideoCodec", "copy".into())),
        Some(Vid::H264) => pairs.push(("VideoCodec", "h264".into())),
        Some(Vid::Hevc) => pairs.push(("VideoCodec", "hevc".into())),
        None => {}
    }
    match audio {
        Some(Aud::Copy) => pairs.push(("AudioCodec", "copy".into())),
        Some(Aud::Aac) => pairs.push(("AudioCodec", "aac".into())),
        None => {}
    }
    for (k, v) in [
        ("AudioStreamIndex", audio_index.map(|n| n.to_string())),
        ("SubtitleStreamIndex", subtitle_index.map(|n| n.to_string())),
        ("VideoBitrate", max_bitrate.map(|n| n.to_string())),
        ("MaxHeight", max_height.map(|n| n.to_string())),
        ("MaxAudioChannels", max_channels.map(|n| n.to_string())),
        ("AudioBitrate", audio_bitrate.map(|n| n.to_string())),
        ("AudioSampleRate", max_sample_rate.map(|n| n.to_string())),
        ("StartMs", start_ms.map(|n| n.to_string())),
    ] {
        if let Some(v) = v {
            pairs.push((k, v));
        }
    }
    if let Some(t) = a.client.token.as_ref().map(|t| t.expose())
        && !t.is_empty()
        && t.len() <= 128
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        pairs.push(("api_key", t.to_owned()));
    }
    let suffix = format!(
        "?{}",
        pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&")
    );
    Ok(Typed {
        req: TranscodeReq {
            media_source,
            play_session,
            video,
            audio,
            audio_index,
            max_bitrate,
            max_height,
            max_channels,
            audio_bitrate,
            max_sample_rate,
            subtitle_index,
            start_ms,
            burn_text: first_token(a.query.get("subtitlemethod")).as_deref() == Some("encode"),
        },
        suffix,
    })
}

fn playlist_response(body: String) -> Response {
    let mut r = Response::new(Body::from(body));
    r.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(MPEGURL));
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

pub async fn master(
    State(st): State<AppState>,
    Path(PId(item)): Path<PId>,
    a: Authed,
) -> Result<Response, ApiError> {
    open_master(&st, item, &a, None).await
}

/// The master playlist of `item` (also what `Audio/{id}/universal` answers for HLS).
pub(crate) async fn open_master(
    st: &AppState,
    item: engine_domain::Id,
    a: &Authed,
    song_rate: Option<u32>,
) -> Result<Response, ApiError> {
    let t = typed(a, false, song_rate)?;
    // Opening here makes errors (busy, forbidden) show on the first request, and the plan gives
    // the bandwidth line.
    let (s, req) = (a.session.clone(), t.req.clone());
    let (_, attrs) = blocking(&st.core, move |c| c.transcode_open_attrs(&s, item, &req)).await?;
    let bandwidth = match (attrs.weighs, t.req.max_bitrate) {
        // A tenth more for the wrapping and the parts above the average.
        (Some(b), _) => u64::from(b) * 11 / 10,
        (None, Some(b)) => u64::from(b) + u64::from(t.req.audio_bitrate.unwrap_or(192_000)),
        (None, None) => 8_000_000,
    };
    let body = format!(
        "#EXTM3U\n#EXT-X-STREAM-INF:PROGRAM-ID=1,BANDWIDTH={bandwidth}{}\nmain.m3u8{}\n",
        attrs.suffix(),
        t.suffix
    );
    Ok(playlist_response(body))
}

/// `master.m3u8?…` of a song that was asked for as a file, next to that address; the session is open
/// when this answers. Every value in it was checked ([`typed`]).
pub(crate) async fn song_address(
    st: &AppState,
    item: engine_domain::Id,
    a: &Authed,
    song_rate: Option<u32>,
) -> Result<String, ApiError> {
    let mut t = typed(a, false, song_rate)?;
    if t.req.audio.is_none() {
        // The song is converted for a reason, and the file asked for may be one no playlist holds.
        t.req.audio = Some(Aud::Aac);
        t.suffix.push_str("&AudioCodec=aac");
    }
    let s = a.session.clone();
    blocking(&st.core, move |c| c.transcode_open_attrs(&s, item, &t.req)).await?;
    Ok(format!("master.m3u8{}", t.suffix))
}

pub async fn main_playlist(
    State(st): State<AppState>,
    Path(PId(item)): Path<PId>,
    a: Authed,
) -> Result<Response, ApiError> {
    let t = typed(&a, false, None)?;
    let (s, req) = (a.session.clone(), t.req.clone());
    let info = blocking(&st.core, move |c| c.transcode_open(&s, item, &req)).await?;
    Ok(playlist_response(engine_ffmpeg::playlist(
        &info.plan,
        "hls1/main/",
        &t.suffix,
    )))
}

pub async fn segment(
    State(st): State<AppState>,
    a: Authed,
    Path((PId(item), _playlist, SegNum(n))): Path<(PId, Word, SegNum)>,
) -> Result<Response, ApiError> {
    let t = typed(&a, true, None)?;
    serve_transcode_segment(&st.core, a.session.clone(), item, t.req.clone(), n).await
}

/// One segment of a transcode session: waits for the file without holding a thread, then streams
/// it. Shared with the signed original level of the Swiftly API.
pub async fn serve_transcode_segment(
    core: &engine_core::Core,
    s: engine_core::Session,
    item: engine_domain::Id,
    req: TranscodeReq,
    n: i64,
) -> Result<Response, ApiError> {
    let play = req.play_session.clone();
    let mut waiter = blocking(core, move |c| {
        match c.transcode_begin(&s, item, &play, n) {
            // The session may be gone (idle expiry, restart): open it again from the query.
            Err(EngineError::NotFound) if n < 1_000_000 => {
                // The init part is the same everywhere: only for it the player's first place is good enough.
                if n < 0 {
                    c.transcode_open(&s, item, &req)?;
                } else {
                    c.transcode_reopen(&s, item, &req)?;
                }
                c.transcode_begin(&s, item, &play, n)
            }
            other => other,
        }
    })
    .await?;
    // No thread waits for the file: each poll is a short blocking call, the pause between
    // polls is an async sleep. A dropped request drops the waiter and frees its place.
    let file = loop {
        let step = blocking(core, move |c| {
            let f = c.transcode_poll(&mut waiter)?;
            Ok((f, waiter))
        })
        .await?;
        match step {
            (Some(f), _) => break f,
            (None, w) => waiter = w,
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    let mut f = tokio::fs::File::open(&file.path)
        .await
        .map_err(|_| ApiError(EngineError::NotFound))?;
    f.seek(std::io::SeekFrom::Start(file.offset))
        .await
        .map_err(|_| ApiError(EngineError::NotFound))?;
    let body = Body::from_stream(ReaderStream::with_capacity(f.take(file.len), 64 * 1024));
    let mut r = Response::new(body);
    *r.status_mut() = StatusCode::OK;
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(file.len));
    Ok(r)
}

/// `DELETE /Videos/ActiveEncodings?deviceId=&playSessionId=`: kills the caller's job.
pub async fn active_encodings(
    State(st): State<AppState>,
    a: Authed,
) -> Result<StatusCode, ApiError> {
    if let Some(p) = a.query.get("playsessionid")
        && valid_session_id(p)
    {
        let (s, p) = (a.session.clone(), p.to_owned());
        let _ = blocking(&st.core, move |c| Ok(c.transcode_stop(&s, &p))).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
