//! Downloads that fail or hang in Radarr/Sonarr: the queue poll turns a request `failed` when the
//! service rates its download as an error, or when nothing has been seen of it for `stuck_days`
//! (default 7). Radarr and Sonarr take the next release by themselves after a failure: it counts only when nothing
//! came after it for [`GOES_ON_MS`]. A warning only leaves a hint, and so does a search that is over and brought nothing
//! ([`NOTHING_FOUND`]): the service goes on watching for the title. The time of the last sign of life lives in one
//! settings row (`requests.alive`: request id -> Unix ms), cleaned at every poll.

use std::collections::BTreeMap;

use engine_domain::requests::{ArrService, Request, RequestEvent, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result};

use super::{Actor, Requests};
use crate::arr::{ArrApi, ArrError, AtWork, FailedDownload, Offers, QueueItem, Tracked};

const STUCK_DAYS_KEY: &str = "requests.stuck_days";
const HISTORY_KEY: &str = "requests.history_seen";
const ALIVE_KEY: &str = "requests.alive";
const FAILING_KEY: &str = "requests.failing";
pub const DEFAULT_STUCK_DAYS: u32 = 7;
pub const MAX_STUCK_DAYS: u32 = 365;
/// A download seen in the queue refreshes its sign of life at most this often.
const ALIVE_REFRESH_MS: i64 = 3_600_000;
/// So long the service may take to find another release after a failed download: it asks every indexer again.
const GOES_ON_MS: i64 = 180_000;

/// So often the service is asked whether it still has a title without a download.
pub(super) const LOOK_MS: i64 = 600_000;

/// So long after the send the service gets before a missing download means that it found nothing.
const SEARCH_MS: i64 = 120_000;
/// On a request that is still `processing`, with the reason behind it when the service gives one. The web page knows it by these
/// words and offers a new search (`requests.ts`).
pub(super) const NOTHING_FOUND: &str = "Die Suche hat nichts Passendes gefunden.";
/// So long nobody is asked why it took nothing after the last one was: every answer costs the indexers a search.
const EXPLAIN_MS: i64 = 60_000;

pub(super) fn says_nothing_found(r: &Request) -> bool {
    r.state == RequestState::Processing
        && r.error
            .as_deref()
            .is_some_and(|e| e.starts_with(NOTHING_FOUND))
}

/// A failed download the service may still replace with another one (`requests.failing`: request id -> this).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Failing {
    /// When it was first seen (Unix ms).
    since: i64,
    download: Option<String>,
    message: Option<String>,
}

/// The seasons of a show the request still waits for; none for a film, and for a show without a list.
fn awaited(r: &Request) -> Vec<u32> {
    r.seasons
        .iter()
        .filter(|s| s.state != RequestState::Available)
        .map(|s| s.season)
        .collect()
}

fn with_msg(head: &str, m: Option<&str>) -> String {
    match m {
        Some(m) if !m.is_empty() => format!("{head}: {m}"),
        _ => format!("{head}."),
    }
}

impl Requests {
    /// Days a download may stay out of sight before the request fails ("Hängende Downloads").
    pub fn stuck_days(&self) -> u32 {
        self.c
            .settings
            .get(STUCK_DAYS_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (1..=MAX_STUCK_DAYS).contains(n))
            .unwrap_or(DEFAULT_STUCK_DAYS)
    }

    pub fn stuck_days_view(&self, a: &Actor) -> Result<u32> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        Ok(self.stuck_days())
    }

    pub fn set_stuck_days(&self, a: &Actor, days: u32) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if !(1..=MAX_STUCK_DAYS).contains(&days) {
            return Err(EngineError::invalid("days", "use 1 to 365"));
        }
        self.c
            .settings
            .set(STUCK_DAYS_KEY, serde_json::json!(days), self.now())
    }

    fn alive_map(&self) -> BTreeMap<String, i64> {
        self.c
            .settings
            .get(ALIVE_KEY)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// When each of these was last searched for (Unix ms): only of those that wait and of which nothing loads.
    pub fn searched_at(&self, rows: &[Request]) -> Vec<Option<i64>> {
        let all = self.alive_map();
        rows.iter()
            .map(|r| {
                let waits = r.state == RequestState::Processing && r.progress.is_none();
                all.get(&r.id.to_string()).copied().filter(|_| waits)
            })
            .collect()
    }

    fn save_alive(&self, m: &BTreeMap<String, i64>) {
        if let Ok(v) = serde_json::to_value(m) {
            let _ = self.c.settings.set(ALIVE_KEY, v, self.now());
        }
    }

    fn failing_map(&self) -> BTreeMap<String, Failing> {
        self.c
            .settings
            .get(FAILING_KEY)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    fn save_failing(&self, m: &BTreeMap<String, Failing>) {
        if let Ok(v) = serde_json::to_value(m) {
            let _ = self.c.settings.set(FAILING_KEY, v, self.now());
        }
    }

    fn failing_forget(&self, id: Id) {
        let mut m = self.failing_map();
        if m.remove(&id.to_string()).is_some() {
            self.save_failing(&m);
        }
    }

    /// Now is the last sign of life of this request's download; what failed before it is over.
    pub(super) fn stuck_touch(&self, id: Id) {
        let mut m = self.alive_map();
        m.insert(id.to_string(), self.now());
        self.save_alive(&m);
        {
            let mut rt = self.rt();
            rt.searched.remove(&id);
            rt.explained.0.remove(&id);
        }
        self.failing_forget(id);
    }

    pub(super) fn stuck_forget(&self, id: Id) {
        let mut m = self.alive_map();
        if m.remove(&id.to_string()).is_some() {
            self.save_alive(&m);
        }
        self.failing_forget(id);
    }

    /// Keeps the rows of requests that are still downloading, drops the rest.
    pub(super) fn stuck_prune(&self) -> Result<()> {
        let open = self.c.repo.open()?;
        // Also of those on their way: the note is taken before the send.
        {
            let mut rt = self.rt();
            rt.failed_before
                .retain(|id, _| open.iter().any(|r| r.id == *id));
            rt.looked.retain(|id, _| open.iter().any(|r| r.id == *id));
            rt.searched.retain(|id, _| open.iter().any(|r| r.id == *id));
            rt.explained.0.retain(|id| open.iter().any(|r| r.id == *id));
            let now = self.now();
            // Longer than it counts: who had the last turn is asked last (`poll_queue`).
            rt.held
                .retain(|id, until| now < *until || open.iter().any(|r| r.id == *id));
        }
        let live: Vec<String> = open
            .into_iter()
            .filter(|r| r.state == RequestState::Processing)
            .map(|r| r.id.to_string())
            .collect();
        let mut m = self.alive_map();
        let before = m.len();
        m.retain(|k, _| live.contains(k));
        if m.len() != before {
            self.save_alive(&m);
        }
        let mut m = self.failing_map();
        let before = m.len();
        m.retain(|k, _| live.contains(k));
        if m.len() != before {
            self.save_failing(&m);
        }
        Ok(())
    }

    /// The mark per service (`requests.history_seen`: service id -> last history row id).
    fn history_marks(&self) -> BTreeMap<String, i64> {
        self.c
            .settings
            .get(HISTORY_KEY)
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// Reads the failed downloads a service wrote to its history since the mark, and the new mark for
    /// [`Self::save_history_mark`] when it moved. The first read of a service only sets the mark: older failures
    /// belong to older requests of the same title.
    pub(super) async fn read_failed(
        &self,
        sid: Id,
        api: &dyn ArrApi,
    ) -> (Vec<FailedDownload>, Option<i64>) {
        let known = self.history_marks().get(&sid.to_string()).copied();
        let Ok(found) = api.failed_downloads(known.unwrap_or(0)).await else {
            return (Vec::new(), None);
        };
        let top = found.iter().map(|f| f.history_id).max().unwrap_or(0);
        let Some(known) = known else {
            // At once: this round judges nothing, and what fails after it is new even when the round ends early.
            self.save_history_mark(sid, top);
            return (Vec::new(), None);
        };
        (found, (top > known).then_some(top))
    }

    /// Only once every request had its look: what a round that ends early did not get to is read again.
    pub(super) fn save_history_mark(&self, sid: Id, mark: i64) {
        let mut marks = self.history_marks();
        marks.insert(sid.to_string(), mark);
        if let Ok(v) = serde_json::to_value(&marks) {
            let _ = self.c.settings.set(HISTORY_KEY, v, self.now());
        }
    }

    /// Before a send: the title may have failed before it was asked for, or before a retry. Remembers up to where the
    /// history is old. Only a refused key ends the send here; any other trouble shows in the send itself.
    pub(super) async fn note_old_failures(
        &self,
        id: Id,
        svc: &ArrService,
        key: &str,
    ) -> std::result::Result<(), ArrError> {
        match self.client(svc, key)?.failed_downloads(0).await {
            Ok(found) => {
                let top = found.iter().map(|f| f.history_id).max().unwrap_or(0);
                self.rt().failed_before.insert(id, top);
                Ok(())
            }
            Err(e @ ArrError::Unauthorized) => Err(e),
            Err(_) => Ok(()),
        }
    }

    /// Looks at one downloading request against the queue. True when the request changed.
    /// Reads the row again first: the poll must not undo a decision made meanwhile.
    pub(super) async fn judge_download(
        &self,
        seen: &Request,
        q: Option<&QueueItem>,
        failed: Option<&FailedDownload>,
        api: &dyn ArrApi,
    ) -> Result<bool> {
        let now = self.now();
        let mut r = self.c.repo.get(seen.id)?;
        if r.state != RequestState::Processing {
            return Ok(false);
        }
        let key = r.id.to_string();
        let mut failing = self.failing_map();
        let was = failing.get(&key).cloned();
        // The service wrote "download failed" to its history, or its queue rates the download as an error.
        let new = failed
            .map(|f| (&f.download_id, &f.message))
            .or_else(|| {
                q.filter(|q| q.tracked == Tracked::Error)
                    .map(|q| (&q.download_id, &q.message))
            })
            .map(|(download, message)| Failing {
                since: now,
                download: download.clone(),
                message: message.clone(),
            });
        let failure = match (was.clone(), new) {
            // The same one, seen again: its time goes on.
            (Some(was), Some(new)) if was.download == new.download => Some(was),
            (was, new) => new.or(was),
        }
        // When the service already grabbed another release, that one is being tried: a different download id in the queue, or
        // none yet while a delay profile holds it back.
        .filter(|f| q.is_none_or(|q| q.tracked == Tracked::Error || q.download_id == f.download));
        if failure != was {
            match &failure {
                Some(f) => failing.insert(key.clone(), f.clone()),
                None => failing.remove(&key),
            };
            self.save_failing(&failing);
        }
        if let Some(f) = failure {
            if now - f.since < GOES_ON_MS {
                let hint = with_msg("Der Download hakt", f.message.as_deref());
                return self.set_hint(&mut r, Some(hint));
            }
            // The next release came and went between two looks: only the library is late.
            if let Some(id) = r.arr_id {
                let there = match (r.kind, r.tvdb_id) {
                    (RequestKind::Movie, _) => api.not_stuck(id, &[]).await,
                    // Any episode of a season that is still waited for.
                    (RequestKind::Tv, Some(tvdb)) => api.files(id, tvdb).await.map(|have| {
                        r.seasons.iter().any(|s| {
                            s.state == RequestState::Processing && have.contains(&s.season)
                        })
                    }),
                    (RequestKind::Tv, None) => Ok(false),
                };
                match there {
                    Ok(true) => {
                        self.stuck_touch(r.id);
                        return self.set_hint(&mut r, None);
                    }
                    Ok(false) => {}
                    // Not known there any more: nothing is coming.
                    Err(ArrError::Gone | ArrError::Unsupported) => {}
                    // The next look asks again.
                    Err(_) => return Ok(false),
                }
            }
            let note = with_msg("Der Download ist fehlgeschlagen", f.message.as_deref());
            self.stuck_forget(r.id);
            return Ok(
                self.fail_from(r, &note, RequestState::Processing)?.state == RequestState::Failed
            );
        }
        match q {
            Some(q) => {
                let mut m = self.alive_map();
                if m.get(&key).is_none_or(|t| now - t >= ALIVE_REFRESH_MS) {
                    m.insert(key, now);
                    self.save_alive(&m);
                }
                match q.tracked {
                    Tracked::Warning => {
                        let hint = with_msg("Der Download hakt", q.message.as_deref());
                        self.set_hint(&mut r, Some(hint))
                    }
                    // An error was dealt with above.
                    Tracked::Ok | Tracked::Error => self.set_hint(&mut r, None),
                }
            }
            None => {
                // That one stands until the service says otherwise.
                let hint_gone = !says_nothing_found(&r) && self.set_hint(&mut r, None)?;
                let Some(since) = self.alive_map().get(&key).copied() else {
                    // First look after a restart or an older version: start counting now.
                    self.stuck_touch(r.id);
                    return Ok(hint_gone);
                };
                if self.removed_there(&r, since, api).await {
                    self.stuck_forget(r.id);
                    let note = engine_domain::requests::REMOVED_THERE;
                    return Ok(self.fail_from(r, note, RequestState::Processing)?.state
                        == RequestState::Failed);
                }
                let limit = i64::from(self.stuck_days()) * 86_400_000;
                if now - since < limit {
                    if let Some(why) = self.why_nothing(&r, api).await {
                        // The answer takes a while: a new search or a download may have come meanwhile.
                        let mut r = self.c.repo.get(r.id)?;
                        return if r.error.as_deref() == Some(NOTHING_FOUND) {
                            self.set_hint(&mut r, Some(format!("{NOTHING_FOUND} {why}")))
                        } else {
                            Ok(false)
                        };
                    }
                    return match self.found_nothing(&r, since, api).await {
                        // With its reason, if it has one.
                        Some(true) if says_nothing_found(&r) => Ok(false),
                        Some(true) => self.set_hint(&mut r, Some(NOTHING_FOUND.into())),
                        Some(false) => Ok(self.set_hint(&mut r, None)? || hint_gone),
                        None => Ok(hint_gone),
                    };
                }
                // A file the service already holds means only the library is late; a title not out
                // yet is waited for on purpose.
                if let Some(id) = r.arr_id
                    && (self.not_out_yet(&r)
                        || api.not_stuck(id, &awaited(&r)).await.unwrap_or(true))
                {
                    self.stuck_touch(r.id);
                    return Ok(hint_gone);
                }
                self.stuck_forget(r.id);
                Ok(self
                    .fail_from(r, "Kein Download gefunden.", RequestState::Processing)?
                    .state
                    == RequestState::Failed)
            }
        }
    }

    /// Given up, and the service loads it after all: it is on its way again, with its full time. True when it changed.
    pub(super) fn goes_on(&self, seen: &Request, q: &QueueItem) -> Result<bool> {
        let mut r = self.c.repo.get(seen.id)?;
        if r.state != RequestState::Failed || q.tracked == Tracked::Error {
            return Ok(false);
        }
        // Somebody asked for it once more meanwhile: that request tells of it.
        if let Some(tmdb) = r.tmdb_id
            && !self
                .c
                .repo
                .find_active_all(r.kind, tmdb, r.is_4k)?
                .is_empty()
        {
            return Ok(false);
        }
        self.apply(&mut r, &RequestEvent::Retry)?;
        self.apply(&mut r, &RequestEvent::Sent)?;
        r.error = None;
        r.progress = Some(q.progress);
        if !self.c.repo.update_if_state(&r, RequestState::Failed)? {
            return Ok(false);
        }
        self.stuck_touch(r.id);
        self.emit(r.id);
        Ok(true)
    }

    /// The search is over and the service took nothing, although the title is out. Asked every [`LOOK_MS`]; `None`: no answer yet
    /// (it is still at work, or was asked a moment ago).
    async fn found_nothing(&self, r: &Request, since: i64, api: &dyn ArrApi) -> Option<bool> {
        let now = self.now();
        let last = self.rt().searched.get(&r.id).copied();
        // With a progress it was taken: the download has just left the queue.
        if r.progress.is_some()
            || now - since < SEARCH_MS
            || last.is_some_and(|t| now - t < LOOK_MS)
        {
            return None;
        }
        let number = r.arr_id?;
        if api.at_work(number).await.ok()? != AtWork::Nothing {
            return None;
        }
        let nothing = !api.not_stuck(number, &awaited(r)).await.ok()?;
        self.rt().searched.insert(r.id, now);
        if r.kind == RequestKind::Movie {
            let held = if nothing {
                Ok(None)
            } else {
                api.held_until(number, &super::rows::day_of(now)).await
            };
            if let Ok(held) = held {
                self.note_held(r, held);
            }
        }
        if nothing && r.error.is_none() {
            tracing::info!(request = %r.id, number, "the search for a request is over, nothing was taken");
        }
        Some(nothing)
    }

    /// Why the service took nothing, asked once after each send, and only once the request says that nothing was found.
    async fn why_nothing(&self, r: &Request, api: &dyn ArrApi) -> Option<String> {
        if r.error.as_deref() != Some(NOTHING_FOUND) || r.progress.is_some() {
            return None;
        }
        let number = r.arr_id?;
        let now = self.now();
        let service = match r.kind {
            RequestKind::Movie => "Radarr",
            RequestKind::Tv => "Sonarr",
        };
        {
            let mut rt = self.rt();
            if now - rt.explained.1 < EXPLAIN_MS || !rt.explained.0.insert(r.id) {
                return None;
            }
            rt.explained.1 = now;
        }
        let season = match r.kind {
            RequestKind::Movie => None,
            // One search by hand for each send: the first season that found nothing speaks for the others.
            RequestKind::Tv => {
                let mut first = None;
                for s in awaited(r) {
                    if matches!(api.not_stuck(number, &[s]).await, Ok(false)) {
                        first = Some(s);
                        break;
                    }
                }
                Some(first?)
            }
        };
        match api.offers(number, season).await {
            Ok(Offers::Refused(why)) => {
                let why = why.join("; ");
                tracing::info!(request = %r.id, number, reason = %why, "the service refuses every release it finds");
                Some(format!("{service} sagt: {why}"))
            }
            Ok(Offers::Good) => {
                tracing::info!(request = %r.id, number, "a search by hand finds a release, the automatic one took none");
                Some(format!(
                    "Bei der Suche von Hand zeigt {service} aber etwas an."
                ))
            }
            Ok(Offers::Nothing) => {
                tracing::info!(request = %r.id, number, "a search by hand finds no release either");
                None
            }
            Err(e) => {
                tracing::info!(request = %r.id, number, error = %e, "the service did not say why it took nothing");
                None
            }
        }
    }

    /// Did somebody remove the title in the service itself? Asked every [`LOOK_MS`]; only the clear answer that neither its
    /// number nor its TMDB or TVDB id is known there counts.
    async fn removed_there(&self, r: &Request, since: i64, api: &dyn ArrApi) -> bool {
        let title = match r.kind {
            RequestKind::Movie => r.tmdb_id,
            RequestKind::Tv => r.tvdb_id,
        };
        let (Some(id), Some(title)) = (r.arr_id, title) else {
            return false;
        };
        let now = self.now();
        {
            let mut rt = self.rt();
            let last = rt.looked.get(&r.id).copied().unwrap_or(since).max(since);
            if now - last < LOOK_MS {
                return false;
            }
            rt.looked.insert(r.id, now);
        }
        matches!(api.files(id, title).await, Err(ArrError::Gone))
    }

    /// Stores or clears the hint of a warning; true when the row changed.
    fn set_hint(&self, r: &mut Request, hint: Option<String>) -> Result<bool> {
        if r.error == hint {
            return Ok(false);
        }
        r.error = hint;
        r.updated_at = self.now();
        if self.c.repo.update_if_state(r, RequestState::Processing)? {
            self.emit(r.id);
            Ok(true)
        } else {
            Ok(false)
        }
    }
}
