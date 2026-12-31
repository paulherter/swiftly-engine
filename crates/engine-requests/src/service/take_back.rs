//! Taking an own request back while nothing of it is here. Somebody else who asked for the same goes on with it; for nobody else
//! the service is told to stop looking and to drop the download, but only what this request had started, and never a file.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use engine_domain::requests::{Request, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result, SettingRepo};
use serde::{Deserialize, Serialize};

use super::file_delete::{Quiet, title_id};
use super::{Actor, Requests};
use crate::arr::{ArrApi, ArrError, AtWork, DownloadRow, unix_of};

const CALLS_KEY: &str = "requests.calling_off";
/// A service that is away for longer is no longer told.
const CALL_FOR_MS: i64 = 24 * 3_600_000;
/// A search that is under way can still bring a download: it is waited for this often and this long.
const LOOKS: u32 = 40;
const PAUSE: Duration = Duration::from_secs(3);
/// People remembered for one request.
const MOST: usize = 200;

/// Somebody who asked for what another person had asked for already. A film: no seasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Also {
    user: Id,
    seasons: Vec<u32>,
}

/// What a service is still to be told. A film is season 0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CallOff {
    service: Id,
    url: String,
    /// `None`: the answer to the send never came.
    number: Option<i64>,
    /// TMDB id of a film, TVDB id of a show.
    title: i64,
    tmdb: i64,
    film: bool,
    seasons: BTreeSet<u32>,
    /// What the service was looking for before the request was sent; `None`: not known.
    wanted: Option<Vec<u32>>,
    /// When the request was made (Unix ms).
    made: i64,
    /// When it was taken back (Unix ms).
    since: i64,
}

fn also_key(id: Id) -> String {
    format!("requests.also.{id}")
}

/// Who of them was told that it is here.
fn told_key(id: Id) -> String {
    format!("requests.also_told.{id}")
}

fn read<T: serde::de::DeserializeOwned>(settings: &dyn SettingRepo, key: &str) -> Result<Vec<T>> {
    let v = settings.get(key)?;
    Ok(v.and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default())
}

/// Everybody besides its owner who asked for this request too.
pub fn asked_too(settings: &dyn SettingRepo, id: Id) -> Result<Vec<Id>> {
    let l: Vec<Also> = read(settings, &also_key(id))?;
    Ok(l.into_iter().map(|x| x.user).collect())
}

/// Those of them for whom everything they asked for is here now, and who have not been told ([`told_too`]).
pub fn arrived_for(settings: &dyn SettingRepo, r: &Request) -> Result<Vec<Id>> {
    let here = |n: &u32| {
        let mut l = r.seasons.iter();
        l.any(|s| s.season == *n && s.state == RequestState::Available)
    };
    let mut l: Vec<Also> = read(settings, &also_key(r.id))?;
    l.retain(|x| {
        x.user != r.user_id
            && match r.kind {
                RequestKind::Movie => r.state == RequestState::Available,
                RequestKind::Tv => !x.seasons.is_empty() && x.seasons.iter().all(here),
            }
    });
    if l.is_empty() {
        return Ok(Vec::new());
    }
    let told: Vec<Id> = read(settings, &told_key(r.id))?;
    let all = l.into_iter().map(|x| x.user);
    Ok(all.filter(|u| !told.contains(u)).collect())
}

/// Remembers it for good: a notice is cleared away after a while, and the next season announces the request again.
pub fn told_too(settings: &dyn SettingRepo, id: Id, users: &[Id], now: i64) -> Result<()> {
    let mut told: Vec<Id> = read(settings, &told_key(id))?;
    told.extend(users);
    let v = serde_json::to_value(told).map_err(|e| EngineError::Io(e.to_string()))?;
    settings.set(&told_key(id), v, now)
}

impl Requests {
    fn also(&self, id: Id) -> Result<Vec<Also>> {
        read(self.c.settings.as_ref(), &also_key(id))
    }

    fn save_also(&self, id: Id, l: &[Also]) -> Result<()> {
        if l.is_empty() {
            return self.c.settings.remove(&also_key(id));
        }
        let v = serde_json::to_value(l).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&also_key(id), v, self.now())
    }

    pub(super) fn forget_also(&self, id: Id) -> Result<()> {
        self.c.settings.remove(&told_key(id))?;
        self.c.settings.remove(&also_key(id))
    }

    /// `a` asked for `seasons`, which are in `active` requests already: of those of other people it is remembered.
    pub(super) fn asked_also(&self, a: &Actor, active: &[Request], seasons: &[u32]) -> Result<()> {
        for r in active.iter().filter(|r| r.user_id != a.id) {
            let both: Vec<u32> = r
                .seasons
                .iter()
                .map(|s| s.season)
                .filter(|s| seasons.contains(s))
                .collect();
            if r.kind == RequestKind::Tv && both.is_empty() {
                continue;
            }
            let mut l = self.also(r.id)?;
            let old = l.clone();
            if let Some(x) = l.iter_mut().find(|x| x.user == a.id) {
                let all: BTreeSet<u32> = x.seasons.iter().chain(&both).copied().collect();
                x.seasons = all.into_iter().collect();
            } else if l.len() < MOST {
                l.push(Also {
                    user: a.id,
                    seasons: both,
                });
            }
            if l != old {
                self.save_also(r.id, &l)?;
            }
        }
        Ok(())
    }

    /// Takes the request back. The owner may as long as nothing of it is here; managers may delete any (`delete`).
    pub async fn take_back(&self, a: &Actor, id: Id) -> Result<()> {
        let a = *a;
        let r = self.blocking(move |s| s.visible(&a, id)).await?;
        if r.user_id != a.id || !can_take_back(r.state) {
            return self.blocking(move |s| s.delete(&a, id)).await;
        }
        // Not in the middle of a send: what it leaves in the service would be nobody's.
        let turn = self.sending(&r);
        let _turn = turn.lock().await;
        if self.blocking(move |s| s.take_back_now(&a, id)).await? {
            let me = self.clone();
            tokio::spawn(async move { me.call_off_soon().await });
        }
        Ok(())
    }

    /// True: a service is to be told.
    fn take_back_now(&self, a: &Actor, id: Id) -> Result<bool> {
        let r = self.c.repo.get(id)?;
        if r.user_id != a.id || !can_take_back(r.state) {
            return Err(EngineError::Forbidden);
        }
        let _one_at_a_time = self.asking();
        let mut also = self.also(id)?;
        also.retain(|x| x.user != a.id && matches!(self.c.users.get(x.user), Ok(Some(_))));
        let kept: BTreeSet<u32> = also.iter().flat_map(|x| x.seasons.clone()).collect();
        let next = also.first().map(|x| x.user);
        let going: BTreeSet<u32> = if r.kind == RequestKind::Movie {
            next.is_none().then_some(0).into_iter().collect()
        } else {
            let all = r.seasons.iter().map(|s| s.season);
            all.filter(|s| next.is_none() || !kept.contains(s))
                .collect()
        };
        // Written down first: when the server ends right after the delete, the service still hears of it. While the request
        // is there, nothing is called off (`still_unwanted`), and no round comes in between (`sending`).
        let call = self.call_for(&r, going)?;
        if let Some(c) = call.clone() {
            self.calls(|l| l.push(c))?;
        }
        let kept: Vec<u32> = kept.iter().copied().collect();
        if let Err(e) = self.leave_or_go(&r, next, &kept) {
            if let Some(c) = &call {
                self.calls(|l| l.retain(|x| x != c))?;
            }
            return Err(e);
        }
        if next.is_some() {
            self.save_also(id, also.get(1..).unwrap_or_default())?;
        } else {
            self.forget_also(id)?;
            self.forget_sent(id)?;
        }
        // The quota still counts it: taking back and asking again must not get round the limit.
        self.log_deleted(&r)?;
        self.emit(id);
        Ok(call.is_some())
    }

    /// The request goes, or belongs to `next` from now on, with the seasons that are `kept`.
    fn leave_or_go(&self, r: &Request, next: Option<Id>, kept: &[u32]) -> Result<()> {
        let rt = self.rt();
        if rt.busy.contains(&r.id) {
            return Err(EngineError::invalid(
                "request",
                "Die Dateien dieser Anfrage werden gerade gelöscht. Versuch es gleich noch mal.",
            ));
        }
        let done = match next {
            Some(user) => self
                .c
                .repo
                .hand_over(r.id, user, kept, r.state, self.now())?,
            None => self.c.repo.delete_if_state(r.id, r.state)?,
        };
        if done {
            Ok(())
        } else {
            // It came in the same moment.
            Err(EngineError::Forbidden)
        }
    }

    fn call_for(&self, r: &Request, seasons: BTreeSet<u32>) -> Result<Option<CallOff>> {
        let sent = self.sent(r.id)?;
        // A send that nobody answered may have been taken all the same.
        let tried = sent.as_ref().is_some_and(|s| s.wanted.is_some());
        let (Some(service), Some(title), Some(tmdb)) = (
            r.arr_service_id
                .or_else(|| sent.as_ref().and_then(|s| s.service)),
            title_id(r),
            r.tmdb_id,
        ) else {
            return Ok(None);
        };
        if seasons.is_empty() || !(tried || r.arr_id.is_some()) {
            return Ok(None);
        }
        let url = match (sent.as_ref(), self.c.arr.get(service)) {
            (Some(s), _) if !s.url.is_empty() => s.url.clone(),
            (_, Ok(svc)) => svc.url,
            (_, Err(EngineError::NotFound)) => return Ok(None),
            (_, Err(e)) => return Err(e),
        };
        Ok(Some(CallOff {
            service,
            url,
            number: r.arr_id,
            title,
            tmdb,
            film: r.kind == RequestKind::Movie,
            seasons,
            wanted: sent.and_then(|s| s.wanted),
            made: r.created_at,
            since: self.now(),
        }))
    }

    /// Reads and writes the list in one go.
    fn calls<T>(&self, f: impl FnOnce(&mut Vec<CallOff>) -> T) -> Result<T> {
        let _rt = self.rt();
        let v = self.c.settings.get(CALLS_KEY)?;
        let mut l: Vec<CallOff> = v
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let old = l.clone();
        let out = f(&mut l);
        if l.is_empty() && !old.is_empty() {
            self.c.settings.remove(CALLS_KEY)?;
        } else if l != old {
            let v = serde_json::to_value(&l).map_err(|e| EngineError::Io(e.to_string()))?;
            self.c
                .settings
                .set(CALLS_KEY, v, l.last().map_or(0, |c| c.since))?;
        }
        Ok(out)
    }

    /// What of the title a request that was taken back still has running: that is nobody's wish.
    pub(super) fn called_off(&self, film: bool, tmdb: Option<i64>) -> Result<BTreeSet<u32>> {
        self.calls(|l| {
            l.iter()
                .filter(|c| c.film == film && Some(c.tmdb) == tmdb)
                .flat_map(|c| c.seasons.clone())
                .collect()
        })
    }

    async fn call_off_soon(&self) {
        for _ in 0..LOOKS {
            match self.call_off().await {
                Ok(0) => return,
                Ok(_) => tokio::time::sleep(PAUSE).await,
                Err(e) => {
                    return tracing::warn!(error = %e, "a request taken back could not be called off");
                }
            }
        }
    }

    /// Tells the services what nobody wants any more. The answer is how much is left for the next round: a service that is away,
    /// or a search that is not over.
    pub async fn call_off(&self) -> Result<usize> {
        let now = self.now();
        let all = self
            .blocking(move |s| {
                s.calls(|l| {
                    l.retain(|c| now - c.since < CALL_FOR_MS);
                    l.clone()
                })
            })
            .await?;
        let mut left = 0;
        for c in all {
            if self.call_off_one(&c).await? {
                self.blocking(move |s| s.calls(|l| l.retain(|x| *x != c)))
                    .await?;
            } else {
                left += 1;
            }
        }
        Ok(left)
    }

    async fn call_off_one(&self, c: &CallOff) -> Result<bool> {
        let id = c.service;
        let svc = match self.blocking(move |s| s.c.arr.get(id)).await {
            Ok(s) if s.url == c.url => s,
            // Another service has that number now.
            Ok(_) | Err(EngineError::NotFound) => return Ok(true),
            Err(e) => return Err(e),
        };
        if self.blocked(svc.id) {
            return Ok(false);
        }
        let Ok(key) = self.key_of(&svc) else {
            return Ok(false);
        };
        let kind = if c.film {
            RequestKind::Movie
        } else {
            RequestKind::Tv
        };
        let turn = self.sending_title(kind, Some(c.tmdb));
        let _turn = turn.lock().await;
        // Somebody may have asked for it again.
        let look = c.clone();
        let (still, others) = self
            .blocking(move |s| s.still_unwanted(&look, kind))
            .await?;
        if still.is_empty() {
            return Ok(true);
        }
        let api = match self.client(&svc, &key) {
            Ok(api) => api,
            Err(_) => return Ok(false),
        };
        match stop(api.as_ref(), c, &still, others).await {
            Ok(done) => Ok(done),
            Err(ArrError::NotFound | ArrError::Unsupported) => Ok(true),
            Err(e) => {
                tracing::warn!(error = %e, "calling off a request failed");
                if e == ArrError::Unauthorized || matches!(e, ArrError::Network(_)) {
                    self.note_fail(svc.id, &e);
                }
                Ok(false)
            }
        }
    }

    /// The seasons no other request in the same service is for, and whether there is another one at all.
    fn still_unwanted(&self, c: &CallOff, kind: RequestKind) -> Result<(BTreeSet<u32>, bool)> {
        let mut others = self.c.repo.find_active_all(kind, c.tmdb, false)?;
        others.extend(self.c.repo.find_active_all(kind, c.tmdb, true)?);
        let is_4k = self.c.arr.get(c.service)?.is_4k;
        others.retain(|r| {
            r.arr_service_id
                .map_or(r.is_4k == is_4k, |s| s == c.service)
        });
        if c.film && !others.is_empty() {
            return Ok((BTreeSet::new(), true));
        }
        let held: BTreeSet<u32> = others
            .iter()
            .flat_map(|r| r.seasons.iter().map(|s| s.season))
            .collect();
        Ok((
            c.seasons.difference(&held).copied().collect(),
            !others.is_empty(),
        ))
    }

    /// What the service is looking for before the request goes to it. `None`: it does not say.
    pub(super) async fn wanted_before(&self, r: &Request, api: &dyn ArrApi) -> Option<Vec<u32>> {
        let title = title_id(r)?;
        let Some(number) = api.number_of(title).await.ok()? else {
            return Some(Vec::new());
        };
        let here = api.holding(number, title).await.ok()?;
        let on = |x: Option<bool>| x != Some(false);
        let mut wanted: Vec<u32> = match r.kind {
            RequestKind::Movie => on(here.watched).then_some(0).into_iter().collect(),
            RequestKind::Tv if !on(here.watched) => Vec::new(),
            RequestKind::Tv => {
                let l = here.seasons.iter().filter(|(_, x)| on(*x));
                l.filter_map(|(n, _)| *n).collect()
            }
        };
        let (film, tmdb) = (r.kind == RequestKind::Movie, r.tmdb_id);
        let off = self
            .blocking(move |s| s.called_off(film, tmdb))
            .await
            .unwrap_or_default();
        wanted.retain(|n| !off.contains(n));
        Some(wanted)
    }
}

pub(super) fn can_take_back(s: RequestState) -> bool {
    matches!(
        s,
        RequestState::Pending
            | RequestState::Approved
            | RequestState::Processing
            | RequestState::Failed
    )
}

/// True: done. False: a search is still running and could bring one more download.
async fn stop(
    api: &dyn ArrApi,
    c: &CallOff,
    still: &BTreeSet<u32>,
    others: bool,
) -> std::result::Result<bool, ArrError> {
    let number = match c.number {
        Some(n) => n,
        None => match api.number_of(c.title).await? {
            Some(n) => n,
            None => return Ok(true),
        },
    };
    let here = api.holding(number, c.title).await?;
    if here.number != Some(number) || here.title != Some(c.title) {
        return Ok(true);
    }
    // Somebody had put it there before: it goes on there. Of an older request it is only known when the title came to the service.
    let before: BTreeSet<u32> = match &c.wanted {
        Some(w) => w.iter().copied().collect(),
        None if here
            .added
            .as_deref()
            .and_then(unix_of)
            .is_some_and(|at| at >= c.made / 1000) =>
        {
            BTreeSet::new()
        }
        None => return Ok(true),
    };
    let mine: BTreeSet<u32> = still.difference(&before).copied().collect();
    if mine.is_empty() {
        return Ok(true);
    }
    let whole = !c.film
        && !others
        && here.filled == Some(0)
        && here
            .seasons
            .iter()
            .all(|(n, on)| *on == Some(false) || n.is_some_and(|n| mine.contains(&n)));
    let episodes = here.episodes.iter().flatten();
    let episodes = episodes
        .filter(|e| e.season.is_some_and(|n| mine.contains(&n)))
        .filter_map(|e| e.id)
        .collect();
    api.quiet(&Quiet::of(number, c.film, whole, &mine, episodes))
        .await?;
    drop_downloads(api, number, |d| {
        c.film || whole || d.season.is_some_and(|n| mine.contains(&n))
    })
    .await?;
    Ok(api.at_work(number).await? == AtWork::Nothing)
}

/// A download that also brings something else stays.
async fn drop_downloads(
    api: &dyn ArrApi,
    number: i64,
    mine: impl Fn(&DownloadRow) -> bool,
) -> std::result::Result<(), ArrError> {
    let rows = api.downloads().await?;
    let mut by: BTreeMap<String, Vec<&DownloadRow>> = BTreeMap::new();
    for d in &rows {
        let key = d
            .download
            .clone()
            .unwrap_or_else(|| format!("row {}", d.id));
        by.entry(key).or_default().push(d);
    }
    for l in by.values() {
        if l.iter().all(|d| d.owner == Some(number) && mine(d)) {
            api.cancel(l[0].id).await?;
        }
    }
    Ok(())
}
