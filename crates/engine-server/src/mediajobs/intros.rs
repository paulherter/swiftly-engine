//! The worker for the intros and credits of what just came: a thread of its own, so that a new
//! episode waits neither for the night nor behind the previews of a whole library, and not for a
//! night job that the end of the window stopped halfway. It asks the [`Gate`] like the other one:
//! nothing starts and a running ffmpeg stands still while the machine is busy or somebody watches.
//! Only the season that is watched goes on then, slowly, when the film needs nothing but to be read
//! ([`Gate::beside_playback`]): a new season is often watched in one go.
//! What it does not get to is found by the enqueue pass of the night as before.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Duration;

use engine_domain::{
    EngineError, Event, Id, ItemKind, ItemQuery, ItemRepo, ItemRow, JobKind, SegmentRepo,
    SegmentSource, SortField, SortOrder,
};
use engine_ffmpeg::segments;
use tokio::sync::broadcast::{Receiver, error::TryRecvError};

use super::{OFFLINE_RETRY_MS, RULE_VERSION, Worker, now_ms, usable};
use crate::gate::{DAY_MAX, Permit};

/// How often it looks for new titles.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// After a start: titles that came within this time are looked at again, for what a restart cut off.
const RECENT_MS: i64 = 14 * 24 * 3600 * 1000;
const RECENT_MAX: u32 = 500;
/// A file that can not be read yet is tried this often, one minute later, then four, sixteen ...
const TRIES: u32 = 4;

/// Play starts that are remembered: their seasons may be searched while somebody watches.
const WATCHED_MAX: usize = 8;

/// The other episodes of a season of `len`, the nearest to number `i` first: an opening changes in
/// the middle of a long season, and the first ones then have another.
pub(super) fn nearest(len: usize, i: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..len).filter(|j| *j != i).collect();
    v.sort_by_key(|j| j.abs_diff(i));
    v
}

/// What lacked a result and came today, by library.
#[derive(Default)]
pub(super) struct Arrivals {
    day: i64,
    of: HashMap<Id, HashSet<Id>>,
}

struct Retry {
    at_ms: i64,
    item: Id,
    tries: u32,
}

impl Worker {
    /// Runs until the server stops. `plays` carries the play starts.
    pub(super) fn run_intros(self, mut plays: Option<Receiver<Event>>) {
        crate::gate::lower_priority();
        let has_fp = segments::has_chromaprint(&self.ffmpeg);
        self.sleep(self.first_pass_delay);
        let mut todo: VecDeque<Id> = self.wanted(&self.recent(), has_fp, false).into();
        todo.truncate(DAY_MAX);
        let mut arrivals = Arrivals::default();
        let mut retries: Vec<Retry> = Vec::new();
        let mut watched: VecDeque<Id> = VecDeque::new();
        let mut of_watched: HashSet<Id> = HashSet::new();
        while !self.stop.load(Ordering::SeqCst) {
            let came = self.gate.take_for_intros();
            let started = played(&mut plays);
            self.arrived(&came, has_fp, &mut arrivals, &mut todo);
            // Somebody started an episode without a result: its season is next, from there on.
            for &id in &started {
                let season = self.wanted(&[id], has_fp, true);
                todo.retain(|t| !season.contains(t));
                season.into_iter().rev().for_each(|t| todo.push_front(t));
            }
            for r in retries.iter().filter(|r| r.at_ms <= now_ms()) {
                if !todo.contains(&r.item) {
                    todo.push_back(r.item);
                }
            }
            if !came.is_empty() || !started.is_empty() {
                watched.retain(|w| !started.contains(w));
                watched.extend(&started);
                watched.drain(..watched.len().saturating_sub(WATCHED_MAX));
                of_watched = watched
                    .iter()
                    .flat_map(|id| self.wanted(&[*id], has_fp, true))
                    .collect();
            }
            // The night has the rest.
            todo.truncate(DAY_MAX);
            let at = if self.gate.is_busy() || todo.is_empty() {
                None
            } else if self.gate.permit() != Permit::Hold {
                Some(0)
            } else if self.gate.beside_playback() {
                todo.iter().position(|id| of_watched.contains(id))
            } else {
                None
            };
            let next = at
                .filter(|_| self.gate.take_day_place())
                .and_then(|i| todo.remove(i));
            self.gate.set_intro_job(next.is_some());
            let Some(item) = next else {
                self.sleep(LOOK_EVERY);
                continue;
            };
            let before = retries
                .iter()
                .position(|r| r.item == item)
                .map_or(0, |i| retries.swap_remove(i).tries);
            let key = item.to_string();
            self.last_try.store(before >= TRIES, Ordering::SeqCst);
            let done = self.guarded(JobKind::Segments, &key, |w| w.segments_job(item, has_fp));
            let by_hand =
                self.job_cancel().load(Ordering::SeqCst) && !self.timed_out.load(Ordering::SeqCst);
            if matches!(done, Err(EngineError::Offline { .. })) {
                // Its drive does not answer: neither the try nor its place for today is used up.
                self.gate.give_day_place_back();
                retries.push(Retry {
                    at_ms: now_ms() + OFFLINE_RETRY_MS,
                    item,
                    tries: before,
                });
            } else if done.is_err() && by_hand {
                // "Stop" on the tasks page means all of it; the night goes on with the rest.
                todo.clear();
                retries.clear();
            } else if done.is_err() && before < TRIES {
                retries.push(Retry {
                    at_ms: now_ms() + (60_000 << (2 * before)),
                    item,
                    tries: before + 1,
                });
            }
            self.log_failed(JobKind::Segments, &key, done);
        }
        self.gate.set_intro_job(false);
    }

    /// Puts what lacks a result because of `ids` on the list, unless so much came to its library
    /// today that it is a new one: then the night has all of it.
    pub(super) fn arrived(
        &self,
        ids: &[Id],
        has_fp: bool,
        came: &mut Arrivals,
        todo: &mut VecDeque<Id>,
    ) {
        let today = self.gate.local_day();
        if came.day != today {
            *came = Arrivals {
                day: today,
                ..Arrivals::default()
            };
        }
        let wanted = self.wanted(ids, has_fp, false);
        let rows = ItemRepo::by_ids(&self.store, &wanted).unwrap_or_default();
        for id in wanted {
            let Some(row) = rows.get(&id) else {
                continue;
            };
            let of = came.of.entry(row.library_id).or_default();
            if of.len() <= DAY_MAX {
                of.insert(id);
            }
            if of.len() > DAY_MAX {
                todo.retain(|t| !of.contains(t));
            } else if !todo.contains(&id) {
                todo.push_back(id);
            }
        }
    }

    /// The newest films and episodes.
    fn recent(&self) -> Vec<Id> {
        let q = ItemQuery {
            kinds: vec![ItemKind::Movie, ItemKind::Episode],
            recursive: true,
            sort: vec![(SortField::DateCreated, SortOrder::Descending)],
            limit: RECENT_MAX,
            hide_missing: true,
            skip_total: true,
            ..ItemQuery::default()
        };
        let since = now_ms() - RECENT_MS;
        ItemRepo::query(&self.store, &q).map_or_else(
            |_| Vec::new(),
            |p| {
                p.items
                    .iter()
                    .filter(|r| r.added_at >= since)
                    .map(|r| r.id)
                    .collect()
            },
        )
    }

    /// What has to be searched because of `ids`: those of them without a result (with
    /// `whole_season` every episode of their season without one, the following ones first), and the
    /// episodes that are compared with one of these, whose result may get better.
    pub(super) fn wanted(&self, ids: &[Id], has_fp: bool, whole_season: bool) -> Vec<Id> {
        let asked: HashSet<Id> = ids.iter().copied().collect();
        let mut seen: HashSet<Id> = HashSet::new();
        let mut out = Vec::new();
        for id in ids {
            if seen.contains(id) || self.stop.load(Ordering::SeqCst) {
                continue;
            }
            let Ok(Some(row)) = ItemRepo::by_id(&self.store, *id) else {
                continue;
            };
            if !matches!(row.kind, ItemKind::Movie | ItemKind::Episode)
                || row.missing_since.is_some()
                || !self.options_of(row.library_id).intro_detection
            {
                continue;
            }
            let season = self.season_of(&row).unwrap_or_default();
            seen.extend(season.iter().map(|e| e.id));
            let new: Vec<bool> = season
                .iter()
                .map(|e| {
                    (whole_season || asked.contains(&e.id))
                        && self
                            .lacks_result(e, has_fp && season.len() > 1)
                            .unwrap_or(false)
                })
                .collect();
            let mut some: Vec<(usize, Id)> = season
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    let near = nearest(season.len(), *i).into_iter();
                    new[*i] || near.take(segments::PARTNERS).any(|j| new[j])
                })
                .map(|(i, e)| (i, e.id))
                .collect();
            if whole_season && let Some(at) = season.iter().position(|e| e.id == *id) {
                some.sort_by_key(|(i, _)| (*i < at, *i));
            }
            out.extend(some.into_iter().map(|(_, id)| id));
        }
        out
    }

    fn lacks_result(&self, row: &ItemRow, by_sound: bool) -> Result<bool, EngineError> {
        let old = |source| -> Result<bool, EngineError> {
            Ok(SegmentRepo::rule_version(&self.store, row.id, source)? < RULE_VERSION)
        };
        Ok(row.files.iter().any(usable)
            && (old(SegmentSource::Chapter)?
                || by_sound && row.kind == ItemKind::Episode && old(SegmentSource::Fingerprint)?))
    }

    /// The episodes of the row's season that are there, itself included, in their order. A film
    /// stands alone.
    pub(super) fn season_of(&self, row: &ItemRow) -> Result<Vec<ItemRow>, EngineError> {
        let parent = match row.parent_id {
            Some(p) if row.kind == ItemKind::Episode => p,
            _ => return Ok(vec![row.clone()]),
        };
        let q = ItemQuery {
            parent: Some(parent),
            kinds: vec![ItemKind::Episode],
            sort: vec![(SortField::TrackNumber, SortOrder::Ascending)],
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        let mut v = ItemRepo::query(&self.store, &q)?.items;
        v.retain(|e| e.id == row.id || e.missing_since.is_none());
        if !v.iter().any(|e| e.id == row.id) {
            v.push(row.clone());
        }
        Ok(v)
    }
}

/// The films and episodes somebody started since the last call.
fn played(plays: &mut Option<Receiver<Event>>) -> Vec<Id> {
    let mut out = Vec::new();
    while let Some(rx) = plays {
        match rx.try_recv() {
            Ok(Event::ActivityLog {
                kind,
                item: Some(id),
                ..
            }) if kind == "VideoPlayback" => out.push(id),
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Closed) => *plays = None,
        }
    }
    out
}
