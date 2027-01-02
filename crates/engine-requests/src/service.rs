//! The request use cases. Sync parts (create, approve, list, availability) never touch the
//! network; async parts (send to Radarr/Sonarr, queue progress, TMDB, connection tests) do.
//! Visibility has one rule: a request is seen by its owner and by users with the `manage` or
//! `view requests` right (SECURITY.md 2.13); everybody else gets `NotFound`. Changing a request
//! stays with the owner (while pending; taking it back, while nothing of it is here) and with managers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use engine_domain::requests::{
    ArrExtras, ArrKind, ArrRepo, ArrService, AvailabilityRepo, DiscoverCard, Have, QuotaDefaults,
    Request, RequestEvent, RequestFilter, RequestKind, RequestPerm, RequestRepo, RequestRights,
    RequestSeason, RequestState, TitleDetail, transition,
};
use engine_domain::{EngineError, Event, EventSink, Id, Policy, Result, SettingRepo};
use serde::Serialize;

use crate::arr::{
    AddMovie, AddSeries, ArrApi, ArrConnector, ArrError, ArrStatus, Named, QueueItem, RootFolder,
};
use crate::crypto::Seal;
use crate::discover::DiscoverSource;
use crate::net::parse_base_url;

/// Who asks. Built from the session; `admin` is false for a PIN session.
#[derive(Debug, Clone, Copy)]
pub struct Actor {
    pub id: Id,
    pub admin: bool,
}

#[derive(Clone)]
pub struct RequestsConfig {
    pub repo: Arc<dyn RequestRepo>,
    pub arr: Arc<dyn ArrRepo>,
    pub avail: Arc<dyn AvailabilityRepo>,
    pub settings: Arc<dyn SettingRepo>,
    pub users: Arc<dyn engine_domain::UserRepo>,
    pub sink: Arc<dyn EventSink>,
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub seal: Seal,
    pub connector: Arc<dyn ArrConnector>,
    pub discover: Option<Arc<dyn DiscoverSource>>,
}

/// (url, stored key blob, client) the client was built for.
type CachedClient = (String, Vec<u8>, Arc<dyn ArrApi>);

/// Per-service runtime memory: failures for the backoff and the reused client.
#[derive(Default)]
struct Runtime {
    /// service id, or request id for a title a well service chokes on -> (consecutive failures, no new try before this time in
    /// Unix ms)
    backoff: BTreeMap<Id, (u32, i64)>,
    /// Services in `backoff` because of their key.
    bad_key: std::collections::BTreeSet<Id>,
    /// request id -> the newest failure in the service's history when it was sent: up to there it is not this download's
    failed_before: BTreeMap<Id, i64>,
    /// request id without a download -> when its service was last asked whether it still has the title (Unix ms)
    looked: BTreeMap<Id, i64>,
    /// request id without a download -> when its service last said whether its search is over (Unix ms, see `stuck.rs`)
    searched: BTreeMap<Id, i64>,
    /// Requests whose service was asked why it took nothing, once for each send, and when that was last asked at all (Unix ms)
    explained: (std::collections::BTreeSet<Id>, i64),
    /// request id, or id of a service that did not answer -> until when it is not asked for its files (see `held.rs`) or, while
    /// the request has no number yet, for that (`learn.rs`)
    held: BTreeMap<Id, i64>,
    /// service id -> (url, stored key blob, client)
    clients: BTreeMap<Id, CachedClient>,
    /// user -> (window start in Unix ms, calls in the window)
    calls: BTreeMap<Id, (i64, u32)>,
    /// The same for requests, the watchlist and reported problems
    asks: BTreeMap<Id, (i64, u32)>,
    /// The same for posters
    posters: BTreeMap<Id, (i64, u32)>,
    /// admin -> (window start, connection tests in the window)
    probes: BTreeMap<Id, (i64, u32)>,
    /// user -> times (Unix ms) of the requests created in the last window
    creates: BTreeMap<Id, Vec<i64>>,
    /// TMDB answers for a minute: key -> (stored at, cards)
    cards: BTreeMap<String, (i64, Vec<DiscoverCard>)>,
    details: BTreeMap<(&'static str, i64, String), (i64, TitleDetail)>,
    /// TMDB answers of the rows, the ready-made lists and the Seerr routes: key -> (stored at, answer)
    raw: BTreeMap<String, (i64, rows::Kept)>,
    /// Shared TMDB budget, in-flight calls and counters (see `rows.rs`).
    tmdb: rows::TmdbState,
    /// request id -> what the last queue poll saw of its download (time left, status, bytes);
    /// rebuilt by the next poll after a restart.
    downloads: BTreeMap<Id, QueueItem>,
    /// When somebody last read requests over HTTP (Unix ms, see `live.rs`).
    looked_at: Option<i64>,
    /// Titles on their way to Radarr/Sonarr (see `sending`).
    sending: BTreeMap<(&'static str, Option<i64>), Arc<tokio::sync::Mutex<()>>>,
    /// Requests whose files are being deleted right now (see `file_delete`).
    busy: std::collections::BTreeSet<Id>,
    /// Films and shows of the library that are being deleted right now (see `title_delete`).
    deleting: std::collections::BTreeSet<Id>,
    /// Requests whose title is being deleted, see `title_delete::NOTE_KEY`.
    deleting_asked: std::collections::BTreeSet<Id>,
}

mod browse;
mod cleanup;
mod complete;
mod delete_asks;
pub(crate) mod file_delete;
mod held;
mod hook;
pub use browse::{
    CollectionInfo, CollectionPage, Found, FoundPerson, PersonInfo, PersonPage, SeasonEpisode,
};
pub use cleanup::{CleanupDue, CleanupRun, Removed};
pub use delete_asks::{Claim as DeleteClaim, NewDeleteAsk};
mod age;
mod issues;
mod learn;
mod live;
mod name_tags;
mod out;
pub use out::{Ahead, NotOut, not_out};
mod overrides;
mod released;
mod rows;
mod seasons;
mod seerr_support;
mod sent;
mod services;
pub use services::{Service, Services};
mod standard;
mod stuck;
mod take_back;
pub use take_back::{arrived_for, asked_too, told_too};
pub(crate) mod title_delete;
mod watchlist;
mod wish;
pub use issues::{IssueQuery, IssueView, NewIssue};
pub use live::Watching;
pub use overrides::{MAX_RULES, OverrideRule, check as check_overrides};
pub use released::{RELEASED, Released};
pub use rows::{
    DiscoverSettings, ItemStatus, RowItem, RowKind, RowPage, Slider, TmdbStats, status_of,
    validate_sliders,
};
pub use seasons::SeasonStatusView;
pub use seerr_support::{QuotaView, TitleStatus};
pub use title_delete::{
    Code as DeleteCode, FileKind as TitleFileKind, Gone, Left, Listed, PartView, Refusal, Said,
    Sight, Stay, TitleDeleted, TitlePreview,
};
pub use watchlist::{AutoOutcome, AutoRequestView, WatchAdded, WatchView};
/// A list somebody confirmed is no longer what is there.
pub(crate) const DELETE_CHANGED: &str = "delete_changed";
pub(crate) use wish::QUOTA_EXCEEDED;
pub use wish::title_blocked;
pub use wish::{ApproveOverrides, NewBlock};

/// TMDB answers are reused for this long.
const CACHE_MS: i64 = 60_000;
const CACHE_MAX: usize = 256;
/// How long the log of deleted own requests is kept (longer than any sane quota window).
const QUOTA_LOG_MS: i64 = 400 * 86_400_000;
/// How long "available" is believed without a file: Radarr reports an import before the scan of
/// the library has seen it.
const GONE_AFTER_MS: i64 = 3_600_000;
/// Log entry kind of one season of a deleted show.
const SEASON_LOG: &str = "season";
const QUOTA_DEFAULT_KEY: &str = "requests.quota.default";
/// Discover calls (rows, searches, title pages) per user and minute. One page has some twelve rows and
/// each of them is a call, so this is room for turning pages with a quick hand; what goes out to TMDB
/// has a budget of its own.
pub const CALLS_PER_MINUTE: u32 = 120;
/// Presses of "Request" and the like per user and minute, counted apart: looking around must never
/// be the reason that a request is refused.
pub const ASKS_PER_MINUTE: u32 = 30;
/// Posters per user and minute. They have a count of their own: a page with three rows shows some
/// sixty, and with one count its pictures would leave no call for opening a title.
pub const POSTERS_PER_MINUTE: u32 = 240;
/// New requests per user in `CREATE_WINDOW_MS` (429 with a retry time after that).
pub const CREATES_PER_WINDOW: usize = 30;
const CREATE_WINDOW_MS: i64 = 600_000;

#[derive(Clone)]
pub struct Requests {
    c: RequestsConfig,
    rt: Arc<Mutex<Runtime>>,
    /// Held from the look at the limits to the stored request: two at once must not both pass.
    asking: Arc<Mutex<()>>,
    /// Issue storage (`with_issues`); without it issue calls are `NotFound`.
    issues: Option<Arc<dyn engine_domain::issues::IssueRepo>>,
    /// Blocklist storage (`with_blocklist`); without it nothing is blocked and its calls are `NotFound`.
    blocklist: Option<Arc<dyn engine_domain::requests::BlocklistRepo>>,
    /// Watchlist storage (`with_watchlist`); without it the watchlist calls are `NotFound`.
    watchlist: Option<Arc<dyn engine_domain::requests::WatchlistRepo>>,
    /// Known age ratings of outside titles (`with_ratings`); without it no rating is known.
    ratings: Option<Arc<dyn engine_domain::requests::TitleRatingRepo>>,
    /// Viewing facts and library removal (`with_cleanup`); without it the cleanup calls are `NotFound`.
    cleanup: Option<Arc<dyn engine_domain::requests::CleanupRepo>>,
    /// Who asked for a title to be deleted (`with_delete_asks`); without it those calls are `NotFound`.
    delete_asks: Option<Arc<dyn engine_domain::delete_asks::DeleteAskRepo>>,
    /// Entries whose title is being deleted. Held while one is decided or taken back, so that neither happens in between.
    deciding: Arc<Mutex<std::collections::BTreeSet<Id>>>,
    released: Released,
    /// The engine deletes files itself that no service has (see `title_delete::OWN_WAY`).
    own_way: bool,
    /// Held while one of the notes of `title_delete` is read and written back: two deletes at once must not undo each other's.
    notes: Arc<Mutex<()>>,
    /// How many open sockets want to hear of requests (see `live.rs`).
    watching: Arc<std::sync::atomic::AtomicUsize>,
    /// Titles whose tags may be out of line (see `name_tags.rs`).
    tags_due: Arc<Mutex<name_tags::Due>>,
}

/// Longest `root_folder` and most `tags` a request may carry.
pub const MAX_ROOT_FOLDER: usize = 512;
pub const MAX_TAGS: usize = 20;
const BACKOFF_BASE_MS: i64 = 30_000;
const BACKOFF_CAP_MS: i64 = 600_000;

/// What a caller asks for, TMDB facts already filled in.
#[derive(Debug, Clone, Default)]
pub struct NewRequest {
    pub kind: Option<RequestKind>,
    pub tmdb_id: i64,
    pub tvdb_id: Option<i64>,
    pub is_4k: bool,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    /// (season number, aired episodes). Required for series.
    pub seasons: Vec<(u32, u32)>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    /// TMDB says anime: a show without a chosen type becomes `anime`, so the server's anime
    /// profile and folder are used.
    pub anime: bool,
    /// TMDB facts for the override rules (not stored).
    pub facts: engine_domain::requests::TitleFacts,
    /// The watchlist makes this request (the notice says so).
    pub from_watchlist: bool,
}

/// What a pending request may be changed to; `None` leaves a part as it is.
#[derive(Debug, Clone, Default)]
pub struct EditRequest {
    /// (season number, aired episodes); replaces the seasons of a show.
    pub seasons: Option<Vec<(u32, u32)>>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Option<Vec<i64>>,
    pub series_type: Option<String>,
}

/// The same as [`EditRequest`] with season numbers only: `edit` looks them up.
#[derive(Debug, Clone, Default)]
pub struct EditRequestNumbers {
    pub seasons: Option<Vec<u32>>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Option<Vec<i64>>,
    pub series_type: Option<String>,
}

/// An admin's input for a connection. `api_key: None` (or a masked value) keeps the stored key.
#[derive(Debug, Clone)]
pub struct ArrInput {
    pub kind: ArrKind,
    pub name: String,
    pub url: String,
    pub api_key: Option<String>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub is_4k: bool,
    pub is_default: bool,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    pub minimum_availability: Option<String>,
    pub extras: ArrExtras,
}

/// A connection as the API shows it: the key only masked.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArrView {
    pub id: String,
    pub kind: ArrKind,
    pub name: String,
    pub url: String,
    pub api_key: String,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub is_4k: bool,
    pub is_default: bool,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    pub minimum_availability: Option<String>,
    #[serde(flatten)]
    pub extras: ArrExtras,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrProbe {
    pub status: ArrStatus,
    pub profiles: Vec<Named>,
    pub root_folders: Vec<RootFolder>,
    pub tags: Vec<Named>,
    /// Sonarr v3 only; empty elsewhere.
    pub language_profiles: Vec<Named>,
}

/// One connection with its live choices, for managers (no address, no key).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrOptions {
    pub id: String,
    pub kind: ArrKind,
    pub name: String,
    pub is_4k: bool,
    pub is_default: bool,
    /// False when the service did not answer; the lists are then empty.
    pub reachable: bool,
    pub profiles: Vec<Named>,
    pub root_folders: Vec<RootFolder>,
    pub tags: Vec<Named>,
    pub language_profiles: Vec<Named>,
    /// Only for a named request (`?request=`): it goes here when nobody picks another connection.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub target: bool,
    /// Only when a title was named (`?kind=&tmdbId=`, on the connection its request goes to) or a
    /// request (`?request=`, on every connection it may be approved to): the profile a request without a choice of its own gets there. Absent = not known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_profile_id: Option<i64>,
    /// The same for the root folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_root_folder: Option<String>,
    /// The same for the language profile of an old Sonarr, only for a named request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard_language_profile_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RequestRef {
    /// Only for the owner and for who may see every request: other users do not learn request ids.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub state: RequestState,
    /// Percent of its download; left out where it is of several seasons together.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Why it does not go on, as in the list of requests; only for the owner and for who may see every request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Not out yet, with the day when that is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_out: Option<NotOut>,
    /// Asked by the person who reads this.
    #[serde(skip)]
    pub own: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marked {
    #[serde(flatten)]
    pub card: DiscoverCard,
    pub in_library: bool,
    /// On the asking person's own watchlist (never anyone else's).
    pub on_watchlist: bool,
    pub request: Option<RequestRef>,
}

impl Marked {
    /// For somebody who may not open what the library has of it.
    pub fn not_here(&mut self) {
        self.in_library = false;
        self.request = self.request.take().filter(open_or_own);
    }
}

/// A fulfilled request of somebody else says that the title is here, also to who may see every request.
fn open_or_own(r: &RequestRef) -> bool {
    r.own || !is_here(r.state)
}

fn is_here(s: RequestState) -> bool {
    matches!(
        s,
        RequestState::Available | RequestState::PartiallyAvailable
    )
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetailView {
    #[serde(flatten)]
    pub detail: TitleDetail,
    pub in_library: bool,
    pub on_watchlist: bool,
    /// The film is here, but only in 4K, and HD comes from a server of its own: HD can be asked for.
    #[serde(rename = "only4k", skip_serializing_if = "std::ops::Not::not")]
    pub only_4k: bool,
    /// Episodes in the library per season.
    pub seasons_have: Vec<SeasonHaveView>,
    /// Every season on one list (shows only): TMDB totals, aired, in the library, and the
    /// status a client shows next to it.
    pub season_status: Vec<SeasonStatusView>,
    pub request: Option<RequestRef>,
    /// What a request for a show may hold (the request sheet follows it).
    pub options: engine_domain::requests::RequestOptions,
    /// No Radarr (film) or Sonarr (show) is connected: a request is kept and waits for one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_service: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeasonHaveView {
    pub season: u32,
    pub episodes: u32,
}

/// Why seasons can not be picked while the admin's switch for single seasons is off.
const WHOLE_SHOWS: &str = "a show is requested as a whole here";

/// Length limits of what a requester may choose; the service checks the values on sending.
/// TMDB has a few dozen seasons at most; a number beyond that is garbage.
fn check_season_numbers(seasons: impl Iterator<Item = u32>) -> Result<()> {
    if seasons.into_iter().any(|s| s > 1000) {
        return Err(EngineError::invalid("seasons", "a season does not exist"));
    }
    Ok(())
}

fn check_choices(root: Option<&str>, tags: &[i64]) -> Result<()> {
    if root.is_some_and(|f| f.chars().count() > MAX_ROOT_FOLDER) {
        return Err(EngineError::invalid("rootFolder", "too long"));
    }
    if tags.len() > MAX_TAGS {
        return Err(EngineError::invalid("tags", "too many"));
    }
    Ok(())
}

/// `****abcd`: never the whole key.
pub fn mask_key(key: &str) -> String {
    let n = key.chars().count();
    if n < 8 {
        "****".into()
    } else {
        format!("****{}", key.chars().skip(n - 4).collect::<String>())
    }
}

fn new_id() -> Id {
    Id::from_bytes(rand::random())
}

/// The answer to the person stays the same, the log gets the reason. `why` is the words of the source: a status or the
/// kind of error, never an address or a key.
fn tmdb_failed(what: &str, why: &str) -> EngineError {
    tracing::warn!(what, error = why, "a TMDB call failed");
    ext("tmdb")
}

fn ext(provider: &str) -> EngineError {
    EngineError::External {
        provider: provider.into(),
    }
}

fn arr_invalid(e: ArrError) -> EngineError {
    EngineError::invalid("service", e.user_text())
}

/// Radarr, Sonarr and their sisters answer the same routes, so a mixed-up port looks connected. The sentence for the
/// admin when another one of them answers; a name nobody knows (a fork) is let through.
fn other_service(kind: ArrKind, app: &str) -> Option<String> {
    let own = match kind {
        ArrKind::Radarr => "Radarr",
        ArrKind::Sonarr => "Sonarr",
    };
    ["Radarr", "Sonarr", "Lidarr", "Prowlarr"]
        .into_iter()
        .find(|n| n.eq_ignore_ascii_case(app) && *n != own)
        .map(|n| format!("Unter dieser Adresse antwortet {n}, nicht {own}."))
}

/// The names of these accounts in one read; a deleted account has none.
pub(crate) fn user_names(
    users: &dyn engine_domain::UserRepo,
    ids: impl Iterator<Item = Id>,
) -> HashMap<Id, String> {
    let wanted: HashSet<Id> = ids.collect();
    let found = match wanted.iter().next() {
        None => return HashMap::new(),
        Some(id) if wanted.len() == 1 => users.get(*id).map(|u| u.into_iter().collect()),
        Some(_) => users.list(),
    };
    found
        .unwrap_or_default()
        .into_iter()
        .filter(|u| wanted.contains(&u.id))
        .map(|u| (u.id, u.name))
        .collect()
}

fn rights_key(user: Id) -> String {
    format!("requests.rights.{user}")
}

fn rights_at(settings: &dyn SettingRepo, key: &str) -> Result<Option<RequestRights>> {
    Ok(settings
        .get(key)?
        .map(|v| serde_json::from_value(v).unwrap_or_default()))
}

/// The film rights somebody set for just this person.
pub(crate) fn own_rights(settings: &dyn SettingRepo, user: Id) -> Result<Option<RequestRights>> {
    rights_at(settings, &rights_key(user))
}

/// The film rights somebody set for this person, else for everybody; `None`: nobody set any.
pub(crate) fn stored_rights(settings: &dyn SettingRepo, user: Id) -> Result<Option<RequestRights>> {
    match own_rights(settings, user)? {
        Some(r) => Ok(Some(r)),
        None => rights_at(settings, "requests.rights.default"),
    }
}

impl Requests {
    pub fn new(c: RequestsConfig) -> Self {
        Requests {
            c,
            rt: Arc::default(),
            asking: Arc::default(),
            issues: None,
            blocklist: None,
            watchlist: None,
            ratings: None,
            cleanup: None,
            delete_asks: None,
            deciding: Arc::default(),
            released: RELEASED,
            own_way: title_delete::OWN_WAY,
            notes: Arc::default(),
            watching: Arc::default(),
            tags_due: Arc::default(),
        }
    }

    fn rt(&self) -> std::sync::MutexGuard<'_, Runtime> {
        self.rt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn asking(&self) -> std::sync::MutexGuard<'_, ()> {
        self.asking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Counts one discover call of the user; too many in a minute are refused.
    fn throttle(&self, a: &Actor) -> Result<()> {
        let now = self.now();
        let mut rt = self.rt();
        let e = rt.calls.entry(a.id).or_insert((now, 0));
        if now - e.0 >= 60_000 {
            *e = (now, 0);
        }
        e.1 += 1;
        if e.1 > CALLS_PER_MINUTE {
            let wait = (60_000 - (now - e.0)).max(1_000) as u64;
            return Err(EngineError::Busy {
                retry_after: Duration::from_millis(wait),
            });
        }
        Ok(())
    }

    /// Counts one press of "Request" (watchlist, problem) of the user.
    fn throttle_ask(&self, a: &Actor) -> Result<()> {
        let now = self.now();
        let mut rt = self.rt();
        let e = rt.asks.entry(a.id).or_insert((now, 0));
        if now - e.0 >= 60_000 {
            *e = (now, 0);
        }
        e.1 += 1;
        if e.1 > ASKS_PER_MINUTE {
            let wait = (60_000 - (now - e.0)).max(1_000) as u64;
            return Err(EngineError::Busy {
                retry_after: Duration::from_millis(wait),
            });
        }
        Ok(())
    }

    fn throttle_poster(&self, a: &Actor) -> Result<()> {
        let now = self.now();
        let mut rt = self.rt();
        let e = rt.posters.entry(a.id).or_insert((now, 0));
        if now - e.0 >= 60_000 {
            *e = (now, 0);
        }
        e.1 += 1;
        if e.1 > POSTERS_PER_MINUTE {
            let wait = (60_000 - (now - e.0)).max(1_000) as u64;
            return Err(EngineError::Busy {
                retry_after: Duration::from_millis(wait),
            });
        }
        Ok(())
    }

    /// Connection tests of an admin (they reach into the LAN): at most 10 a minute.
    fn throttle_probe(&self, a: &Actor) -> Result<()> {
        let now = self.now();
        let mut rt = self.rt();
        let e = rt.probes.entry(a.id).or_insert((now, 0));
        if now - e.0 >= 60_000 {
            *e = (now, 0);
        }
        e.1 += 1;
        if e.1 > 10 {
            let wait = (60_000 - (now - e.0)).max(1_000) as u64;
            return Err(EngineError::Busy {
                retry_after: Duration::from_millis(wait),
            });
        }
        Ok(())
    }

    fn cached_cards(&self, key: &str) -> Option<Vec<DiscoverCard>> {
        let now = self.now();
        self.rt()
            .cards
            .get(key)
            .filter(|(at, _)| now - *at < CACHE_MS)
            .map(|(_, c)| c.clone())
    }

    fn store_cards(&self, key: String, cards: &[DiscoverCard]) {
        let now = self.now();
        let mut rt = self.rt();
        if rt.cards.len() >= CACHE_MAX {
            rt.cards.retain(|_, (at, _)| now - *at < CACHE_MS);
            if rt.cards.len() >= CACHE_MAX {
                rt.cards.clear();
            }
        }
        rt.cards.insert(key, (now, cards.to_vec()));
    }

    /// True while a service (or a single request) is in its backoff after failures.
    fn blocked(&self, id: Id) -> bool {
        self.rt()
            .backoff
            .get(&id)
            .is_some_and(|(_, until)| *until > self.now())
    }

    fn note_fail(&self, id: Id, e: &ArrError) {
        let now = self.now();
        let mut rt = self.rt();
        if *e == ArrError::Unauthorized {
            rt.bad_key.insert(id);
        } else {
            rt.bad_key.remove(&id);
        }
        let e = rt.backoff.entry(id).or_insert((0, 0));
        // Sends that were under way together and failed together are one failure.
        if e.1 > now {
            return;
        }
        e.0 = e.0.saturating_add(1);
        let wait = BACKOFF_BASE_MS.saturating_mul(1i64 << e.0.min(10).saturating_sub(1));
        e.1 = now + wait.min(BACKOFF_CAP_MS);
    }

    fn note_ok(&self, id: Id) {
        let mut rt = self.rt();
        rt.backoff.remove(&id);
        rt.bad_key.remove(&id);
    }

    /// One client per service, rebuilt when its address or key changes.
    fn client(
        &self,
        svc: &ArrService,
        key: &str,
    ) -> std::result::Result<Arc<dyn ArrApi>, ArrError> {
        let blob = svc.api_key_enc.clone().unwrap_or_default();
        if let Some((url, b, c)) = self.rt().clients.get(&svc.id)
            && *url == svc.url
            && *b == blob
        {
            return Ok(Arc::clone(c));
        }
        let c: Arc<dyn ArrApi> = Arc::from(self.c.connector.connect(svc, key)?);
        self.rt()
            .clients
            .insert(svc.id, (svc.url.clone(), blob, Arc::clone(&c)));
        Ok(c)
    }

    /// Saves after a change that started from state `was`; a lost race is an error for the caller.
    fn save(&self, r: &Request, was: RequestState) -> Result<()> {
        if self.c.repo.update_if_state(r, was)? {
            Ok(())
        } else {
            Err(EngineError::invalid(
                "state",
                "the request was changed meanwhile, reload it",
            ))
        }
    }

    /// What the caller may read of a request: requesters get a short note, managers the detail.
    fn redact(&self, a: &Actor, mut r: Request) -> Request {
        // Somebody else's request (seen with the view right) shows no server choices or approver.
        if r.user_id != a.id && !self.rights(a).is_ok_and(|x| x.manage()) {
            r.root_folder = None;
            r.tags = Vec::new();
            r.profile_id = None;
            r.approved_by = None;
        }
        if stuck::says_nothing_found(&r) && !self.rights(a).is_ok_and(|x| x.manage()) {
            // Without the service's own words.
            r.error = Some(stuck::NOTHING_FOUND.into());
        } else if r.error.is_some()
            && r.state != RequestState::Declined
            && !self.rights(a).is_ok_and(|x| x.manage())
        {
            r.error = Some(
                match r.state {
                    RequestState::Failed => {
                        "Die Anfrage konnte nicht abgeschickt werden. Ein Admin weiß Bescheid."
                    }
                    _ => "Sie wartet auf den Server. Das dauert etwas.",
                }
                .into(),
            );
        }
        r
    }

    fn now(&self) -> i64 {
        (self.c.clock)()
    }

    fn emit(&self, id: Id) {
        self.tags_changed(id);
        self.c.sink.emit(Event::RequestChanged { request: id });
    }

    // ---- rights ----

    pub fn rights(&self, a: &Actor) -> Result<RequestRights> {
        if a.admin {
            return Ok(RequestRights::admin().with_auto_of(&self.rights_of(a.id)?));
        }
        let mut r = self.rights_of(a.id)?;
        // What it comes to for the person, not how the switch stands.
        r.ask_delete = Some(r.may_ask_delete());
        Ok(r)
    }

    /// The names behind `user_id`, for who manages the requests; empty for everybody else.
    pub fn names(&self, a: &Actor, rows: &[Request]) -> HashMap<Id, String> {
        if !self.rights(a).is_ok_and(|x| x.manage()) {
            return HashMap::new();
        }
        user_names(&*self.c.users, rows.iter().map(|r| r.user_id))
    }

    fn rights_of(&self, user: Id) -> Result<RequestRights> {
        let d = self.quota_defaults()?;
        if let Some(r) = stored_rights(&*self.c.settings, user)? {
            return Ok(r.with_defaults(d));
        }
        // Nobody set anything for this user: the default perms with the server default quota.
        Ok(RequestRights {
            quota_inherit: true,
            ..RequestRights::default()
        }
        .with_defaults(d))
    }

    /// Admin only: the stored rights of one user, or of the default row (`None`), as the settings
    /// page edits them (an administrator's own row, not the "may everything" answer).
    pub fn rights_view(&self, a: &Actor, user: Option<Id>) -> Result<RequestRights> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        match user {
            Some(u) => {
                self.c.users.get(u)?.ok_or(EngineError::NotFound)?;
                self.rights_of(u)
            }
            None => {
                let d = self.quota_defaults()?;
                let row = self.c.settings.get("requests.rights.default")?;
                Ok(match row {
                    Some(v) => serde_json::from_value::<RequestRights>(v).unwrap_or_default(),
                    None => RequestRights {
                        quota_inherit: true,
                        ..RequestRights::default()
                    },
                }
                .with_defaults(d))
            }
        }
    }

    /// The quota a user without an own quota gets (Seerr `defaultQuotas`).
    pub fn quota_defaults(&self) -> Result<QuotaDefaults> {
        Ok(self
            .c
            .settings
            .get(QUOTA_DEFAULT_KEY)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Admin only: sets the server default quota.
    pub fn set_quota_defaults(&self, a: &Actor, d: QuotaDefaults) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if d.days == 0 || d.days > 3650 {
            return Err(EngineError::invalid("days", "1 to 3650"));
        }
        let v = serde_json::to_value(d).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(QUOTA_DEFAULT_KEY, v, self.now())
    }

    /// Admin only: sets one user's rights (`None` user = the default for everybody).
    pub fn set_rights(&self, a: &Actor, user: Option<Id>, rights: &RequestRights) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        if let Some(u) = user {
            // Rights are only stored for users that exist.
            self.c.users.get(u)?.ok_or(EngineError::NotFound)?;
        }
        let key = user.map_or("requests.rights.default".to_owned(), rights_key);
        let mut rights = rights.clone();
        if rights.ask_delete.is_none() {
            // Written by an app from before this right: it stays as it is.
            rights.ask_delete = match user {
                Some(u) => self.rights_of(u)?.ask_delete,
                None => rights_at(&*self.c.settings, &key)?.and_then(|r| r.ask_delete),
            };
        }
        if rights.from_flags {
            // An old body with flat flags: the flags set their own bits, the finer ones the user
            // already has (view requests, ...) stay.
            let have = match user {
                Some(u) => self.rights_of(u)?.perm,
                None => RequestRights::default().perm,
            };
            let keep = have.without(RequestRights::FLAG_BITS);
            rights.perm = keep | rights.perm.without(RequestPerm::REQUEST_VIEW);
            rights.from_flags = false;
        }
        self.c.settings.set(&key, rights.stored(), self.now())
    }

    // ---- sync use cases ----

    /// Creates a request. Pending, or approved at once with the auto-approve right. A title that
    /// is already requested returns the existing request.
    pub fn create(&self, a: &Actor, mut n: NewRequest) -> Result<Request> {
        let rights = self.rights(a)?;
        let kind = n
            .kind
            .ok_or_else(|| EngineError::invalid("kind", "movie or tv"))?;
        if !rights.can_request(kind, n.is_4k) {
            return Err(EngineError::Forbidden);
        }
        self.check_not_blocked(kind, Some(n.tmdb_id), n.tvdb_id)?;
        if (n.profile_id.is_some()
            || n.root_folder.is_some()
            || !n.tags.is_empty()
            || n.series_type.is_some())
            && !rights.advanced()
        {
            return Err(EngineError::Forbidden);
        }
        if kind == RequestKind::Tv && n.seasons.is_empty() {
            return Err(EngineError::invalid(
                "seasons",
                "choose at least one season",
            ));
        }
        if n.title.trim().is_empty() {
            return Err(EngineError::invalid("title", "missing"));
        }
        check_choices(n.root_folder.as_deref(), &n.tags)?;
        check_season_numbers(n.seasons.iter().map(|(s, _)| *s))?;
        self.check_specials(n.seasons.iter().map(|(s, _)| *s))?;
        // Override rules fill what the requester left open (after the rights check above).
        let rules = self.overrides()?;
        overrides::apply(
            &rules,
            a.id,
            (kind, n.is_4k),
            &n.facts,
            &mut n.profile_id,
            &mut n.root_folder,
            &mut n.tags,
        );
        let _one_at_a_time = self.asking();
        let from_watchlist = n.from_watchlist;
        let tmdb_id = n.tmdb_id;
        let now = self.now();
        let mut seasons = n.seasons.clone();
        let asked: Vec<u32> = seasons.iter().map(|(s, _)| *s).collect();
        self.forget_gone(kind, n.tmdb_id, n.is_4k, &asked)?;
        let active = self.c.repo.find_active_all(kind, n.tmdb_id, n.is_4k)?;
        if let Some(newest) = active.first() {
            self.asked_also(a, &active, &asked)?;
            if kind == RequestKind::Movie {
                return self.visible_copy(a, newest.clone());
            }
            // Only the seasons nobody asked for yet (in any active request) become a new request.
            seasons.retain(|(s, _)| {
                !active
                    .iter()
                    .any(|old| old.seasons.iter().any(|o| o.season == *s))
            });
            if seasons.is_empty() {
                return self.visible_copy(a, newest.clone());
            }
        }
        // Seasons that are complete here already are left out while something else remains to get.
        if kind == RequestKind::Tv {
            let have = self
                .seasons_here(n.tmdb_id, n.tvdb_id, n.is_4k, false)?
                .unwrap_or_default();
            let here = |(s, episodes): &(u32, u32)| {
                *episodes > 0
                    && have
                        .iter()
                        .any(|h| h.season == *s && h.episodes >= *episodes)
            };
            if !seasons.iter().all(here) {
                seasons.retain(|s| !here(s));
            }
        }
        self.check_quota(a.id, &rights, kind, seasons.len(), now)?;
        let mut r = Request {
            id: new_id(),
            user_id: a.id,
            kind,
            is_4k: n.is_4k,
            tmdb_id: Some(n.tmdb_id),
            tvdb_id: n.tvdb_id,
            title: n.title,
            year: n.year,
            poster: n.poster,
            state: RequestState::Pending,
            approved_by: None,
            arr_service_id: None,
            arr_id: None,
            profile_id: n.profile_id,
            root_folder: n.root_folder,
            tags: n.tags,
            series_type: n
                .series_type
                .or_else(|| (kind == RequestKind::Tv && n.anime).then(|| "anime".to_owned())),
            language_profile_id: None,
            progress: None,
            created_at: now,
            updated_at: now,
            error: None,
            seasons: seasons
                .into_iter()
                .map(|(season, episodes)| RequestSeason {
                    season,
                    state: RequestState::Pending,
                    episodes,
                })
                .collect(),
        };
        if rights.auto_approves(kind, n.is_4k) || self.auto_approve()?.applies(kind, n.is_4k) {
            self.apply(&mut r, &RequestEvent::Approve)?;
            r.approved_by = Some(a.id);
        }
        self.evaluate_one(&mut r)?;
        // Only a request that really gets made uses a slot of the rate limit.
        self.create_slot(a.id, now)?;
        // Check and insert are one transaction: two clicks at once make one request.
        match self.c.repo.insert_unique(&r) {
            Ok(None) => {}
            Ok(Some(old)) => {
                self.refund_slot(a.id, now);
                return self.visible_copy(a, old);
            }
            Err(e) => {
                self.refund_slot(a.id, now);
                return Err(e);
            }
        }
        // Linked before the event goes out, so the notice can say where the request came from.
        if from_watchlist
            && let Some(w) = &self.watchlist
            && let Err(e) = w.set_request(a.id, kind, tmdb_id, r.id)
        {
            tracing::warn!(error = %e, "linking a watchlist request failed");
        }
        self.emit(r.id);
        Ok(self.redact(a, r))
    }

    /// Takes one of the user's `CREATES_PER_WINDOW` slots; a full window is `Busy` (HTTP 429).
    fn create_slot(&self, user: Id, now: i64) -> Result<()> {
        let mut rt = self.rt();
        // Everybody's old entries go, so the map does not grow with every user ever seen.
        rt.creates.retain(|_, v| {
            v.retain(|t| now - *t < CREATE_WINDOW_MS);
            !v.is_empty()
        });
        let times = rt.creates.entry(user).or_default();
        if times.len() >= CREATES_PER_WINDOW {
            let wait = (CREATE_WINDOW_MS - (now - times[0])).max(1_000) as u64;
            return Err(EngineError::Busy {
                retry_after: Duration::from_millis(wait),
            });
        }
        times.push(now);
        Ok(())
    }

    fn refund_slot(&self, user: Id, now: i64) {
        if let Some(v) = self.rt().creates.get_mut(&user)
            && let Some(i) = v.iter().rposition(|t| *t == now)
        {
            v.remove(i);
        }
    }

    /// Like [`Requests::update`], with the seasons checked against the title's real season list.
    pub async fn edit(&self, a: &Actor, id: Id, e: EditRequestNumbers) -> Result<Request> {
        let seasons = match e.seasons {
            None => None,
            Some(want) => {
                let r = self.visible(a, id)?;
                if !self.request_options()?.partial_seasons {
                    return Err(EngineError::invalid("seasons", WHOLE_SHOWS));
                }
                self.check_specials(want.iter().copied())?;
                Some(self.resolve_seasons(&r, want).await?)
            }
        };
        let a = *a;
        self.blocking(move |s| {
            s.update(
                &a,
                id,
                EditRequest {
                    seasons,
                    profile_id: e.profile_id,
                    root_folder: e.root_folder,
                    tags: e.tags,
                    series_type: e.series_type,
                },
            )
        })
        .await
    }

    /// Changes a request that is still pending: the owner may pick other seasons, whoever may
    /// choose (advanced right) or manage may also change profile, folder, tags and series type.
    /// Anything else, and a request nobody may touch, is refused here, not in the handler.
    pub fn update(&self, a: &Actor, id: Id, e: EditRequest) -> Result<Request> {
        let r0 = self.visible(a, id)?;
        let rights = self.rights(a)?;
        let manage = rights.manage();
        if !manage && r0.user_id != a.id {
            return Err(EngineError::Forbidden);
        }
        let mut r = r0;
        if r.state != RequestState::Pending {
            return Err(EngineError::invalid(
                "state",
                "only a pending request can be edited",
            ));
        }
        let choices = e.profile_id.is_some()
            || e.root_folder.is_some()
            || e.tags.is_some()
            || e.series_type.is_some();
        if choices && !(manage || rights.advanced()) {
            return Err(EngineError::Forbidden);
        }
        check_choices(e.root_folder.as_deref(), e.tags.as_deref().unwrap_or(&[]))?;
        let _one_at_a_time = e.seasons.is_some().then(|| self.asking());
        if let Some(seasons) = e.seasons {
            if r.kind != RequestKind::Tv || seasons.is_empty() {
                return Err(EngineError::invalid(
                    "seasons",
                    "choose at least one season",
                ));
            }
            let more = seasons.len().saturating_sub(r.seasons.len());
            r.seasons = self.checked_seasons(&r, seasons)?;
            if r.user_id == a.id && more > 0 {
                self.check_season_quota(a.id, &rights, more, self.now())?;
            }
        }
        if let Some(p) = e.profile_id {
            r.profile_id = Some(p);
        }
        if let Some(f) = e.root_folder {
            r.root_folder = Some(f);
        }
        if let Some(t) = e.tags {
            r.tags = t;
        }
        if let Some(t) = e.series_type {
            r.series_type = Some(t);
        }
        r.updated_at = self.now();
        self.save(&r, RequestState::Pending)?;
        self.emit(r.id);
        Ok(self.redact(a, r))
    }

    /// Without what was fulfilled once and has left the library since: such a title can be asked
    /// for again. `None` when nothing of the request is left. A disk that is away takes nothing back: the scan
    /// leaves its files in the library.
    fn still_active(&self, r: Request) -> Result<Option<Request>> {
        // Only the request as a whole is ever called fulfilled before the library has seen it.
        let fresh = r.state == RequestState::Available && self.now() - r.updated_at < GONE_AFTER_MS;
        if fresh {
            return Ok(Some(r));
        }
        self.without_gone(r)
    }

    /// [`Requests::still_active`] for what the library has surely seen.
    fn without_gone(&self, mut r: Request) -> Result<Option<Request>> {
        let Some(tmdb) = r.tmdb_id else {
            return Ok(Some(r));
        };
        let done = r.state == RequestState::Available
            || r.seasons.iter().any(|s| s.state == RequestState::Available);
        if !done {
            return Ok(Some(r));
        }
        let any = self.sent(r.id)?.is_some_and(|s| s.any_picture);
        if r.kind == RequestKind::Movie {
            let here = self.movie_here(tmdb, r.is_4k, false)?
                || (any && self.c.avail.movie_in_library(tmdb)?);
            return Ok(here.then_some(r));
        }
        let have = if any {
            self.c.avail.series_seasons(Some(tmdb), r.tvdb_id)?
        } else {
            self.seasons_here(tmdb, r.tvdb_id, r.is_4k, false)?
        }
        .unwrap_or_default();
        if r.seasons.is_empty() {
            return Ok(have.iter().any(|h| h.episodes > 0).then_some(r));
        }
        r.seasons.retain(|s| {
            s.state != RequestState::Available
                || have.iter().any(|h| h.season == s.season && h.episodes > 0)
        });
        Ok((!r.seasons.is_empty()).then_some(r))
    }

    /// Every request that still counts for the title, newest first.
    fn active(&self, kind: RequestKind, tmdb_id: i64, is_4k: bool) -> Result<Vec<Request>> {
        let mut out = Vec::new();
        for r in self.c.repo.find_active_all(kind, tmdb_id, is_4k)? {
            out.extend(self.still_active(r)?);
        }
        Ok(out)
    }

    /// Makes room for a new request: fulfilled requests whose files are gone leave the list. The
    /// limit of their owner still counts them. Of a show only the seasons `asked` for again leave.
    fn forget_gone(
        &self,
        kind: RequestKind,
        tmdb_id: i64,
        is_4k: bool,
        asked: &[u32],
    ) -> Result<()> {
        for old in self.c.repo.find_active_all(kind, tmdb_id, is_4k)? {
            let mut left = self.still_active(old.clone())?;
            if !old.seasons.is_empty() {
                let still = |n: u32| left.iter().any(|l| l.seasons.iter().any(|s| s.season == n));
                let mut kept = old.clone();
                kept.seasons.retain(|s| {
                    !(asked.is_empty() || asked.contains(&s.season)) || still(s.season)
                });
                left = (!kept.seasons.is_empty()).then_some(kept);
            }
            match left {
                None => {
                    self.c.repo.delete(old.id)?;
                    self.forget_sent(old.id)?;
                    self.log_deleted(&old)?;
                    self.emit(old.id);
                }
                Some(left) if left.seasons.len() < old.seasons.len() => {
                    if self.c.repo.update_if_state(&left, old.state)? {
                        self.log_used(&old, false, old.seasons.len() - left.seasons.len())?;
                        self.emit(old.id);
                    }
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    fn visible_copy(&self, a: &Actor, r: Request) -> Result<Request> {
        self.tags_changed(r.id);
        // Somebody else's request is not handed out: the caller sees "already requested" as its own
        // only if it is theirs or they manage requests.
        if r.user_id == a.id || self.rights(a)?.view_all() {
            Ok(self.redact(a, r))
        } else {
            Err(EngineError::invalid("request", "already requested"))
        }
    }

    /// Applies one event to the request and its seasons.
    fn apply(&self, r: &mut Request, e: &RequestEvent) -> Result<()> {
        let next =
            transition(r.state, e).map_err(|t| EngineError::invalid("state", t.to_string()))?;
        if next != r.state {
            for s in &mut r.seasons {
                if !matches!(
                    s.state,
                    RequestState::Available | RequestState::PartiallyAvailable
                ) {
                    s.state = next;
                }
            }
        }
        r.state = next;
        r.updated_at = self.now();
        Ok(())
    }

    fn visible(&self, a: &Actor, id: Id) -> Result<Request> {
        let r = self.c.repo.get(id)?;
        if r.user_id == a.id || self.rights(a)?.view_all() {
            Ok(r)
        } else {
            Err(EngineError::NotFound)
        }
    }

    pub fn get(&self, a: &Actor, id: Id) -> Result<Request> {
        Ok(self.redact(a, self.visible(a, id)?))
    }

    /// Somebody with an age limit reads only their own requests, and of those only what is within the
    /// limit now (`title_open`). Managers see what they decide on.
    pub fn own_only(&self, a: &Actor, policy: &Policy) -> Result<bool> {
        Ok(policy.limits_external_titles() && !self.rights(a)?.manage())
    }

    /// [`Requests::get`] under the age rule of [`Requests::own_only`].
    pub fn get_within(&self, a: &Actor, policy: &Policy, id: Id) -> Result<Request> {
        let r = self.get(a, id)?;
        if self.own_only(a, policy)?
            && (r.user_id != a.id || !self.title_open(policy, r.kind, r.tmdb_id)?)
        {
            return Err(EngineError::NotFound);
        }
        Ok(r)
    }

    pub fn list(&self, a: &Actor, mut f: RequestFilter) -> Result<Vec<Request>> {
        if !self.rights(a)?.view_all() {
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

    fn require_manage(&self, a: &Actor, id: Id) -> Result<Request> {
        let r = self.visible(a, id)?;
        if self.rights(a)?.manage() {
            Ok(r)
        } else {
            Err(EngineError::Forbidden)
        }
    }

    pub fn approve(&self, a: &Actor, id: Id) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.apply(&mut r, &RequestEvent::Approve)?;
        r.approved_by = Some(a.id);
        r.error = None;
        self.evaluate_one(&mut r)?;
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    pub fn decline(&self, a: &Actor, id: Id, reason: Option<String>) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.apply(&mut r, &RequestEvent::Decline)?;
        r.error = reason
            .map(|t| t.trim().chars().take(300).collect::<String>())
            .filter(|t| !t.is_empty());
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    /// An admin sends a failed request again, or one whose search found nothing.
    pub fn retry(&self, a: &Actor, id: Id) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        let again = if stuck::says_nothing_found(&r) {
            RequestEvent::GivenBack
        } else {
            RequestEvent::Retry
        };
        self.apply(&mut r, &again)?;
        r.error = None;
        self.stuck_forget(r.id);
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    /// A manager says by hand that the title is there (a library match that was missed). Seasons
    /// follow; the owner hears "available" once.
    pub fn mark_available(&self, a: &Actor, id: Id) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.apply(&mut r, &RequestEvent::MarkAvailable)?;
        for s in &mut r.seasons {
            s.state = RequestState::Available;
        }
        if r.approved_by.is_none() {
            r.approved_by = Some(a.id);
        }
        r.error = None;
        r.progress = None;
        self.stuck_forget(r.id);
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    /// A manager says by hand that the title is not there (a wrong library match): the request
    /// goes back to "approved" and is sent again by the caller (like a retry). When the library
    /// really holds the title, the next scan marks it available again.
    pub fn mark_unavailable(&self, a: &Actor, id: Id) -> Result<Request> {
        let mut r = self.require_manage(a, id)?;
        let was = r.state;
        self.apply(&mut r, &RequestEvent::MarkUnavailable)?;
        for s in &mut r.seasons {
            s.state = RequestState::Approved;
        }
        r.error = None;
        r.progress = None;
        self.stuck_forget(r.id);
        self.save(&r, was)?;
        self.emit(r.id);
        Ok(r)
    }

    /// How many requests wait for an answer, for people who manage requests (`None` for the
    /// others); counts up to 999.
    pub fn pending_all(&self, a: &Actor) -> Result<Option<u32>> {
        if !self.rights(a)?.manage() {
            return Ok(None);
        }
        let mut n = 0u32;
        let mut offset = 0;
        loop {
            let page = self.c.repo.list(&RequestFilter {
                state: Some(RequestState::Pending),
                limit: 200,
                offset,
                ..RequestFilter::default()
            })?;
            n += page.len() as u32;
            if page.len() < 200 || n >= 999 {
                return Ok(Some(n.min(999)));
            }
            offset += 200;
        }
    }

    /// The owner may withdraw a request nobody acted on yet; managers may delete any. No service hears of it: an own request
    /// that is under way goes through `take_back`.
    pub fn delete(&self, a: &Actor, id: Id) -> Result<()> {
        let r = self.visible(a, id)?;
        let manage = self.rights(a)?.manage();
        // A viewer sees other people's requests but never removes them.
        if !manage && r.user_id != a.id {
            return Err(EngineError::Forbidden);
        }
        if !manage && !matches!(r.state, RequestState::Pending | RequestState::Declined) {
            return Err(EngineError::Forbidden);
        }
        {
            // Under one lock with `busy`: files either go with the request, or it is gone before the first one is looked at.
            let rt = self.rt();
            if rt.busy.contains(&id) {
                return Err(EngineError::invalid(
                    "request",
                    "Die Dateien dieser Anfrage werden gerade gelöscht. Versuch es gleich noch mal.",
                ));
            }
            if manage {
                self.c.repo.delete(id)?;
            } else if !self.c.repo.delete_if_state(id, r.state)? {
                // Somebody acted on it in the same moment: it is no longer the owner's to withdraw.
                return Err(EngineError::Forbidden);
            }
        }
        self.forget_sent(id)?;
        self.forget_also(id)?;
        if r.user_id == a.id && r.state != RequestState::Declined {
            // The quota still counts it: delete and ask again must not get round the limit.
            self.log_deleted(&r)?;
        }
        self.emit(id);
        Ok(())
    }

    fn log_key(user: Id) -> String {
        format!("requests.deleted.{user}")
    }

    /// Remembers an own request the owner removed: (kind, created at) for the quota window.
    fn log_deleted(&self, r: &Request) -> Result<()> {
        self.log_used(r, true, r.seasons.len())
    }

    /// `title`: the request itself is gone, not only some of its seasons.
    fn log_used(&self, r: &Request, title: bool, seasons: usize) -> Result<()> {
        let key = Self::log_key(r.user_id);
        let now = self.now();
        let mut list: Vec<(String, i64)> = self
            .c
            .settings
            .get(&key)?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        list.retain(|(_, t)| now - *t < QUOTA_LOG_MS);
        if title && list.len() < 1000 {
            list.push((r.kind.as_str().to_owned(), r.created_at));
        }
        // Every season of a deleted show keeps counting for the season quota.
        for _ in 0..seasons {
            if list.len() >= 1000 {
                break;
            }
            list.push((SEASON_LOG.to_owned(), r.created_at));
        }
        let v = serde_json::to_value(list).map_err(|e| EngineError::Io(e.to_string()))?;
        self.c.settings.set(&key, v, now)
    }

    /// Requests of a kind made since `since`, including those the owner deleted again.
    pub(crate) fn quota_used(&self, user: Id, kind: RequestKind, since: i64) -> Result<u32> {
        let kept = self.c.repo.count_since(user, kind, since)?;
        let list: Vec<(String, i64)> = self
            .c
            .settings
            .get(&Self::log_key(user))?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let gone = list
            .iter()
            .filter(|(k, t)| k == kind.as_str() && *t >= since)
            .count();
        Ok(kept.saturating_add(gone as u32))
    }

    // ---- availability ----

    /// Seerr's rule: with a 4K server for this kind HD and 4K are two versions, and a 4K file is
    /// only the 4K one. Without such a server, or with nothing but it, any file is what was asked for.
    fn own_4k(&self, kind: RequestKind) -> Result<bool> {
        let mut all = self.c.arr.list()?;
        all.retain(|s| s.kind.request_kind() == kind);
        Ok(all.iter().any(|s| s.is_4k) && all.iter().any(|s| !s.is_4k))
    }

    /// Is the movie here in the quality a request asks for? What is on offer takes a file that was not read yet for HD;
    /// a request that was sent waits for its picture (`read`): it may be the 4K one that has just come.
    fn movie_here(&self, tmdb: i64, is_4k: bool, read: bool) -> Result<bool> {
        if is_4k {
            self.c.avail.movie_in_4k(tmdb)
        } else if self.own_4k(RequestKind::Movie)? {
            self.c.avail.movie_in_hd(tmdb, read)
        } else {
            self.c.avail.movie_in_library(tmdb)
        }
    }

    fn seasons_here(
        &self,
        tmdb: i64,
        tvdb: Option<i64>,
        is_4k: bool,
        read: bool,
    ) -> Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        if is_4k {
            self.c.avail.series_seasons_4k(Some(tmdb), tvdb)
        } else if self.own_4k(RequestKind::Tv)? {
            self.c.avail.series_seasons_hd(Some(tmdb), tvdb, read)
        } else {
            self.c.avail.series_seasons(Some(tmdb), tvdb)
        }
    }

    /// `held`: the episodes per season the request's own service has files of (a film: season 0). In the library
    /// they count whatever their picture.
    fn have_of(&self, r: &mut Request, held: &BTreeMap<u32, u32>) -> Result<Have> {
        let Some(tmdb) = r.tmdb_id else {
            return Ok(Have::Nothing);
        };
        match r.kind {
            RequestKind::Movie => Ok(
                if self.movie_here(tmdb, r.is_4k, r.arr_id.is_some())?
                    || (held.contains_key(&0) && self.c.avail.movie_in_library(tmdb)?)
                {
                    Have::All
                } else {
                    Have::Nothing
                },
            ),
            RequestKind::Tv => {
                let Some(have) = self.seasons_here(tmdb, r.tvdb_id, r.is_4k, r.arr_id.is_some())?
                else {
                    return Ok(Have::Nothing);
                };
                let map: BTreeMap<u32, u32> =
                    have.into_iter().map(|h| (h.season, h.episodes)).collect();
                // In any picture.
                let lib = self.c.avail.series_seasons(Some(tmdb), r.tvdb_id)?;
                let lib: BTreeMap<u32, u32> = lib
                    .unwrap_or_default()
                    .into_iter()
                    .map(|h| (h.season, h.episodes))
                    .collect();
                let mut all = true;
                let mut any = false;
                for s in &mut r.seasons {
                    let mut n = map.get(&s.season).copied().unwrap_or(0);
                    let present = lib.get(&s.season).copied().unwrap_or(0);
                    // What was fulfilled in another picture stays fulfilled.
                    n = n.max(if s.state == RequestState::Available {
                        present
                    } else {
                        present.min(held.get(&s.season).copied().unwrap_or(0))
                    });
                    let h = if n == 0 {
                        Have::Nothing
                    } else if s.episodes == 0 || n >= s.episodes {
                        Have::All
                    } else {
                        Have::Some
                    };
                    if let Ok(next) = transition(s.state, &RequestEvent::Library(h)) {
                        s.state = next;
                    }
                    // One that came and went again holds up none of the others.
                    all &= h == Have::All
                        || (h == Have::Nothing && s.state == RequestState::Available);
                    any |= h != Have::Nothing;
                }
                Ok(if r.seasons.is_empty() || !(any || all) {
                    Have::Nothing
                } else if all {
                    Have::All
                } else {
                    Have::Some
                })
            }
        }
    }

    /// Looks at the library for one request. Returns true if the state changed.
    fn evaluate_one(&self, r: &mut Request) -> Result<bool> {
        self.evaluate_with(r, &BTreeMap::new())
    }

    fn evaluate_with(&self, r: &mut Request, held: &BTreeMap<u32, u32>) -> Result<bool> {
        if matches!(r.state, RequestState::Declined) {
            return Ok(false);
        }
        let before = (r.state, r.seasons.clone());
        let have = self.have_of(r, held)?;
        // Part of it is here, but Sonarr has not been asked for the rest yet: the request itself
        // keeps waiting to be sent (or to be tried again), only its seasons show what is there.
        let unsent = match r.state {
            RequestState::Approved => true,
            RequestState::Failed => r.arr_id.is_none(),
            _ => false,
        };
        if !(unsent && have == Have::Some)
            && let Ok(next) = transition(r.state, &RequestEvent::Library(have))
        {
            r.state = next;
        }
        if r.state == RequestState::Available {
            r.progress = None;
            r.error = None;
        }
        let changed = before.0 != r.state || before.1 != r.seasons;
        if changed {
            r.updated_at = self.now();
        }
        Ok(changed)
    }

    /// After a scan: every pending or open request is checked against the library again.
    /// Returns how many changed.
    pub fn evaluate_open(&self) -> Result<usize> {
        let mut all = self.c.repo.open()?;
        // Every pending request, page by page.
        let mut offset = 0;
        loop {
            let page = self.c.repo.list(&RequestFilter {
                state: Some(RequestState::Pending),
                limit: 200,
                offset,
                ..RequestFilter::default()
            })?;
            let n = page.len();
            all.extend(page);
            if n < 200 {
                break;
            }
            offset += 200;
        }
        let mut n = 0;
        for mut r in all {
            let was = r.state;
            if self.evaluate_one(&mut r)? && self.c.repo.update_if_state(&r, was)? {
                self.emit(r.id);
                n += 1;
            }
        }
        Ok(n)
    }

    // ---- Radarr / Sonarr: admin side ----

    fn view(&self, s: &ArrService) -> ArrView {
        let key = s
            .api_key_enc
            .as_deref()
            .and_then(|b| self.c.seal.open(b, s.id.to_string().as_bytes()))
            .map_or_else(String::new, |k| mask_key(&k));
        ArrView {
            id: s.id.to_string(),
            kind: s.kind,
            name: s.name.clone(),
            url: s.url.clone(),
            api_key: key,
            profile_id: s.profile_id,
            root_folder: s.root_folder.clone(),
            is_4k: s.is_4k,
            is_default: s.is_default,
            tags: s.tags.clone(),
            series_type: s.series_type.clone(),
            minimum_availability: s.minimum_availability.clone(),
            extras: s.extras.clone(),
        }
    }

    pub fn arr_list(&self, a: &Actor) -> Result<Vec<ArrView>> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        Ok(self.c.arr.list()?.iter().map(|s| self.view(s)).collect())
    }

    fn arr_from(&self, id: Id, input: ArrInput, old: Option<&ArrService>) -> Result<ArrService> {
        let url = parse_base_url(&input.url).map_err(|m| EngineError::invalid("url", m))?;
        if input.name.trim().is_empty() || input.name.chars().count() > 80 {
            return Err(EngineError::invalid("name", "use 1 to 80 characters"));
        }
        check_choices(input.root_folder.as_deref(), &input.tags)?;
        check_choices(
            input.extras.anime_root_folder.as_deref(),
            &input.extras.anime_tags,
        )?;
        let fresh = input
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty() && !k.starts_with("****"));
        let enc = match (fresh, old) {
            (Some(k), _) => Some(self.c.seal.seal(k, id.to_string().as_bytes())),
            (None, Some(o)) => o.api_key_enc.clone(),
            (None, None) => return Err(EngineError::invalid("apiKey", "missing")),
        };
        Ok(ArrService {
            id,
            kind: input.kind,
            name: input.name.trim().to_owned(),
            url: url.as_str().trim_end_matches('/').to_owned(),
            api_key_enc: enc,
            profile_id: input.profile_id,
            root_folder: input.root_folder,
            is_4k: input.is_4k,
            is_default: input.is_default,
            tags: input.tags,
            series_type: input.series_type,
            minimum_availability: input.minimum_availability,
            extras: input.extras,
        })
    }

    pub fn arr_create(&self, a: &Actor, input: ArrInput) -> Result<ArrView> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let mut input = input;
        // The first connection of a kind is the default: nothing else to configure.
        if !self
            .c
            .arr
            .list()?
            .iter()
            .any(|s| s.kind == input.kind && s.is_4k == input.is_4k)
        {
            input.is_default = true;
        }
        let s = self.arr_from(new_id(), input, None)?;
        self.c.arr.insert(&s)?;
        Ok(self.view(&s))
    }

    pub fn arr_update(&self, a: &Actor, id: Id, input: ArrInput) -> Result<ArrView> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let old = self.c.arr.get(id)?;
        let s = self.arr_from(id, input, Some(&old))?;
        self.c.arr.update(&s)?;
        // Another address or key: what waits goes out with the next round.
        self.note_ok(id);
        Ok(self.view(&s))
    }

    pub fn arr_delete(&self, a: &Actor, id: Id) -> Result<()> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.c.arr.get(id)?;
        self.c.arr.delete(id)
    }

    async fn probe_with(&self, svc: &ArrService, key: &str) -> Result<ArrProbe> {
        let api = self.c.connector.connect(svc, key).map_err(arr_invalid)?;
        let status = api.status().await.map_err(arr_invalid)?;
        if let Some(other) = other_service(svc.kind, &status.app) {
            return Err(arr_invalid(ArrError::Invalid(other)));
        }
        Ok(ArrProbe {
            status,
            profiles: api.profiles().await.map_err(arr_invalid)?,
            language_profiles: api.language_profiles().await.map_err(arr_invalid)?,
            root_folders: api.root_folders().await.map_err(arr_invalid)?,
            tags: api.tags().await.map_err(arr_invalid)?,
        })
    }

    /// Tests an unsaved address and key (the "Test" button before saving).
    pub async fn arr_probe(
        &self,
        a: &Actor,
        kind: ArrKind,
        url: &str,
        key: &str,
    ) -> Result<ArrProbe> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.throttle_probe(a)?;
        let base = parse_base_url(url).map_err(|m| EngineError::invalid("url", m))?;
        let svc = ArrService {
            id: new_id(),
            kind,
            name: String::new(),
            url: base.as_str().to_owned(),
            api_key_enc: None,
            profile_id: None,
            root_folder: None,
            is_4k: false,
            is_default: false,
            tags: Vec::new(),
            series_type: None,
            minimum_availability: None,
            extras: ArrExtras::default(),
        };
        self.probe_with(&svc, key).await
    }

    /// Tests a saved connection with its stored key; also lists profiles, folders and tags.
    pub async fn arr_probe_saved(&self, a: &Actor, id: Id) -> Result<ArrProbe> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        self.throttle_probe(a)?;
        let svc = self.c.arr.get(id)?;
        let key = self.key_of(&svc)?;
        let found = self.probe_with(&svc, &key).await?;
        self.note_ok(id);
        Ok(found)
    }

    fn key_of(&self, svc: &ArrService) -> Result<String> {
        svc.api_key_enc
            .as_deref()
            .and_then(|b| self.c.seal.open(b, svc.id.to_string().as_bytes()))
            .ok_or_else(|| {
                EngineError::invalid("apiKey", "the stored key can not be read, enter it again")
            })
    }

    // ---- sending and progress ----

    fn pick_service(&self, r: &Request) -> Result<Option<ArrService>> {
        let mut fit = self.c.arr.list()?;
        fit.retain(|s| s.kind.request_kind() == r.kind && s.is_4k == r.is_4k);
        // The one it was meant for; when an admin has taken that away or made it one of the other version, any that fits.
        fit.sort_by_key(|s| (Some(s.id) != r.arr_service_id, !s.is_default));
        Ok(fit.into_iter().next())
    }

    /// Sends every approved request to its Radarr/Sonarr. Returns how many changed.
    pub async fn dispatch_approved(&self) -> Result<usize> {
        // The server went down while a title was deleted: its requests are not sent any more.
        self.blocking(Self::broken_off_deletes).await;
        if let Err(e) = self.call_off().await {
            tracing::warn!(error = %e, "a request taken back could not be called off");
        }
        let mut n = 0;
        for r in self.blocking(|s| s.c.repo.approved()).await? {
            match self.dispatch(r.id).await {
                Ok(r) if r.state != RequestState::Approved => n += 1,
                Ok(_) => {}
                // One that was deleted meanwhile must not keep the others waiting.
                Err(e) => tracing::warn!(error = %e, "sending a request failed"),
            }
        }
        self.tag_titles().await;
        Ok(n)
    }

    /// Sends an approved request behind the answer: its state and `RequestChanged` tell what came
    /// of it. Whatever cuts this short leaves it approved, and the next round sends it.
    pub fn send_soon(&self, r: &Request) {
        if r.state != RequestState::Approved {
            return;
        }
        let (me, id) = (self.clone(), r.id);
        tokio::spawn(async move {
            if let Err(e) = me.dispatch(id).await {
                tracing::warn!(error = %e, "sending a request failed");
            }
        });
    }

    /// Sends one approved request. No connection, a service that is unreachable, overloaded
    /// (429, 5xx), refuses the key or is in backoff: it stays approved with a note and is tried again later. A refusal
    /// by the service makes it failed.
    pub async fn dispatch(&self, id: Id) -> Result<Request> {
        let r = self.blocking(move |s| s.c.repo.get(id)).await?;
        if r.state != RequestState::Approved {
            return Ok(r);
        }
        // `send_soon` and the loop may come at once. Radarr refuses the second add of a title,
        // and the request would read as failed: whoever is later waits and looks again.
        let turn = self.sending(&r);
        let _turn = turn.lock().await;
        let mut r = self.blocking(move |s| s.c.repo.get(id)).await?;
        if r.state != RequestState::Approved {
            return Ok(r);
        }
        let Some(svc) = self.pick_service(&r)? else {
            let name = match r.kind {
                RequestKind::Movie => "Radarr",
                RequestKind::Tv => "Sonarr",
            };
            let other = self.c.arr.list()?;
            let other = other.iter().any(|s| s.kind.request_kind() == r.kind);
            let which = match (r.is_4k, other) {
                (true, _) => " für 4K",
                (false, true) => " für HD",
                (false, false) => "",
            };
            let note = format!(
                "Es ist kein {name}{which} verbunden. Ein Admin muss es in den Einstellungen eintragen."
            );
            return self.hold(r, &note).await;
        };
        if r.arr_service_id.is_some_and(|id| id != svc.id) {
            // Profile, folder and tags are numbers of the connection that is gone: in this one
            // they mean something else or nothing.
            r.profile_id = None;
            r.root_folder = None;
            r.tags = Vec::new();
            r.language_profile_id = None;
        }
        if self.blocked(svc.id) {
            if r.error.is_none() {
                let note = if self.rt().bad_key.contains(&svc.id) {
                    ArrError::Unauthorized.user_text()
                } else {
                    format!(
                        "{} ist gerade nicht erreichbar. Es wird später noch mal versucht.",
                        svc.name
                    )
                };
                return self.hold(r, &note).await;
            }
            return Ok(r);
        }
        if self.blocked(id) {
            return Ok(r);
        }
        let Ok(key) = self.key_of(&svc) else {
            return self.hold(r, "Der gespeicherte Schlüssel lässt sich nicht lesen. Ein Admin muss ihn neu eintragen.").await;
        };
        let mut history = None;
        let sent = match self.note_old_failures(id, &svc, &key).await {
            Ok(()) => {
                // Only now: a wrong key is tried once a round.
                history = self.history_end(&svc, &key).await;
                self.note_before(&r, &svc, &key).await?;
                self.send(&mut r, &svc, &key).await
            }
            Err(e) => Err(e),
        };
        match sent {
            Ok(arr_id) => {
                self.note_ok(svc.id);
                self.note_ok(id);
                self.apply(&mut r, &RequestEvent::Sent)?;
                r.arr_id = Some(arr_id);
                r.arr_service_id = Some(svc.id);
                r.error = None;
                self.stuck_touch(r.id);
                self.note_sent(&r, &svc, &key, history).await?;
                self.evaluate_one(&mut r)?;
                let saved = r.clone();
                let won = self
                    .blocking(move |s| s.c.repo.update_if_state(&saved, RequestState::Approved))
                    .await?;
                if !won {
                    return self.blocking(move |s| s.c.repo.get(id)).await;
                }
                self.emit(r.id);
                Ok(r)
            }
            // The connection's fault, not the title's: it goes out once an admin has put the key right.
            Err(e @ ArrError::Unauthorized) => {
                self.note_fail(svc.id, &e);
                self.hold(r, &e.user_text()).await
            }
            // Whoever asked reads the note: the transport's own words belong in the log.
            Err(ref e)
                if matches!(e, ArrError::Network(_))
                    || e.may_be_a_proxy() && !self.is_well(&svc, &key).await =>
            {
                tracing::warn!(error = %e, "sending a request failed");
                self.note_failed_send(id, &svc, &key, e).await;
                self.hold(
                    r,
                    &format!(
                        "{} ist nicht erreichbar. Es wird später noch mal versucht.",
                        svc.name
                    ),
                )
                .await
            }
            Err(ref e @ ArrError::Http(code, ref m)) if code == 429 || code >= 500 => {
                if code == 429 {
                    self.note_fail(svc.id, e);
                } else {
                    self.note_failed_send(id, &svc, &key, e).await;
                }
                self.hold(
                    r,
                    &format!(
                        "{} antwortet mit Fehler {code}. Es wird später noch mal versucht. ({m})",
                        svc.name
                    ),
                )
                .await
            }
            Err(e @ ArrError::Unfinished(_)) => self.hold(r, &e.user_text()).await,
            // The service's own words say what it does not like; for the rest there is a sentence.
            Err(ArrError::Http(code, m)) if !m.is_empty() => {
                self.fail(
                    r,
                    &format!(
                        "{} hat die Anfrage abgelehnt (Fehler {code}): {m}",
                        svc.name
                    ),
                )
                .await
            }
            Err(e) => self.fail(r, &e.user_text()).await,
        }
    }

    /// A send without a usable answer. A service that still says it is there chokes on this title only: just this one waits.
    async fn note_failed_send(&self, id: Id, svc: &ArrService, key: &str, e: &ArrError) {
        let well = self.is_well(svc, key).await;
        self.note_fail(if well { id } else { svc.id }, e);
    }

    /// The service itself answers right now.
    async fn is_well(&self, svc: &ArrService, key: &str) -> bool {
        match self.client(svc, key) {
            Ok(api) => api.status().await.is_ok(),
            Err(_) => false,
        }
    }

    /// One send at a time per title: requests for other seasons of a show count as the same title.
    fn sending(&self, r: &Request) -> Arc<tokio::sync::Mutex<()>> {
        self.sending_title(r.kind, r.tmdb_id)
    }

    fn sending_title(&self, kind: RequestKind, tmdb: Option<i64>) -> Arc<tokio::sync::Mutex<()>> {
        let mut rt = self.rt();
        rt.sending.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(rt.sending.entry((kind.as_str(), tmdb)).or_default())
    }

    async fn hold(&self, r: Request, note: &str) -> Result<Request> {
        let note = note.to_owned();
        self.blocking(move |s| s.hold_now(r, &note)).await
    }

    fn hold_now(&self, mut r: Request, note: &str) -> Result<Request> {
        if r.error.as_deref() != Some(note) {
            r.error = Some(note.chars().take(300).collect());
            r.updated_at = self.now();
            if !self.c.repo.update_if_state(&r, RequestState::Approved)? {
                return self.c.repo.get(r.id);
            }
            self.emit(r.id);
        }
        Ok(r)
    }

    async fn fail(&self, r: Request, note: &str) -> Result<Request> {
        let note = note.to_owned();
        self.blocking(move |s| s.fail_from(r, &note, RequestState::Approved))
            .await
    }

    /// Runs a store call on the blocking pool: the repositories wait on the writer thread with a
    /// blocking channel, which must not park a runtime worker.
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(&Self) -> T + Send + 'static) -> T {
        let me = self.clone();
        match tokio::task::spawn_blocking(move || f(&me)).await {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        }
    }

    /// Sets a request failed that was in state `was` when it was read; a lost race changes nothing.
    fn fail_from(&self, mut r: Request, note: &str, was: RequestState) -> Result<Request> {
        self.apply(&mut r, &RequestEvent::SendFailed)?;
        r.error = Some(note.chars().take(300).collect());
        if !self.c.repo.update_if_state(&r, was)? {
            return self.c.repo.get(r.id);
        }
        self.emit(r.id);
        Ok(r)
    }

    async fn send(
        &self,
        r: &mut Request,
        svc: &ArrService,
        key: &str,
    ) -> std::result::Result<i64, ArrError> {
        let api = self.client(svc, key)?;
        // What a requester chose must exist on the service: no free-form paths or ids.
        if r.root_folder.is_some() || !r.tags.is_empty() || r.profile_id.is_some() {
            if let Some(f) = &r.root_folder
                && !api.root_folders().await?.iter().any(|x| x.path == *f)
            {
                return Err(ArrError::Invalid(
                    "Der gewählte Ordner ist kein Stammordner dieses Dienstes.".into(),
                ));
            }
            if let Some(p) = r.profile_id
                && !api.profiles().await?.iter().any(|x| x.id == p)
            {
                return Err(ArrError::Invalid(
                    "Das gewählte Qualitätsprofil gibt es nicht.".into(),
                ));
            }
            if !r.tags.is_empty() {
                let known = api.tags().await?;
                if r.tags.iter().any(|t| !known.iter().any(|k| k.id == *t)) {
                    return Err(ArrError::Invalid(
                        "Ein gewählter Tag existiert nicht.".into(),
                    ));
                }
            }
        }
        // Anime shows use the anime choices of the server where it has them.
        let anime = standard::is_anime(r, svc);
        let ex = &svc.extras;
        let (profile, root) = standard::choice(svc, anime, r.profile_id, r.root_folder.clone());
        let profile =
            match profile {
                Some(p) => p,
                None => api.profiles().await?.first().map(|p| p.id).ok_or_else(|| {
                    ArrError::Invalid("Der Dienst hat kein Qualitätsprofil.".into())
                })?,
            };
        let root = match root {
            Some(p) => p,
            None => api
                .root_folders()
                .await?
                .first()
                .map(|f| f.path.clone())
                .ok_or_else(|| ArrError::Invalid("Der Dienst hat keinen Stammordner.".into()))?,
        };
        let mut tags = svc.tags.clone();
        if anime {
            for t in &ex.anime_tags {
                if !tags.contains(t) {
                    tags.push(*t);
                }
            }
        }
        for t in &r.tags {
            if !tags.contains(t) {
                tags.push(*t);
            }
        }
        let user_tag = self.tag_to_send(r, svc, api.as_ref()).await;
        match r.kind {
            RequestKind::Movie => {
                api.add_movie(&AddMovie {
                    tmdb_id: r.tmdb_id.ok_or(ArrError::Parse)?,
                    title: r.title.clone(),
                    year: r.year,
                    profile_id: profile,
                    root_folder: root,
                    tags,
                    minimum_availability: svc
                        .minimum_availability
                        .clone()
                        .unwrap_or_else(|| "released".into()),
                    user_tag,
                })
                .await
            }
            RequestKind::Tv => {
                let tvdb = r
                    .tvdb_id
                    .ok_or_else(|| ArrError::Invalid("Diese Serie hat keine TVDB-ID.".into()))?;
                api.add_series(&AddSeries {
                    tvdb_id: tvdb,
                    title: r.title.clone(),
                    profile_id: profile,
                    root_folder: root,
                    tags,
                    series_type: r
                        .series_type
                        .clone()
                        .map(|t| match &ex.anime_series_type {
                            Some(own) if t == "anime" => own.clone(),
                            _ => t,
                        })
                        .or_else(|| svc.series_type.clone())
                        .unwrap_or_else(|| "standard".into()),
                    seasons: r
                        .seasons
                        .iter()
                        .filter(|s| s.state != RequestState::Available)
                        .map(|s| s.season)
                        .collect(),
                    // The approver's choice wins over the server's default.
                    language_profile_id: r
                        .language_profile_id
                        .or_else(|| standard::language(svc, anime)),
                    season_folder: ex.season_folder,
                    monitor_new_seasons: ex.monitor_new_seasons,
                    user_tag,
                })
                .await
            }
        }
    }

    /// What the last queue poll saw of this request's download, while it is downloading.
    pub fn download_of(&self, id: Id) -> Option<QueueItem> {
        self.rt().downloads.get(&id).cloned()
    }

    /// True while a request is being downloaded (the queue is only polled then).
    pub fn has_downloads(&self) -> Result<bool> {
        Ok(self.c.repo.open()?.iter().any(|r| {
            matches!(
                r.state,
                RequestState::Processing | RequestState::PartiallyAvailable
            ) && r.arr_id.is_some()
        }))
    }

    /// Reads the queue of every service that has requests in progress and stores the progress.
    /// Only the progress column is written, so a late poll never undoes a decision.
    pub async fn poll_queue(&self) -> Result<usize> {
        self.blocking(Self::broken_off_deletes).await;
        let open: Vec<Request> = self
            .blocking(|s| s.c.repo.open())
            .await?
            .into_iter()
            .filter(|r| r.arr_id.is_some() && r.arr_service_id.is_some())
            .collect();
        let mut changed = 0;
        let mut by_svc: BTreeMap<String, Vec<Request>> = BTreeMap::new();
        for r in open {
            if let Some(s) = r.arr_service_id {
                by_svc.entry(s.to_string()).or_default().push(r);
            }
        }
        'services: for (_, mut reqs) in by_svc {
            let Some(sid) = reqs.first().and_then(|r| r.arr_service_id) else {
                continue;
            };
            if self.blocked(sid) {
                continue;
            }
            let Ok(svc) = self.c.arr.get(sid) else {
                continue;
            };
            let Ok(key) = self.key_of(&svc) else { continue };
            let Ok(api) = self.client(&svc, &key) else {
                continue;
            };
            let queue = match api.queue().await {
                Ok(q) => q,
                Err(e) => {
                    self.note_fail(sid, &e);
                    continue;
                }
            };
            self.note_ok(sid);
            // Radarr/Sonarr drop a failed download from the queue at once: the history tells.
            let (failed, mark) = self.read_failed(sid, api.as_ref()).await;
            let mut said = held::Said::new();
            {
                // Those never asked first, then the one whose rest began first: when the service hangs on many titles,
                // each has its turn.
                let rt = self.rt();
                reqs.sort_by_key(|r| rt.held.get(&r.id).copied());
            }
            for r in reqs {
                // Another season of the show is somebody else's download.
                let mine = |season: Option<u32>| {
                    season.is_none_or(|n| r.seasons.iter().any(|s| s.season == n))
                };
                let q = live::download_in(&queue, &r);
                let q = q.as_ref();
                let old = self.rt().failed_before.get(&r.id).copied();
                let f = failed.iter().find(|f| {
                    Some(f.arr_id) == r.arr_id
                        && mine(f.season)
                        && old.is_none_or(|o| f.history_id > o)
                });
                {
                    let mut rt = self.rt();
                    match q {
                        Some(q) => rt.downloads.insert(r.id, q.clone()),
                        None => rt.downloads.remove(&r.id),
                    };
                }
                let (rid, now) = (r.id, self.now());
                let p = match q {
                    Some(q) => Some(q.progress),
                    // Complete and out of the queue: it is not searched again, the library is about to have it.
                    None if f.is_none() && self.came_in(&r, api.as_ref()).await => Some(100),
                    None => None,
                };
                // One that was deleted meanwhile, or can not be stored, must not cost the others their look.
                if p != r.progress {
                    match self
                        .blocking(move |s| s.c.repo.set_progress(rid, p, now))
                        .await
                    {
                        Ok(true) => {
                            self.emit(r.id);
                            changed += 1;
                        }
                        Ok(false) | Err(EngineError::NotFound) => {}
                        Err(e) => {
                            tracing::warn!(error = %e, "storing a download's progress failed")
                        }
                    }
                }
                match self.look_held(&r, &svc, api.as_ref(), &mut said).await {
                    Ok(Some(true)) => changed += 1,
                    // One long wait is enough: what is approved must go out.
                    Ok(None) => continue 'services,
                    Ok(Some(false)) | Err(EngineError::NotFound) => {}
                    Err(e) => tracing::warn!(error = %e, "looking for the files failed"),
                }
                if r.state == RequestState::Processing {
                    match self.judge_download(&r, q, f, api.as_ref()).await {
                        Ok(true) => changed += 1,
                        Ok(false) | Err(EngineError::NotFound) => {}
                        Err(e) => tracing::warn!(error = %e, "looking at a download failed"),
                    }
                } else if r.state == RequestState::Failed
                    && let Some(q) = q
                {
                    match self.goes_on(&r, q) {
                        Ok(true) => changed += 1,
                        Ok(false) | Err(EngineError::NotFound) => {}
                        Err(e) => tracing::warn!(error = %e, "taking a request up again failed"),
                    }
                }
            }
            if let Some(mark) = mark {
                self.save_history_mark(sid, mark);
            }
        }
        // With the next round their downloads are seen.
        if let Err(e) = self.learn_numbers().await {
            tracing::warn!(error = %e, "looking up moved requests failed");
        }
        if let Err(e) = self.renew_days().await {
            tracing::warn!(error = %e, "reading when requested titles come out failed");
        }
        self.stuck_prune()?;
        Ok(changed)
    }

    // ---- TMDB side ----

    fn source(&self) -> Result<&Arc<dyn DiscoverSource>> {
        self.c.discover.as_ref().ok_or_else(|| ext("tmdb"))
    }

    /// A request beside its title. `all`: this person may see every request.
    fn request_ref(&self, a: &Actor, r: Request, all: bool) -> RequestRef {
        let r = self.redact(a, r);
        let mine = r.user_id == a.id || all;
        RequestRef {
            id: mine.then(|| r.id.to_string()),
            state: r.state,
            progress: r.progress.filter(|_| r.seasons.len() < 2),
            not_out: self.ahead(std::slice::from_ref(&r)).remove(0).whole,
            own: r.user_id == a.id,
            error: r.error.filter(|_| mine),
        }
    }

    fn mark(&self, a: &Actor, c: DiscoverCard) -> Result<Marked> {
        let in_library = match c.kind {
            RequestKind::Movie => self.c.avail.movie_in_library(c.tmdb_id)?,
            RequestKind::Tv => self
                .c
                .avail
                .series_seasons(Some(c.tmdb_id), None)?
                .is_some_and(|s| !s.is_empty()),
        };
        let manage = self.rights(a)?.view_all();
        let request = self
            .active(c.kind, c.tmdb_id, false)?
            .into_iter()
            .next()
            .map(|r| self.request_ref(a, r, manage));
        let on_watchlist = match &self.watchlist {
            Some(w) => w.get(a.id, c.kind, c.tmdb_id)?.is_some(),
            None => false,
        };
        Ok(Marked {
            card: c,
            in_library,
            on_watchlist,
            request,
        })
    }

    fn marked(&self, a: &Actor, cards: Vec<DiscoverCard>) -> Result<Vec<Marked>> {
        cards.into_iter().map(|c| self.mark(a, c)).collect()
    }

    /// Cards from the cache or from TMDB; every call counts against the user's minute.
    async fn cards(
        &self,
        a: &Actor,
        key: String,
        fetch: impl FnOnce(&Arc<dyn DiscoverSource>) -> crate::discover::DFut<'_, Vec<DiscoverCard>>,
    ) -> Result<Vec<Marked>> {
        self.need_request(a)?;
        self.throttle(a)?;
        let key = format!("{}:{key}", self.source()?.language());
        let cards = if let Some(c) = self.cached_cards(&key) {
            c
        } else {
            let c = fetch(self.source()?)
                .await
                .map_err(|e| tmdb_failed("list", &e))?;
            self.store_cards(key, &c);
            c
        };
        self.marked(a, cards)
    }

    pub async fn search(&self, a: &Actor, q: &str, page: u32) -> Result<Vec<Marked>> {
        self.need_request(a)?;
        let q = q.trim();
        if q.is_empty() || q.chars().count() > 200 {
            return Err(EngineError::invalid("q", "use 1 to 200 characters"));
        }
        let key = format!("search:{page}:{}", q.to_lowercase());
        self.cards(a, key, |s| s.search(q, page)).await
    }

    /// A TMDB poster, fetched by the engine so a browser never contacts the picture host.
    pub async fn poster(&self, a: &Actor, path: &str) -> Result<Vec<u8>> {
        self.picture(a, path, crate::discover::PictureSize::Poster)
            .await
    }

    /// Like [`Requests::poster`], for the wide picture and the people of a page too.
    pub async fn picture(
        &self,
        a: &Actor,
        path: &str,
        size: crate::discover::PictureSize,
    ) -> Result<Vec<u8>> {
        self.need_request(a)?;
        if !valid_poster_path(path) {
            return Err(EngineError::invalid("path", "not a poster path"));
        }
        self.throttle_poster(a)?;
        self.source()?
            .picture(path, size)
            .await
            .map_err(|e| tmdb_failed("picture", &e))
    }

    pub async fn trending(&self, a: &Actor) -> Result<Vec<Marked>> {
        self.ready_list(a, rows::Call::Trending).await
    }

    pub async fn popular(&self, a: &Actor, kind: RequestKind) -> Result<Vec<Marked>> {
        self.ready_list(a, rows::Call::Popular(kind)).await
    }

    pub async fn upcoming(&self, a: &Actor, kind: RequestKind) -> Result<Vec<Marked>> {
        self.ready_list(a, rows::Call::Upcoming(kind)).await
    }

    /// Title detail from the cache or from TMDB.
    async fn title(&self, kind: RequestKind, id: i64) -> Result<TitleDetail> {
        let now = self.now();
        let key = (kind.as_str(), id, self.source()?.language());
        if let Some((at, d)) = self.rt().details.get(&key)
            && now - *at < CACHE_MS
        {
            return Ok(d.clone());
        }
        let d = match self.source()?.detail(kind, id).await {
            Ok(d) => d,
            // The page of a title stands with what was known of it.
            Err(e) => {
                let gone = tmdb_failed(&format!("{}/{id}", kind.as_str()), &e);
                let old = self.rt().details.get(&key).map(|(_, d)| d.clone());
                return old.ok_or(gone);
            }
        };
        self.learn_rating(kind, id, d.facts.rating.as_deref());
        let mut rt = self.rt();
        if rt.details.len() >= CACHE_MAX {
            rt.details.clear();
        }
        rt.details.insert(key, (now, d.clone()));
        Ok(d)
    }

    fn need_request(&self, a: &Actor) -> Result<()> {
        if self.rights(a)?.can_request_any() {
            Ok(())
        } else {
            Err(EngineError::Forbidden)
        }
    }

    pub async fn detail(&self, a: &Actor, kind: RequestKind, id: i64) -> Result<DetailView> {
        self.detail_for(a, kind, id, false).await
    }

    /// `closed`: the library has the title where this person may not look. It then reads as one that is not here.
    pub async fn detail_for(
        &self,
        a: &Actor,
        kind: RequestKind,
        id: i64,
        closed: bool,
    ) -> Result<DetailView> {
        self.need_request(a)?;
        self.throttle(a)?;
        let d = self.title(kind, id).await?;
        if !self.active(kind, id, false)?.is_empty() || !self.active(kind, id, true)?.is_empty() {
            self.note_days(&d);
        }
        let mut marked = self.mark(a, d.card.clone())?;
        if closed {
            marked.not_here();
        }
        let have_raw = if kind == RequestKind::Tv && !closed {
            self.c
                .avail
                .series_seasons(Some(id), d.tvdb_id)?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let have = have_raw
            .iter()
            .map(|h| SeasonHaveView {
                season: h.season,
                episodes: h.episodes,
            })
            .collect();
        let options = self.request_options()?;
        let season_status = if kind == RequestKind::Tv {
            let mut requests = self.active(kind, id, false)?;
            // What can be asked for: with a 4K server a season in 4K leaves the one in HD open.
            let mut have = self
                .seasons_here(id, d.tvdb_id, false, false)?
                .unwrap_or_default();
            if closed {
                have.clear();
                requests.retain_mut(|r| {
                    let whole = r.seasons.is_empty();
                    r.seasons.retain(|s| !is_here(s.state));
                    whole && !is_here(r.state) || !r.seasons.is_empty()
                });
            }
            seasons::season_status(&d, &have, &requests, &options, &rows::day_of(self.now()))
        } else {
            Vec::new()
        };
        Ok(DetailView {
            detail: d,
            in_library: marked.in_library,
            only_4k: kind == RequestKind::Movie
                && marked.in_library
                && !self.movie_here(id, false, false)?,
            on_watchlist: marked.on_watchlist,
            seasons_have: have,
            season_status,
            request: marked.request,
            options,
            waits_for_service: !self.has_service(kind),
        })
    }

    /// The whole flow behind "Request": TMDB facts, rights, create, and off to Radarr/Sonarr
    /// (`send_soon`) when it was approved. `seasons: None` = every season TMDB lists.
    pub async fn request_title(
        &self,
        a: &Actor,
        kind: RequestKind,
        tmdb_id: i64,
        seasons: Option<Vec<u32>>,
        mut n: NewRequest,
    ) -> Result<Request> {
        self.need_request(a)?;
        self.throttle_ask(a)?;
        let d = self.title(kind, tmdb_id).await?;
        n.kind = Some(kind);
        n.tmdb_id = tmdb_id;
        n.tvdb_id = d.tvdb_id;
        n.title = d.card.title.clone();
        n.year = d.card.year;
        n.poster = d.card.poster.clone();
        n.anime = d.anime;
        n.facts = d.facts.clone();
        if kind == RequestKind::Tv {
            let opts = self.request_options()?;
            // Whole series only: the seasons the caller named do not matter.
            let named = seasons.as_ref().filter(|_| opts.partial_seasons);
            let want = |s: u32| opts.allows_season(s) && named.is_none_or(|w| w.contains(&s));
            n.seasons = d
                .seasons
                .iter()
                .filter(|s| want(s.number))
                .map(|s| (s.number, s.episodes))
                .collect();
            if let Some(w) = named {
                self.check_specials(w.iter().copied())?;
                // "All" means the numbered seasons; the specials come only when they are named.
                if let Some(s) = d.specials.as_ref()
                    && w.contains(&s.number)
                    && !n.seasons.iter().any(|(x, _)| *x == s.number)
                {
                    n.seasons.insert(0, (s.number, s.episodes));
                }
                if w.iter().any(|x| !n.seasons.iter().any(|(s, _)| s == x)) {
                    return Err(EngineError::invalid("seasons", "a season does not exist"));
                }
            }
        }
        let actor = *a;
        let r = self
            .blocking(move |s| {
                let r = s.create(&actor, n)?;
                s.note_days(&d);
                Ok::<_, EngineError>(r)
            })
            .await?;
        self.send_soon(&r);
        Ok(r)
    }
}

/// `/abc123.jpg`: one segment of safe characters and an image extension (same rule as TMDB paths).
fn valid_poster_path(p: &str) -> bool {
    let Some((name, ext)) = p.strip_prefix('/').and_then(|r| r.rsplit_once('.')) else {
        return false;
    };
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && matches!(ext, "jpg" | "jpeg" | "png" | "webp")
}
