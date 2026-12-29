//! Live TV (LIVE-1) use cases: who may see it, the open live streams (a channel opened for
//! playback, closed again by `LiveStreams/Close`), and the stored channels and programmes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use engine_domain::{EngineError, Id, Result};
use engine_domain::{Policy, UnratedItem};
use engine_hub::Media;
use engine_livetv::hub::Mode;
use engine_livetv::lineup::{self, Health, LineupChannel};
use engine_livetv::{Channel, LiveTvStore, ProgramRow, Tuner};

use crate::{Core, Session};

/// Most streams open at once (a tuner has few; this only bounds memory and abuse).
pub const MAX_OPEN_STREAMS: usize = 64;
/// Most streams one person keeps open; the next one closes the one that was asked for longest ago
/// (channel zapping).
pub const MAX_STREAMS_PER_USER: usize = 6;
/// An open stream nobody closed is forgotten after this long (a player that crashed).
pub const STREAM_TTL_MS: i64 = 12 * 3_600_000;
/// A viewer who asked for nothing this long does not watch any more (a playlist is asked for every
/// few seconds).
const WATCHING_MS: i64 = 60_000;

#[derive(Debug, Clone)]
pub struct OpenStream {
    pub channel: Id,
    pub user: Id,
    /// The device that opened it (empty: unknown).
    pub device: String,
    /// Its row: the address dies with the device.
    pub device_row: Option<Id>,
    pub opened_at: i64,
    /// The last request for it.
    pub seen: i64,
    /// The viewer gets the channel as HLS from the engine's feed.
    pub feed: Option<Mode>,
}

/// A channel with the tuner it belongs to.
#[derive(Debug, Clone)]
pub struct LiveSource {
    pub channel: Channel,
    pub tuner: Tuner,
    /// Set for an open stream that plays through a feed, with the person it belongs to.
    pub feed: Option<(Mode, Id)>,
    /// Who watches (person, device row), for a request to an open stream.
    pub viewer: Option<(Id, Id)>,
}

impl Core {
    /// The Live TV store and the folders a playlist or guide file may lie in. Call right after construction.
    pub fn with_livetv(mut self, store: Arc<dyn LiveTvStore>, file_dirs: Vec<PathBuf>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.livetv = Some((store, file_dirs));
        }
        self
    }

    /// Where channel logos are cached. Call right after construction.
    pub fn with_livetv_logos(mut self, dir: PathBuf) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.live_logos = Some(engine_livetv::logo::LogoCache::new(dir));
        }
        self
    }

    pub fn livetv_logos(&self) -> Option<&engine_livetv::logo::LogoCache> {
        self.inner.live_logos.as_ref()
    }

    /// The store, or `NotFound` when the area is off.
    pub fn livetv_store(&self) -> Result<&Arc<dyn LiveTvStore>> {
        self.inner
            .livetv
            .as_ref()
            .map(|(s, _)| s)
            .ok_or(EngineError::NotFound)
    }

    /// Folders a playlist or guide FILE may lie in: the data folders and every library root.
    pub fn livetv_file_roots(&self) -> Vec<PathBuf> {
        let mut out = self
            .inner
            .livetv
            .as_ref()
            .map(|(_, d)| d.clone())
            .unwrap_or_default();
        if let Ok(libs) = self.r().libraries.list() {
            out.extend(libs.into_iter().flat_map(|l| l.roots));
        }
        out
    }

    /// Live TV is on when at least one tuner has a channel.
    pub fn livetv_enabled(&self) -> bool {
        self.livetv_store()
            .ok()
            .and_then(|s| s.channels().ok())
            .is_some_and(|c| !c.is_empty())
    }

    /// One channel, when this person may see channels.
    pub fn livetv_channel(&self, s: &Session, id: Id) -> Result<Option<Channel>> {
        if self.livetv_channels_allowed(s) {
            self.livetv_channel_all(id)
        } else {
            Ok(None)
        }
    }

    /// One channel, no person asked: for the server's own work (logos), never for an answer.
    pub fn livetv_channel_all(&self, id: Id) -> Result<Option<Channel>> {
        let store = self.livetv_store()?;
        let Some(ch) = store.channel(id)? else {
            return Ok(None);
        };
        let mut one = [ch];
        if one[0].logo.is_none() {
            engine_livetv::logo::fill_from_guide(&mut one, &store.guide_channels()?);
        }
        let [ch] = one;
        Ok(Some(ch))
    }

    /// The channels this person may see, in guide order. Empty when Live TV is off.
    pub fn livetv_channels(&self, s: &Session) -> Result<Vec<Channel>> {
        if self.livetv_store().is_ok() && self.livetv_channels_allowed(s) {
            self.livetv_channels_all()
        } else {
            Ok(Vec::new())
        }
    }

    /// Every channel in guide order, no person asked; a missing playlist logo is filled from the
    /// guide's icon.
    pub fn livetv_channels_all(&self) -> Result<Vec<Channel>> {
        let store = self.livetv_store()?;
        let mut all = store.channels()?;
        if all.iter().any(|c| c.logo.is_none()) {
            engine_livetv::logo::fill_from_guide(&mut all, &store.guide_channels()?);
        }
        Ok(all)
    }

    /// Which of these channels the signed-in person marked as favourite (user data under `live:<id>`).
    pub fn livetv_favorites(
        &self,
        s: &Session,
        ids: &[Id],
    ) -> Result<std::collections::HashSet<Id>> {
        let mut out = std::collections::HashSet::new();
        for chunk in ids.chunks(500) {
            let keys: Vec<String> = chunk.iter().map(|i| format!("live:{i}")).collect();
            for d in self.r().data.get_many(s.user.id, &keys)? {
                if d.is_favorite
                    && let Some(id) = d
                        .content_key
                        .strip_prefix("live:")
                        .and_then(|h| Id::from_hex(h).ok())
                {
                    out.insert(id);
                }
            }
        }
        Ok(out)
    }

    /// Marks or unmarks a channel as favourite. `Ok(false)` when there is no such channel.
    pub fn livetv_set_favorite(&self, s: &Session, channel: Id, favorite: bool) -> Result<bool> {
        // Without Live TV set up there is no channel store; the id is then a library item.
        let Ok(store) = self.livetv_store() else {
            return Ok(false);
        };
        if !self.livetv_channels_allowed(s) || store.channel(channel)?.is_none() {
            return Ok(false);
        }
        let key = format!("live:{channel}");
        let now = self.now();
        let _lock = self.user_data_lock();
        let mut d = self
            .r()
            .data
            .get(s.user.id, &key)?
            .unwrap_or_else(|| engine_domain::UserItemData::new(s.user.id, key, now));
        d.is_favorite = favorite;
        d.updated_at = now;
        self.r().data.set(d)?;
        Ok(true)
    }

    /// Guide programmes, when this person may see them.
    pub fn livetv_programs(
        &self,
        s: &Session,
        guide_ids: &[String],
        min_end: i64,
        max_start: i64,
        limit: u32,
    ) -> Result<Vec<ProgramRow>> {
        let Ok(store) = self.livetv_store() else {
            return Ok(Vec::new());
        };
        if !self.livetv_programs_allowed(s) {
            return Ok(Vec::new());
        }
        store.programs(guide_ids, min_end, max_start, limit)
    }

    /// One programme by id, when this person may see programmes.
    pub fn livetv_program(&self, s: &Session, id: Id) -> Result<Option<ProgramRow>> {
        let store = self.livetv_store()?;
        if !self.livetv_programs_allowed(s) {
            return Ok(None);
        }
        store.program(id)
    }

    /// Registers one open stream of `channel` and returns its id. A channel the person may not see
    /// does not exist for them; playing also needs the playback right and an open schedule.
    pub fn live_stream_open(&self, s: &Session, channel: Id) -> Result<(String, LiveSource)> {
        self.livetv_store()?;
        if !self.livetv_channels_allowed(s) {
            return Err(EngineError::NotFound);
        }
        self.require_playback(s)?;
        let source = self.live_source(channel)?;
        let now = self.now();
        let mut map = self
            .inner
            .live_streams
            .lock()
            .map_err(|_| EngineError::Io("lock".into()))?;
        let id = new_stream_id();
        register_stream(&mut map, id.clone(), s.user.id, channel, now)?;
        if let Some(o) = map.get_mut(&id) {
            o.device.clone_from(&s.device.device_id);
            o.device_row = Some(s.device.id);
        }
        Ok((id, source))
    }

    /// The channel behind an open stream of this person. The rights are asked again on every
    /// request, so an address opened before a limit was set dies with it.
    pub fn live_stream_get(&self, s: &Session, stream: &str) -> Result<LiveSource> {
        let (ch, feed) = {
            let mut map = self
                .inner
                .live_streams
                .lock()
                .map_err(|_| EngineError::Io("lock".into()))?;
            let o = map.get_mut(stream).ok_or(EngineError::NotFound)?;
            if o.user != s.user.id && !s.is_admin() {
                return Err(EngineError::NotFound);
            }
            o.seen = self.now();
            (o.channel, o.feed.map(|m| (m, o.user)))
        };
        if !self.livetv_channels_allowed(s) {
            return Err(EngineError::NotFound);
        }
        self.require_playback(s)?;
        let source = self.live_source(ch)?;
        Ok(LiveSource {
            feed,
            viewer: Some((s.user.id, s.device.id)),
            ..source
        })
    }

    /// A channel with its tuner.
    fn live_source(&self, id: Id) -> Result<LiveSource> {
        let store = self.livetv_store()?;
        let channel = store.channel(id)?.ok_or(EngineError::NotFound)?;
        let tuner = store.tuner(channel.tuner)?.ok_or(EngineError::NotFound)?;
        Ok(LiveSource {
            channel,
            tuner,
            feed: None,
            viewer: None,
        })
    }

    /// Lets go of one stream (idempotent).
    pub fn live_stream_close(&self, s: &Session, stream: &str) {
        if let Ok(mut map) = self.inner.live_streams.lock()
            && map
                .get(stream)
                .is_some_and(|o| o.user == s.user.id || s.is_admin())
        {
            map.remove(stream);
            drop(map);
            if let Some(hub) = &self.inner.live_feeds {
                hub.leave(stream);
            }
        }
    }

    /// Forgets the open streams of these device rows (revoked): their signed addresses end too.
    pub(crate) fn drop_live_streams(&self, devices: &[Id]) {
        let Ok(mut map) = self.inner.live_streams.lock() else {
            return;
        };
        let gone: Vec<String> = map
            .iter()
            .filter(|(_, o)| o.device_row.is_some_and(|d| devices.contains(&d)))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &gone {
            map.remove(id);
        }
        drop(map);
        if let Some(hub) = &self.inner.live_feeds {
            for id in &gone {
                hub.leave(id);
            }
        }
    }

    /// How many devices watch a channel right now. A stream nobody closed (a crashed player, an app
    /// that only looked) stays open for hours and does not count.
    pub fn live_viewers(&self) -> usize {
        let open: Vec<OpenStream> = match self.inner.live_streams.lock() {
            Ok(m) => m.values().cloned().collect(),
            Err(_) => return 0,
        };
        // One endless answer asks only once; it runs as long as somebody listens.
        watching(&open, self.now(), |user, device| {
            let running = self.inner.hub.streams(user);
            running
                .iter()
                .any(|x| x.device == device && x.media == Media::Live)
        })
    }
}

fn watching(open: &[OpenStream], now: i64, endless: impl Fn(Id, Id) -> bool) -> usize {
    open.iter()
        .filter(|o| now - o.seen < WATCHING_MS || o.device_row.is_some_and(|d| endless(o.user, d)))
        .map(|o| (o.user, o.device_row))
        .collect::<HashSet<_>>()
        .len()
}

/// Adds an open stream. Expired ones go first; a person at their cap loses the stream nobody asked
/// for longest (zapping closes nothing on the client), so one person never uses up the shared limit
/// and a channel that runs on another device of theirs stays.
fn register_stream(
    map: &mut std::collections::HashMap<String, OpenStream>,
    id: String,
    user: Id,
    channel: Id,
    now: i64,
) -> Result<()> {
    map.retain(|_, v| now - v.opened_at < STREAM_TTL_MS);
    let mut mine: Vec<(String, i64)> = map
        .iter()
        .filter(|(_, v)| v.user == user)
        .map(|(k, v)| (k.clone(), v.seen))
        .collect();
    if mine.len() >= MAX_STREAMS_PER_USER {
        mine.sort_by_key(|(_, at)| *at);
        let excess = mine.len() + 1 - MAX_STREAMS_PER_USER;
        for (k, _) in mine.into_iter().take(excess) {
            map.remove(&k);
        }
    }
    if map.len() >= MAX_OPEN_STREAMS {
        return Err(EngineError::Busy {
            retry_after: std::time::Duration::from_secs(5),
        });
    }
    map.insert(
        id,
        OpenStream {
            channel,
            user,
            device: String::new(),
            device_row: None,
            opened_at: now,
            seen: now,
            feed: None,
        },
    );
    Ok(())
}

// ---- the person's Live TV (LIVE-3): line-up, favourites, signed streams ----------------------

/// A random key per process: the signature of a live stream address. Streams live in memory only,
/// so a signature that dies with the process loses nothing.
fn sig_key() -> &'static [u8; 32] {
    static KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        let mut k = [0u8; 32];
        rand::Rng::fill(&mut rand::rng(), &mut k);
        k
    })
}

fn hides(p: &Policy, what: UnratedItem) -> bool {
    p.unrated_groups().contains(&what)
}

fn sig_of(stream: &str) -> blake3::Hash {
    blake3::keyed_hash(sig_key(), stream.as_bytes())
}

/// Seals one address a playlist of `stream` names, as `(u, k)` of the segment route. `u` is the
/// address in a form only the engine reads; `k` proves that the engine made it: only addresses it wrote into a playlist itself come back, whatever host they lie on.
pub fn seal_stream_target(stream: &str, url: &str) -> (String, String) {
    use std::fmt::Write;
    let k = target_hash(stream, url);
    let mut bytes = url.as_bytes().to_vec();
    mask(&k, &mut bytes);
    let mut u = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(u, "{b:02x}");
    }
    (u, k.to_hex().to_string())
}

/// The names of the segment route. A sealed address hides what it points at, but players built on a
/// newer ffmpeg only open a playlist line whose path ends like a media file.
const SEGMENT_FILES: [&str; 10] = [
    "seg.ts", "seg.m4s", "seg.mp4", "seg.m4a", "seg.m4v", "seg.aac", "seg.ac3", "seg.mp3",
    "seg.vtt", "seg.m3u8",
];

/// The file name the segment route gets for this address: its own ending if it is a known one, else
/// that of a transport stream, what stations send most.
pub fn segment_file(url: &str) -> &'static str {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let end = path.rsplit('/').next().and_then(|f| f.rsplit_once('.'));
    end.and_then(|(_, e)| {
        SEGMENT_FILES
            .into_iter()
            .find(|f| f["seg.".len()..].eq_ignore_ascii_case(e))
    })
    .unwrap_or("seg.ts")
}

/// Whether this is a name of the segment route (`seg` alone: playlists of an older version).
pub fn is_segment_file(name: &str) -> bool {
    name == "seg" || SEGMENT_FILES.contains(&name)
}

/// The address `seal_stream_target` sealed for this stream; `None` for anything else.
pub fn open_stream_target(stream: &str, u: &str, k: &str) -> Option<String> {
    let k = blake3::Hash::from_hex(k).ok()?;
    if !u.len().is_multiple_of(2) || !u.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = (0..u.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(u.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    mask(&k, &mut bytes);
    let url = String::from_utf8(bytes).ok()?;
    // `Hash` equality is constant time.
    (k == target_hash(stream, &url)).then_some(url)
}

/// Lays the key stream of `k` over the bytes (the same call takes it off again). `k` depends on the
/// whole address, so no two addresses share a key stream.
fn mask(k: &blake3::Hash, bytes: &mut [u8]) {
    let mut pad = vec![0u8; bytes.len()];
    let mut h = blake3::Hasher::new_keyed(sig_key());
    // Neither a stream id nor `stream\nurl` begins like this.
    h.update(b"pad\n").update(k.as_bytes());
    h.finalize_xof().fill(&mut pad);
    for (b, p) in bytes.iter_mut().zip(pad) {
        *b ^= p;
    }
}

fn target_hash(stream: &str, url: &str) -> blake3::Hash {
    // A stream id holds no `\n`, so no pair reads as another one (nor as a bare stream id).
    blake3::keyed_hash(sig_key(), format!("{stream}\n{url}").as_bytes())
}

impl Core {
    /// May this person see Live TV channels at all? They need the Live TV right. Channels carry no
    /// age rating, so a person who hides unrated channels sees none; an age limit does that by
    /// itself, unless the account came from Jellyfin without that block (`Policy::unrated_groups`).
    pub fn livetv_channels_allowed(&self, s: &Session) -> bool {
        self.authorize_live_tv(s).is_ok() && !hides(&s.user.policy, UnratedItem::LiveTvChannel)
    }

    /// May this person see guide programmes? The channels, and the same rule for `LiveTvProgram`.
    pub fn livetv_programs_allowed(&self, s: &Session) -> bool {
        self.livetv_channels_allowed(s) && !hides(&s.user.policy, UnratedItem::LiveTvProgram)
    }

    /// What is known about channel streams (`dead`, `geo`); empty when Live TV is off.
    pub fn livetv_health(&self) -> Result<HashMap<Id, Health>> {
        let Ok(store) = self.livetv_store() else {
            return Ok(HashMap::new());
        };
        Ok(store
            .channel_health()?
            .into_iter()
            .filter_map(|(id, (state, _))| Some((id, Health::parse(&state)?)))
            .collect())
    }

    /// The channels this person may see, duplicates collapsed, in guide order. Empty when Live TV
    /// is off or the person may not see channels.
    pub fn livetv_lineup(&self, s: &Session) -> Result<Vec<LineupChannel>> {
        Ok(lineup::build(self.livetv_channels(s)?))
    }

    /// The line-up channel that has `id` among its entries (the id of an alternate works too).
    pub fn livetv_lineup_channel(&self, s: &Session, id: Id) -> Result<Option<LineupChannel>> {
        Ok(self
            .livetv_lineup(s)?
            .into_iter()
            .find(|l| l.has_member(id)))
    }

    /// The line-up channels this person marked as favourite (any entry marked counts).
    pub fn livetv_lineup_favorites(
        &self,
        s: &Session,
        lineup: &[LineupChannel],
    ) -> Result<HashSet<Id>> {
        let ids: Vec<Id> = lineup
            .iter()
            .flat_map(|l| l.members.iter().map(|m| m.id))
            .collect();
        let marked = self.livetv_favorites(s, &ids)?;
        Ok(lineup
            .iter()
            .filter(|l| l.members.iter().any(|m| marked.contains(&m.id)))
            .map(|l| l.id)
            .collect())
    }

    /// Marks or unmarks a line-up channel. Unmarking clears every entry, so a mark made on an
    /// alternate (a Jellyfin app) does not stay behind.
    pub fn livetv_set_lineup_favorite(
        &self,
        s: &Session,
        l: &LineupChannel,
        favorite: bool,
    ) -> Result<()> {
        if favorite {
            self.livetv_set_favorite(s, l.id, true)?;
        } else {
            for m in &l.members {
                self.livetv_set_favorite(s, m.id, false)?;
            }
        }
        Ok(())
    }

    /// Opens the channel for playback: picks the entry (see `lineup::pick_source`), registers an
    /// open stream and signs its address. `ask` names an entry the person chose.
    pub fn livetv_open(
        &self,
        s: &Session,
        l: &LineupChannel,
        ask: Option<Id>,
    ) -> Result<LiveOpened> {
        let health = self.livetv_health()?;
        let pick = lineup::pick_source(l, &health, ask).id;
        let (stream, source) = self.live_stream_open(s, pick)?;
        let sig = format!("{}", sig_of(&stream).to_hex());
        Ok(LiveOpened {
            stream,
            sig,
            source,
            expires_at: self.now() + STREAM_TTL_MS,
        })
    }

    /// The channel behind a signed live stream address. Order: stream exists, signature (constant
    /// time), owner still enabled and still allowed to see channels and to play now. Every failure is
    /// `Unauthenticated`, except from outside for somebody who may use the server only at home.
    pub fn live_stream_verify(
        &self,
        stream: &str,
        sig: &str,
        place: impl Into<crate::Place>,
    ) -> Result<LiveSource> {
        let given = blake3::Hash::from_hex(sig).map_err(|_| EngineError::Unauthenticated)?;
        // `Hash` equality is constant time.
        if given != sig_of(stream) {
            return Err(EngineError::Unauthenticated);
        }
        let (user, device, channel, feed) = {
            let mut map = self
                .inner
                .live_streams
                .lock()
                .map_err(|_| EngineError::Io("lock".into()))?;
            let o = map.get_mut(stream).ok_or(EngineError::Unauthenticated)?;
            let now = self.now();
            if now - o.opened_at >= STREAM_TTL_MS {
                return Err(EngineError::Unauthenticated);
            }
            o.seen = now;
            (o.user, o.device_row, o.channel, o.feed.map(|m| (m, o.user)))
        };
        let user = self
            .r()
            .users
            .get(user)?
            .filter(|u| !u.policy.is_disabled)
            .ok_or(EngineError::Unauthenticated)?;
        let p = &user.policy;
        if hides(p, UnratedItem::LiveTvChannel)
            || !(p.is_administrator || p.enable_live_tv_access)
            || !p.enable_media_playback
            || !self.schedule_open(p)
        {
            return Err(EngineError::Unauthenticated);
        }
        self.may_be_at(&user, place.into())?;
        let source = self.live_source(channel).map_err(|e| match e {
            EngineError::NotFound => EngineError::Unauthenticated,
            e => e,
        })?;
        Ok(LiveSource {
            feed,
            viewer: device.map(|d| (user.id, d)),
            ..source
        })
    }
}

/// A channel opened for playback.
#[derive(Debug, Clone)]
pub struct LiveOpened {
    pub stream: String,
    /// The signature of the stream address (hex).
    pub sig: String,
    pub source: LiveSource,
    pub expires_at: i64,
}

fn new_stream_id() -> String {
    let mut b = [0u8; 16];
    rand::Rng::fill(&mut rand::rng(), &mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uid(n: u8) -> Id {
        Id::from_bytes([n; 16])
    }

    #[test]
    fn one_person_zapping_never_blocks_another() {
        let mut map = std::collections::HashMap::new();
        for i in 0..100 {
            register_stream(&mut map, format!("a{i}"), uid(1), uid(9), i).unwrap();
        }
        assert_eq!(map.len(), MAX_STREAMS_PER_USER);
        assert!(map.contains_key("a99"), "the newest stream stays");
        assert!(!map.contains_key("a93"), "the oldest ones went");
        register_stream(&mut map, "b0".into(), uid(2), uid(9), 200).unwrap();
        assert!(map.contains_key("b0"));
    }

    #[test]
    fn zapping_on_the_phone_leaves_the_channel_on_the_television() {
        let mut map = std::collections::HashMap::new();
        register_stream(&mut map, "tv".into(), uid(1), uid(9), 0).unwrap();
        for i in 1..20 {
            // The television asks for its playlist all the time.
            map.get_mut("tv").unwrap().seen = i * 1000;
            register_stream(&mut map, format!("p{i}"), uid(1), uid(9), i * 1000 - 1).unwrap();
        }
        assert!(map.contains_key("tv"));
        assert_eq!(map.len(), MAX_STREAMS_PER_USER);
    }

    #[test]
    fn only_who_watches_is_counted() {
        let mut map = std::collections::HashMap::new();
        for (id, device) in [("a", 1), ("b", 1), ("c", 2), ("d", 3)] {
            register_stream(&mut map, id.into(), uid(1), uid(9), 0).unwrap();
            map.get_mut(id).unwrap().device_row = Some(uid(device));
        }
        let count = |now, endless: u8| {
            let open: Vec<OpenStream> = map.values().cloned().collect();
            watching(&open, now, |_, d| d == uid(endless))
        };
        // Two streams of one device are one viewer.
        assert_eq!(count(1_000, 0), 3);
        // An hour later nobody asked again: only the device with the endless answer watches.
        assert_eq!(count(3_600_000, 2), 1);
        assert_eq!(count(3_600_000, 0), 0);
    }

    #[test]
    fn a_sealed_address_opens_for_its_stream_only() {
        let url = "http://tv.example:8080/live/a/b/1_7.ts?q=ä";
        let (u, k) = seal_stream_target("s1", url);
        assert!(u.bytes().all(|b| b.is_ascii_hexdigit()) && u.len() == url.len() * 2);
        assert_eq!(open_stream_target("s1", &u, &k).as_deref(), Some(url));
        assert_eq!(open_stream_target("s2", &u, &k), None);
        // Another address, another key, or a readable address are refused.
        let (other, k2) = seal_stream_target("s1", "http://tv.example:8080/other");
        assert_eq!(open_stream_target("s1", &other, &k), None);
        assert_eq!(open_stream_target("s1", &u, &k2), None);
        for bad in ["", "0", "zz", "http://tv.example/", "ä0"] {
            assert_eq!(open_stream_target("s1", bad, &k), None, "{bad}");
        }
        assert_eq!(open_stream_target("s1", &u, ""), None);
    }

    #[test]
    fn a_segment_address_ends_like_its_file() {
        for (url, want) in [
            ("http://tv.example/a/seg1.ts", "seg.ts"),
            ("http://tv.example/a/seg1.TS?token=x.mp4", "seg.ts"),
            ("http://tv.example/a/init.mp4", "seg.mp4"),
            ("http://tv.example/a/1.m4s#x", "seg.m4s"),
            ("http://tv.example/a/low.m3u8?b=1", "seg.m3u8"),
            // No ending, or one no player knows.
            ("http://tv.example/a.mp4/chunk", "seg.ts"),
            ("http://tv.example/get.php?u=1", "seg.ts"),
            ("", "seg.ts"),
        ] {
            assert_eq!(segment_file(url), want, "{url}");
            assert!(is_segment_file(segment_file(url)));
        }
        assert!(is_segment_file("seg"));
        for bad in ["seg.", "seg.php", "stream.ts", "seg0.ts", ""] {
            assert!(!is_segment_file(bad), "{bad}");
        }
    }

    #[test]
    fn many_people_still_hit_the_global_limit() {
        let mut map = std::collections::HashMap::new();
        for i in 0..MAX_OPEN_STREAMS {
            let u = uid(i as u8 + 1);
            register_stream(&mut map, format!("s{i}"), u, uid(9), 0).unwrap();
        }
        let r = register_stream(&mut map, "x".into(), uid(200), uid(9), 1);
        assert!(matches!(r, Err(EngineError::Busy { .. })));
    }
}
