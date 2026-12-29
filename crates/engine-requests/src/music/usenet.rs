//! The Usenet side of music requests. Nothing is built in: the admin connects their own
//! Prowlarr (it knows the Newznab indexers) and their own SABnzbd (it downloads) and tells us
//! the folder SABnzbd completes into, as the engine sees it. Order of the backends: slskd
//! first; an album slskd could not find after N empty tries (default 3) goes on to Usenet. With
//! no slskd (and no Lidarr) connected, Usenet takes approved albums at once. Tracks stay with
//! slskd (reason: a Usenet release is a whole album).
//!
//! A job is: search Prowlarr, hand the best NZB address to SABnzbd, follow queue and history,
//! check the finished folder like slskd's downloads (`verify`), move it into
//! `<music root>/Swiftly Import/` and start the scan. A folder that fails the check goes to
//! `<complete folder>/Swiftly Quarantine/` and the release is not taken again for a week.
//! Both keys are sealed (AAD `music-usenet`); SABnzbd's key only ever travels as a query
//! parameter added per call inside the client and is never logged.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_domain::music_requests::{
    AlbumTracks, MusicAlbumInfo, MusicAvailabilityRepo, MusicRequest, MusicRequestFilter,
    MusicRequestKind,
};
use engine_domain::requests::{Have, RequestEvent, RequestState};
use engine_domain::{EngineError, HeaderProbe, Id, Result, still_waits};
use serde::{Deserialize, Serialize};

use super::handover::{AWAY, End, Handover, Load};
use super::shelf::Shelf;
use super::slskd::{
    ImportTrigger, LOOK_MS, LOSSLESS, LOSSY, QUARANTINE, STAGING, cut, ext, from_hex, move_file,
    safe_name, to_hex, tracks_below, wait_over, walk, wanted_delay,
};
use super::{MusicRequests, QuarantineView, WantedView, verify};
use crate::Actor;
use crate::arr::ArrError;
use crate::crypto::Seal;
use crate::mask_key;
use crate::matcher::search_text;
use crate::net::parse_base_url;
use crate::prowlarr::{ProwlarrApi, ProwlarrConnector, ProwlarrStatus, Release};
use crate::sabnzbd::{HistorySlot, Outcome, QueueSlot, SabApi, SabConnector, SabStatus};

const KEY: &str = "music_requests.usenet";
const STATE_KEY: &str = "music_requests.usenet.state";
const AAD: &[u8] = b"music-usenet";
const TRIES_DEFAULT: u32 = 3;
const TRIES_MAX: u32 = 20;
const CATEGORY_DEFAULT: &str = "music";
/// A release that failed or was not the album is not taken again for this long.
const BAD_RELEASE_MS: i64 = 7 * 86_400_000;
/// A job SABnzbd does not list at all (queue and history) is given up after this.
const MISSING_MS: i64 = 20 * 60_000;
/// A download that runs and whose percentage does not move for this long is given up.
const STALL_MS: i64 = 6 * 3_600_000;
const UNMATCHED_NOTE_MS: i64 = 6 * 3_600_000;
/// SABnzbd answers but does not know an order this long after the first look: it never arrived.
const ORDER_MS: i64 = 2 * 60_000;
/// What a request says while an old download in SABnzbd keeps it from being ordered again.
pub(super) const HELD: &str = "SABnzbd has not ended the last download of this yet, so nothing new is ordered. Please check SABnzbd";
/// What a request says while a removed SABnzbd leaves its album behind (`has_arrived`).
const ARRIVED: &str = "The album is downloaded already. It goes on once SABnzbd is connected again";
/// A withdrawn order SABnzbd never showed is looked for this long.
const WITHDRAWN_MS: i64 = 86_400_000;
/// A search Prowlarr failed at goes behind the other albums.
const SEARCH_RETRY_MS: i64 = 5 * 60_000;
const OFFLINE_RETRY_MS: i64 = 60_000;
const GRAB_TRIES: usize = 3;
const MIN_BYTES: u64 = 20 * 1024 * 1024;
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const BACKOFF_FIRST_MS: i64 = 30_000;
const BACKOFF_MAX_MS: i64 = 15 * 60_000;
const BATCH: u32 = 200;

#[derive(Clone)]
pub(super) struct UsenetWiring {
    pub prowlarr: Arc<dyn ProwlarrConnector>,
    pub sab: Arc<dyn SabConnector>,
    pub seal: Seal,
    pub avail: Arc<dyn MusicAvailabilityRepo>,
    pub albums: Arc<dyn MusicAlbumInfo>,
    pub ingest: Arc<dyn ImportTrigger>,
    pub lock: Arc<Mutex<()>>,
    /// Each service has its own pause: trouble with one never holds up work with the other.
    pub prowlarr_side: Arc<Mutex<Side>>,
    pub sab_side: Arc<Mutex<Side>>,
    pub verify: Option<Arc<dyn HeaderProbe>>,
}

/// How the calls to one service go.
#[derive(Default)]
pub(super) struct Side {
    fails: u32,
    /// No new call before this Unix ms.
    until: i64,
    problem: Option<&'static str>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Stored {
    prowlarr_url: String,
    /// Sealed, hex.
    prowlarr_key: String,
    sab_url: String,
    /// Sealed, hex.
    sab_key: String,
    complete_dir: String,
    category: String,
    formats: Vec<String>,
    after_tries: u32,
    enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsenetView {
    pub prowlarr_url: String,
    pub prowlarr_api_key: String,
    pub sab_url: String,
    pub sab_api_key: String,
    pub complete_dir: String,
    pub category: String,
    pub formats: Vec<String>,
    pub after_tries: u32,
    pub enabled: bool,
    /// What the last call to the service came back with: `unreachable`, `bad_key` or `error`.
    pub prowlarr_problem: Option<&'static str>,
    pub sab_problem: Option<&'static str>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsenetInput {
    pub prowlarr_url: String,
    /// Left out or empty: the saved key stays (same address only).
    pub prowlarr_api_key: Option<String>,
    pub sab_url: String,
    pub sab_api_key: Option<String>,
    /// The folder SABnzbd completes into, as a path the engine can read and move from.
    pub complete_dir: String,
    /// SABnzbd category for our downloads. Default `music`.
    pub category: Option<String>,
    /// `flac` and/or `mp3` (320 or V0), best first. Default both.
    pub formats: Option<Vec<String>>,
    /// Empty slskd tries before Usenet takes an album over. Default 3.
    pub after_tries: Option<u32>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsenetProbeInput {
    pub prowlarr_url: String,
    pub prowlarr_api_key: Option<String>,
    pub sab_url: String,
    pub sab_api_key: Option<String>,
    pub complete_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsenetProbe {
    pub prowlarr: ProwlarrStatus,
    pub sabnzbd: SabStatus,
    pub complete_dir_ok: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct UsenetRun {
    pub adopted: usize,
    pub searched: usize,
    pub grabbed: usize,
    pub imported: usize,
    pub finished: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Wanted,
    Downloading,
    Imported,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Wanted => "wanted",
            Stage::Downloading => "downloading",
            Stage::Imported => "imported",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Job {
    stage: Stage,
    attempts: u32,
    next_at: i64,
    reason: String,
    note: String,
    #[serde(default)]
    guid: Option<String>,
    #[serde(default)]
    nzo: Option<String>,
    /// Part of the name the job got in SABnzbd, new for every order and saved before it is sent.
    #[serde(default)]
    mark: Option<String>,
    /// When SABnzbd first did not know the order.
    #[serde(default)]
    absent_at: i64,
    #[serde(default)]
    quality: Option<String>,
    #[serde(default)]
    dest_name: String,
    #[serde(default)]
    pct: u32,
    #[serde(default)]
    progress_at: i64,
    /// When SABnzbd last listed the download in its queue.
    #[serde(default)]
    seen_at: i64,
    /// How long it was seen running at the same percentage, in ms.
    #[serde(default)]
    quiet_ms: i64,
    #[serde(default)]
    imported_at: i64,
    /// The tracks as they lie in the library folder after the import.
    #[serde(default)]
    imported: Vec<PathBuf>,
    /// The finished album is on its way into the library folder.
    #[serde(default)]
    moving: Option<Handover>,
    /// SABnzbd had it whole when its connection was removed.
    #[serde(default)]
    loaded: bool,
    /// What the request asks for (MusicBrainz id).
    #[serde(default)]
    mbid: String,
    created_at: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Quarantined {
    request_id: String,
    reason: String,
    note: String,
    files: u32,
    at: i64,
}

/// An order of ours that nobody wants any more. Kept until SABnzbd has stopped it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Withdrawn {
    nzo: Option<String>,
    mark: Option<String>,
    at: i64,
    /// Whose order it was and of what: until it has ended nothing is ordered for either.
    #[serde(default)]
    request: String,
    #[serde(default)]
    mbid: String,
    /// SABnzbd answered and does not know the order.
    #[serde(default)]
    unknown: bool,
    /// It was listed more than once. From then on nobody can say which entry is ours, also when only
    /// one is left: none is touched.
    #[serde(default)]
    twins: bool,
}

impl Withdrawn {
    fn of(id: &str, job: &Job, at: i64) -> Option<Self> {
        (job.stage == Stage::Downloading && (job.nzo.is_some() || job.mark.is_some())).then(|| {
            Withdrawn {
                nzo: job.nzo.clone(),
                mark: job.mark.clone(),
                at,
                request: id.to_owned(),
                mbid: job.mbid.clone(),
                unknown: false,
                twins: false,
            }
        })
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct State {
    jobs: BTreeMap<String, Job>,
    /// release guid -> not taken again before (Unix ms)
    bad_releases: BTreeMap<String, i64>,
    quarantine: BTreeMap<String, Quarantined>,
    #[serde(default)]
    withdrawn: Vec<Withdrawn>,
    /// The complete folders of the last removed connection: what lies there is not loaded a second time.
    #[serde(default)]
    left: Vec<PathBuf>,
}

impl State {
    /// May SABnzbd still load this for an earlier order, of this request or of a deleted one?
    fn held(&self, id: &str, mbid: &str) -> bool {
        self.withdrawn
            .iter()
            .any(|x| !x.unknown && (x.request == id || !mbid.is_empty() && x.mbid == mbid))
    }
}

enum Fail {
    Msg(String),
    Bad(verify::Bad, Vec<(PathBuf, PathBuf)>),
}

impl From<String> for Fail {
    fn from(s: String) -> Self {
        Fail::Msg(s)
    }
}

impl From<&str> for Fail {
    fn from(s: &str) -> Self {
        Fail::Msg(s.to_owned())
    }
}

/// Always names the service: two are asked, and the admin has to know which one has trouble.
fn text(who: &str, e: &ArrError) -> String {
    match e {
        ArrError::Network(_) => format!("{who} antwortet nicht."),
        ArrError::Unauthorized => format!("{who} lehnt den Schlüssel ab."),
        ArrError::NotFound => format!("Unter dieser Adresse antwortet kein {who}."),
        ArrError::Parse => format!("Die Antwort passt nicht zu {who}. Stimmt die Adresse?"),
        ArrError::Http(code, _) => format!("{who} antwortet mit Fehler {code}."),
        o => format!("{who}: {}", o.user_text()),
    }
}

fn invalid(field: &'static str, who: &str, e: &ArrError) -> EngineError {
    EngineError::invalid(field, text(who, e))
}

fn words(t: &str) -> Vec<String> {
    t.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// What a release title says about its quality: FLAC, or MP3 at 320 or V0. Anything else
/// (128 kbit, V2, no statement) is not taken.
fn quality_of(release: &[String]) -> Option<&'static str> {
    if release.iter().any(|w| w == "flac") {
        Some("flac")
    } else if release
        .iter()
        .any(|w| w == "v0" || w == "320" || w.starts_with("320k"))
    {
        Some("mp3")
    } else {
        None
    }
}

/// Sort key (format place, extra words, bigger first), the release, its quality.
type Ranked = (
    (usize, usize, std::cmp::Reverse<u64>),
    Release,
    &'static str,
);

/// The releases that are the album, best first: in the wanted formats, then the cleanest title
/// (fewest extra words), then the bigger one.
fn rank_releases(
    found: &[Release],
    artist: Option<&str>,
    album: &str,
    formats: &[String],
    banned: &dyn Fn(&str) -> bool,
) -> Vec<(Release, &'static str)> {
    let need: Vec<String> = words(album)
        .into_iter()
        .chain(artist.map(words).unwrap_or_default())
        .filter(|w| w != "the")
        .collect();
    let mut out: Vec<Ranked> = found
        .iter()
        .filter(|r| (MIN_BYTES..=MAX_BYTES).contains(&r.size) && !banned(&r.guid))
        .filter_map(|r| {
            let have = words(&r.title);
            if have
                .iter()
                .any(|w| w == "discography" || w == "discographie")
                || !need.iter().all(|n| have.contains(n))
            {
                return None;
            }
            let q = quality_of(&have)?;
            let rank = formats.iter().position(|f| f == q)?;
            let extra = have.len().saturating_sub(need.len());
            Some(((rank, extra, std::cmp::Reverse(r.size)), r.clone(), q))
        })
        .collect();
    out.sort_by_key(|a| a.0);
    out.into_iter().map(|(_, r, q)| (r, q)).collect()
}

/// Does a removed SABnzbd leave this download behind whole, or on its way into the library? Its
/// folder carries the mark of the order, also while SABnzbd unpacks it.
fn has_arrived(left: &[PathBuf], job: &Job) -> bool {
    if job.moving.is_some() || job.loaded && job.stage == Stage::Downloading {
        return true;
    }
    let Some(mark) = job
        .mark
        .as_deref()
        .filter(|_| job.stage == Stage::Downloading)
    else {
        return false;
    };
    let lists: Vec<_> = left.iter().flat_map(std::fs::read_dir).collect();
    if lists.is_empty() {
        return job.pct >= 100;
    }
    lists.into_iter().flatten().flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.contains(mark) && !name.starts_with("_FAILED_") && e.path().is_dir()
    })
}

/// The finished folder of a download inside the complete folder (as the engine sees it).
fn finished_dir(cfg: &Stored, storage: &str) -> Option<PathBuf> {
    let name = storage
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    if name.is_empty() || name == "." || name == ".." || name == QUARANTINE {
        return None;
    }
    let top = Path::new(&cfg.complete_dir);
    [top.join(name), top.join(&cfg.category).join(name)]
        .into_iter()
        .find(|p| p.is_dir())
}

enum Found {
    None,
    One(String),
    Many,
}

/// The one job behind the entries (a job on its way to the history may be seen in both lists).
fn one_order(queue: &[QueueSlot], history: &[HistorySlot]) -> Found {
    let ids: HashSet<&str> = queue
        .iter()
        .map(|q| q.nzo_id.as_str())
        .chain(history.iter().map(|h| h.nzo_id.as_str()))
        .collect();
    let mut ids = ids.into_iter();
    match (ids.next(), ids.next()) {
        (None, _) => Found::None,
        (Some(id), None) => Found::One(id.to_owned()),
        _ => Found::Many,
    }
}

fn audio(p: &Path) -> bool {
    ext(p).is_some_and(|e| LOSSLESS.contains(&e.as_str()) || LOSSY.contains(&e.as_str()))
}

impl MusicRequests {
    /// Connects the Usenet side. Without it the admin routes answer not found and no request
    /// is ever taken by Usenet.
    #[must_use]
    pub fn with_usenet(
        mut self,
        prowlarr: Arc<dyn ProwlarrConnector>,
        sab: Arc<dyn SabConnector>,
        seal: Seal,
        avail: Arc<dyn MusicAvailabilityRepo>,
        albums: Arc<dyn MusicAlbumInfo>,
        ingest: Arc<dyn ImportTrigger>,
    ) -> Self {
        self.usenet = Some(UsenetWiring {
            prowlarr,
            sab,
            seal,
            avail,
            albums,
            ingest,
            lock: Arc::new(Mutex::new(())),
            prowlarr_side: Arc::default(),
            sab_side: Arc::default(),
            verify: None,
        });
        self
    }

    /// Finished downloads are read before they enter the library, like slskd's.
    #[must_use]
    pub fn with_usenet_verify(mut self, probe: Arc<dyn HeaderProbe>) -> Self {
        if let Some(w) = self.usenet.as_mut() {
            w.verify = Some(probe);
        }
        self
    }

    fn uw(&self) -> Result<&UsenetWiring> {
        self.usenet.as_ref().ok_or(EngineError::NotFound)
    }

    fn usenet_admin(&self, a: &Actor) -> Result<&UsenetWiring> {
        self.on()?;
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.uw()
    }

    fn usenet_stored(&self) -> Result<Option<Stored>> {
        Ok(self
            .c
            .settings
            .get(KEY)?
            .and_then(|v| serde_json::from_value(v).ok()))
    }

    fn open(w: &UsenetWiring, blob: &str) -> Option<String> {
        from_hex(blob).and_then(|b| w.seal.open(&b, AAD))
    }

    fn usenet_view(w: &UsenetWiring, s: &Stored) -> UsenetView {
        let mask = |b: &str| Self::open(w, b).map_or_else(String::new, |k| mask_key(&k));
        UsenetView {
            prowlarr_url: s.prowlarr_url.clone(),
            prowlarr_api_key: mask(&s.prowlarr_key),
            sab_url: s.sab_url.clone(),
            sab_api_key: mask(&s.sab_key),
            complete_dir: s.complete_dir.clone(),
            category: s.category.clone(),
            formats: s.formats.clone(),
            after_tries: s.after_tries,
            enabled: s.enabled,
            prowlarr_problem: Self::side(&w.prowlarr_side).problem,
            sab_problem: Self::side(&w.sab_side).problem,
        }
    }

    fn base(url: &str, field: &'static str) -> Result<String> {
        let u = parse_base_url(url)
            .map_err(|m| EngineError::invalid(field, m))?
            .to_string();
        Ok(u.trim_end_matches('/').to_owned())
    }

    fn complete_dir(path: &str) -> Result<String> {
        let p = path.trim();
        if p.is_empty()
            || p.chars().count() > 500
            || p.chars().any(char::is_control)
            || !Path::new(p).is_absolute()
        {
            return Err(EngineError::invalid(
                "completeDir",
                "the full path of SABnzbd's complete folder",
            ));
        }
        Ok(p.to_owned())
    }

    /// Admin only: the saved connection, if any.
    pub fn usenet_get(&self, a: &Actor) -> Result<Option<UsenetView>> {
        let w = self.usenet_admin(a)?;
        Ok(self.usenet_stored()?.map(|s| Self::usenet_view(w, &s)))
    }

    /// The key to seal: the typed one, or the saved one while the address stays the same.
    fn key_for(
        w: &UsenetWiring,
        typed: Option<&str>,
        field: &'static str,
        same_url: bool,
        old_blob: Option<&str>,
    ) -> Result<String> {
        let typed = typed.map(str::trim).filter(|k| !k.is_empty());
        match (typed, old_blob) {
            (Some(k), _) => {
                if k.chars().count() > 200 || k.chars().any(char::is_control) {
                    return Err(EngineError::invalid(field, "not an API key"));
                }
                Ok(to_hex(&w.seal.seal(k, AAD)))
            }
            (None, Some(o)) if same_url => Ok(o.to_owned()),
            _ => Err(EngineError::invalid(field, "enter the API key")),
        }
    }

    /// Admin only: saves the connection. The first save needs both keys; later ones keep a
    /// saved key while its address stays the same.
    pub fn usenet_save(&self, a: &Actor, i: UsenetInput) -> Result<UsenetView> {
        let w = self.usenet_admin(a)?;
        let prowlarr_url = Self::base(&i.prowlarr_url, "prowlarrUrl")?;
        let sab_url = Self::base(&i.sab_url, "sabUrl")?;
        let dir = Self::complete_dir(&i.complete_dir)?;
        if !Path::new(&dir).is_dir() {
            return Err(EngineError::invalid(
                "completeDir",
                "the engine can not see this folder: mount SABnzbd's complete folder into it",
            ));
        }
        let category = i
            .category
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or(CATEGORY_DEFAULT)
            .to_owned();
        if category.chars().count() > 40 || safe_name(&category) != category {
            return Err(EngineError::invalid("category", "a plain name"));
        }
        let mut formats: Vec<String> = Vec::new();
        for f in i
            .formats
            .unwrap_or_else(|| vec!["flac".into(), "mp3".into()])
        {
            let f = f.trim().to_ascii_lowercase();
            if !matches!(f.as_str(), "flac" | "mp3") {
                return Err(EngineError::invalid("formats", "flac or mp3"));
            }
            if !formats.contains(&f) {
                formats.push(f);
            }
        }
        if formats.is_empty() {
            return Err(EngineError::invalid("formats", "pick at least one format"));
        }
        let after_tries = i.after_tries.unwrap_or(TRIES_DEFAULT);
        if after_tries == 0 || after_tries > TRIES_MAX {
            return Err(EngineError::invalid("afterTries", "1 to 20"));
        }
        let old = self.usenet_stored()?;
        let prowlarr_key = Self::key_for(
            w,
            i.prowlarr_api_key.as_deref(),
            "prowlarrApiKey",
            old.as_ref().is_some_and(|o| o.prowlarr_url == prowlarr_url),
            old.as_ref().map(|o| o.prowlarr_key.as_str()),
        )?;
        let sab_key = Self::key_for(
            w,
            i.sab_api_key.as_deref(),
            "sabApiKey",
            old.as_ref().is_some_and(|o| o.sab_url == sab_url),
            old.as_ref().map(|o| o.sab_key.as_str()),
        )?;
        let s = Stored {
            prowlarr_url,
            prowlarr_key,
            sab_url,
            sab_key,
            complete_dir: dir,
            category,
            formats,
            after_tries,
            enabled: i.enabled.unwrap_or(true),
        };
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(KEY, v, self.now())?;
        Self::u_ok(&w.prowlarr_side);
        Self::u_ok(&w.sab_side);
        Ok(Self::usenet_view(w, &s))
    }

    /// What a removed Usenet connection worked on goes to the services that are left, as with a
    /// removed slskd (`let_go` there).
    async fn u_let_go(&self, w: &UsenetWiring) -> Result<()> {
        if self.usenet_stored()?.is_some() || !(self.lidarr_live() || self.slskd_is_live()) {
            return Ok(());
        }
        self.u_hand_over(w).await
    }

    async fn u_hand_over(&self, w: &UsenetWiring) -> Result<()> {
        let st = self.ustate()?;
        for (id, job) in &st.jobs {
            if job.stage == Stage::Imported {
                continue;
            }
            let (left, j) = (st.left.clone(), job.clone());
            let here = tokio::task::spawn_blocking(move || has_arrived(&left, &j))
                .await
                .unwrap_or(true);
            if here {
                if let Ok(rid) = id.parse() {
                    self.u_note(rid, ARRIVED)?;
                }
                continue;
            }
            self.give_back(id)?;
            self.u_drop(w, id)?;
        }
        Ok(())
    }

    /// Notes which orders SABnzbd has loaded already. While it checks and repairs one, no folder
    /// tells so yet, and it can not be stopped any more.
    async fn u_mark_loaded(&self, w: &UsenetWiring, sab: &dyn SabApi) -> Result<()> {
        for (id, job) in self.ustate()?.jobs {
            let Some(mark) = job.mark.filter(|_| job.stage == Stage::Downloading) else {
                continue;
            };
            let Ok((_, history)) = sab.find(&mark).await else {
                return Ok(());
            };
            let loaded = history
                .iter()
                .any(|h| matches!(h.outcome, Outcome::Completed | Outcome::Working));
            self.uedit(w, |s| {
                if let Some(j) = s.jobs.get_mut(&id) {
                    j.loaded = loaded;
                }
            })?;
        }
        Ok(())
    }

    /// Removes the connection, as `slskd_remove` does: what SABnzbd still loads is stopped while the
    /// key is known.
    pub async fn usenet_remove(&self, a: &Actor) -> Result<()> {
        let w = self.usenet_admin(a)?.clone();
        let Some(_round) = self.round_soon(KEY).await else {
            if let Some(mut s) = self.usenet_stored()? {
                s.enabled = false;
                let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
                self.c.settings.set(KEY, v, self.now())?;
            }
            return Err(EngineError::Conflict {
                code: "service_busy",
                message: "Usenet sucht gerade noch und ist jetzt ausgeschaltet. Trenn es in einer Minute noch mal.".into(),
            });
        };
        if let Some(s) = self.usenet_stored()?
            && let Some(key) = Self::open(&w, &s.sab_key)
        {
            let top = PathBuf::from(&s.complete_dir);
            let left = vec![top.join(&s.category), top];
            self.uedit(&w, |st| st.left = left)?;
            let sab = w.sab.connect(&s.sab_url, &key).ok();
            if let Some(sab) = &sab {
                let look = self.u_mark_loaded(&w, sab.as_ref());
                let _ = tokio::time::timeout(super::GOODBYE, look).await;
            }
            self.u_hand_over(&w).await?;
            if let Some(sab) = sab {
                let stop = self.u_stop_withdrawn(&w, sab.as_ref());
                let _ = tokio::time::timeout(super::GOODBYE, stop).await;
            }
        }
        self.usenet_delete(a)
    }

    /// Admin only: removes the connection. The next round gives its albums to the other services;
    /// without one they stay in the wanted list and wait. Downloads that should still end no longer
    /// keep their album from anybody.
    pub fn usenet_delete(&self, a: &Actor) -> Result<()> {
        let w = self.usenet_admin(a)?;
        if let Some(old) = self.usenet_stored()? {
            let top = PathBuf::from(old.complete_dir);
            self.uedit(w, |s| s.left = vec![top.join(old.category), top])?;
        }
        self.c.settings.remove(KEY)
    }

    /// Admin only: asks Prowlarr and SABnzbd who they are. A key left out is the saved one,
    /// but only for the saved address.
    pub async fn usenet_probe(&self, a: &Actor, i: UsenetProbeInput) -> Result<UsenetProbe> {
        let w = self.usenet_admin(a)?;
        let prowlarr_url = Self::base(&i.prowlarr_url, "prowlarrUrl")?;
        let sab_url = Self::base(&i.sab_url, "sabUrl")?;
        let old = self.usenet_stored()?;
        let key = |typed: &Option<String>, same: bool, blob: Option<&String>, f: &'static str| {
            match typed.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                Some(k) => Ok(k.to_owned()),
                None => blob
                    .filter(|_| same)
                    .and_then(|b| Self::open(w, b))
                    .ok_or_else(|| EngineError::invalid(f, "enter the API key")),
            }
        };
        let pk = key(
            &i.prowlarr_api_key,
            old.as_ref().is_some_and(|o| o.prowlarr_url == prowlarr_url),
            old.as_ref().map(|o| &o.prowlarr_key),
            "prowlarrApiKey",
        )?;
        let sk = key(
            &i.sab_api_key,
            old.as_ref().is_some_and(|o| o.sab_url == sab_url),
            old.as_ref().map(|o| &o.sab_key),
            "sabApiKey",
        )?;
        let prowlarr = w
            .prowlarr
            .connect(&prowlarr_url, &pk)
            .map_err(|e| invalid("prowlarrUrl", "Prowlarr", &e))?
            .status()
            .await
            .map_err(|e| invalid("prowlarrUrl", "Prowlarr", &e))?;
        let sabnzbd = w
            .sab
            .connect(&sab_url, &sk)
            .map_err(|e| invalid("sabUrl", "SABnzbd", &e))?
            .status()
            .await
            .map_err(|e| invalid("sabUrl", "SABnzbd", &e))?;
        let complete_dir_ok = i
            .complete_dir
            .as_deref()
            .map(|d| Self::complete_dir(d).is_ok() && Path::new(d.trim()).is_dir());
        Ok(UsenetProbe {
            prowlarr,
            sabnzbd,
            complete_dir_ok,
        })
    }

    // ---- state ----

    fn ustate(&self) -> Result<State> {
        Ok(self
            .c
            .settings
            .get(STATE_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    fn uedit<R>(&self, w: &UsenetWiring, f: impl FnOnce(&mut State) -> R) -> Result<R> {
        let _g = w.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = self.ustate()?;
        let r = f(&mut s);
        let v = serde_json::to_value(&s).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(STATE_KEY, v, self.now())?;
        Ok(r)
    }

    /// Replaces a job; `false` when it is gone (an admin may have cancelled it meanwhile).
    fn uput(&self, w: &UsenetWiring, id: &str, job: Job) -> Result<bool> {
        self.uedit(w, |s| s.jobs.get_mut(id).map(|j| *j = job).is_some())
    }

    /// Ids of the requests Usenet works on (Lidarr's sync leaves them alone).
    pub(super) fn usenet_job_ids(&self) -> HashSet<String> {
        self.ustate()
            .map(|s| s.jobs.into_keys().collect())
            .unwrap_or_default()
    }

    /// The requests and albums SABnzbd may still load for an order nobody wants any more. A job
    /// that loads counts too: its request may have been deleted a moment ago. Without a saved
    /// connection nobody sees SABnzbd any more, so nothing waits for it; one that is switched off
    /// or does not answer is still there.
    pub(super) fn usenet_held(&self) -> Result<HashSet<String>> {
        if self.usenet.is_none() || self.usenet_stored()?.is_none() {
            return Ok(HashSet::new());
        }
        let st = self.ustate()?;
        let withdrawn = st.withdrawn.into_iter().filter(|x| !x.unknown);
        let loads = st
            .jobs
            .into_values()
            .filter(|j| j.stage == Stage::Downloading);
        Ok(withdrawn
            .flat_map(|x| [x.request, x.mbid])
            .chain(loads.map(|j| j.mbid))
            .filter(|x| !x.is_empty())
            .collect())
    }

    /// May SABnzbd still load this for an earlier order? Then no other service gets it, and the
    /// request says why.
    pub(super) fn usenet_holds(&self, r: &MusicRequest) -> Result<bool> {
        let all = self.usenet_held()?;
        let held = all.contains(&r.id.to_string()) || all.contains(&r.mbid);
        if held {
            self.u_note(r.id, HELD)?;
        }
        Ok(held)
    }

    /// The wanted jobs whose turn it is and which have to wait for the end of an old download.
    fn u_note_held(&self, w: &UsenetWiring) -> Result<()> {
        let (st, now) = (self.ustate()?, self.now());
        for (id, job) in &st.jobs {
            if job.stage != Stage::Wanted || !wait_over(job.next_at, now) || !st.held(id, &job.mbid)
            {
                continue;
            }
            if job.reason != "still_loading" {
                let mut j = job.clone();
                j.reason = "still_loading".into();
                j.note = HELD.into();
                self.uput(w, id, j)?;
            }
            if let Ok(rid) = id.parse() {
                self.u_note(rid, HELD)?;
            }
        }
        Ok(())
    }

    /// How far the downloads that run right now are, by request id. As old as the last look at SABnzbd.
    pub(super) fn usenet_percent(&self) -> HashMap<String, u32> {
        self.ustate()
            .map(|s| {
                s.jobs
                    .into_iter()
                    .filter(|(_, j)| j.stage == Stage::Downloading)
                    .map(|(id, j)| (id, j.pct.min(100)))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn usenet_is_live(&self) -> bool {
        self.usenet
            .as_ref()
            .is_some_and(|w| self.usenet_live(w).is_some())
    }

    /// The saved connection when it is on and both keys open.
    fn usenet_live(&self, w: &UsenetWiring) -> Option<(Stored, String, String)> {
        let s = self.usenet_stored().ok().flatten()?;
        if !s.enabled {
            return None;
        }
        let (p, k) = (Self::open(w, &s.prowlarr_key)?, Self::open(w, &s.sab_key)?);
        Some((s, p, k))
    }

    fn side(side: &Mutex<Side>) -> std::sync::MutexGuard<'_, Side> {
        side.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn u_blocked(side: &Mutex<Side>, now: i64) -> bool {
        Self::side(side).until > now
    }

    fn u_ok(side: &Mutex<Side>) {
        *Self::side(side) = Side::default();
    }

    fn u_fail(side: &Mutex<Side>, who: &str, now: i64, e: &ArrError) {
        let problem = match e {
            ArrError::Network(_) => "unreachable",
            ArrError::Unauthorized => "bad_key",
            _ => "error",
        };
        let mut s = Self::side(side);
        s.fails = s.fails.saturating_add(1);
        let wait = (BACKOFF_FIRST_MS << s.fails.saturating_sub(1).min(10)).min(BACKOFF_MAX_MS);
        s.until = now + wait;
        if s.problem.replace(problem) != Some(problem) {
            tracing::warn!(
                service = who,
                problem,
                "music requests: a service has trouble"
            );
        }
    }

    /// The job says which service it waits for.
    fn u_wait(
        &self,
        w: &UsenetWiring,
        id: &str,
        job: &Job,
        who: &str,
        e: &ArrError,
        retry_ms: i64,
    ) -> Result<()> {
        let what = match e {
            ArrError::Network(_) => "unreachable",
            ArrError::Http(..) => "error",
            _ => "refused",
        };
        let mut j = job.clone();
        if retry_ms > 0 {
            j.next_at = self.now() + retry_ms;
        }
        j.reason = format!("{}_{what}", who.to_ascii_lowercase());
        j.note = text(who, e);
        let note = j.note.clone();
        self.uput(w, id, j)?;
        if let Ok(rid) = id.parse() {
            self.u_note(rid, &note)?;
        }
        Ok(())
    }

    fn u_note(&self, id: Id, note: &str) -> Result<()> {
        let mut r = match self.c.repo.get(id) {
            Ok(r) => r,
            Err(EngineError::NotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        let was = r.state;
        if !matches!(was, RequestState::Approved | RequestState::Processing) {
            return Ok(());
        }
        let note = cut(note);
        if r.error.as_deref() == Some(note.as_str()) {
            return Ok(());
        }
        r.error = Some(note);
        r.updated_at = self.now();
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(id);
        }
        Ok(())
    }

    fn new_job(&self, mbid: &str, note: &str) -> Job {
        let now = self.now();
        Job {
            stage: Stage::Wanted,
            attempts: 0,
            next_at: now,
            reason: "queued".into(),
            note: note.to_owned(),
            guid: None,
            nzo: None,
            mark: None,
            absent_at: 0,
            quality: None,
            dest_name: String::new(),
            pct: 0,
            progress_at: now,
            seen_at: 0,
            quiet_ms: 0,
            imported_at: 0,
            imported: Vec::new(),
            moving: None,
            loaded: false,
            mbid: mbid.to_owned(),
            created_at: now,
        }
    }

    /// An approved album Usenet takes (no slskd and no Lidarr to ask first) becomes a job and
    /// counts as sent.
    fn usenet_adopt(&self, w: &UsenetWiring, r: &MusicRequest) -> Result<bool> {
        if r.state != RequestState::Approved || r.kind != MusicRequestKind::Album {
            return Ok(false);
        }
        if self.slskd_holds(r)? {
            return Ok(false);
        }
        let key = r.id.to_string();
        let note = "Waiting for the first Usenet search";
        let job = self.new_job(&r.mbid, note);
        self.uedit(w, |s| {
            s.jobs.entry(key.clone()).or_insert(job);
        })?;
        let mut r = r.clone();
        self.step(&mut r, &RequestEvent::Sent)?;
        r.error = Some(note.to_owned());
        if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
            self.uedit(w, |s| s.jobs.remove(&key))?;
            return Ok(false);
        }
        self.emit(r.id);
        Ok(true)
    }

    // ---- the run ----

    /// One round: take new albums, follow downloads, import finished ones, finish what the
    /// library has, and start at most one search.
    pub async fn usenet_run(&self) -> Result<UsenetRun> {
        let mut run = UsenetRun::default();
        if !self.enabled() {
            return Ok(run);
        }
        let Some(w) = self.usenet.clone() else {
            return Ok(run);
        };
        let Some(_round) = self.round(KEY) else {
            return Ok(run);
        };
        self.u_let_go(&w).await?;
        let live = self.usenet_live(&w);
        if let Some((cfg, _, _)) = &live {
            if !self.slskd_is_live() && !self.lidarr_live() {
                for r in self.c.repo.list(&MusicRequestFilter {
                    state: Some(RequestState::Approved),
                    limit: BATCH,
                    ..Default::default()
                })? {
                    if self.usenet_adopt(&w, &r)? {
                        run.adopted += 1;
                    }
                }
            }
            // slskd -> Usenet: albums slskd came back empty on `after_tries` times.
            let ids = self.slskd_hand_over(cfg.after_tries, |id| {
                id.parse::<Id>()
                    .ok()
                    .and_then(|i| self.c.repo.get(i).ok())
                    .is_some_and(|r| {
                        r.kind == MusicRequestKind::Album && r.state == RequestState::Processing
                    })
            })?;
            for id in ids {
                let note = "Soulseek found nothing; waiting for the first Usenet search";
                let r = id.parse().ok().and_then(|i| self.c.repo.get(i).ok());
                let job = self.new_job(r.as_ref().map_or("", |r| r.mbid.as_str()), note);
                self.uedit(&w, |s| {
                    s.jobs.entry(id.clone()).or_insert(job);
                })?;
                if let Ok(rid) = id.parse() {
                    self.u_note(rid, note)?;
                }
                run.adopted += 1;
            }
        }
        run.finished += self.usenet_settle(&w).await?;
        let Some((cfg, prowlarr_key, sab_key)) = live else {
            return Ok(run);
        };
        if Self::u_blocked(&w.sab_side, self.now()) {
            return Ok(run);
        }
        let Ok(sab) = w.sab.connect(&cfg.sab_url, &sab_key) else {
            return Ok(run);
        };
        let sab = sab.as_ref();
        let up = self.u_stop_withdrawn(&w, sab).await?;
        self.u_note_held(&w)?;
        if !up {
            return Ok(run);
        }
        let st = self.ustate()?;
        let now = self.now();
        let loads = st.jobs.values().any(|j| j.stage == Stage::Downloading);
        let due = Self::u_due(&st, now);
        if !loads && due.is_none() {
            return Ok(run);
        }
        // Also before a search: without SABnzbd its result would be of no use.
        let lists = match sab.queue().await {
            Ok(q) if loads => sab.history().await.map(|h| (q, h)),
            Ok(q) => Ok((q, Vec::new())),
            Err(e) => Err(e),
        };
        let (queue, history) = match lists {
            Ok(l) => {
                Self::u_ok(&w.sab_side);
                l
            }
            Err(e) => {
                Self::u_fail(&w.sab_side, "SABnzbd", self.now(), &e);
                if let Some((id, job)) = due {
                    self.u_wait(&w, id, job, "SABnzbd", &e, 0)?;
                }
                return Ok(run);
            }
        };
        for (id, job) in &st.jobs {
            if job.stage == Stage::Downloading
                && self
                    .u_poll(&w, &cfg, sab, id, job, &queue, &history)
                    .await?
            {
                run.imported += 1;
            }
        }
        let now = self.now();
        if Self::u_blocked(&w.prowlarr_side, now) || Self::u_blocked(&w.sab_side, now) {
            return Ok(run);
        }
        let Ok(prowlarr) = w.prowlarr.connect(&cfg.prowlarr_url, &prowlarr_key) else {
            return Ok(run);
        };
        let st = self.ustate()?;
        if let Some((id, job)) = Self::u_due(&st, now) {
            run.searched += 1;
            if self
                .u_search(&w, &cfg, prowlarr.as_ref(), sab, id, job, &st)
                .await?
            {
                run.grabbed += 1;
            }
        }
        Ok(run)
    }

    fn u_due(st: &State, now: i64) -> Option<(&String, &Job)> {
        st.jobs
            .iter()
            .filter(|(id, j)| {
                j.stage == Stage::Wanted && wait_over(j.next_at, now) && !st.held(id, &j.mbid)
            })
            .min_by_key(|(_, j)| j.next_at)
    }

    /// Admin only: the same round on demand.
    pub async fn usenet_run_now(&self, a: &Actor) -> Result<UsenetRun> {
        self.usenet_admin(a)?;
        self.usenet_run().await
    }

    /// Drops jobs whose request is gone or over, finishes those the library already has.
    async fn usenet_settle(&self, w: &UsenetWiring) -> Result<usize> {
        let st = self.ustate()?;
        let mut done = 0;
        for (id, job) in &st.jobs {
            let req = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok());
            let Some(mut r) = req else {
                self.u_drop(w, id)?;
                continue;
            };
            if !matches!(r.state, RequestState::Approved | RequestState::Processing) {
                self.u_drop(w, id)?;
                continue;
            }
            // The library was faster than the end of the import: that comes first.
            let ending = job.moving.as_ref().is_some_and(Handover::published);
            // The engine knows what it brought in, whatever the tags say.
            let read = !ending
                && job.stage == Stage::Imported
                && !job.imported.is_empty()
                && w.avail
                    .link_imported(&job.imported, r.kind, &r.mbid, self.now())?;
            let whole =
                !ending && (read || self.shelf(w.avail.as_ref(), &r.mbid).await? == Shelf::Whole);
            if whole {
                let was = r.state;
                self.step(&mut r, &RequestEvent::Library(Have::All))?;
                r.error = None;
                if self.c.repo.update_if_state(&r, was)? {
                    self.emit(r.id);
                    done += 1;
                }
                self.u_drop(w, id)?;
            } else if job.stage == Stage::Imported
                && self.now() - job.imported_at > UNMATCHED_NOTE_MS
            {
                self.u_note(
                    r.id,
                    "The files are in the library folder, but the library has not read all of them yet",
                )?;
            }
        }
        Ok(done)
    }

    /// Forgets a job. A download that still runs is remembered until SABnzbd has stopped it.
    fn u_drop(&self, w: &UsenetWiring, id: &str) -> Result<bool> {
        let now = self.now();
        let job = self.uedit(w, |s| {
            let job = s.jobs.remove(id);
            s.withdrawn
                .extend(job.as_ref().and_then(|j| Withdrawn::of(id, j, now)));
            job
        })?;
        if let Some(m) = job.as_ref().and_then(|j| j.moving.as_ref()) {
            m.undo();
        }
        Ok(job.is_some())
    }

    /// Stops the withdrawn orders in SABnzbd: only what is still in its queue, by the saved id, or
    /// for an order whose answer never came by its mark. `false`: SABnzbd has trouble, later again.
    async fn u_stop_withdrawn(&self, w: &UsenetWiring, sab: &dyn SabApi) -> Result<bool> {
        for x in self.ustate()?.withdrawn {
            let (nzo, over) = match (&x.nzo, &x.mark) {
                (Some(nzo), _) => (Some(nzo.clone()), true),
                (None, Some(mark)) => match sab.find(mark).await {
                    // One of them is ours, and the album would load twice beside it.
                    Ok((q, h)) if x.twins => {
                        let works = |h: &HistorySlot| matches!(h.outcome, Outcome::Working);
                        (None, q.is_empty() && !h.iter().any(works))
                    }
                    Ok((q, h)) => match one_order(&q, &h) {
                        Found::One(nzo) => (Some(nzo), true),
                        Found::Many => {
                            tracing::warn!(
                                "music requests: SABnzbd lists several entries for one withdrawn order, none is touched"
                            );
                            self.uedit(w, |s| {
                                for y in s.withdrawn.iter_mut().filter(|y| **y == x) {
                                    y.twins = true;
                                }
                            })?;
                            (None, false)
                        }
                        Found::None => {
                            // Not on its way any more: it no longer keeps the album back.
                            if !x.unknown && self.now() - x.at > ORDER_MS {
                                self.uedit(w, |s| {
                                    for y in s.withdrawn.iter_mut().filter(|y| **y == x) {
                                        y.unknown = true;
                                    }
                                })?;
                            }
                            (None, self.now() - x.at > WITHDRAWN_MS)
                        }
                    },
                    Err(e) => {
                        if !self.u_skip_withdrawn(w, &e) {
                            return Ok(false);
                        }
                        continue;
                    }
                },
                (None, None) => (None, true),
            };
            if let Some(nzo) = nzo
                && let Err(e) = sab.cancel(&nzo).await
            {
                if !self.u_skip_withdrawn(w, &e) {
                    return Ok(false);
                }
                // It refuses: over only when the download is not in its queue any more.
                let queue = match &x.mark {
                    Some(mark) => sab.find(mark).await.map(|(q, _)| q),
                    None => sab.queue().await,
                };
                if queue.is_ok_and(|q| q.iter().all(|q| q.nzo_id != nzo)) {
                    self.uedit(w, |s| s.withdrawn.retain(|y| *y != x))?;
                }
                continue;
            }
            if over {
                self.uedit(w, |s| s.withdrawn.retain(|y| *y != x))?;
            }
        }
        Ok(true)
    }

    /// SABnzbd did not stop a withdrawn order. `false`: it is away or refuses the key, so nothing
    /// else works either. Any other error is about this one: the others go on, and it is tried
    /// again next round.
    fn u_skip_withdrawn(&self, w: &UsenetWiring, e: &ArrError) -> bool {
        let up = !matches!(e, ArrError::Network(_) | ArrError::Unauthorized);
        if !up {
            Self::u_fail(&w.sab_side, "SABnzbd", self.now(), e);
        }
        up
    }

    /// The job goes back to wanted with a longer pause; `ban` keeps its release away for a
    /// week. What SABnzbd still holds of it is removed.
    #[allow(clippy::too_many_arguments)]
    async fn u_fail_job(
        &self,
        w: &UsenetWiring,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
        code: &str,
        note: &str,
        ban: bool,
    ) -> Result<()> {
        let now = self.now();
        // Without a clear end in SABnzbd the old download is stopped later, before a new order.
        let open = match &job.nzo {
            Some(nzo) => sab.remove(nzo).await.is_err(),
            None => job.mark.is_some(),
        };
        if open && let Some(x) = Withdrawn::of(id, job, now) {
            self.uedit(w, |s| s.withdrawn.push(x))?;
        }
        if ban && let Some(g) = job.guid.clone() {
            self.uedit(w, |s| s.bad_releases.insert(g, now + BAD_RELEASE_MS))?;
        }
        let mut j = job.clone();
        j.stage = Stage::Wanted;
        j.attempts = j.attempts.saturating_add(1);
        j.next_at = now + wanted_delay(j.attempts);
        j.reason = code.to_owned();
        j.note = cut(note);
        j.guid = None;
        j.nzo = None;
        j.mark = None;
        j.absent_at = 0;
        j.moving = None;
        j.pct = 0;
        self.uput(w, id, j.clone())?;
        if let Ok(rid) = id.parse() {
            self.u_note(rid, &format!("{} (try {})", j.note, j.attempts))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn u_search(
        &self,
        w: &UsenetWiring,
        cfg: &Stored,
        prowlarr: &dyn ProwlarrApi,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
        st: &State,
    ) -> Result<bool> {
        let Ok(rid) = id.parse::<Id>() else {
            return Ok(false);
        };
        let r = self.c.repo.get(rid)?;
        let query = search_text(r.artist.as_deref(), &r.title);
        let found = match prowlarr.search(&query).await {
            Ok(x) => {
                Self::u_ok(&w.prowlarr_side);
                x
            }
            Err(e) => {
                Self::u_fail(&w.prowlarr_side, "Prowlarr", self.now(), &e);
                // Behind the others: one title Prowlarr fails at must not hold them up.
                let wait = match e {
                    ArrError::Network(_) => OFFLINE_RETRY_MS,
                    _ => SEARCH_RETRY_MS,
                };
                self.u_wait(w, id, job, "Prowlarr", &e, wait)?;
                return Ok(false);
            }
        };
        let now = self.now();
        let banned = |g: &str| {
            let until = st.bad_releases.get(g);
            until.is_some_and(|t| still_waits(*t, now, BAD_RELEASE_MS))
        };
        let picks = rank_releases(&found, r.artist.as_deref(), &r.title, &cfg.formats, &banned);
        // A release that is only skipped for now is there all the same.
        let there = !picks.is_empty()
            || !rank_releases(&found, r.artist.as_deref(), &r.title, &cfg.formats, &|_| {
                false
            })
            .is_empty();
        self.note_look(rid, super::looks::USENET, there)?;
        if picks.is_empty() {
            let (code, note) = if found.is_empty() {
                ("no_results", "No Usenet release found for this album")
            } else {
                (
                    "no_match",
                    "Usenet releases came back, but none is this album in FLAC or MP3 320/V0",
                )
            };
            self.u_fail_job(w, sab, id, job, code, note, false).await?;
            return Ok(false);
        }
        let name = safe_name(&format!(
            "{} - {}",
            r.artist.as_deref().unwrap_or("Unknown"),
            r.title
        ));
        for (rel, quality) in picks.into_iter().take(GRAB_TRIES) {
            // Saved before it is sent: when the answer gets lost or the engine stops here, the
            // mark finds the order again instead of a second one being made.
            let mark = to_hex(&rand::random::<[u8; 8]>());
            let mut j = job.clone();
            j.stage = Stage::Downloading;
            j.guid = Some(rel.guid.clone());
            j.nzo = None;
            j.mark = Some(mark.clone());
            j.loaded = false;
            j.absent_at = 0;
            j.quality = Some(quality.to_owned());
            j.dest_name = name.clone();
            j.pct = 0;
            (j.seen_at, j.quiet_ms) = (0, 0);
            j.progress_at = self.now();
            j.reason = "ordering".into();
            j.note = format!("Handing {} ({quality}) to SABnzbd", rel.title);
            // Removed or switched off while the search ran: nobody could end the order later.
            if self.usenet_live(w).is_none() || !self.uput(w, id, j.clone())? {
                return Ok(false);
            }
            let sent = sab
                .add_url(
                    &rel.download_url,
                    &format!("{name} - {mark}"),
                    &cfg.category,
                )
                .await;
            match sent {
                Ok(nzo) => {
                    Self::u_ok(&w.sab_side);
                    j.nzo = Some(nzo);
                    j.progress_at = self.now();
                    j.reason = "downloading".into();
                    j.note = format!("Downloading {} ({quality}) through SABnzbd", rel.title);
                    let note = j.note.clone();
                    if let Some(x) = Withdrawn::of(id, &j, self.now())
                        && !self.uput(w, id, j)?
                    {
                        self.uedit(w, |s| s.withdrawn.push(x))?;
                        return Ok(false);
                    }
                    self.u_note(rid, &note)?;
                    return Ok(true);
                }
                Err(ArrError::Http(c, _)) if c < 500 => {
                    let g = rel.guid;
                    self.uedit(w, |s| s.bad_releases.insert(g, now + BAD_RELEASE_MS))?;
                }
                // It may have arrived all the same: the next round looks for the mark.
                Err(e @ (ArrError::Network(_) | ArrError::Http(..) | ArrError::Parse)) => {
                    Self::u_fail(&w.sab_side, "SABnzbd", self.now(), &e);
                    self.u_wait(w, id, &j, "SABnzbd", &e, 0)?;
                    return Ok(false);
                }
                // A wrong key is the setup's fault, never the release's: no ban, try again later.
                Err(e) => {
                    Self::u_fail(&w.sab_side, "SABnzbd", self.now(), &e);
                    self.u_wait(w, id, job, "SABnzbd", &e, 0)?;
                    return Ok(false);
                }
            }
        }
        self.u_fail_job(
            w,
            sab,
            id,
            job,
            "grab_failed",
            "SABnzbd refused the best releases",
            false,
        )
        .await?;
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    async fn u_poll(
        &self,
        w: &UsenetWiring,
        cfg: &Stored,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
        queue: &[QueueSlot],
        history: &[HistorySlot],
    ) -> Result<bool> {
        if job.moving.is_some() {
            // Whatever SABnzbd says about it by now.
            return self.u_move(w, sab, id, job).await;
        }
        let Some(nzo) = job.nzo.as_deref() else {
            if let Some(mark) = &job.mark {
                self.u_find_order(w, sab, id, job, mark).await?;
                return Ok(false);
            }
            self.u_fail_job(
                w,
                sab,
                id,
                job,
                "lost",
                "The download has no SABnzbd id",
                false,
            )
            .await?;
            return Ok(false);
        };
        let now = self.now();
        let mut in_history = history.iter().find(|h| h.nzo_id == nzo).cloned();
        let mut in_queue = queue.iter().find(|q| q.nzo_id == nzo).cloned();
        if in_history.is_none()
            && in_queue.is_none()
            && now - job.progress_at > MISSING_MS
            && let Some(mark) = &job.mark
        {
            // The lists are cut at 200 entries: ask for this one before it counts as lost.
            match sab.find(mark).await {
                Ok((q, h)) => {
                    in_history = h.into_iter().find(|h| h.nzo_id == nzo);
                    in_queue = q.into_iter().find(|q| q.nzo_id == nzo);
                }
                Err(e) => {
                    Self::u_fail(&w.sab_side, "SABnzbd", self.now(), &e);
                    return Ok(false);
                }
            }
        }
        if let Some(h) = &in_history {
            return match &h.outcome {
                Outcome::Completed => self.u_import(w, cfg, sab, id, job, h).await,
                Outcome::Failed(why) => {
                    let note = format!("SABnzbd could not finish the download: {why}");
                    self.u_fail_job(w, sab, id, job, "download_failed", &note, true)
                        .await?;
                    Ok(false)
                }
                Outcome::Working => {
                    self.touch(w, id, job, job.pct)?;
                    Ok(false)
                }
            };
        }
        if let Some(q) = &in_queue {
            if q.percent != job.pct {
                self.touch(w, id, job, q.percent)?;
                return Ok(false);
            }
            let mut j = job.clone();
            // Paused or behind other downloads it may stand still as long as it likes.
            let runs = !["paused", "queued"]
                .iter()
                .any(|s| q.status.eq_ignore_ascii_case(s));
            if runs && j.seen_at > 0 {
                j.quiet_ms += (now - j.seen_at).clamp(0, LOOK_MS);
            }
            j.seen_at = now;
            if j.quiet_ms <= STALL_MS {
                self.uput(w, id, j)?;
            } else {
                self.u_fail_job(
                    w,
                    sab,
                    id,
                    job,
                    "stalled",
                    "The download did not move for hours",
                    true,
                )
                .await?;
            }
            return Ok(false);
        }
        if now - job.progress_at > MISSING_MS {
            self.u_fail_job(
                w,
                sab,
                id,
                job,
                "lost",
                "SABnzbd no longer lists the download",
                false,
            )
            .await?;
        }
        Ok(false)
    }

    fn touch(&self, w: &UsenetWiring, id: &str, job: &Job, pct: u32) -> Result<()> {
        let mut j = job.clone();
        j.pct = pct;
        j.progress_at = self.now();
        (j.seen_at, j.quiet_ms) = (j.progress_at, 0);
        self.uput(w, id, j)?;
        Ok(())
    }

    /// An order whose answer never came: exactly one entry with its mark is ours. None at all for
    /// a while: it never arrived. Several: nothing is touched and the admin is told.
    async fn u_find_order(
        &self,
        w: &UsenetWiring,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
        mark: &str,
    ) -> Result<()> {
        let found = match sab.find(mark).await {
            Ok((q, h)) => one_order(&q, &h),
            Err(e) => {
                Self::u_fail(&w.sab_side, "SABnzbd", self.now(), &e);
                return Ok(());
            }
        };
        let now = self.now();
        let mut j = job.clone();
        match found {
            Found::One(nzo) => {
                j.nzo = Some(nzo);
                j.progress_at = now;
                j.reason = "downloading".into();
                j.note = "Downloading through SABnzbd".into();
            }
            Found::None if job.absent_at == 0 => j.absent_at = now,
            Found::None if now - job.absent_at < ORDER_MS => return Ok(()),
            Found::None => {
                let note = "The order did not reach SABnzbd";
                return self
                    .u_fail_job(w, sab, id, job, "order_lost", note, false)
                    .await;
            }
            Found::Many => {
                j.reason = "order_unclear".into();
                j.note = "SABnzbd lists several entries for this order. None was touched, please look there".into();
            }
        }
        let note = j.note.clone();
        self.uput(w, id, j)?;
        if let Ok(rid) = id.parse() {
            self.u_note(rid, &note)?;
        }
        Ok(())
    }

    /// Checks the finished folder and takes it over. A folder that is not the album goes to
    /// quarantine.
    async fn u_import(
        &self,
        w: &UsenetWiring,
        cfg: &Stored,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
        done: &HistorySlot,
    ) -> Result<bool> {
        let req = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok());
        let expect: Option<(String, AlbumTracks)> = match (&w.verify, req) {
            (Some(_), Some(r)) => w
                .albums
                .tracks(&r.mbid)
                .await
                .ok()
                .flatten()
                .map(|a| (r.mbid, a)),
            _ => None,
        };
        // Walking the finished folder, probing the headers and moving (across file systems:
        // copying) a whole album block for seconds; that never parks a runtime worker.
        let me = self.clone();
        let cfg_b = cfg.clone();
        let job_b = job.clone();
        let storage = done.storage.clone();
        let verify = w.verify.clone();
        let plan = tokio::task::spawn_blocking(move || -> std::result::Result<Handover, Fail> {
            let (cfg, job) = (&cfg_b, &job_b);
            let root = me
                .music_root()
                .map_err(|_| "No music library with music switched on".to_owned())?;
            let dir = finished_dir(cfg, &storage).ok_or_else(|| {
                "The finished folder is not in SABnzbd's complete folder as the engine sees it"
                    .to_owned()
            })?;
            let mut found: Vec<(PathBuf, PathBuf)> = walk(&dir)
                .into_iter()
                .filter(|(p, _)| audio(p))
                .filter_map(|(p, _)| {
                    p.strip_prefix(&dir)
                        .ok()
                        .map(|r| (p.clone(), r.to_path_buf()))
                })
                .collect();
            found.sort();
            if found.is_empty() {
                return Err("The download holds no audio files".into());
            }
            if let Some(probe) = &verify {
                let paths: Vec<PathBuf> = found.iter().map(|(p, _)| p.clone()).collect();
                let (mbid, album) = match &expect {
                    Some((m, a)) => (m.as_str(), Some(a)),
                    None => ("", None),
                };
                if let Err(b) = verify::check(
                    probe.as_ref(),
                    &paths,
                    job.quality.as_deref(),
                    album,
                    mbid,
                    None,
                ) {
                    return Err(Fail::Bad(b, found));
                }
            }
            // Cover pictures next to the tracks come along.
            let pictures = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    matches!(ext(p).as_deref(), Some("jpg" | "jpeg" | "png"))
                        && std::fs::symlink_metadata(p)
                            .is_ok_and(|m| m.is_file() && m.len() < 20 * 1024 * 1024)
                })
                .map(|p| (p, true))
                .collect();
            let name = if job.dest_name.is_empty() {
                "Album"
            } else {
                &job.dest_name
            };
            // The job's own folder (NZB leftovers, `.nfo`) goes; the complete folder stays.
            let own = dir.starts_with(&cfg.complete_dir) && dir != Path::new(&cfg.complete_dir);
            let load = Load {
                name,
                single: false,
                files: found.into_iter().map(|(p, rel)| (p, rel, true)).collect(),
                pictures,
                top: &cfg.complete_dir,
                own_dir: own.then_some(dir),
            };
            Ok(Handover::new(&root.join(STAGING), load)?)
        })
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        match plan {
            Ok(plan) => {
                let mut j = job.clone();
                j.moving = Some(plan);
                j.next_at = 0;
                // Saved before the first file: after a stop the next round goes on with it.
                if !self.uput(w, id, j.clone())? {
                    return Ok(false);
                }
                self.u_move(w, sab, id, &j).await
            }
            // The same release is banned: the next try takes another one instead of loading up to
            // 4 GB again and again.
            Err(Fail::Msg(msg)) => {
                self.u_fail_job(w, sab, id, job, "import_failed", &msg, true)
                    .await?;
                Ok(false)
            }
            Err(Fail::Bad(b, found)) => {
                let base = Path::new(&cfg.complete_dir).join(QUARANTINE);
                let stem = if job.dest_name.is_empty() {
                    "Album"
                } else {
                    &job.dest_name
                };
                let mut name = stem.to_owned();
                let mut n = 1;
                while base.join(&name).exists() || self.ustate()?.quarantine.contains_key(&name) {
                    n += 1;
                    name = format!("{stem} ({n})");
                }
                let mut moved = 0u32;
                for (from, rel) in &found {
                    let plain = rel
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)));
                    if plain && move_file(from, &base.join(&name).join(rel)).is_ok() {
                        moved += 1;
                    }
                }
                let q = Quarantined {
                    request_id: id.to_owned(),
                    reason: b.code.to_owned(),
                    note: cut(&b.note),
                    files: moved,
                    at: self.now(),
                };
                self.uedit(w, |s| s.quarantine.insert(name, q))?;
                if let Some(dir) = finished_dir(cfg, &done.storage)
                    && dir.starts_with(&cfg.complete_dir)
                    && dir != Path::new(&cfg.complete_dir)
                {
                    let _ = std::fs::remove_dir_all(&dir);
                }
                let note = format!("Quarantined: {}", b.note);
                self.u_fail_job(w, sab, id, job, "quarantined", &note, true)
                    .await?;
                Ok(false)
            }
        }
    }

    /// Is the request still open and this its order?
    fn u_wanted(&self, id: &str, mark: Option<&str>) -> bool {
        let open = id
            .parse::<Id>()
            .ok()
            .and_then(|i| self.c.repo.get(i).ok())
            .is_some_and(|r| matches!(r.state, RequestState::Approved | RequestState::Processing));
        open && self
            .ustate()
            .is_ok_and(|s| s.jobs.get(id).is_some_and(|j| j.mark.as_deref() == mark))
    }

    /// Takes the album into `<root>/Swiftly Import/<name>` (or goes on with it), then clears it
    /// away in SABnzbd and starts the scan.
    async fn u_move(
        &self,
        w: &UsenetWiring,
        sab: &dyn SabApi,
        id: &str,
        job: &Job,
    ) -> Result<bool> {
        let ready = wait_over(job.next_at, self.now());
        let Some(mut plan) = job.moving.clone().filter(|_| ready) else {
            return Ok(false);
        };
        let (me, w_b, id_b, job_b) = (self.clone(), w.clone(), id.to_owned(), job.clone());
        // Copying a whole album across file systems takes minutes.
        let (end, mut plan) = tokio::task::spawn_blocking(move || {
            if me.u_wanted(&id_b, job_b.mark.as_deref())
                && !plan.published()
                && !w_b.ingest.ready(plan.base())
            {
                return (End::Later(AWAY.into()), plan);
            }
            let end = plan.run(
                || me.u_wanted(&id_b, job_b.mark.as_deref()),
                |p| {
                    let mut j = job_b.clone();
                    j.moving = Some(p.clone());
                    me.uput(&w_b, &id_b, j).unwrap_or(false)
                },
            );
            (end, plan)
        })
        .await
        .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        let mut j = job.clone();
        let (done, note) = match end {
            End::Done(dest) => {
                if let Some(nzo) = &job.nzo {
                    let _ = sab.remove(nzo).await;
                }
                w.ingest.scan(dest);
                j.stage = Stage::Imported;
                j.imported = plan.tracks();
                j.moving = None;
                j.imported_at = self.now();
                j.reason = "imported".into();
                (
                    true,
                    "In the library folder, waiting for the scan".to_owned(),
                )
            }
            End::Later(why) => {
                j.next_at = self.now() + plan.pause();
                j.moving = Some(plan);
                j.reason = "import_waits".into();
                (false, format!("{why}. It goes on later"))
            }
            End::Gone => return Ok(false),
            End::Broken(why) => {
                self.u_fail_job(w, sab, id, job, "import_failed", &why, true)
                    .await?;
                return Ok(false);
            }
        };
        j.note.clone_from(&note);
        if self.uput(w, id, j)?
            && let Ok(rid) = id.parse()
        {
            self.u_note(rid, &note)?;
        }
        Ok(done)
    }

    // ---- lists ----

    /// Admin only: every album Usenet works on, with why it waits.
    pub fn usenet_wanted(&self, a: &Actor) -> Result<Vec<WantedView>> {
        self.usenet_admin(a)?;
        let mut out = Vec::new();
        for (id, j) in self.ustate()?.jobs {
            let Some(r) = id.parse::<Id>().ok().and_then(|i| self.c.repo.get(i).ok()) else {
                continue;
            };
            out.push(WantedView {
                request_id: id,
                title: r.title,
                artist: r.artist,
                stage: j.stage.name(),
                attempts: j.attempts,
                next_attempt_at: (j.stage == Stage::Wanted).then_some(j.next_at),
                reason: j.reason,
                note: j.note,
                user: None,
            });
        }
        out.sort_by_key(|v| (v.stage != "wanted", v.next_attempt_at));
        Ok(out)
    }

    /// Admin only: the folders that failed the check, newest first.
    pub fn usenet_quarantine(&self, a: &Actor) -> Result<Vec<QuarantineView>> {
        self.usenet_admin(a)?;
        let mut out: Vec<QuarantineView> = self
            .ustate()?
            .quarantine
            .into_iter()
            .map(|(id, q)| {
                let r = q
                    .request_id
                    .parse::<Id>()
                    .ok()
                    .and_then(|i| self.c.repo.get(i).ok());
                QuarantineView {
                    id,
                    request_id: q.request_id,
                    title: r.as_ref().map(|r| r.title.clone()).unwrap_or_default(),
                    artist: r.and_then(|r| r.artist),
                    reason: q.reason,
                    note: q.note,
                    user: None,
                    files: q.files,
                    at: q.at,
                }
            })
            .collect();
        out.sort_by_key(|q| std::cmp::Reverse(q.at));
        Ok(out)
    }

    /// Admin only: the quarantined folder is the album after all. It moves into the import
    /// folder, the scan starts, and the request waits for the library as after a normal import.
    pub fn usenet_quarantine_release(&self, a: &Actor, id: &str) -> Result<()> {
        let w = self.usenet_admin(a)?.clone();
        let (cfg, _, _) = self.usenet_live(&w).ok_or(EngineError::NotFound)?;
        let q = self
            .ustate()?
            .quarantine
            .get(id)
            .cloned()
            .ok_or(EngineError::NotFound)?;
        let src = Path::new(&cfg.complete_dir).join(QUARANTINE).join(id);
        if safe_name(id) != id || !src.is_dir() {
            return Err(EngineError::NotFound);
        }
        let base = self.music_root()?.join(STAGING);
        if !w.ingest.ready(&base) {
            return Err(EngineError::Offline { path: base });
        }
        let mut dest = base.join(id);
        let mut n = 1;
        while dest.exists() {
            n += 1;
            dest = base.join(format!("{id} ({n})"));
        }
        for (from, _) in walk(&src) {
            let rel = from.strip_prefix(&src).map_err(|_| EngineError::NotFound)?;
            move_file(&from, &dest.join(rel)).map_err(|e| EngineError::Io(e.to_string()))?;
        }
        let _ = std::fs::remove_dir_all(&src);
        let tracks = tracks_below(&dest);
        w.ingest.scan(dest);
        let now = self.now();
        let key = id.to_owned();
        let rid = q.request_id;
        self.uedit(&w, |s| {
            s.quarantine.remove(&key);
            if let Some(j) = s.jobs.get_mut(&rid) {
                j.stage = Stage::Imported;
                j.imported = tracks;
                j.imported_at = now;
                j.reason = "imported".into();
                j.note = "Released from quarantine, waiting for the scan".into();
            }
        })?;
        Ok(())
    }

    /// Admin only: throws the quarantined files away.
    pub fn usenet_quarantine_delete(&self, a: &Actor, id: &str) -> Result<()> {
        let w = self.usenet_admin(a)?.clone();
        let (cfg, _, _) = self.usenet_live(&w).ok_or(EngineError::NotFound)?;
        if safe_name(id) != id {
            return Err(EngineError::NotFound);
        }
        let key = id.to_owned();
        self.uedit(&w, |s| s.quarantine.remove(&key))?
            .ok_or(EngineError::NotFound)?;
        let _ = std::fs::remove_dir_all(Path::new(&cfg.complete_dir).join(QUARANTINE).join(id));
        Ok(())
    }

    /// Admin only: search again now. NotFound when Usenet has no job for the request, so the
    /// caller can try another backend.
    pub fn usenet_wanted_retry(&self, a: &Actor, id: Id) -> Result<()> {
        let w = self.usenet_admin(a)?.clone();
        let key = id.to_string();
        let now = self.now();
        let had = self.uedit(&w, |s| match s.jobs.get_mut(&key) {
            Some(j) if j.stage == Stage::Wanted => {
                j.next_at = now;
                true
            }
            Some(_) => true,
            None => false,
        })?;
        if had {
            return Ok(());
        }
        let mut r = self.c.repo.get(id)?;
        if r.state != RequestState::Failed {
            return Err(EngineError::NotFound);
        }
        let was = r.state;
        self.step(&mut r, &RequestEvent::Retry)?;
        r.error = None;
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(id);
        }
        Ok(())
    }

    /// Admin only: stops looking. The download in SABnzbd is removed and the request fails with
    /// a note. NotFound when Usenet has no job for the request.
    pub async fn usenet_wanted_cancel(&self, a: &Actor, id: Id) -> Result<()> {
        let w = self.usenet_admin(a)?.clone();
        let key = id.to_string();
        if !self.u_drop(&w, &key)? {
            return Err(EngineError::NotFound);
        }
        // What does not work now is done by a later round.
        if let Some((cfg, _, sab_key)) = self.usenet_live(&w)
            && let Ok(sab) = w.sab.connect(&cfg.sab_url, &sab_key)
        {
            let _ = self.u_stop_withdrawn(&w, sab.as_ref()).await;
        }
        let mut r = self.c.repo.get(id)?;
        let was = r.state;
        if matches!(was, RequestState::Approved | RequestState::Processing) {
            self.step(&mut r, &RequestEvent::SendFailed)?;
            r.error = Some("Cancelled by an admin".into());
            if self.c.repo.update_if_state(&r, was)? {
                self.emit(id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_in_trouble_is_named() {
        for e in [
            ArrError::Network("refused".into()),
            ArrError::Unauthorized,
            ArrError::NotFound,
            ArrError::Redirected,
            ArrError::Http(500, String::new()),
            ArrError::Parse,
        ] {
            let t = text("SABnzbd", &e);
            assert_eq!(t.matches("SABnzbd").count(), 1, "{t}");
        }
    }

    /// The clock ran ten years ahead for a moment and is right again.
    #[test]
    fn a_wait_from_a_clock_that_ran_ahead_is_over() {
        let now = 1_800_000_000_000;
        let due = |next_at: i64| {
            let st: State = serde_json::from_value(serde_json::json!({
                "jobs": {"a": {"stage": "wanted", "attempts": 1, "next_at": next_at,
                               "reason": "", "note": "", "created_at": 1}},
                "bad_releases": {},
                "quarantine": {},
            }))
            .unwrap();
            MusicRequests::u_due(&st, now).is_some()
        };
        assert!(due(now));
        assert!(!due(now + 1));
        assert!(!due(now + wanted_delay(40)), "the longest real wait");
        assert!(due(now + 3650 * 86_400_000));
    }

    fn rel(title: &str, size: u64, guid: &str) -> Release {
        Release {
            guid: guid.into(),
            title: title.into(),
            size,
            download_url: format!("http://prowlarr/dl/{guid}"),
            indexer: "x".into(),
        }
    }

    #[test]
    fn the_cleanest_flac_release_of_the_album_comes_first() {
        let mb = 1024 * 1024;
        let found = vec![
            rel("Radiohead - OK Computer (1997) [MP3 320]", 120 * mb, "a"),
            rel("Radiohead - OK Computer 1997 FLAC", 300 * mb, "b"),
            rel(
                "Radiohead - OK Computer [FLAC] Deluxe Edition Remastered",
                500 * mb,
                "c",
            ),
            rel("Radiohead - Discography FLAC OK Computer", 900 * mb, "d"),
            rel("Radiohead - Kid A FLAC", 300 * mb, "e"),
            rel("Radiohead - OK Computer 128kbps", 60 * mb, "f"),
            rel("Radiohead - OK Computer FLAC", mb, "g"),
        ];
        let none = |_: &str| false;
        let formats = vec!["flac".to_owned(), "mp3".to_owned()];
        let got = rank_releases(&found, Some("Radiohead"), "OK Computer", &formats, &none);
        let ids: Vec<&str> = got.iter().map(|(r, _)| r.guid.as_str()).collect();
        assert_eq!(ids, ["b", "c", "a"]);
        let only_mp3 = vec!["mp3".to_owned()];
        let got = rank_releases(&found, Some("Radiohead"), "OK Computer", &only_mp3, &none);
        assert_eq!(got.len(), 1);
        let ban_b = |g: &str| g == "b";
        let got = rank_releases(&found, Some("Radiohead"), "OK Computer", &formats, &ban_b);
        assert_eq!(got[0].0.guid, "c");
    }
}
