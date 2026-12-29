//! Seerr parity for removing media: an admin deletes a request together with its files (a show can drop single seasons), and the
//! optional rule "Nach dem Ansehen löschen" does it once every person who asked for a title has watched it to the end since then.
//! Which files go, and whether any do, is decided in `file_delete` alone. The rule never touches a title nobody requested here,
//! never a title somebody keeps as a favourite, and takes a title only when every file of it was watched.

use std::collections::BTreeSet;
use std::sync::Arc;

use engine_domain::requests::{CleanupRepo, CleanupRules, Request, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result};
use serde::Serialize;

use super::file_delete::{Done, refuse};
use super::{Actor, Requests};

const RULES_KEY: &str = "requests.cleanup";
const LAST_RUN_KEY: &str = "requests.cleanup_last";
const DAY_MS: i64 = 86_400_000;
/// The job runs once in this span.
const RUN_EVERY_MS: i64 = 20 * 3_600_000;

/// A title the next cleanup run deletes (or would delete): the dry list "Wird bald gelöscht".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupDue {
    /// Every request that goes with the title.
    pub request_ids: Vec<String>,
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    /// When the last requester finished it (Unix ms).
    pub finished_at: i64,
    /// When the rule deletes it (Unix ms); in the past means with the next run.
    pub delete_at: i64,
}

/// What one run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CleanupRun {
    pub deleted: usize,
    pub failed: usize,
}

/// What came of a delete with files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Removed {
    /// Radarr or Sonarr deleted files. `false`: no file was touched.
    pub files: bool,
    /// Files of what should go that stay: somebody else's, there before the request, or not proven to have come through it.
    pub kept: usize,
    /// The request itself is gone; `false`: it only lost seasons.
    pub request: bool,
}

struct Group {
    members: Vec<Request>,
    finished_at: i64,
    delete_at: i64,
}

impl Requests {
    /// Gives the service the library side of the cleanup (without it the calls are `NotFound`).
    #[must_use]
    pub fn with_cleanup(mut self, repo: Arc<dyn CleanupRepo>) -> Self {
        self.cleanup = Some(repo);
        self
    }

    pub(super) fn cleanup_repo(&self) -> Result<&Arc<dyn CleanupRepo>> {
        self.cleanup.as_ref().ok_or(EngineError::NotFound)
    }

    pub fn cleanup_rules(&self) -> Result<CleanupRules> {
        Ok(self
            .c
            .settings
            .get(RULES_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    pub fn cleanup_rules_view(&self, a: &Actor) -> Result<CleanupRules> {
        if !self.released.after_watching {
            return Err(EngineError::NotFound);
        }
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.cleanup_rules()
    }

    pub fn set_cleanup_rules(&self, a: &Actor, rules: CleanupRules) -> Result<CleanupRules> {
        if !self.released.after_watching {
            return Err(EngineError::NotFound);
        }
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if !rules.valid() {
            return Err(EngineError::invalid("days", "between 1 and 3650 days"));
        }
        let v = serde_json::to_value(rules).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(RULES_KEY, v, self.now())?;
        Ok(rules)
    }

    // ---- delete with files ----

    /// An admin removes a request together with its media. `seasons` (shows only) drops just
    /// those seasons: their files go and the request keeps the rest. Of a request that was never
    /// sent only the request goes: what the library has of the title came from somebody else. The same when another request
    /// holds the files.
    pub async fn delete_with_files(
        &self,
        a: &Actor,
        id: Id,
        seasons: Option<Vec<u32>>,
    ) -> Result<Removed> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if !self.released.with_files {
            return refuse("Dateien löschen ist in dieser Version noch nicht freigegeben.");
        }
        self.cleanup_repo()?;
        // A send of this title under way, or another delete, ends first: only then is it known what there is to delete.
        let turn = self.sending(&self.c.repo.get(id)?);
        let _turn = turn.lock().await;
        let r = self.c.repo.get(id)?;
        let mut seasons = seasons.unwrap_or_default();
        seasons.sort_unstable();
        seasons.dedup();
        if !seasons.is_empty() {
            if r.kind != RequestKind::Tv {
                return Err(EngineError::invalid("seasons", "only shows have seasons"));
            }
            if seasons
                .iter()
                .any(|n| !r.seasons.iter().any(|s| s.season == *n))
            {
                return Err(EngineError::invalid(
                    "seasons",
                    "the request does not hold this season",
                ));
            }
        }
        self.remove_media(r, &seasons, &[], None).await
    }

    /// The shared removal. Without seasons (or with all of them) the whole request goes. `together`: requests that go in the same
    /// run and hold nothing against it; `seen`: see `file_delete::Facts`. The caller holds the title (`sending`) and has read the
    /// request since.
    async fn remove_media(
        &self,
        r: Request,
        seasons: &[u32],
        together: &[Id],
        seen: Option<&BTreeSet<Id>>,
    ) -> Result<Removed> {
        let partial = !seasons.is_empty() && !r.seasons.iter().all(|s| seasons.contains(&s.season));
        let done = if r.arr_id.is_some() {
            let scope = if partial { seasons } else { &[] };
            self.delete_files(r.id, together, scope, seen).await?
        } else {
            Done::default()
        };
        if partial {
            // Scans and polls went on meanwhile.
            let mut r = self.c.repo.get(r.id)?;
            r.seasons.retain(|s| !seasons.contains(&s.season));
            r.updated_at = self.now();
            self.evaluate_one(&mut r)?;
            self.c.repo.update(&r)?;
        } else {
            match self.c.repo.delete(r.id) {
                Ok(()) | Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
            self.forget_sent(r.id)?;
        }
        self.emit(r.id);
        Ok(Removed {
            files: done.gone > 0,
            kept: done.stay,
            request: !partial,
        })
    }

    // ---- the rule ----

    /// Every title the rule would delete once its time is up. Reads only.
    fn cleanup_groups(&self) -> Result<Vec<Group>> {
        let rules = self.cleanup_rules()?;
        if !rules.movie.enabled && !rules.tv.enabled {
            return Ok(Vec::new());
        }
        let mut seen: Vec<(RequestKind, i64, bool)> = Vec::new();
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self.c.repo.list(&engine_domain::requests::RequestFilter {
                state: Some(RequestState::Available),
                limit: 200,
                offset,
                ..Default::default()
            })?;
            let n = page.len();
            for r in page {
                let Some(tmdb) = r.tmdb_id else { continue };
                let key = (r.kind, tmdb, r.is_4k);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                out.extend(self.cleanup_group(&r, tmdb, rules)?);
            }
            if n < 200 {
                break;
            }
            offset += 200;
        }
        out.sort_by_key(|g| g.delete_at);
        Ok(out)
    }

    /// The title of `r` with all its requests, if the rule would delete it.
    fn cleanup_group(&self, r: &Request, tmdb: i64, rules: CleanupRules) -> Result<Option<Group>> {
        let rule = rules.of(r.kind);
        if !rule.enabled {
            return Ok(None);
        }
        let repo = self.cleanup_repo()?;
        let members = self.c.repo.find_active_all(r.kind, tmdb, r.is_4k)?;
        // Somebody still waits for it, or the service behind a request is unknown.
        if members.is_empty()
            || members
                .iter()
                .any(|m| m.state != RequestState::Available || m.arr_id.is_none())
        {
            return Ok(None);
        }
        // Every requester must have played what they asked for (their own seasons) to the end, after they asked.
        let mut seasons: Vec<u32> = Vec::new();
        let mut finished_at = 0;
        for m in &members {
            let mine: Vec<u32> = m.seasons.iter().map(|s| s.season).collect();
            seasons.extend(&mine);
            // Only what can have come through the request: nothing the service or the library had before.
            let Some(had) = self.sent(m.id)?.and_then(|n| n.parts) else {
                return Ok(None);
            };
            let had = match m.kind {
                RequestKind::Movie => !had.is_empty(),
                RequestKind::Tv => mine.is_empty() || had.iter().any(|(n, _)| mine.contains(n)),
            };
            let facts = repo.facts(r.kind, tmdb, r.tvdb_id, &mine, m.created_at)?;
            let Some(facts) = facts.filter(|f| !had && !f.older) else {
                return Ok(None);
            };
            match facts.finished.iter().find(|(u, _)| *u == m.user_id) {
                Some((_, at)) if !facts.favourite => finished_at = finished_at.max(*at),
                _ => return Ok(None),
            }
        }
        seasons.sort_unstable();
        seasons.dedup();
        // Anybody's favourite protects all of it.
        if repo
            .facts(r.kind, tmdb, r.tvdb_id, &seasons, 0)?
            .is_none_or(|f| f.favourite)
        {
            return Ok(None);
        }
        Ok(Some(Group {
            members,
            finished_at,
            delete_at: finished_at.saturating_add(i64::from(rule.days) * DAY_MS),
        }))
    }

    /// The files of the library that every member who asked for their season (or the film) has played to the end since.
    fn seen_by_all(&self, members: &[Request]) -> Result<BTreeSet<Id>> {
        let repo = self.cleanup_repo()?;
        let Some((first, tmdb)) = members.first().and_then(|m| Some((m, m.tmdb_id?))) else {
            return Ok(BTreeSet::new());
        };
        let files = repo.library_files(first.kind, tmdb, first.tvdb_id)?;
        let ids: Vec<Id> = files.iter().map(|f| f.id).collect();
        let mut asked: BTreeSet<Id> = BTreeSet::new();
        let mut unseen: BTreeSet<Id> = BTreeSet::new();
        for m in members {
            let seen = repo.watched(&ids, m.user_id, m.created_at)?;
            for f in &files {
                let wants = m.kind == RequestKind::Movie
                    || m.seasons.iter().any(|s| Some(s.season) == f.season);
                if wants {
                    asked.insert(f.id);
                    if !seen.contains(&f.id) {
                        unseen.insert(f.id);
                    }
                }
            }
        }
        Ok(asked.difference(&unseen).copied().collect())
    }

    /// The dry list for admins: what the rule deletes and when. Writes nothing.
    pub fn cleanup_due(&self, a: &Actor) -> Result<Vec<CleanupDue>> {
        if !self.released.after_watching {
            return Err(EngineError::NotFound);
        }
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        Ok(self
            .cleanup_groups()?
            .into_iter()
            .filter_map(|g| {
                let first = g.members.first()?;
                Some(CleanupDue {
                    request_ids: g.members.iter().map(|m| m.id.to_string()).collect(),
                    kind: first.kind,
                    tmdb_id: first.tmdb_id?,
                    title: first.title.clone(),
                    year: first.year,
                    poster: first.poster.clone(),
                    finished_at: g.finished_at,
                    delete_at: g.delete_at,
                })
            })
            .collect())
    }

    /// Deletes every title of the dry list whose time is up. A title that fails is counted and
    /// stays; the next run tries again.
    pub async fn run_cleanup(&self) -> Result<CleanupRun> {
        if !self.released.after_watching {
            return Ok(CleanupRun::default());
        }
        let now = self.now();
        let mut run = CleanupRun::default();
        for g in self.cleanup_groups()? {
            let Some(first) = g.members.first().filter(|_| g.delete_at <= now) else {
                continue;
            };
            let turn = self.sending(first);
            let _turn = turn.lock().await;
            // The titles before took their time: a new request or a favourite since then counts.
            let again = match first.tmdb_id {
                Some(tmdb) => self.cleanup_group(first, tmdb, self.cleanup_rules()?)?,
                None => None,
            };
            let Some(g) = again.filter(|g| g.delete_at <= now) else {
                continue;
            };
            let mut ok = true;
            let all: Vec<Id> = g.members.iter().map(|m| m.id).collect();
            let seen = self.seen_by_all(&g.members)?;
            for m in g.members {
                let title = m.title.clone();
                if let Err(e) = self.remove_media(m, &[], &all, Some(&seen)).await {
                    tracing::warn!(error = %e, %title, "cleanup could not delete a title");
                    ok = false;
                    break;
                }
            }
            if ok {
                run.deleted += 1;
            } else {
                run.failed += 1;
            }
        }
        Ok(run)
    }

    /// Called often; runs the cleanup at most once a day, and only while a rule is on.
    pub async fn cleanup_tick(&self) -> Result<Option<CleanupRun>> {
        if self.cleanup.is_none() || !self.released.after_watching {
            return Ok(None);
        }
        let rules = self.cleanup_rules()?;
        if !rules.movie.enabled && !rules.tv.enabled {
            return Ok(None);
        }
        let now = self.now();
        let last = self
            .c
            .settings
            .get(LAST_RUN_KEY)?
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        if last > now {
            // Noted while the clock ran ahead: the next round is a day from now.
            let v = serde_json::json!(now);
            self.c.settings.set(LAST_RUN_KEY, v, now)?;
            return Ok(None);
        }
        if now - last < RUN_EVERY_MS {
            return Ok(None);
        }
        self.c
            .settings
            .set(LAST_RUN_KEY, serde_json::json!(now), now)?;
        self.run_cleanup().await.map(Some)
    }
}
