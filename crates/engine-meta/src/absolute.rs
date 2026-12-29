//! Absolute episode numbers (`Show - 105`) to season and episode.
//!
//! TMDB first: an episode group of type 2 ("Absolute") lists every episode in absolute order.
//! Without one, the numbers run through the seasons in order (season 0 never counts).

use serde_json::Value;

/// TMDB's episode group type for absolute order (types: 1 air date, 2 absolute, 3 DVD, ...).
pub const GROUP_TYPE_ABSOLUTE: i64 = 2;

/// Where a map came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapSource {
    /// TMDB episode group of type 2.
    Group,
    /// Cumulative season episode counts.
    Counts,
}

/// Absolute number (1-based) to `(season, episode)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbsoluteMap {
    source: MapSource,
    entries: Vec<(u32, u32)>,
}

fn num(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

impl AbsoluteMap {
    /// The most entries a map holds. TMDB's `episode_count` is outside data: a lying count must
    /// not size the map (the longest running shows have under 10,000 episodes).
    pub const MAX_ENTRIES: usize = 20_000;

    pub fn source(&self) -> MapSource {
        self.source
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The season and episode of an absolute number; `None` when the show has fewer episodes.
    pub fn lookup(&self, abs: u32) -> Option<(u32, u32)> {
        let i = usize::try_from(abs.checked_sub(1)?).ok()?;
        self.entries.get(i).copied()
    }

    /// From `(season, episode_count)` pairs in any order. Season 0 and empty seasons are skipped.
    pub fn from_season_counts(counts: &[(u32, u32)]) -> AbsoluteMap {
        let mut sorted: Vec<(u32, u32)> = counts
            .iter()
            .copied()
            .filter(|(s, n)| *s > 0 && *n > 0)
            .collect();
        sorted.sort_by_key(|(s, _)| *s);
        let entries = sorted
            .into_iter()
            .flat_map(|(s, n)| (1..=n).map(move |e| (s, e)))
            .take(Self::MAX_ENTRIES)
            .collect();
        AbsoluteMap {
            source: MapSource::Counts,
            entries,
        }
    }

    /// From `GET /tv/{id}` (its `seasons` list with `episode_count`).
    pub fn from_tv_details(v: &Value) -> Option<AbsoluteMap> {
        let counts: Vec<(u32, u32)> = v["seasons"]
            .as_array()?
            .iter()
            .filter_map(|s| Some((num(&s["season_number"])?, num(&s["episode_count"])?)))
            .collect();
        let m = Self::from_season_counts(&counts);
        (!m.is_empty()).then_some(m)
    }

    /// From `GET /tv/episode_group/{id}`. `None` unless the answer itself says type 2 and has
    /// episodes. Groups run by their `order`, episodes inside a group by theirs; season 0 is skipped.
    pub fn from_group(v: &Value) -> Option<AbsoluteMap> {
        if v["type"].as_i64() != Some(GROUP_TYPE_ABSOLUTE) {
            return None;
        }
        let mut groups: Vec<&Value> = v["groups"].as_array()?.iter().collect();
        groups.sort_by_key(|g| g["order"].as_i64().unwrap_or(0));
        let mut entries = Vec::new();
        for g in groups {
            let mut eps: Vec<(i64, u32, u32)> = g["episodes"]
                .as_array()
                .map(|a| a.iter())
                .into_iter()
                .flatten()
                .enumerate()
                .filter_map(|(i, e)| {
                    let order = e["order"]
                        .as_i64()
                        .unwrap_or_else(|| i64::try_from(i).unwrap_or(0));
                    Some((order, num(&e["season_number"])?, num(&e["episode_number"])?))
                })
                .filter(|(_, s, _)| *s > 0)
                .collect();
            eps.sort_by_key(|(o, _, _)| *o);
            entries.extend(eps.into_iter().map(|(_, s, e)| (s, e)));
            if entries.len() >= Self::MAX_ENTRIES {
                entries.truncate(Self::MAX_ENTRIES);
                break;
            }
        }
        (!entries.is_empty()).then_some(AbsoluteMap {
            source: MapSource::Group,
            entries,
        })
    }
}

/// The id of the best type 2 group in `GET /tv/{id}/episode_groups` (the one with most episodes).
pub fn pick_absolute_group(list: &Value) -> Option<String> {
    list["results"]
        .as_array()?
        .iter()
        .filter(|g| g["type"].as_i64() == Some(GROUP_TYPE_ABSOLUTE))
        .max_by_key(|g| g["episode_count"].as_i64().unwrap_or(0))
        .and_then(|g| g["id"].as_str())
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(str::to_owned)
}
