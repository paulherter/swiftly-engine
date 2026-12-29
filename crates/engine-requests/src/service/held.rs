//! Which version a file is, by the service that has it. With a normal and a 4K server the library tells HD and 4K by
//! the picture, but the normal Radarr may bring a film in 4K as well: Seerr's scan of the servers counts by the server
//! alone. So a file the request's own service holds fulfils it as soon as the library has the title in any picture.

use std::collections::BTreeMap;

use engine_domain::Result;
use engine_domain::requests::{ArrService, Request, RequestKind, RequestState};

use super::Requests;
use super::file_delete::title_id;
use super::sent::Sent;
use super::stuck::LOOK_MS;
use crate::arr::{ArrApi, ArrError};

/// A title the service did not answer for rests so long, a multiple of the service's own rest: the ones after it get
/// their turn meanwhile.
const UNANSWERED_MS: i64 = 6 * LOOK_MS;

/// What a service said in this round: its number of a title -> the episodes per season; `None`: no clear answer.
pub(super) type Said = BTreeMap<i64, Option<Vec<(u32, u32)>>>;

fn waits(r: &Request) -> bool {
    matches!(
        r.state,
        RequestState::Processing | RequestState::PartiallyAvailable | RequestState::Failed
    )
}

impl Requests {
    /// Asks the service only when the library has the title, but not in the version of the request, and then not again
    /// for [`LOOK_MS`]. True when the request changed; `None`: the service does not answer, leave it alone.
    pub(super) async fn look_held(
        &self,
        r: &Request,
        svc: &ArrService,
        api: &dyn ArrApi,
        said: &mut Said,
    ) -> Result<Option<bool>> {
        let (Some(number), Some(title)) = (r.arr_id, title_id(r)) else {
            return Ok(Some(false));
        };
        let (id, now) = (r.id, self.now());
        let rests = |id| {
            let rt = self.rt();
            rt.held.get(&id).is_some_and(|until| now < *until)
        };
        if !waits(r) || svc.is_4k != r.is_4k || rests(id) || rests(svc.id) {
            return Ok(Some(false));
        }
        let seen = r.clone();
        if !self.blocking(move |s| s.only_other(&seen)).await? {
            return Ok(Some(false));
        }
        self.rt().held.insert(id, now + LOOK_MS);
        let known = said.get(&number).cloned();
        let answer = match known {
            Some(answer) => answer,
            None => match api.held(number, title).await {
                Ok(held) => Some(held),
                Err(e) => {
                    let busy = matches!(e, ArrError::Http(code, _) if code == 429 || code >= 500);
                    if busy || matches!(e, ArrError::Network(_)) {
                        self.note_fail(svc.id, &e);
                        let mut rt = self.rt();
                        rt.held.insert(svc.id, now + LOOK_MS);
                        rt.held.insert(id, now + UNANSWERED_MS);
                        return Ok(None);
                    }
                    None
                }
            },
        };
        said.insert(number, answer.clone());
        let Some(held) = answer else {
            return Ok(Some(false));
        };
        let url = svc.url.clone();
        self.blocking(move |s| {
            let held = held.into_iter().filter(|(_, n)| *n > 0).collect();
            // It may have been decided on meanwhile.
            let mut r = s.c.repo.get(id)?;
            let was = r.state;
            let changed = waits(&r)
                && s.evaluate_with(&mut r, &held)?
                && s.c.repo.update_if_state(&r, was)?;
            if changed {
                s.emit(id);
                let sent = s.sent(id)?.unwrap_or_else(|| Sent {
                    url,
                    ..Sent::default()
                });
                let any_picture = true;
                s.save_sent(
                    id,
                    &Sent {
                        any_picture,
                        ..sent
                    },
                )?;
            }
            Ok(Some(changed))
        })
        .await
    }

    /// Does the library have more of what is still waited for than it has in the version of the request?
    fn only_other(&self, r: &Request) -> Result<bool> {
        let Some(tmdb) = r.tmdb_id else {
            return Ok(false);
        };
        if !r.is_4k && !self.own_4k(r.kind)? {
            return Ok(false);
        }
        if r.kind == RequestKind::Movie {
            return Ok(
                self.c.avail.movie_in_library(tmdb)? && !self.movie_here(tmdb, r.is_4k, true)?
            );
        }
        let any = self.c.avail.series_seasons(Some(tmdb), r.tvdb_id)?;
        let own = self
            .seasons_here(tmdb, r.tvdb_id, r.is_4k, true)?
            .unwrap_or_default();
        Ok(any.unwrap_or_default().iter().any(|a| {
            r.seasons
                .iter()
                .any(|s| s.season == a.season && s.state != RequestState::Available)
                && own
                    .iter()
                    .find(|o| o.season == a.season)
                    .is_none_or(|o| o.episodes < a.episodes)
        }))
    }
}
