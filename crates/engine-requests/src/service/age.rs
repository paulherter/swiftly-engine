//! The age limit on what a person asked for or kept before the limit came. Only showing changes:
//! nothing is deleted, and without the limit everything is there again. The lists never wait for
//! TMDB: a rating the server does not know counts as "no rating".

use std::sync::Arc;

use engine_domain::requests::{RequestKind, TitleRatingRepo};
use engine_domain::{ItemKind, Policy, Result};

use super::{Actor, Request, RequestFilter, Requests, WatchView};

/// Requests read at once while the ones above the limit are left out.
const PAGE: u32 = 200;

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
        let item = match kind {
            RequestKind::Movie => ItemKind::Movie,
            RequestKind::Tv => ItemKind::Series,
        };
        let rating = self.known_rating(kind, tmdb_id)?;
        Ok(policy.allows_external_title(item, rating.as_deref()))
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
