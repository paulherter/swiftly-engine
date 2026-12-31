//! Discover rows (Seerr's sliders): which rows exist and in what order (admin setting), what each
//! row shows (one cached, coalesced TMDB call), and the shared TMDB budget. Logic only; the
//! categories and their TMDB queries follow what Seerr's `/discover/*` routes ask TMDB.

use std::collections::{BTreeSet, VecDeque};

use engine_domain::Policy;
use serde_json::Value;

use super::*;

/// TMDB answers are fresh for this long. A row answers with an older copy too and is renewed behind
/// it; the others ask first and take the old copy when TMDB fails or the budget is used up.
pub(super) const RAW_CACHE_MS: i64 = 300_000;
/// TMDB dropped its limit of 40 calls in 10 seconds in 2019 and names about 40 a second as the upper
/// end today (<https://developer.themoviedb.org/docs/rate-limiting>). The whole server shares one key
/// and the library reads with it too, so this side stays well below. A 429 still counts: see
/// [`rest_after`].
const TMDB_BUDGET: usize = 150;
const TMDB_WINDOW_MS: i64 = 10_000;
/// Most rows an admin can configure, and titles each row shows.
pub const MAX_SLIDERS: usize = 30;
const ROW_ITEMS: usize = 20;
const MAX_PAGE: u32 = 500;
pub(super) const MAX_LOOKUPS: usize = 40;
const LOOKUP_DEADLINE: Duration = Duration::from_secs(8);
/// First pages that outlive the titles and ratings people look at in between.
const KEEP_FIRST: usize = 128;
/// Pages of TMDB kept in editions (see [`Edition`]), and editions of one list.
const EDITION_PAGES: usize = 600;
const EDITIONS_OF_A_LIST: usize = 3;
/// A page that lost titles (age limit, blocked, doubles) is filled up to this many, from at most
/// so many pages of TMDB, and only as long as the answer has not taken this long. While nothing at
/// all is left it reads on further.
const FULL_ENOUGH: usize = 10;
const PAGES_AT_ONCE: u32 = 3;
const PAGES_WHILE_EMPTY: u32 = 10;
const FILL_UNTIL: Duration = Duration::from_secs(3);

const SLIDERS_KEY: &str = "discover.sliders";
const HOME_KEY: &str = "discover.home";

/// Budget, calls in flight and counters of the TMDB side.
#[derive(Default)]
pub(super) struct TmdbState {
    calls: VecDeque<i64>,
    inflight: BTreeMap<String, Arc<tokio::sync::Mutex<()>>>,
    hits: u64,
    fetches: u64,
    stale: u64,
    /// key -> no new call before this time (Unix ms) after TMDB failed or said 429
    failed: BTreeMap<String, i64>,
    /// title -> its stored age rating is not read again before this time (see `age.rs`)
    pub(super) rated: BTreeMap<(&'static str, i64), i64>,
    /// Stored age ratings are being renewed right now.
    pub(super) renewing_ratings: bool,
    /// Rows that are being renewed behind an answer right now.
    renewing: BTreeSet<String>,
    /// The kept first pages of lists: they leave the cache last (see [`KEEP_FIRST`]).
    first_pages: BTreeSet<String>,
    /// The lists people are turning the pages of.
    editions: Vec<Edition>,
    /// (country, streaming service) -> does it stream anything there, and until when that counts
    pub(super) streams: BTreeMap<(String, i64), (i64, bool)>,
}

/// A list as it stood when its first page was read. The first page is renewed all the time, and a
/// title that moves over the edge of a page in between would be missing on both: whoever began with
/// one edition gets the pages after it from the same one.
#[derive(Debug)]
struct Edition {
    /// The name of its first page in the cache.
    list: String,
    /// When that page came (Unix ms); names the edition.
    id: i64,
    /// The last look at it, by the order of the looks.
    used: u64,
    /// page of TMDB -> its titles, and the page after it
    pages: BTreeMap<u32, Page>,
}

type Page = (Arc<Vec<Raw>>, Option<u32>);

impl TmdbState {
    fn edition(&mut self, list: &str, id: i64) -> Option<&mut Edition> {
        let next = self.editions.iter().map(|e| e.used).max().unwrap_or(0) + 1;
        let found = self
            .editions
            .iter_mut()
            .find(|e| e.id == id && e.list == list)?;
        found.used = next;
        Some(found)
    }

    fn keep_page(&mut self, list: &str, id: i64, page: u32, kept: Page) {
        if let Some(e) = self.edition(list, id) {
            e.pages.insert(page, kept);
        } else {
            let used = self.editions.iter().map(|e| e.used).max().unwrap_or(0) + 1;
            self.editions.push(Edition {
                list: list.to_owned(),
                id,
                used,
                pages: BTreeMap::from([(page, kept)]),
            });
        }
        // The one just used stays.
        let longest_ago = |all: &[Edition], of: Option<&str>| {
            all.iter()
                .enumerate()
                .filter(|(_, e)| of.is_none_or(|l| e.list == l))
                .min_by_key(|(_, e)| e.used)
                .map(|(i, _)| i)
        };
        if self.editions.iter().filter(|e| e.list == list).count() > EDITIONS_OF_A_LIST
            && let Some(i) = longest_ago(&self.editions, Some(list))
        {
            self.editions.swap_remove(i);
        }
        while self.editions.len() > 1
            && self.editions.iter().map(|e| e.pages.len()).sum::<usize>() > EDITION_PAGES
            && let Some(i) = longest_ago(&self.editions, None)
        {
            self.editions.swap_remove(i);
        }
    }
}

/// A question to TMDB whose answer is kept.
#[derive(Debug, Clone)]
pub(super) enum Call {
    /// Path and query, checked and sorted.
    Raw(String, Vec<(String, String)>),
    Trending,
    Popular(RequestKind),
    Upcoming(RequestKind),
}

impl Call {
    /// What the log calls it: never the query, it may hold what somebody searched for.
    fn label(&self) -> &str {
        match self {
            Call::Raw(path, _) => path,
            Call::Trending => "trending",
            Call::Popular(_) => "popular",
            Call::Upcoming(_) => "upcoming",
        }
    }

    /// Its name in the cache (there after the language).
    fn name(&self) -> String {
        match self {
            Call::Raw(path, query) => format!("{path}?{query:?}"),
            Call::Trending => "list trending".to_owned(),
            Call::Popular(k) => format!("list popular {}", k.as_str()),
            Call::Upcoming(k) => format!("list upcoming {}", k.as_str()),
        }
    }

    /// How long (ms) its answer is a fresh one. Which services there are hardly ever changes.
    fn fresh_ms(&self) -> i64 {
        match self {
            Call::Raw(path, _) if path.starts_with("watch/providers/") => 86_400_000,
            _ => RAW_CACHE_MS,
        }
    }

    /// What a page shows before anybody turns it.
    fn is_first_page(&self) -> bool {
        match self {
            Call::Raw(path, query) => {
                path.starts_with("watch/providers/")
                    || ((path.starts_with("discover/") || path.starts_with("trending/"))
                        && query.iter().all(|(k, v)| k != "page" || v == "1"))
            }
            _ => true,
        }
    }

    async fn ask(&self, source: &dyn DiscoverSource) -> std::result::Result<Kept, String> {
        match self {
            Call::Raw(path, query) => source.raw(path, query).await.map(Kept::Json),
            Call::Trending => source.trending().await.map(Kept::Cards),
            Call::Popular(k) => source.popular(*k).await.map(Kept::Cards),
            Call::Upcoming(k) => source.upcoming(*k).await.map(Kept::Cards),
        }
    }
}

/// An answer of TMDB as it is kept: the same for everybody, before any age limit or mark.
#[derive(Debug, Clone)]
pub(super) enum Kept {
    Json(Value),
    Cards(Vec<DiscoverCard>),
}

impl Kept {
    pub(super) fn json(self) -> Result<Value> {
        match self {
            Kept::Json(v) => Ok(v),
            Kept::Cards(_) => Err(ext("tmdb")),
        }
    }
    fn cards(self) -> Result<Vec<DiscoverCard>> {
        match self {
            Kept::Cards(c) => Ok(c),
            Kept::Json(_) => Err(ext("tmdb")),
        }
    }
}

/// How long (ms) a call is left alone after it failed with these words. "rate limited" is how the
/// client of `engine-meta` puts a 429.
fn rest_after(words: &str) -> i64 {
    if words.contains("429") || words.contains("rate limited") {
        60_000
    } else {
        15_000
    }
}

/// The answer that leaves a full cache: the oldest one that is no first page of a list, or the oldest
/// first page once there are more than [`KEEP_FIRST`] of them.
fn leaves_first(rt: &Runtime) -> Option<String> {
    let first = &rt.tmdb.first_pages;
    let of_lists = first.len() > KEEP_FIRST;
    rt.raw
        .iter()
        .filter(|(k, _)| first.contains(*k) == of_lists)
        .min_by_key(|(_, (at, _))| *at)
        .map(|(k, _)| k.clone())
}

/// Takes a call out of `inflight` when it ends or is dropped.
struct InflightEntry {
    rt: Arc<Mutex<Runtime>>,
    key: String,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for InflightEntry {
    fn drop(&mut self) {
        let mut rt = self
            .rt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The map, the caller and this entry hold it: nobody else waits.
        if Arc::strong_count(&self.gate) <= 3 {
            rt.tmdb.inflight.remove(&self.key);
        }
    }
}

/// Takes a row out of `renewing` when its renewal ends, however it ends.
struct RenewEntry(Arc<Mutex<Runtime>>, String);

impl Drop for RenewEntry {
    fn drop(&mut self) {
        let mut rt = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        rt.tmdb.renewing.remove(&self.1);
    }
}

/// What the TMDB side did since the start (for tests and the admin's health view).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TmdbStats {
    /// Answers read from the cache.
    pub hits: u64,
    /// Calls that went to TMDB.
    pub fetches: u64,
    /// Old copies served: a row that is renewed behind the answer, TMDB failed, or the budget was
    /// used up.
    pub stale: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RowKind {
    Trending,
    Popular,
    Upcoming,
    Genre,
    Studio,
    Network,
    Keyword,
    Language,
    RecentlyRequested,
    RecentlyAdded,
    /// New albums of the library's artists (MusicBrainz); music requests only.
    NewAlbums,
    /// The most listened-to artists worldwide (ListenBrainz); music requests only.
    TopArtists,
}

impl RowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RowKind::Trending => "trending",
            RowKind::Popular => "popular",
            RowKind::Upcoming => "upcoming",
            RowKind::Genre => "genre",
            RowKind::Studio => "studio",
            RowKind::Network => "network",
            RowKind::Keyword => "keyword",
            RowKind::Language => "language",
            RowKind::RecentlyRequested => "recentlyRequested",
            RowKind::RecentlyAdded => "recentlyAdded",
            RowKind::NewAlbums => "newAlbums",
            RowKind::TopArtists => "topArtists",
        }
    }

    /// The library, not TMDB, fills this row; the server layer does it.
    pub fn is_library_row(self) -> bool {
        self == RowKind::RecentlyAdded
    }

    /// The music side, not TMDB, fills this row; it shows only where music requests are on and
    /// the viewer may ask for music.
    pub fn is_music_row(self) -> bool {
        matches!(self, RowKind::NewAlbums | RowKind::TopArtists)
    }
}

/// One configured row.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Slider {
    pub kind: RowKind,
    /// Movies or shows: needed for popular, upcoming, genre and language; studio and keyword are
    /// always movies, network always shows.
    #[serde(default)]
    pub media: Option<RequestKind>,
    /// TMDB id (genre, studio, network, keyword) or language code (language).
    #[serde(default)]
    pub data: Option<String>,
    /// Only custom rows keep a title; the default rows have none and the apps write their own
    /// text for the row's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub enabled: bool,
}

impl Slider {
    fn new(kind: RowKind, media: Option<RequestKind>) -> Self {
        Slider {
            kind,
            media,
            data: None,
            title: None,
            enabled: true,
        }
    }

    /// The row's name in URLs: the same configuration always has the same id.
    pub fn id(&self) -> String {
        let mut id = self.kind.as_str().to_owned();
        if let Some(m) = self.media {
            id.push('-');
            id.push_str(m.as_str());
        }
        if let Some(d) = &self.data {
            id.push('-');
            id.push_str(d);
        }
        id
    }
}

fn default_sliders() -> Vec<Slider> {
    use RequestKind::{Movie, Tv};
    vec![
        Slider::new(RowKind::Trending, None),
        Slider::new(RowKind::Popular, Some(Movie)),
        Slider::new(RowKind::Popular, Some(Tv)),
        Slider::new(RowKind::Upcoming, Some(Movie)),
        Slider::new(RowKind::Upcoming, Some(Tv)),
        Slider::new(RowKind::RecentlyRequested, None),
        Slider::new(RowKind::RecentlyAdded, None),
        Slider::new(RowKind::NewAlbums, None),
        Slider::new(RowKind::TopArtists, None),
    ]
}

/// Checks a list an admin sends and fills in what follows from the kind.
pub fn validate_sliders(mut list: Vec<Slider>) -> Result<Vec<Slider>> {
    let bad = |m: &str| EngineError::invalid("sliders", m);
    if list.len() > MAX_SLIDERS {
        return Err(bad("too many rows"));
    }
    for s in &mut list {
        if let Some(t) = s.title.as_mut() {
            *t = t.trim().to_owned();
            if t.is_empty() || t.chars().count() > 60 || t.chars().any(char::is_control) {
                return Err(bad("a title needs 1 to 60 characters"));
            }
        } else if !matches!(
            s.kind,
            RowKind::Trending
                | RowKind::Popular
                | RowKind::Upcoming
                | RowKind::RecentlyRequested
                | RowKind::RecentlyAdded
                | RowKind::NewAlbums
                | RowKind::TopArtists
        ) {
            return Err(bad("a custom row needs a title"));
        }
        let numeric = |d: &Option<String>| {
            d.as_deref().is_some_and(|d| {
                (1..=9).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit())
            })
        };
        match s.kind {
            RowKind::Trending
            | RowKind::RecentlyRequested
            | RowKind::RecentlyAdded
            | RowKind::NewAlbums
            | RowKind::TopArtists => {
                if s.media.is_some() || s.data.is_some() {
                    return Err(bad("this row takes no media and no data"));
                }
            }
            RowKind::Popular | RowKind::Upcoming => {
                if s.media.is_none() || s.data.is_some() {
                    return Err(bad("this row needs a media and no data"));
                }
            }
            RowKind::Genre => {
                if s.media.is_none() || !numeric(&s.data) {
                    return Err(bad("a genre row needs a media and a numeric id"));
                }
            }
            RowKind::Studio | RowKind::Keyword | RowKind::Network => {
                let fixed = if s.kind == RowKind::Network {
                    RequestKind::Tv
                } else {
                    RequestKind::Movie
                };
                if s.media.is_some_and(|m| m != fixed) || !numeric(&s.data) {
                    return Err(bad("a numeric id is needed"));
                }
                s.media = Some(fixed);
            }
            RowKind::Language => {
                let ok = s.data.as_deref().is_some_and(|d| {
                    (2..=3).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_lowercase())
                });
                if s.media.is_none() || !ok {
                    return Err(bad("a language row needs a media and a code like \"ja\""));
                }
            }
        }
    }
    let mut ids: Vec<String> = list.iter().map(Slider::id).collect();
    ids.sort();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err(bad("a row is listed twice"));
    }
    Ok(list)
}

/// The admin's discover settings.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverSettings {
    /// A discover row on top of the apps' home (when requests are on).
    pub home: bool,
    /// All rows in the order they show, switched off ones included.
    pub sliders: Vec<Slider>,
}

/// How a tile marks a title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ItemStatus {
    None,
    Requested,
    Pending,
    Available,
    Partial,
}

/// The one rule behind a tile's mark: the request state and the library decide, the apps render.
pub fn status_of(in_library: bool, request: Option<RequestState>) -> ItemStatus {
    match request {
        Some(RequestState::PartiallyAvailable) => ItemStatus::Partial,
        Some(RequestState::Available) => ItemStatus::Available,
        _ if in_library => ItemStatus::Available,
        Some(RequestState::Pending) => ItemStatus::Pending,
        Some(RequestState::Approved | RequestState::Processing) => ItemStatus::Requested,
        _ => ItemStatus::None,
    }
}

/// One tile of a discover row.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowItem {
    pub tmdb_id: i64,
    pub kind: RequestKind,
    pub title: String,
    pub year: Option<i32>,
    /// `yyyy-mm-dd`; may lie in the future ("kommt am ...").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub status: ItemStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_library_item_id: Option<String>,
    /// The request behind `status`, only for who may open it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// What was asked for is not out yet, with the day when that is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_out: Option<super::NotOut>,
    /// The viewer keeps it on the watchlist.
    pub on_watchlist: bool,
}

/// One page of a row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowPage {
    pub items: Vec<RowItem>,
    /// Where the row goes on; `None` at its end. A page may be made of several of TMDB, so this is
    /// not always the next number.
    pub next_page: Option<u32>,
    /// The state of the list this page belongs to: sent along with `next_page`, the pages fit
    /// together. Only rows of TMDB have one.
    pub edition: Option<i64>,
}

#[derive(Debug, Clone)]
struct Raw {
    kind: RequestKind,
    id: i64,
    title: String,
    year: Option<i32>,
    release_date: Option<String>,
    poster: Option<String>,
    backdrop: Option<String>,
}

/// TMDB's `results` as titles; people and entries without an id or a title are skipped.
fn parse_results(v: &Value, default: Option<RequestKind>) -> Vec<Raw> {
    let mut seen = HashSet::new();
    let text = |x: &Value, k: &str| {
        x.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    v.get("results")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|x| {
            let kind = match x.get("media_type").and_then(Value::as_str) {
                Some("movie") => RequestKind::Movie,
                Some("tv") => RequestKind::Tv,
                Some(_) => return None,
                None => default?,
            };
            let id = x.get("id").and_then(Value::as_i64)?;
            let title = text(x, "title").or_else(|| text(x, "name"))?;
            if !seen.insert((kind, id)) {
                return None;
            }
            let date = text(x, "release_date").or_else(|| text(x, "first_air_date"));
            let year = date.as_deref().and_then(|d| d.get(..4)?.parse().ok());
            let release_date = date.and_then(|d| engine_domain::requests::iso_date(&d));
            Some(Raw {
                kind,
                id,
                title,
                year,
                release_date,
                poster: text(x, "poster_path"),
                backdrop: text(x, "backdrop_path"),
            })
        })
        .take(ROW_ITEMS)
        .collect()
}

/// `yyyy-mm-dd` of a Unix time in ms (civil date from days, proleptic Gregorian).
pub(super) fn day_of(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Path, query and the kind results have when they carry none.
type TmdbCall = (String, Vec<(String, String)>, Option<RequestKind>);

/// The page after `page` in a TMDB list, if it has one.
fn page_after(v: &Value, page: u32) -> Option<u32> {
    let all = v.get("total_pages").and_then(Value::as_u64)?;
    (page < MAX_PAGE && u64::from(page) < all).then_some(page + 1)
}

/// A streaming service in the country of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Streams {
    pub(super) region: String,
    pub(super) service: i64,
}

impl Streams {
    /// What it streams, free, with a subscription or with ads: not what it only rents out or sells.
    fn narrow(&self, query: &mut Vec<(String, String)>) {
        for (k, v) in [
            ("watch_region", self.region.clone()),
            ("with_watch_monetization_types", "flatrate|free|ads".into()),
            ("with_watch_providers", self.service.to_string()),
        ] {
            query.push((k.to_owned(), v));
        }
    }
}

/// The most popular titles of a kind at a service, as the row asks for them.
pub(super) fn popular_at(at: &Streams, kind: RequestKind) -> Option<Call> {
    let s = Slider::new(RowKind::Popular, Some(kind));
    let (path, mut query, _) = tmdb_call(&s, "", 1)?;
    at.narrow(&mut query);
    query.sort();
    Some(Call::Raw(path, query))
}

/// The TMDB call of a row: path, query, and the kind its results have when they carry none.
fn tmdb_call(s: &Slider, today: &str, page: u32) -> Option<TmdbCall> {
    let q = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    let mut query = vec![q("page", &page.to_string())];
    if s.kind == RowKind::Trending {
        return Some(("trending/all/week".into(), query, None));
    }
    let media = s.media?;
    let data = s.data.clone().unwrap_or_default();
    let path = format!("discover/{}", media.as_str());
    match s.kind {
        RowKind::Trending => return None,
        RowKind::Popular => query.push(q("sort_by", "popularity.desc")),
        RowKind::Upcoming => {
            let (gte, sort) = match media {
                RequestKind::Movie => ("primary_release_date.gte", "primary_release_date.asc"),
                RequestKind::Tv => ("first_air_date.gte", "first_air_date.asc"),
            };
            query.push(q(gte, today));
            query.push(q("sort_by", sort));
        }
        RowKind::Genre => query.push(q("with_genres", &data)),
        RowKind::Studio => query.push(q("with_companies", &data)),
        RowKind::Network => query.push(q("with_networks", &data)),
        RowKind::Keyword => query.push(q("with_keywords", &data)),
        RowKind::Language => {
            query.push(q("with_original_language", &data));
            query.push(q("sort_by", "popularity.desc"));
        }
        RowKind::RecentlyRequested
        | RowKind::RecentlyAdded
        | RowKind::NewAlbums
        | RowKind::TopArtists => {
            return None;
        }
    }
    Some((path, query, Some(media)))
}

impl Requests {
    // ---- settings ----

    fn stored_sliders(&self) -> Result<Vec<Slider>> {
        Ok(self
            .c
            .settings
            .get(SLIDERS_KEY)?
            .and_then(|v| serde_json::from_value::<Vec<Slider>>(v).ok())
            .and_then(|l| validate_sliders(l).ok())
            .unwrap_or_else(default_sliders))
    }

    /// Does the apps' home carry a discover row? (The admin's switch; default on.)
    pub fn discover_home_on(&self) -> Result<bool> {
        Ok(self
            .c
            .settings
            .get(HOME_KEY)?
            .and_then(|v| v.as_bool())
            .unwrap_or(true))
    }

    /// Admin only.
    pub fn discover_settings(&self, a: &Actor) -> Result<DiscoverSettings> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        Ok(DiscoverSettings {
            home: self.discover_home_on()?,
            sliders: self.stored_sliders()?,
        })
    }

    /// Admin only: the home switch and/or the full list of rows (its order is the show order).
    pub fn set_discover_settings(
        &self,
        a: &Actor,
        home: Option<bool>,
        sliders: Option<Vec<Slider>>,
    ) -> Result<DiscoverSettings> {
        if !a.admin {
            return Err(EngineError::Forbidden);
        }
        let sliders = sliders.map(validate_sliders).transpose()?;
        let now = self.now();
        if let Some(h) = home {
            self.c.settings.set(HOME_KEY, Value::Bool(h), now)?;
        }
        if let Some(l) = sliders {
            let v = serde_json::to_value(&l).map_err(|e| EngineError::Io(e.to_string()))?;
            self.c.settings.set(SLIDERS_KEY, v, now)?;
        }
        self.discover_settings(a)
    }

    /// The rows a user sees, in order.
    pub fn enabled_sliders(&self, a: &Actor) -> Result<Vec<Slider>> {
        self.need_request(a)?;
        Ok(self
            .stored_sliders()?
            .into_iter()
            .filter(|s| s.enabled)
            .collect())
    }

    /// One enabled row by its id; anything else is "not found" (no free-form TMDB queries).
    pub fn slider(&self, a: &Actor, id: &str) -> Result<Slider> {
        self.enabled_sliders(a)?
            .into_iter()
            .find(|s| s.id() == id)
            .ok_or(EngineError::NotFound)
    }

    // ---- TMDB side ----

    /// What the TMDB side did so far.
    pub fn tmdb_stats(&self) -> TmdbStats {
        let rt = self.rt();
        TmdbStats {
            hits: rt.tmdb.hits,
            fetches: rt.tmdb.fetches,
            stale: rt.tmdb.stale,
        }
    }

    /// The name of a call in the cache: another language is another answer.
    pub(super) fn call_key(&self, call: &Call) -> Result<String> {
        Ok(format!("{}:{}", self.source()?.language(), call.name()))
    }

    /// `since`: an answer from before that time does not count, however fresh it is.
    fn raw_fresh(&self, call: &Call, key: &str, since: i64) -> Option<(i64, Kept)> {
        let now = self.now();
        let mut rt = self.rt();
        let v = rt
            .raw
            .get(key)
            .filter(|(at, _)| now - *at < call.fresh_ms() && *at >= since)
            .cloned();
        if v.is_some() {
            rt.tmdb.hits += 1;
        }
        v
    }

    /// The kept answer of a call, however old, and when it was stored.
    pub(super) fn raw_kept(&self, key: &str) -> Option<(i64, Kept)> {
        self.rt().raw.get(key).cloned()
    }

    /// Calls that are running right now (for tests).
    pub fn tmdb_inflight(&self) -> usize {
        self.rt().tmdb.inflight.len()
    }

    /// The answer to a call: a fresh copy from the cache, else one call (equal calls at the same
    /// time share it); an old copy when TMDB fails or the budget is used up.
    pub(super) async fn kept(&self, call: &Call) -> Result<Kept> {
        Ok(self.kept_since(call, i64::MIN).await?.1)
    }

    /// Like [`Requests::kept`], for an answer from `since` or later, and when it came. When TMDB
    /// fails it can be an older one all the same.
    async fn kept_since(&self, call: &Call, since: i64) -> Result<(i64, Kept)> {
        let key = self.call_key(call)?;
        if let Some(v) = self.raw_fresh(call, &key, since) {
            return Ok(v);
        }
        // Equal calls at the same time wait for one; the entry goes away with the guard, also
        // when the caller gives up. Past the bound a call just goes on alone.
        let gate = {
            let mut rt = self.rt();
            if rt.tmdb.inflight.len() >= CACHE_MAX && !rt.tmdb.inflight.contains_key(&key) {
                None
            } else {
                Some(Arc::clone(rt.tmdb.inflight.entry(key.clone()).or_default()))
            }
        };
        let Some(gate) = gate else {
            return self.raw_fetch(call, key).await;
        };
        let _entry = InflightEntry {
            rt: Arc::clone(&self.rt),
            key: key.clone(),
            gate: Arc::clone(&gate),
        };
        let _turn = gate.lock().await;
        match self.raw_fresh(call, &key, since) {
            Some(v) => Ok(v),
            None => self.raw_fetch(call, key).await,
        }
    }

    /// Like [`Requests::kept`], but what is kept answers at once, however old: it is renewed behind
    /// the answer, once for everybody. Only a call nobody made yet waits for TMDB.
    pub(super) async fn kept_first(&self, call: Call) -> Result<Kept> {
        Ok(self.kept_first_at(call).await?.1)
    }

    /// [`Requests::kept_first`], and when that answer came.
    async fn kept_first_at(&self, call: Call) -> Result<(i64, Kept)> {
        let key = self.call_key(&call)?;
        if let Some(v) = self.raw_fresh(&call, &key, i64::MIN) {
            return Ok(v);
        }
        let Some(old) = self.raw_kept(&key) else {
            return self.kept_since(&call, i64::MIN).await;
        };
        let first = {
            let mut rt = self.rt();
            rt.tmdb.stale += 1;
            rt.tmdb.renewing.insert(key.clone())
        };
        if first {
            let (svc, done) = (self.clone(), RenewEntry(Arc::clone(&self.rt), key));
            tokio::spawn(async move {
                let _done = done;
                // A failure is in the log, and the old copy stays.
                let _ = svc.kept(&call).await;
            });
        }
        Ok(old)
    }

    /// One call to TMDB under the shared budget; an old copy answers when it fails, and after a
    /// failure the same call is not tried again for a while.
    async fn raw_fetch(&self, call: &Call, key: String) -> Result<(i64, Kept)> {
        let source = Arc::clone(self.source()?);
        let now = self.now();
        {
            let mut guard = self.rt();
            let rt = &mut *guard;
            let held_back = rt.tmdb.failed.get(&key).is_some_and(|until| *until > now);
            while rt
                .tmdb
                .calls
                .front()
                .is_some_and(|c| now - *c >= TMDB_WINDOW_MS)
            {
                rt.tmdb.calls.pop_front();
            }
            let over = rt.tmdb.calls.len() >= TMDB_BUDGET;
            if held_back || over {
                let oldest = rt.tmdb.calls.front().copied().unwrap_or(now);
                let wait = (TMDB_WINDOW_MS - (now - oldest)).max(1_000) as u64;
                return match rt.raw.get(&key) {
                    Some(v) => {
                        let v = v.clone();
                        rt.tmdb.stale += 1;
                        Ok(v)
                    }
                    None if held_back => Err(ext("tmdb")),
                    None => Err(EngineError::Busy {
                        retry_after: Duration::from_millis(wait),
                    }),
                };
            }
            rt.tmdb.calls.push_back(now);
            rt.tmdb.fetches += 1;
        }
        match call.ask(source.as_ref()).await {
            Ok(v) => {
                let mut guard = self.rt();
                let rt = &mut *guard;
                rt.tmdb.failed.remove(&key);
                if rt.raw.len() >= CACHE_MAX
                    && !rt.raw.contains_key(&key)
                    && let Some(old) = leaves_first(rt)
                {
                    rt.raw.remove(&old);
                    rt.tmdb.first_pages.remove(&old);
                }
                if call.is_first_page() {
                    rt.tmdb.first_pages.insert(key.clone());
                }
                rt.raw.insert(key, (now, v.clone()));
                Ok((now, v))
            }
            Err(e) => {
                tracing::warn!(path = call.label(), error = %e, "a TMDB call failed");
                let mut guard = self.rt();
                let rt = &mut *guard;
                if rt.tmdb.failed.len() >= CACHE_MAX {
                    rt.tmdb.failed.clear();
                }
                rt.tmdb.failed.insert(key.clone(), now + rest_after(&e));
                match rt.raw.get(&key) {
                    Some(v) => {
                        let v = v.clone();
                        rt.tmdb.stale += 1;
                        Ok(v)
                    }
                    None => Err(ext("tmdb")),
                }
            }
        }
    }

    /// Which titles a user with an age limit may see. What the server knows answers at once (and is
    /// renewed behind the answer when it is old); only unknown ratings are looked up, at most 40 and
    /// for 8 seconds in all. What was not answered by then is hidden: a failed look-up, a title past
    /// the cap, one still open when the time is over. Users without a limit see everything.
    pub async fn allowed_flags(&self, policy: &Policy, titles: &[(RequestKind, i64)]) -> Vec<bool> {
        if !policy.limits_external_titles() {
            return vec![true; titles.len()];
        }
        let mut open = vec![false; titles.len()];
        let (mut unknown, mut old) = (Vec::new(), Vec::new());
        for (i, &(kind, id)) in titles.iter().enumerate() {
            match self.remembered_rating(kind, id) {
                Some((rating, due)) => {
                    open[i] = age::within(policy, kind, rating.as_deref());
                    if due {
                        old.push((kind, id));
                    }
                }
                None => unknown.push(i),
            }
        }
        self.renew_ratings(old);
        let deadline = tokio::time::Instant::now() + LOOKUP_DEADLINE;
        for i in unknown.into_iter().take(MAX_LOOKUPS) {
            let (kind, id) = titles[i];
            match tokio::time::timeout_at(deadline, self.ask_rating(kind, id)).await {
                Ok(Ok((rating, _))) => open[i] = age::within(policy, kind, rating.as_deref()),
                Ok(Err(_)) => {}
                Err(_) => break,
            }
        }
        open
    }

    pub async fn filter_rows(&self, policy: &Policy, items: Vec<RowItem>) -> Vec<RowItem> {
        let ids: Vec<_> = items.iter().map(|i| (i.kind, i.tmdb_id)).collect();
        let ok = self.allowed_flags(policy, &ids).await;
        items
            .into_iter()
            .zip(ok)
            .filter_map(|(i, k)| k.then_some(i))
            .collect()
    }

    pub async fn filter_marked(&self, policy: &Policy, items: Vec<Marked>) -> Vec<Marked> {
        let ids: Vec<_> = items
            .iter()
            .map(|m| (m.card.kind, m.card.tmdb_id))
            .collect();
        let ok = self.allowed_flags(policy, &ids).await;
        items
            .into_iter()
            .zip(ok)
            .filter_map(|(i, k)| k.then_some(i))
            .collect()
    }

    /// One of the ready-made lists (trending, popular, upcoming), kept like the rows and marked for
    /// the person asking. It counts against the user's minute.
    pub(super) async fn ready_list(&self, a: &Actor, call: Call) -> Result<Vec<Marked>> {
        self.need_request(a)?;
        self.throttle(a)?;
        let mut cards = self.kept_first(call).await?.cards()?;
        let blocked = self.blocked_titles()?;
        cards.retain(|c| !blocked.contains(&(c.kind, c.tmdb_id)));
        self.marked(a, cards)
    }

    // ---- rows ----

    fn row_item(&self, a: &Actor, r: Raw) -> Result<RowItem> {
        let m = self.mark(
            a,
            DiscoverCard {
                kind: r.kind,
                tmdb_id: r.id,
                title: r.title,
                year: r.year,
                poster: r.poster,
                overview: None,
                rating: None,
                release_date: r.release_date,
            },
        )?;
        let in_library_item_id = if m.in_library {
            self.c
                .avail
                .library_item(m.card.kind, m.card.tmdb_id)?
                .map(|i| i.to_string())
        } else {
            None
        };
        Ok(RowItem {
            tmdb_id: m.card.tmdb_id,
            kind: m.card.kind,
            title: m.card.title,
            year: m.card.year,
            release_date: m.card.release_date,
            poster: m.card.poster,
            backdrop: r.backdrop,
            status: status_of(m.in_library, m.request.as_ref().map(|q| q.state)),
            in_library_item_id,
            not_out: m.request.as_ref().and_then(|q| q.not_out.clone()),
            request_id: m.request.and_then(|q| q.id),
            on_watchlist: m.on_watchlist,
        })
    }

    /// The titles of a row (page 1..=500), see [`Requests::row_page`].
    pub async fn row_items(
        &self,
        a: &Actor,
        policy: &Policy,
        s: &Slider,
        page: u32,
    ) -> Result<Vec<RowItem>> {
        Ok(self.row_page(a, policy, s, page, None, None).await?.items)
    }

    /// One page of a row, and where it goes on. `service` (an id of [`Requests::services`]) narrows a
    /// popular row to what that service streams in the country of the server. Blocked titles, titles
    /// above the person's age limit and titles of the pages before are left out; what that costs is
    /// filled up from the next pages. `edition` is the one the page before came with: without it, or
    /// when it is gone, the page comes from the newest one and nothing is known of what came before.
    /// `RecentlyAdded` is filled from the library by the server layer
    /// and answers `invalid` here.
    pub async fn row_page(
        &self,
        a: &Actor,
        policy: &Policy,
        s: &Slider,
        page: u32,
        service: Option<i64>,
        edition: Option<i64>,
    ) -> Result<RowPage> {
        self.need_request(a)?;
        if !(1..=MAX_PAGE).contains(&page) {
            return Err(EngineError::invalid("page", "use 1 to 500"));
        }
        let at = service.map(|id| self.streams_at(s, id)).transpose()?;
        self.throttle(a)?;
        match s.kind {
            RowKind::RecentlyAdded => Err(EngineError::invalid("row", "filled from the library")),
            RowKind::NewAlbums | RowKind::TopArtists => {
                Err(EngineError::invalid("row", "filled by the music side"))
            }
            RowKind::RecentlyRequested => {
                let (items, next_page) = self.requested_page(a, page)?;
                Ok(RowPage {
                    items: self.filter_rows(policy, items).await,
                    next_page,
                    edition: None,
                })
            }
            _ => {
                self.tmdb_page(a, policy, s, page, at.as_ref(), edition)
                    .await
            }
        }
    }

    fn streams_at(&self, s: &Slider, service: i64) -> Result<Streams> {
        let region = self.source()?.region();
        if s.kind != RowKind::Popular || !(1..=9_999_999).contains(&service) || region.is_empty() {
            return Err(EngineError::invalid(
                "service",
                "only a popular row has services, by their number",
            ));
        }
        Ok(Streams { region, service })
    }

    fn requested_page(&self, a: &Actor, page: u32) -> Result<(Vec<RowItem>, Option<u32>)> {
        let filter = RequestFilter {
            user: None,
            state: None,
            limit: ROW_ITEMS as u32,
            offset: (page - 1) * ROW_ITEMS as u32,
        };
        let list = self.list(a, filter)?;
        let next = (list.len() == ROW_ITEMS && page < MAX_PAGE).then_some(page + 1);
        let mut out: Vec<RowItem> = Vec::new();
        for r in list {
            let Some(id) = r.tmdb_id else { continue };
            if out.iter().any(|o| o.tmdb_id == id && o.kind == r.kind) {
                continue;
            }
            if matches!(r.state, RequestState::Declined | RequestState::Failed) {
                continue;
            }
            out.push(self.row_item(
                a,
                Raw {
                    kind: r.kind,
                    id,
                    title: r.title,
                    year: r.year,
                    release_date: None,
                    poster: r.poster,
                    backdrop: None,
                },
            )?);
        }
        Ok((out, next))
    }

    async fn tmdb_page(
        &self,
        a: &Actor,
        policy: &Policy,
        s: &Slider,
        page: u32,
        at: Option<&Streams>,
        edition: Option<i64>,
    ) -> Result<RowPage> {
        let today = day_of(self.now());
        let call = |page: u32| {
            let (path, mut query, default) = tmdb_call(s, &today, page)
                .ok_or_else(|| EngineError::invalid("row", "not a TMDB row"))?;
            if let Some(at) = at {
                at.narrow(&mut query);
            }
            query.sort();
            Ok::<_, EngineError>((Call::Raw(path, query), default))
        };
        let list = self.call_key(&call(1)?.0)?;
        let blocked = self.blocked_titles()?;
        // What the person got before: only known within the edition they name.
        let mut before = HashSet::new();
        let mut id = None;
        if page > 1 {
            let mut rt = self.rt();
            if let Some(e) = edition.and_then(|id| rt.tmdb.edition(&list, id)) {
                id = Some(e.id);
                for (titles, _) in e.pages.range(..page).map(|(_, p)| p) {
                    before.extend(titles.iter().map(|r| (r.kind, r.id)));
                }
            } else {
                id = rt
                    .tmdb
                    .editions
                    .iter()
                    .filter(|e| e.list == list)
                    .map(|e| e.id)
                    .max();
            }
        }
        let started = tokio::time::Instant::now();
        let mut out = RowPage::default();
        for p in page..page.saturating_add(PAGES_WHILE_EMPTY) {
            let kept = id.and_then(|id| {
                let mut rt = self.rt();
                rt.tmdb.edition(&list, id)?.pages.get(&p).cloned()
            });
            let (titles, next) = match kept {
                Some(k) => k,
                None => {
                    let (call, default) = call(p)?;
                    let got = match id {
                        // The first page answers from what is kept, and that names the edition.
                        None => self.kept_first_at(call).await,
                        Some(id) => self.kept_since(&call, id).await,
                    };
                    let (at, v) = match got {
                        Ok(v) => v,
                        // What the pages before gave stands; the next look goes on from here.
                        Err(_) if p > page => break,
                        Err(e) => return Err(e),
                    };
                    let v = v.json()?;
                    let kept = (Arc::new(parse_results(&v, default)), page_after(&v, p));
                    let id = *id.get_or_insert(at);
                    // TMDB failed and an older page stands in: it is not one of this edition.
                    if at >= id {
                        self.rt().tmdb.keep_page(&list, id, p, kept.clone());
                    }
                    kept
                }
            };
            let fresh = titles
                .iter()
                .filter(|r| !blocked.contains(&(r.kind, r.id)) && before.insert((r.kind, r.id)))
                .map(|r| self.row_item(a, r.clone()))
                .collect::<Result<Vec<_>>>()?;
            let fresh = self.filter_rows(policy, fresh).await;
            let lost = fresh.len() < titles.len();
            out.items.extend(fresh);
            out.next_page = next;
            let read = p - page + 1;
            if next.is_none()
                || !lost
                || out.items.len() >= FULL_ENOUGH
                || (read >= PAGES_AT_ONCE && !out.items.is_empty())
                || started.elapsed() >= FILL_UNTIL
            {
                break;
            }
        }
        out.edition = id;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_of_known_dates() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(951_782_400_000), "2000-02-29");
        assert_eq!(day_of(1_764_633_600_000), "2025-12-02");
    }

    #[test]
    fn ids_are_stable_and_unique_per_configuration() {
        let l = default_sliders();
        let mut ids: Vec<_> = l.iter().map(Slider::id).collect();
        assert_eq!(ids[1], "popular-movie");
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), l.len());
        assert!(validate_sliders(l).is_ok());
    }
}
