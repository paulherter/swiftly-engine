//! Swiftly Wish admin side: the global auto-approve switch, approval with overrides in one call,
//! the season quota and the blocklist. Rights stay here, not in the handlers.

use std::sync::Arc;
use std::time::Duration;

use engine_domain::requests::{
    AutoApprove, BlockEntry, BlocklistRepo, RequestEvent, RequestFilter, RequestKind,
    RequestRights, RequestSeason, RequestState,
};
use engine_domain::{EngineError, Id, Result};

use super::{
    Actor, ArrOptions, Request, Requests, SEASON_LOG, WHOLE_SHOWS, arr_invalid, check_choices,
    check_season_numbers, new_id,
};

const AUTO_APPROVE_KEY: &str = "requests.auto_approve";
/// Longest title and reason of a blocklist entry.
const MAX_BLOCK_TITLE: usize = 200;
const MAX_BLOCK_REASON: usize = 300;

/// Error keys the apps translate.
pub const QUOTA_EXCEEDED: &str = "request_quota_exceeded";
pub const TITLE_BLOCKED: &str = "request_blocked";
/// The answer for a title nobody, or not this person, can ask for.
pub fn title_blocked() -> EngineError {
    EngineError::Refused {
        code: TITLE_BLOCKED,
        message: "Dieser Titel ist gesperrt und kann nicht angefragt werden.".into(),
        retry_after: None,
    }
}

/// What an admin changes while approving; `None` leaves a part as the requester chose it.
#[derive(Debug, Clone, Default)]
pub struct ApproveOverrides {
    /// The Radarr/Sonarr connection (`arr_service` id) the request goes to.
    pub server: Option<Id>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Option<Vec<i64>>,
    /// Season numbers of a show; replaces the requested ones.
    pub seasons: Option<Vec<u32>>,
    pub language_profile_id: Option<i64>,
}

impl ApproveOverrides {
    pub fn is_empty(&self) -> bool {
        self.server.is_none()
            && self.profile_id.is_none()
            && self.root_folder.is_none()
            && self.tags.is_none()
            && self.seasons.is_none()
            && self.language_profile_id.is_none()
    }
}

/// A title to block.
#[derive(Debug, Clone)]
pub struct NewBlock {
    pub kind: RequestKind,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub title: String,
    pub reason: Option<String>,
}

fn quota_error(days: i64, what: &str, free_in: Option<Duration>) -> EngineError {
    EngineError::Refused {
        code: QUOTA_EXCEEDED,
        message: format!(
            "Dein Limit für {what} ist erreicht. Es gilt für {days} Tage, danach geht es wieder."
        ),
        retry_after: free_in,
    }
}

/// What is left of the limits of a person; `None`: there is no such limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct QuotaLeft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movies: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seasons: Option<u32>,
}

impl Requests {
    // ---- global auto-approve ----

    /// The switch "Anfragen automatisch freigeben" (everything off until an admin turns it on).
    pub fn auto_approve(&self) -> Result<AutoApprove> {
        Ok(self
            .c
            .settings
            .get(AUTO_APPROVE_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    pub fn auto_approve_view(&self, a: &Actor) -> Result<AutoApprove> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.auto_approve()
    }

    pub fn set_auto_approve(&self, a: &Actor, v: AutoApprove) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let v = serde_json::to_value(v).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(AUTO_APPROVE_KEY, v, self.now())
    }

    // ---- limits ----

    /// Seasons the user asked for since `since`, including those of shows the owner deleted.
    pub(super) fn seasons_used(&self, user: Id, since: i64) -> Result<u32> {
        let kept = self.c.repo.count_seasons_since(user, since)?;
        let list: Vec<(String, i64)> = self
            .c
            .settings
            .get(&Self::log_key(user))?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let gone = list
            .iter()
            .filter(|(k, t)| k == SEASON_LOG && *t >= since)
            .count();
        Ok(kept.saturating_add(gone as u32))
    }

    /// The request limit of the kind and, for a show, the season limit (a request for n seasons
    /// costs n). Managers are exempt. Over a limit: `Refused` with `request_quota_exceeded`.
    pub(super) fn check_quota(
        &self,
        user: Id,
        rights: &RequestRights,
        kind: RequestKind,
        n_seasons: usize,
        now: i64,
    ) -> Result<()> {
        if rights.manage() {
            return Ok(());
        }
        let days = i64::from(rights.quota_days.max(1));
        let since = now - days * 86_400_000;
        let (limit, what) = match kind {
            RequestKind::Movie => (rights.quota_movies, "Filme"),
            RequestKind::Tv => (rights.quota_series, "Serien"),
        };
        if let Some(limit) = limit {
            let used = self.quota_used(user, kind, since)?;
            if used >= limit {
                let free = self.free_in(user, kind, false, since, used - limit + 1)?;
                return Err(quota_error(days, what, free));
            }
        }
        if kind == RequestKind::Tv {
            self.check_season_quota(user, rights, n_seasons, now)?;
        }
        Ok(())
    }

    /// How much this person may still ask for, by the same count as [`Self::check_quota`]. Without a limit there is nothing to say.
    pub fn quota_left(&self, a: &Actor) -> Result<QuotaLeft> {
        let rights = self.rights(a)?;
        if a.admin || rights.manage() {
            return Ok(QuotaLeft::default());
        }
        let since = self.now() - i64::from(rights.quota_days.max(1)) * 86_400_000;
        let left = |limit: Option<u32>, used: Result<u32>| match limit {
            Some(n) => used.map(|u| Some(n.saturating_sub(u))),
            None => Ok(None),
        };
        Ok(QuotaLeft {
            movies: left(
                rights.quota_movies,
                self.quota_used(a.id, RequestKind::Movie, since),
            )?,
            series: left(
                rights.quota_series,
                self.quota_used(a.id, RequestKind::Tv, since),
            )?,
            seasons: left(rights.quota_seasons, self.seasons_used(a.id, since))?,
        })
    }

    /// The season limit alone, for `n_seasons` more.
    pub(super) fn check_season_quota(
        &self,
        user: Id,
        rights: &RequestRights,
        n_seasons: usize,
        now: i64,
    ) -> Result<()> {
        let Some(max) = rights.quota_seasons.filter(|_| !rights.manage()) else {
            return Ok(());
        };
        let days = i64::from(rights.quota_days.max(1));
        let since = now - days * 86_400_000;
        let want = u32::try_from(n_seasons).unwrap_or(u32::MAX);
        let after = self.seasons_used(user, since)?.saturating_add(want);
        if after > max {
            let free = self.free_in(user, RequestKind::Tv, true, since, after - max)?;
            return Err(quota_error(days, "Staffeln", free));
        }
        Ok(())
    }

    /// How long until `need` requests (or seasons) of the window that began at `since` no longer
    /// count. `None` when waiting does not help: the limit is smaller than what is wanted.
    fn free_in(
        &self,
        user: Id,
        kind: RequestKind,
        seasons: bool,
        since: i64,
        need: u32,
    ) -> Result<Option<Duration>> {
        let name = if seasons { SEASON_LOG } else { kind.as_str() };
        let gone: Vec<(String, i64)> = self
            .c
            .settings
            .get(&Self::log_key(user))?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut times: Vec<i64> = gone
            .into_iter()
            .filter(|(k, t)| k == name && *t >= since)
            .map(|(_, t)| t)
            .collect();
        let mut offset = 0;
        loop {
            // Newest first: the window ends with the first older one.
            let page = self.c.repo.list(&RequestFilter {
                user: Some(user),
                limit: 200,
                offset,
                ..RequestFilter::default()
            })?;
            let last = page.len() < 200 || page.last().is_some_and(|r| r.created_at < since);
            for r in page {
                if r.kind == kind && r.created_at >= since && r.state != RequestState::Declined {
                    let n = if seasons { r.seasons.len() } else { 1 };
                    times.extend(std::iter::repeat_n(r.created_at, n));
                }
            }
            if last {
                break;
            }
            offset += 200;
        }
        times.sort_unstable();
        let nth = (need as usize).saturating_sub(1);
        Ok(times
            .get(nth)
            .map(|t| Duration::from_millis((t - since + 1).unsigned_abs())))
    }

    // ---- seasons ----

    /// Season numbers of a show looked up against its real TMDB season list.
    pub(super) async fn resolve_seasons(
        &self,
        r: &Request,
        want: Vec<u32>,
    ) -> Result<Vec<(u32, u32)>> {
        if r.kind != RequestKind::Tv {
            return Err(EngineError::invalid("seasons", "only a show has seasons"));
        }
        let tmdb = r.tmdb_id.ok_or(EngineError::NotFound)?;
        let d = self.title(RequestKind::Tv, tmdb).await?;
        let mut out = Vec::new();
        for n in want {
            let s = d
                .seasons
                .iter()
                .chain(d.specials.as_ref())
                .find(|s| s.number == n)
                .ok_or_else(|| EngineError::invalid("seasons", "a season does not exist"))?;
            out.push((s.number, s.episodes));
        }
        Ok(out)
    }

    /// The new pending seasons of `r`, refused when empty, doubled or taken by another request.
    pub(super) fn checked_seasons(
        &self,
        r: &Request,
        seasons: Vec<(u32, u32)>,
    ) -> Result<Vec<RequestSeason>> {
        if r.kind != RequestKind::Tv || seasons.is_empty() {
            return Err(EngineError::invalid(
                "seasons",
                "choose at least one season",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        if !seasons.iter().all(|(s, _)| seen.insert(*s)) {
            return Err(EngineError::invalid("seasons", "a season twice"));
        }
        check_season_numbers(seasons.iter().map(|(s, _)| *s))?;
        // Same rule as `create`: a season somebody else already asked for is not asked twice.
        if let Some(tmdb) = r.tmdb_id
            && self
                .active(r.kind, tmdb, r.is_4k)?
                .iter()
                .filter(|other| other.id != r.id)
                .any(|other| {
                    seasons
                        .iter()
                        .any(|(s, _)| other.seasons.iter().any(|o| o.season == *s))
                })
        {
            return Err(EngineError::invalid(
                "seasons",
                "a season is already requested",
            ));
        }
        Ok(seasons
            .into_iter()
            .map(|(season, episodes)| RequestSeason {
                season,
                state: RequestState::Pending,
                episodes,
            })
            .collect())
    }

    // ---- approve with overrides ----

    /// Approves a pending request and applies the admin's choices in the same step. Server,
    /// profile, folder, tags and language profile are checked against that server's live lists
    /// (nothing is saved on a mismatch). The caller sends it on with `send_soon`.
    pub async fn approve_with(&self, a: &Actor, id: Id, o: ApproveOverrides) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        if o.is_empty() {
            return self.approve(a, id);
        }
        if r.state != RequestState::Pending {
            return Err(EngineError::invalid(
                "state",
                "only a pending request can be approved with changes",
            ));
        }
        check_choices(o.root_folder.as_deref(), o.tags.as_deref().unwrap_or(&[]))?;
        let svc = match o.server {
            Some(sid) => {
                let s = self.c.arr.get(sid).map_err(|e| match e {
                    EngineError::NotFound => {
                        EngineError::invalid("server", "Diesen Server gibt es nicht.")
                    }
                    e => e,
                })?;
                if s.kind.request_kind() != r.kind || s.is_4k != r.is_4k {
                    return Err(EngineError::invalid(
                        "server",
                        "Dieser Server passt nicht zu dieser Anfrage.",
                    ));
                }
                Some(s)
            }
            None => self.pick_service(&r)?,
        };
        if o.profile_id.is_some()
            || o.root_folder.is_some()
            || o.tags.is_some()
            || o.language_profile_id.is_some()
        {
            let svc = svc.as_ref().ok_or_else(|| {
                EngineError::invalid("server", "Es ist kein Radarr oder Sonarr verbunden.")
            })?;
            let key = self.key_of(svc)?;
            let api = self.client(svc, &key).map_err(arr_invalid)?;
            if let Some(p) = o.profile_id
                && !api
                    .profiles()
                    .await
                    .map_err(arr_invalid)?
                    .iter()
                    .any(|x| x.id == p)
            {
                return Err(EngineError::invalid(
                    "profile",
                    "Das gewählte Qualitätsprofil gibt es nicht.",
                ));
            }
            if let Some(f) = &o.root_folder
                && !api
                    .root_folders()
                    .await
                    .map_err(arr_invalid)?
                    .iter()
                    .any(|x| x.path == *f)
            {
                return Err(EngineError::invalid(
                    "root",
                    "Der gewählte Ordner ist kein Stammordner dieses Dienstes.",
                ));
            }
            if let Some(tags) = &o.tags
                && !tags.is_empty()
            {
                let known = api.tags().await.map_err(arr_invalid)?;
                if tags.iter().any(|t| !known.iter().any(|k| k.id == *t)) {
                    return Err(EngineError::invalid(
                        "tags",
                        "Ein gewählter Tag existiert nicht.",
                    ));
                }
            }
            if let Some(l) = o.language_profile_id
                && (r.kind != RequestKind::Tv
                    || !api
                        .language_profiles()
                        .await
                        .map_err(arr_invalid)?
                        .iter()
                        .any(|x| x.id == l))
            {
                return Err(EngineError::invalid(
                    "languageProfile",
                    "Das gewählte Sprachprofil gibt es nicht.",
                ));
            }
        }
        if let Some(want) = o.seasons {
            // Whole shows only: the choice may name what was asked for, not less and not more.
            let same =
                want.len() == r.seasons.len() && r.seasons.iter().all(|s| want.contains(&s.season));
            if !same && !self.request_options()?.partial_seasons {
                return Err(EngineError::invalid("seasons", WHOLE_SHOWS));
            }
            let numbers = self.resolve_seasons(&r, want).await?;
            r.seasons = self.checked_seasons(&r, numbers)?;
        }
        if let Some(s) = &svc
            && o.server.is_some()
        {
            r.arr_service_id = Some(s.id);
        }
        if let Some(p) = o.profile_id {
            r.profile_id = Some(p);
        }
        if let Some(f) = o.root_folder {
            r.root_folder = Some(f);
        }
        if let Some(t) = o.tags {
            r.tags = t;
        }
        if let Some(l) = o.language_profile_id {
            r.language_profile_id = Some(l);
        }
        let was = r.state;
        self.apply(&mut r, &RequestEvent::Approve)?;
        r.approved_by = Some(a.id);
        r.error = None;
        self.evaluate_one(&mut r)?;
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    // ---- blocklist ----

    /// Gives the service its blocklist storage (without it nothing is blocked).
    #[must_use]
    pub fn with_blocklist(mut self, repo: Arc<dyn BlocklistRepo>) -> Self {
        self.blocklist = Some(repo);
        self
    }

    fn block_repo(&self) -> Result<&Arc<dyn BlocklistRepo>> {
        self.blocklist.as_ref().ok_or(EngineError::NotFound)
    }

    /// A blocked title is refused with `request_blocked`.
    pub(super) fn check_not_blocked(
        &self,
        kind: RequestKind,
        tmdb: Option<i64>,
        tvdb: Option<i64>,
    ) -> Result<()> {
        let Some(repo) = &self.blocklist else {
            return Ok(());
        };
        if repo.find(kind, tmdb, tvdb)?.is_some() {
            return Err(title_blocked());
        }
        Ok(())
    }

    /// The titles nobody can ask for, for the lists that offer some. An entry with only a TVDB id is
    /// not among them: the lists carry TMDB ids.
    pub(super) fn blocked_titles(&self) -> Result<super::HashSet<(RequestKind, i64)>> {
        let Some(repo) = &self.blocklist else {
            return Ok(super::HashSet::new());
        };
        let all = repo.list()?;
        Ok(all
            .into_iter()
            .filter_map(|e| Some((e.kind, e.tmdb_id?)))
            .collect())
    }

    pub fn blocklist(&self, a: &Actor) -> Result<Vec<BlockEntry>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.block_repo()?.list()
    }

    /// Blocks a title. Blocking it twice returns the first entry.
    pub fn block_add(&self, a: &Actor, n: NewBlock) -> Result<BlockEntry> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let repo = self.block_repo()?;
        if n.tmdb_id.is_none_or(|i| i <= 0) && n.tvdb_id.is_none_or(|i| i <= 0) {
            return Err(EngineError::invalid("tmdbId", "give a TMDB or TVDB id"));
        }
        let title = n.title.trim();
        if title.is_empty() || title.chars().count() > MAX_BLOCK_TITLE {
            return Err(EngineError::invalid("title", "use 1 to 200 characters"));
        }
        // Like a decline reason: longer text is cut, not refused.
        let reason = n
            .reason
            .map(|t| t.trim().chars().take(MAX_BLOCK_REASON).collect::<String>())
            .filter(|t| !t.is_empty());
        let e = BlockEntry {
            id: new_id(),
            kind: n.kind,
            tmdb_id: n.tmdb_id.filter(|i| *i > 0),
            tvdb_id: n.tvdb_id.filter(|i| *i > 0),
            title: title.to_owned(),
            reason,
            created_by: a.id,
            created_at: self.now(),
        };
        Ok(repo.insert(&e)?.unwrap_or(e))
    }

    /// Blocks the title of a declined request.
    pub fn block_from_request(
        &self,
        a: &Actor,
        request: Id,
        reason: Option<String>,
    ) -> Result<BlockEntry> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let r = self.c.repo.get(request)?;
        if r.state != RequestState::Declined {
            return Err(EngineError::invalid(
                "state",
                "only a declined request can be blocked",
            ));
        }
        self.block_add(
            a,
            NewBlock {
                kind: r.kind,
                tmdb_id: r.tmdb_id,
                tvdb_id: r.tvdb_id,
                title: r.title,
                reason,
            },
        )
    }

    pub fn block_remove(&self, a: &Actor, id: Id) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.block_repo()?.delete(id)
    }

    /// What a manager picks from when approving or editing: every connection with its live
    /// profiles, folders, tags and language profiles. Read only, never an address or a key.
    pub async fn arr_options(&self, a: &Actor) -> Result<Vec<ArrOptions>> {
        if !self.rights(a)?.manage() {
            return Err(EngineError::Forbidden);
        }
        let mut out = Vec::new();
        for s in self.c.arr.list()? {
            let mut o = ArrOptions {
                id: s.id.to_string(),
                kind: s.kind,
                name: s.name.clone(),
                is_4k: s.is_4k,
                is_default: s.is_default,
                reachable: false,
                profiles: Vec::new(),
                root_folders: Vec::new(),
                tags: Vec::new(),
                language_profiles: Vec::new(),
                target: false,
                standard_profile_id: None,
                standard_root_folder: None,
                standard_language_profile_id: None,
            };
            if let Ok(key) = self.key_of(&s)
                && !self.blocked(s.id)
                && let Ok(p) = self.probe_with(&s, &key).await
            {
                o.reachable = true;
                o.profiles = p.profiles;
                o.root_folders = p.root_folders;
                o.tags = p.tags;
                o.language_profiles = p.language_profiles;
            }
            out.push(o);
        }
        Ok(out)
    }
}
