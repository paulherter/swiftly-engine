//! Media requests ("Anfragen", M7): types, the one state machine and the repository traits.
//! Pure: no I/O. The Radarr/Sonarr clients and the use cases live in `engine-requests`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Id, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Movie,
    Tv,
}

impl RequestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestKind::Movie => "movie",
            RequestKind::Tv => "tv",
        }
    }
}

impl FromStr for RequestKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "movie" => Ok(RequestKind::Movie),
            "tv" => Ok(RequestKind::Tv),
            o => Err(format!("unknown request kind {o:?}")),
        }
    }
}

/// The one state of a request (and of each of its seasons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Pending,
    Approved,
    Processing,
    PartiallyAvailable,
    Available,
    Declined,
    Failed,
}

impl RequestState {
    pub const ALL: [RequestState; 7] = [
        RequestState::Pending,
        RequestState::Approved,
        RequestState::Processing,
        RequestState::PartiallyAvailable,
        RequestState::Available,
        RequestState::Declined,
        RequestState::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RequestState::Pending => "pending",
            RequestState::Approved => "approved",
            RequestState::Processing => "processing",
            RequestState::PartiallyAvailable => "partially_available",
            RequestState::Available => "available",
            RequestState::Declined => "declined",
            RequestState::Failed => "failed",
        }
    }

    /// Still waiting for a file: the availability check looks at these after every scan.
    pub fn is_open(self) -> bool {
        matches!(
            self,
            RequestState::Approved
                | RequestState::Processing
                | RequestState::PartiallyAvailable
                | RequestState::Failed
        )
    }

    /// Counts as "someone already asked" for the duplicate rule.
    pub fn is_active(self) -> bool {
        !matches!(self, RequestState::Declined | RequestState::Failed)
    }
}

impl fmt::Display for RequestState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RequestState {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        RequestState::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or_else(|| format!("unknown request state {s:?}"))
    }
}

/// Why a request ended although nothing went wrong: somebody took the title out of Radarr or Sonarr, out of Lidarr, or
/// deleted it here.
pub const REMOVED_THERE: &str = "Radarr oder Sonarr kennt diesen Titel nicht mehr.";
pub const REMOVED_IN_LIDARR: &str = "Lidarr no longer has it";
pub const REMOVED_HERE: &str = "Dieser Titel wird nicht mehr geladen. Frag ihn neu an.";

/// Was the title taken out on purpose? Then the request is over, and nobody is told of a failure.
pub fn was_removed(error: Option<&str>) -> bool {
    error.is_some_and(|e| [REMOVED_THERE, REMOVED_IN_LIDARR, REMOVED_HERE].contains(&e))
}

/// How much of a title the library holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Have {
    Nothing,
    Some,
    All,
}

/// What can happen to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestEvent {
    Approve,
    Decline,
    /// Radarr/Sonarr accepted it.
    Sent,
    /// Radarr/Sonarr refused it or is down.
    SendFailed,
    /// An admin retries a failed request.
    Retry,
    /// The service that worked on it is gone, or its search found nothing: it is sent once more.
    GivenBack,
    /// The library was looked at again.
    Library(Have),
    /// A manager says by hand: it is there (a wrong or missing library match).
    MarkAvailable,
    /// A manager says by hand: it is not there. The request is fetched again.
    MarkUnavailable,
    /// An administrator takes "complete" back: it stands as it did before.
    NotComplete(RequestState),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a {from} request can not take {event:?}")]
pub struct IllegalTransition {
    pub from: RequestState,
    pub event: RequestEvent,
}

/// THE transition table. Nothing else changes a request's state.
pub fn transition(
    from: RequestState,
    event: &RequestEvent,
) -> std::result::Result<RequestState, IllegalTransition> {
    use RequestEvent as E;
    use RequestState as S;
    let illegal = || IllegalTransition {
        from,
        event: event.clone(),
    };
    Ok(match (from, event) {
        (S::Pending | S::Declined, E::Approve) => S::Approved,
        (
            S::Pending | S::Approved | S::Processing | S::PartiallyAvailable | S::Failed,
            E::Decline,
        ) => S::Declined,
        (S::Approved, E::Sent) => S::Processing,
        (S::Approved | S::Processing, E::SendFailed) => S::Failed,
        (
            S::Pending | S::Approved | S::Processing | S::PartiallyAvailable | S::Failed,
            E::MarkAvailable,
        ) => S::Available,
        (S::Available | S::PartiallyAvailable, E::MarkUnavailable) => S::Approved,
        (S::Available, E::NotComplete(before)) if before.is_active() || *before == S::Failed => {
            *before
        }
        (S::Failed, E::Retry) | (S::Processing, E::GivenBack) => S::Approved,
        // The library already has it: any live request can finish.
        (
            S::Pending | S::Approved | S::Processing | S::PartiallyAvailable | S::Failed,
            E::Library(Have::All),
        ) => S::Available,
        (S::Approved | S::Processing | S::Failed, E::Library(Have::Some)) => S::PartiallyAvailable,
        // Nothing new: stay.
        (
            S::Pending | S::Approved | S::Processing | S::PartiallyAvailable | S::Failed,
            E::Library(_),
        )
        | (S::Available, E::Library(_)) => from,
        (S::Processing | S::PartiallyAvailable, E::Sent) => from,
        _ => return Err(illegal()),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestSeason {
    pub season: u32,
    pub state: RequestState,
    /// Aired episodes TMDB knew at request time; 0 = unknown.
    pub episodes: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: Id,
    pub user_id: Id,
    pub kind: RequestKind,
    pub is_4k: bool,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub state: RequestState,
    pub approved_by: Option<Id>,
    pub arr_service_id: Option<Id>,
    pub arr_id: Option<i64>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    /// Sonarr v3 language profile chosen at approval (`None` = the service's own default).
    pub language_profile_id: Option<i64>,
    /// Download progress 0..=100 while it runs.
    pub progress: Option<u8>,
    pub created_at: i64,
    pub updated_at: i64,
    pub error: Option<String>,
    pub seasons: Vec<RequestSeason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrKind {
    Radarr,
    Sonarr,
}

impl ArrKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ArrKind::Radarr => "radarr",
            ArrKind::Sonarr => "sonarr",
        }
    }
    pub fn request_kind(self) -> RequestKind {
        match self {
            ArrKind::Radarr => RequestKind::Movie,
            ArrKind::Sonarr => RequestKind::Tv,
        }
    }
}

impl FromStr for ArrKind {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "radarr" => Ok(ArrKind::Radarr),
            "sonarr" => Ok(ArrKind::Sonarr),
            o => Err(format!("unknown arr kind {o:?}")),
        }
    }
}

fn yes() -> bool {
    true
}

/// Per-server choices beyond profile, folder and tags (Seerr's anime and language settings).
/// Only Sonarr uses everything but `anime_*` of Radarr: movies never count as anime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArrExtras {
    /// Sonarr v3 only (v4 has no language profiles).
    #[serde(default)]
    pub language_profile_id: Option<i64>,
    /// Used instead of the normal profile/folder/tags when the title is anime.
    #[serde(default)]
    pub anime_profile_id: Option<i64>,
    #[serde(default)]
    pub anime_root_folder: Option<String>,
    #[serde(default)]
    pub anime_language_profile_id: Option<i64>,
    #[serde(default)]
    pub anime_tags: Vec<i64>,
    /// Sonarr: what an anime is sent as (Seerr's `animeSeriesType`). `None` = "anime".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anime_series_type: Option<String>,
    /// Sonarr: watch seasons that appear later.
    #[serde(default = "yes")]
    pub monitor_new_seasons: bool,
    /// Sonarr: one folder per season.
    #[serde(default = "yes")]
    pub season_folder: bool,
    /// "Anfragen mit Nutzernamen taggen": every title sent from here gets a tag with the
    /// requester's name on the service (Seerr's "Tag Requests"). Off by default.
    #[serde(default)]
    pub tag_requests: bool,
}

impl Default for ArrExtras {
    fn default() -> Self {
        ArrExtras {
            language_profile_id: None,
            anime_profile_id: None,
            anime_root_folder: None,
            anime_language_profile_id: None,
            anime_tags: Vec::new(),
            anime_series_type: None,
            monitor_new_seasons: true,
            season_folder: true,
            tag_requests: false,
        }
    }
}

/// A connected Radarr or Sonarr. `api_key_enc` is sealed; it never leaves the server.
#[derive(Clone, PartialEq, Eq)]
pub struct ArrService {
    pub id: Id,
    pub kind: ArrKind,
    pub name: String,
    pub url: String,
    pub api_key_enc: Option<Vec<u8>>,
    pub profile_id: Option<i64>,
    pub root_folder: Option<String>,
    pub is_4k: bool,
    pub is_default: bool,
    pub tags: Vec<i64>,
    pub series_type: Option<String>,
    pub minimum_availability: Option<String>,
    pub extras: ArrExtras,
}

impl fmt::Debug for ArrService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArrService")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("url", &self.url)
            .field("api_key_enc", &"<sealed>")
            .finish()
    }
}

/// What a user may do with requests, as a bit set with the exact numeric values of Seerr's
/// `server/lib/permissions.ts`, so the Seerr importer maps 1:1 and the Seerr-compatible API shows
/// real numbers. `ADMIN` overrides every other bit, like in Seerr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RequestPerm(u32);

impl RequestPerm {
    pub const NONE: Self = Self(0);
    pub const ADMIN: Self = Self(2);
    pub const MANAGE_SETTINGS: Self = Self(4);
    pub const MANAGE_USERS: Self = Self(8);
    pub const MANAGE_REQUESTS: Self = Self(16);
    pub const REQUEST: Self = Self(32);
    pub const VOTE: Self = Self(64);
    pub const AUTO_APPROVE: Self = Self(128);
    pub const AUTO_APPROVE_MOVIE: Self = Self(256);
    pub const AUTO_APPROVE_TV: Self = Self(512);
    pub const REQUEST_4K: Self = Self(1024);
    pub const REQUEST_4K_MOVIE: Self = Self(2048);
    pub const REQUEST_4K_TV: Self = Self(4096);
    pub const REQUEST_ADVANCED: Self = Self(8192);
    pub const REQUEST_VIEW: Self = Self(16384);
    pub const AUTO_APPROVE_4K: Self = Self(32768);
    pub const AUTO_APPROVE_4K_MOVIE: Self = Self(65536);
    pub const AUTO_APPROVE_4K_TV: Self = Self(131_072);
    pub const REQUEST_MOVIE: Self = Self(262_144);
    pub const REQUEST_TV: Self = Self(524_288);
    pub const MANAGE_ISSUES: Self = Self(1_048_576);
    pub const VIEW_ISSUES: Self = Self(2_097_152);
    pub const CREATE_ISSUES: Self = Self(4_194_304);
    pub const AUTO_REQUEST: Self = Self(8_388_608);
    pub const AUTO_REQUEST_MOVIE: Self = Self(16_777_216);
    pub const AUTO_REQUEST_TV: Self = Self(33_554_432);
    /// Every watchlist auto-request bit.
    pub const AUTO_ANY: Self = Self(8_388_608 | 16_777_216 | 33_554_432);
    pub const RECENT_VIEW: Self = Self(67_108_864);
    pub const WATCHLIST_VIEW: Self = Self(134_217_728);
    pub const MANAGE_BLOCKLIST: Self = Self(268_435_456);
    pub const VIEW_BLOCKLIST: Self = Self(1_073_741_824);

    /// Every bit Seerr knows.
    pub const ALL: Self = Self(
        2 | 4
            | 8
            | 16
            | 32
            | 64
            | 128
            | 256
            | 512
            | 1024
            | 2048
            | 4096
            | 8192
            | 16384
            | 32768
            | 65536
            | 131_072
            | 262_144
            | 524_288
            | 1_048_576
            | 2_097_152
            | 4_194_304
            | 8_388_608
            | 16_777_216
            | 33_554_432
            | 67_108_864
            | 134_217_728
            | 268_435_456
            | 1_073_741_824,
    );

    /// Plain request rights for movies and shows.
    pub const REQUEST_ALL: Self = Self(32 | 262_144 | 524_288);
    pub const REQUEST_4K_ALL: Self = Self(1024 | 2048 | 4096);
    pub const AUTO_APPROVE_ALL: Self = Self(128 | 256 | 512);
    pub const AUTO_APPROVE_4K_ALL: Self = Self(32768 | 65536 | 131_072);

    /// Unknown bits are dropped (a number from outside may carry bits we do not know).
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Every bit of `other` is set here (no admin shortcut).
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Seerr's `hasPermission` with `or`: `ADMIN`, or any bit of `any`.
    pub const fn has_any(self, any: Self) -> bool {
        self.0 & Self::ADMIN.0 != 0 || self.0 & any.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

impl std::ops::BitOr for RequestPerm {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        self.union(o)
    }
}

impl std::ops::BitOrAssign for RequestPerm {
    fn bitor_assign(&mut self, o: Self) {
        *self = self.union(o);
    }
}

/// The server-wide quota a user without an own quota gets (Seerr `defaultQuotas`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaDefaults {
    /// Movies per `days`; `None` = no limit.
    pub movies: Option<u32>,
    pub series: Option<u32>,
    /// Seasons per `days` (a request for n seasons costs n, like Seerr); `None` = no limit.
    pub seasons: Option<u32>,
    pub days: u32,
}

impl Default for QuotaDefaults {
    fn default() -> Self {
        // No limit until an admin sets one.
        QuotaDefaults {
            movies: None,
            series: None,
            seasons: None,
            days: 7,
        }
    }
}

/// What a user may do with requests. Stored as a setting per user; admins may everything.
/// `perm` is the one truth; the old flat flags are derived from it (and mapped into it when an
/// old row without `perm` is read).
#[derive(Debug, Clone)]
pub struct RequestRights {
    pub perm: RequestPerm,
    /// Movies per `quota_days`; `None` = no limit.
    pub quota_movies: Option<u32>,
    pub quota_series: Option<u32>,
    /// Seasons per `quota_days` for shows; `None` = no limit.
    pub quota_seasons: Option<u32>,
    pub quota_days: u32,
    /// The quota follows the server default (`QuotaDefaults`) instead of the three values above.
    pub quota_inherit: bool,
    /// May ask an administrator to delete a title, see [`RequestRights::may_ask_delete`]. Not one of Seerr's bits. `None`: nobody
    /// said anything about it, which is yes.
    pub ask_delete: Option<bool>,
    /// Read from a body with the old flat flags only (no `perm`): the service merges it onto the
    /// bits the user already has, so finer bits (view requests, ...) are not wiped.
    pub from_flags: bool,
}

// `from_flags` only says how the value was read, not what it allows: equal rights compare equal.
impl PartialEq for RequestRights {
    fn eq(&self, o: &Self) -> bool {
        self.perm == o.perm
            && self.quota_movies == o.quota_movies
            && self.quota_series == o.quota_series
            && self.quota_seasons == o.quota_seasons
            && self.quota_days == o.quota_days
            && self.quota_inherit == o.quota_inherit
            && self.ask_delete.unwrap_or(true) == o.ask_delete.unwrap_or(true)
    }
}

impl Eq for RequestRights {}

impl Default for RequestRights {
    fn default() -> Self {
        let q = QuotaDefaults::default();
        RequestRights {
            perm: RequestPerm::REQUEST_ALL | RequestPerm::REQUEST_VIEW | RequestPerm::CREATE_ISSUES,
            quota_movies: q.movies,
            quota_series: q.series,
            quota_seasons: q.seasons,
            quota_days: q.days,
            quota_inherit: false,
            ask_delete: None,
            from_flags: false,
        }
    }
}

impl RequestRights {
    /// These rights plus the auto-request bits set in `stored` (an admin's own saved rights).
    pub fn with_auto_of(mut self, stored: &RequestRights) -> Self {
        self.perm |= RequestPerm(stored.perm.bits() & RequestPerm::AUTO_ANY.bits());
        self
    }

    /// Everything except the watchlist auto-request bits: those an admin turns on for themselves
    /// (`with_auto_of`), noting a title must never request it unasked.
    pub fn admin() -> Self {
        RequestRights {
            perm: (RequestPerm::ADMIN | RequestPerm::ALL).without(RequestPerm::AUTO_ANY),
            quota_movies: None,
            quota_series: None,
            quota_seasons: None,
            quota_days: 7,
            quota_inherit: false,
            ask_delete: None,
            from_flags: false,
        }
    }

    /// The bit groups the old flat flags control (not REQUEST_VIEW, which has no flag).
    pub const FLAG_BITS: RequestPerm = RequestPerm::REQUEST_ALL
        .union(RequestPerm::REQUEST_4K_ALL)
        .union(RequestPerm::AUTO_APPROVE_ALL)
        .union(RequestPerm::AUTO_APPROVE_4K_ALL)
        .union(RequestPerm::MANAGE_REQUESTS)
        .union(RequestPerm::REQUEST_ADVANCED);

    /// The old flat rights mapped into bits (the migration of rows written before `perm`).
    pub fn perm_from_flags(
        request: bool,
        request_4k: bool,
        auto_approve: bool,
        manage: bool,
        advanced: bool,
    ) -> RequestPerm {
        let mut p = RequestPerm::NONE;
        if request {
            // Normal users see everybody's requests by default.
            p |= RequestPerm::REQUEST_ALL | RequestPerm::REQUEST_VIEW;
        }
        // 4K only ever worked together with the plain request right.
        if request && request_4k {
            p |= RequestPerm::REQUEST_4K_ALL;
        }
        if auto_approve {
            p |= RequestPerm::AUTO_APPROVE_ALL;
            // Auto-approve used to cover 4K requests too (when 4K was allowed).
            if request && request_4k {
                p |= RequestPerm::AUTO_APPROVE_4K_ALL;
            }
        }
        if manage {
            p |= RequestPerm::MANAGE_REQUESTS | RequestPerm::REQUEST_VIEW;
        }
        if advanced {
            p |= RequestPerm::REQUEST_ADVANCED;
        }
        p
    }

    /// May the user ask for this kind (in 4K or not)? Seerr: `REQUEST`/`REQUEST_<kind>`, for 4K
    /// `REQUEST_4K`/`REQUEST_4K_<kind>`; `ADMIN` always.
    pub fn can_request(&self, kind: RequestKind, is_4k: bool) -> bool {
        let any = match (kind, is_4k) {
            (RequestKind::Movie, false) => RequestPerm::REQUEST | RequestPerm::REQUEST_MOVIE,
            (RequestKind::Tv, false) => RequestPerm::REQUEST | RequestPerm::REQUEST_TV,
            (RequestKind::Movie, true) => RequestPerm::REQUEST_4K | RequestPerm::REQUEST_4K_MOVIE,
            (RequestKind::Tv, true) => RequestPerm::REQUEST_4K | RequestPerm::REQUEST_4K_TV,
        };
        self.perm.has_any(any)
    }

    /// May the user ask for anything at all (the Requests tab shows up).
    pub fn can_request_any(&self) -> bool {
        self.perm.has_any(
            RequestPerm::REQUEST
                | RequestPerm::REQUEST_MOVIE
                | RequestPerm::REQUEST_TV
                | RequestPerm::REQUEST_4K
                | RequestPerm::REQUEST_4K_MOVIE
                | RequestPerm::REQUEST_4K_TV,
        )
    }

    pub fn can_request_4k(&self) -> bool {
        self.perm.has_any(RequestPerm::REQUEST_4K_ALL)
    }

    /// Does a request of this kind start approved?
    pub fn auto_approves(&self, kind: RequestKind, is_4k: bool) -> bool {
        let any = match (kind, is_4k) {
            (RequestKind::Movie, false) => {
                RequestPerm::AUTO_APPROVE | RequestPerm::AUTO_APPROVE_MOVIE
            }
            (RequestKind::Tv, false) => RequestPerm::AUTO_APPROVE | RequestPerm::AUTO_APPROVE_TV,
            (RequestKind::Movie, true) => {
                RequestPerm::AUTO_APPROVE_4K | RequestPerm::AUTO_APPROVE_4K_MOVIE
            }
            (RequestKind::Tv, true) => {
                RequestPerm::AUTO_APPROVE_4K | RequestPerm::AUTO_APPROVE_4K_TV
            }
        };
        self.perm.has_any(any)
    }

    /// Does a title of this kind that lands on the watchlist become a request at once? Only with
    /// `AUTO_REQUEST` or `AUTO_REQUEST_<kind>` set explicitly, for admins too (unlike Seerr's admin
    /// shortcut): noting a title must never request it unasked. The plain request right is still needed.
    pub fn auto_requests(&self, kind: RequestKind) -> bool {
        let any = match kind {
            RequestKind::Movie => RequestPerm::AUTO_REQUEST | RequestPerm::AUTO_REQUEST_MOVIE,
            RequestKind::Tv => RequestPerm::AUTO_REQUEST | RequestPerm::AUTO_REQUEST_TV,
        };
        self.can_request(kind, false) && self.perm.bits() & any.bits() != 0
    }

    /// See, approve and decline everybody's requests.
    pub fn manage(&self) -> bool {
        self.perm.has_any(RequestPerm::MANAGE_REQUESTS)
    }

    /// See everybody's requests (read only: editing and deleting stay with the owner or a manager).
    pub fn view_all(&self) -> bool {
        self.perm
            .has_any(RequestPerm::MANAGE_REQUESTS | RequestPerm::REQUEST_VIEW)
    }

    /// Report a problem with a title (own issues only unless `view_issues`).
    pub fn create_issues(&self) -> bool {
        self.perm
            .has_any(RequestPerm::CREATE_ISSUES | RequestPerm::MANAGE_ISSUES)
    }

    /// See every user's issues.
    pub fn view_issues(&self) -> bool {
        self.perm
            .has_any(RequestPerm::VIEW_ISSUES | RequestPerm::MANAGE_ISSUES)
    }

    /// Resolve, reopen, comment on and delete any issue.
    pub fn manage_issues(&self) -> bool {
        self.perm.has_any(RequestPerm::MANAGE_ISSUES)
    }

    /// Ask an administrator to delete a title: whoever may request titles, unless it is switched off for them.
    pub fn may_ask_delete(&self) -> bool {
        self.can_request_any() && self.ask_delete.unwrap_or(true)
    }

    /// Choose profile, folder, tags and series type.
    pub fn advanced(&self) -> bool {
        self.perm.has_any(RequestPerm::REQUEST_ADVANCED)
    }

    /// Grants bits (a helper for the admin and for tests).
    pub fn grant(&mut self, p: RequestPerm) {
        self.perm |= p;
    }

    pub fn revoke(&mut self, p: RequestPerm) {
        self.perm = self.perm.without(p);
    }

    /// The row as it is stored: with `quota_inherit` the three quota values are left out, so the
    /// server default applies whenever it changes.
    pub fn stored(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if self.quota_inherit
            && let Some(m) = v.as_object_mut()
        {
            for k in ["quotaMovies", "quotaSeries", "quotaSeasons", "quotaDays"] {
                m.remove(k);
            }
        }
        v
    }

    /// The quota values of the server default, for a row that follows it.
    pub fn with_defaults(mut self, d: QuotaDefaults) -> Self {
        if self.quota_inherit {
            self.quota_movies = d.movies;
            self.quota_series = d.series;
            self.quota_seasons = d.seasons;
            self.quota_days = d.days;
        }
        self
    }
}

/// What the API and the stored row look like: the bits plus the old flat flags the apps read.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RightsOut {
    perm: u32,
    request: bool,
    request_4k: bool,
    auto_approve: bool,
    manage: bool,
    advanced: bool,
    quota_movies: Option<u32>,
    quota_series: Option<u32>,
    quota_seasons: Option<u32>,
    quota_days: u32,
    quota_inherit: bool,
    ask_delete: bool,
}

impl Serialize for RequestRights {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        RightsOut {
            perm: self.perm.bits(),
            request: self.can_request_any(),
            request_4k: self.can_request_4k(),
            auto_approve: self
                .perm
                .has_any(RequestPerm::AUTO_APPROVE_ALL.union(RequestPerm::AUTO_APPROVE_4K_ALL)),
            manage: self.manage(),
            advanced: self.advanced(),
            quota_movies: self.quota_movies,
            quota_series: self.quota_series,
            quota_seasons: self.quota_seasons,
            quota_days: self.quota_days,
            quota_inherit: self.quota_inherit,
            ask_delete: self.ask_delete.unwrap_or(true),
        }
        .serialize(s)
    }
}

fn double_option<'de, D, T>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Reads a new row (with `perm`) and an old one (flat flags only).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RightsIn {
    perm: Option<u32>,
    request: Option<bool>,
    request_4k: Option<bool>,
    auto_approve: Option<bool>,
    manage: Option<bool>,
    advanced: Option<bool>,
    #[serde(deserialize_with = "double_option")]
    quota_movies: Option<Option<u32>>,
    #[serde(deserialize_with = "double_option")]
    quota_series: Option<Option<u32>>,
    #[serde(deserialize_with = "double_option")]
    quota_seasons: Option<Option<u32>>,
    quota_days: Option<u32>,
    quota_inherit: Option<bool>,
    ask_delete: Option<bool>,
}

impl<'de> Deserialize<'de> for RequestRights {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let i = RightsIn::deserialize(d)?;
        let base = RequestRights::default();
        let any_flag = i.request.is_some()
            || i.request_4k.is_some()
            || i.auto_approve.is_some()
            || i.manage.is_some()
            || i.advanced.is_some();
        let from_flags = i.perm.is_none();
        let perm = match i.perm {
            Some(bits) => RequestPerm::from_bits_truncate(bits),
            None => RequestRights::perm_from_flags(
                i.request.unwrap_or(true),
                i.request_4k.unwrap_or(false),
                i.auto_approve.unwrap_or(false),
                i.manage.unwrap_or(false),
                i.advanced.unwrap_or(false),
            ),
        };
        // No quota values in the row: it follows the server default.
        let own = i.quota_movies.is_some()
            || i.quota_series.is_some()
            || i.quota_seasons.is_some()
            || i.quota_days.is_some();
        let r = RequestRights {
            perm,
            quota_movies: i.quota_movies.unwrap_or(base.quota_movies),
            quota_series: i.quota_series.unwrap_or(base.quota_series),
            quota_seasons: i.quota_seasons.unwrap_or(base.quota_seasons),
            quota_days: i.quota_days.unwrap_or(base.quota_days),
            quota_inherit: i.quota_inherit.unwrap_or(!own),
            ask_delete: i.ask_delete,
            from_flags,
        };
        // `perm` and flags together must say the same (the API's own answer carries both).
        if any_flag && !from_flags {
            let derived = (
                r.can_request_any(),
                r.can_request_4k(),
                r.perm
                    .has_any(RequestPerm::AUTO_APPROVE_ALL.union(RequestPerm::AUTO_APPROVE_4K_ALL)),
                r.manage(),
                r.advanced(),
            );
            let given = (
                i.request.unwrap_or(derived.0),
                i.request_4k.unwrap_or(derived.1),
                i.auto_approve.unwrap_or(derived.2),
                i.manage.unwrap_or(derived.3),
                i.advanced.unwrap_or(derived.4),
            );
            if given != derived {
                return Err(serde::de::Error::custom(
                    "perm and the old flags disagree: send perm only",
                ));
            }
        }
        Ok(r)
    }
}

#[derive(Debug, Clone, Default)]
pub struct RequestFilter {
    pub user: Option<Id>,
    pub state: Option<RequestState>,
    pub limit: u32,
    pub offset: u32,
}

pub trait RequestRepo: Send + Sync {
    fn insert(&self, r: &Request) -> Result<()>;
    /// Replaces the row and its seasons.
    fn update(&self, r: &Request) -> Result<()>;
    /// Replaces the row and its seasons only while it is still in state `expected`
    /// (compare-and-set). `false`: somebody else changed it first, nothing was written.
    fn update_if_state(&self, r: &Request, expected: RequestState) -> Result<bool>;
    /// Stores only the download progress of a request that is still downloading. `false` if the
    /// request is gone or not downloading any more.
    fn set_progress(&self, id: Id, progress: Option<u8>, updated_at: i64) -> Result<bool>;
    /// Inserts unless an active request for the same title and kind of quality exists. For a
    /// series, only the seasons nobody asked for yet may be new. Check and insert are one
    /// transaction. Returns the existing request on a clash.
    fn insert_unique(&self, r: &Request) -> Result<Option<Request>>;
    fn get(&self, id: Id) -> Result<Request>;
    fn delete(&self, id: Id) -> Result<()>;
    /// Deletes only while the stored state is still `expected`. `false`: somebody else changed or
    /// deleted it first, nothing was deleted.
    fn delete_if_state(&self, id: Id, expected: RequestState) -> Result<bool>;
    /// Makes it the request of `user`, for `seasons` only (a film: none), while the stored state is still `expected`. `false`:
    /// somebody else changed or deleted it first.
    fn hand_over(
        &self,
        id: Id,
        user: Id,
        seasons: &[u32],
        expected: RequestState,
        now: i64,
    ) -> Result<bool>;
    /// Newest first.
    fn list(&self, f: &RequestFilter) -> Result<Vec<Request>>;
    /// Every request that still waits for a file.
    fn open(&self) -> Result<Vec<Request>>;
    /// Approved requests not yet sent.
    fn approved(&self) -> Result<Vec<Request>>;
    /// An active (not declined/failed) request for the title.
    fn find_active(&self, kind: RequestKind, tmdb_id: i64, is_4k: bool) -> Result<Option<Request>>;
    /// Every active request for the title and quality, newest first (a series can have several
    /// partial ones).
    fn find_active_all(&self, kind: RequestKind, tmdb_id: i64, is_4k: bool)
    -> Result<Vec<Request>>;
    /// Requests the user made since `since` (Unix ms) for the quota; a declined one costs nothing.
    fn count_since(&self, user: Id, kind: RequestKind, since: i64) -> Result<u32>;
    /// Seasons the user asked for in shows requested since `since` (Unix ms), for the season quota;
    /// a declined request costs nothing.
    fn count_seasons_since(&self, user: Id, since: i64) -> Result<u32>;
}

/// A title nobody may request (admin list). At least one of the two ids is set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntry {
    pub id: Id,
    pub kind: RequestKind,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub title: String,
    pub reason: Option<String>,
    pub created_by: Id,
    pub created_at: i64,
}

pub trait BlocklistRepo: Send + Sync {
    /// Newest first.
    fn list(&self) -> Result<Vec<BlockEntry>>;
    /// Inserts; a title already blocked (same kind and TMDB or TVDB id) returns the old entry.
    fn insert(&self, e: &BlockEntry) -> Result<Option<BlockEntry>>;
    /// `NotFound` when the id is unknown.
    fn delete(&self, id: Id) -> Result<()>;
    /// The entry that blocks this title, if any.
    fn find(
        &self,
        kind: RequestKind,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<BlockEntry>>;
}

/// What a request for a show may hold (admin switches). Both on = how it always worked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestOptions {
    /// Off: a show is always requested as a whole, whatever seasons the caller names.
    pub partial_seasons: bool,
    /// Off: season 0 (specials) is never requested.
    pub specials: bool,
}

impl Default for RequestOptions {
    fn default() -> Self {
        RequestOptions {
            partial_seasons: true,
            specials: true,
        }
    }
}

impl RequestOptions {
    /// May this season be part of a request?
    pub fn allows_season(&self, season: u32) -> bool {
        season > 0 || self.specials
    }
}

/// The "delete after watching" rule of one kind. Off by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupRule {
    pub enabled: bool,
    /// Days after the last requester finished the title.
    pub days: u32,
}

impl Default for CleanupRule {
    fn default() -> Self {
        CleanupRule {
            enabled: false,
            days: 30,
        }
    }
}

/// The cleanup rules per kind (admin setting `requests.cleanup`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct CleanupRules {
    pub movie: CleanupRule,
    pub tv: CleanupRule,
}

impl CleanupRules {
    pub const MAX_DAYS: u32 = 3650;

    pub fn of(&self, kind: RequestKind) -> CleanupRule {
        match kind {
            RequestKind::Movie => self.movie,
            RequestKind::Tv => self.tv,
        }
    }

    pub fn valid(&self) -> bool {
        [self.movie, self.tv]
            .iter()
            .all(|r| (1..=Self::MAX_DAYS).contains(&r.days))
    }
}

/// What the library and the viewing history say about one requested title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupFacts {
    /// Somebody put the title, one of its seasons or episodes, or a collection it is in on their favourites.
    pub favourite: bool,
    /// Users who have played every live part to the end after `since`, with the time of their last
    /// play (Unix ms).
    pub finished: Vec<(Id, i64)>,
    /// A file of it was there before `since`.
    pub older: bool,
}

/// The library side of the cleanup: viewing facts and taking a title out of the library.
pub trait CleanupRepo: Send + Sync {
    /// `None`: the library holds nothing live of the title. `seasons` empty means every season;
    /// `since` is the time of the request.
    fn facts(
        &self,
        kind: RequestKind,
        tmdb_id: i64,
        tvdb_id: Option<i64>,
        seasons: &[u32],
        since: i64,
    ) -> Result<Option<CleanupFacts>>;
    /// Every live file the library has of the title.
    fn library_files(
        &self,
        kind: RequestKind,
        tmdb_id: i64,
        tvdb_id: Option<i64>,
    ) -> Result<Vec<LibraryFile>>;
    /// Every live file of the library with one of these names and that size, whatever its title.
    fn namesakes(&self, files: &[(String, u64)]) -> Result<Vec<Id>>;
    /// The files among `files` that `user` has played to the end after `since`, by the play history: a mark by hand is no play.
    fn watched(&self, files: &[Id], user: Id, since: i64) -> Result<Vec<Id>>;
    /// Marks files the caller found gone from the disk as missing, and with them what has no live
    /// file left: the title or episode, then its season and show.
    fn mark_gone(&self, files: &[Id], at: i64) -> Result<()>;
    /// The film or show `item` and after it every live one of the library that shares its TMDB (a show also: its TVDB) id; empty
    /// when it is neither. The first may be missing already.
    fn title(&self, item: Id) -> Result<Vec<LibraryTitle>>;
    /// The artist, album or song `item` with every live file of it; `None` when it is none of these, or nothing of it is here.
    fn music_title(&self, _item: Id) -> Result<Option<crate::delete_asks::MusicTitle>> {
        Ok(None)
    }
    /// Every file of these titles, those that are missing by now too.
    fn title_files(&self, items: &[Id]) -> Result<Vec<TitleFile>>;
    /// Every live file in or below the folders that belongs to something of the library, with what it belongs to.
    fn files_below(&self, folders: &[std::path::PathBuf]) -> Result<Vec<(std::path::PathBuf, Id)>>;
    /// Marks files of a title as missing that are gone from the disk, and with them what has none left to play: the film or
    /// episode, then its season and show. The answer is what left the library.
    fn forget_files(&self, files: &[Id], at: i64) -> Result<Vec<Id>>;
}

/// A film or show of the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTitle {
    pub id: Id,
    pub kind: RequestKind,
    pub title: String,
    pub year: Option<i32>,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
}

/// A file of a title, for deleting it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleFile {
    pub file: LibraryFile,
    /// The film, the episode or the extra it is of.
    pub item: Id,
    /// How many episodes the library sees in it; a film: 0.
    pub episodes: u32,
    /// Its picture is 4K; `None`: not read yet.
    pub uhd: Option<bool>,
    /// A trailer or another extra of the title.
    pub extra: bool,
    /// It was gone already when the library looked last.
    pub missing: bool,
}

/// A file of the library with its place on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub id: Id,
    pub path: std::path::PathBuf,
    pub size: u64,
    /// The season of an episode.
    pub season: Option<u32>,
    /// The folders of its library.
    pub roots: Vec<std::path::PathBuf>,
}

/// A title of the outside catalogue (TMDB) on a user's watchlist. Titles of the library live in
/// the favourites; this is the part that is not in the library yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchTitle {
    pub user_id: Id,
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub created_at: i64,
    /// The request the watchlist made for it (none while it made none, or after it was deleted).
    pub request_id: Option<Id>,
}

pub trait WatchlistRepo: Send + Sync {
    /// Adds the title; `false` when it was on the list already (nothing changes then).
    fn add(&self, w: &WatchTitle) -> Result<bool>;
    /// `false` when it was not on the list.
    fn remove(&self, user: Id, kind: RequestKind, tmdb_id: i64) -> Result<bool>;
    /// Newest first.
    fn list(&self, user: Id) -> Result<Vec<WatchTitle>>;
    fn get(&self, user: Id, kind: RequestKind, tmdb_id: i64) -> Result<Option<WatchTitle>>;
    /// Remembers which request the watchlist made for the title.
    fn set_request(&self, user: Id, kind: RequestKind, tmdb_id: i64, request: Id) -> Result<()>;
    /// Did the watchlist make this request?
    fn made_request(&self, request: Id) -> Result<bool>;
}

/// Age ratings of outside titles (TMDB), kept when the server reads them anyway: the lists of a
/// person with an age limit follow them without asking TMDB.
pub trait TitleRatingRepo: Send + Sync {
    /// `None`: not known.
    fn rating(&self, kind: RequestKind, tmdb_id: i64) -> Result<Option<String>>;
    fn set_rating(&self, kind: RequestKind, tmdb_id: i64, rating: &str) -> Result<()>;
}

/// Switch "Anfragen automatisch freigeben" for everybody, also people who join later: it is read at
/// every new request, on top of every user's own auto-approve rights, and never changes those.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct AutoApprove {
    pub movie: bool,
    pub tv: bool,
    pub movie_4k: bool,
    pub tv_4k: bool,
}

impl AutoApprove {
    pub fn applies(&self, kind: RequestKind, is_4k: bool) -> bool {
        match (kind, is_4k) {
            (RequestKind::Movie, false) => self.movie,
            (RequestKind::Tv, false) => self.tv,
            (RequestKind::Movie, true) => self.movie_4k,
            (RequestKind::Tv, true) => self.tv_4k,
        }
    }
}

pub trait ArrRepo: Send + Sync {
    fn list(&self) -> Result<Vec<ArrService>>;
    fn get(&self, id: Id) -> Result<ArrService>;
    fn insert(&self, s: &ArrService) -> Result<()>;
    fn update(&self, s: &ArrService) -> Result<()>;
    fn delete(&self, id: Id) -> Result<()>;
}

/// Episodes of one season the library holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonHave {
    pub season: u32,
    pub episodes: u32,
}

/// The library side of availability: a direct query on our items through `provider_ref`.
pub trait AvailabilityRepo: Send + Sync {
    /// A movie with a live file and this TMDB id.
    fn movie_in_library(&self, tmdb_id: i64) -> Result<bool>;
    /// A series with this TMDB or TVDB id: `None` if we have none, else the episodes with a live
    /// file per season.
    fn series_seasons(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<Vec<SeasonHave>>>;
    /// Like [`AvailabilityRepo::movie_in_library`], in 4K: a file in HD does not answer a request
    /// for 4K.
    fn movie_in_4k(&self, tmdb_id: i64) -> Result<bool> {
        self.movie_in_library(tmdb_id)
    }
    /// Like [`AvailabilityRepo::series_seasons`], counting only episodes with a 4K file.
    fn series_seasons_4k(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<Vec<SeasonHave>>> {
        self.series_seasons(tmdb_id, tvdb_id)
    }
    /// Like [`AvailabilityRepo::movie_in_library`], but a file in 4K does not count: with a 4K server
    /// HD is a version of its own. A file whose picture is not known yet counts unless `read` is asked for.
    fn movie_in_hd(&self, tmdb_id: i64, _read: bool) -> Result<bool> {
        self.movie_in_library(tmdb_id)
    }
    /// Like [`AvailabilityRepo::series_seasons`], without the episodes that are only here in 4K.
    fn series_seasons_hd(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
        _read: bool,
    ) -> Result<Option<Vec<SeasonHave>>> {
        self.series_seasons(tmdb_id, tvdb_id)
    }
    /// The library item (movie or series) with this TMDB id, for the "open it" link of a tile.
    fn library_item(&self, _kind: RequestKind, _tmdb_id: i64) -> Result<Option<Id>> {
        Ok(None)
    }
    /// Every library item with this TMDB id, the one of [`AvailabilityRepo::library_item`] first: a title can be in
    /// several libraries, and not everybody may open the first.
    fn library_items(&self, kind: RequestKind, tmdb_id: i64) -> Result<Vec<Id>> {
        Ok(self.library_item(kind, tmdb_id)?.into_iter().collect())
    }
}

/// `yyyy-mm-dd` as TMDB writes it, or `None` for an empty or odd value (a TMDB date is never
/// trusted to be well-formed).
pub fn iso_date(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let ok = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    (ok && (1..=12).contains(&month) && (1..=31).contains(&day) && &s[..4] > "1800")
        .then(|| s.to_owned())
}

/// A title from TMDB that may not be in the library.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverCard {
    pub kind: RequestKind,
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub poster: Option<String>,
    pub overview: Option<String>,
    pub rating: Option<f64>,
    /// `yyyy-mm-dd` (movie release date, show first air date); may lie in the future.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonInfo {
    pub number: u32,
    /// Aired episodes (the running season counts up to the last aired one).
    pub episodes: u32,
    /// Every episode TMDB lists for the season (aired or not).
    pub total: u32,
    /// `yyyy-mm-dd` the season starts (TMDB season `air_date`), when TMDB knows it.
    pub air_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleDetail {
    pub card: DiscoverCard,
    pub tvdb_id: Option<i64>,
    pub seasons: Vec<SeasonInfo>,
    /// Season 0 as TMDB lists it (`seasons` leaves it out); only `seasonStatus` reads it.
    #[serde(skip)]
    pub specials: Option<SeasonInfo>,
    /// TMDB marks it as anime (keyword or Japanese animation). Not shown to clients.
    #[serde(skip)]
    pub anime: bool,
    /// What the override rules look at. Not shown to clients.
    #[serde(skip)]
    pub facts: TitleFacts,
    /// What the page of the title shows beyond the card; what TMDB does not say is left out.
    #[serde(flatten)]
    pub page: TitlePage,
}

/// The page of a title: the wide picture, the facts under its name and who is in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TitlePage {
    /// TMDB path of the wide picture (`GET /discover/poster?path=&size=wide`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub genres: Vec<String>,
    /// Age rating (German first, then US).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certification: Option<String>,
    /// Directors first, then the cast in TMDB's order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<TitlePerson>,
    /// Trailers on the net, the best one first, as in the detail of an item.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remote_trailers: Vec<crate::NetTrailer>,
}

/// Somebody who made or plays in a title from outside the library. The same words as in
/// `GET /items/{id}/people`, but `id` is TMDB's (`GET /discover/person/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TitlePerson {
    pub id: i64,
    pub name: String,
    /// `director` or `actor`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// TMDB path of the photo (`GET /discover/poster?path=&size=person`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// TMDB facts about a title that decide which override rule applies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleFacts {
    /// Age rating (German first, then US); `None` when TMDB names none.
    pub rating: Option<String>,
    pub genres: Vec<i64>,
    /// Original language code (`ja`).
    pub language: Option<String>,
    pub keywords: Vec<i64>,
}

/// The Seerr account of an engine user on one external Seerr server (`server_url_hash` = hash of
/// its base URL). One account per server and user.
pub trait SeerrUserRepo: Send + Sync {
    fn get(&self, user: Id, server_url_hash: &str) -> Result<Option<i64>>;
    /// Stores the mapping; a Seerr account already mapped to another engine user is `Invalid`.
    fn set(&self, user: Id, server_url_hash: &str, seerr_user_id: i64, now: i64) -> Result<()>;
    fn delete(&self, user: Id, server_url_hash: &str) -> Result<()>;
}
