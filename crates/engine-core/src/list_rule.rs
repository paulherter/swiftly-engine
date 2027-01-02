//! Playlists that fill themselves: a rule (kind, genre, watched or not, order …) stands in place of entries. It is the
//! filter of a library page, kept under a name. The list is worked out whenever somebody looks, so nothing goes stale,
//! and it cannot be edited by hand.

use std::sync::Arc;

use engine_domain::{
    EngineError, Id, ItemKind, ItemQuery, ItemRow, PlaylistEntry, Resolution, Result, SortField,
    SortOrder, shuffle_key,
};
use serde::{Deserialize, Serialize};

use crate::playlists::MAX_PLAYLIST_ENTRIES;
use crate::{Core, Session};

/// Series per query of their episodes.
const SERIES: usize = 400;
/// So long a list is not worked out again when nothing changed: it is read in parts, and its card says how long it is.
const KEEP_MS: i64 = 60_000;
/// So many lists are kept.
const KEPT: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct ListRule {
    /// `movie`: films. `series`: the episodes of the series that fit.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<Id>,
    /// Genre names separated by commas; any of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub begun: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorite: Option<bool>,
    /// `uhd`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// Language codes of the sound separated by commas; any of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u32>,
}

/// The order a client names (`sort`, `order`). Titles with the same value follow by name, so pages never repeat or miss one.
pub fn named_order(
    sort: Option<&str>,
    order: Option<&str>,
    favorite: bool,
    seed: u32,
) -> Result<Vec<(SortField, SortOrder)>> {
    let bad = |why: &str| EngineError::invalid("request", why);
    let turned = match order {
        None | Some("") => None,
        Some("asc") => Some(SortOrder::Ascending),
        Some("desc") => Some(SortOrder::Descending),
        Some(_) => return Err(bad("order must be asc or desc")),
    };
    let up = || turned.unwrap_or(SortOrder::Ascending);
    let field = match sort {
        None | Some("") if turned.is_some() => return Err(bad("order needs sort")),
        None | Some("") => return Ok(Vec::new()),
        Some("name") => return Ok(vec![(SortField::SortName, up())]),
        Some("random") => return Ok(vec![(SortField::Shuffle(u64::from(seed)), up())]),
        // On the watchlist the newest is what was put there last.
        Some("latest") if favorite => SortField::DateFavorited,
        // A series stands where its newest episode puts it.
        Some("latest") => SortField::DateLastContentAdded,
        Some("rating") => SortField::CommunityRating,
        Some("year") => SortField::Year,
        Some("watched") => SortField::DateSeen,
        Some(_) => {
            return Err(bad(
                "sort must be name, latest, rating, year, watched or random",
            ));
        }
    };
    Ok(vec![
        (field, turned.unwrap_or(SortOrder::Descending)),
        (SortField::SortName, SortOrder::Ascending),
    ])
}

/// The names of a comma separated `genre`.
pub fn genre_names(genre: Option<&str>) -> Result<Vec<String>> {
    let names: Vec<String> = genre
        .iter()
        .flat_map(|g| g.split(','))
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(str::to_owned)
        .collect();
    if names.len() > 20 || names.iter().any(|n| n.chars().count() > 100) {
        return Err(EngineError::invalid("request", "genre is too long"));
    }
    Ok(names)
}

/// What `resolution` names.
pub fn resolutions(name: Option<&str>) -> Result<Vec<Resolution>> {
    match name {
        None | Some("") => Ok(Vec::new()),
        Some("uhd") => Ok(vec![Resolution::Uhd]),
        Some(_) => Err(EngineError::invalid("request", "resolution must be uhd")),
    }
}

/// What `audio` names: codes of two or three letters.
pub fn audio_codes(codes: Option<&str>) -> Result<Vec<String>> {
    let out: Vec<String> = codes
        .unwrap_or_default()
        .split(',')
        .filter(|c| !c.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let fits = |c: &String| (2..=3).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_lowercase());
    if out.len() > 8 || !out.iter().all(fits) {
        return Err(EngineError::invalid(
            "request",
            "audio takes up to 8 language codes",
        ));
    }
    Ok(out)
}

impl ListRule {
    fn query(&self) -> Result<ItemQuery> {
        let kind = match self.kind.as_str() {
            "movie" => ItemKind::Movie,
            "series" => ItemKind::Series,
            _ => {
                return Err(EngineError::invalid("rule", "kind must be movie or series"));
            }
        };
        let mut q = ItemQuery {
            library: self.library_id,
            kinds: vec![kind],
            recursive: true,
            is_favorite: self.favorite,
            is_resumable: self.begun,
            is_played: self.played,
            genres: genre_names(self.genre.as_deref())?,
            sort: named_order(
                self.sort.as_deref(),
                self.order.as_deref(),
                self.favorite == Some(true),
                self.seed.unwrap_or(0),
            )?,
            ..ItemQuery::default()
        };
        q.filter.resolutions = resolutions(self.resolution.as_deref())?;
        q.filter.audio = audio_codes(self.audio.as_deref())?;
        Ok(q)
    }

    /// As it is stored. A rule nobody can follow is refused here, not when the list is opened.
    pub(crate) fn stored(&self) -> Result<String> {
        self.query()?;
        serde_json::to_string(self).map_err(|e| EngineError::Db(e.to_string()))
    }
}

/// The order of the episodes of several series: one series after the other, unless the newest come first or all are mixed.
fn episode_order(series: &[(SortField, SortOrder)]) -> Vec<(SortField, SortOrder)> {
    match series.first() {
        Some((SortField::Shuffle(seed), o)) => vec![(SortField::Shuffle(*seed), *o)],
        Some((SortField::DateLastContentAdded, o)) => vec![
            (SortField::DateCreated, *o),
            (SortField::SeriesName, SortOrder::Ascending),
            (SortField::TrackNumber, SortOrder::Ascending),
        ],
        other => vec![
            (
                SortField::SeriesName,
                match other {
                    Some((SortField::SortName, o)) => *o,
                    _ => SortOrder::Ascending,
                },
            ),
            (SortField::TrackNumber, SortOrder::Ascending),
        ],
    }
}

/// Rows that were asked for in parts, each part in order: "mixed" and "newest first" go across all of them.
/// Series by name are in order already, as the parts are.
fn in_one_order(rows: &mut [ItemRow], sort: &[(SortField, SortOrder)]) {
    match sort.first() {
        Some((SortField::Shuffle(seed), _)) => rows.sort_by_cached_key(|r| {
            let b = r.id.as_bytes();
            let n = b
                .iter()
                .fold(0_u64, |n, x| n.rotate_left(8) ^ u64::from(*x));
            shuffle_key(n, *seed)
        }),
        Some((SortField::DateCreated, SortOrder::Descending)) => {
            rows.sort_by_key(|r| std::cmp::Reverse(r.added_at));
        }
        Some((SortField::DateCreated, _)) => rows.sort_by_key(|r| r.added_at),
        _ => {}
    }
}

impl Core {
    pub(crate) fn rule_lists(&self) -> std::sync::MutexGuard<'_, crate::RuleLists> {
        self.inner
            .rule_lists
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// What is in a list with this rule now, for this person. A mark of theirs or a change of the library asks again.
    pub(crate) fn rule_entries(
        &self,
        s: &Session,
        list: Id,
        rule: &str,
    ) -> Result<Arc<Vec<PlaylistEntry>>> {
        let key = (s.user.id, list);
        let (now, changes) = (self.now(), self.hub().library_changes());
        if let Some((at, of, by, all)) = self.rule_lists().get(&key)
            && now - at < KEEP_MS
            && *of == changes
            && by == rule
        {
            return Ok(Arc::clone(all));
        }
        let all = Arc::new(self.worked_out(s, list, rule)?);
        let mut kept = self.rule_lists();
        if kept.len() >= KEPT {
            kept.clear();
        }
        kept.insert(key, (now, changes, rule.to_owned(), Arc::clone(&all)));
        Ok(all)
    }

    /// A stored rule nobody can read gives an empty list.
    fn worked_out(&self, s: &Session, list: Id, rule: &str) -> Result<Vec<PlaylistEntry>> {
        let Ok(rule) = serde_json::from_str::<ListRule>(rule) else {
            return Ok(Vec::new());
        };
        // A library that is gone has nothing in it.
        if rule
            .library_id
            .is_some_and(|l| self.r().libraries.get(l).is_err())
        {
            return Ok(Vec::new());
        }
        let q = rule.query()?;
        let rows = if rule.kind == "series" {
            self.episodes_by_rule(s, &rule, q)?
        } else {
            self.all_visible_rows(s, q)?
        };
        Ok(self
            .one_copy_each(rows)
            .into_iter()
            .take(MAX_PLAYLIST_ENTRIES as usize)
            .enumerate()
            .map(|(i, r)| PlaylistEntry {
                id: Self::place_id(list, r.id.as_bytes()),
                pos: u32::try_from(i).unwrap_or(u32::MAX),
                item: Some(r.id),
            })
            .collect())
    }

    /// Genre, watchlist and "begun" go by the series, watched or not 4K and the language by each episode.
    fn episodes_by_rule(&self, s: &Session, rule: &ListRule, q: ItemQuery) -> Result<Vec<ItemRow>> {
        let mut episodes = ItemQuery {
            library: q.library,
            kinds: vec![ItemKind::Episode],
            recursive: true,
            // What is left of a series somebody has begun.
            is_played: q.is_played.or((rule.begun == Some(true)).then_some(false)),
            sort: episode_order(&q.sort),
            ..ItemQuery::default()
        };
        episodes
            .filter
            .resolutions
            .clone_from(&q.filter.resolutions);
        episodes.filter.audio.clone_from(&q.filter.audio);
        if q.genres.is_empty() && q.is_favorite.is_none() && q.is_resumable.is_none() {
            return self.all_visible_rows(s, episodes);
        }
        let mut series = ItemQuery {
            is_played: None,
            ..q
        };
        series.filter.resolutions.clear();
        series.filter.audio.clear();
        let series: Vec<Id> = self
            .all_visible_rows(s, series)?
            .into_iter()
            .map(|r| r.id)
            .collect();
        let mut out = Vec::new();
        for part in series.chunks(SERIES) {
            let mut e = episodes.clone();
            e.filter.below = vec![part.to_vec()];
            out.extend(self.all_visible_rows(s, e)?);
        }
        if series.len() > SERIES {
            in_one_order(&mut out, &episodes.sort);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{Id, ItemRow, SortField, SortOrder, in_one_order};

    /// Two parts of three, each newest first.
    fn rows() -> Vec<ItemRow> {
        let day = |(n, added): (usize, i64)| {
            let mut r = crate::next::tests::ep((n, &"1x1"));
            let mut id = [0; 16];
            id[15] = u8::try_from(n).unwrap_or_default();
            r.id = Id::from_bytes(id);
            r.added_at = added;
            r
        };
        [9, 5, 1, 8, 6, 2]
            .into_iter()
            .enumerate()
            .map(day)
            .collect()
    }
    fn added(rows: &[ItemRow]) -> Vec<i64> {
        rows.iter().map(|r| r.added_at).collect()
    }

    #[test]
    fn the_order_goes_across_all_parts() {
        let by = |f, o| {
            let mut r = rows();
            in_one_order(&mut r, &[(f, o)]);
            added(&r)
        };
        let (up, down) = (SortOrder::Ascending, SortOrder::Descending);
        assert_eq!(by(SortField::DateCreated, down), [9, 8, 6, 5, 2, 1]);
        assert_eq!(by(SortField::DateCreated, up), [1, 2, 5, 6, 8, 9]);
        let asked = added(&rows());
        assert_eq!(by(SortField::SeriesName, up), asked);
        let mixed = by(SortField::Shuffle(7), up);
        assert_eq!(mixed, by(SortField::Shuffle(7), up));
        assert_ne!(mixed, by(SortField::Shuffle(8), up));
        assert_ne!(mixed, asked);
    }
}
