//! Live TV refresh (LIVE-1): every few minutes each tuner and guide source whose time has come is
//! re-read. Only changed rows are written (`engine_livetv::refresh`). A source that failed is
//! tried again after half an hour at the earliest, so a dead address costs one request per half hour.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use engine_domain::Id;
use engine_livetv::LiveTvStore;

use crate::{App, now_ms};

const TICK: Duration = Duration::from_secs(300);
const RETRY_MS: i64 = 30 * 60_000;

/// Switches on the built-in channel lists named in `SWIFTLY_LIVETV_PRESETS` (comma list). A list
/// that is on already is left alone, none is ever switched off, an unknown id is logged and
/// skipped. The new rows are read by the first refresh pass.
pub fn enable_presets(core: &engine_core::Core, list: &str) {
    let ids: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(store) = core.livetv_store() else {
        return;
    };
    let new_id = || {
        let mut b = [0u8; 16];
        rand::Rng::fill(&mut rand::rng(), &mut b);
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        Id::from_bytes(b)
    };
    for id in ids {
        let Some(p) = engine_livetv::preset::get(id) else {
            tracing::warn!("SWIFTLY_LIVETV_PRESETS: unknown channel list \"{id}\", skipped");
            continue;
        };
        match engine_livetv::preset::enable(store.as_ref(), p, &new_id) {
            Ok(Some(_)) => tracing::info!(preset = %p.id, "live tv channel list switched on"),
            Ok(None) => {}
            Err(e) => tracing::warn!(preset = %p.id, "live tv channel list failed: {e}"),
        }
    }
}

pub fn spawn(app: &App) {
    let Some(core) = app.core.clone() else { return };
    let Ok(store) = core.livetv_store().cloned() else {
        return;
    };
    crate::isolate::forever("live tv refresh", move || {
        let (core, store) = (core.clone(), Arc::clone(&store));
        async move {
            // The first pass waits a little so the boot work (scan, migrations) goes first.
            tokio::time::sleep(Duration::from_secs(20)).await;
            let mut tried: HashMap<Id, i64> = HashMap::new();
            let mut health_tried: i64 = 0;
            loop {
                let roots = core.livetv_file_roots();
                pass(&store, &roots, &mut tried).await;
                health_pass(&store, &mut health_tried).await;
                tokio::time::sleep(TICK).await;
            }
        }
    });
}

fn due(last_ok: Option<i64>, minutes: i64, tried: Option<&i64>, now: i64) -> bool {
    // A time in the future is from a clock that ran ahead and says nothing.
    let past = |t: i64, wait: i64| t > now || now - t >= wait;
    last_ok.is_none_or(|t| past(t, minutes * 60_000))
        && tried.is_none_or(|t| past(*t, RETRY_MS.min(minutes * 60_000)))
}

/// Every 6 hours the built-in preset channels are asked once whether their playlist answers. A
/// failed round (engine offline) is tried again after half an hour at the earliest.
async fn health_pass(store: &Arc<dyn LiveTvStore>, tried: &mut i64) {
    let now = now_ms();
    if (0..RETRY_MS).contains(&(now - *tried)) {
        return;
    }
    let s = Arc::clone(store);
    let due = tokio::task::spawn_blocking(move || engine_livetv::health::due(&s, now)).await;
    if !matches!(due, Ok(Ok(true))) {
        return;
    }
    *tried = now;
    match engine_livetv::health::run(store, now, false, Duration::from_secs(5)).await {
        Ok(r) => {
            tracing::info!(
                checked = r.checked,
                ok = r.ok,
                dead = r.dead,
                geo = r.geo,
                "live tv health checked"
            )
        }
        Err(e) => tracing::warn!("live tv health check failed: {e}"),
    }
}

async fn pass(
    store: &Arc<dyn LiveTvStore>,
    roots: &[std::path::PathBuf],
    tried: &mut HashMap<Id, i64>,
) {
    let now = now_ms();
    let s = Arc::clone(store);
    let Ok(Ok((tuners, guides))) = tokio::task::spawn_blocking(move || {
        Ok::<_, engine_domain::EngineError>((s.tuners()?, s.guides()?))
    })
    .await
    else {
        return;
    };
    for t in tuners {
        if due(t.last_ok, t.refresh_minutes, tried.get(&t.id), now) {
            tried.insert(t.id, now);
            match engine_livetv::refresh::refresh_tuner(store, t.id, roots, now).await {
                Ok(r) => {
                    tracing::info!(tuner = %t.name, changed = r.changed, unchanged = r.unchanged, removed = r.removed, "live tv playlist read")
                }
                Err(e) => tracing::warn!(tuner = %t.name, "live tv playlist failed: {e}"),
            }
        }
    }
    for g in &guides {
        // A fallback is read through its primary, never on its own.
        if g.fallback_of.is_some() {
            continue;
        }
        if due(g.last_ok, g.refresh_minutes, tried.get(&g.id), now) {
            tried.insert(g.id, now);
            match engine_livetv::refresh::refresh_guide_auto(store, g.id, roots, now).await {
                Ok(r) => {
                    tracing::info!(guide = %g.name, changed = r.changed, unchanged = r.unchanged, removed = r.removed, "live tv guide read")
                }
                Err(e) => tracing::warn!(guide = %g.name, "live tv guide failed: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_read_while_the_clock_ran_ahead_is_due_again() {
        let (now, hour) = (1_800_000_000_000, 3_600_000);
        assert!(due(None, 60, None, now));
        assert!(due(Some(now - hour), 60, None, now));
        assert!(!due(Some(now - hour + 1), 60, None, now));
        assert!(!due(Some(now - hour), 60, Some(&(now - 1)), now));
        // The clock was set back since.
        let ahead = now + 3650 * 24 * hour;
        assert!(due(Some(ahead), 60, None, now));
        assert!(due(Some(ahead), 60, Some(&ahead), now));
    }
}
