//! Who asked for music, as a tag on its artist in Lidarr: albums wear none there. The same as `service::name_tags` does for films and
//! series. A name nobody asks under any more comes off, but only if it came from here. A tag never holds up a request.

use std::collections::BTreeSet;

use engine_domain::requests::RequestState;
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::LidarrWiring;
use crate::arr::{ArrError, Named, user_tag_label};
use crate::lidarr::LidarrApi;
use crate::music::MusicRequests;

const KEY: &str = "music_requests.lidarr.tags";

/// How a name came onto the artist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum By {
    /// It was not there and is about to be put on: the answer may get lost.
    Planned,
    Us,
    /// It was there before. It is never taken off.
    Others,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Name {
    label: String,
    by: By,
}

/// One artist in Lidarr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    /// The number means something only at this address.
    url: String,
    artist: i64,
    requests: BTreeSet<Id>,
    names: Vec<Name>,
}

fn id_of(tags: &[Named], label: &str) -> Option<i64> {
    let mut l = tags.iter();
    l.find(|t| t.name.eq_ignore_ascii_case(label)).map(|t| t.id)
}

impl Row {
    fn note(&mut self, label: &str, by: By) {
        self.names.retain(|n| n.label != label);
        self.names.push(Name {
            label: label.to_owned(),
            by,
        });
    }

    fn by(&self, label: &str) -> Option<By> {
        self.names.iter().find(|n| n.label == label).map(|n| n.by)
    }
}

impl MusicRequests {
    fn tag_rows(&self) -> Result<Vec<Row>> {
        let v = self.c.settings.get(KEY)?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    fn save_tag_rows(&self, rows: &[Row]) -> Result<()> {
        if rows.is_empty() {
            return self.c.settings.remove(KEY);
        }
        let v = serde_json::to_value(rows).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())
    }

    /// The names of all who still ask, without the requests that are over. Nothing of a request that was taken back counts.
    fn asking(&self, row: &mut Row) -> Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        let mut live = BTreeSet::new();
        for id in &row.requests {
            let r = match self.c.repo.get(*id) {
                Ok(r) if r.state != RequestState::Declined => r,
                Ok(_) | Err(EngineError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            live.insert(*id);
            names.extend(self.user(r.user_id)?.map(|u| user_tag_label(&u.name)));
        }
        row.requests = live;
        Ok(names)
    }

    /// Notes which artists the sent requests are about and brings their tags in line. Runs before requests that are over are
    /// forgotten (`lidarr_follow`).
    pub(super) async fn tag_artists(&self, w: &LidarrWiring) -> Result<()> {
        let Ok((cfg, key)) = self.live_config(w) else {
            return Ok(());
        };
        let before = self.tag_rows()?;
        if !cfg.tag_requests && before.is_empty() {
            return Ok(());
        }
        let mut rows = before.clone();
        rows.retain(|r| r.url == cfg.url);
        if cfg.tag_requests {
            for (id, job) in self.l_state()?.jobs {
                let (Ok(id), Some(artist)) = (id.parse::<Id>(), job.artist_id()) else {
                    continue;
                };
                if job.url != cfg.url || artist <= 0 {
                    continue;
                }
                match rows.iter_mut().find(|r| r.artist == artist) {
                    Some(r) => {
                        r.requests.insert(id);
                    }
                    None => rows.push(Row {
                        url: cfg.url.clone(),
                        artist,
                        requests: [id].into(),
                        names: Vec::new(),
                    }),
                }
            }
        }
        let now = self.now();
        let rests = {
            let b = w.tags_rest.lock().unwrap_or_else(|e| e.into_inner());
            b.1 > now || Self::blocked(w, now)
        };
        let mut api = None;
        let mut trouble = None;
        for row in &mut rows {
            let asking = self.asking(row)?;
            let off = row.names.iter().any(|n| !asking.contains(&n.label));
            let set = |l: &String| matches!(row.by(l), Some(By::Us | By::Others));
            let on = cfg.tag_requests && !asking.iter().all(set);
            if !(on || off) || rests || trouble.is_some() {
                continue;
            }
            if api.is_none() {
                match w.connector.connect(&cfg.url, &key) {
                    Ok(a) => api = Some(a),
                    Err(e) => trouble = Some(e),
                }
            }
            if let Some(api) = &api {
                trouble = self
                    .tag_artist(api.as_ref(), row, &asking, cfg.tag_requests)
                    .await
                    .err();
            }
        }
        {
            let mut b = w.tags_rest.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = trouble {
                tracing::debug!(error = %e, "the tag with who asked could not be set, the request goes on without it");
                Self::longer(&mut b, now);
            } else if !rests {
                *b = (0, 0);
            }
        }
        rows.retain(|r| !r.requests.is_empty() || !r.names.is_empty());
        if rows == before {
            return Ok(());
        }
        // Also after a failure: what was put on or taken off has to be known.
        self.save_tag_rows(&rows)
    }

    async fn tag_artist(
        &self,
        api: &dyn LidarrApi,
        row: &mut Row,
        asking: &BTreeSet<String>,
        on: bool,
    ) -> std::result::Result<(), ArrError> {
        let Some(worn) = api.artist_tags(row.artist).await? else {
            // Somebody took the artist out there.
            row.names.clear();
            row.requests.clear();
            return Ok(());
        };
        let all = api.tags().await?;
        let wears = |l: &str| id_of(&all, l).filter(|id| worn.contains(id));
        for n in row.names.clone() {
            if asking.contains(&n.label) {
                continue;
            }
            if n.by != By::Others
                && let Some(id) = wears(&n.label)
            {
                api.tag_artist(row.artist, id, false).await?;
            }
            row.names.retain(|x| *x != n);
        }
        for label in asking.iter().filter(|_| on) {
            let was = row.by(label);
            if matches!(was, Some(By::Us | By::Others)) {
                continue;
            }
            if wears(label).is_some() {
                let ours = was == Some(By::Planned);
                row.note(label, if ours { By::Us } else { By::Others });
                continue;
            }
            row.note(label, By::Planned);
            let id = match id_of(&all, label) {
                Some(id) => id,
                None => api.make_tag(label).await?,
            };
            api.tag_artist(row.artist, id, true).await?;
            row.note(label, By::Us);
        }
        Ok(())
    }
}
