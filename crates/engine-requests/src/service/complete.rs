//! An administrator says that a request is complete, although not everything of it came: a series whose seasons come in
//! different releases, of which nobody needs the rest. It is a deed that can be undone: how the request stood before is kept
//! (`requests.complete`), and undoing puts exactly that back. Nothing is sent or searched either way.

use std::collections::BTreeMap;

use engine_domain::requests::{Request, RequestEvent, RequestState};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::{Actor, Requests};

const KEY: &str = "requests.complete";

#[derive(Serialize, Deserialize, Clone)]
struct Before {
    state: RequestState,
    seasons: Vec<(u32, RequestState)>,
    approved_by: Option<String>,
    error: Option<String>,
}

type Kept = BTreeMap<String, Before>;

impl Requests {
    fn before(&self) -> Result<Kept> {
        let row = self.c.settings.get(KEY)?;
        Ok(row
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    fn save_before(&self, all: &Kept) -> Result<()> {
        let v = serde_json::to_value(all).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())
    }

    fn admins(&self, a: &Actor, id: Id) -> Result<Request> {
        if a.admin {
            self.c.repo.get(id)
        } else {
            Err(EngineError::Forbidden)
        }
    }

    /// The request is complete, whatever is still missing of it.
    pub fn complete(&self, a: &Actor, id: Id) -> Result<Request> {
        let r = self.admins(a, id)?;
        let before = Before {
            state: r.state,
            seasons: r.seasons.iter().map(|s| (s.season, s.state)).collect(),
            approved_by: r.approved_by.map(|i| i.to_string()),
            error: r.error,
        };
        let _one_at_a_time = self.asking();
        let done = self.mark_available(a, id)?;
        let mut all = self.before()?;
        // Those of requests that are gone go with them.
        all.retain(|k, _| k.parse().is_ok_and(|i| self.c.repo.get(i).is_ok()));
        all.insert(id.to_string(), before);
        self.save_before(&all)?;
        Ok(done)
    }

    /// It was not complete after all: the request stands as it did before.
    pub fn not_complete(&self, a: &Actor, id: Id) -> Result<Request> {
        let mut r = self.admins(a, id)?;
        let _one_at_a_time = self.asking();
        let mut all = self.before()?;
        let (Some(b), RequestState::Available) = (all.remove(&id.to_string()), r.state) else {
            return Err(EngineError::invalid(
                "state",
                "nobody marked it as complete",
            ));
        };
        // The rest was asked for once more meanwhile: that request tells of it now.
        if let Some(tmdb) = r.tmdb_id {
            let others = self.c.repo.find_active_all(r.kind, tmdb, r.is_4k)?;
            if others
                .iter()
                .any(|o| o.id != r.id && o.state != RequestState::Available)
            {
                return Err(EngineError::invalid(
                    "state",
                    "it was asked for again meanwhile",
                ));
            }
        }
        self.apply(&mut r, &RequestEvent::NotComplete(b.state))?;
        for s in &mut r.seasons {
            if let Some((_, was)) = b.seasons.iter().find(|(n, _)| *n == s.season) {
                s.state = *was;
            }
        }
        r.approved_by = b.approved_by.and_then(|i| i.parse().ok());
        r.error = b.error;
        self.save(&r, RequestState::Available)?;
        self.save_before(&all)?;
        self.emit(r.id);
        Ok(r)
    }

    /// Which of these an administrator marked as complete.
    pub fn completed(&self, rows: &[Request]) -> Vec<bool> {
        let all = self.before().unwrap_or_default();
        rows.iter()
            .map(|r| r.state == RequestState::Available && all.contains_key(&r.id.to_string()))
            .collect()
    }
}
