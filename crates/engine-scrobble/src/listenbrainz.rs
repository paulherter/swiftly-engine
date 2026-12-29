//! ListenBrainz: `POST /1/submit-listens` (`single` and `playing_now`) and `GET /1/validate-token`
//! with `Authorization: Token <user token>`.

use serde_json::{Value, json};

use crate::listen::{Listen, TrackMeta};
use crate::outcome::{Outcome, net_error, retry_after};

fn track_metadata(m: &TrackMeta, version: &str) -> Value {
    let mut info = serde_json::Map::new();
    info.insert("media_player".into(), "Swiftly".into());
    info.insert("submission_client".into(), "Swiftly Engine".into());
    info.insert("submission_client_version".into(), version.into());
    if let Some(d) = m.duration_ms {
        info.insert("duration_ms".into(), d.into());
    }
    if let Some(n) = m.track_no {
        info.insert("tracknumber".into(), n.into());
    }
    if let Some(id) = &m.mbid_track {
        info.insert("recording_mbid".into(), id.clone().into());
    }
    if let Some(id) = &m.mbid_artist {
        info.insert("artist_mbids".into(), json!([id]));
    }
    if let Some(id) = &m.mbid_release {
        info.insert("release_mbid".into(), id.clone().into());
    }
    let mut t = serde_json::Map::new();
    t.insert("artist_name".into(), m.artist.clone().into());
    t.insert("track_name".into(), m.title.clone().into());
    if let Some(a) = &m.album {
        t.insert("release_name".into(), a.clone().into());
    }
    t.insert("additional_info".into(), Value::Object(info));
    Value::Object(t)
}

pub(crate) fn body_single(l: &Listen, version: &str) -> Value {
    json!({
        "listen_type": "single",
        "payload": [{ "listened_at": l.listened_at, "track_metadata": track_metadata(&l.meta, version) }],
    })
}

pub(crate) fn body_now(m: &TrackMeta, version: &str) -> Value {
    json!({
        "listen_type": "playing_now",
        "payload": [{ "track_metadata": track_metadata(m, version) }],
    })
}

pub(crate) async fn submit(
    http: &reqwest::Client,
    base: &str,
    token: &str,
    body: &Value,
) -> Outcome {
    let url = format!("{}/1/submit-listens", base.trim_end_matches('/'));
    let resp = match http
        .post(url)
        .header("Authorization", format!("Token {token}"))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return net_error(&e),
    };
    let status = resp.status().as_u16();
    match status {
        200..=299 => Outcome::Delivered,
        401 | 403 => Outcome::AuthRefused("ListenBrainz refused the token".into()),
        408 | 425 | 429 | 500..=599 => Outcome::Retry {
            message: format!("answered {status}"),
            after: retry_after(&resp),
        },
        _ => Outcome::Fail(format!("answered {status}")),
    }
}

/// The ListenBrainz user name behind a token; `Ok(None)` for a token the service calls invalid.
pub(crate) async fn validate(
    http: &reqwest::Client,
    base: &str,
    token: &str,
) -> Result<Option<String>, Outcome> {
    let url = format!("{}/1/validate-token", base.trim_end_matches('/'));
    let resp = match http
        .get(url)
        .header("Authorization", format!("Token {token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return Err(net_error(&e)),
    };
    let status = resp.status().as_u16();
    if status == 401 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(Outcome::Retry {
            message: format!("answered {status}"),
            after: None,
        });
    }
    let bytes = resp.bytes().await.map_err(|e| net_error(&e))?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|_| Outcome::Fail("unreadable answer".into()))?;
    if v.get("valid").and_then(Value::as_bool) == Some(true) {
        Ok(Some(
            v.get("user_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ))
    } else {
        Ok(None)
    }
}
