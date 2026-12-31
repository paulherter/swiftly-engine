//! Who asked for a title, as a tag on it in Radarr or Sonarr (`ArrExtras::tag_requests`). Each title that was sent with the
//! switch on has one settings row: which requests it is about and which names were put on it. After every change of a request
//! the title is brought in line with it: who asks gets a tag, and a name nobody asks under any more loses it, but only if it
//! came from here. A tag never holds up a request.

use std::collections::{BTreeMap, BTreeSet};

use engine_domain::requests::{ArrService, Request, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result};
use serde::{Deserialize, Serialize};

use super::Requests;
use super::file_delete::title_id;
use crate::arr::{ArrApi, ArrError, user_tag_label};

const KEY: &str = "requests.tags.";
/// A title whose tags could not be set rests so long, twice as long after every further failure.
const REST_MS: i64 = 10 * 60_000;

/// A film or a show, with its TMDB id.
type Title = (RequestKind, i64);

/// How a name came onto the title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum By {
    /// It was not there and is about to be sent along.
    Planned,
    Us,
    /// It was there before. It is never taken off.
    Others,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Name {
    service: Id,
    /// The address then: behind another one the same words may be somebody else's.
    url: String,
    label: String,
    by: By,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    kind: RequestKind,
    tmdb: i64,
    /// TMDB id of a film, TVDB id of a show.
    title: i64,
    requests: BTreeSet<Id>,
    names: Vec<Name>,
}

impl Row {
    fn name(&mut self, svc: &ArrService, label: &str) -> Option<&mut Name> {
        self.names
            .iter_mut()
            .find(|n| n.service == svc.id && n.label == label)
    }

    fn note(&mut self, svc: &ArrService, label: &str, by: By) {
        if let Some(n) = self.name(svc, label) {
            n.by = by;
            return;
        }
        self.names.push(Name {
            service: svc.id,
            url: svc.url.clone(),
            label: label.to_owned(),
            by,
        });
    }
}

/// What may be out of line.
#[derive(Default)]
pub(super) struct Due {
    /// The rows of before the start were taken in.
    seeded: bool,
    requests: BTreeSet<Id>,
    /// `(kind, TMDB id)` -> (not before this time in Unix ms, failures in a row)
    titles: BTreeMap<(&'static str, i64), (i64, u32)>,
}

/// Somebody who asked for what another person had asked for already (`requests.also.<id>`).
#[derive(Deserialize)]
struct Also {
    user: Id,
}

fn key(t: Title) -> String {
    format!("{KEY}{}.{}", t.0.as_str(), t.1)
}

fn on_it(tags: &[crate::arr::Named], label: &str, worn: &[i64]) -> bool {
    tags.iter()
        .any(|t| t.name.eq_ignore_ascii_case(label) && worn.contains(&t.id))
}

/// What the names on a title should be in one service.
#[derive(Default)]
struct Wanted {
    /// Everybody who still asks for it there.
    asking: BTreeSet<String>,
    /// Those of them who ask with a request of the row.
    known: BTreeSet<String>,
    /// Those of them whose request went there with the switch on.
    tagged: BTreeSet<String>,
}

type Plan = Vec<(ArrService, Wanted)>;

impl Requests {
    fn due(&self) -> std::sync::MutexGuard<'_, Due> {
        self.tags_due
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The request changed, went, or was asked for once more: its title is looked at in the next round.
    pub(super) fn tags_changed(&self, id: Id) {
        self.due().requests.insert(id);
    }

    fn tag_row(&self, t: Title) -> Result<Option<Row>> {
        let v = self.c.settings.get(&key(t))?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok()))
    }

    fn save_tag_row(&self, row: &Row) -> Result<()> {
        let k = key((row.kind, row.tmdb));
        if row.requests.is_empty() && row.names.is_empty() {
            return self.c.settings.remove(&k);
        }
        let v = serde_json::to_value(row).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&k, v, self.now())
    }

    fn tag_rows(&self) -> Result<Vec<Row>> {
        let all = self.c.settings.list()?.into_iter();
        Ok(all
            .filter(|(k, _)| k.starts_with(KEY))
            .filter_map(|(_, v)| serde_json::from_value(v).ok())
            .collect())
    }

    fn label_of(&self, user: Id) -> Result<Option<String>> {
        Ok(self.c.users.get(user)?.map(|u| user_tag_label(&u.name)))
    }

    /// Right before `r` is sent: the name that goes along. Without an answer to what the title wears now it goes without one,
    /// and gets it later (`tag_titles`). The caller holds the title (`sending`).
    pub(super) async fn tag_to_send(
        &self,
        r: &Request,
        svc: &ArrService,
        api: &dyn ArrApi,
    ) -> Option<String> {
        if !svc.extras.tag_requests {
            return None;
        }
        let (title, tmdb) = (title_id(r)?, r.tmdb_id?);
        let worn = match api.title_tags(title).await {
            Ok(here) => api.tags().await.map(|all| {
                let mut worn = here.map_or_else(Vec::new, |h| h.1);
                // What the connection or the approver gives it is not ours to take either.
                worn.extend(svc.tags.iter().chain(&svc.extras.anime_tags).chain(&r.tags));
                (all, worn)
            }),
            Err(e) => Err(e),
        };
        if let Err(e) = &worn {
            tracing::debug!(error = %e, "reading the tags of a title failed");
        }
        let (id, user, kind, svc) = (r.id, r.user_id, r.kind, svc.clone());
        let noted = self
            .blocking(move |s| -> Result<Option<String>> {
                let mut row = s.tag_row((kind, tmdb))?.unwrap_or(Row {
                    kind,
                    tmdb,
                    title,
                    requests: BTreeSet::new(),
                    names: Vec::new(),
                });
                row.title = title;
                row.requests.insert(id);
                let mut send = None;
                if let (Ok((all, worn)), Some(label)) = (worn, s.label_of(user)?) {
                    row.names
                        .retain(|n| n.service != svc.id || n.url == svc.url);
                    if !on_it(&all, &label, &worn) {
                        row.note(&svc, &label, By::Planned);
                    } else if row.name(&svc, &label).is_none() {
                        row.note(&svc, &label, By::Others);
                    }
                    send = Some(label);
                }
                s.save_tag_row(&row)?;
                Ok(send)
            })
            .await;
        noted.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "noting who asked for a title failed");
            None
        })
    }

    /// Brings every title that may be out of line in line. A service that is away gets its turn later.
    pub(super) async fn tag_titles(&self) {
        let titles = match self.blocking(|s| s.titles_due()).await {
            Ok(l) => l,
            Err(e) => return tracing::warn!(error = %e, "reading who asked for the titles failed"),
        };
        for t in titles {
            let k = (t.0.as_str(), t.1);
            match self.tag_title(t).await {
                Ok(true) => {
                    self.due().titles.remove(&k);
                }
                // The title is being sent or deleted, or its service rests.
                Ok(false) => {}
                Err(e) => {
                    let now = self.now();
                    let mut due = self.due();
                    let (until, fails) = due.titles.entry(k).or_default();
                    if *fails == 0 {
                        tracing::warn!(error = %e, kind = t.0.as_str(), tmdb = t.1, "the tag with who asked could not be set, the request goes on");
                    }
                    *until = now + (REST_MS << (*fails).min(5));
                    *fails += 1;
                }
            }
        }
    }

    fn titles_due(&self) -> Result<Vec<Title>> {
        let (first, ids) = {
            let due = self.due();
            (!due.seeded, due.requests.clone())
        };
        let mut all = first.then(|| self.tag_rows()).transpose()?;
        let mut found: BTreeSet<(&'static str, i64)> = BTreeSet::new();
        if let Some(rows) = &all {
            found.extend(rows.iter().map(|r| (r.kind.as_str(), r.tmdb)));
        }
        for id in &ids {
            match self.c.repo.get(*id) {
                Ok(r) => {
                    if let Some(tmdb) = r.tmdb_id
                        && self.tag_row((r.kind, tmdb))?.is_some()
                    {
                        found.insert((r.kind.as_str(), tmdb));
                    }
                }
                Err(EngineError::NotFound) => {
                    if all.is_none() {
                        all = Some(self.tag_rows()?);
                    }
                    let rows = all.iter().flatten().filter(|r| r.requests.contains(id));
                    found.extend(rows.map(|r| (r.kind.as_str(), r.tmdb)));
                }
                Err(e) => return Err(e),
            }
        }
        let now = self.now();
        let mut due = self.due();
        due.seeded = true;
        for id in &ids {
            due.requests.remove(id);
        }
        for t in found {
            due.titles.entry(t).or_default();
        }
        let ready = due.titles.iter().filter(|(_, (until, _))| *until <= now);
        Ok(ready
            .map(|((kind, tmdb), _)| {
                let film = *kind == RequestKind::Movie.as_str();
                let kind = if film {
                    RequestKind::Movie
                } else {
                    RequestKind::Tv
                };
                (kind, *tmdb)
            })
            .collect())
    }

    /// False: later.
    async fn tag_title(&self, t: Title) -> std::result::Result<bool, ArrError> {
        let turn = {
            let mut rt = self.rt();
            std::sync::Arc::clone(rt.sending.entry((t.0.as_str(), Some(t.1))).or_default())
        };
        let Ok(_turn) = turn.try_lock() else {
            tracing::debug!(
                tmdb = t.1,
                "the title is held, its tags wait for the next round"
            );
            return Ok(false);
        };
        let kept = |e: EngineError| ArrError::Invalid(e.to_string());
        let read = self.blocking(move |s| s.tag_plan(t)).await.map_err(kept)?;
        let Some((mut row, plan)) = read else {
            return Ok(true);
        };
        let mut done = Ok(true);
        for (svc, wanted) in plan {
            match self.tag_in(&mut row, &svc, &wanted).await {
                Ok(true) => {}
                Ok(false) if done.is_ok() => done = Ok(false),
                Ok(false) => {}
                Err(e) => done = Err(e),
            }
            // Only a request the row does not know keeps the name: nothing tells when that one goes, so it is looked at again.
            let kept = |n: &Name| n.service == svc.id && !wanted.known.contains(&n.label);
            if done.is_ok() && row.names.iter().any(kept) {
                done = Ok(false);
            }
        }
        // Also after a failure: what was put on or taken off has to be known.
        self.blocking(move |s| s.save_tag_row(&row))
            .await
            .map_err(kept)?;
        done
    }

    /// The row without what is over, and what each of its services should show.
    fn tag_plan(&self, t: Title) -> Result<Option<(Row, Plan)>> {
        let Some(mut row) = self.tag_row(t)? else {
            return Ok(None);
        };
        let mut own = Vec::new();
        for id in &row.requests {
            match self.c.repo.get(*id) {
                Ok(r) if r.state != RequestState::Declined => own.push(r),
                Ok(_) | Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        row.requests = own.iter().map(|r| r.id).collect();
        let mut services: BTreeSet<Id> = row.names.iter().map(|n| n.service).collect();
        services.extend(own.iter().filter_map(|r| r.arr_service_id));
        let mut plan = Vec::new();
        for id in services {
            let svc = match self.c.arr.get(id) {
                Ok(s) => s,
                // The connection is gone, and with it the way to the tags.
                Err(EngineError::NotFound) => {
                    row.names.retain(|n| n.service != id);
                    continue;
                }
                Err(e) => return Err(e),
            };
            row.names.retain(|n| n.service != id || n.url == svc.url);
            let mut wanted = Wanted::default();
            for r in own.iter().filter(|r| r.arr_service_id == Some(id)) {
                let labels = self.asking_in(r)?;
                if svc.extras.tag_requests && r.arr_id.is_some() {
                    wanted.tagged.extend(labels.iter().cloned());
                }
                wanted.known.extend(labels.iter().cloned());
                wanted.asking.extend(labels);
            }
            // Requests from before the switch, or not sent yet, keep a name as well.
            for r in self.c.repo.find_active_all(t.0, t.1, svc.is_4k)? {
                if r.arr_service_id.is_none_or(|s| s == id) {
                    wanted.asking.extend(self.asking_in(&r)?);
                }
            }
            plan.push((svc, wanted));
        }
        Ok(Some((row, plan)))
    }

    /// The names of all who asked with this request.
    fn asking_in(&self, r: &Request) -> Result<BTreeSet<String>> {
        let also = self.c.settings.get(&format!("requests.also.{}", r.id))?;
        let also: Vec<Also> = also
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut out = BTreeSet::new();
        for user in also.iter().map(|a| a.user).chain([r.user_id]) {
            out.extend(self.label_of(user)?);
        }
        Ok(out)
    }

    /// False: the service rests.
    async fn tag_in(
        &self,
        row: &mut Row,
        svc: &ArrService,
        wanted: &Wanted,
    ) -> std::result::Result<bool, ArrError> {
        let mine = |n: &&Name| n.service == svc.id;
        let off: Vec<Name> = row
            .names
            .iter()
            .filter(mine)
            .filter(|n| !wanted.asking.contains(&n.label))
            .cloned()
            .collect();
        let set: BTreeSet<&String> = row
            .names
            .iter()
            .filter(mine)
            .filter(|n| n.by != By::Planned)
            .map(|n| &n.label)
            .collect();
        let on: Vec<String> = wanted
            .tagged
            .iter()
            .filter(|l| !set.contains(l))
            .cloned()
            .collect();
        if on.is_empty() && off.is_empty() {
            return Ok(true);
        }
        if self.blocked(svc.id) {
            return Ok(false);
        }
        let key = self.key_of(svc).map_err(|_| ArrError::Unauthorized)?;
        let api = self.client(svc, &key)?;
        let Some((number, worn)) = api.title_tags(row.title).await? else {
            // Somebody took the title out there.
            row.names
                .retain(|n| n.service != svc.id || !off.contains(n));
            return Ok(true);
        };
        let all = api.tags().await?;
        let tag = |label: &str| {
            all.iter()
                .find(|t| t.name.eq_ignore_ascii_case(label))
                .map(|t| t.id)
        };
        for n in off {
            if n.by != By::Others
                && let Some(id) = tag(&n.label).filter(|id| worn.contains(id))
            {
                api.set_tag(number, id, false).await?;
            }
            row.names.retain(|x| *x != n);
        }
        for label in on {
            if on_it(&all, &label, &worn) {
                let planned = row.name(svc, &label).is_some();
                row.note(svc, &label, if planned { By::Us } else { By::Others });
                continue;
            }
            let id = match tag(&label) {
                Some(id) => id,
                None => api.make_tag(&label).await?,
            };
            api.set_tag(number, id, true).await?;
            row.note(svc, &label, By::Us);
        }
        Ok(true)
    }
}
