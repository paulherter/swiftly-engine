//! Which episode comes next. One rule for the start page, the page of a series, the player and
//! `/Shows/NextUp`: the one after the episode watched last (by date), not the first gap.
//!
//! - What was already watched is stepped over, unless somebody watches again: then it is simply the
//!   next one.
//! - Seasons in order. Specials never stand in between; who is watching specials goes on with them.
//! - An episode that a double episode ("S01E01-E02") already held is not offered again.

use std::collections::HashMap;

use engine_domain::{Id, ItemKind, ItemQuery, ItemRow, Result, UserItemData, WATCHED_AGAIN_MS};

use crate::library::{aired_key, episode_no, season_no, special_airs_in};
use crate::{Core, ItemView, Session};

/// Why [`Core::series_next`] names the episode it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextMode {
    /// Nothing to go on from: from the beginning.
    Start,
    /// It is begun.
    Resume,
    /// It follows what was watched last.
    Next,
}

/// Where a series goes on.
#[derive(Debug, Clone)]
pub struct SeriesNext {
    pub episode: ItemView,
    pub mode: NextMode,
    /// Every episode of the season it stands in, in order; empty when there are more than
    /// [`SEASON_AT_ONCE`]: those are asked for page by page.
    pub season: Vec<ItemView>,
}

/// The most episodes of a season that come together with the next one.
pub const SEASON_AT_ONCE: usize = 200;

/// The episodes of one series with what one person has watched of them.
pub(crate) struct Walk {
    /// Seasons 1 and up, in order.
    regular: Vec<ItemRow>,
    /// Season 0, by number.
    specials: Vec<ItemRow>,
    /// Files without a number, in any season: they are listed, but nothing leads to them and they
    /// lead nowhere.
    named: Vec<ItemRow>,
    data: HashMap<String, UserItemData>,
}

/// What stands behind `e` in its ordered list, without what `e` holds itself: the second half of a
/// double episode that is also there alone, another copy with the same number.
fn behind<'a>(list: &'a [ItemRow], e: &ItemRow) -> impl Iterator<Item = &'a ItemRow> {
    let end = e.numbers.and_then(|n| n.end_episode).unwrap_or(0);
    let (season, last) = (season_no(e), episode_no(e).max(end));
    let from = list.iter().position(|x| x.id == e.id);
    (list.iter())
        .skip(from.map_or(list.len(), |i| i + 1))
        .filter(move |x| season_no(x) != season || episode_no(x) > last)
}

impl Walk {
    pub(crate) fn new(eps: Vec<ItemRow>, data: Vec<UserItemData>) -> Self {
        let (mut named, eps): (Vec<_>, Vec<_>) =
            (eps.into_iter()).partition(|e| e.numbers.and_then(|n| n.episode).is_none());
        named.sort_by(|a, b| (season_no(a), &a.sort_title).cmp(&(season_no(b), &b.sort_title)));
        let (mut specials, mut regular): (Vec<_>, Vec<_>) =
            eps.into_iter().partition(|e| season_no(e) == 0);
        regular.sort_by_key(|e| (season_no(e), episode_no(e)));
        specials
            .sort_by(|a, b| (episode_no(a), &a.sort_title).cmp(&(episode_no(b), &b.sort_title)));
        let data = data
            .into_iter()
            .map(|d| (d.content_key.clone(), d))
            .collect();
        Self {
            regular,
            specials,
            named,
            data,
        }
    }

    pub(crate) fn of(&self, e: &ItemRow) -> Option<&UserItemData> {
        self.data.get(&e.content_key)
    }

    fn played(&self, e: &ItemRow) -> bool {
        self.of(e).is_some_and(|d| d.played)
    }

    fn at(&self, e: &ItemRow) -> i64 {
        self.of(e).and_then(|d| d.last_played_at).unwrap_or(0)
    }

    /// The episode watched last and when. Of several with the same date (a season ticked off at
    /// once) the one furthest on; a special only when it was watched after every other.
    pub(crate) fn last(&self) -> Option<(&ItemRow, i64)> {
        self.specials
            .iter()
            .chain(&self.regular)
            .filter(|e| self.played(e))
            .max_by_key(|e| self.at(e))
            .map(|e| (e, self.at(e)))
    }

    /// What follows `e`. `again`: somebody watches it once more, so what was watched counts too.
    pub(crate) fn after(&self, e: &ItemRow, again: bool) -> Option<&ItemRow> {
        let wanted = |x: &&ItemRow| again || !self.played(x);
        if season_no(e) > 0 {
            return behind(&self.regular, e).find(wanted);
        }
        // A special that airs at a place in the series: on from there.
        if special_airs_in(e).is_some() {
            let place = aired_key(e);
            return (self.regular.iter()).find(|x| aired_key(x) > place && wanted(x));
        }
        behind(&self.specials, e)
            .find(|x| special_airs_in(x).is_none() && wanted(x))
            .or_else(|| {
                let seen = (self.regular.iter())
                    .filter(|x| self.played(x))
                    .max_by_key(|x| self.at(x));
                match seen {
                    Some(x) => self.after(x, self.seen_again(x)),
                    None => self.regular.first(),
                }
            })
    }

    /// Watched to its end more than once: a second run through the series.
    pub(crate) fn seen_again(&self, e: &ItemRow) -> bool {
        self.of(e).is_some_and(|d| d.play_count >= 2)
    }

    /// The first unwatched one, for a series nothing was watched in.
    pub(crate) fn first_open(&self) -> Option<&ItemRow> {
        self.regular.iter().find(|e| !self.played(e))
    }

    /// Where Play on the series goes: the begun episode when nothing was watched after it, else
    /// the next one, else the beginning.
    fn target(&self, again_since: i64) -> Option<(&ItemRow, NextMode)> {
        let begun = |e: &ItemRow| {
            self.of(e).is_some_and(|d| {
                let d = d.clone().one_state(ItemKind::Episode, again_since);
                !d.played && d.position_ms > 0
            })
        };
        let last = self.last();
        let open = (self.specials.iter().chain(&self.regular))
            .filter(|e| begun(e))
            .max_by_key(|e| self.at(e));
        if let Some(e) = open
            && last.is_none_or(|(_, when)| self.at(e) >= when)
        {
            return Some((e, NextMode::Resume));
        }
        if let Some((l, _)) = last
            && let Some(e) = self.after(l, self.seen_again(l))
        {
            let mode = if begun(e) {
                NextMode::Resume
            } else {
                NextMode::Next
            };
            return Some((e, mode));
        }
        (self.first_open())
            .or(self.regular.first())
            .or(self.specials.first())
            .or(self.named.first())
            .map(|e| (e, NextMode::Start))
    }
}

impl Core {
    /// Every episode of a series this person may see, with what they watched of it.
    pub(crate) fn walk(&self, s: &Session, series: Id) -> Result<Walk> {
        let eps = self.all_visible_rows(
            s,
            ItemQuery {
                parent: Some(series),
                recursive: true,
                kinds: vec![ItemKind::Episode],
                ..ItemQuery::default()
            },
        )?;
        let keys: Vec<String> = eps.iter().map(|e| e.content_key.clone()).collect();
        let data = self.r().data.get_many(s.user.id, &keys)?;
        Ok(Walk::new(eps, data))
    }

    /// [`Core::walk`] for many series at once. The rows have no files.
    pub(crate) fn walks(&self, s: &Session, series: &[Id]) -> Result<HashMap<Id, Walk>> {
        let mut out = HashMap::with_capacity(series.len());
        for some in series.chunks(100) {
            let mut q = ItemQuery {
                recursive: true,
                kinds: vec![ItemKind::Episode],
                no_files: true,
                ..ItemQuery::default()
            };
            q.filter.below = vec![some.to_vec()];
            let eps = self.all_visible_rows(s, q)?;
            let keys: Vec<String> = eps.iter().map(|e| e.content_key.clone()).collect();
            let data: HashMap<String, UserItemData> =
                (self.r().data.get_many(s.user.id, &keys)?.into_iter())
                    .map(|d| (d.content_key.clone(), d))
                    .collect();
            // Of every season the series it stands in; the bound ends a broken chain.
            let mut top: HashMap<Id, Id> = some.iter().map(|id| (*id, *id)).collect();
            let mut up: HashMap<Id, Id> = HashMap::new();
            let mut next: Vec<Id> = eps.iter().filter_map(|e| e.parent_id).collect();
            for _ in 0..4 {
                next.retain(|id| !top.contains_key(id) && !up.contains_key(id));
                next.sort_unstable();
                next.dedup();
                if next.is_empty() {
                    break;
                }
                let found = self.r().items.by_ids(&next)?;
                next = found.values().filter_map(|r| r.parent_id).collect();
                up.extend(found.values().filter_map(|r| Some((r.id, r.parent_id?))));
            }
            for id in up.keys() {
                let mut at = *id;
                for _ in 0..5 {
                    if let Some(show) = top.get(&at).copied() {
                        top.insert(*id, show);
                        break;
                    }
                    let Some(above) = up.get(&at) else { break };
                    at = *above;
                }
            }
            let mut of: HashMap<Id, Vec<ItemRow>> = HashMap::new();
            for e in eps {
                if let Some(show) = e.parent_id.and_then(|p| top.get(&p)) {
                    of.entry(*show).or_default().push(e);
                }
            }
            for (show, eps) in of {
                // The same episode may stand in two copies of a series: both need what was seen of it.
                let own = (eps.iter())
                    .filter_map(|e| data.get(&e.content_key).cloned())
                    .collect();
                out.insert(show, Walk::new(eps, own));
            }
        }
        Ok(out)
    }

    /// Where a series goes on for this person. `None` when it has no episode, `NotFound` when it is
    /// no visible series.
    pub fn series_next(&self, s: &Session, series: Id) -> Result<Option<SeriesNext>> {
        let show = self.visible_row(s, series)?;
        if show.kind != ItemKind::Series {
            return Err(engine_domain::EngineError::NotFound);
        }
        let walk = self.walk(s, show.id)?;
        let Some((row, mode)) = walk.target(self.now() - WATCHED_AGAIN_MS) else {
            return Ok(None);
        };
        let (id, parent) = (row.id, row.parent_id);
        let mut season: Vec<ItemRow> =
            (walk.named.iter().chain(&walk.specials).chain(&walk.regular))
                .filter(|e| e.parent_id == parent)
                .take(SEASON_AT_ONCE + 1)
                .cloned()
                .collect();
        let whole = season.len() <= SEASON_AT_ONCE;
        if !whole {
            season = vec![row.clone()];
        }
        let views = self.enrich(s, season, false)?;
        let Some(episode) = views.iter().find(|v| v.row.id == id).cloned() else {
            return Ok(None);
        };
        Ok(Some(SeriesNext {
            episode,
            mode,
            season: if whole { views } else { Vec::new() },
        }))
    }

    /// What the player goes on with after `episode`, which is playing. `None` at the end of the
    /// series and for anything but an episode of one.
    pub fn episode_next(&self, s: &Session, episode: Id) -> Result<Option<ItemView>> {
        let row = self.visible_row(s, episode)?;
        if row.kind != ItemKind::Episode {
            return Ok(None);
        }
        let mut up = row.parent_id;
        let mut series = None;
        // Season, then series; the bound ends a broken chain.
        for _ in 0..4 {
            let Some(id) = up else { break };
            let parent = self.visible_row(s, id)?;
            if parent.kind == ItemKind::Series {
                series = Some(parent.id);
                break;
            }
            up = parent.parent_id;
        }
        let Some(series) = series else {
            return Ok(None);
        };
        let walk = self.walk(s, series)?;
        // Seen to its end before: this is a second time.
        let again = walk.of(&row).is_some_and(|d| d.play_count >= 1);
        let Some(next) = walk.after(&row, again).cloned() else {
            return Ok(None);
        };
        Ok(self.enrich(s, vec![next], false)?.pop())
    }
}

#[cfg(test)]
#[path = "next_tests.rs"]
pub(crate) mod tests;
