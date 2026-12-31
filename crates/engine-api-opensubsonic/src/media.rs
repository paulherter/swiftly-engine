//! The bytes: pictures, audio and lyrics.

use std::collections::HashMap;

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use engine_domain::{EngineError, ItemKind, ItemQuery, SortField, SortOrder, StreamKind};
use serde_json::{Value, json};

use crate::browse::fetch_all;
use crate::params::Fail;
use crate::{Call, Out, blocking};

/// Largest picture side a client may ask for.
const MAX_SIDE: u32 = 2_000;

/// `getAvatar?username=`: the picture of the signed-in person (the player asks for its own). Another
/// person's picture is not handed out here.
pub(crate) async fn avatar(call: &Call) -> Result<Out, Fail> {
    let me = call.s.user.clone();
    let Some(name) = call.p.get("username") else {
        return Err(Fail::new(10, "Required parameter is missing: username"));
    };
    if !name.eq_ignore_ascii_case(&me.name) {
        return Err(Fail::new(
            50,
            "Not authorized to read another person's picture",
        ));
    }
    let av = blocking(&call.core, move |c| Ok(c.avatar(me.id))).await?;
    let mut res = Response::new(axum::body::Body::empty());
    let Some(av) = av else {
        *res.status_mut() = StatusCode::NOT_FOUND;
        return Ok(Out::Raw(res));
    };
    let path = av.path.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(path))
        .await
        .ok()
        .and_then(Result::ok);
    let Some(bytes) = bytes else {
        *res.status_mut() = StatusCode::NOT_FOUND;
        return Ok(Out::Raw(res));
    };
    *res.body_mut() = axum::body::Body::from(bytes);
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(av.mime));
    Ok(Out::Raw(res))
}

pub(crate) async fn cover_art(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    let size = call.p.u32("size")?.map(|n| n.clamp(16, MAX_SIDE));
    let s = call.s.clone();
    // A song has the picture of its album; an artist the picture of its own or of an album.
    let targets = blocking(&call.core, move |c| {
        let v = c.item(&s, id)?;
        Ok(match v.row.kind {
            ItemKind::Track => vec![v.row.parent_id.unwrap_or(id)],
            ItemKind::Artist => {
                let mut t = vec![id];
                let q = ItemQuery {
                    parent: Some(id),
                    kinds: vec![ItemKind::Album],
                    sort: vec![(SortField::SortName, SortOrder::Ascending)],
                    ..ItemQuery::default()
                };
                t.extend(fetch_all(c, &s, &q, false, 50)?.iter().map(|a| a.row.id));
                t
            }
            _ => vec![id],
        })
    })
    .await?;
    for target in targets {
        let mut q = HashMap::new();
        if let Some(n) = size {
            q.insert("maxwidth".to_owned(), n.to_string());
            q.insert("maxheight".to_owned(), n.to_string());
        }
        match engine_api_jellyfin::serve_image(
            call.core.clone(),
            Some(call.s.clone()),
            target,
            "primary".to_owned(),
            0,
            q,
            call.parts.headers.clone(),
        )
        .await
        {
            Ok(res) => return Ok(Out::Raw(res)),
            Err(e) if matches!(e.0, EngineError::NotFound) => {}
            Err(e) => return Err(Fail::from(e.0)),
        }
    }
    let mut res = Response::new(axum::body::Body::empty());
    *res.status_mut() = StatusCode::NOT_FOUND;
    Ok(Out::Raw(res))
}

/// About what a slice of a cue sheet's album file needs as FLAC (CD sound).
const CUT_BPS: i64 = 900_000;

/// What `stream?maxBitRate&format` asks the server to convert to: the codec name of the copy and
/// its bitrate. `None` means the original file.
fn conversion_wanted(
    format: Option<&str>,
    max_kbps: Option<u32>,
    file_codec: Option<&str>,
    file_bps: Option<i64>,
) -> Option<(&'static str, u32)> {
    let max_kbps = max_kbps.filter(|k| *k > 0);
    let named = match format.map(str::to_ascii_lowercase).as_deref() {
        None | Some("") => None,
        // `raw` is the Subsonic word for "no conversion at all".
        Some("raw") => return None,
        Some("mp3") => Some("mp3"),
        Some("opus") => Some("opus"),
        Some("aac" | "m4a" | "mp4") => Some("aac"),
        Some("flac") => Some("flac"),
        // A format the engine cannot write: the original, as before.
        Some(_) => return None,
    };
    let file = file_codec.map(str::to_ascii_lowercase);
    let too_big = max_kbps
        .zip(file_bps)
        .is_some_and(|(m, b)| b > i64::from(m) * 1000);
    let other_codec = named.is_some_and(|n| file.as_deref() != Some(n));
    if !other_codec && !too_big {
        return None;
    }
    // Lossless cannot be squeezed under a bitrate: a lossy default then.
    let codec = match named {
        Some("flac") if too_big && !other_codec => "mp3",
        Some(n) => n,
        None => "mp3",
    };
    Some((codec, max_kbps.unwrap_or(192)))
}

/// `stream` and `download`: the original file with range support. `stream` with `maxBitRate` or
/// `format` serves a converted copy when the person may convert (the server switch is about video
/// only) and ffmpeg is there; otherwise, and for `download`, the original file. A conversion that
/// does not work out is no error either: the song plays as it is.
pub(crate) async fn stream(call: &Call, download: bool) -> Result<Out, Fail> {
    if download && !call.s.user.policy.enable_content_downloading {
        return Err(Fail::new(
            50,
            "User is not authorized for the given operation",
        ));
    }
    let id = call.p.id("id")?;
    let range = call
        .parts
        .headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let etag = call
        .parts
        .headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (s, local) = (call.s.clone(), call.local);
    let format = call.p.get("format").map(str::to_owned);
    let max_kbps = call.p.u32("maxBitRate").ok().flatten();
    let (plan, cue, convert) = blocking(&call.core, move |c| {
        let view = c.item(&s, id)?;
        if view.row.kind != ItemKind::Track {
            return Err(EngineError::NotFound);
        }
        // A cue sheet track is a slice of its album file: that slice is cut out, never the file.
        let cue = c.cue_cut(&s, id, None)?.map(|(_, cut)| cut);
        let convert = if download || !c.audio_conversion_allowed(&s) || c.ffmpeg_path().is_none() {
            None
        } else {
            let info = view.sources.first().and_then(|v| v.info.as_ref());
            let codec = info.and_then(|i| {
                i.streams
                    .iter()
                    .find(|s| s.kind == Some(StreamKind::Audio))
                    .and_then(|s| s.codec.as_deref())
            });
            let bps = info.and_then(|i| i.bitrate);
            // Without a conversion the slice of a cue track goes out as FLAC, whatever its file is.
            let (codec, bps) = if cue.is_some() {
                (Some("flac"), Some(bps.unwrap_or(0).max(CUT_BPS)))
            } else {
                (codec, bps)
            };
            // The person's cap outside the house (else the server's) lowers what the app asks; it
            // holds for an app that asks for nothing, too. `raw` stays the file as it is.
            let asked = max_kbps.filter(|k| *k > 0).map(|k| u64::from(k) * 1000);
            let cap = c.capped_bitrate(&s, local, asked);
            let max_kbps = cap.map(|b| u32::try_from(b / 1000).unwrap_or(u32::MAX).max(32));
            conversion_wanted(format.as_deref(), max_kbps, codec, bps)
        };
        let (range, etag) = if cue.is_some() {
            (None, None)
        } else {
            (range.as_deref(), etag.as_deref())
        };
        let title = view.row.title.clone();
        Ok((
            c.stream(&s, id, None, range, etag)?,
            cue,
            convert.map(|v| (v, title)),
        ))
    })
    .await?;
    if let Some(((codec, kbps), title)) = convert {
        let safe: String = title
            .chars()
            .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '/'))
            .collect();
        let copy = engine_api_jellyfin::converted_copy_response(
            &call.core,
            &call.s,
            id,
            codec,
            kbps,
            &safe,
            &call.parts.headers,
        )
        .await;
        match copy {
            Ok(Some(res)) => return Ok(Out::Raw(res)),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(item = %id, error = %e.0, "conversion failed, sending the original")
            }
        }
    }
    let name = plan.name.clone();
    let mut res = match cue {
        Some(cut) => engine_api_jellyfin::cue_cut_response(&call.core, &call.s, plan, &cut)
            .await
            .map_err(|e| Fail::from(e.0))?,
        None => engine_api_jellyfin::stream_response(plan)
            .await
            .map_err(Fail::from)?,
    };
    if download {
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_control() || matches!(c, '"' | '\\' | '/') {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{safe}\"")) {
            res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
    }
    Ok(Out::Raw(res))
}

pub(crate) async fn lyrics(call: &Call) -> Result<Out, Fail> {
    let id = call.p.id("id")?;
    let s = call.s.clone();
    let (view, text) = blocking(&call.core, move |c| {
        let v = c.item(&s, id)?;
        if v.row.kind != ItemKind::Track {
            return Err(EngineError::NotFound);
        }
        let l = c.lyrics(&s, id)?;
        Ok((v, l))
    })
    .await?;
    let Some(lyrics) = text else {
        return Ok(Out::Data(json!({"lyricsList": {}})));
    };
    let line: Vec<Value> = lyrics
        .lines
        .iter()
        .map(|l| match l.start_ms {
            Some(ms) => json!({"start": ms, "value": l.text}),
            None => json!({"value": l.text}),
        })
        .collect();
    let mut one = json!({
        "lang": "xxx",
        "synced": lyrics.synced,
        "displayTitle": view.row.title,
        "line": line,
    });
    if let (Some(o), Some(artist)) = (
        one.as_object_mut(),
        view.music
            .as_ref()
            .and_then(|m| m.track_artist.as_ref().or(m.artist.as_ref().map(|a| &a.1))),
    ) {
        o.insert("displayArtist".into(), json!(artist));
    }
    Ok(Out::Data(
        json!({"lyricsList": {"structuredLyrics": [one]}}),
    ))
}

#[cfg(test)]
mod tests {
    use super::conversion_wanted as w;

    #[test]
    fn conversion_is_wanted_only_for_another_codec_or_a_too_big_file() {
        assert_eq!(w(None, None, Some("flac"), Some(900_000)), None);
        assert_eq!(w(Some("raw"), Some(128), Some("flac"), Some(900_000)), None);
        assert_eq!(w(Some("raw"), Some(0), Some("flac"), Some(900_000)), None);
        assert_eq!(w(Some("mp3"), None, Some("flac"), None), Some(("mp3", 192)));
        assert_eq!(w(Some("mp3"), Some(320), Some("mp3"), Some(256_000)), None);
        assert_eq!(
            w(Some("mp3"), Some(128), Some("mp3"), Some(256_000)),
            Some(("mp3", 128))
        );
        assert_eq!(
            w(Some("flac"), Some(128), Some("flac"), Some(900_000)),
            Some(("mp3", 128))
        );
        assert_eq!(w(Some("ogg"), Some(128), Some("flac"), Some(900_000)), None);
    }
}
