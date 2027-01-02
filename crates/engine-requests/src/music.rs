//! Music requests: their own area, apart from the video requests. Own table, own
//! rights (`music_requests.rights.*`), own quota (`music_requests.quota`). Only the state machine
//! is shared. The whole area answers `NotFound` while no music library has its music switch on.
//! Visibility has one rule: a request is seen by its owner and by users with the manage or view
//! right; everybody else gets `NotFound`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::music_requests::{
    MusicAvailabilityRepo, MusicQuotaDefaults, MusicRequest, MusicRequestFilter, MusicRequestKind,
    MusicRequestPerm, MusicRequestRepo, MusicRights, comes_back,
};
use engine_domain::requests::{RequestEvent, RequestKind, RequestState, transition};
use engine_domain::{
    EngineError, Event, EventSink, Id, LibraryKind, LibraryRepo, Result, SettingRepo, UserRepo,
};

use crate::Actor;

mod charts;
mod delete;
pub use delete::MusicDeletePlan;
mod flags;
mod handover;
mod lidarr;
mod looks;
mod one_song;
mod outside;
mod shelf;
mod slskd;
mod songs;
mod stuck;
mod types;
mod usenet;
mod verify;
pub use charts::{ChartsInput, ChartsView, asked_by_charts};
pub use flags::{AlbumPage, ArtistPage, Flagged, FlaggedSearch, RequestRef};
pub use lidarr::alone::SongFrom;
pub use lidarr::{LidarrInput, LidarrProbe, LidarrProbeInput, LidarrRun, LidarrView};
pub use outside::{ArtistNow, SearchNow};
pub use slskd::{
    ImportTrigger, QuarantineView, SlskdInput, SlskdProbe, SlskdProbeInput, SlskdRun, SlskdView,
    WantedView,
};
pub use songs::{SongAsk, SongFlags};
pub use usenet::{UsenetInput, UsenetProbe, UsenetProbeInput, UsenetRun, UsenetView};

const QUOTA_KEY: &str = "music_requests.quota";
const RIGHTS_DEFAULT_KEY: &str = "music_requests.rights.default";
/// How long the log of deleted own requests is kept (longer than any sane quota window).
const QUOTA_LOG_MS: i64 = 400 * 86_400_000;
const TITLE_MAX: usize = 300;
/// How long a service that is being removed gets to stop what it loads.
const GOODBYE: std::time::Duration = std::time::Duration::from_secs(8);
/// Why a song fails without slskd: Lidarr and Usenet bring whole albums only. Everybody reads it, and
/// apps know it by its code.
const NO_SINGLE_SONGS: &str =
    "Einzelne Lieder kann dieser Server nicht holen. Frag das ganze Album an.";
/// Why an artist failed with nothing but Usenet before it was split into its albums. Only stored
/// requests say it.
const NO_WHOLE_ARTISTS: &str =
    "Ganze Künstler kann dieser Server nicht holen. Frag die Alben einzeln an.";

#[derive(Clone)]
pub struct MusicRequestsConfig {
    pub repo: Arc<dyn MusicRequestRepo>,
    /// Tells whether the music switch is on (a music library with `music_enabled`).
    pub libraries: Arc<dyn LibraryRepo>,
    pub settings: Arc<dyn SettingRepo>,
    pub users: Arc<dyn UserRepo>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

type RoundLock = Arc<tokio::sync::Mutex<()>>;

#[derive(Clone)]
pub struct MusicRequests {
    c: MusicRequestsConfig,
    /// Told when a request changes (the inbox listens); none in tests that do not care.
    sink: Option<Arc<dyn EventSink>>,
    /// The Lidarr side; none until [`MusicRequests::with_lidarr`].
    lidarr: Option<lidarr::LidarrWiring>,
    /// The slskd side; none until [`MusicRequests::with_slskd`].
    slskd: Option<slskd::SlskdWiring>,
    /// What the library holds, for the `inLibrary` flags of search and detail answers.
    avail: Option<Arc<dyn MusicAvailabilityRepo>>,
    /// The Usenet side (Prowlarr + SABnzbd); none until [`MusicRequests::with_usenet`].
    usenet: Option<usenet::UsenetWiring>,
    /// One lock per service; see [`MusicRequests::round`].
    rounds: Arc<Mutex<HashMap<&'static str, RoundLock>>>,
    /// Serializes read-modify-write of what the services found (`looks`).
    looks_lock: Arc<Mutex<()>>,
    /// Tracks of the usual edition by release group, as MusicBrainz told since the start (`shelf`).
    sizes: Arc<Mutex<HashMap<String, u32>>>,
    /// Releases whose type was asked for, and who writes the answers down.
    typed: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    typing: Arc<tokio::sync::Mutex<()>>,
    /// What Lidarr found lately (`outside`).
    found: outside::Found,
    heard: outside::Heard,
    /// The songs that came for singles, as saved (`one_song`).
    songs: Arc<Mutex<Option<one_song::Songs>>>,
    /// Single songs through Lidarr; none until [`MusicRequests::with_songs`].
    song_wiring: Option<lidarr::alone::SongWiring>,
    held: Arc<Mutex<lidarr::alone::Held>>,
}

/// What a caller asks for.
#[derive(Debug, Clone)]
pub struct NewMusicRequest {
    pub kind: MusicRequestKind,
    /// MusicBrainz id (a UUID).
    pub mbid: String,
    pub title: String,
    pub artist: Option<String>,
}

fn rights_key(user: Id) -> String {
    format!("music_requests.rights.{user}")
}

/// What a person who is no administrator may do with music. An own entry counts as it stands. Without one the default holds, but
/// nobody may ask for or see more in music than with films: who may not ask for films gains nothing when a Lidarr is connected.
/// A default somebody set for music goes before the film default, never before what one person may do with films.
/// Freeing at once and managing never come from the film rights.
fn rights_in(settings: &dyn SettingRepo, user: Id) -> Result<MusicRights> {
    if let Some(v) = settings.get(&rights_key(user))? {
        return Ok(serde_json::from_value(v).unwrap_or_default());
    }
    let (mut r, films) = match settings.get(RIGHTS_DEFAULT_KEY)? {
        Some(v) => (
            serde_json::from_value::<MusicRights>(v).unwrap_or_default(),
            crate::service::own_rights(settings, user)?,
        ),
        None => (
            MusicRights::default(),
            crate::service::stored_rights(settings, user)?,
        ),
    };
    let films = films.unwrap_or_default();
    if !films.can_request(RequestKind::Movie, false) && !films.can_request(RequestKind::Tv, false) {
        r.perm = r.perm.without(MusicRequestPerm::REQUEST);
    }
    if !films.view_all() {
        r.perm = r.perm.without(MusicRequestPerm::VIEW);
    }
    Ok(r)
}

/// Who decides about music requests: administrators, and who has the right to.
pub fn manages_music(settings: &dyn SettingRepo, user: Id, admin: bool) -> bool {
    admin || rights_in(settings, user).is_ok_and(|r| r.manage())
}

fn new_id() -> Id {
    Id::from_bytes(rand::random())
}

fn valid_mbid(s: &str) -> bool {
    s.len() == 36
        && s.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

impl MusicRequests {
    pub fn new(c: MusicRequestsConfig) -> Self {
        MusicRequests {
            c,
            sink: None,
            lidarr: None,
            slskd: None,
            avail: None,
            usenet: None,
            rounds: Arc::default(),
            looks_lock: Arc::default(),
            songs: Arc::default(),
            song_wiring: None,
            held: Arc::default(),
            sizes: Arc::default(),
            typed: Arc::default(),
            typing: Arc::default(),
            found: Arc::default(),
            heard: Arc::default(),
        }
    }

    /// The right to run one round of `service` (its settings key), held until the guard is
    /// dropped. `None`: a round already runs and does this one's work. The 30 s loop and an
    /// admin's "run now" would otherwise search, order or add the same request twice.
    fn round(&self, service: &'static str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let mut all = self.rounds.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(all.entry(service).or_default())
            .try_lock_owned()
            .ok()
    }

    /// Lets search and detail answers say what the library already holds.
    #[must_use]
    pub fn with_availability(mut self, avail: Arc<dyn MusicAvailabilityRepo>) -> Self {
        self.avail = Some(avail);
        self
    }

    /// Announces every change as `Event::MusicRequestChanged`.
    #[must_use]
    pub fn with_sink(mut self, sink: Arc<dyn EventSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    fn emit(&self, id: Id) {
        if let Some(s) = &self.sink {
            s.emit(Event::MusicRequestChanged { request: id });
        }
    }

    fn now(&self) -> i64 {
        (self.c.clock)()
    }

    /// The music switch: at least one music library with music on.
    pub fn enabled(&self) -> bool {
        self.c.libraries.list().is_ok_and(|l| {
            l.iter()
                .any(|l| l.kind == LibraryKind::Music && l.music_enabled)
        })
    }

    /// Every use case starts here: the area does not exist while music is off.
    fn on(&self) -> Result<()> {
        if self.enabled() {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    // ---- rights ----

    pub fn rights(&self, a: &Actor) -> Result<MusicRights> {
        self.on()?;
        self.rights_unchecked(a)
    }

    fn rights_unchecked(&self, a: &Actor) -> Result<MusicRights> {
        if a.admin {
            return Ok(MusicRights::admin());
        }
        self.rights_of(a.id)
    }

    fn rights_of(&self, user: Id) -> Result<MusicRights> {
        let d = self.quota_defaults_unchecked()?;
        Ok(rights_in(&*self.c.settings, user)?.with_defaults(d))
    }

    /// Admin only: the stored rights of one user, or of the default row (`None`).
    pub fn rights_view(&self, a: &Actor, user: Option<Id>) -> Result<MusicRights> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        match user {
            Some(u) => {
                self.c.users.get(u)?.ok_or(EngineError::NotFound)?;
                self.rights_of(u)
            }
            None => {
                let d = self.quota_defaults_unchecked()?;
                Ok(match self.c.settings.get(RIGHTS_DEFAULT_KEY)? {
                    Some(v) => serde_json::from_value::<MusicRights>(v).unwrap_or_default(),
                    None => MusicRights::default(),
                }
                .with_defaults(d))
            }
        }
    }

    /// Admin only: sets one user's rights (`None` user = the default for everybody).
    pub fn set_rights(&self, a: &Actor, user: Option<Id>, rights: &MusicRights) -> Result<()> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if let Some(u) = user {
            self.c.users.get(u)?.ok_or(EngineError::NotFound)?;
        }
        if !rights.quota_inherit && (rights.quota_days == 0 || rights.quota_days > 3650) {
            return Err(EngineError::invalid("quotaDays", "1 to 3650"));
        }
        let key = user.map_or(RIGHTS_DEFAULT_KEY.to_owned(), rights_key);
        self.c.settings.set(&key, rights.stored(), self.now())
    }

    /// The search page is for everybody who may request.
    pub fn may_search(&self, a: &Actor) -> Result<()> {
        self.on()?;
        if self.rights_unchecked(a)?.can_request() {
            Ok(())
        } else {
            Err(EngineError::Forbidden)
        }
    }

    /// Somebody is there who could bring an album: slskd, Lidarr or Usenet is connected and switched on. Short trouble with a
    /// service does not count; the request then waits for it.
    pub fn connected(&self) -> bool {
        self.slskd_is_live() || self.lidarr_live() || self.usenet_is_live()
    }

    /// Music requests are there: a music library, and somebody who could bring something.
    pub fn there(&self) -> bool {
        self.enabled() && self.connected()
    }

    /// Whoever is connected brings whole albums only (Usenet, and a Lidarr without a look at MusicBrainz); single songs come from slskd
    /// and, out of their release, from Lidarr.
    pub fn only_albums(&self) -> bool {
        self.connected() && !self.slskd_is_live() && !self.lidarr_songs()
    }

    /// May `a` ask for music now? Without a connected service nobody may: the request would wait for nothing. What was asked
    /// before stays as it is and goes on once a service is there.
    pub fn may_ask(&self, a: &Actor) -> Result<bool> {
        Ok(self.rights(a)?.can_request() && self.connected())
    }

    pub fn quota_defaults(&self, a: &Actor) -> Result<MusicQuotaDefaults> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.quota_defaults_unchecked()
    }

    fn quota_defaults_unchecked(&self) -> Result<MusicQuotaDefaults> {
        Ok(self
            .c
            .settings
            .get(QUOTA_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Admin only: sets the server default music quota.
    pub fn set_quota_defaults(&self, a: &Actor, d: MusicQuotaDefaults) -> Result<()> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if d.days == 0 || d.days > 3650 {
            return Err(EngineError::invalid("days", "1 to 3650"));
        }
        let v = serde_json::to_value(d).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(QUOTA_KEY, v, self.now())
    }

    // ---- quota ----

    fn log_key(user: Id) -> String {
        format!("music_requests.log.{user}")
    }

    /// An own request that is deleted again still counts, so delete-and-ask-again is no way round.
    fn log_deleted(&self, r: &MusicRequest) -> Result<()> {
        let key = Self::log_key(r.user_id);
        let now = self.now();
        let mut list: Vec<i64> = self
            .c
            .settings
            .get(&key)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        list.retain(|t| now - *t < QUOTA_LOG_MS);
        if list.len() < 1000 {
            list.push(r.created_at);
        }
        let v = serde_json::to_value(list).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&key, v, now)
    }

    fn brought_key(user: Id) -> String {
        format!("music_requests.brought.{user}")
    }

    /// The album requests (id, made at) that artist requests of the person brought.
    fn brought(&self, user: Id) -> Result<Vec<(String, i64)>> {
        Ok(self
            .c
            .settings
            .get(&Self::brought_key(user))?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Remembers album requests an artist request makes: they do not count for the person, who
    /// asked once.
    fn log_brought(&self, user: Id, made: &[MusicRequest]) -> Result<()> {
        let now = self.now();
        let mut list = self.brought(user)?;
        list.retain(|(_, t)| now - *t < QUOTA_LOG_MS);
        list.extend(made.iter().map(|r| (r.id.to_string(), r.created_at)));
        let v = serde_json::to_value(list).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&Self::brought_key(user), v, now)
    }

    /// How many albums this person may still ask for; `None`: no limit.
    pub fn quota_left(&self, a: &Actor) -> Result<Option<u32>> {
        let rights = self.rights(a)?;
        let Some(limit) = rights.quota_albums.filter(|_| !a.admin && !rights.manage()) else {
            return Ok(None);
        };
        let since = self.now() - i64::from(rights.quota_days.max(1)) * 86_400_000;
        Ok(Some(limit.saturating_sub(self.quota_used(a.id, since)?)))
    }

    /// Music requests of the user since `since`, kept and deleted ones, without what their artist
    /// requests brought. Video requests are never counted here: the count reads `music_request` only.
    fn quota_used(&self, user: Id, since: i64) -> Result<u32> {
        let brought = self
            .brought(user)?
            .into_iter()
            .filter(|(id, t)| {
                *t >= since && id.parse::<Id>().is_ok_and(|i| self.c.repo.get(i).is_ok())
            })
            .count();
        let kept = self
            .c
            .repo
            .count_since(user, since)?
            .saturating_sub(brought as u32);
        let gone = self
            .c
            .settings
            .get(&Self::log_key(user))?
            .and_then(|v| serde_json::from_value::<Vec<i64>>(v).ok())
            .map_or(0, |l| l.iter().filter(|t| **t >= since).count());
        Ok(kept.saturating_add(gone as u32))
    }

    // ---- use cases ----

    /// Pending, or approved at once with the auto-approve right. A title that is already
    /// requested returns the existing request.
    pub fn create(&self, a: &Actor, n: NewMusicRequest) -> Result<MusicRequest> {
        let (r, new) = self.make(a, n, None)?;
        if new {
            self.emit(r.id);
        }
        self.visible_copy(a, r)
    }

    /// The request for a song of a playlist, by whom it stands for or by somebody else before. `true`: it is new, and nobody was
    /// told yet ([`MusicRequests::announce`]). `freed`: who said yes to the whole playlist.
    pub(crate) fn make(
        &self,
        a: &Actor,
        n: NewMusicRequest,
        freed: Option<Id>,
    ) -> Result<(MusicRequest, bool)> {
        self.on()?;
        let rights = self.rights_unchecked(a)?;
        if !rights.can_request() {
            return Err(EngineError::Forbidden);
        }
        let title = n.title.trim().to_owned();
        if title.is_empty() || title.chars().count() > TITLE_MAX {
            return Err(EngineError::invalid("title", "missing or too long"));
        }
        if !valid_mbid(&n.mbid) {
            return Err(EngineError::invalid("mbid", "a MusicBrainz id"));
        }
        let artist = n
            .artist
            .map(|s| s.trim().chars().take(TITLE_MAX).collect::<String>())
            .filter(|s| !s.is_empty());
        let now = self.now();
        let mbid = n.mbid.to_ascii_lowercase();
        // Said at once, not after somebody freed it.
        let no_song = n.kind == MusicRequestKind::Track && self.only_albums();
        if no_song && let Some(old) = self.refused_song(a.id, &mbid)? {
            return Ok((old, false));
        }
        let days = rights.quota_days.max(1);
        if let Some(limit) = rights.quota_albums
            && !rights.manage()
            && !no_song
            && self.quota_used(a.id, now - i64::from(days) * 86_400_000)? >= limit
        {
            // Not `Busy`: an app has to tell the used-up limit from "too fast".
            return Err(EngineError::Refused {
                code: crate::service::QUOTA_EXCEEDED,
                message: "Dein Limit für Musik-Anfragen ist erreicht. Später geht es wieder."
                    .into(),
                retry_after: Some(Duration::from_secs(u64::from(days) * 86_400)),
            });
        }
        let mut r = MusicRequest {
            id: new_id(),
            user_id: a.id,
            kind: n.kind,
            mbid,
            title,
            artist,
            state: RequestState::Pending,
            approved_by: None,
            created_at: now,
            updated_at: now,
            error: None,
        };
        if no_song {
            r.state = RequestState::Failed;
            r.error = Some(NO_SINGLE_SONGS.into());
            // Should slskd come one day, it goes on only for who need not wait; else somebody decides first.
            r.approved_by = rights.auto_approves().then_some(a.id);
            if let Some(old) = self.c.repo.insert_unique(&r)? {
                return Ok((old, false));
            }
            // It costs nothing of the limit. No event: the answer says it, a notice would say it twice.
            self.log_brought(a.id, std::slice::from_ref(&r))?;
            return Ok((r, false));
        }
        if rights.auto_approves() || freed.is_some() {
            r.state = transition(r.state, &RequestEvent::Approve)
                .map_err(|e| EngineError::invalid("state", e.to_string()))?;
            r.approved_by = freed.or(Some(a.id));
        }
        // An album that came once and is not whole (any more) can be asked for again. So can an
        // artist: only the page knows whether albums are open, and Lidarr ends it at once if not.
        let again = self.avail.is_some()
            && match r.kind {
                MusicRequestKind::Album => self.shelf_now(&r.mbid) != shelf::Shelf::Whole,
                MusicRequestKind::Artist => true,
                MusicRequestKind::Track => false,
            };
        let made = if again {
            self.c.repo.insert_again(&r)?
        } else {
            self.c.repo.insert_unique(&r)?
        };
        Ok(match made {
            None => (r, true),
            Some(old) => (old, false),
        })
    }

    /// Tells the others about a request [`MusicRequests::make`] made.
    pub(crate) fn announce(&self, id: Id) {
        self.emit(id);
    }

    /// Takes away a request for a song of a playlist that came to nothing, before the song is asked for again.
    pub(crate) fn forget_failed(&self, id: Id) -> Result<()> {
        for s in [RequestState::Failed, RequestState::Declined] {
            self.c.repo.delete_if_state(id, s)?;
        }
        Ok(())
    }

    pub(crate) fn user(&self, id: Id) -> Result<Option<engine_domain::User>> {
        self.c.users.get(id)
    }

    /// The person asked for this song before and was told that only albums come: one line in the list is enough.
    fn refused_song(&self, user: Id, mbid: &str) -> Result<Option<MusicRequest>> {
        let list = self.c.repo.list(&MusicRequestFilter {
            user: Some(user),
            state: Some(RequestState::Failed),
            limit: 200,
            ..Default::default()
        })?;
        Ok(list.into_iter().find(|r| {
            r.kind == MusicRequestKind::Track
                && r.mbid == mbid
                && r.error.as_deref() == Some(NO_SINGLE_SONGS)
        }))
    }

    /// What the caller may read: others' requests show no approver and no server detail.
    fn redact(&self, a: &Actor, mut r: MusicRequest) -> MusicRequest {
        let manage = self.rights_unchecked(a).is_ok_and(|x| x.manage());
        if !manage {
            if r.user_id != a.id {
                r.approved_by = None;
            }
            let plain = r.state == RequestState::Declined
                || stuck::says_nothing(&r)
                || matches!(r.error.as_deref(), Some(NO_SINGLE_SONGS | NO_WHOLE_ARTISTS));
            if r.error.is_some() && !plain {
                r.error = Some(
                    match r.state {
                        RequestState::Failed => {
                            "Das Album konnte nicht geholt werden. Ein Admin weiß Bescheid."
                        }
                        _ => "Es wartet auf den Server. Das dauert etwas.",
                    }
                    .into(),
                );
            }
        }
        r
    }

    /// The names behind `user_id`, for who manages the requests; empty for everybody else.
    pub fn names(&self, a: &Actor, rows: &[MusicRequest]) -> HashMap<Id, String> {
        if !self.rights_unchecked(a).is_ok_and(|x| x.manage()) {
            return HashMap::new();
        }
        crate::service::user_names(&*self.c.users, rows.iter().map(|r| r.user_id))
    }

    /// How far a request is, in percent, where the server knows it: an album that comes through
    /// Usenet, and an artist by its albums in the library. slskd and Lidarr give no such number.
    pub fn percent(&self, rows: &[MusicRequest]) -> HashMap<Id, u32> {
        if !rows.iter().any(|r| r.state == RequestState::Processing) {
            return HashMap::new();
        }
        let mut known = self.usenet_percent();
        if rows.iter().any(|r| r.kind == MusicRequestKind::Artist) {
            known.extend(self.disco_percent());
        }
        rows.iter()
            .filter(|r| r.state == RequestState::Processing)
            .filter_map(|r| Some((r.id, *known.get(&r.id.to_string())?)))
            .collect()
    }

    fn visible_copy(&self, a: &Actor, r: MusicRequest) -> Result<MusicRequest> {
        if r.user_id == a.id || self.rights_unchecked(a)?.view_all() {
            Ok(self.redact(a, r))
        } else {
            // Somebody else's earlier request for the same title: not handed out, but not made
            // twice. The answer is that of the films.
            Err(EngineError::invalid("request", "already requested"))
        }
    }

    fn visible(&self, a: &Actor, id: Id) -> Result<MusicRequest> {
        let r = self.c.repo.get(id)?;
        if r.user_id == a.id || self.rights_unchecked(a)?.view_all() {
            Ok(r)
        } else {
            Err(EngineError::NotFound)
        }
    }

    pub fn get(&self, a: &Actor, id: Id) -> Result<MusicRequest> {
        self.on()?;
        let r = self.visible(a, id)?;
        Ok(self.redact(a, r))
    }

    /// Own requests; with the view or manage right everybody's (`f.user` narrows it).
    pub fn list(&self, a: &Actor, mut f: MusicRequestFilter) -> Result<Vec<MusicRequest>> {
        self.on()?;
        if !self.rights_unchecked(a)?.view_all() {
            f.user = Some(a.id);
        }
        Ok(self
            .c
            .repo
            .list(&f)?
            .into_iter()
            .map(|r| self.redact(a, r))
            .collect())
    }

    fn require_manage(&self, a: &Actor, id: Id) -> Result<MusicRequest> {
        let r = self.visible(a, id)?;
        if self.rights_unchecked(a)?.manage() {
            Ok(r)
        } else {
            Err(EngineError::Forbidden)
        }
    }

    fn save(&self, r: &MusicRequest, was: RequestState) -> Result<()> {
        if self.c.repo.update_if_state(r, was)? {
            self.emit(r.id);
            return Ok(());
        }
        let text = if comes_back(was, r.state) && self.c.repo.get(r.id)?.state == was {
            "the same is already requested"
        } else {
            "the request was changed meanwhile, reload it"
        };
        Err(EngineError::invalid("state", text))
    }

    fn step(&self, r: &mut MusicRequest, e: &RequestEvent) -> Result<()> {
        r.state =
            transition(r.state, e).map_err(|e| EngineError::invalid("state", e.to_string()))?;
        r.updated_at = self.now();
        Ok(())
    }

    /// Like `round`, but waits a little for a round that runs.
    async fn round_soon(&self, service: &'static str) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        for _ in 0..40 {
            if let Some(g) = self.round(service) {
                return Some(g);
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        None
    }

    /// A removed service lets a request go: it is approved as before, so the next one takes it.
    fn give_back(&self, id: &str) -> Result<()> {
        let found = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok());
        let Some(mut r) = found.filter(|r| r.state == RequestState::Processing) else {
            return Ok(());
        };
        self.step(&mut r, &RequestEvent::GivenBack)?;
        r.error = None;
        if self.c.repo.update_if_state(&r, RequestState::Processing)? {
            self.emit(r.id);
        }
        Ok(())
    }

    pub fn approve(&self, a: &Actor, id: Id) -> Result<MusicRequest> {
        self.on()?;
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.step(&mut r, &RequestEvent::Approve)?;
        r.approved_by = Some(a.id);
        r.error = None;
        self.save(&r, was)?;
        Ok(r)
    }

    pub fn decline(&self, a: &Actor, id: Id, reason: Option<String>) -> Result<MusicRequest> {
        self.on()?;
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.step(&mut r, &RequestEvent::Decline)?;
        r.error = reason
            .map(|t| t.trim().chars().take(300).collect::<String>())
            .filter(|t| !t.is_empty());
        self.save(&r, was)?;
        Ok(r)
    }

    /// The owner may take a request back as long as nothing of it is here; managers may delete any.
    /// Returns whether `a` is a manager.
    fn check_delete(&self, a: &Actor, r: &MusicRequest) -> Result<bool> {
        let manage = self.rights_unchecked(a)?.manage();
        let here = matches!(
            r.state,
            RequestState::PartiallyAvailable | RequestState::Available
        );
        if !manage && (r.user_id != a.id || here) {
            return Err(EngineError::Forbidden);
        }
        Ok(manage)
    }

    pub fn delete(&self, a: &Actor, id: Id) -> Result<()> {
        self.on()?;
        let r = self.visible(a, id)?;
        if self.check_delete(a, &r)? {
            self.c.repo.delete(id)?;
        } else if !self.c.repo.delete_if_state(id, r.state)? {
            // Somebody acted on it in the same moment: the owner has to look at it again first.
            return Err(EngineError::Forbidden);
        }
        // What cost nothing of the limit costs nothing afterwards either.
        let free = self
            .brought(r.user_id)?
            .iter()
            .any(|(b, _)| *b == id.to_string());
        if r.user_id == a.id && !free {
            self.log_deleted(&r)?;
        }
        self.emit(id);
        Ok(())
    }

    /// Deletes like [`MusicRequests::delete`], but first stops what slskd or Lidarr does for the
    /// request: a download it started and that still runs is cancelled there and its half files
    /// are removed (for an artist, the albums still on their way too). Whole files stay. The
    /// request is gone at once.
    pub async fn delete_and_stop(&self, a: &Actor, id: Id) -> Result<()> {
        self.on()?;
        let r = self.visible(a, id)?;
        self.check_delete(a, &r)?;
        self.slskd_stop(&r).await;
        self.delete(a, id)?;
        // Lidarr takes its time (it may refresh the artist first): nobody waits for that.
        self.lidarr_stop(&r);
        Ok(())
    }
}
