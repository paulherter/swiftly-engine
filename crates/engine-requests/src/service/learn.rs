//! Requests Radarr or Sonarr took before they came here: the move from Seerr brings the connection, not the number the title
//! has there, and without it a request shows no progress and never fails. The number is only read, by the TMDB or TVDB id:
//! nothing is sent, nothing changes in the service. What was there before the request is not known, and is noted as that, so
//! the rule "delete after watching" never takes these titles.

use std::collections::BTreeMap;

use engine_domain::requests::{ArrService, Request, RequestState};
use engine_domain::{EngineError, Id, Result};

use super::Requests;
use super::file_delete::title_id;
use super::sent::Sent;
use super::stuck::LOOK_MS;
use crate::arr::ArrError;

/// So many titles are looked up in one round: a move may bring hundreds, and the approved ones wait behind this.
const PER_ROUND: usize = 20;
/// A title without an answer rests so long: Radarr may never have had it.
const REST_MS: i64 = 6 * LOOK_MS;

/// The trouble is the service's, not this title's.
fn is_away(e: &ArrError) -> bool {
    match e {
        ArrError::Network(_) | ArrError::Unauthorized => true,
        ArrError::Http(code, _) => *code == 429 || *code >= 500,
        _ => false,
    }
}

impl Requests {
    fn rests(&self, id: Id) -> bool {
        let now = self.now();
        self.rt().held.get(&id).is_some_and(|until| now < *until)
    }

    fn rest(&self, id: Id, ms: i64) {
        let until = self.now() + ms;
        self.rt().held.insert(id, until);
    }

    /// Requests on their way that have no number yet and may be looked up again.
    fn numberless(&self) -> Result<Vec<Request>> {
        let mut open = self.c.repo.open()?;
        open.retain(|r| {
            matches!(
                r.state,
                RequestState::Processing | RequestState::PartiallyAvailable
            ) && r.arr_id.is_none()
                && title_id(r).is_some()
                && !self.rests(r.id)
        });
        Ok(open)
    }

    /// True while a request waits for its number (the queue is polled then as well).
    pub fn misses_numbers(&self) -> Result<bool> {
        Ok(!self.numberless()?.is_empty())
    }

    /// The next requests to look up, each with the service it was meant for.
    fn to_look_up(&self) -> Result<Vec<(Request, ArrService)>> {
        let mut out = Vec::new();
        for r in self.numberless()? {
            // Only the connection Seerr named: profile and folder of the request are numbers of that one.
            let svc = self
                .pick_service(&r)?
                .filter(|s| r.arr_service_id.is_none_or(|id| id == s.id));
            let Some(svc) = svc else {
                self.rest(r.id, REST_MS);
                continue;
            };
            if !self.blocked(svc.id) && !self.rests(svc.id) {
                out.push((r, svc));
            }
            if out.len() == PER_ROUND {
                break;
            }
        }
        Ok(out)
    }

    /// One round of lookups. A service in trouble is left alone for a while; sends go on, they find out for themselves.
    pub(super) async fn learn_numbers(&self) -> Result<()> {
        let next = self.blocking(|s| s.to_look_up()).await?;
        // Service -> its newest failure: up to there the history is about older downloads.
        let mut failed: BTreeMap<Id, i64> = BTreeMap::new();
        for (r, svc) in next {
            if self.rests(svc.id) {
                continue;
            }
            match self.look_up(&r, &svc, &mut failed).await {
                Ok(Some((number, old))) => {
                    self.blocking(move |s| s.keep_number(&r, &svc, number, old))
                        .await?;
                }
                Ok(None) => self.rest(r.id, REST_MS),
                Err(e) => {
                    self.rest(r.id, REST_MS);
                    if is_away(&e) {
                        self.rest(svc.id, LOOK_MS);
                    }
                }
            }
        }
        Ok(())
    }

    /// The number of the title, and the newest failure of the service from before.
    async fn look_up(
        &self,
        r: &Request,
        svc: &ArrService,
        failed: &mut BTreeMap<Id, i64>,
    ) -> std::result::Result<Option<(i64, i64)>, ArrError> {
        let Some(title) = title_id(r) else {
            return Ok(None);
        };
        let key = self.key_of(svc).map_err(|_| ArrError::Unauthorized)?;
        let api = self.client(svc, &key)?;
        let old = match failed.get(&svc.id) {
            Some(top) => *top,
            None => {
                let found = api.failed_downloads(0).await?;
                let top = found.iter().map(|f| f.history_id).max().unwrap_or(0);
                failed.insert(svc.id, top);
                top
            }
        };
        let number = api.number_of(title).await?;
        Ok(number.map(|n| (n, old)))
    }

    fn keep_number(&self, seen: &Request, svc: &ArrService, number: i64, old: i64) -> Result<()> {
        // Somebody is just deleting it or sending the title: the next round looks again.
        let turn = self.sending(seen);
        let Ok(_turn) = turn.try_lock() else {
            return Ok(());
        };
        let mut r = match self.c.repo.get(seen.id) {
            Err(EngineError::NotFound) => return Ok(()),
            r => r?,
        };
        // It may have been decided on meanwhile.
        if r.state != seen.state || r.arr_id.is_some() {
            return Ok(());
        }
        r.arr_id = Some(number);
        r.arr_service_id = Some(svc.id);
        self.rt().failed_before.insert(r.id, old);
        if self.c.repo.update_if_state(&r, seen.state)? {
            let url = svc.url.clone();
            let known = self.sent(r.id)?.filter(|s| s.url == url);
            self.save_sent(
                r.id,
                &Sent {
                    url,
                    ..known.unwrap_or_default()
                },
            )?;
            self.stuck_touch(r.id);
        }
        Ok(())
    }
}
