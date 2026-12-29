//! The Lidarr side of music requests: the admin's connection (one Lidarr, stored as a setting with
//! the key sealed), sending approved requests, and the status sync. An approved album or artist
//! request is added to Lidarr and searched; the request turns available when OUR library holds
//! the album, matched by MusicBrainz id (Lidarr's own "has files" is only a hint).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    MusicAvailabilityRepo, MusicRequest, MusicRequestFilter, MusicRequestKind,
};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, Result};
use serde::{Deserialize, Serialize};

use super::MusicRequests;
use super::shelf::Shelf;
use crate::Actor;
use crate::arr::{ArrError, ArrStatus, Named, RootFolder};
use crate::crypto::Seal;
use crate::lidarr::{
    AddAlbum, AddArtist, AlbumStop, LidarrApi, LidarrConnector, MONITOR_NEW_OPTIONS,
    MONITOR_OPTIONS, user_text,
};
use crate::mask_key;
use crate::net::parse_base_url;

const KEY: &str = "music_requests.lidarr";
const STATE_KEY: &str = "music_requests.lidarr.state";
const AAD: &[u8] = b"music-lidarr";
const NOTE_MAX: usize = 300;
const BATCH: u32 = 200;
/// A request that was just sent is not called "dropped by Lidarr" before this much time passed.
const GONE_GRACE_MS: i64 = 5 * 60_000;
/// First and longest pause after a failed call (Unix ms), doubled each time.
const BACKOFF_FIRST_MS: i64 = 30_000;
const BACKOFF_MAX_MS: i64 = 15 * 60_000;
/// Albums Lidarr answers with an error before a round leaves the rest for the next one.
const TROUBLE_MAX: usize = 3;
/// A download Lidarr grabbed shows up in its queue within this time, or it is over already.
const LISTED_MS: i64 = 5 * 60_000;

/// What the music requests need to talk to Lidarr; set with [`MusicRequests::with_lidarr`].
#[derive(Clone)]
pub(super) struct LidarrWiring {
    pub connector: Arc<dyn LidarrConnector>,
    pub seal: Seal,
    pub avail: Arc<dyn MusicAvailabilityRepo>,
    /// (consecutive failures, no new call before this Unix ms)
    pub backoff: Arc<Mutex<(u32, i64)>>,
    /// The same for one request Lidarr has trouble with while it answers otherwise.
    pub waits: Arc<Mutex<HashMap<engine_domain::Id, (u32, i64)>>>,
    /// Serializes read-modify-write of the job state.
    pub lock: Arc<Mutex<()>>,
}

/// What Lidarr does for one album request, so that a delete ends exactly that.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Job {
    /// The Lidarr these numbers belong to.
    url: String,
    mbid: String,
    album: i64,
    #[serde(default)]
    search: Option<i64>,
    #[serde(default)]
    switched_on: bool,
    /// The download ids our search brought; `None` until it is over.
    #[serde(default)]
    grabs: Option<Vec<String>>,
    /// Deleted: when Lidarr was first told to end it (Unix ms).
    #[serde(default)]
    stopped_at: Option<i64>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    /// By request id.
    #[serde(default)]
    jobs: BTreeMap<String, Job>,
    /// Jobs of deleted requests that Lidarr still has to end; the key is made up.
    #[serde(default)]
    stops: BTreeMap<String, Job>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Stored {
    url: String,
    /// Sealed API key, hex.
    key: String,
    quality_profile_id: i64,
    metadata_profile_id: i64,
    root_folder: String,
    monitor: String,
    monitor_new_items: String,
    enabled: bool,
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
fn below(root: &str, path: &str) -> PathBuf {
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
            waits: Arc::default(),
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

    fn blocked(w: &LidarrWiring, now: i64) -> bool {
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
    fn live_config(&self, w: &LidarrWiring) -> std::result::Result<(Stored, String), &'static str> {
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
    pub(super) fn lidarr_live(&self) -> bool {
        self.lidarr
            .as_ref()
            .is_some_and(|w| self.live_config(w).is_ok())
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
        let list = self.c.repo.list(&MusicRequestFilter {
            state: Some(RequestState::Approved),
            limit: BATCH,
            ..Default::default()
        })?;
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
    /// connection, an unreachable or overloaded Lidarr: it stays approved with a note and is
    /// tried again later. A refusal makes it failed.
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
        if r.kind == MusicRequestKind::Track && self.connected() {
            return ok(self.fail(r, super::NO_SINGLE_SONGS)?);
        }
        if self.slskd_holds(&r)? || self.usenet_holds(&r)? {
            return ok(self.c.repo.get(id)?);
        }
        let (cfg, key) = match self.live_config(&w) {
            Ok(c) => c,
            Err(note) => return ok(self.hold(r, note)?),
        };
        if Self::blocked(&w, self.now()) || Self::waits(&w, id, self.now()) {
            return ok(r);
        }
        let api = match w.connector.connect(&cfg.url, &key) {
            Ok(a) => a,
            Err(e) => return ok(self.fail(r, &user_text(&e))?),
        };
        let sent = match r.kind {
            MusicRequestKind::Album => api
                .add_album(&AddAlbum {
                    mbid: r.mbid.clone(),
                    quality_profile_id: cfg.quality_profile_id,
                    metadata_profile_id: cfg.metadata_profile_id,
                    root_folder: cfg.root_folder.clone(),
                    monitor_new_items: cfg.monitor_new_items.clone(),
                })
                .await
                .map(Some),
            _ => api
                .add_artist(&AddArtist {
                    mbid: r.mbid.clone(),
                    quality_profile_id: cfg.quality_profile_id,
                    metadata_profile_id: cfg.metadata_profile_id,
                    root_folder: cfg.root_folder.clone(),
                    monitor: cfg.monitor.clone(),
                    monitor_new_items: cfg.monitor_new_items.clone(),
                })
                .await
                .map(|_| None),
        };
        match sent {
            Ok(sent) => {
                Self::note_ok(&w);
                // Noted even when the request was deleted meanwhile: the next look ends it.
                if let Some(a) = sent {
                    let job = Job {
                        url: cfg.url.clone(),
                        mbid: r.mbid.clone(),
                        album: a.id,
                        search: a.search,
                        switched_on: a.switched_on,
                        grabs: None,
                        stopped_at: None,
                    };
                    self.l_edit(&w, |s| s.jobs.insert(id.to_string(), job))?;
                }
                let mut r = r;
                self.step(&mut r, &RequestEvent::Sent)?;
                r.error = None;
                if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
                    return ok(self.c.repo.get(id)?);
                }
                self.emit(id);
                ok(r)
            }
            Err(e @ ArrError::Network(_)) => {
                tracing::warn!(error = %e, "sending a music request failed");
                self.note_trouble(&w, api.as_ref(), id).await;
                let r = self.hold(
                    r,
                    "Lidarr ist nicht erreichbar. Es wird später noch mal versucht.",
                )?;
                Ok((r, true))
            }
            Err(ArrError::Http(code, m)) if code == 429 || code >= 500 => {
                self.note_trouble(&w, api.as_ref(), id).await;
                let r = self.hold(r, &format!("Lidarr antwortet mit Fehler {code}. Es wird später noch mal versucht. ({m})"))?;
                Ok((r, true))
            }
            Err(e) => {
                let text = match &e {
                    ArrError::Invalid(m) => m.clone(),
                    o => user_text(o),
                };
                ok(self.fail(r, &text)?)
            }
        }
    }

    /// An approved request whose album is in the library needs no Lidarr.
    async fn finish_if_in_library(
        &self,
        w: &LidarrWiring,
        r: &MusicRequest,
    ) -> Result<Option<MusicRequest>> {
        if r.kind != MusicRequestKind::Album
            || self.shelf(w.avail.as_ref(), &r.mbid).await? != Shelf::Whole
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
    /// there; failed when Lidarr has dropped it without anything in the library. Returns how many
    /// changed.
    pub async fn sync_open(&self) -> Result<usize> {
        if !self.enabled() {
            return Ok(0);
        }
        let Some(w) = self.lidarr.clone() else {
            return Ok(0);
        };
        let mut open = Vec::new();
        for state in [RequestState::Processing, RequestState::PartiallyAvailable] {
            open.extend(self.c.repo.list(&MusicRequestFilter {
                state: Some(state),
                limit: BATCH,
                ..Default::default()
            })?);
        }
        // What slskd works on is none of Lidarr's business.
        let ours = self.slskd_job_ids();
        open.retain(|r| !ours.contains(&r.id.to_string()));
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
        for r in open {
            if self.sync_one(&w, api.as_deref(), r).await? {
                changed += 1;
            }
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
                    _ => self.album_in_lidarr(w, api, &r).await,
                };
                if whole && shelf == Shelf::Nothing && self.name_loaded(w, api, &r).await? {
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
            MusicRequestKind::Track => return Ok(false),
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
            r.error = Some("Lidarr no longer has it".into());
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
        let files = match api.album_progress(&r.mbid).await {
            Ok(Some(p)) => api.album_files(p.id).await,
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
    fn sync_failed(&self, w: &LidarrWiring, e: &ArrError) {
        if matches!(e, ArrError::Network(_)) {
            Self::note_fail(w, self.now());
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

    fn l_edit<R>(&self, w: &LidarrWiring, f: impl FnOnce(&mut State) -> R) -> Result<R> {
        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = self.l_state()?;
        let r = f(&mut s);
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(STATE_KEY, v, self.now())?;
        Ok(r)
    }

    /// Notes what our searches brought, forgets requests that are over and ends what deleted
    /// ones left running.
    async fn lidarr_follow(&self) -> Result<()> {
        let Some(w) = self.lidarr.clone() else {
            return Ok(());
        };
        let st = self.l_state()?;
        if st.jobs.is_empty() && st.stops.is_empty() {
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
                None => self.l_edit(&w, |s| Self::l_to_stop(s, key))?,
                Some(r) if r.state != RequestState::Processing => {
                    self.l_edit(&w, |s| s.jobs.remove(key))?;
                }
                Some(_) => {
                    let (Some((cfg, api)), None, Some(search)) = (&api, &job.grabs, job.search)
                    else {
                        continue;
                    };
                    if cfg.url != job.url {
                        continue;
                    }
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
        if let Some((cfg, api)) = api {
            self.lidarr_stops(&w, &cfg, api.as_ref()).await?;
        }
        Ok(())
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
                new.switched_on |= job.switched_on;
                s.stops.remove(&key);
                true
            })?;
            if taken {
                continue;
            }
            // Another Lidarr is connected now: the numbers mean nothing there.
            let done = if job.url != cfg.url {
                true
            } else {
                if let (None, Some(search)) = (&job.grabs, job.search) {
                    job.grabs = api.own_grabs(job.album, search).await.ok().flatten();
                }
                // While our search still runs only the watching ends; its download comes later.
                let known = job.grabs.is_some() || job.search.is_none();
                let stop = AlbumStop {
                    id: job.album,
                    mbid: job.mbid.clone(),
                    downloads: job.grabs.clone().unwrap_or_default(),
                    unwatch: job.switched_on,
                };
                match api.stop_album(&stop).await {
                    Ok(listed) => {
                        job.switched_on = false; // done, once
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

    /// A request is about to be deleted: what Lidarr still downloads for it ends now, or in a
    /// later round when Lidarr does not answer.
    pub(super) async fn lidarr_stop(&self, r: &MusicRequest) {
        let Some(w) = self.lidarr.clone() else {
            return;
        };
        let key = r.id.to_string();
        let had = self.l_edit(&w, |s| {
            let had = s.jobs.contains_key(&key);
            Self::l_to_stop(s, &key);
            had
        });
        if !matches!(had, Ok(true)) {
            return;
        }
        if let Ok((cfg, key)) = self.live_config(&w)
            && let Ok(api) = w.connector.connect(&cfg.url, &key)
        {
            let _ = self.lidarr_stops(&w, &cfg, api.as_ref()).await;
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
    use super::below;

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
