//! Music that Lidarr looked for and did not get. The rule of films (`service/stuck.rs`), with the same setting: a search that
//! is over and brought nothing leaves a note, Lidarr goes on watching, and after `requests.stuck_days` without a download the
//! request fails. The last sign of life stands in one settings row (`music_requests.alive`: request id -> Unix ms).

use std::collections::BTreeMap;

use engine_domain::music_requests::MusicRequest;
use engine_domain::requests::{RequestEvent, RequestState};
use engine_domain::{Id, Result};

use super::MusicRequests;
use super::lidarr::LidarrWiring;
use crate::Actor;
use crate::lidarr::{LidarrApi, Queued};

const STUCK_DAYS_KEY: &str = "requests.stuck_days";
const DEFAULT_STUCK_DAYS: i64 = 7;
const ALIVE_KEY: &str = "music_requests.alive";
/// A download seen in the queue refreshes its sign of life at most this often.
const ALIVE_REFRESH_MS: i64 = 3_600_000;
/// So long after the send a missing download is no news.
const SEARCH_MS: i64 = 120_000;
/// So often Lidarr is asked whether an album without a download is one to wait for.
const LOOK_MS: i64 = 600_000;

/// On a request that is still `processing`. The words of films, which every client knows.
const NOTHING_FOUND: &str = "Die Suche hat nichts Passendes gefunden.";
const GAVE_UP: &str = "Kein Download gefunden.";

type Alive = BTreeMap<String, i64>;

/// `2026-12-30` for a Unix time in ms.
fn day(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Nobody has it: said to everybody, with nothing of the service in it.
pub(super) fn says_nothing(r: &MusicRequest) -> bool {
    matches!(
        (r.state, r.error.as_deref()),
        (RequestState::Processing, Some(NOTHING_FOUND)) | (RequestState::Failed, Some(GAVE_UP))
    )
}

impl MusicRequests {
    fn stuck_ms(&self) -> i64 {
        let days = self.c.settings.get(STUCK_DAYS_KEY).ok().flatten();
        days.and_then(|v| v.as_i64())
            .filter(|n| (1..=365).contains(n))
            .unwrap_or(DEFAULT_STUCK_DAYS)
            * 86_400_000
    }

    fn alive(&self) -> Result<Alive> {
        let v = self.c.settings.get(ALIVE_KEY)?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    fn save_alive(&self, m: &Alive) -> Result<()> {
        self.c
            .settings
            .set(ALIVE_KEY, serde_json::json!(m), self.now())
    }

    /// Looks at everything Lidarr works on against its queue. Returns how many requests changed.
    pub(super) async fn judge_waiting(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        open: &[Id],
    ) -> Result<usize> {
        // Without the queue nothing can be said.
        let Ok(queue) = api.queued().await else {
            return Ok(0);
        };
        let was = self.alive()?;
        let mut alive = was.clone();
        alive.retain(|k, _| {
            let r = k.parse().map(|id| self.c.repo.get(id));
            matches!(r, Ok(Ok(r)) if r.state == RequestState::Processing)
        });
        let mut changed = 0;
        for id in open {
            changed += usize::from(self.judge_one(w, api, *id, &queue, &mut alive).await?);
        }
        if alive != was {
            self.save_alive(&alive)?;
        }
        Ok(changed)
    }

    async fn judge_one(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        id: Id,
        queue: &[Queued],
        alive: &mut Alive,
    ) -> Result<bool> {
        let (now, key) = (self.now(), id.to_string());
        let Some(part) = self.lidarr_part(id)? else {
            return Ok(false);
        };
        let Ok(r) = self.c.repo.get(id) else {
            return Ok(false);
        };
        if r.state != RequestState::Processing {
            return Ok(false);
        }
        let loads = queue.iter().any(|q| match part.artist {
            Some(a) => q.artist == a,
            None => q.album == part.album,
        });
        if loads {
            let fresh = alive.get(&key).is_some_and(|t| now - t < ALIVE_REFRESH_MS);
            if !fresh {
                alive.insert(key, now);
            }
            return self.note_nothing(r, None);
        }
        // The first look after the send, a restart or an older version starts the count.
        let since = *alive.entry(key.clone()).or_insert(now);
        let over = now - since >= self.stuck_ms();
        let quiet = part.brought_nothing && now - since >= SEARCH_MS && r.error.is_none();
        if !over && !(quiet && Self::look_due(w, id, now)) {
            return Ok(false);
        }
        // With a file only the library is late, and what is not out yet is waited for on purpose.
        let wait = match part.artist {
            Some(_) => api
                .artist_progress(&r.mbid)
                .await
                .map(|p| p.is_some_and(|p| p.files > 0)),
            None => api.not_stuck(part.album, &day(now)).await,
        };
        if wait.unwrap_or(true) {
            if over {
                alive.insert(key, now);
            }
            return Ok(false);
        }
        if !over {
            return self.note_nothing(r, Some(NOTHING_FOUND));
        }
        alive.remove(&key);
        let mut r = r;
        self.step(&mut r, &RequestEvent::SendFailed)?;
        r.error = Some(GAVE_UP.into());
        self.keep(&r)
    }

    fn look_due(w: &LidarrWiring, id: Id, now: i64) -> bool {
        let mut all = w.looked.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| now - *t < LOOK_MS);
        if all.contains_key(&id) {
            return false;
        }
        all.insert(id, now);
        true
    }

    fn note_nothing(&self, mut r: MusicRequest, note: Option<&str>) -> Result<bool> {
        if r.error.as_deref() == note {
            return Ok(false);
        }
        r.error = note.map(str::to_owned);
        r.updated_at = self.now();
        self.keep(&r)
    }

    fn keep(&self, r: &MusicRequest) -> Result<bool> {
        let done = self.c.repo.update_if_state(r, RequestState::Processing)?;
        if done {
            self.emit(r.id);
        }
        Ok(done)
    }

    /// A manager lets a request that failed, or whose search found nothing, be searched for once more.
    pub fn retry(&self, a: &Actor, id: Id) -> Result<MusicRequest> {
        self.on()?;
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        let again = if was == RequestState::Processing && says_nothing(&r) {
            RequestEvent::GivenBack
        } else {
            RequestEvent::Retry
        };
        self.step(&mut r, &again)?;
        r.error = None;
        r.approved_by.get_or_insert(a.id);
        let mut alive = self.alive()?;
        if alive.remove(&id.to_string()).is_some() {
            self.save_alive(&alive)?;
        }
        if let Some(w) = &self.lidarr {
            let mut looked = w.looked.lock().unwrap_or_else(|e| e.into_inner());
            looked.remove(&id);
        }
        self.save(&r, was)?;
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::day;

    #[test]
    fn a_day_is_written_as_lidarr_writes_it() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_764_633_600_000), "2025-12-02");
        assert_eq!(day(1_709_208_000_000), "2024-02-29");
        assert_eq!(day(1_798_675_200_000), "2026-12-31");
    }
}
