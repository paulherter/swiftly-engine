//! Read models, library/user/device rows and the query types of the repositories.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::enums::{Confidence, FileKind, ItemKind, Provider};
use crate::meta::SeriesStatus;
use crate::scan::ScanState;
use crate::upsert::Numbers;
use swiftly_proto::Id;

/// One page of a listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    /// Total matching rows, when the caller asked for it.
    pub total: Option<u64>,
    pub start: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortField {
    SortName,
    DateCreated,
    /// A series: when its newest episode that is there came, an artist: the newest song; anything else
    /// as `DateCreated`.
    DateLastContentAdded,
    PremiereDate,
    CommunityRating,
    Runtime,
    PlayCount,
    DatePlayed,
    /// When the person watched it last; a series: any of its episodes.
    DateSeen,
    /// When the person marked it a favourite (newest first = "recently liked").
    DateFavorited,
    /// Tracks: disc, then track number; episodes: season, then episode number; seasons: their
    /// number (other kinds: 0).
    TrackNumber,
    /// Production year (not the premiere date).
    Year,
    CriticRating,
    /// By the age the rating stands for.
    OfficialRating,
    /// The name of the series an episode or season belongs to; other kinds have none.
    SeriesName,
    /// The name of the album a track belongs to.
    Album,
    /// The name of the artist a track or album belongs to.
    Artist,
    /// The first studio, A to Z.
    Studio,
    /// Watched last when ascending.
    Played,
    /// Favourites last when ascending.
    Favorite,
    /// Folders ([`ItemKind::is_folder`]) last when ascending.
    Folder,
    /// A random order that stays the same for one seed, so its pages neither repeat nor miss a row.
    Shuffle(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SortOrder {
    Ascending,
    Descending,
}

/// Which rows a user may see, as a query filter (additive M0c). `Default` = everything.
/// Build it with `Policy::visibility`; `Policy::can_see` is the single-row version of the same rule.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Visibility {
    /// Only these libraries; `None` = all. An empty list sees nothing.
    pub libraries: Option<Vec<Id>>,
    /// Never these, whatever `libraries` says: shelves the server does not show to anybody
    /// (books and photos). Not a right of the person, so `Policy::visibility` leaves it empty.
    pub hidden_libraries: Vec<Id>,
    /// Highest minimum age; `None` = no limit. With a limit, an item without a known rating is
    /// hidden, unless `unrated_by_list`.
    pub max_age: Option<u8>,
    /// The age limit judges known ratings only; `block_unrated` alone hides the rest.
    pub unrated_by_list: bool,
    /// Kinds whose items are hidden when their rating is missing or unreadable (Jellyfin's
    /// `BlockUnratedItems`). Independent of `max_age`.
    pub block_unrated: Vec<ItemKind>,
    /// Lower-case tags; an item (or its season or series) carrying one is hidden.
    pub blocked_tags: Vec<String>,
    /// Lower-case tags; when not empty, only items carrying one of them are visible.
    pub allowed_tags: Vec<String>,
}

/// A listing query (`GET /Items` and the web UI's lists). The SQL lives in `engine-db::query`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemQuery {
    pub library: Option<Id>,
    pub parent: Option<Id>,
    pub kinds: Vec<ItemKind>,
    /// With `parent`: all descendants instead of the direct children.
    pub recursive: bool,
    /// At most [`ItemQuery::MAX_ASKED`], or [`ItemQuery::MAX_IDS`] with `own_ids`.
    pub ids: Vec<Id>,
    /// The server worked out `ids` itself (the hits of a search, the titles of a collection):
    /// there may be more of them than an app may name. Never set for ids out of a request.
    pub own_ids: bool,
    /// Search-as-you-type, case-insensitive (ARCHITECTURE.md 2.2): fewer than 3 characters
    /// match as a PREFIX of `sort_title`; 3 or more match as a substring of `title` or
    /// `original_title`.
    pub search: Option<String>,
    pub genres: Vec<String>,
    /// Studio names (any of them; exact value match like `genres`).
    pub studios: Vec<String>,
    /// Items credited to any of these people.
    pub person_ids: Vec<Id>,
    pub years: Vec<i32>,
    pub is_played: Option<bool>,
    pub is_favorite: Option<bool>,
    pub is_resumable: Option<bool>,
    pub sort: Vec<(SortField, SortOrder)>,
    pub start: u32,
    /// At most 1000.
    pub limit: u32,
    /// Whose user data the played/favorite/resumable filters read.
    pub user: Option<Id>,
    /// What the asking user may see; applied inside the query so `total` and pages are right.
    /// `by_id` and `ids` are not filtered by it at the database level (the caller checks `can_see`).
    pub visibility: Visibility,
    /// The finer filters of `/Items`.
    pub filter: ItemFilter,
    /// Leave out items marked missing, in the page and in `total` alike. The scanner and the
    /// metadata jobs need them (to revive an item), so the default is off.
    pub hide_missing: bool,
    /// The caller does not read `total`: the store skips the count and answers the page length.
    pub skip_total: bool,
    /// The caller shows no pictures: none are read or looked for on the disk.
    pub no_pictures: bool,
    /// The caller does not show what was seen or liked: it is not read for the page.
    pub no_user_data: bool,
    /// The caller does not read the files of the rows: they are left empty. Only then a page may have
    /// up to [`ItemQuery::MAX_BARE`] rows.
    pub no_files: bool,
}

/// The finer filters of a listing; `Default` filters nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemFilter {
    /// Kinds that are left out (on top of `ItemQuery::kinds`).
    pub exclude_kinds: Vec<ItemKind>,
    pub exclude_ids: Vec<Id>,
    /// Known at one of these providers under this number (TMDB 603).
    pub provider_ids: Vec<(Provider, String)>,
    /// Only these stored items: the members of a collection, the credits of a person. The engine fills it with ids it
    /// read itself, so unlike `ItemQuery::ids` it has no upper limit; an empty list finds nothing.
    pub among: Option<Vec<Id>>,
    /// Each group: somewhere below at least one of these (the tracks of two artists).
    pub below: Vec<Vec<Id>>,
    /// The sort name starts with this. All three name filters compare with [`fold_name`].
    pub name_starts_with: Option<String>,
    /// The sort name is this or comes after it.
    pub name_from: Option<String>,
    /// The sort name comes before this.
    pub name_before: Option<String>,
    /// The season of an episode, the disc of a track.
    pub parent_number: Option<u32>,
    /// The number of an episode, season or track.
    pub number: Option<u32>,
    /// Any of these tags, whatever their case.
    pub tags: Vec<String>,
    pub official_ratings: Vec<String>,
    pub has_official_rating: Option<bool>,
    pub min_community_rating: Option<f64>,
    pub min_critic_rating: Option<f64>,
    /// Unix ms, both ends included; an item without a premiere date is in no such list.
    pub premiere_from: Option<i64>,
    pub premiere_to: Option<i64>,
    /// A subtitle stream inside a file. Subtitle files next to the video are read from the folder
    /// when a title is opened and are not in the database, so they do not count here.
    pub has_subtitles: Option<bool>,
    pub resolutions: Vec<Resolution>,
    /// Codes in small letters, every spelling (`de`, `deu`, `ger`): a sound track inside a file in any of them.
    pub audio: Vec<String>,
    /// For rows that say watched and still hold a place: played at this time (Unix ms) or later the title counts as
    /// begun, before it as watched (`UserItemData::one_state`). `None`: `is_resumable` takes any place, `is_played`
    /// only the mark.
    pub watched_again_since: Option<i64>,
    /// The person's favourites and what they rated at least [`LIKED_RATING`].
    pub is_liked: Option<bool>,
    /// Series in one of these states; anything else is left out.
    pub series_status: Vec<SeriesStatus>,
    /// A title inside a collection is listed as that collection, once. Only collections that
    /// somebody made or brought along count; the ones made from TMDB on their own do not hide
    /// a film.
    pub fold_collections: bool,
}

/// A picture size as Jellyfin names it; see [`Resolution::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Sd,
    Hd,
    Uhd,
}

impl Resolution {
    /// Jellyfin's limits: 4K from 3800 wide or 2100 high, HD from 1200 wide.
    pub fn of(width: u32, height: u32) -> Resolution {
        if width >= 3800 || height >= 2100 {
            Resolution::Uhd
        } else if width >= 1200 {
            Resolution::Hd
        } else {
            Resolution::Sd
        }
    }
}

/// How many titles of one kind are here in which size. A title counts once, with its best file; one whose size nobody has
/// read yet counts nowhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SizeCounts {
    pub uhd: u64,
    pub p1080: u64,
    pub p720: u64,
    pub sd: u64,
}

/// From this rating (0 to 10) on Jellyfin calls a title liked.
pub const LIKED_RATING: f64 = 6.5;

/// A name as the letter bar compares it: lower case without accents, so "Ärger" is under A.
pub fn fold_name(s: &str) -> String {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    // Most names are plain, and a search folds every one of them.
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Where a row stands in the random order of `seed` ([`SortField::Shuffle`]).
pub fn shuffle_key(row: u64, seed: u64) -> i64 {
    // splitmix64: neighbours end up far apart.
    let mut z = row
        .wrapping_add(seed)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(seed);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 1) as i64
}

/// What [`crate::ItemRepo::distinct`] collects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distinct {
    /// Production years.
    Year,
    /// Tags, as stored.
    Tag,
}

impl ItemQuery {
    /// How many rows one page may have.
    #[must_use]
    pub fn most(&self) -> u32 {
        if self.no_files {
            Self::MAX_BARE
        } else {
            Self::MAX_LIMIT
        }
    }

    /// How many `ids` this query may have.
    #[must_use]
    pub fn ids_allowed(&self) -> usize {
        if self.own_ids {
            Self::MAX_IDS
        } else {
            Self::MAX_ASKED
        }
    }

    pub const MAX_LIMIT: u32 = 1000;
    /// The same for rows without their files (a whole list, read once).
    pub const MAX_BARE: u32 = 100_000;
    /// The most `ids` an app may name in one query.
    pub const MAX_ASKED: usize = 500;
    /// The most `ids` of one query with `own_ids`.
    pub const MAX_IDS: usize = 10_000;

    /// The order of the answer: the caller's `sort`, else the natural order of what is listed.
    /// Episodes and seasons come in season, episode number, then premiere date, then name; the
    /// children of a parent (tracks of an album, episodes of a season) in their own numbering;
    /// everything else by name. One place, so no list route falls back to the title by accident.
    pub fn effective_sort(&self) -> Vec<(SortField, SortOrder)> {
        use SortField::{PremiereDate, SortName, TrackNumber};
        let asc = SortOrder::Ascending;
        if !self.sort.is_empty() {
            return self.sort.clone();
        }
        // The favourites list reads newest favourite first.
        if self.is_favorite == Some(true) && self.user.is_some() {
            return vec![
                (SortField::DateFavorited, SortOrder::Descending),
                (SortName, asc),
            ];
        }
        let tv = |k: &ItemKind| matches!(k, ItemKind::Episode | ItemKind::Season);
        if !self.kinds.is_empty() && self.kinds.iter().all(tv) {
            vec![(TrackNumber, asc), (PremiereDate, asc), (SortName, asc)]
        } else if self.parent.is_some()
            && self
                .kinds
                .iter()
                .all(|k| matches!(k, ItemKind::Track | ItemKind::Episode | ItemKind::Season))
        {
            vec![(TrackNumber, asc), (SortName, asc)]
        } else {
            vec![(SortName, asc)]
        }
    }
}

impl Default for ItemQuery {
    fn default() -> Self {
        ItemQuery {
            library: None,
            parent: None,
            kinds: Vec::new(),
            recursive: false,
            ids: Vec::new(),
            own_ids: false,
            search: None,
            genres: Vec::new(),
            studios: Vec::new(),
            person_ids: Vec::new(),
            years: Vec::new(),
            is_played: None,
            is_favorite: None,
            is_resumable: None,
            sort: Vec::new(),
            start: 0,
            limit: 100,
            user: None,
            visibility: Visibility::default(),
            filter: ItemFilter::default(),
            hide_missing: false,
            skip_total: false,
            no_pictures: false,
            no_user_data: false,
            no_files: false,
        }
    }
}

/// A stored directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirRow {
    pub id: Id,
    pub library: Id,
    /// Absolute path.
    pub path: PathBuf,
    pub parent_id: Option<Id>,
    pub fingerprint: i64,
    pub mtime_ns: i64,
    pub num_subdirs: u32,
    pub seen_at: i64,
    pub missing_since: Option<i64>,
    pub unreadable_since: Option<i64>,
}

/// A stored file. Full path = dir path + `/` + `name`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    pub id: Id,
    pub dir_id: Id,
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub kind: FileKind,
    /// The only file-to-item link.
    pub item_id: Option<Id>,
    pub part_no: Option<u32>,
    pub version_label: Option<String>,
    pub probe_tier: u8,
    pub missing_since: Option<i64>,
    pub unreadable_since: Option<i64>,
    pub inode: Option<u64>,
}

/// A stored item with its files.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemRow {
    pub id: Id,
    pub library_id: Id,
    pub kind: ItemKind,
    pub parent_id: Option<Id>,
    pub logical_key: String,
    pub content_key: String,
    pub title: String,
    pub original_title: Option<String>,
    pub sort_title: String,
    pub year: Option<i32>,
    pub premiere_at: Option<i64>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime_ms: Option<i64>,
    pub official_rating: Option<String>,
    pub community_rating: Option<f64>,
    pub critic_rating: Option<i32>,
    pub confidence: Confidence,
    pub locked_fields: Vec<String>,
    pub numbers: Option<Numbers>,
    pub provider_ids: Vec<(Provider, String)>,
    pub added_at: i64,
    pub modified_at: i64,
    pub metadata_at: Option<i64>,
    pub missing_since: Option<i64>,
    pub files: Vec<FileRow>,
    /// Sync revision from the global monotonic sequence. Assigned by the store only, never an
    /// upsert field.
    pub rev: u64,
}

/// A rescan candidate for the logical-key step of the matching rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub id: Id,
    /// At least one file of the item OR of any of its descendants (series -> seasons -> episodes,
    /// album -> tracks) is not marked missing. The name is kept for compatibility.
    pub has_live_file: bool,
}

/// Counters of a container item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildCounts {
    pub children: u32,
    pub recursive: u32,
    /// Local trailers of a movie or series (extras of type trailer).
    pub trailers: u32,
    /// Other extras of a movie or series (featurettes, behind the scenes ...).
    pub features: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LibraryKind {
    Movies,
    Shows,
    Music,
    Videos,
    /// "Photos and home videos" (Jellyfin `homevideos`): folders are albums, images are photos.
    Photos,
    /// Books and audiobooks: a folder is a book, loose files in the root are one book each.
    Books,
    /// Movies and shows side by side (decided per folder), like a Jellyfin mixed library.
    Mixed,
}

impl LibraryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            LibraryKind::Movies => "movies",
            LibraryKind::Shows => "shows",
            LibraryKind::Music => "music",
            LibraryKind::Videos => "videos",
            LibraryKind::Photos => "photos",
            LibraryKind::Books => "books",
            LibraryKind::Mixed => "mixed",
        }
    }

    /// The kind a library or folder name says ("Filme", "Serien"); `None` when it says nothing.
    pub fn from_name(name: &str) -> Option<LibraryKind> {
        let n = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
        // Books first: "Audiobooks" and "Hörbücher" must not fall into music ("audio").
        if has(&[
            "book",
            "buch",
            "bücher",
            "buecher",
            "hörbuch",
            "hoerbuch",
            "audiobook",
            "ebook",
            "e-book",
            "livres",
            "libros",
        ]) {
            Some(LibraryKind::Books)
        } else if has(&["serie", "show", "tv", "anime"]) {
            Some(LibraryKind::Shows)
        } else if has(&["music", "musik", "audio", "album"]) {
            Some(LibraryKind::Music)
        } else if has(&["movie", "film", "kino"]) {
            Some(LibraryKind::Movies)
        } else {
            None
        }
    }
}

/// The switches of one library (library sheet, Jellyfin `LibraryOptions`). Every field has a
/// default that works, so an empty record means "nothing configured". Stored as JSON; a key that
/// is missing reads as its default, an unknown key is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryOptions {
    /// Read `.nfo` files next to the media (default on).
    pub nfo_read: bool,
    /// Write an `.nfo` after a hand edit (default off, as in Jellyfin).
    pub nfo_write: bool,
    /// Make one picture per chapter (default on).
    pub chapter_images: bool,
    /// Make trickplay sheets (default on).
    pub trickplay: bool,
    /// Find intros and credits (default on).
    pub intro_detection: bool,
    /// Watch the folders and read changes within seconds (default on). Off: only the scheduled
    /// scans and a manual scan pick up changes.
    pub watch: bool,
}

impl Default for LibraryOptions {
    fn default() -> Self {
        LibraryOptions {
            nfo_read: true,
            nfo_write: false,
            chapter_images: true,
            trickplay: true,
            intro_detection: true,
            watch: true,
        }
    }
}

/// A library. `roots` are absolute and never overlap each other.
#[derive(Debug, Clone, PartialEq)]
pub struct Library {
    pub id: Id,
    pub name: String,
    pub kind: LibraryKind,
    pub roots: Vec<PathBuf>,
    pub language: Option<String>,
    pub country: Option<String>,
    pub scan_rule_version: u32,
    pub music_enabled: bool,
    /// A person chose the type (wizard step 2). The boot sniffer retypes only guessed
    /// libraries, never these.
    pub kind_chosen: bool,
    pub created_at: i64,
    pub last_scan_at: Option<i64>,
    pub state: ScanState,
    pub options: LibraryOptions,
    /// Sync revision (see `ItemRow::rev`).
    pub rev: u64,
}

/// Input of `LibraryRepo::create`.
#[derive(Debug, Clone, PartialEq)]
pub struct NewLibrary {
    pub name: String,
    pub kind: LibraryKind,
    pub roots: Vec<PathBuf>,
    pub language: Option<String>,
    pub country: Option<String>,
    pub music_enabled: bool,
    pub now: i64,
}

/// What a user may do (`user.policy`, JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub is_administrator: bool,
    pub is_disabled: bool,
    pub is_hidden: bool,
    pub enable_all_folders: bool,
    pub enabled_folders: Vec<Id>,
    pub enable_remote_access: bool,
    pub enable_media_playback: bool,
    pub enable_transcoding: bool,
    pub enable_content_downloading: bool,
    /// Highest official rating the user may see (for example `PG-13` or `FSK 12`); `None` = no
    /// limit. Compared through `rating_age`.
    #[serde(default)]
    pub parental_rating: Option<String>,
    /// Kinds of items hidden while they have no (readable) rating (Jellyfin `BlockUnratedItems`).
    /// Empty = nothing blocked.
    #[serde(default)]
    pub block_unrated_items: Vec<UnratedItem>,
    /// `block_unrated_items` alone decides about unrated titles, as in Jellyfin (set by the
    /// import and by an admin who edits that list). Off = an age limit hides every unrated title.
    #[serde(default)]
    pub unrated_by_list: bool,
    /// Streaming cap in bit/s for clients outside the LAN; 0 = none (then the server default
    /// `playback.remote_bitrate_limit` applies). Jellyfin `RemoteClientBitrateLimit`.
    #[serde(default)]
    pub remote_client_bitrate_limit: u32,
    /// Jellyfin `EnableContentDeletion`: may delete items (and their files) through the API.
    #[serde(default)]
    pub enable_content_deletion: bool,
    /// Jellyfin `EnableContentDeletionFromFolders`: libraries whose items this user may delete
    /// even without `enable_content_deletion`.
    #[serde(default)]
    pub enable_content_deletion_from_folders: Vec<Id>,
    /// Jellyfin `EnableLiveTvManagement`: may schedule and cancel recordings and make series rules
    /// (an administrator always may).
    #[serde(default)]
    pub enable_live_tv_management: bool,
    /// Jellyfin `EnableLiveTvAccess`: may watch Live TV (channels, guide, recordings). An
    /// administrator always may.
    #[serde(default = "default_true")]
    pub enable_live_tv_access: bool,
    /// Most signed-in devices at once; 0 = no limit. Jellyfin `MaxActiveSessions`.
    #[serde(default)]
    pub max_active_sessions: u32,
    /// Wrong passwords in a row before the account is locked for 15 minutes; `-1` = never lock
    /// by count (the per-address throttle still applies). Jellyfin `LoginAttemptsBeforeLockout`.
    #[serde(default = "default_no_lockout")]
    pub login_attempts_before_lockout: i32,
    /// Items with one of these tags (own, season's or series') are hidden. Compared lower-case.
    #[serde(default)]
    pub blocked_tags: Vec<String>,
    /// With entries: only items with one of these tags are visible (Jellyfin `AllowedTags`).
    #[serde(default)]
    pub allowed_tags: Vec<String>,
    /// Hours of the week in which the user may sign in and play; none = always.
    #[serde(default)]
    pub access_schedules: Vec<AccessSchedule>,
    #[serde(default = "default_true")]
    pub enable_all_devices: bool,
    /// With `enable_all_devices` off: the device ids that may sign in (compared case-insensitive).
    #[serde(default)]
    pub enabled_devices: Vec<String>,
    /// Jellyfin `SyncPlayAccess`: watch together (create and join, join only, or none).
    #[serde(default)]
    pub sync_play_access: SyncPlayAccess,
}

/// Jellyfin's `SyncPlayUserAccessType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SyncPlayAccess {
    #[default]
    CreateAndJoinGroups,
    JoinGroups,
    None,
}

impl SyncPlayAccess {
    pub fn name(self) -> &'static str {
        match self {
            SyncPlayAccess::CreateAndJoinGroups => "CreateAndJoinGroups",
            SyncPlayAccess::JoinGroups => "JoinGroups",
            SyncPlayAccess::None => "None",
        }
    }

    pub fn from_name(name: &str) -> Option<SyncPlayAccess> {
        [
            SyncPlayAccess::CreateAndJoinGroups,
            SyncPlayAccess::JoinGroups,
            SyncPlayAccess::None,
        ]
        .into_iter()
        .find(|a| a.name().eq_ignore_ascii_case(name.trim()))
    }
}

fn default_no_lockout() -> i32 {
    -1
}

fn default_true() -> bool {
    true
}

/// Jellyfin's `DynamicDayOfWeek`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScheduleDay {
    Sunday,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Everyday,
    Weekday,
    Weekend,
}

impl ScheduleDay {
    pub fn name(self) -> &'static str {
        match self {
            ScheduleDay::Sunday => "Sunday",
            ScheduleDay::Monday => "Monday",
            ScheduleDay::Tuesday => "Tuesday",
            ScheduleDay::Wednesday => "Wednesday",
            ScheduleDay::Thursday => "Thursday",
            ScheduleDay::Friday => "Friday",
            ScheduleDay::Saturday => "Saturday",
            ScheduleDay::Everyday => "Everyday",
            ScheduleDay::Weekday => "Weekday",
            ScheduleDay::Weekend => "Weekend",
        }
    }

    pub fn from_name(name: &str) -> Option<ScheduleDay> {
        use ScheduleDay::*;
        [
            Sunday, Monday, Tuesday, Wednesday, Thursday, Friday, Saturday, Everyday, Weekday,
            Weekend,
        ]
        .into_iter()
        .find(|d| d.name().eq_ignore_ascii_case(name.trim()))
    }

    /// Does this entry cover `weekday` (0 = Sunday ... 6 = Saturday)?
    pub fn covers(self, weekday: u32) -> bool {
        match self {
            ScheduleDay::Sunday => weekday == 0,
            ScheduleDay::Monday => weekday == 1,
            ScheduleDay::Tuesday => weekday == 2,
            ScheduleDay::Wednesday => weekday == 3,
            ScheduleDay::Thursday => weekday == 4,
            ScheduleDay::Friday => weekday == 5,
            ScheduleDay::Saturday => weekday == 6,
            ScheduleDay::Everyday => true,
            ScheduleDay::Weekday => (1..=5).contains(&weekday),
            ScheduleDay::Weekend => weekday == 0 || weekday == 6,
        }
    }
}

/// One allowed time window (Jellyfin `AccessSchedule`); both ends in minutes since midnight and
/// inclusive, like Jellyfin's `StartHour`/`EndHour` (hours as a fraction).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessSchedule {
    pub day_of_week: ScheduleDay,
    pub start_minute: u32,
    pub end_minute: u32,
}

/// Jellyfin's `UnratedItem`: the groups an admin can block while unrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UnratedItem {
    Movie,
    Trailer,
    Series,
    Music,
    Book,
    LiveTvChannel,
    LiveTvProgram,
    ChannelContent,
    Other,
}

impl UnratedItem {
    pub const ALL: [UnratedItem; 9] = [
        UnratedItem::Movie,
        UnratedItem::Trailer,
        UnratedItem::Series,
        UnratedItem::Music,
        UnratedItem::Book,
        UnratedItem::LiveTvChannel,
        UnratedItem::LiveTvProgram,
        UnratedItem::ChannelContent,
        UnratedItem::Other,
    ];

    /// The Jellyfin name (`Movie`, `LiveTvChannel`, ...).
    pub fn name(self) -> &'static str {
        match self {
            UnratedItem::Movie => "Movie",
            UnratedItem::Trailer => "Trailer",
            UnratedItem::Series => "Series",
            UnratedItem::Music => "Music",
            UnratedItem::Book => "Book",
            UnratedItem::LiveTvChannel => "LiveTvChannel",
            UnratedItem::LiveTvProgram => "LiveTvProgram",
            UnratedItem::ChannelContent => "ChannelContent",
            UnratedItem::Other => "Other",
        }
    }

    pub fn from_name(name: &str) -> Option<UnratedItem> {
        UnratedItem::ALL
            .into_iter()
            .find(|u| u.name().eq_ignore_ascii_case(name))
    }

    /// The item kinds of this group, as Jellyfin sorts them (`BaseItem.GetBlockUnratedType` and its
    /// overrides, the same from 10.7 to 12.4). A music video, a trailer in a library of its own and a
    /// home video are all a `Video` here, so each of their groups hides it.
    pub fn kinds(self) -> &'static [ItemKind] {
        match self {
            UnratedItem::Movie => &[ItemKind::Movie, ItemKind::Collection, ItemKind::Video],
            UnratedItem::Series => &[ItemKind::Series, ItemKind::Season, ItemKind::Episode],
            UnratedItem::Music => &[
                ItemKind::Artist,
                ItemKind::Album,
                ItemKind::Track,
                ItemKind::Video,
            ],
            UnratedItem::Book => &[ItemKind::Book, ItemKind::AudioBook],
            UnratedItem::Trailer => &[ItemKind::Extra, ItemKind::Video],
            UnratedItem::Other => &[
                ItemKind::Video,
                ItemKind::Photo,
                ItemKind::PhotoAlbum,
                ItemKind::Collection,
            ],
            UnratedItem::LiveTvChannel
            | UnratedItem::LiveTvProgram
            | UnratedItem::ChannelContent => &[],
        }
    }
}

impl Default for Policy {
    fn default() -> Self {
        Policy {
            is_administrator: false,
            is_disabled: false,
            is_hidden: false,
            enable_all_folders: true,
            enabled_folders: Vec::new(),
            enable_remote_access: true,
            enable_media_playback: true,
            enable_transcoding: true,
            enable_content_downloading: true,
            parental_rating: None,
            block_unrated_items: Vec::new(),
            unrated_by_list: false,
            remote_client_bitrate_limit: 0,
            enable_content_deletion: false,
            enable_content_deletion_from_folders: Vec::new(),
            enable_live_tv_management: false,
            enable_live_tv_access: true,
            max_active_sessions: 0,
            login_attempts_before_lockout: -1,
            blocked_tags: Vec::new(),
            allowed_tags: Vec::new(),
            access_schedules: Vec::new(),
            enable_all_devices: true,
            enabled_devices: Vec::new(),
            sync_play_access: SyncPlayAccess::default(),
        }
    }
}

/// Setting that names the user whose password still comes from `SWIFTLY_ADMIN_PASSWORD(_FILE)`
/// (value: the user id as text). An import that finds this user by name gives them their own
/// password from the old server; any deliberate password change clears it.
pub const BOOTSTRAP_PASSWORD_USER: &str = "auth.bootstrap_password_user";

/// `User::auth_provider` of somebody who came from another server without a password that works here.
pub const MOVED: &str = "moved";
/// The device the engine names when it asks the old server about a password. A sign-in from it is never asked on: the
/// old address may lead to this very server by now.
pub const ASKS_OLD_SERVER: &str = "swiftly-engine-move";
/// `User::auth_provider` of somebody without a password who got an invite link.
pub const INVITED: &str = "invited";

/// A user. `password_hash` is `None` for external sign-in providers.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: Id,
    pub name: String,
    pub password_hash: Option<String>,
    pub auth_provider: String,
    pub pin_hash: Option<String>,
    pub policy: Policy,
    pub config: serde_json::Value,
    pub created_at: i64,
    pub last_login_at: Option<i64>,
    pub failed_logins: u32,
    pub locked_until: Option<i64>,
}

impl User {
    /// An account that waits for its first password and signs in nowhere until then, not even at home:
    /// one from a directory (LDAP or single sign-on, both removed), one from another server
    /// ([`MOVED`]), one with an invite link ([`INVITED`]), and any administrator. An invite link, an administrator, `admin reset-password` or
    /// somebody with a session of it sets that password. Every other account without a password was
    /// made that way on purpose: it is open at home, with an empty password field.
    pub fn password_missing(&self) -> bool {
        self.password_hash.is_none()
            && (self.auth_provider != "local" || self.policy.is_administrator)
    }

    /// An account without a password that is open at home.
    pub fn open_at_home(&self) -> bool {
        self.password_hash.is_none() && !self.password_missing() && !self.policy.is_disabled
    }

    /// Whether they may use the server from outside the home network. Never without a password.
    pub fn may_be_away(&self) -> bool {
        self.policy.enable_remote_access && self.password_hash.is_some()
    }

    /// Whether a sign-in needs a password (what the pickers of the apps are told).
    pub fn asks_password(&self) -> bool {
        self.password_hash.is_some() || self.password_missing()
    }
}

/// What a new person starts with, in Jellyfin's words: the sound and the subtitles chosen once count for the
/// next title too, as in Jellyfin itself. Somebody who was here before has no such key and stays without.
pub fn start_config() -> serde_json::Value {
    serde_json::json!({"RememberAudioSelections": true, "RememberSubtitleSelections": true})
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewUser {
    pub name: String,
    pub password_hash: Option<String>,
    pub policy: Policy,
    pub now: i64,
}

/// A signed-in device. One row per `(user, device_id)`; a new login replaces it (token rotation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: Id,
    pub user_id: Id,
    pub device_id: String,
    pub name: String,
    pub app: String,
    pub app_version: String,
    /// blake3 of the token (hex); the token itself is never stored.
    pub token_hash: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub last_ip: Option<String>,
    /// The login used the PIN (easy password). Such a device can never approve Quick Connect.
    pub pin_login: bool,
}

/// A watched title that was started again can be resumed for this long. Older places in watched titles come from an
/// import or a click and would only fill the row.
pub const WATCHED_AGAIN_MS: i64 = 60 * 24 * 3600 * 1000;

/// Watched state of one user for one `content_key` (no link to an item row: it survives a
/// library purge, a re-created library and a move).
#[derive(Debug, Clone, PartialEq)]
pub struct UserItemData {
    pub user_id: Id,
    pub content_key: String,
    pub played: bool,
    pub play_count: u32,
    pub position_ms: i64,
    /// The version (file id) the place was reached in, only when its length is not the title's.
    pub position_file: Option<Id>,
    pub is_favorite: bool,
    /// Set when `is_favorite` turns on, cleared when it turns off; a play never moves it.
    pub favorited_at: Option<i64>,
    pub rating: Option<f64>,
    pub last_played_at: Option<i64>,
    pub updated_at: i64,
}

impl UserItemData {
    pub fn new(user_id: Id, content_key: impl Into<String>, now: i64) -> Self {
        UserItemData {
            user_id,
            content_key: content_key.into(),
            played: false,
            play_count: 0,
            position_ms: 0,
            position_file: None,
            is_favorite: false,
            favorited_at: None,
            rating: None,
            last_played_at: None,
            updated_at: now,
        }
    }

    /// The row as it counts for an item of this kind, see [`ItemKind::played_by_children`].
    #[must_use]
    pub fn for_kind(mut self, kind: ItemKind) -> Self {
        if kind.played_by_children() {
            self.played = false;
        }
        self
    }

    /// A video is watched or begun, never both. Where an older version or an import left both, begun counts when
    /// it was played at `again_since` (Unix ms) or later, else watched.
    #[must_use]
    pub fn one_state(mut self, kind: ItemKind, again_since: i64) -> Self {
        if kind.watched_or_begun() && self.played && self.position_ms > 0 {
            if self.last_played_at.unwrap_or(0) >= again_since {
                self.played = false;
            } else {
                self.position_ms = 0;
                self.position_file = None;
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageOwner {
    Item,
    Person,
    User,
}

/// A stored image reference (`image`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRow {
    pub id: Id,
    pub owner: ImageOwner,
    pub owner_id: Id,
    /// `primary`, `backdrop`, `logo`, `thumb`, `banner`, `disc`.
    pub kind: String,
    pub idx: u32,
    /// `local`, `tmdb`, `fanart`, `embedded`.
    pub source: String,
    pub path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub blurhash: Option<String>,
    pub dominant_rgb: Option<u32>,
    pub tag: String,
    pub fetched_at: i64,
}

/// A provider id of an item (`provider_ref`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRef {
    pub item_id: Id,
    pub provider: Provider,
    pub external_id: String,
    pub confidence: Option<f64>,
    pub fetched_at: i64,
}

/// One start or stop of a play session (`play_event`). Kept for good while the server's play
/// history switch is on (data for the yearly Replay); deleted with the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayEvent {
    pub id: Id,
    pub user_id: Id,
    pub item_id: Id,
    /// `start` or `stop`.
    pub kind: String,
    pub position_ms: i64,
    /// `DirectPlay`, `DirectStream`, `Transcode` or empty.
    pub method: String,
    pub client: String,
    pub device_name: String,
    pub at: i64,
    /// Play time actually watched, without pauses and seeks (stop rows; 0 on start rows).
    pub watched_ms: i64,
    /// Stop rows: played to the end by the engine's "played" rule. False means aborted.
    pub completed: bool,
    /// The item's title at that time (capped at 200 characters).
    pub title: String,
}

/// A stored API key. Only the hash of the key is kept (hex blake3), never the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKey {
    pub id: Id,
    pub name: String,
    pub key_hash: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}
