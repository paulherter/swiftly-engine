//! The age limit on what a person asked for or kept before the limit came. Only showing changes:
//! nothing is deleted, and without the limit everything is there again. The lists never wait for
//! TMDB: a rating the server does not know counts as "no rating". Stored ratings are read again behind
//! the answer once a day, when somebody with a limit comes across them (`allowed_flags`).

use std::sync::{Arc, Mutex};

use engine_domain::requests::{RequestKind, TitleRatingRepo};
use engine_domain::{ItemKind, Policy, Result};

use super::{Actor, EngineError, Request, RequestFilter, Requests, Runtime, WatchView, rows};

/// Requests read at once while the ones above the limit are left out.
const PAGE: u32 = 200;
/// A stored rating is read again after this long (and once after a start: the store keeps no time).
const RENEW_MS: i64 = 86_400_000;
/// TMDB named no rating, or could not be asked: the next try after this long.
const RETRY_MS: i64 = 3_600_000;
/// Most ratings renewed behind one answer, one after the other, and most times remembered.
const RENEW_AT_ONCE: usize = 10;
const RATED_MAX: usize = 10_000;

/// May a person with this policy see an outside title with this rating?
pub(super) fn within(policy: &Policy, kind: RequestKind, rating: Option<&str>) -> bool {
    let item = match kind {
        RequestKind::Movie => ItemKind::Movie,
        RequestKind::Tv => ItemKind::Series,
    };
    policy.allows_external_title(item, rating)
}

/// The call that names the rating of a title.
fn rating_call(kind: RequestKind, id: i64) -> rows::Call {
    let extra = match kind {
        RequestKind::Movie => "release_dates",
        RequestKind::Tv => "content_ratings",
    };
    rows::Call::Raw(
        format!("{}/{id}", kind.as_str()),
        vec![("append_to_response".to_owned(), extra.to_owned())],
    )
}

/// Lets the next renewal start when this one ends, however it ends.
struct Renewing(Arc<Mutex<Runtime>>);

impl Drop for Renewing {
    fn drop(&mut self) {
        let mut rt = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rt.tmdb.renewing_ratings = false;
    }
}

impl Requests {
    /// Gives the service its store of known age ratings (without it none is known).
    #[must_use]
    pub fn with_ratings(mut self, repo: Arc<dyn TitleRatingRepo>) -> Self {
        self.ratings = Some(repo);
        self
    }

    /// Keeps a rating TMDB named; a title without one stays unknown.
    pub(super) fn learn_rating(&self, kind: RequestKind, tmdb_id: i64, rating: Option<&str>) {
        let (Some(repo), Some(rating)) = (&self.ratings, rating) else {
            return;
        };
        self.rated_until(kind, tmdb_id, RENEW_MS);
        if matches!(repo.rating(kind, tmdb_id), Ok(Some(have)) if have == rating) {
            return;
        }
        if let Err(e) = repo.set_rating(kind, tmdb_id, rating) {
            tracing::warn!(error = %e, "an age rating was not kept");
        }
    }

    fn known_rating(&self, kind: RequestKind, tmdb_id: Option<i64>) -> Result<Option<String>> {
        match (&self.ratings, tmdb_id) {
            (Some(repo), Some(id)) => repo.rating(kind, id),
            _ => Ok(None),
        }
    }

    fn rated_until(&self, kind: RequestKind, tmdb_id: i64, wait: i64) {
        let until = self.now() + wait;
        let mut rt = self.rt();
        if rt.tmdb.rated.len() >= RATED_MAX {
            rt.tmdb.rated.clear();
        }
        rt.tmdb.rated.insert((kind.as_str(), tmdb_id), until);
    }

    /// What the server knows of a title's rating without asking, and whether it is time to read it
    /// again: the stored rating, else TMDB's last answer (which may be that there is none). `None`:
    /// nobody asked yet.
    pub(super) fn remembered_rating(
        &self,
        kind: RequestKind,
        id: i64,
    ) -> Option<(Option<String>, bool)> {
        let now = self.now();
        if let Ok(Some(rating)) = self.known_rating(kind, Some(id)) {
            let until = self.rt().tmdb.rated.get(&(kind.as_str(), id)).copied();
            return Some((Some(rating), until.is_none_or(|t| t <= now)));
        }
        let key = self.call_key(&rating_call(kind, id)).ok()?;
        let (at, v) = self.raw_kept(&key)?;
        let rating = crate::rating::certification_of(&v.json().ok()?, kind == RequestKind::Movie);
        Some((rating, now - at >= RETRY_MS))
    }

    /// Asks TMDB for the rating of a title and keeps it. `false`: TMDB failed and this is an old
    /// answer, which teaches nothing new.
    pub(super) async fn ask_rating(
        &self,
        kind: RequestKind,
        id: i64,
    ) -> Result<(Option<String>, bool)> {
        let call = rating_call(kind, id);
        let v = self.kept(&call).await?.json()?;
        let rating = crate::rating::certification_of(&v, kind == RequestKind::Movie);
        let at = self.raw_kept(&self.call_key(&call)?).map(|k| k.0);
        let new = at.is_some_and(|at| self.now() - at < rows::RAW_CACHE_MS);
        if new {
            self.learn_rating(kind, id, rating.as_deref());
        }
        Ok((rating, new))
    }

    /// Reads old ratings again; nobody waits for it. One round at a time, the rest comes with the
    /// next look.
    pub(super) fn renew_ratings(&self, mut due: Vec<(RequestKind, i64)>) {
        due.truncate(RENEW_AT_ONCE);
        let Ok(tokio) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if due.is_empty() || std::mem::replace(&mut self.rt().tmdb.renewing_ratings, true) {
            return;
        }
        let (svc, done) = (self.clone(), Renewing(Arc::clone(&self.rt)));
        tokio.spawn(async move {
            let _done = done;
            for (kind, id) in due {
                let wait = match svc.ask_rating(kind, id).await {
                    Ok((_, true)) => RENEW_MS,
                    // The budget is used up: people go first.
                    Err(EngineError::Busy { .. }) => break,
                    Ok((_, false)) | Err(_) => RETRY_MS,
                };
                svc.rated_until(kind, id, wait);
            }
        });
    }

    /// May the person see this outside title, by what the server knows (TMDB is never asked)?
    pub fn title_open(
        &self,
        policy: &Policy,
        kind: RequestKind,
        tmdb_id: Option<i64>,
    ) -> Result<bool> {
        if !policy.limits_external_titles() {
            return Ok(true);
        }
        let rating = self.known_rating(kind, tmdb_id)?;
        Ok(within(policy, kind, rating.as_deref()))
    }

    /// Looks up ratings nobody read yet (titles from before they were kept). The caller does not
    /// wait: the list shows them the next time.
    fn learn_later(&self, policy: &Policy, unknown: Vec<(RequestKind, i64)>) {
        if unknown.is_empty() || self.ratings.is_none() {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (svc, policy) = (self.clone(), policy.clone());
            rt.spawn(async move {
                // In parts: one call reads no more than that many.
                for part in unknown.chunks(super::rows::MAX_LOOKUPS) {
                    let _ = svc.allowed_flags(&policy, part).await;
                }
            });
        }
    }

    /// [`Requests::list`] under the age rule of [`Requests::own_only`]. A page and its offset count
    /// only what the person sees.
    pub fn list_within(
        &self,
        a: &Actor,
        policy: &Policy,
        mut f: RequestFilter,
    ) -> Result<Vec<Request>> {
        if !self.own_only(a, policy)? {
            return self.list(a, f);
        }
        // The same page sizes as the store: 50 when none is asked for, at most 200.
        let take = if f.limit == 0 { 50 } else { f.limit.min(PAGE) } as usize;
        let skip = f.offset as usize;
        f.user = Some(a.id);
        (f.offset, f.limit) = (0, PAGE);
        let (mut out, mut unknown) = (Vec::new(), Vec::new());
        loop {
            let page = self.list(a, f.clone())?;
            let last = page.len() < PAGE as usize;
            for r in page {
                if self.title_open(policy, r.kind, r.tmdb_id)? {
                    out.push(r);
                } else if let Some(id) = r.tmdb_id
                    && self.known_rating(r.kind, Some(id))?.is_none()
                {
                    unknown.push((r.kind, id));
                }
            }
            if last || out.len() >= skip.saturating_add(take) {
                break;
            }
            f.offset += PAGE;
        }
        self.learn_later(policy, unknown);
        Ok(out.into_iter().skip(skip).take(take).collect())
    }

    /// Reads the ratings nobody read yet for everybody with an age limit (once after a start), so that what they may see is
    /// there at the first look and in the bell. Needs a runtime; does not wait for TMDB.
    pub fn learn_kept_titles(&self) -> Result<()> {
        if self.ratings.is_none() {
            return Ok(());
        }
        for u in self.c.users.list()? {
            if u.policy.limits_external_titles() {
                let a = Actor {
                    id: u.id,
                    admin: false,
                };
                let f = RequestFilter {
                    limit: PAGE,
                    ..RequestFilter::default()
                };
                // One person's trouble is not the next one's.
                let _ = self.list_within(&a, &u.policy, f);
                let _ = self.watchlist_within(&a, &u.policy);
            }
        }
        Ok(())
    }

    /// [`Requests::watchlist`] without the titles above the person's age limit.
    pub fn watchlist_within(&self, a: &Actor, policy: &Policy) -> Result<Vec<WatchView>> {
        let all = self.watchlist(a)?;
        if !policy.limits_external_titles() {
            return Ok(all);
        }
        let (mut out, mut unknown) = (Vec::new(), Vec::new());
        for w in all {
            if self.title_open(policy, w.kind, Some(w.tmdb_id))? {
                out.push(w);
            } else if self.known_rating(w.kind, Some(w.tmdb_id))?.is_none() {
                unknown.push((w.kind, w.tmdb_id));
            }
        }
        self.learn_later(policy, unknown);
        Ok(out)
    }
}
