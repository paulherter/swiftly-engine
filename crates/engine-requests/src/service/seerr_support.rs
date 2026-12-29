//! What the Seerr-compatible routes need from the request service: raw TMDB answers (checked path,
//! cached, counted against the user's minute), the status of a title, quota, and the Arr choices.

use serde_json::Value;

use super::*;

/// Library and request state of one title; the base of Seerr's `mediaInfo`.
#[derive(Debug, Clone)]
pub struct TitleStatus {
    pub in_library: bool,
    pub seasons_have: Vec<SeasonHaveView>,
    /// Every request that still counts, newest first (a show can have one per season).
    pub requests: Vec<Request>,
}

/// Quota counters of one user.
#[derive(Debug, Clone, Copy)]
pub struct QuotaView {
    pub movie_limit: Option<u32>,
    pub movie_used: u32,
    pub tv_limit: Option<u32>,
    pub tv_used: u32,
    pub days: u32,
}

const GENRE_MAX: usize = 30;

/// Only these TMDB reads may be asked for, in plain `[a-z0-9_]` segments.
fn valid_path(p: &str) -> bool {
    p.len() <= 100
        && p.split('/')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        && matches!(
            p.split('/').next(),
            Some(
                "search"
                    | "trending"
                    | "discover"
                    | "movie"
                    | "tv"
                    | "person"
                    | "collection"
                    | "genre"
            )
        )
}

fn valid_query(q: &[(String, String)]) -> bool {
    q.len() <= 8
        && q.iter().all(|(k, v)| {
            !k.is_empty()
                && k.len() <= 40
                && k.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
                && k != "language"
                && k != "api_key"
                && v.chars().count() <= 200
                && !v.chars().any(char::is_control)
        })
}

impl Requests {
    /// One TMDB read: a fresh copy from the cache, else one call (equal calls at the same time
    /// share it), counted against the shared TMDB budget; a stale copy answers when TMDB fails
    /// or the budget is used up.
    pub(super) async fn raw_cached(&self, path: &str, query: &[(String, String)]) -> Result<Value> {
        if !valid_path(path) || !valid_query(query) {
            return Err(EngineError::invalid("path", "not allowed"));
        }
        let mut sorted = query.to_vec();
        sorted.sort();
        let language = self.source()?.language();
        let key = format!("{language}:{path}?{sorted:?}");
        if let Some(v) = self.raw_fresh(&key) {
            return Ok(v);
        }
        // Equal calls at the same time wait for one; the entry goes away with the guard, also
        // when the caller gives up. Past the bound a call just goes on alone.
        let gate = {
            let mut rt = self.rt();
            if rt.tmdb.inflight.len() >= CACHE_MAX && !rt.tmdb.inflight.contains_key(&key) {
                None
            } else {
                Some(Arc::clone(rt.tmdb.inflight.entry(key.clone()).or_default()))
            }
        };
        let Some(gate) = gate else {
            return self.raw_fetch(path, &sorted, key).await;
        };
        let _entry = rows::InflightEntry::new(Arc::clone(&self.rt), key.clone(), Arc::clone(&gate));
        let _turn = gate.lock().await;
        match self.raw_fresh(&key) {
            Some(v) => Ok(v),
            None => self.raw_fetch(path, &sorted, key).await,
        }
    }

    /// One TMDB read for a Seerr route.
    pub async fn tmdb_raw(
        &self,
        a: &Actor,
        path: &str,
        query: &[(String, String)],
    ) -> Result<Value> {
        self.need_request(a)?;
        self.throttle(a)?;
        self.raw_cached(path, query).await
    }

    /// The genre list with one backdrop per genre (a single call against the user's minute).
    pub async fn genre_slider(&self, a: &Actor, kind: RequestKind) -> Result<Value> {
        self.need_request(a)?;
        self.throttle(a)?;
        let k = kind.as_str();
        let list = self.raw_cached(&format!("genre/{k}/list"), &[]).await?;
        let mut out = Vec::new();
        for g in list
            .get("genres")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .take(GENRE_MAX)
        {
            let (Some(id), Some(name)) = (g.get("id").and_then(Value::as_i64), g.get("name"))
            else {
                continue;
            };
            let found = self
                .raw_cached(
                    &format!("discover/{k}"),
                    &[("with_genres".to_owned(), id.to_string())],
                )
                .await
                .ok();
            let backdrops: Vec<Value> = found
                .as_ref()
                .and_then(|f| f.get("results"))
                .and_then(Value::as_array)
                .map(|r| {
                    r.iter()
                        .filter_map(|x| x.get("backdrop_path").filter(|b| b.is_string()).cloned())
                        .take(4)
                        .collect()
                })
                .unwrap_or_default();
            out.push(serde_json::json!({"id": id, "name": name, "backdrops": backdrops}));
        }
        Ok(Value::Array(out))
    }

    /// Library and request state of a title; no network.
    pub fn title_status(&self, kind: RequestKind, tmdb: i64) -> Result<TitleStatus> {
        let (in_library, have) = match kind {
            RequestKind::Movie => (self.c.avail.movie_in_library(tmdb)?, Vec::new()),
            RequestKind::Tv => {
                let s = self.c.avail.series_seasons(Some(tmdb), None)?;
                let have: Vec<SeasonHaveView> = s
                    .unwrap_or_default()
                    .into_iter()
                    .map(|h| SeasonHaveView {
                        season: h.season,
                        episodes: h.episodes,
                    })
                    .collect();
                (!have.is_empty(), have)
            }
        };
        Ok(TitleStatus {
            in_library,
            seasons_have: have,
            requests: self.active(kind, tmdb, false)?,
        })
    }

    /// Whether the user may see this request (owner or manager).
    pub fn can_see(&self, a: &Actor, r: &Request) -> bool {
        r.user_id == a.id || self.rights(a).is_ok_and(|x| x.view_all())
    }

    /// The rights of any user (admin accounts get the admin rights). Managers and the user only.
    pub fn rights_for(&self, a: &Actor, user: Id) -> Result<RequestRights> {
        if user == a.id {
            return self.rights(a);
        }
        if !self.rights(a)?.manage() {
            return Err(EngineError::Forbidden);
        }
        let u = self.c.users.get(user)?.ok_or(EngineError::NotFound)?;
        if u.policy.is_administrator {
            Ok(RequestRights::admin())
        } else {
            self.rights_of(user)
        }
    }

    pub fn quota(&self, a: &Actor, user: Id) -> Result<QuotaView> {
        let r = self.rights_for(a, user)?;
        let since = self.now() - i64::from(r.quota_days) * 86_400_000;
        // Seerr counts the TV quota in seasons (what the Seerr move writes into `quota_seasons`); a
        // person with only a series-per-period limit keeps counting shows.
        let (tv_limit, tv_used) = if r.quota_seasons.is_some() {
            (r.quota_seasons, self.seasons_used(user, since)?)
        } else {
            (
                r.quota_series,
                self.quota_used(user, RequestKind::Tv, since)?,
            )
        };
        Ok(QuotaView {
            movie_limit: r.quota_movies,
            movie_used: self.quota_used(user, RequestKind::Movie, since)?,
            tv_limit,
            tv_used,
            days: r.quota_days,
        })
    }

    /// Name and admin flag of a user, for the rows.
    pub fn user_brief(&self, id: Id) -> Option<(String, bool)> {
        let u = self.c.users.get(id).ok().flatten()?;
        Some((u.name, u.policy.is_administrator))
    }

    /// Every user's id, for turning Seerr's numbers back into ids (managers only).
    pub fn user_ids(&self, a: &Actor) -> Result<Vec<Id>> {
        if !self.rights(a)?.manage() {
            return Err(EngineError::Forbidden);
        }
        Ok(self.c.users.list()?.into_iter().map(|u| u.id).collect())
    }

    /// The connected Radarr/Sonarr servers of a kind, for those who may choose (advanced right).
    pub fn arr_choices(&self, a: &Actor, kind: ArrKind) -> Result<Vec<ArrService>> {
        if !self.rights(a)?.advanced() {
            return Err(EngineError::Forbidden);
        }
        Ok(self
            .c
            .arr
            .list()?
            .into_iter()
            .filter(|s| s.kind == kind)
            .collect())
    }

    /// Profiles, folders and tags of one server, for those who may choose.
    pub async fn arr_choice_detail(&self, a: &Actor, id: Id) -> Result<(ArrService, ArrProbe)> {
        if !self.rights(a)?.advanced() {
            return Err(EngineError::Forbidden);
        }
        let svc = self.c.arr.get(id)?;
        let key = self.key_of(&svc)?;
        let p = self.probe_with(&svc, &key).await?;
        Ok((svc, p))
    }

    /// Whether a server of this kind and quality is connected (public settings).
    pub fn has_arr(&self, kind: ArrKind, is_4k: bool) -> bool {
        self.c
            .arr
            .list()
            .is_ok_and(|l| l.iter().any(|s| s.kind == kind && s.is_4k == is_4k))
    }

    /// Whether a server for this kind is connected, HD or 4K. Without one a request is kept and
    /// waits (as in Seerr) until there is one.
    pub fn has_service(&self, kind: RequestKind) -> bool {
        self.c
            .arr
            .list()
            .is_ok_and(|l| l.iter().any(|s| s.kind.request_kind() == kind))
    }

    /// Whether titles can be looked up at all: the server started with a TMDB key. An outage of
    /// TMDB does not change it.
    pub fn can_search(&self) -> bool {
        self.c.discover.is_some()
    }

    /// Whether any Radarr or Sonarr is configured (the built-in requests can send somewhere).
    pub fn has_any_arr(&self) -> bool {
        self.c.arr.list().is_ok_and(|l| !l.is_empty())
    }

    /// Admin: removes the active requests of a title (the library files stay).
    pub fn delete_title_requests(&self, a: &Actor, kind: RequestKind, tmdb: i64) -> Result<usize> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let mut n = 0;
        for is_4k in [false, true] {
            while n < 50
                && let Some(r) = self.c.repo.find_active(kind, tmdb, is_4k)?
            {
                self.c.repo.delete(r.id)?;
                self.emit(r.id);
                n += 1;
            }
        }
        Ok(n)
    }
}
