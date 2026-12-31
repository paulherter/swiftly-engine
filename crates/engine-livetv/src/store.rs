//! What the engine stores for Live TV, as a trait (`engine-db` implements it).

use std::collections::HashMap;

use engine_domain::{Id, Result};

use crate::ingest::{ChannelRow, ProgramRow, ProgramTime};
use crate::xmltv::XmlChannel;

#[derive(Debug, Clone)]
pub struct Tuner {
    pub id: Id,
    pub name: String,
    pub source: String,
    /// "Streams may lie in my network" (see `guard`).
    pub allow_private: bool,
    /// The tuner is older than the rule that an overlay network (Tailscale) is the own network: its
    /// channels there go on. Never set for a new tuner.
    pub allow_overlay: bool,
    pub refresh_minutes: i64,
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
    pub channel_count: i64,
    /// Set for a tuner the engine made from a built-in preset (`preset::OEFFIS`); its source is
    /// `preset:<id>` and its playlist is read from the binary, never from the network.
    pub preset: Option<String>,
}

impl Tuner {
    /// How far the addresses of its playlist may reach.
    pub fn reach(&self) -> crate::guard::Reach {
        use crate::guard::Reach;
        if self.allow_private {
            Reach::Own
        } else if self.allow_overlay {
            Reach::Overlay
        } else {
            Reach::Public
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuideSource {
    pub id: Id,
    pub name: String,
    pub source: String,
    pub refresh_minutes: i64,
    pub last_ok: Option<i64>,
    pub last_error: Option<String>,
    pub program_count: i64,
    /// The built-in preset this guide belongs to, if any.
    pub preset: Option<String>,
    /// Set on a fallback: the primary guide it stands in for. A guide chain is the primary and its
    /// fallbacks ordered by `position`; the first one that gives a usable guide wins.
    pub fallback_of: Option<Id>,
    pub position: i64,
    /// A guide with fewer channels than this counts as unusable (chain members only).
    pub min_channels: i64,
}

/// How a built-in preset channel answered its last health check. Only preset channels are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Health {
    #[default]
    Unknown,
    Ok,
    /// The playlist did not answer; the channel stays in the list and is checked again.
    Dead,
    /// The broadcaster refused (403/451) and the channel is known to be Germany-only.
    Geo,
}

impl Health {
    pub fn as_str(self) -> &'static str {
        match self {
            Health::Unknown => "unknown",
            Health::Ok => "ok",
            Health::Dead => "dead",
            Health::Geo => "geo",
        }
    }
    pub fn parse(s: Option<&str>) -> Self {
        match s {
            Some("ok") => Health::Ok,
            Some("dead") => Health::Dead,
            Some("geo") => Health::Geo,
            _ => Health::Unknown,
        }
    }
}

/// Texts shown next to a channel (German, the app's own wording).
pub const NOTE_DEAD: &str = "Sender antwortet nicht";
pub const NOTE_GEO: &str = "nur in Deutschland";

#[derive(Debug, Clone)]
pub struct Channel {
    pub id: Id,
    pub tuner: Id,
    pub key: String,
    pub number: Option<String>,
    pub name: String,
    pub logo: Option<String>,
    pub group: Option<String>,
    pub url: String,
    /// Guide id: the playlist's `tvg-id`, or the one found by name.
    pub guide_id: Option<String>,
    /// The broadcaster serves this stream only inside Germany (preset channels).
    pub geo_de: bool,
    pub health: Health,
    /// When the health was last checked (ms), `None` = never.
    pub health_at: Option<i64>,
}

impl Channel {
    /// The short note a client shows: "Sender antwortet nicht" for a dead channel (it stays in the
    /// list), "nur in Deutschland" for a Germany-only one, nothing otherwise.
    pub fn note(&self) -> Option<&'static str> {
        match (self.health, self.geo_de) {
            (Health::Dead, _) => Some(NOTE_DEAD),
            (Health::Geo, _) | (_, true) => Some(NOTE_GEO),
            _ => None,
        }
    }
}

/// `id`, or one made from it when another tuner has it: the id of some tuners comes from the address
/// they were added with, and a tuner keeps its id when its address changes.
pub fn free_tuner_id(store: &dyn LiveTvStore, mut id: Id) -> Result<Id> {
    while store.tuner(id)?.is_some() {
        let mut b = [0u8; 16];
        b.copy_from_slice(&blake3::hash(id.as_bytes()).as_bytes()[..16]);
        id = Id::from_bytes(b);
    }
    Ok(id)
}

pub trait LiveTvStore: Send + Sync {
    fn tuners(&self) -> Result<Vec<Tuner>>;
    fn tuner(&self, id: Id) -> Result<Option<Tuner>>;
    fn add_tuner(&self, t: Tuner) -> Result<()>;
    /// Writes the name, the source and `allow_overlay` of a tuner that is there; its channels stay.
    fn change_tuner(&self, t: Tuner) -> Result<()>;
    fn remove_tuner(&self, id: Id) -> Result<()>;
    fn set_tuner_status(&self, id: Id, now: i64, error: Option<String>) -> Result<()>;
    fn guides(&self) -> Result<Vec<GuideSource>>;
    fn guide(&self, id: Id) -> Result<Option<GuideSource>>;
    fn add_guide(&self, g: GuideSource) -> Result<()>;
    /// Writes the name and the source of a guide that is there; its programmes stay.
    fn change_guide(&self, g: GuideSource) -> Result<()>;
    fn remove_guide(&self, id: Id) -> Result<()>;
    fn set_guide_status(&self, id: Id, now: i64, error: Option<String>) -> Result<()>;
    /// Stored hash per channel key of one tuner, without the channels its playlist left out.
    fn channel_hashes(&self, tuner: Id) -> Result<HashMap<String, String>>;
    /// Upserts keep the id of an existing channel. Removed ones are gone for every reader, but their
    /// row stays for a while (`sweep_channels`): one that comes back is the same channel.
    fn apply_channels(&self, tuner: Id, upsert: Vec<ChannelRow>, remove: Vec<String>)
    -> Result<()>;
    /// Channels of this tuner go on under another key, `(old, new)`, with their id. One whose new key is taken stays.
    fn rename_channels(&self, tuner: Id, keys: Vec<(String, String)>) -> Result<()>;
    /// The playlist of this tuner was read at `now`: deletes the channels that were missing from it
    /// for thirty days.
    fn sweep_channels(&self, tuner: Id, now: i64) -> Result<()>;
    /// Every channel in guide order (number, then name).
    fn channels(&self) -> Result<Vec<Channel>>;
    /// The channels of this tuner that its playlist does not have at the moment (kept for a while).
    fn gone_channels(&self, tuner: Id) -> Result<Vec<Channel>>;
    fn channel(&self, id: Id) -> Result<Option<Channel>>;
    /// Marks channels of one tuner as Germany-only, by stream address (preset tuners).
    fn set_channel_flags(&self, tuner: Id, geo_by_url: Vec<(String, bool)>) -> Result<()>;
    /// Notes that these channels were checked at `now` (healthy or not); their state goes through
    /// `set_channel_health`. A channel is never removed here.
    fn set_channels_checked(&self, ids: Vec<Id>, now: i64) -> Result<()>;
    /// Drops the programmes and guide channels of one source, keeps the source itself.
    fn clear_guide(&self, id: Id) -> Result<()>;
    fn set_guide_links(&self, links: Vec<(Id, String)>) -> Result<()>;
    fn program_hashes(&self, source: Id) -> Result<HashMap<Id, String>>;
    fn apply_programs(
        &self,
        source: Id,
        upsert: Vec<ProgramRow>,
        remove: Vec<Id>,
        guide_channels: Vec<XmlChannel>,
    ) -> Result<()>;
    fn guide_channels(&self) -> Result<Vec<XmlChannel>>;
    /// Programmes of the given guide ids that overlap `[min_end, max_start]`, by start.
    fn programs(
        &self,
        guide_ids: &[String],
        min_end: i64,
        max_start: i64,
        limit: u32,
    ) -> Result<Vec<ProgramRow>>;
    /// Counts all programmes of the given guide ids in that time, in the order of the ids, and returns the
    /// soonest `keep` of them all.
    fn program_times(
        &self,
        guide_ids: &[String],
        min_end: i64,
        max_start: i64,
        keep: u32,
    ) -> Result<(Vec<usize>, Vec<ProgramTime>)>;
    fn programs_by_id(&self, ids: Vec<Id>) -> Result<Vec<ProgramRow>>;
    fn program(&self, id: Id) -> Result<Option<ProgramRow>>;
    /// Earliest start and latest end over all programmes.
    fn guide_range(&self) -> Result<Option<(i64, i64)>>;
    /// What is known about channel streams: `(state, checked_at)` for the channels that were
    /// checked; `state` is `dead` or `geo`. A channel without an entry is not known to be bad.
    fn channel_health(&self) -> Result<HashMap<Id, (String, i64)>>;
    /// Sets (`dead` | `geo`) or clears (`None`) the health of one channel; an unknown channel is ignored.
    fn set_channel_health(&self, id: Id, state: Option<&str>, now: i64) -> Result<()>;
}
