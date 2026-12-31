//! Why nothing comes for a request, as a code the apps translate themselves (`errorCode`). The text
//! in `error` is for people who manage the requests; the codes are for everybody.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use engine_domain::music_requests::{MusicRequest, MusicRequestKind};
use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id, Result};

use super::{MusicRequests, NO_SINGLE_SONGS};

/// Every service that gets this request has looked and found nothing usable.
const NOBODY_HAS_IT: &str = "nobody_has_it";
/// This server brings whole albums only.
const ONLY_ALBUMS: &str = "no_single_songs";

const LOOKS_KEY: &str = "music_requests.looks";
pub(super) const SLSKD: &str = "slskd";
pub(super) const USENET: &str = "usenet";

/// By request id: the services whose last look brought nothing, since the last find.
type Looks = BTreeMap<String, BTreeSet<String>>;

impl MusicRequests {
    fn looks(&self) -> Result<Looks> {
        Ok(self
            .c
            .settings
            .get(LOOKS_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// A service has looked for the request. `found`: somebody has it, also when it is not taken
    /// from there right now (paused, refused, on its way). A look without an answer is none.
    pub(super) fn note_look(&self, id: Id, service: &str, found: bool) -> Result<()> {
        let key = id.to_string();
        let gone = {
            let _g = self.looks_lock.lock().unwrap_or_else(|e| e.into_inner());
            let mut all = self.looks()?;
            let gone = found && all.contains_key(&key);
            if found && !gone {
                return Ok(());
            }
            if found {
                all.remove(&key);
            } else {
                // What is over is forgotten on the way.
                all.retain(|k, _| {
                    let r = k.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok());
                    r.is_some_and(|r| r.state != RequestState::Available)
                });
                all.entry(key).or_default().insert(service.to_owned());
            }
            let v = serde_json::to_value(&all).map_err(|e| EngineError::Io(e.to_string()))?;
            self.c.settings.set(LOOKS_KEY, v, self.now())?;
            gone
        };
        if gone {
            self.emit(id);
        }
        Ok(())
    }

    /// The services this request goes to, as far as they tell what they found. Empty: nobody
    /// is there, or Lidarr has it, which does not say so.
    fn asked(&self, r: &MusicRequest) -> Vec<&'static str> {
        let mut out = Vec::new();
        let slskd = self.slskd.as_ref().is_some_and(|w| self.slskd_takes(w, r));
        if slskd {
            out.push(SLSKD);
        }
        if r.kind == MusicRequestKind::Album
            && (slskd || !self.lidarr_live())
            && self.usenet_is_live()
        {
            out.push(USENET);
        }
        out
    }

    /// Why nothing comes, by request id, where there is a code for it.
    pub fn error_codes(&self, rows: &[MusicRequest]) -> HashMap<Id, &'static str> {
        let mut out = HashMap::new();
        let mut looks = None;
        for r in rows {
            if r.state == RequestState::Failed && r.error.as_deref() == Some(NO_SINGLE_SONGS) {
                out.insert(r.id, ONLY_ALBUMS);
                continue;
            }
            // Lidarr was asked, and brought nothing.
            if super::stuck::says_nothing(r) {
                out.insert(r.id, NOBODY_HAS_IT);
                continue;
            }
            // An artist is looked for through its albums.
            if r.kind == MusicRequestKind::Artist
                || !matches!(r.state, RequestState::Processing | RequestState::Failed)
            {
                continue;
            }
            let looks = looks.get_or_insert_with(|| self.looks().unwrap_or_default());
            let Some(empty) = looks.get(&r.id.to_string()) else {
                continue;
            };
            let asked = self.asked(r);
            if !asked.is_empty() && asked.iter().all(|s| empty.contains(*s)) {
                out.insert(r.id, NOBODY_HAS_IT);
            }
        }
        out
    }
}
