//! Last.fm API 2.0: a signed POST per call (`api_sig` = MD5 of the sorted name+value pairs, `format`
//! left out, plus the shared secret). Web auth: the person goes to `/api/auth/?api_key&cb`, comes
//! back with a token, `auth.getSession` turns it into a session key.

use serde_json::Value;

use crate::listen::{Listen, TrackMeta};
use crate::outcome::{Outcome, net_error, retry_after};
use crate::service::{md5_hex, percent_encode};

pub(crate) struct Keys<'a> {
    pub api_key: &'a str,
    pub secret: &'a str,
}

/// The signature over every parameter but `format` and `callback`.
pub(crate) fn sign(params: &[(&str, String)], secret: &str) -> String {
    let mut sorted: Vec<&(&str, String)> = params
        .iter()
        .filter(|(k, _)| *k != "format" && *k != "callback")
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut s = String::new();
    for (k, v) in sorted {
        s.push_str(k);
        s.push_str(v);
    }
    s.push_str(secret);
    md5_hex(s.as_bytes())
}

fn form(params: &[(&str, String)], keys: &Keys<'_>) -> String {
    let sig = sign(params, keys.secret);
    let mut out = String::new();
    for (k, v) in params {
        out.push_str(&format!("{}={}&", percent_encode(k), percent_encode(v)));
    }
    out.push_str(&format!("api_sig={sig}&format=json"));
    out
}

fn meta_params(m: &TrackMeta, p: &mut Vec<(&'static str, String)>) {
    p.push(("artist", m.artist.clone()));
    p.push(("track", m.title.clone()));
    if let Some(a) = &m.album {
        p.push(("album", a.clone()));
    }
    if let Some(n) = m.track_no {
        p.push(("trackNumber", n.to_string()));
    }
    if let Some(d) = m.duration_ms.filter(|d| *d > 0) {
        p.push(("duration", (d / 1000).to_string()));
    }
    if let Some(id) = &m.mbid_track {
        p.push(("mbid", id.clone()));
    }
}

pub(crate) fn scrobble_params(
    l: &Listen,
    sk: &str,
    keys: &Keys<'_>,
) -> Vec<(&'static str, String)> {
    let mut p = vec![
        ("method", "track.scrobble".to_owned()),
        ("api_key", keys.api_key.to_owned()),
        ("sk", sk.to_owned()),
        ("timestamp", l.listened_at.to_string()),
    ];
    meta_params(&l.meta, &mut p);
    p
}

pub(crate) fn now_params(m: &TrackMeta, sk: &str, keys: &Keys<'_>) -> Vec<(&'static str, String)> {
    let mut p = vec![
        ("method", "track.updateNowPlaying".to_owned()),
        ("api_key", keys.api_key.to_owned()),
        ("sk", sk.to_owned()),
    ];
    meta_params(m, &mut p);
    p
}

/// Error codes of the API: 4, 9, 10, 26 refuse the key or session for good; 8, 11, 16, 29 pass.
fn classify_error(code: i64, message: &str) -> Outcome {
    match code {
        4 | 9 | 10 | 26 => Outcome::AuthRefused(format!("Last.fm error {code}")),
        8 | 11 | 16 | 29 => Outcome::Retry {
            message: format!("Last.fm error {code}"),
            after: None,
        },
        _ => Outcome::Fail(format!(
            "Last.fm error {code}: {}",
            message.chars().take(80).collect::<String>()
        )),
    }
}

pub(crate) async fn call(
    http: &reqwest::Client,
    base: &str,
    params: &[(&str, String)],
    keys: &Keys<'_>,
) -> Result<Value, Outcome> {
    let resp = http
        .post(base)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(params, keys))
        .send()
        .await
        .map_err(|e| net_error(&e))?;
    let status = resp.status().as_u16();
    let after = retry_after(&resp);
    if matches!(status, 408 | 425 | 429 | 500..=599) {
        return Err(Outcome::Retry {
            message: format!("answered {status}"),
            after,
        });
    }
    // Last.fm answers its errors as JSON with a 4xx status too.
    let bytes = resp.bytes().await.map_err(|e| net_error(&e))?;
    let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
        return Err(Outcome::Fail(format!("answered {status}")));
    };
    if let Some(code) = v.get("error").and_then(Value::as_i64) {
        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
        return Err(classify_error(code, msg));
    }
    if !(200..300).contains(&status) {
        return Err(Outcome::Fail(format!("answered {status}")));
    }
    Ok(v)
}

pub(crate) async fn send(
    http: &reqwest::Client,
    base: &str,
    params: &[(&str, String)],
    keys: &Keys<'_>,
) -> Outcome {
    match call(http, base, params, keys).await {
        Ok(_) => Outcome::Delivered,
        Err(o) => o,
    }
}

/// `auth.getSession`: the session key and the name behind a token.
pub(crate) async fn get_session(
    http: &reqwest::Client,
    base: &str,
    token: &str,
    keys: &Keys<'_>,
) -> Result<(String, String), Outcome> {
    let params = [
        ("method", "auth.getSession".to_owned()),
        ("api_key", keys.api_key.to_owned()),
        ("token", token.to_owned()),
    ];
    let v = call(http, base, &params, keys).await?;
    let s = v
        .get("session")
        .ok_or_else(|| Outcome::Fail("no session".into()))?;
    let key = s.get("key").and_then(Value::as_str);
    let name = s.get("name").and_then(Value::as_str).unwrap_or_default();
    match key {
        Some(k) if !k.is_empty() => Ok((k.to_owned(), name.to_owned())),
        _ => Err(Outcome::Fail("no session key".into())),
    }
}
