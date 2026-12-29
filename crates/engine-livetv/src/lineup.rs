//! The channel line-up a person sees (LIVE-3): the stored channels with duplicates collapsed and
//! the playlist's group titles split into groups. Pure: it takes channels and returns the
//! line-up, nothing is stored. The stored rows stay one per playlist entry, so a refresh keeps
//! its ids and favourites.
//!
//! Rules (what Jellyfin leaves to the user, decided here once):
//! - Two entries are one channel when they share a guide id (`tvg-id`, case ignored), or, when
//!   neither has one, the same name (letters and digits only, case ignored) from two tuners.
//!   A repeated `tvg-id` inside one playlist is a backup stream of the same channel.
//! - The first entry in the stored order (number, then name) is the channel's id and name; the
//!   others are its alternates. The id never changes with the health of a stream, so favourites
//!   stay put; what is played is chosen by [`pick_source`].
//! - A `group-title` may name several groups, separated by `;`. A channel is in every group any
//!   of its entries names.

use std::collections::HashMap;

use engine_domain::Id;

use crate::Channel;
use crate::ingest::norm_name;

/// What is known about one stream. A channel without it is not known to be bad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// The stream did not answer.
    Dead,
    /// The stream answers only in one country.
    Geo,
}

impl Health {
    pub fn parse(s: &str) -> Option<Health> {
        match s {
            "dead" => Some(Health::Dead),
            "geo" => Some(Health::Geo),
            _ => None,
        }
    }
    pub fn word(self) -> &'static str {
        match self {
            Health::Dead => "dead",
            Health::Geo => "geo",
        }
    }
}

/// One channel of the line-up with every stored entry behind it.
#[derive(Debug, Clone)]
pub struct LineupChannel {
    /// The id of the first entry; also in `members[0]`.
    pub id: Id,
    pub number: Option<String>,
    pub name: String,
    /// Groups of all entries, in first-seen order, one spelling each.
    pub groups: Vec<String>,
    /// The entry whose logo is shown (the first one that has a usable address).
    pub logo_from: Option<Id>,
    /// All entries, the first is the channel itself.
    pub members: Vec<Channel>,
}

impl LineupChannel {
    /// The guide id of the channel: the first entry that has one. Entries that share a guide id
    /// are one channel, so a line-up channel has at most one.
    pub fn guide_id(&self) -> Option<&str> {
        self.members.iter().find_map(|m| m.guide_id.as_deref())
    }

    pub fn has_member(&self, id: Id) -> bool {
        self.members.iter().any(|m| m.id == id)
    }

    pub fn in_group(&self, group: &str) -> bool {
        self.groups.iter().any(|g| g.eq_ignore_ascii_case(group))
    }
}

/// `Kinder; Nachrichten ;` as `["Kinder", "Nachrichten"]`.
pub fn split_groups(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for g in raw.split(';') {
        let g = g.trim();
        if !g.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(g)) {
            out.push(g.to_owned());
        }
    }
    out
}

/// The line-up of channels given in guide order. The order of the result is the order of each
/// channel's first entry.
pub fn build(channels: Vec<Channel>) -> Vec<LineupChannel> {
    let mut out: Vec<LineupChannel> = Vec::new();
    let mut by_guide: HashMap<String, usize> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for ch in channels {
        let guide = ch.guide_id.as_deref().map(str::to_ascii_lowercase);
        let name = norm_name(&ch.name);
        let at = match &guide {
            Some(g) => by_guide.get(g).copied(),
            None => by_name
                .get(&name)
                // Same name only collapses across two tuners; inside one playlist it is two channels.
                .filter(|i| out[**i].members.iter().all(|m| m.tuner != ch.tuner))
                .copied(),
        };
        let i = match at {
            Some(i) => {
                add_member(&mut out[i], ch);
                i
            }
            None => {
                out.push(start(ch));
                out.len() - 1
            }
        };
        if let Some(g) = guide {
            by_guide.entry(g).or_insert(i);
        }
        if !name.is_empty() {
            by_name.entry(name).or_insert(i);
        }
    }
    out
}

fn start(ch: Channel) -> LineupChannel {
    let logo_from = crate::logo::has_logo(&ch).then_some(ch.id);
    LineupChannel {
        id: ch.id,
        number: ch.number.clone(),
        name: ch.name.clone(),
        groups: ch.group.as_deref().map(split_groups).unwrap_or_default(),
        logo_from,
        members: vec![ch],
    }
}

fn add_member(l: &mut LineupChannel, ch: Channel) {
    if l.number.is_none() {
        l.number.clone_from(&ch.number);
    }
    if l.logo_from.is_none() && crate::logo::has_logo(&ch) {
        l.logo_from = Some(ch.id);
    }
    for g in ch.group.as_deref().map(split_groups).unwrap_or_default() {
        if !l.groups.iter().any(|o| o.eq_ignore_ascii_case(&g)) {
            l.groups.push(g);
        }
    }
    l.members.push(ch);
}

/// The distinct groups with their channel counts, by name.
pub fn group_counts(lineup: &[LineupChannel]) -> Vec<(String, usize)> {
    let mut by: HashMap<String, (String, usize)> = HashMap::new();
    for l in lineup {
        for g in &l.groups {
            by.entry(g.to_ascii_lowercase())
                .or_insert_with(|| (g.clone(), 0))
                .1 += 1;
        }
    }
    let mut v: Vec<(String, usize)> = by.into_values().collect();
    v.sort_by_key(|(n, _)| n.to_lowercase());
    v
}

/// The entry to play: the asked one when it is one of the channel's entries and not dead, else
/// the first entry not known dead (geo-blocked ones last), else the first.
pub fn pick_source<'a>(
    l: &'a LineupChannel,
    health: &HashMap<Id, Health>,
    ask: Option<Id>,
) -> &'a Channel {
    let state = |m: &Channel| health.get(&m.id).copied();
    if let Some(id) = ask
        && let Some(m) = l.members.iter().find(|m| m.id == id)
        && state(m) != Some(Health::Dead)
    {
        return m;
    }
    l.members
        .iter()
        .find(|m| state(m).is_none())
        .or_else(|| l.members.iter().find(|m| state(m) == Some(Health::Geo)))
        .unwrap_or(&l.members[0])
}

/// The channel's own health: not known unless every entry is known; dead only when every entry
/// is dead, geo when at least one entry is geo-blocked and none is dead-or-fine.
pub fn channel_health(l: &LineupChannel, health: &HashMap<Id, Health>) -> Option<Health> {
    let all: Vec<Option<Health>> = l
        .members
        .iter()
        .map(|m| health.get(&m.id).copied())
        .collect();
    if all.iter().any(Option::is_none) {
        return None;
    }
    if all.contains(&Some(Health::Geo)) {
        Some(Health::Geo)
    } else {
        Some(Health::Dead)
    }
}

/// What kind of programme a guide entry is, from its categories (the words of Jellyfin's flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgramKind {
    Movie,
    Series,
    News,
    Sports,
    Kids,
    Other,
}

impl ProgramKind {
    pub fn word(self) -> &'static str {
        match self {
            ProgramKind::Movie => "movie",
            ProgramKind::Series => "series",
            ProgramKind::News => "news",
            ProgramKind::Sports => "sports",
            ProgramKind::Kids => "kids",
            ProgramKind::Other => "other",
        }
    }
}

pub fn program_kind(categories: &[String], has_episode_info: bool) -> ProgramKind {
    let has = |words: &[&str]| {
        categories.iter().any(|c| {
            let c = c.to_lowercase();
            words.iter().any(|w| c.contains(w))
        })
    };
    if has(&["movie", "film", "kino"]) {
        ProgramKind::Movie
    } else if has(&["news", "nachrichten"]) {
        ProgramKind::News
    } else if has(&["sport"]) {
        ProgramKind::Sports
    } else if has(&["kids", "children", "kinder"]) {
        ProgramKind::Kids
    } else if has_episode_info {
        ProgramKind::Series
    } else {
        ProgramKind::Other
    }
}
