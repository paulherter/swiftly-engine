//! Music that Lidarr looked for and did not get. The rule of films (`service/stuck.rs`), with the same setting: a search that
//! is over and brought nothing leaves a note, Lidarr goes on watching, and after `requests.stuck_days` without a download the
//! request fails. The last sign of life stands in one settings row (`music_requests.alive`: request id -> Unix ms).

use std::collections::{BTreeMap, HashMap};

use engine_domain::music_requests::MusicRequest;
use engine_domain::requests::{RequestEvent, RequestState};
use engine_domain::{Id, Result};

use super::MusicRequests;
use super::lidarr::{LidarrWiring, NOTE_MAX, Part};
use super::one_song::Sorted;
use crate::Actor;
use crate::lidarr::{LidarrApi, Queued};

const STUCK_DAYS_KEY: &str = "requests.stuck_days";
const DEFAULT_STUCK_DAYS: i64 = 7;
const ALIVE_KEY: &str = "music_requests.alive";
/// A download seen in the queue refreshes its sign of life at most this often.
const ALIVE_REFRESH_MS: i64 = 3_600_000;
/// So long after the send a missing download is no news.
pub(super) const SEARCH_MS: i64 = 120_000;
/// So often Lidarr is asked whether an album without a download is one to wait for.
const LOOK_MS: i64 = 600_000;

/// After a search that found nothing the next one comes so much later, and each time twice as late as before, up to the
/// longest: indexers count every question.
pub(super) const AGAIN_FIRST_MS: i64 = 6 * 3_600_000;
pub(super) const AGAIN_MAX_MS: i64 = 7 * 86_400_000;

/// On a request that is still `processing`. The words of films, which every client knows.
pub(super) use engine_domain::music_requests::NOTHING_FOUND;
pub(super) const GAVE_UP: &str = "Kein Download gefunden.";
/// It is loaded, and Lidarr did not take it. With its words behind it, as with films.
pub(super) const HANGS: &str = "Der Download hakt";

type Alive = BTreeMap<String, i64>;

/// `2026-12-30` for a Unix time in ms.
pub(super) fn day(ms: i64) -> String {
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
    match (r.state, r.error.as_deref()) {
        // With the reason behind it, when a file came that was not the song.
        (RequestState::Processing, Some(e)) => e.starts_with(NOTHING_FOUND),
        (RequestState::Failed, Some(e)) => e == GAVE_UP,
        _ => false,
    }
}

impl Part {
    fn rows<'a>(&self, queue: &'a [Queued]) -> Vec<&'a Queued> {
        let mine = |q: &&Queued| match self.artist {
            Some(a) => q.artist == a,
            None => q.album == self.album,
        };
        queue.iter().filter(mine).collect()
    }

    /// Something is on its way. What Lidarr has loaded and did not take is not.
    fn loads(&self, queue: &[Queued]) -> bool {
        self.rows(queue).iter().any(|q| q.stuck.is_none())
    }

    /// Lidarr itself never searches again for an album: it only hears of what comes out new, and of that nothing while
    /// its artist is off.
    fn search_due(&self, since: i64, now: i64) -> bool {
        let (n, last) = self.again.unwrap_or((0, since));
        let wait = (AGAIN_FIRST_MS << n.min(10)).min(AGAIN_MAX_MS);
        self.artist.is_none() && self.brought_nothing && now - last >= wait
    }
}

impl MusicRequests {
    pub(super) fn stuck_ms(&self) -> i64 {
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

    /// When each of these was last searched for (Unix ms): only of those that wait and of which nothing loads.
    pub fn searched_at(&self, rows: &[MusicRequest]) -> HashMap<Id, i64> {
        if !rows.iter().any(|r| r.state == RequestState::Processing) {
            return HashMap::new();
        }
        let again = self.searched_again().unwrap_or_default();
        let alive = self.alive().unwrap_or_default();
        rows.iter()
            .filter(|r| r.state == RequestState::Processing)
            .filter_map(|r| {
                let id = r.id.to_string();
                let at = [again.get(&id), alive.get(&id)]
                    .into_iter()
                    .flatten()
                    .max()?;
                Some((r.id, *at))
            })
            .collect()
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
        given_up: &[Id],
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
        // One new search a round, however many are due.
        let mut may_search = true;
        for id in open {
            let one = self.judge_one(w, api, *id, &queue, &mut alive, &mut may_search);
            changed += usize::from(one.await?);
        }
        for id in given_up {
            changed += usize::from(self.goes_on(*id, &queue, &mut alive)?);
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
        may_search: &mut bool,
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
        if let Some(since) = part.look
            && !part.loads(queue)
            && part.rows(queue).is_empty()
        {
            return self.look_first(w, api, &r, part.album, since).await;
        }
        if part.loads(queue) {
            let fresh = alive.get(&key).is_some_and(|t| now - t < ALIVE_REFRESH_MS);
            if !fresh {
                alive.insert(key, now);
            }
            return self.note_nothing(r, None);
        }
        // The first look after the send, a restart or an older version starts the count.
        let since = *alive.entry(key.clone()).or_insert(now);
        let over = now - since >= self.stuck_ms();
        if let Some(q) = part.rows(queue).first() {
            let said = |t: String| {
                if t.is_empty() {
                    format!("{HANGS}.")
                } else {
                    format!("{HANGS}: {t}").chars().take(NOTE_MAX).collect()
                }
            };
            let found = if part.artist.is_some() {
                Sorted::Waits(q.stuck.clone().unwrap_or_default())
            } else {
                self.sort_song(w, api, &r, q, queue).await?
            };
            // Meanwhile somebody may have decided on it.
            let r = self.c.repo.get(id)?;
            if r.state != RequestState::Processing {
                return Ok(matches!(found, Sorted::Done));
            }
            return match found {
                Sorted::Done => Ok(true),
                Sorted::Taken => {
                    alive.insert(key, now);
                    self.note_nothing(r, None)
                }
                Sorted::Refused(why) => {
                    alive.insert(key, now);
                    self.note_nothing(r, Some(&why))
                }
                Sorted::Waits(why) => self.note_nothing(r, Some(&said(why))),
                Sorted::Later if over => {
                    alive.remove(&key);
                    let note = r.error.clone().unwrap_or_else(|| format!("{HANGS}."));
                    self.give_up(r, note)
                }
                Sorted::Later => Ok(false),
            };
        }
        let quiet = part.brought_nothing && now - since >= SEARCH_MS && r.error.is_none();
        let again = *may_search && !over && part.search_due(since, now);
        if !over && !((quiet || again) && Self::look_due(w, id, now)) {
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
        if again {
            *may_search = false;
            match api.search_album(part.album, &r.mbid).await {
                Ok(search) => self.lidarr_again(w, id, search)?,
                Err(e) => {
                    tracing::warn!(error = %e, "searching for an album once more failed");
                    // Lidarr may be searching: without the count it would be asked at every look.
                    if e.may_be_done() {
                        self.lidarr_again(w, id, None)?;
                    }
                }
            }
        }
        if !over {
            let why = part.why.as_deref().unwrap_or(NOTHING_FOUND);
            return self.note_nothing(r, Some(why));
        }
        alive.remove(&key);
        self.give_up(r, GAVE_UP.into())
    }

    pub(super) fn give_up(&self, mut r: MusicRequest, note: String) -> Result<bool> {
        self.step(&mut r, &RequestEvent::SendFailed)?;
        r.error = Some(note);
        self.keep(&r)
    }

    /// Given up, and Lidarr loads it now: it is on its way again, with its full time.
    fn goes_on(&self, id: Id, queue: &[Queued], alive: &mut Alive) -> Result<bool> {
        let loads = self.lidarr_part(id)?.is_some_and(|p| p.loads(queue));
        let Ok(mut r) = self.c.repo.get(id) else {
            return Ok(false);
        };
        if !loads || r.state != RequestState::Failed {
            return Ok(false);
        }
        // Somebody asked for it once more meanwhile: that request tells of it.
        let other = |o: &MusicRequest| {
            o.id != id && o.kind == r.kind && o.mbid == r.mbid && o.state.is_active()
        };
        if self.every(None)?.iter().any(other) {
            return Ok(false);
        }
        self.step(&mut r, &RequestEvent::Retry)?;
        self.step(&mut r, &RequestEvent::Sent)?;
        r.error = None;
        let done = self.c.repo.update_if_state(&r, RequestState::Failed)?;
        if done {
            alive.insert(id.to_string(), self.now());
            self.emit(id);
        }
        Ok(done)
    }

    pub(super) fn look_due(w: &LidarrWiring, id: Id, now: i64) -> bool {
        let mut all = w.looked.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, t| now - *t < LOOK_MS);
        if all.contains_key(&id) {
            return false;
        }
        all.insert(id, now);
        true
    }

    pub(super) fn note_nothing(&self, mut r: MusicRequest, note: Option<&str>) -> Result<bool> {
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
