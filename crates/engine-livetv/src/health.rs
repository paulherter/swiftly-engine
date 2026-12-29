//! Health check of the built-in preset channels (every 6 hours). Per channel one GET of its
//! playlist through the same guarded fetch as playback (`guard::get_following`, public hosts only,
//! every redirect checked, answers capped). A dead channel is only marked: it stays
//! in the list and is checked again at the next round. Nothing is ever deleted here.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use engine_domain::Id;

use crate::guard::{Source, get_following};
use crate::store::{Health, LiveTvStore};

pub const CHECK_EVERY_MS: i64 = 6 * 3_600_000;
const BODY_CAP: usize = 32 * 1024;
const PARALLEL: usize = 4;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub checked: usize,
    pub ok: usize,
    pub dead: usize,
    pub geo: usize,
}

/// One answer: status and the start of the body.
async fn get_playlist(url: &str, lan: bool) -> Result<(u16, String), String> {
    let got = get_following(
        url,
        &Source::File(PathBuf::new()),
        lan,
        TIMEOUT,
        Some(TIMEOUT),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut r = got.response;
    let code = r.status().as_u16();
    let mut body = Vec::new();
    while body.len() < BODY_CAP
        && let Some(chunk) = r.chunk().await.map_err(|_| "download failed".to_owned())?
    {
        body.extend_from_slice(&chunk);
    }
    body.truncate(BODY_CAP);
    Ok((code, String::from_utf8_lossy(&body).into_owned()))
}

fn classify(answer: Result<(u16, String), String>, geo_de: bool) -> Health {
    match answer {
        Ok((code, body)) if (200..300).contains(&code) => {
            if body
                .trim_start_matches('\u{feff}')
                .trim_start()
                .starts_with("#EXTM3U")
            {
                Health::Ok
            } else {
                Health::Dead
            }
        }
        Ok((403 | 451, _)) if geo_de => Health::Geo,
        _ => Health::Dead,
    }
}

/// Checks one stream address. `lan` = the address may lie in the own network (tests only; a
/// preset never does). A dead answer is asked once more after `retry` so a single hiccup does
/// not mark a channel.
pub async fn probe(url: &str, geo_de: bool, lan: bool, retry: Duration) -> Health {
    let first = classify(get_playlist(url, lan).await, geo_de);
    if first != Health::Dead {
        return first;
    }
    tokio::time::sleep(retry).await;
    classify(get_playlist(url, lan).await, geo_de)
}

/// True when a preset channel was never checked or its last check is older than 6 hours.
pub fn due(store: &Arc<dyn LiveTvStore>, now: i64) -> Result<bool, String> {
    let tuners = store.tuners().map_err(|e| e.to_string())?;
    let channels = store.channels().map_err(|e| e.to_string())?;
    Ok(channels.iter().any(|c| {
        tuners.iter().any(|t| t.id == c.tuner && t.preset.is_some())
            && c.health_at
                .is_none_or(|t| t > now || now - t >= CHECK_EVERY_MS)
    }))
}

/// Checks every channel of every preset tuner and stores the result. `allow_lan` is for tests.
pub async fn run(
    store: &Arc<dyn LiveTvStore>,
    now: i64,
    allow_lan: bool,
    retry: Duration,
) -> Result<HealthReport, String> {
    let s = Arc::clone(store);
    let todo: Vec<(Id, String, bool)> = tokio::task::spawn_blocking(move || {
        let tuners = s.tuners()?;
        Ok::<_, engine_domain::EngineError>(
            s.channels()?
                .into_iter()
                .filter(|c| tuners.iter().any(|t| t.id == c.tuner && t.preset.is_some()))
                .map(|c| (c.id, c.url, c.geo_de))
                .collect(),
        )
    })
    .await
    .map_err(|_| "task failed".to_owned())?
    .map_err(|e| e.to_string())?;
    let mut report = HealthReport::default();
    let mut results = Vec::new();
    for batch in todo.chunks(PARALLEL) {
        let mut set = tokio::task::JoinSet::new();
        for (id, url, geo) in batch.iter().cloned() {
            set.spawn(async move { (id, probe(&url, geo, allow_lan, retry).await) });
        }
        while let Some(r) = set.join_next().await {
            if let Ok((id, h)) = r {
                report.checked += 1;
                match h {
                    Health::Ok => report.ok += 1,
                    Health::Geo => report.geo += 1,
                    _ => report.dead += 1,
                }
                results.push((id, h));
            }
        }
    }
    // Everything dead at once means the engine has no internet, not that all broadcasters are
    // down: keep the old marks and let the caller try again later.
    if report.checked >= 3 && report.ok + report.geo == 0 {
        return Err("no channel answered; the engine may be offline".into());
    }
    let s = Arc::clone(store);
    tokio::task::spawn_blocking(move || {
        for (id, h) in &results {
            // Healthy clears the row; dead and geo are what the line-up shows.
            let state = match h {
                Health::Dead => Some("dead"),
                Health::Geo => Some("geo"),
                _ => None,
            };
            s.set_channel_health(*id, state, now)?;
        }
        s.set_channels_checked(results.iter().map(|r| r.0).collect(), now)
    })
    .await
    .map_err(|_| "task failed".to_owned())?
    .map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        let ok = Ok((200, "#EXTM3U\n#EXT-X-VERSION:3".to_owned()));
        assert_eq!(classify(ok, false), Health::Ok);
        assert_eq!(classify(Ok((200, "<html>".into())), false), Health::Dead);
        assert_eq!(classify(Ok((403, String::new())), true), Health::Geo);
        assert_eq!(classify(Ok((403, String::new())), false), Health::Dead);
        assert_eq!(classify(Ok((404, String::new())), true), Health::Dead);
        assert_eq!(classify(Err("x".into()), true), Health::Dead);
    }
}
