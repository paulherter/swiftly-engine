//! The Lidarr side of music requests: the admin's connection (one Lidarr, stored as a setting with
//! the key sealed), sending approved requests, and the status sync. An approved album or artist
//! request is added to Lidarr and searched; the request turns available when OUR library holds
//! the album, matched by MusicBrainz id (Lidarr's own "has files" is only a hint).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    MusicAvailabilityRepo, MusicRequest, MusicRequestFilter, MusicRequestKind,
};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, Result};
use serde::{Deserialize, Serialize};

use super::MusicRequests;
use super::one_song::{Single, TOOK_ANOTHER};
use super::shelf::Shelf;
use super::stuck::NOTHING_FOUND;
use crate::Actor;
use crate::arr::{ArrError, ArrStatus, Named, RootFolder};
use crate::crypto::Seal;
use crate::lidarr::{
    AddAlbum, AddArtist, AlbumStop, ArtistOn, ArtistStop, BUSY_TEXT, LidarrApi, LidarrConnector,
    MONITOR_NEW_OPTIONS, MONITOR_OPTIONS, Opens, Settle, Step, busy, user_text, wants_albums,
};
use crate::mask_key;
use crate::net::parse_base_url;

pub(super) mod alone;
mod name_tags;
use alone::One;

const KEY: &str = "music_requests.lidarr";
const STATE_KEY: &str = "music_requests.lidarr.state";
const AAD: &[u8] = b"music-lidarr";
pub(super) const NOTE_MAX: usize = 300;
/// So many requests one read brings, and Lidarr is asked about in one round.
const BATCH: u32 = 200;
const AWAY_TEXT: &str = "Lidarr ist nicht erreichbar. Es wird später noch mal versucht.";
/// A request that was just sent is not called "dropped by Lidarr" before this much time passed.
const GONE_GRACE_MS: i64 = 5 * 60_000;
/// First and longest pause after a failed call (Unix ms), doubled each time.
const BACKOFF_FIRST_MS: i64 = 30_000;
const BACKOFF_MAX_MS: i64 = 15 * 60_000;
/// Albums Lidarr answers with an error before a round leaves the rest for the next one.
const TROUBLE_MAX: usize = 3;
/// A download Lidarr grabbed shows up in its queue within this time, or it is over already.
const LISTED_MS: i64 = 5 * 60_000;
/// Something Lidarr was told to add and never confirmed is there within this time, or it did not take it.
const ADDED_MS: i64 = 10 * 60_000;

/// What the music requests need to talk to Lidarr; set with [`MusicRequests::with_lidarr`].
#[derive(Clone)]
pub(super) struct LidarrWiring {
    pub connector: Arc<dyn LidarrConnector>,
    pub seal: Seal,
    pub avail: Arc<dyn MusicAvailabilityRepo>,
    /// (consecutive failures, no new call before this Unix ms)
    pub backoff: Arc<Mutex<(u32, i64)>>,
    /// What keeps everything waiting, in the words of the request that met it.
    pub why: Arc<Mutex<String>>,
    /// The same for one request Lidarr has trouble with while it answers otherwise.
    pub waits: Arc<Mutex<HashMap<engine_domain::Id, (u32, i64)>>>,
    /// When Lidarr was last asked whether an album is one to wait for (`stuck`).
    pub looked: Arc<Mutex<HashMap<engine_domain::Id, i64>>>,
    /// When a download Lidarr did not take was last looked at (`one_song`), by its id.
    pub sorted: Arc<Mutex<HashMap<String, i64>>>,
    /// The song a request waits for: asked for once while Lidarr has the same files of the single (`one_song`).
    pub singles: Arc<Mutex<HashMap<engine_domain::Id, Single>>>,
    /// Whose turn it is when more requests are open than Lidarr is asked about in one round.
    pub turn: Arc<AtomicUsize>,
    /// The tags with who asked could not be set: failures in a row, and no new try before this Unix ms (`name_tags`).
    pub tags_rest: Arc<Mutex<(u32, i64)>>,
    /// Serializes read-modify-write of the job state.
    pub lock: Arc<Mutex<()>>,
}

/// A download Lidarr grabbed for an artist shows up in its queue within this time.
const ARTIST_LISTED_MS: i64 = 2 * 60_000;

/// A request's place in Lidarr, for the look at what waits (`stuck`).
pub(super) struct Part {
    pub album: i64,
    pub artist: Option<i64>,
    /// Our search is over and took nothing.
    pub brought_nothing: bool,
    /// How often we searched again since the send, and when last (Unix ms).
    pub again: Option<(u32, i64)>,
    /// What came was not the song: what is said when nothing better comes.
    pub why: Option<String>,
    /// The song may be here already, and that was not looked at yet. Since when (Unix ms).
    pub look: Option<i64>,
}

/// What Lidarr does for one request, so that a delete ends exactly that.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Job {
    /// The Lidarr these numbers belong to.
    url: String,
    mbid: String,
    /// 0 for an artist.
    album: i64,
    #[serde(default)]
    artist: Option<ArtistJob>,
    /// The artist of an album; `None`: sent by an older version, which left the artist off.
    #[serde(default)]
    of: Option<i64>,
    /// We switched the artist on.
    #[serde(default)]
    artist_on: Option<ArtistOn>,
    /// What we switched on was seen on with no refresh running that could undo it.
    #[serde(default)]
    settled: bool,
    #[serde(default)]
    search: Option<i64>,
    #[serde(default)]
    switched_on: bool,
    /// The download ids our search brought; `None` until it is over.
    #[serde(default)]
    grabs: Option<Vec<String>>,
    /// How often we searched again because nothing was found, and when last (Unix ms).
    #[serde(default)]
    again: Option<(u32, i64)>,
    /// Deleted: when Lidarr was first told to end it (Unix ms).
    #[serde(default)]
    stopped_at: Option<i64>,
    /// We gave the song of a single its file: with it the request is done, whatever else is on that edition.
    #[serde(default)]
    song: bool,
    /// The place (edition, track) Lidarr was told to put a file for the song in. It may do so long after we stopped waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    place: Option<(i64, i64)>,
    /// Why the last file that came was not the song, and how many were not.
    #[serde(default)]
    why: Option<String>,
    #[serde(default)]
    turned: u32,
    /// The song may be in the library already: nothing is searched before that was looked at. Since when (Unix ms).
    #[serde(default)]
    look: Option<i64>,
    /// One song was asked for, and this album is the way to it (`alone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    one: Option<One>,
}

impl Job {
    /// The same music, asked for once more: what `old` switched on belongs to this one now.
    fn take_over(&mut self, old: &Job) {
        if self.url != old.url || self.mbid != old.mbid {
            return;
        }
        self.switched_on |= old.switched_on;
        self.of = self.of.or(old.of);
        // The first look saw how it was before us.
        self.artist_on = old.artist_on.clone().or(self.artist_on.take());
        if let (Some(n), Some(o)) = (&mut self.artist, &old.artist) {
            n.albums = match (n.albums.take(), &o.albums) {
                (Some(mut a), Some(b)) => {
                    let more: Vec<i64> = b.iter().filter(|i| !a.contains(i)).copied().collect();
                    a.extend(more);
                    Some(a)
                }
                _ => None,
            };
        }
    }

    /// The downloads that came for it.
    fn downloads(&self) -> Vec<String> {
        let mut l = self.grabs.clone().unwrap_or_default();
        for d in self.one.iter().flat_map(|o| &o.loads) {
            if !l.contains(d) {
                l.push(d.clone());
            }
        }
        l
    }

    /// Lidarr's id of the artist, of an album request too.
    fn artist_id(&self) -> Option<i64> {
        self.artist.as_ref().map(|a| a.id).or(self.of)
    }

    /// `old` ends, this one goes on with the same artist: what `old` switched on and this one
    /// needs is switched off by this one, once it ends too. `false`: it is about another artist.
    fn inherit(&mut self, old: &Job) -> bool {
        if self.url != old.url || old.artist_id().is_none() || self.artist_id() != old.artist_id() {
            return false;
        }
        let brought = old.artist.as_ref().is_some_and(|a| a.albums.is_none());
        if self.artist_on.is_none() {
            self.artist_on = old.artist_on.clone().or(brought.then(ArtistOn::brought));
        }
        match (&mut self.artist, &old.artist) {
            (None, Some(a)) => {
                self.switched_on |= a.albums.as_ref().is_none_or(|l| l.contains(&self.album));
            }
            (
                Some(ArtistJob {
                    albums: Some(l), ..
                }),
                None,
            ) if old.switched_on && !l.contains(&old.album) => {
                l.push(old.album);
            }
            _ => {}
        }
        true
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct ArtistJob {
    id: i64,
    /// The albums we switched on; `None`: we brought the artist in, so all of them.
    albums: Option<Vec<i64>>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    /// By request id.
    #[serde(default)]
    jobs: BTreeMap<String, Job>,
    /// Jobs of deleted requests that Lidarr still has to end; the key is made up.
    #[serde(default)]
    stops: BTreeMap<String, Job>,
    /// By request id: told to Lidarr to add, no answer yet.
    #[serde(default)]
    adding: BTreeMap<String, Adding>,
    /// By release group: where only the edition with a song may come, and what Lidarr went by before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pins: BTreeMap<String, alone::Was>,
}

/// Something new Lidarr was told to add. Until it answers nobody knows whether it did.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Adding {
    url: String,
    mbid: String,
    /// The artist: of an artist request, or because Lidarr did not have the artist of the album.
    artist_too: bool,
    /// A whole artist was asked for.
    whole: bool,
    /// When it was told (Unix ms).
    at: i64,
}

impl Adding {
    fn is(&self, url: &str, mbid: &str) -> bool {
        self.url == url && self.mbid == mbid
    }
}

impl State {
    /// Sent once more: what we switched on the first time is still ours.
    fn note(&mut self, id: engine_domain::Id, mut job: Job) {
        let key = id.to_string();
        if let Some(old) = self.jobs.get(&key) {
            job.take_over(old);
            if job.url == old.url && job.mbid == old.mbid {
                job.one = job.one.take().or_else(|| old.one.clone());
            }
        }
        // Lidarr has it, and we know its number.
        self.adding.retain(|_, a| !a.is(&job.url, &job.mbid));
        self.jobs.insert(key, job);
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stored {
    pub(super) url: String,
    /// Sealed API key, hex.
    key: String,
    pub(super) quality_profile_id: i64,
    metadata_profile_id: i64,
    pub(super) root_folder: String,
    monitor: String,
    monitor_new_items: String,
    enabled: bool,
    /// Who asked goes onto the artist as a tag.
    #[serde(default)]
    tag_requests: bool,
}

/// The saved connection as an admin sees it: the key only masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrView {
    pub url: String,
    pub api_key: String,
    pub quality_profile_id: i64,
    pub metadata_profile_id: i64,
    pub root_folder: String,
    pub monitor: String,
    pub monitor_new_items: String,
    pub enabled: bool,
    pub tag_requests: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LidarrInput {
    pub url: String,
    /// Left out or empty: the saved key stays (same address only).
    pub api_key: Option<String>,
    pub quality_profile_id: i64,
    pub metadata_profile_id: i64,
    pub root_folder: String,
    /// What an artist request monitors (`all`, `future`, `missing`, ...). Default `all`.
    pub monitor: Option<String>,
    /// What happens to albums the artist releases later (`all`, `new`, `none`). Default `all`.
    pub monitor_new_items: Option<String>,
    pub enabled: Option<bool>,
    /// Left out: as it is.
    pub tag_requests: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LidarrProbeInput {
    pub url: String,
    pub api_key: Option<String>,
}

/// What a connection test found: the choices the admin picks from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LidarrProbe {
    pub status: ArrStatus,
    pub quality_profiles: Vec<Named>,
    pub metadata_profiles: Vec<Named>,
    pub root_folders: Vec<RootFolder>,
}

/// What one run of the send and sync step did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct LidarrRun {
    pub sent: usize,
    pub finished: usize,
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn invalid(e: ArrError) -> EngineError {
    EngineError::invalid("lidarr", user_text(&e))
}

fn pick(opt: Option<String>, allowed: &[&str], field: &'static str) -> Result<String> {
    let v = opt
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    match v {
        None => Ok("all".into()),
        Some(v) if allowed.contains(&v.as_str()) => Ok(v),
        Some(_) => Err(EngineError::invalid(field, "not an option Lidarr knows")),
    }
}

/// A path of Lidarr's from below its root folder; under another root its last two folders and the
/// name. Lidarr on Windows writes backslashes.
pub(super) fn below(root: &str, path: &str) -> PathBuf {
    let windows = root.contains('\\') && !root.starts_with('/');
    let plain = |t: &str| {
        if windows {
            t.replace('\\', "/")
        } else {
            t.to_owned()
        }
    };
    let (root, path) = (plain(root), plain(path));
    let rest = path
        .strip_prefix(root.trim_end_matches('/'))
        .filter(|r| r.starts_with('/'));
    if let Some(r) = rest {
        return r.trim_start_matches('/').into();
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(3)..].iter().collect()
}

impl MusicRequests {
    /// Connects the Lidarr side: how to talk to it, how the key is sealed and where the library
    /// is asked. Without it the admin routes answer not found and approved requests wait.
    #[must_use]
    pub fn with_lidarr(
        mut self,
        connector: Arc<dyn LidarrConnector>,
        seal: Seal,
        avail: Arc<dyn MusicAvailabilityRepo>,
    ) -> Self {
        self.lidarr = Some(LidarrWiring {
            connector,
            seal,
            avail,
            backoff: Arc::new(Mutex::new((0, 0))),
            why: Arc::default(),
            waits: Arc::default(),
            looked: Arc::default(),
            sorted: Arc::default(),
            singles: Arc::default(),
            turn: Arc::default(),
            tags_rest: Arc::default(),
            lock: Arc::default(),
        });
        self
    }

    fn wiring(&self) -> Result<&LidarrWiring> {
        self.lidarr.as_ref().ok_or(EngineError::NotFound)
    }

    fn admin_only(&self, a: &Actor) -> Result<&LidarrWiring> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.wiring()
    }

    fn stored(&self) -> Result<Option<Stored>> {
        Ok(self
            .c
            .settings
            .get(KEY)?
            .and_then(|v| serde_json::from_value(v).ok()))
    }

    fn open_key(w: &LidarrWiring, s: &Stored) -> Option<String> {
        from_hex(&s.key).and_then(|b| w.seal.open(&b, AAD))
    }

    fn view_of(w: &LidarrWiring, s: &Stored) -> LidarrView {
        LidarrView {
            url: s.url.clone(),
            api_key: Self::open_key(w, s).map_or_else(String::new, |k| mask_key(&k)),
            quality_profile_id: s.quality_profile_id,
            metadata_profile_id: s.metadata_profile_id,
            root_folder: s.root_folder.clone(),
            monitor: s.monitor.clone(),
            monitor_new_items: s.monitor_new_items.clone(),
            enabled: s.enabled,
            tag_requests: s.tag_requests,
        }
    }

    /// Admin only: the saved connection, if any.
    pub fn lidarr_get(&self, a: &Actor) -> Result<Option<LidarrView>> {
        let w = self.admin_only(a)?;
        Ok(self.stored()?.map(|s| Self::view_of(w, &s)))
    }

    /// Admin only: saves the connection. The first save needs a key; later ones keep the saved
    /// key while the address stays the same.
    pub fn lidarr_save(&self, a: &Actor, i: LidarrInput) -> Result<LidarrView> {
        let w = self.admin_only(a)?;
        let url = parse_base_url(&i.url)
            .map_err(|m| EngineError::invalid("url", m))?
            .to_string();
        let url = url.trim_end_matches('/').to_owned();
        if i.quality_profile_id <= 0 || i.metadata_profile_id <= 0 {
            return Err(EngineError::invalid("profile", "pick the profiles first"));
        }
        let root = i.root_folder.trim().to_owned();
        if root.is_empty() || root.chars().count() > 500 || root.chars().any(char::is_control) {
            return Err(EngineError::invalid("rootFolder", "pick a root folder"));
        }
        let old = self.stored()?;
        let typed = i
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let key_blob = match (typed, &old) {
            (Some(k), _) => {
                if k.chars().count() > 200 || k.chars().any(char::is_control) {
                    return Err(EngineError::invalid("apiKey", "not a Lidarr key"));
                }
                to_hex(&w.seal.seal(k, AAD))
            }
            (None, Some(o)) if o.url == url => o.key.clone(),
            _ => return Err(EngineError::invalid("apiKey", "enter the API key")),
        };
        let s = Stored {
            url,
            key: key_blob,
            quality_profile_id: i.quality_profile_id,
            metadata_profile_id: i.metadata_profile_id,
            root_folder: root,
            monitor: pick(i.monitor, &MONITOR_OPTIONS, "monitor")?,
            monitor_new_items: pick(i.monitor_new_items, &MONITOR_NEW_OPTIONS, "monitorNewItems")?,
            enabled: i.enabled.unwrap_or(true),
            tag_requests: i
                .tag_requests
                .unwrap_or_else(|| old.as_ref().is_some_and(|o| o.tag_requests)),
        };
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())?;
        *w.backoff.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
        w.waits.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Ok(Self::view_of(w, &s))
    }

    /// Admin only: removes the connection. Requests that were sent stay as they are.
    pub fn lidarr_delete(&self, a: &Actor) -> Result<()> {
        self.admin_only(a)?;
        self.c.settings.remove(KEY)
    }

    /// Admin only: asks Lidarr who it is and what it offers. Without a typed key the saved one
    /// is used, but only for the saved address (a key never goes to another address).
    pub async fn lidarr_probe(&self, a: &Actor, i: LidarrProbeInput) -> Result<LidarrProbe> {
        let w = self.admin_only(a)?;
        let url = parse_base_url(&i.url)
            .map_err(|m| EngineError::invalid("url", m))?
            .to_string();
        let url = url.trim_end_matches('/').to_owned();
        let typed = i
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let key = match typed {
            Some(k) => k.to_owned(),
            None => self
                .stored()?
                .filter(|s| s.url == url)
                .and_then(|s| Self::open_key(w, &s))
                .ok_or_else(|| EngineError::invalid("apiKey", "enter the API key"))?,
        };
        let api = w.connector.connect(&url, &key).map_err(invalid)?;
        Ok(LidarrProbe {
            status: api.status().await.map_err(invalid)?,
            quality_profiles: api.quality_profiles().await.map_err(invalid)?,
            metadata_profiles: api.metadata_profiles().await.map_err(invalid)?,
            root_folders: api.root_folders().await.map_err(invalid)?,
        })
    }

    // ---- sending and syncing ----

    pub(super) fn blocked(w: &LidarrWiring, now: i64) -> bool {
        w.backoff.lock().unwrap_or_else(|e| e.into_inner()).1 > now
    }

    fn note_ok(w: &LidarrWiring) {
        *w.backoff.lock().unwrap_or_else(|e| e.into_inner()) = (0, 0);
    }

    fn longer(b: &mut (u32, i64), now: i64) {
        let n = b.0.saturating_add(1);
        let wait = (BACKOFF_FIRST_MS << n.saturating_sub(1).min(10)).min(BACKOFF_MAX_MS);
        *b = (n, now + wait);
    }

    fn note_fail(w: &LidarrWiring, now: i64) {
        Self::longer(
            &mut w.backoff.lock().unwrap_or_else(|e| e.into_inner()),
            now,
        );
    }

    /// A call for one request failed. Lidarr itself still answers: only this request waits, the
    /// others go on. It does not: everything waits.
    async fn note_trouble(&self, w: &LidarrWiring, api: &dyn LidarrApi, id: engine_domain::Id) {
        let up = api.status().await.is_ok();
        let now = self.now();
        if up {
            let mut all = w.waits.lock().unwrap_or_else(|e| e.into_inner());
            Self::longer(all.entry(id).or_insert((0, 0)), now);
        } else {
            Self::note_fail(w, now);
        }
    }

    fn waits(w: &LidarrWiring, id: engine_domain::Id, now: i64) -> bool {
        let all = w.waits.lock().unwrap_or_else(|e| e.into_inner());
        all.get(&id).is_some_and(|(_, until)| *until > now)
    }

    /// The saved connection when it is on and its key opens; `Err(note)` says why not.
    pub(super) fn live_config(
        &self,
        w: &LidarrWiring,
    ) -> std::result::Result<(Stored, String), &'static str> {
        let Ok(Some(s)) = self.stored() else {
            return Err(
                "Es ist kein Lidarr verbunden. Ein Admin muss es in den Einstellungen eintragen.",
            );
        };
        if !s.enabled {
            return Err(
                "Die Lidarr-Verbindung ist ausgeschaltet. Ein Admin kann sie in den Einstellungen anschalten.",
            );
        }
        match Self::open_key(w, &s) {
            Some(k) => Ok((s, k)),
            None => Err(
                "Der gespeicherte Lidarr-Schlüssel lässt sich nicht lesen. Ein Admin muss ihn neu eintragen.",
            ),
        }
    }

    /// A Lidarr is connected, switched on and its key opens.
    pub fn lidarr_live(&self) -> bool {
        self.lidarr
            .as_ref()
            .is_some_and(|w| self.live_config(w).is_ok())
    }

    /// The wide picture of an artist from the connected Lidarr, as it came. `None`: no Lidarr is connected and on, or it has none.
    /// A picture that fails says nothing about the requests: they do not wait for it, it waits with them.
    pub async fn artist_wide(&self, mbid: &str) -> Result<Option<Vec<u8>>> {
        let away = || EngineError::External {
            provider: "lidarr".into(),
        };
        let Some((w, (s, key))) = self
            .lidarr
            .as_ref()
            .and_then(|w| Some((w, self.live_config(w).ok()?)))
        else {
            return Ok(None);
        };
        if Self::blocked(w, self.now()) {
            return Err(away());
        }
        let api = w.connector.connect(&s.url, &key).map_err(|_| away())?;
        api.artist_wide(mbid).await.map_err(|_| away())
    }

    /// Free bytes in the folder new music goes to, as Lidarr says. `Err`: why nobody can tell.
    pub(super) async fn lidarr_free(&self) -> std::result::Result<Option<i64>, String> {
        let w = self.lidarr.as_ref().ok_or("")?;
        let (cfg, key) = self.live_config(w)?;
        let api = w.connector.connect(&cfg.url, &key);
        let api = api.map_err(|e| user_text(&e))?;
        let folders = api.root_folders().await.map_err(|e| user_text(&e))?;
        let here = cfg.root_folder.trim_end_matches('/');
        let mine = folders
            .into_iter()
            .find(|f| f.path.trim_end_matches('/') == here);
        Ok(mine.and_then(|f| f.free_space))
    }

    fn hold(&self, mut r: MusicRequest, note: &str) -> Result<MusicRequest> {
        if r.error.as_deref() != Some(note) {
            r.error = Some(note.chars().take(NOTE_MAX).collect());
            r.updated_at = self.now();
            if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
                return self.c.repo.get(r.id);
            }
            self.emit(r.id);
        }
        Ok(r)
    }

    fn fail(&self, mut r: MusicRequest, note: &str) -> Result<MusicRequest> {
        let was = r.state;
        self.step(&mut r, &RequestEvent::SendFailed)?;
        r.error = Some(note.chars().take(NOTE_MAX).collect());
        if !self.c.repo.update_if_state(&r, was)? {
            return self.c.repo.get(r.id);
        }
        self.emit(r.id);
        Ok(r)
    }

    /// Sends every approved request. Returns how many left the approved state.
    pub async fn dispatch_approved(&self) -> Result<usize> {
        if !self.enabled() || self.lidarr.is_none() {
            return Ok(0);
        }
        let list = self.every(Some(RequestState::Approved))?;
        if let Some(w) = &self.lidarr {
            let mut all = w.waits.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|id, _| list.iter().any(|r| r.id == *id));
        }
        let (mut n, mut trouble) = (0, 0);
        for r in list.into_iter().rev() {
            let (r, failed) = match self.send(r.id).await {
                // Deleted meanwhile: the others still go.
                Err(EngineError::NotFound) => continue,
                x => x?,
            };
            if r.state != RequestState::Approved {
                n += 1;
            }
            trouble += usize::from(failed);
            if trouble >= TROUBLE_MAX {
                break;
            }
        }
        Ok(n)
    }

    /// Sends one approved request to Lidarr. What the library has already finishes at once. No
    /// connection, a key Lidarr does not take, an unreachable or overloaded Lidarr: it stays
    /// approved with a note and is tried again later. A refusal makes it failed.
    pub async fn dispatch(&self, id: engine_domain::Id) -> Result<MusicRequest> {
        self.send(id).await.map(|(r, _)| r)
    }

    /// [`MusicRequests::dispatch`], and whether Lidarr had trouble with the request.
    async fn send(&self, id: engine_domain::Id) -> Result<(MusicRequest, bool)> {
        self.on()?;
        let w = self.wiring()?.clone();
        let ok = |r: MusicRequest| Ok((r, false));
        let r = self.c.repo.get(id)?;
        if r.state != RequestState::Approved {
            return ok(r);
        }
        if let Some(done) = self.finish_if_in_library(&w, &r).await? {
            return ok(done);
        }
        if let Some(taken) = self.slskd_adopt(&r).await? {
            return ok(taken);
        }
        // With nothing connected it waits like the others, below. slskd wakes it up when it is
        // connected later (`songs_again`).
        if r.kind == MusicRequestKind::Track && self.connected() && !self.lidarr_songs() {
            return ok(self.fail(r, super::NO_SINGLE_SONGS)?);
        }
        if self.slskd_holds(&r)? || self.usenet_holds(&r)? {
            return ok(self.c.repo.get(id)?);
        }
        let (cfg, key) = match self.live_config(&w) {
            Ok((cfg, key)) => (self.charts_quality(cfg, id), key),
            Err(note) => return ok(self.hold(r, note)?),
        };
        if Self::blocked(&w, self.now()) {
            let why = w.why.lock().unwrap_or_else(|e| e.into_inner()).clone();
            return ok(if r.error.is_none() && !why.is_empty() {
                self.hold(r, &why)?
            } else {
                r
            });
        }
        if Self::waits(&w, id, self.now()) {
            return ok(r);
        }
        let api = match w.connector.connect(&cfg.url, &key) {
            Ok(a) => a,
            Err(e) => return ok(self.fail(r, &user_text(&e))?),
        };
        if r.kind == MusicRequestKind::Track {
            return self.send_song(&w, r, &cfg, api.as_ref()).await;
        }
        let whole = r.kind != MusicRequestKind::Album;
        if !whole && let Err(e) = self.whole_again(&w, api.as_ref(), &cfg.url, &r.mbid).await {
            return self.sent_badly(&w, api.as_ref(), r, e).await;
        }
        let look = (!whole && self.song_may_be_here(&w, &r)).then(|| self.now());
        let opens = self.opens(&w, id, &cfg.url, &r.mbid, whole);
        // Also by a request that is gone by now.
        let begun = self.l_state()?.adding.into_values();
        let begun = begun
            .filter(|a| a.is(&cfg.url, &r.mbid))
            .map(|a| a.artist_too)
            .reduce(|a, b| a || b);
        let sent = match r.kind {
            MusicRequestKind::Album => api
                .add_album_told(
                    &AddAlbum {
                        mbid: r.mbid.clone(),
                        quality_profile_id: cfg.quality_profile_id,
                        metadata_profile_id: cfg.metadata_profile_id,
                        root_folder: cfg.root_folder.clone(),
                        asked: self.asked_for()?,
                        begun,
                        search: look.is_none(),
                    },
                    opens,
                )
                .await
                .map(|a| (a.id, None, a.search, a.switched_on)),
            _ => api
                .add_artist(
                    &AddArtist {
                        mbid: r.mbid.clone(),
                        quality_profile_id: cfg.quality_profile_id,
                        metadata_profile_id: cfg.metadata_profile_id,
                        root_folder: cfg.root_folder.clone(),
                        monitor: cfg.monitor.clone(),
                        monitor_new_items: cfg.monitor_new_items.clone(),
                        begun: begun.is_some(),
                    },
                    opens,
                )
                .await
                .map(|a| {
                    let artist = ArtistJob {
                        id: a.id,
                        albums: a.albums,
                    };
                    (0, Some(artist), None, true)
                }),
        };
        match sent {
            Ok((album, artist, search, switched_on)) => {
                Self::note_ok(&w);
                // Noted even when the request was deleted meanwhile: the next look ends it.
                let job = Job {
                    url: cfg.url.clone(),
                    mbid: r.mbid.clone(),
                    album,
                    artist,
                    of: None, // told before, with what was switched on
                    artist_on: None,
                    settled: false,
                    search,
                    switched_on,
                    grabs: None,
                    again: None,
                    stopped_at: None,
                    song: false,
                    place: None,
                    why: None,
                    turned: 0,
                    look,
                    one: None,
                };
                self.l_edit(&w, |s| s.note(id, job))?;
                let mut r = r;
                self.step(&mut r, &RequestEvent::Sent)?;
                r.error = None;
                if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
                    return ok(self.c.repo.get(id)?);
                }
                self.emit(id);
                ok(r)
            }
            Err(e) => self.sent_badly(&w, api.as_ref(), r, e).await,
        }
    }

    /// Lidarr did not take a request: what becomes of it, and whether Lidarr had trouble.
    async fn sent_badly(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: MusicRequest,
        e: ArrError,
    ) -> Result<(MusicRequest, bool)> {
        let out = self.after_trouble(w, api, r, e).await?;
        if let (r, true) = &out {
            *w.why.lock().unwrap_or_else(|e| e.into_inner()) = r.error.clone().unwrap_or_default();
        }
        Ok(out)
    }

    async fn after_trouble(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        r: MusicRequest,
        e: ArrError,
    ) -> Result<(MusicRequest, bool)> {
        let id = r.id;
        match e {
            e if e == busy() => {
                self.note_trouble(w, api, id).await;
                Ok((self.hold(r, BUSY_TEXT)?, true))
            }
            e if matches!(e, ArrError::Network(_))
                || e.may_be_a_proxy() && api.status().await.is_err() =>
            {
                tracing::warn!(error = %e, "sending a music request failed");
                self.note_trouble(w, api, id).await;
                let r = self.hold(r, AWAY_TEXT)?;
                Ok((r, true))
            }
            ArrError::Http(code, m) if code == 429 || code >= 500 => {
                self.note_trouble(w, api, id).await;
                let r = self.hold(r, &format!("Lidarr antwortet mit Fehler {code}. Es wird später noch mal versucht. ({m})"))?;
                Ok((r, true))
            }
            // The key was changed in Lidarr: everything waits for the new one, as films do.
            e @ ArrError::Unauthorized => {
                self.note_trouble(w, api, id).await;
                Ok((self.hold(r, &user_text(&e))?, true))
            }
            e => {
                let text = match &e {
                    ArrError::Invalid(m) => m.clone(),
                    o => user_text(o),
                };
                Ok((self.fail(r, &text)?, false))
            }
        }
    }

    /// Writes down which albums we are about to switch on, and whether the artist too: when Lidarr
    /// fails after that, the next try finds them on already and would not know they are ours.
    fn opens(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        url: &str,
        mbid: &str,
        whole: bool,
    ) -> Opens {
        let (me, w) = (self.clone(), w.clone());
        let (url, mbid) = (url.to_owned(), mbid.to_owned());
        Arc::new(move |o| {
            match o.step {
                Step::On => {}
                Step::Coming { artist_too } => {
                    let new = Adding {
                        url: url.clone(),
                        mbid: mbid.clone(),
                        artist_too,
                        whole,
                        at: me.now(),
                    };
                    let done = me.l_edit(&w, |s| s.adding.insert(id.to_string(), new));
                    return done.is_ok();
                }
                Step::Refused => {
                    let done = me.l_edit(&w, |s| s.adding.retain(|_, a| !a.is(&url, &mbid)));
                    return done.is_ok();
                }
            }
            let job = Job {
                url: url.clone(),
                mbid: mbid.clone(),
                album: o.album,
                artist: whole.then(|| ArtistJob {
                    id: o.artist,
                    albums: Some(o.albums.clone()),
                }),
                of: (!whole).then_some(o.artist),
                artist_on: o.artist_on.clone(),
                settled: false,
                search: None,
                switched_on: whole || !o.albums.is_empty(),
                grabs: None,
                again: None,
                stopped_at: None,
                song: false,
                place: None,
                why: None,
                turned: 0,
                look: None,
                one: None,
            };
            me.l_edit(&w, |s| s.note(id, job)).is_ok()
        })
    }

    /// An approved request whose album is in the library needs no Lidarr.
    async fn finish_if_in_library(
        &self,
        w: &LidarrWiring,
        r: &MusicRequest,
    ) -> Result<Option<MusicRequest>> {
        if r.kind != MusicRequestKind::Album
            || self.shelf(w.avail.as_ref(), &r.mbid).await? != Shelf::Whole
            || self.may_be_other(w, r)?
        {
            return Ok(None);
        }
        let mut r = r.clone();
        let was = r.state;
        self.step(&mut r, &RequestEvent::Library(Have::All))?;
        r.error = None;
        if !self.c.repo.update_if_state(&r, was)? {
            return Ok(Some(self.c.repo.get(r.id)?));
        }
        self.emit(r.id);
        Ok(Some(r))
    }

    /// Looks at every sent request: it is available when the library holds the album (or, for an
    /// artist, every album Lidarr knows); partly available when only some of the artist is
    /// there; failed when Lidarr has dropped it without anything in the library. One that failed
    /// goes on when Lidarr brings it after all. Returns how many changed.
    pub async fn sync_open(&self) -> Result<usize> {
        if !self.enabled() {
            return Ok(0);
        }
        let Some(w) = self.lidarr.clone() else {
            return Ok(0);
        };
        let mut open = Vec::new();
        for state in [
            RequestState::Processing,
            RequestState::PartiallyAvailable,
            RequestState::Failed,
        ] {
            open.extend(self.every(Some(state))?);
        }
        // What slskd works on is none of Lidarr's business.
        let ours = self.slskd_job_ids();
        // One that was given up is still watched in Lidarr: it may come later.
        let there = self.l_state()?.jobs;
        open.retain(|r| {
            let key = r.id.to_string();
            !ours.contains(&key) && (r.state != RequestState::Failed || there.contains_key(&key))
        });
        {
            let mut singles = w.singles.lock().unwrap_or_else(|e| e.into_inner());
            singles.retain(|id, _| open.iter().any(|r| r.id == *id));
        }
        if open.is_empty() {
            return Ok(0);
        }
        let api = match self.live_config(&w) {
            Ok((cfg, key)) if !Self::blocked(&w, self.now()) => {
                w.connector.connect(&cfg.url, &key).ok()
            }
            _ => None,
        };
        let mut changed = 0;
        let sent: Vec<_> = open
            .iter()
            // A single song has its own way (`alone`).
            .filter(|r| r.state == RequestState::Processing && r.kind != MusicRequestKind::Track)
            .map(|r| r.id)
            .collect();
        // Lidarr is asked about those only now and then.
        let now = self.now();
        let given_up: Vec<_> = open
            .iter()
            .filter(|r| r.state == RequestState::Failed && Self::look_due(&w, r.id, now))
            .map(|r| r.id)
            .collect();
        // The library is asked for all of them, Lidarr for so many a round, in turn.
        let (all, some) = (open.len(), BATCH as usize);
        let from = w.turn.fetch_add(some, Ordering::Relaxed) % all;
        for (i, r) in open.into_iter().enumerate() {
            let turn = all <= some || (i + all - from) % all < some;
            let ask = turn && (r.state != RequestState::Failed || given_up.contains(&r.id));
            // It stopped answering in this round: the others do not ask it too, each of which would double the pause.
            let api = api
                .as_deref()
                .filter(|_| ask && !Self::blocked(&w, self.now()));
            if self.sync_one(&w, api, r).await? {
                changed += 1;
            }
        }
        if let Some(api) = api.as_deref()
            && !(sent.is_empty() && given_up.is_empty())
        {
            let given_up: Vec<_> = given_up
                .into_iter()
                .filter(|id| !matches!(self.lidarr_part(*id), Ok(Some(p)) if p.album <= 0 && p.artist.is_none()))
                .collect();
            changed += self.judge_waiting(&w, api, &sent, &given_up).await?;
        }
        Ok(changed)
    }

    async fn sync_one(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        mut r: MusicRequest,
    ) -> Result<bool> {
        let was = r.state;
        let (have, gone) = match r.kind {
            MusicRequestKind::Album => {
                let mut shelf = self.shelf(w.avail.as_ref(), &r.mbid).await?;
                let (whole, gone) = match shelf {
                    Shelf::Whole => (true, false),
                    _ => {
                        let (whole, gone) = self.album_in_lidarr(w, api, &r).await;
                        // One song was asked for: an edition with more on it is not waited for.
                        let song = self.song_is_taken(w, api, &r).await?;
                        (whole || song, gone)
                    }
                };
                let mut seen = true;
                if whole {
                    match self.other_version_came(w, api, &r).await? {
                        Some(true) if r.state == RequestState::Processing => {
                            let note = format!("{NOTHING_FOUND} {TOOK_ANOTHER}");
                            return self.note_nothing(r, Some(&note));
                        }
                        // Given up: it stays so, with its reason.
                        Some(true) => return Ok(false),
                        // Only Lidarr knows, and is asked again later.
                        None if self.may_be_other(w, &r)? => return Ok(false),
                        // It could not be looked at: what Lidarr has is not linked blindly.
                        None => seen = false,
                        Some(false) => {}
                    }
                }
                if whole && shelf == Shelf::Nothing && seen && self.name_loaded(w, api, &r).await? {
                    shelf = Shelf::Later;
                }
                // Lidarr may take an edition with fewer tracks than the usual one.
                if whole && shelf != Shelf::Nothing {
                    (Some(Have::All), false)
                } else {
                    (None, gone)
                }
            }
            MusicRequestKind::Artist => {
                if w.avail.artist_in_library(&r.mbid)? {
                    let done = match api {
                        Some(a) => match a.artist_progress(&r.mbid).await {
                            Ok(p) => {
                                Self::note_ok(w);
                                p.is_some_and(|p| p.complete())
                            }
                            Err(e) => {
                                self.sync_failed(w, &e);
                                false
                            }
                        },
                        None => false,
                    };
                    (Some(if done { Have::All } else { Have::Some }), false)
                } else {
                    (None, self.artist_gone(w, api, &r).await)
                }
            }
            MusicRequestKind::Track => return self.sync_song(w, api, r).await,
        };
        if let Some(h) = have {
            let next = engine_domain::requests::transition(r.state, &RequestEvent::Library(h))
                .map_err(|e| EngineError::invalid("state", e.to_string()))?;
            if next == r.state {
                return Ok(false);
            }
            self.step(&mut r, &RequestEvent::Library(h))?;
            r.error = None;
        } else if gone
            && r.state == RequestState::Processing
            && self.now() - r.updated_at >= GONE_GRACE_MS
        {
            self.step(&mut r, &RequestEvent::SendFailed)?;
            r.error = Some(engine_domain::requests::REMOVED_IN_LIDARR.into());
        } else {
            return Ok(false);
        }
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(r.id);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// What Lidarr says about an album: it has all of it, and it does not know it (any more).
    async fn album_in_lidarr(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: &MusicRequest,
    ) -> (bool, bool) {
        let Some(api) = api else {
            return (false, false);
        };
        match api.album_progress(&r.mbid).await {
            Ok(p) => {
                Self::note_ok(w);
                (p.is_some_and(|p| p.complete()), p.is_none())
            }
            Err(e) => {
                self.sync_failed(w, &e);
                (false, false)
            }
        }
    }

    /// Lidarr writes no MusicBrainz ids into its files unless told to, and then the library does
    /// not know which album came. Lidarr knows its files: the album they became gets the id.
    /// `true` once the library holds all of them, also when their tags name another id.
    async fn name_loaded(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: &MusicRequest,
    ) -> Result<bool> {
        let (Some(api), Ok((cfg, _))) = (api, self.live_config(w)) else {
            return Ok(false);
        };
        // Beside the song its single may have others: only the song is what was asked for.
        if let Some(job) = self.l_state()?.jobs.get(&r.id.to_string())
            && let Some((file, recording)) = self.song_in_place(w, Some(api), job).await
            && !recording.is_empty()
        {
            let ours = w.avail.files_ending(&[below(&cfg.root_folder, &file)])?;
            return match ours.as_deref() {
                Some([one]) => self.song_came(w, r, one, &recording),
                _ => Ok(false),
            };
        }
        let mut song = None;
        let files = match api.album_progress(&r.mbid).await {
            Ok(Some(p)) => match api.song_there(p.id).await {
                Ok(s) => {
                    song = s;
                    api.album_files(p.id).await
                }
                Err(e) => Err(e),
            },
            Ok(None) => return Ok(false),
            Err(e) => Err(e),
        };
        let files = match files {
            Ok(f) => f,
            Err(e) => {
                self.sync_failed(w, &e);
                return Ok(false);
            }
        };
        let tails: Vec<PathBuf> = files.iter().map(|f| below(&cfg.root_folder, f)).collect();
        if tails.is_empty() {
            return Ok(false);
        }
        let Some(ours) = w.avail.files_ending(&tails)? else {
            return Ok(false);
        };
        // The file of a single may name the album in its tags, which is not to become the single.
        if let (Some(recording), [one]) = (&song, &ours[..]) {
            return self.song_came(w, r, one, recording);
        }
        w.avail.link_imported(&ours, r.kind, &r.mbid, self.now())
    }

    /// `true` only when Lidarr answered and does not have the artist.
    async fn artist_gone(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: &MusicRequest,
    ) -> bool {
        let Some(api) = api else {
            return false;
        };
        match api.artist_progress(&r.mbid).await {
            Ok(p) => {
                Self::note_ok(w);
                p.is_none()
            }
            Err(e) => {
                self.sync_failed(w, &e);
                false
            }
        }
    }

    /// Only a Lidarr that does not answer pauses the rest; an error about one album does not.
    pub(super) fn sync_failed(&self, w: &LidarrWiring, e: &ArrError) {
        if matches!(e, ArrError::Network(_)) {
            Self::note_fail(w, self.now());
            *w.why.lock().unwrap_or_else(|e| e.into_inner()) = AWAY_TEXT.into();
        }
    }

    /// One send and sync round, for the loop and for an admin who wants it now.
    pub async fn lidarr_run(&self) -> Result<LidarrRun> {
        let Some(_round) = self.round(KEY) else {
            return Ok(LidarrRun::default());
        };
        let run = LidarrRun {
            sent: self.dispatch_approved().await?,
            finished: self.sync_open().await?,
        };
        if let Some(w) = &self.lidarr {
            self.tag_artists(w).await?;
        }
        self.lidarr_follow().await?;
        Ok(run)
    }

    // ---- what is ours in Lidarr ----

    fn l_state(&self) -> Result<State> {
        Ok(self
            .c
            .settings
            .get(STATE_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// What Lidarr has of a request; `None`: it was not sent there.
    pub(super) fn lidarr_part(&self, id: engine_domain::Id) -> Result<Option<Part>> {
        let st = self.l_state()?;
        Ok(st.jobs.get(&id.to_string()).map(|j| Part {
            album: j.album,
            artist: j.artist.as_ref().map(|a| a.id),
            brought_nothing: j.grabs.as_ref().is_some_and(Vec::is_empty),
            again: j.again,
            why: j.why.clone(),
            look: j.look,
        }))
    }

    /// Did this download come because of the request? What our search brought did, and whatever comes for an album nobody
    /// watched before.
    pub(super) fn lidarr_ours(&self, id: engine_domain::Id, download: &str) -> Result<bool> {
        let st = self.l_state()?;
        Ok(st
            .jobs
            .get(&id.to_string())
            .is_some_and(|j| j.switched_on || j.grabs.iter().flatten().any(|g| g == download)))
    }

    pub(super) fn lidarr_song_taken(&self, w: &LidarrWiring, id: engine_domain::Id) -> Result<()> {
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(&id.to_string()) {
                (j.song, j.why) = (true, None);
            }
        })
    }

    /// Lidarr is told to put a file in this place next, or has one there.
    pub(super) fn lidarr_song_place(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        place: (i64, i64),
    ) -> Result<()> {
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(&id.to_string()) {
                j.place = Some(place);
            }
        })
    }

    /// What came was not the song. Answers how often that was so since the send.
    pub(super) fn lidarr_song_refused(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        why: &str,
    ) -> Result<u32> {
        let now = self.now();
        self.l_edit(w, |s| {
            s.jobs.get_mut(&id.to_string()).map_or(u32::MAX, |j| {
                j.why = Some(why.to_owned());
                j.place = None;
                j.turned = j.turned.saturating_add(1);
                // The search is over and brought nothing: from here on it is looked for now and then.
                j.grabs = Some(Vec::new());
                j.again = Some((j.again.map_or(0, |(n, _)| n), now));
                j.turned
            })
        })
    }

    /// A search that goes on at once, after a file that was not the song.
    pub(super) fn lidarr_searches(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        search: Option<i64>,
    ) -> Result<()> {
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(&id.to_string()).filter(|_| search.is_some()) {
                (j.search, j.grabs) = (search, None);
            }
        })
    }

    /// The song is not here yet: `search` looks for it.
    pub(super) fn lidarr_looked(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        search: Option<i64>,
    ) -> Result<()> {
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(&id.to_string()) {
                (j.look, j.search) = (None, search);
            }
        })
    }

    /// The song has the file we gave it, also when Lidarr took it only after we stopped waiting.
    async fn song_is_taken(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        r: &MusicRequest,
    ) -> Result<bool> {
        let mut jobs = self.l_state()?.jobs;
        let Some(job) = jobs.remove(&r.id.to_string()) else {
            return Ok(false);
        };
        if job.song {
            return Ok(true);
        }
        let there = self.song_in_place(w, api, &job).await.is_some();
        if there {
            self.lidarr_song_taken(w, r.id)?;
        }
        Ok(there)
    }

    /// The file in the place we chose for the song, and its recording.
    async fn song_in_place(
        &self,
        w: &LidarrWiring,
        api: Option<&dyn LidarrApi>,
        job: &Job,
    ) -> Option<(String, String)> {
        let ((release, track), api) = job.place.zip(api)?;
        // The numbers are those of one Lidarr.
        let (cfg, _) = self.live_config(w).ok()?;
        if cfg.url != job.url {
            return None;
        }
        api.song_at(release, track).await.ok().flatten()
    }

    /// When Lidarr was last told to search for each request.
    pub(super) fn searched_again(&self) -> Result<HashMap<String, i64>> {
        let jobs = self.l_state()?.jobs.into_iter();
        Ok(jobs
            .filter_map(|(k, j)| Some((k, j.again.map(|(_, at)| at).or(j.one.map(|o| o.since))?)))
            .collect())
    }

    /// We searched once more: what this search brings is ours too.
    pub(super) fn lidarr_again(
        &self,
        w: &LidarrWiring,
        id: engine_domain::Id,
        search: Option<i64>,
    ) -> Result<()> {
        let now = self.now();
        self.l_edit(w, |s| {
            if let Some(j) = s.jobs.get_mut(&id.to_string()) {
                j.again = Some((j.again.map_or(1, |(n, _)| n.saturating_add(1)), now));
                if search.is_some() {
                    j.search = search;
                    j.grabs = None;
                }
            }
        })
    }

    fn l_edit<R>(&self, w: &LidarrWiring, f: impl FnOnce(&mut State) -> R) -> Result<R> {
        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = self.l_state()?;
        let r = f(&mut s);
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(STATE_KEY, v, self.now())?;
        Ok(r)
    }

    /// The MusicBrainz ids of all that was asked for and not turned down.
    fn asked_for(&self) -> Result<Vec<String>> {
        let open =
            |r: &MusicRequest| !matches!(r.state, RequestState::Pending | RequestState::Declined);
        let all = self.every(None)?.into_iter();
        let mut all: Vec<String> = all.filter(open).map(|r| r.mbid).collect();
        // The albums single songs come from were asked for too.
        let jobs = self.l_state()?.jobs.into_values();
        all.extend(jobs.filter(|j| j.one.is_some()).map(|j| j.mbid));
        Ok(all)
    }

    /// Every request in a state (or in any), newest first.
    pub(super) fn every(&self, state: Option<RequestState>) -> Result<Vec<MusicRequest>> {
        let mut out = Vec::new();
        for offset in (0..).step_by(BATCH as usize) {
            let rows = self.c.repo.list(&MusicRequestFilter {
                state,
                limit: BATCH,
                offset,
                ..Default::default()
            })?;
            let last = rows.len() < BATCH as usize;
            out.extend(rows);
            if last {
                break;
            }
        }
        Ok(out)
    }

    /// Is what we switched on for a request on still? Looked at until it is and no refresh runs
    /// that may write back what was before; from then on, who switches it off is heard. An album an
    /// older version sent gets its artist switched on here, if the artist came with it: that one left
    /// it off, and then Lidarr turns down what comes out later.
    async fn settle(
        &self,
        w: &LidarrWiring,
        api: &dyn LidarrApi,
        key: &str,
        job: &Job,
        asked_at: i64,
    ) -> Result<()> {
        let albums = match &job.artist {
            None => vec![job.album],
            Some(a) => a.albums.clone().unwrap_or_default(),
        };
        let (me, w2, k) = (self.clone(), w.clone(), key.to_owned());
        let opens: Opens = Arc::new(move |o| {
            me.l_edit(&w2, |s| {
                let Some(j) = s.jobs.get_mut(&k) else {
                    return false; // taken back meanwhile
                };
                if j.artist.is_none() {
                    j.of = Some(o.artist);
                }
                j.artist_on = j.artist_on.take().or(o.artist_on.clone());
                true
            })
            .unwrap_or(false)
        });
        // Another request may have switched the same artist on.
        let mut jobs = self.l_state()?.jobs.into_values();
        let was = job.artist_on.clone().or_else(|| {
            jobs.find_map(|j| {
                let same = j.url == job.url && j.artist_id() == job.artist_id();
                j.artist_on.filter(|_| same)
            })
        });
        let look = Settle {
            artist: job.artist_id(),
            album: job.album,
            mbid: job.mbid.clone(),
            albums,
            // An album that was watched already did not bring its artist.
            since: job.switched_on.then_some(asked_at),
            was,
            asked: self.asked_for()?,
        };
        if api.settle(&look, opens).await == Ok(true) {
            self.l_edit(w, |s| {
                if let Some(j) = s.jobs.get_mut(key) {
                    j.settled = true;
                }
            })?;
        }
        Ok(())
    }

    /// Notes what our searches brought, forgets requests that are over and ends what deleted
    /// ones left running.
    async fn lidarr_follow(&self) -> Result<()> {
        let Some(w) = self.lidarr.clone() else {
            return Ok(());
        };
        let st = self.l_state()?;
        if st.jobs.is_empty() && st.stops.is_empty() && st.adding.is_empty() {
            return Ok(());
        }
        let api = match self.live_config(&w) {
            Ok((cfg, key)) if !Self::blocked(&w, self.now()) => {
                w.connector.connect(&cfg.url, &key).ok().map(|a| (cfg, a))
            }
            _ => None,
        };
        for (key, job) in &st.jobs {
            let req = match key.parse().map(|i| self.c.repo.get(i)) {
                Ok(Ok(r)) => Some(r),
                Ok(Err(EngineError::NotFound)) | Err(_) => None,
                Ok(Err(e)) => return Err(e),
            };
            match req {
                None => {
                    self.l_edit(&w, |s| Self::l_to_stop(s, key))?;
                    self.let_go_of(key);
                }
                // Some of an artist is here, the rest is still on its way.
                Some(r)
                    // One that failed is still watched there: taking it away ends that too. One
                    // that waits for its next try may have albums switched on already.
                    if !matches!(
                        r.state,
                        RequestState::Approved | RequestState::Processing | RequestState::Failed
                    )
                        && !(job.artist.is_some()
                            && r.state == RequestState::PartiallyAvailable) =>
                {
                    self.l_edit(&w, |s| s.jobs.remove(key))?;
                }
                Some(r) => {
                    let Some((cfg, api)) = api.as_ref().filter(|(cfg, _)| cfg.url == job.url)
                    else {
                        continue;
                    };
                    // A whole artist only has to be on when the setting wants its albums.
                    let wanted = job.artist.is_none() || wants_albums(&cfg.monitor);
                    if r.state == RequestState::Processing && !job.settled && wanted {
                        self.settle(&w, api.as_ref(), key, job, r.created_at)
                            .await?;
                    }
                    let (None, Some(search)) = (&job.grabs, job.search) else {
                        continue;
                    };
                    if let Ok(Some(g)) = api.own_grabs(job.album, search).await {
                        self.l_edit(&w, |s| {
                            if let Some(j) = s.jobs.get_mut(key) {
                                j.grabs = Some(g);
                            }
                        })?;
                    }
                }
            }
        }
        for (key, a) in &st.adding {
            let live = api.as_ref().map(|(cfg, api)| (cfg, api.as_ref()));
            self.lidarr_unanswered(&w, live, key, a).await?;
        }
        if let Some((cfg, api)) = api {
            self.lidarr_stops(&w, &cfg, api.as_ref()).await?;
        }
        Ok(())
    }

    /// Lidarr never said whether it took this. While the request waits, its next try finds out. Taken back meanwhile:
    /// what Lidarr has of it is ended as if it had answered.
    async fn lidarr_unanswered(
        &self,
        w: &LidarrWiring,
        live: Option<(&Stored, &dyn LidarrApi)>,
        key: &str,
        a: &Adding,
    ) -> Result<()> {
        let found = match key.parse().map(|i| self.c.repo.get(i)) {
            Ok(Ok(r)) if matches!(r.state, RequestState::Approved | RequestState::Failed) => {
                return Ok(());
            }
            // Done without Lidarr, or turned down: that never ended anything there.
            Ok(Ok(_)) => None,
            Ok(Err(EngineError::NotFound)) | Err(_) => {
                let Some((cfg, api)) = live else {
                    return Ok(());
                };
                if cfg.url == a.url {
                    match api.numbers(&a.mbid, a.whole).await {
                        Ok(Some(n)) => Some(n),
                        Ok(None) if self.now() - a.at >= ADDED_MS => None,
                        _ => return Ok(()),
                    }
                } else {
                    None
                }
            }
            Ok(Err(e)) => return Err(e),
        };
        let job = found.map(|(album, artist)| Job {
            url: a.url.clone(),
            mbid: a.mbid.clone(),
            album,
            artist: a.whole.then_some(ArtistJob {
                id: artist,
                albums: None,
            }),
            of: (!a.whole).then_some(artist),
            artist_on: a.artist_too.then(ArtistOn::brought),
            settled: false,
            search: None,
            switched_on: true,
            grabs: None,
            again: None,
            stopped_at: None,
            song: false,
            place: None,
            why: None,
            turned: 0,
            look: None,
            one: None,
        });
        self.l_edit(w, |s| {
            // Asked for again and answered meanwhile: then it belongs to that one.
            if s.adding.remove(key).is_some()
                && let Some(j) = job
            {
                s.stops.insert(super::new_id().to_string(), j);
            }
        })
    }

    fn l_to_stop(s: &mut State, key: &str) {
        if let Some(j) = s.jobs.remove(key) {
            s.stops.insert(super::new_id().to_string(), j);
        }
    }

    /// Ends the downloads nobody wants any more; what does not work out stays for the next round.
    async fn lidarr_stops(
        &self,
        w: &LidarrWiring,
        cfg: &Stored,
        api: &dyn LidarrApi,
    ) -> Result<()> {
        for (key, mut job) in self.l_state()?.stops {
            // Asked for again meanwhile: the new request takes the album over as it is.
            let taken = self.l_edit(w, |s| {
                let new = s
                    .jobs
                    .values_mut()
                    .find(|j| j.url == job.url && j.album == job.album && j.mbid == job.mbid);
                let Some(new) = new else { return false };
                new.take_over(&job);
                s.stops.remove(&key);
                true
            })?;
            if taken {
                continue;
            }
            // Others may need the artist, or this album as a part of it.
            self.l_edit(w, |s| {
                let mut heir = false;
                for j in s.jobs.values_mut() {
                    heir |= j.inherit(&job);
                }
                if heir {
                    job.artist_on = None;
                    if let Some(old) = s.stops.get_mut(&key) {
                        old.artist_on = None;
                    }
                }
            })?;
            // Another Lidarr is connected now: the numbers mean nothing there.
            let done = if job.url != cfg.url {
                true
            } else if let Some(artist) = &job.artist {
                let keep = self.l_state()?.jobs.into_values();
                let stop = ArtistStop {
                    id: artist.id,
                    mbid: job.mbid.clone(),
                    albums: artist.albums.clone(),
                    keep: keep
                        .filter(|j| j.url == job.url && j.artist.is_none())
                        .map(|j| j.album)
                        .collect(),
                    artist_off: job.artist_on.clone(),
                };
                let quiet = api.stop_artist(&stop).await.unwrap_or(false);
                let now = self.now();
                quiet && now - *job.stopped_at.get_or_insert(now) >= ARTIST_LISTED_MS
            } else {
                if let (None, Some(search)) = (&job.grabs, job.search) {
                    job.grabs = api.own_grabs(job.album, search).await.ok().flatten();
                }
                // While our search still runs only the watching ends; its download comes later.
                let known = job.grabs.is_some() || job.search.is_none();
                let stop = AlbumStop {
                    id: job.album,
                    mbid: job.mbid.clone(),
                    downloads: job.downloads(),
                    artists: self
                        .l_state()?
                        .jobs
                        .into_values()
                        .filter(|j| j.url == job.url)
                        .filter_map(|j| j.artist.map(|a| a.id))
                        .collect(),
                    unwatch: job.switched_on,
                    artist_off: job.of.zip(job.artist_on.clone()),
                };
                // A refresh that runs now may write back what was on: then once more after it.
                let undone = match job.of {
                    Some(a) if job.switched_on || job.artist_on.is_some() => {
                        api.refreshing(a).await.unwrap_or(false)
                    }
                    _ => false,
                };
                match api.stop_album(&stop).await {
                    Ok(_) if undone => false,
                    Ok(listed) => {
                        job.switched_on = false; // done, once
                        job.artist_on = None;
                        let now = self.now();
                        known && (listed || now - *job.stopped_at.get_or_insert(now) > LISTED_MS)
                    }
                    Err(_) => false,
                }
            };
            self.l_edit(w, |s| {
                if done {
                    s.stops.remove(&key);
                } else if let Some(j) = s.stops.get_mut(&key) {
                    *j = job;
                }
            })?;
        }
        Ok(())
    }

    /// A request is deleted: what Lidarr still downloads for it ends now, behind the answer. It is
    /// written down first, so a later round goes on with it when Lidarr does not answer or the
    /// server ends meanwhile.
    pub(super) fn lidarr_stop(&self, r: &MusicRequest) {
        let Some(w) = self.lidarr.clone() else {
            return;
        };
        let key = r.id.to_string();
        let had = self.l_edit(&w, |s| {
            let had = s.jobs.contains_key(&key);
            Self::l_to_stop(s, &key);
            had
        });
        self.let_go_of(&key);
        if !matches!(had, Ok(true)) {
            return;
        }
        if let Ok((cfg, key)) = self.live_config(&w)
            && let Ok(api) = w.connector.connect(&cfg.url, &key)
        {
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = me.lidarr_stops(&w, &cfg, api.as_ref()).await {
                    tracing::warn!(error = %e, "ending a withdrawn request in Lidarr failed, the next round tries again");
                }
            });
        }
    }

    /// Admin only: the same round on demand.
    pub async fn lidarr_run_now(&self, a: &Actor) -> Result<LidarrRun> {
        self.admin_only(a)?;
        self.lidarr_run().await
    }
}

#[cfg(test)]
mod tests {
    use super::{Job, below};

    #[test]
    fn jobs_go_from_version_to_version() {
        // As Beta 5 saved it, and what it reads of ours: it leaves out what it does not know.
        let old = serde_json::json!({"url": "http://l", "mbid": "m", "album": 7, "artist": null, "of": 8, "artist_on": null,
            "settled": true, "search": 90, "switched_on": true, "grabs": null, "again": null, "stopped_at": null});
        let mut job: Job = serde_json::from_value(old).unwrap();
        assert!(!job.song && job.place.is_none());
        assert!(serde_json::to_value(&job).unwrap().get("place").is_none());
        job.place = Some((70, 700));
        let v = serde_json::to_value(&job).unwrap();
        let back: Job = serde_json::from_value(v).unwrap();
        assert_eq!((back.album, back.place), (7, Some((70, 700))));
    }

    #[test]
    fn a_path_counts_from_below_the_root_folder() {
        let b = |r, p| below(r, p).to_string_lossy().into_owned();
        assert_eq!(b("/music", "/music/A/B/CD 1/x.flac"), "A/B/CD 1/x.flac");
        assert_eq!(b("/music/", "/music/A/B/x.flac"), "A/B/x.flac");
        assert_eq!(b("/music", "/music2/A/B/x.flac"), "A/B/x.flac");
        assert_eq!(b("/", "/A/B/x.flac"), "A/B/x.flac");
        assert_eq!(b("D:\\Musik", "D:\\Musik\\A\\B\\x.flac"), "A/B/x.flac");
        assert_eq!(b("/music", "/music/A/AC\\DC/x.flac"), "A/AC\\DC/x.flac");
    }
}
