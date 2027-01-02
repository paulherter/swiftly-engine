//! The metadata job: NFO and local images first, TMDB when there is a key, frame grabs stay as the
//! fallback. Works on DB rows and files only (no dependency on the scanner crate).

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use engine_domain::{
    DirRepo, EngineError, FileKind, Id, ImageOwner, ImageRepo, ImageRow, ItemKind, ItemQuery,
    ItemRepo, ItemRow, LibraryRepo, MetaPatch, MetaRepo, NetTrailer, Provider, ProviderRef,
    ProviderRefRepo, Result, SettingRepo,
};
use swiftly_net::{ErrorKind, HttpRequest, HttpResponse, HttpTransport};

use crate::absolute::AbsoluteMap;
use crate::backoff::{MetaState, rests, state_key};
use crate::date::date_text;
use crate::local::{LocalImage, Scope, discover};
use crate::lost::RETRY_AFTER_MS;
use crate::matcher::{pick, usable_query};
use crate::nfo::{self, Nfo, NfoKind};
use crate::tmdb::{Details, Kind, TmdbClient, TmdbError};
use engine_domain::{FILE_TAG, FirstRead};

/// Revision of the picture-pick rule; raise it to re-pick TMDB pictures once on every server.
pub const IMAGE_RULE_REV: u32 = 1;
/// Settings key that remembers the revision that was applied.
pub const IMAGE_RULE_KEY: &str = "meta.image_rule_rev";

/// Settings key of a title TMDB owes an answer, followed by its id: ask again at (Unix ms).
const WAITING_KEY: &str = "meta:waiting:";

/// A transport that never connects: the offline tiers (no key) use it.
pub struct NoNet;

impl HttpTransport for NoNet {
    async fn send(&self, _request: HttpRequest) -> std::result::Result<HttpResponse, ErrorKind> {
        Err(ErrorKind::Transport(
            swiftly_net::TransportReason::NoHttpResponse,
        ))
    }
}

/// Everything the job reads and writes.
#[derive(Clone)]
pub struct MetaEnv {
    pub items: Arc<dyn ItemRepo>,
    pub dirs: Arc<dyn DirRepo>,
    pub libraries: Arc<dyn LibraryRepo>,
    pub images: Arc<dyn ImageRepo>,
    pub meta: Arc<dyn MetaRepo>,
    pub settings: Arc<dyn SettingRepo>,
    pub refs: Arc<dyn ProviderRefRepo>,
    /// Downloaded provider images live below `<cache_dir>/tmdb/`.
    pub cache_dir: PathBuf,
    /// Unix milliseconds.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl MetaEnv {
    pub fn from_one<S>(
        all: S,
        cache_dir: PathBuf,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self
    where
        S: ItemRepo
            + DirRepo
            + LibraryRepo
            + ImageRepo
            + MetaRepo
            + SettingRepo
            + ProviderRefRepo
            + 'static,
    {
        let a = Arc::new(all);
        MetaEnv {
            items: Arc::clone(&a) as Arc<dyn ItemRepo>,
            dirs: Arc::clone(&a) as Arc<dyn DirRepo>,
            libraries: Arc::clone(&a) as Arc<dyn LibraryRepo>,
            images: Arc::clone(&a) as Arc<dyn ImageRepo>,
            meta: Arc::clone(&a) as Arc<dyn MetaRepo>,
            settings: Arc::clone(&a) as Arc<dyn SettingRepo>,
            refs: a as Arc<dyn ProviderRefRepo>,
            cache_dir,
            clock,
        }
    }
}

/// What a run did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Not a kind that has metadata, or gone.
    Skipped,
    /// Written; `online` tells whether TMDB data was used.
    Updated { fields: Vec<String>, online: bool },
    /// The provider said no match; remembered for 14 days.
    NoMatch,
    /// Waiting for the backoff or the negative cache; or a transient provider error.
    Deferred,
}

pub struct MetaJob<T> {
    env: MetaEnv,
    tmdb: Option<TmdbClient<T>>,
    /// Absolute number maps per TMDB series id (one fetch per series, then reused for
    /// `ABS_MAP_TTL_MS`); `None` = TMDB has nothing to map with.
    abs_maps: std::sync::Mutex<AbsMaps>,
    /// Held while a map is fetched, so parallel jobs do not fetch the same one twice.
    abs_fetch: tokio::sync::Mutex<()>,
    net_later: std::sync::atomic::AtomicBool,
    /// Portraits of people in seasons and episodes (person, TMDB path) that wait for
    /// [`Self::fetch_portraits`]: a scan never waits for the pictures of its guest stars.
    portraits: std::sync::Mutex<std::collections::HashMap<Id, String>>,
    /// The other pictures of titles that have their poster, first come first, for
    /// [`Self::fetch_rest`]. After a restart `waiting` still knows these titles.
    rest: std::sync::Mutex<std::collections::VecDeque<Rest>>,
    /// TMDB pictures that are gone from the cache, for [`Self::restore_pictures`].
    lost: crate::LostPictures,
    /// Titles TMDB did not answer for (or for one of their pictures) -> ask again at, for
    /// [`Self::restore_pictures`]. Kept in the settings, read from there once per start.
    waiting: std::sync::Mutex<Option<HashMap<Id, i64>>>,
    /// After one of them failed again, the others rest until then.
    waiting_rests: std::sync::atomic::AtomicI64,
}

/// TMDB series id -> (fetched at ms, map).
type AbsMaps = std::collections::HashMap<
    i64,
    (
        i64,
        std::result::Result<Option<std::sync::Arc<AbsoluteMap>>, TmdbError>,
    ),
>;

/// How long a failed map fetch is remembered.
const ABS_FAIL_TTL_MS: i64 = 60 * 1000;

/// How long a series' absolute map is reused (a scan maps all its episodes within minutes).
const ABS_MAP_TTL_MS: i64 = 10 * 60 * 1000;

struct Located {
    /// Folders to look in, best first.
    dirs: Vec<PathBuf>,
    stem: Option<String>,
}

/// Fills `base` with what `top` does not have. `top` wins per field.
pub fn overlay(top: MetaPatch, base: MetaPatch) -> MetaPatch {
    let mut ids = top.provider_ids.clone();
    for (p, v) in base.provider_ids {
        if !ids.iter().any(|(q, _)| *q == p) {
            ids.push((p, v));
        }
    }
    MetaPatch {
        title: top.title.or(base.title),
        sort_title: top.sort_title.or(base.sort_title),
        original_title: top.original_title.or(base.original_title),
        overview: top.overview.or(base.overview),
        tagline: top.tagline.or(base.tagline),
        year: top.year.or(base.year),
        premiere_at: top.premiere_at.or(base.premiere_at),
        runtime_ms: top.runtime_ms.or(base.runtime_ms),
        official_rating: top.official_rating.or(base.official_rating),
        community_rating: top.community_rating.or(base.community_rating),
        critic_rating: top.critic_rating.or(base.critic_rating),
        genres: top.genres.or(base.genres),
        studios: top.studios.or(base.studios),
        people: top.people.or(base.people),
        tags: top.tags.or(base.tags),
        provider_ids: ids,
        collection: top.collection.or(base.collection),
        airs: top.airs.or(base.airs),
        trailers: crate::trailers::join(top.trailers, base.trailers),
        series_status: top.series_status.or(base.series_status),
    }
}

/// The bytes of an NFO file, `None` when there is none, or why it can not be read.
fn read_capped(path: &Path) -> std::result::Result<Option<Vec<u8>>, &'static str> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    // No symlinks: an NFO must be a plain file in the library.
    let md = match fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return Ok(None),
        Err(_) => return Err(UNREADABLE),
    };
    if md.is_symlink() {
        return Err("link");
    }
    if !md.is_file() {
        return Ok(None);
    }
    let mut buf = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(nfo::MAX_BYTES as u64 + 1).read_to_end(&mut buf))
        .map_err(|_| UNREADABLE)?;
    Ok(Some(buf))
}

const UNREADABLE: &str = "unreadable";

/// What the NFO files of a title gave.
#[derive(Default)]
struct Found {
    nfo: Option<Nfo>,
    /// Why one of them could not be read: nobody knows what it says.
    failed: Option<&'static str>,
}

/// One picture to fetch.
struct Wanted {
    owner: ImageOwner,
    id: Id,
    kind: &'static str,
    size: &'static str,
    remote: String,
}

/// What a title still misses after its poster.
struct Rest {
    title: Id,
    /// TMDB did not answer for the title or its poster: it is asked for again anyway.
    open: Option<Duration>,
    pictures: Vec<Wanted>,
}

/// Our kinds and how Jellyfin calls their files.
const JELLYFIN_PICTURES: [(&str, &[&str]); 3] = [
    ("primary", &["poster", "folder"]),
    ("backdrop", &["backdrop", "fanart"]),
    ("logo", &["logo", "clearlogo"]),
];

/// The first of `names` in `dir`, never through a link out of `library`.
fn jellyfin_picture(library: &Path, dir: &Path, names: &[&str]) -> Option<PathBuf> {
    let exts = ["jpg", "jpeg", "png", "webp"];
    let all = names.iter().flat_map(|n| exts.map(|e| format!("{n}.{e}")));
    all.map(|n| dir.join(n)).find(|p| {
        fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
            && fs::canonicalize(p).is_ok_and(|r| r.starts_with(library))
    })
}

fn not_a_picture(e: engine_images::ImageError) -> EngineError {
    EngineError::invalid("image", e.to_string())
}

fn kind_of(k: ItemKind) -> Option<Kind> {
    match k {
        ItemKind::Movie => Some(Kind::Movie),
        ItemKind::Series => Some(Kind::Tv),
        _ => None,
    }
}

impl<T: HttpTransport> MetaJob<T> {
    pub fn new(env: MetaEnv, tmdb: Option<TmdbClient<T>>) -> Self {
        let lost = crate::LostPictures::new(env.cache_dir.join("tmdb"));
        MetaJob {
            lost,
            waiting: std::sync::Mutex::default(),
            waiting_rests: std::sync::atomic::AtomicI64::new(0),
            env,
            tmdb,
            abs_maps: std::sync::Mutex::new(std::collections::HashMap::new()),
            abs_fetch: tokio::sync::Mutex::new(()),
            net_later: std::sync::atomic::AtomicBool::new(false),
            portraits: std::sync::Mutex::default(),
            rest: std::sync::Mutex::default(),
        }
    }

    /// The absolute map of a series, fetched once and reused. Fetches run one at a time (a second
    /// job for the same series waits and then finds the answer), and a failure is remembered for
    /// `ABS_FAIL_TTL_MS` so a down TMDB is not asked again by every episode.
    async fn abs_map(
        &self,
        client: &TmdbClient<T>,
        tv: i64,
    ) -> std::result::Result<Option<std::sync::Arc<AbsoluteMap>>, TmdbError> {
        let cached = |now: i64| -> Option<
            std::result::Result<Option<std::sync::Arc<AbsoluteMap>>, TmdbError>,
        > {
            let m = self.abs_maps.lock().ok()?;
            match m.get(&tv)? {
                (at, Ok(map)) if now - at < ABS_MAP_TTL_MS => Some(Ok(map.clone())),
                (at, Err(e)) if now - at < ABS_FAIL_TTL_MS => Some(Err(e.clone())),
                _ => None,
            }
        };
        if let Some(r) = cached(self.now()) {
            return r;
        }
        let _fetching = self.abs_fetch.lock().await;
        if let Some(r) = cached(self.now()) {
            return r;
        }
        let res = match client.absolute_map(tv).await {
            Ok(m) => Ok(Some(std::sync::Arc::new(m))),
            Err(TmdbError::NotFound | TmdbError::Parse) => Ok(None),
            Err(e) => Err(e),
        };
        if let Ok(mut m) = self.abs_maps.lock() {
            if m.len() > 256 {
                m.clear();
            }
            m.insert(tv, (self.now(), res.clone()));
        }
        res
    }

    fn now(&self) -> i64 {
        (self.env.clock)()
    }

    fn state(&self, id: &Id) -> MetaState {
        self.env
            .settings
            .get(&state_key(id))
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    fn set_state(&self, id: &Id, s: MetaState) {
        if let Ok(v) = serde_json::to_value(s) {
            let _ = self.env.settings.set(&state_key(id), v, self.now());
        }
    }

    fn locate(&self, row: &ItemRow) -> Result<Located> {
        let own = row.files.iter().find(|f| {
            matches!(f.kind, FileKind::Video | FileKind::Audio) && f.missing_since.is_none()
        });
        if let Some(f) = own {
            let dir = self.env.dirs.get(f.dir_id)?.map(|d| d.path);
            let stem = Path::new(&f.name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned());
            return Ok(Located {
                dirs: dir.into_iter().collect(),
                stem,
            });
        }
        let child_kind = match row.kind {
            ItemKind::Series | ItemKind::Season => ItemKind::Episode,
            ItemKind::Album | ItemKind::Artist => ItemKind::Track,
            _ => {
                return Ok(Located {
                    dirs: vec![],
                    stem: None,
                });
            }
        };
        let q = ItemQuery {
            parent: Some(row.id),
            recursive: true,
            kinds: vec![child_kind],
            // A deleted first episode still names the folder it once lay in.
            hide_missing: true,
            limit: 1,
            ..ItemQuery::default()
        };
        let page = self.env.items.query(&q)?;
        let Some(child) = page.items.first() else {
            return Ok(Located {
                dirs: vec![],
                stem: None,
            });
        };
        let Some(f) = child.files.iter().find(|f| f.missing_since.is_none()) else {
            return Ok(Located {
                dirs: vec![],
                stem: None,
            });
        };
        let Some(dir) = self.env.dirs.get(f.dir_id)?.map(|d| d.path) else {
            return Ok(Located {
                dirs: vec![],
                stem: None,
            });
        };
        // The parent folder is only used while it stays inside the library root.
        let root = self.root_of(row.library_id, &dir);
        let up = dir
            .parent()
            .filter(|p| root.as_ref().is_some_and(|r| p.starts_with(r)))
            .map(Path::to_path_buf);
        let dirs = match row.kind {
            // episodes in a season folder: the series folder is one level up
            ItemKind::Series => {
                let in_season = match child.parent_id {
                    Some(p) => self
                        .env
                        .items
                        .by_id(p)?
                        .is_some_and(|s| s.kind == ItemKind::Season),
                    None => false,
                };
                if in_season {
                    up.into_iter().chain([dir]).collect()
                } else {
                    vec![dir]
                }
            }
            // An album in disc folders keeps its cover beside them; its artist is one level more up.
            ItemKind::Album | ItemKind::Artist => {
                let in_disc = dir
                    .file_name()
                    .is_some_and(|n| swiftly_naming::is_disc_dir(&n.to_string_lossy()));
                match (row.kind, up) {
                    (ItemKind::Album, Some(up)) if in_disc => vec![up, dir],
                    (ItemKind::Album, _) => vec![dir],
                    (_, Some(up)) if in_disc => up
                        .parent()
                        .filter(|p| root.as_ref().is_some_and(|r| p.starts_with(r)))
                        .map(Path::to_path_buf)
                        .into_iter()
                        .collect(),
                    (_, up) => up.into_iter().collect(),
                }
            }
            // the season folder first, then the series folder (`seasonNN-poster.jpg` lives there)
            ItemKind::Season => [Some(dir.clone()), up].into_iter().flatten().collect(),
            _ => vec![dir],
        };
        Ok(Located { dirs, stem: None })
    }

    fn library_options(&self, library: Id) -> engine_domain::LibraryOptions {
        self.env
            .libraries
            .get(library)
            .map(|l| l.options)
            .unwrap_or_default()
    }

    /// The library root that contains `dir`.
    fn root_of(&self, library: Id, dir: &Path) -> Option<PathBuf> {
        let lib = self.env.libraries.get(library).ok()?;
        lib.roots.into_iter().find(|r| dir.starts_with(r))
    }

    /// The first NFO file that fits. "Read NFO files" off: they stay where they are and are not
    /// looked at.
    fn read_nfo(&self, row: &ItemRow, loc: &Located) -> Found {
        let mut out = Found::default();
        if !self.library_options(row.library_id).nfo_read {
            return out;
        }
        let names: Vec<String> = match row.kind {
            ItemKind::Movie => loc
                .stem
                .iter()
                .map(|s| format!("{s}.nfo"))
                .chain(["movie.nfo".to_owned()])
                .collect(),
            ItemKind::Episode => loc.stem.iter().map(|s| format!("{s}.nfo")).collect(),
            ItemKind::Series => vec!["tvshow.nfo".into()],
            ItemKind::Season => vec!["season.nfo".into()],
            ItemKind::Album => vec!["album.nfo".into()],
            ItemKind::Artist => vec!["artist.nfo".into()],
            _ => vec![],
        };
        let film = matches!(
            row.kind,
            ItemKind::Movie | ItemKind::Series | ItemKind::Season | ItemKind::Episode
        );
        if (film && loc.dirs.is_empty()) || loc.dirs.iter().any(|d| !d.is_dir()) {
            out.failed = Some("folder");
        }
        for d in &loc.dirs {
            for n in &names {
                let path = d.join(n);
                let parsed = match read_capped(&path) {
                    Ok(None) => continue,
                    Ok(Some(bytes)) => match nfo::parse(&bytes) {
                        Ok(x) => Ok(x),
                        Err(nfo::NfoError::UnknownRoot)
                            if !nfo::is_empty(&bytes) && !bytes.contains(&0) =>
                        {
                            continue;
                        }
                        Err(_) if !nfo::is_ours(&bytes) && !nfo::is_empty(&bytes) => continue,
                        Err(e) => Err((UNREADABLE, e.to_string())),
                    },
                    Err(why) => Err((why, why.to_owned())),
                };
                match parsed {
                    Ok(x) => {
                        let ok = matches!(
                            (row.kind, x.kind),
                            (ItemKind::Movie, Some(NfoKind::Movie))
                                | (ItemKind::Episode, Some(NfoKind::Episode))
                                | (ItemKind::Series, Some(NfoKind::TvShow))
                                | (ItemKind::Season, Some(NfoKind::Season | NfoKind::TvShow))
                                | (ItemKind::Album, Some(NfoKind::Album))
                                | (ItemKind::Artist, Some(NfoKind::Artist))
                        );
                        if ok {
                            if x.cut_off {
                                out.failed = Some("cut off");
                            }
                            out.nfo = Some(x);
                            return out;
                        }
                    }
                    Err((why, text)) => {
                        tracing::warn!(file = %path.display(), error = %text, "ignoring unreadable nfo");
                        out.failed = out.failed.or(Some(why));
                    }
                }
            }
        }
        out
    }

    fn series_tmdb(&self, row: &ItemRow) -> Result<Option<i64>> {
        let mut cur = row.parent_id;
        for _ in 0..3 {
            let Some(id) = cur else { return Ok(None) };
            let Some(p) = self.env.items.by_id(id)? else {
                return Ok(None);
            };
            if p.kind == ItemKind::Series {
                return Ok(p
                    .provider_ids
                    .iter()
                    .find(|(k, _)| *k == Provider::Tmdb)
                    .and_then(|(_, v)| v.parse().ok()));
            }
            cur = p.parent_id;
        }
        Ok(None)
    }

    /// The series row above an episode (up to three levels).
    fn series_row(&self, row: &ItemRow) -> Result<Option<ItemRow>> {
        let mut cur = row.parent_id;
        for _ in 0..3 {
            let Some(id) = cur else { return Ok(None) };
            let Some(p) = self.env.items.by_id(id)? else {
                return Ok(None);
            };
            if p.kind == ItemKind::Series {
                return Ok(Some(p));
            }
            cur = p.parent_id;
        }
        Ok(None)
    }

    /// An episode title from TVmaze for a series that has one there (by its TheTVDB or IMDb id,
    /// else by its name). A TVmaze failure that is only "not found" is no answer, not an error.
    async fn tvmaze_title(
        &self,
        client: &TmdbClient<T>,
        row: &ItemRow,
        season: u32,
        episode: u32,
        air_date: Option<&str>,
    ) -> std::result::Result<Option<crate::tmdb::TvmazeEpisode>, TmdbError> {
        let Some(series) = self.series_row(row).map_err(|_| TmdbError::Parse)? else {
            return Ok(None);
        };
        let pid = |p: Provider| {
            series
                .provider_ids
                .iter()
                .find(|(k, _)| *k == p)
                .map(|(_, v)| v.clone())
        };
        let tvdb = pid(Provider::Tvdb).and_then(|v| v.parse().ok());
        let imdb = pid(Provider::Imdb);
        let Some(show) = client
            .tvmaze_show_id(tvdb, imdb.as_deref(), &series.title, series.year)
            .await?
        else {
            return Ok(None);
        };
        client.tvmaze_episode(show, season, episode, air_date).await
    }

    /// The metadata language and country of a library (its own, else the server's).
    fn library_lang(&self, library: Id) -> (Option<String>, Option<String>) {
        let own = self.env.libraries.get(library).ok();
        let setting = |key: &str| {
            let v = self.env.settings.get(key).ok().flatten()?;
            v.as_str().map(str::to_owned)
        };
        let some = |v: Option<String>| v.filter(|t| !t.trim().is_empty());
        let (language, country) = own
            .map(|l| (some(l.language), some(l.country)))
            .unwrap_or_default();
        if language.is_some() {
            return (language, country);
        }
        // The server's language as somebody chose it (wizard, import); without one the client
        // keeps what it was started with. The chosen country belongs to the chosen language.
        let chosen = some(setting("metadata.language"));
        let country = country.or_else(|| {
            chosen
                .as_ref()
                .and_then(|_| some(setting("metadata.country")))
        });
        (chosen, country)
    }

    /// Fetches TMDB data for the item in its library's language. `forced` is a manual Identify.
    async fn online(
        &self,
        row: &ItemRow,
        nfo: Option<&Nfo>,
        forced: Option<i64>,
    ) -> std::result::Result<Option<(Details, i64)>, TmdbError> {
        let (l, c) = self.library_lang(row.library_id);
        crate::tmdb::with_library_lang(l, c, self.online_in(row, nfo, forced)).await
    }

    async fn online_in(
        &self,
        row: &ItemRow,
        nfo: Option<&Nfo>,
        forced: Option<i64>,
    ) -> std::result::Result<Option<(Details, i64)>, TmdbError> {
        let Some(client) = &self.tmdb else {
            return Ok(None);
        };
        let known = |p: Provider| {
            nfo.and_then(|n| n.ids.iter().find(|(q, _)| *q == p).map(|(_, v)| v.clone()))
                .or_else(|| {
                    row.provider_ids
                        .iter()
                        .find(|(q, _)| *q == p)
                        .map(|(_, v)| v.clone())
                })
        };
        match row.kind {
            ItemKind::Movie | ItemKind::Series => {
                let kind = kind_of(row.kind).unwrap_or(Kind::Movie);
                // A match an administrator fixed by hand (confidence 1.0) beats every automatic id.
                let fixed = || -> Option<i64> {
                    self.env
                        .refs
                        .list(row.id)
                        .ok()?
                        .into_iter()
                        .find(|r| r.provider == Provider::Tmdb && r.confidence >= Some(1.0))
                        .and_then(|r| r.external_id.parse().ok())
                };
                let id = if let Some(id) = forced {
                    Some(id)
                } else if let Some(id) = fixed() {
                    Some(id)
                } else if let Some(id) = known(Provider::Tmdb).and_then(|v| v.parse().ok()) {
                    Some(id)
                } else if let Some(imdb) = known(Provider::Imdb) {
                    client
                        .find_imdb(&imdb)
                        .await?
                        .filter(|(k, _)| *k == kind)
                        .map(|(_, id)| id)
                } else if let Some(id) = match (kind, known(Provider::Tvdb)) {
                    (Kind::Tv, Some(tvdb)) => match tvdb.parse() {
                        Ok(t) => client.find_tvdb(t).await?, // the id Jellyfin or TVmaze gave
                        Err(_) => None,
                    },
                    _ => None,
                } {
                    Some(id)
                } else if usable_query(&row.title) {
                    find_id(client, kind, &row.title, row.year).await?
                } else {
                    None
                };
                match id {
                    Some(id) => Ok(Some((client.details(kind, id).await?, id))),
                    None => Err(TmdbError::NotFound),
                }
            }
            ItemKind::Season | ItemKind::Episode => {
                let tv = self.series_tmdb(row).map_err(|_| TmdbError::Parse)?;
                let n = row.numbers.unwrap_or_default();
                if row.kind == ItemKind::Season {
                    let (Some(tv), Some(s)) = (tv, n.season) else {
                        return Ok(None); // the series is matched first
                    };
                    Ok(Some((client.season(tv, s).await?, tv)))
                } else {
                    let (Some(mut s), Some(mut e)) = (n.season, n.episode) else {
                        return Ok(None);
                    };
                    // A file named with an absolute number only: map it to its real season and
                    // episode now (same item id; a number from the file name is never touched).
                    if let (Some(tv), Some(abs)) = (tv, n.abs_episode)
                        && self
                            .env
                            .items
                            .abs_state(row.id)
                            .map_err(|_| TmdbError::Parse)?
                            == Some(false)
                        && let Some(map) = self.abs_map(client, tv).await?
                        && let Some((ms, me)) = map.lookup(abs)
                        && self
                            .env
                            .items
                            .map_abs_episode(row.id, ms, me)
                            .map_err(|_| TmdbError::Parse)?
                    {
                        (s, e) = (ms, me);
                    }
                    // TMDB first; a season it does not know (year seasons like 2026) is not an error.
                    let mut d = match tv {
                        Some(tv) => match client.episode(tv, s, e).await {
                            Ok(d) => Some(d),
                            Err(TmdbError::NotFound) => None,
                            Err(e) => return Err(e),
                        },
                        None => None,
                    };
                    // No usable title there and none worth keeping in the file name: ask TVmaze.
                    let no_title = d.as_ref().is_none_or(|d| d.patch.title.is_none());
                    if no_title && swiftly_naming::is_generic_episode_title(&row.title) {
                        let air = n.air_date.map(date_text);
                        if let Some(t) =
                            self.tvmaze_title(client, row, s, e, air.as_deref()).await?
                        {
                            let d = d.get_or_insert_with(Details::default);
                            d.patch.title = Some(t.title);
                            d.patch.overview = d.patch.overview.take().or(t.overview);
                        }
                    }
                    Ok(d.map(|mut d| {
                        d.poster = d.backdrop.take(); // an episode's still is its primary image
                        (d, tv.unwrap_or_default())
                    }))
                }
            }
            _ => Ok(None),
        }
    }

    fn put_image(
        &self,
        owner: ImageOwner,
        owner_id: Id,
        kind: &str,
        idx: u32,
        source: &str,
        path: &Path,
    ) -> Result<()> {
        let Some(tag) = self.new_tag(owner, owner_id, kind, idx, path)? else {
            return Ok(());
        };
        let d = engine_images::describe(path).map_err(not_a_picture)?;
        self.store_image(owner, owner_id, kind, idx, source, path, tag, d)
    }

    /// The tag of this file, or `None` when it is the picture that is stored already.
    fn new_tag(
        &self,
        owner: ImageOwner,
        owner_id: Id,
        kind: &str,
        idx: u32,
        path: &Path,
    ) -> Result<Option<String>> {
        // Never follow a link: an image must be a plain file.
        let md = fs::symlink_metadata(path).map_err(|_| EngineError::NotFound)?;
        if !md.is_file() {
            return Err(EngineError::NotFound);
        }
        let tag = crate::local::picture_tag(path, &md);
        let path_s = path.to_string_lossy().into_owned();
        let existing = self.env.images.list(owner, owner_id)?;
        if existing
            .iter()
            .any(|i| i.kind == kind && i.idx == idx && i.tag == tag && i.path == path_s)
        {
            return Ok(None);
        }
        Ok(Some(tag))
    }

    #[allow(clippy::too_many_arguments)]
    fn store_image(
        &self,
        owner: ImageOwner,
        owner_id: Id,
        kind: &str,
        idx: u32,
        source: &str,
        path: &Path,
        tag: String,
        d: engine_images::Described,
    ) -> Result<()> {
        self.env.images.set(ImageRow {
            id: Id::from_bytes(
                *blake3::hash(format!("{owner_id}{kind}{idx}").as_bytes())
                    .as_bytes()
                    .first_chunk::<16>()
                    .unwrap_or(&[0; 16]),
            ),
            owner,
            owner_id,
            kind: kind.to_owned(),
            idx,
            source: source.to_owned(),
            path: path.to_string_lossy().into_owned(),
            width: Some(d.width),
            height: Some(d.height),
            blurhash: Some(d.blurhash),
            dominant_rgb: Some(d.dominant_rgb),
            tag,
            fetched_at: self.now(),
        })
    }

    async fn fetch_remote_image(&self, size: &str, remote: &str) -> Option<PathBuf> {
        self.fetch_checked(size, remote).await.ok()
    }

    /// [`Self::fetch_remote_image`] that also says why there is no picture.
    async fn fetch_checked(
        &self,
        size: &str,
        remote: &str,
    ) -> std::result::Result<PathBuf, TmdbError> {
        let client = self.tmdb.as_ref().ok_or(TmdbError::NotFound)?;
        // Checked again right before the join: the name becomes a path inside the cache.
        if !crate::tmdb::valid_image_path(remote) {
            return Err(TmdbError::NotFound);
        }
        let name = remote.trim_start_matches('/');
        let dest = self.env.cache_dir.join("tmdb").join(size).join(name);
        // An empty file is what a power cut or a full disk left.
        if fs::metadata(&dest).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return Ok(dest);
        }
        let bytes = client.download_image(size, remote).await?;
        // Writing up to 20 MB and decoding the picture block; neither runs on a runtime worker.
        tokio::task::spawn_blocking(move || {
            // Two titles may ask for the same picture at the same time.
            let n = PART.fetch_add(1, Ordering::Relaxed);
            let tmp = dest.with_extension(format!("{n}.part"));
            fs::create_dir_all(dest.parent()?).ok()?;
            fs::write(&tmp, &bytes).ok()?;
            fs::rename(&tmp, &dest).ok()?;
            // Refuse what is not a decodable image (SVG, HTML error pages).
            if engine_images::dimensions(&dest).is_err() {
                let _ = fs::remove_file(&dest);
                return None;
            }
            Some(dest)
        })
        .await
        .ok()
        .flatten()
        .ok_or(TmdbError::Parse)
    }

    /// Fetches up to `limit` of the TMDB pictures whose file is gone while their row is there, then
    /// asks again for the titles TMDB did not answer for; true while more are waiting. A refresh
    /// does not do that: a title is refreshed once a week and counts as done with its texts, also
    /// when its picture failed or a restart came in between.
    pub async fn restore_pictures(&self, limit: usize) -> Result<bool> {
        if self.tmdb.is_none() {
            return Ok(false);
        }
        Ok(self.restore_lost(limit).await? || self.ask_waiting(limit).await?)
    }

    /// Longest waiting first. One that fails again rests all of them, so a TMDB that is down gets
    /// one question, and a title that always fails goes to the end.
    async fn ask_waiting(&self, limit: usize) -> Result<bool> {
        for _ in 0..limit {
            let now = self.now();
            if rests(self.waiting_rests.load(Ordering::Relaxed), now) {
                return Ok(false);
            }
            let next = self.waiting(|w| {
                let (id, at) = w.iter().min_by_key(|(id, at)| (**at, **id))?;
                (!rests(*at, now)).then_some(*id)
            })?;
            let Some(id) = next else {
                return Ok(false);
            };
            if self.run_item(id).await? == Outcome::Skipped {
                self.set_waiting(id, None)?; // the title is gone
            }
            if self.waiting(|w| w.contains_key(&id))? {
                self.waiting_rests
                    .store(self.now() + RETRY_AFTER_MS, Ordering::Relaxed);
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn waiting<R>(&self, f: impl FnOnce(&mut HashMap<Id, i64>) -> R) -> Result<R> {
        let mut w = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
        if w.is_none() {
            let all = self.env.settings.list()?;
            let due = all.iter().filter_map(|(k, v)| {
                let id = k.strip_prefix(WAITING_KEY)?.parse::<Id>().ok()?;
                Some((id, v.as_i64()?))
            });
            *w = Some(due.collect());
        }
        Ok(f(w.get_or_insert_default()))
    }

    /// Ask for the title again in ten minutes, or later when TMDB wants that; `None`: answered.
    fn set_waiting(&self, id: Id, rest: Option<Duration>) -> Result<()> {
        let key = format!("{WAITING_KEY}{id}");
        if let Some(rest) = rest {
            let rest = i64::try_from(rest.as_millis()).unwrap_or(i64::MAX);
            let at = self.now().saturating_add(rest.max(RETRY_AFTER_MS));
            self.env.settings.set(&key, at.into(), self.now())?;
            self.waiting(|w| w.insert(id, at))?;
        } else if self.waiting(|w| w.remove(&id))?.is_some() {
            self.env.settings.remove(&key)?;
        }
        Ok(())
    }

    async fn restore_lost(&self, limit: usize) -> Result<bool> {
        for _ in 0..limit {
            let Some(row) = self.lost.next(self.env.images.as_ref(), self.now())? else {
                return Ok(false);
            };
            // `<cache>/tmdb/<size>/<name>`: the place says what to ask for.
            let parts: Option<Vec<String>> = Path::new(&row.path)
                .strip_prefix(self.lost.folder())
                .ok()
                .map(|p| p.iter().map(|c| c.to_string_lossy().into_owned()).collect());
            let Some([size, name]) = parts.as_deref() else {
                continue;
            };
            if row.source == IMPORTED {
                // The old server may be gone: TMDB has one, too.
                self.run_item(row.owner_id).await?;
                continue;
            }
            let remote = format!("/{name}");
            if crate::tmdb::image_url(size, &remote).is_none() {
                continue;
            }
            match self.fetch_checked(size, &remote).await {
                Ok(_) => {}
                Err(e) if e.is_transient() => {
                    tracing::warn!(error = %e, "a lost picture could not be fetched, the rest waits");
                    self.lost.retry_later(row, self.now());
                    return Ok(false);
                }
                // TMDB dropped it: the title picks a new one. A person's comes with the refresh.
                Err(_) if row.owner == ImageOwner::Item => {
                    self.run_item(row.owner_id).await?;
                }
                Err(_) => {}
            }
        }
        Ok(true)
    }

    /// Applies the current image rule to the whole library once: every item whose pictures came
    /// from TMDB is re-picked ([`Self::repick_images`]), then the revision is stored, so it never
    /// runs again. Idempotent and resumable: an error or a stop leaves the marker unset and the
    /// next call starts over (already re-picked items change nothing). Waits while `playing()`
    /// is true and sleeps `gap` between items. `None`: nothing to do (no TMDB, or already done).
    pub async fn apply_image_rule(
        &self,
        playing: Arc<dyn Fn() -> bool + Send + Sync>,
        gap: Duration,
        playing_poll: Duration,
    ) -> Result<Option<u32>> {
        if self.tmdb.is_none() {
            return Ok(None);
        }
        if self
            .env
            .settings
            .get(IMAGE_RULE_KEY)?
            .and_then(|v| v.as_u64())
            >= Some(u64::from(IMAGE_RULE_REV))
        {
            return Ok(None);
        }
        let kinds = ["movie", "series", "season", "episode"];
        let mut seen: std::collections::HashSet<Id> = std::collections::HashSet::new();
        let mut changed = 0u32;
        loop {
            let ids = self.env.meta.pending_meta(
                &kinds,
                i64::MAX,
                u32::try_from(seen.len()).unwrap_or(0) + 100,
            )?;
            let fresh: Vec<Id> = ids.into_iter().filter(|i| !seen.contains(i)).collect();
            if fresh.is_empty() {
                break;
            }
            for id in fresh {
                seen.insert(id);
                while playing() {
                    tokio::time::sleep(playing_poll).await;
                }
                if self.repick_images(id).await? {
                    changed += 1;
                }
                tokio::time::sleep(gap).await;
            }
        }
        self.env.settings.set(
            IMAGE_RULE_KEY,
            serde_json::Value::from(IMAGE_RULE_REV),
            self.now(),
        )?;
        Ok(Some(changed))
    }

    /// One-time re-pick (image rule revision): an item whose pictures came from TMDB gets the
    /// pictures the current rule chooses. Local, embedded and any other source stay untouched.
    /// Returns true when at least one picture changed. A transient TMDB error is an `Err`, so the
    /// caller does not count the pass as complete.
    pub async fn repick_images(&self, id: Id) -> Result<bool> {
        let Some(row) = self.env.items.by_id(id)? else {
            return Ok(false);
        };
        if !matches!(
            row.kind,
            ItemKind::Movie | ItemKind::Series | ItemKind::Season | ItemKind::Episode
        ) || self.tmdb.is_none()
        {
            return Ok(false);
        }
        let mine: Vec<String> = self
            .env
            .images
            .list(ImageOwner::Item, id)?
            .into_iter()
            .filter(|i| i.source == "tmdb" && i.idx == 0)
            .map(|i| i.kind)
            .collect();
        if mine.is_empty() {
            return Ok(false);
        }
        let d = match self.online(&row, None, None).await {
            Ok(Some((d, _))) => d,
            Ok(None) | Err(TmdbError::NotFound) => return Ok(false),
            Err(e) => {
                return if e.is_transient() {
                    Err(EngineError::Invalid {
                        field: "tmdb".into(),
                        message: e.to_string(),
                    })
                } else {
                    Ok(false)
                };
            }
        };
        let mut changed = false;
        for (kind, size, remote) in provider_images(row.kind, &d) {
            let Some(r) = remote else { continue };
            if !mine.iter().any(|k| k == kind) {
                continue;
            }
            // A row may have been replaced by a local file meanwhile: look again right before writing.
            let still_tmdb = self
                .env
                .images
                .list(ImageOwner::Item, id)?
                .iter()
                .any(|i| i.kind == kind && i.idx == 0 && i.source == "tmdb");
            if !still_tmdb {
                continue;
            }
            if let Some(p) = self.fetch_remote_image(size, r).await {
                let before = self.env.images.list(ImageOwner::Item, id)?;
                if before
                    .iter()
                    .any(|i| i.kind == kind && i.path == p.to_string_lossy())
                {
                    continue;
                }
                if self
                    .put_image(ImageOwner::Item, id, kind, 0, "tmdb", &p)
                    .is_ok()
                {
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// Fills one item. Idempotent.
    pub async fn run_item(&self, id: Id) -> Result<Outcome> {
        self.run_inner(id, None, false).await
    }

    /// Like [`Self::run_item`], but of the pictures only the poster is fetched now;
    /// [`Self::fetch_rest`] gets the others.
    pub async fn run_poster(&self, id: Id) -> Result<Outcome> {
        self.run_inner(id, None, true).await
    }

    /// Only the NFO files of these titles, before anything else is known about them: who may see a
    /// title hangs on its tags and its rating.
    pub fn read_first(&self, ids: &[Id]) -> Result<()> {
        let mut reads = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(row) = self.env.items.by_id(*id)? {
                let found = self.read_nfo(&row, &self.locate(&row)?);
                reads.push((*id, self.first_read(&row, &found)?));
            }
        }
        self.env.meta.first_read(reads).map(|_| ())
    }

    fn first_read(&self, row: &ItemRow, found: &Found) -> Result<FirstRead> {
        let tags = match &found.nfo {
            None => None,
            Some(nfo) => {
                let mut tags = crate::sanitize::names(&nfo.tags);
                if nfo.cut_off {
                    // What is not in it may come yet: it opens nothing.
                    tags.extend(self.env.meta.values(row.id, FILE_TAG)?);
                }
                Some(tags)
            }
        };
        Ok(FirstRead {
            tags,
            rating: found
                .nfo
                .as_ref()
                .and_then(|n| n.to_patch().official_rating),
            rating_to_come: self.looks_up_rating(row)
                && (self.tmdb.is_some() || self.net_later.load(Ordering::Relaxed)),
            failed: found.failed.map(str::to_owned),
        })
    }

    /// The others have the rating of what they lie in.
    fn looks_up_rating(&self, row: &ItemRow) -> bool {
        matches!(row.kind, ItemKind::Movie | ItemKind::Series)
    }

    /// For a job without a net of its own: another one with it comes after this one.
    pub fn with_net_later(self, yes: bool) -> Self {
        self.net_later.store(yes, Ordering::Relaxed);
        self
    }

    async fn run_inner(&self, id: Id, forced: Option<i64>, poster_only: bool) -> Result<Outcome> {
        // What an earlier run left for later is looked up again here.
        self.rest().retain(|r| r.title != id);
        let Some(row) = self.env.items.by_id(id)? else {
            return Ok(Outcome::Skipped);
        };
        if !matches!(
            row.kind,
            ItemKind::Movie
                | ItemKind::Series
                | ItemKind::Season
                | ItemKind::Episode
                | ItemKind::Album
                | ItemKind::Artist
        ) {
            return Ok(Outcome::Skipped);
        }
        let now = self.now();
        let loc = self.locate(&row)?;
        let found = self.read_nfo(&row, &loc);
        let first = self.first_read(&row, &found)?;
        let rated = !self.env.meta.first_read(vec![(id, first)])?.is_empty();
        let nfo = found.nfo;
        let mut patch = nfo.as_ref().map(Nfo::to_patch).unwrap_or_default();
        let mut online = false;
        let mut deferred = false;
        let mut rating_open = false;
        let mut details: Option<(Details, i64)> = None;
        // TMDB did not answer for the title or for one of its pictures: how long it wants to rest.
        let mut unanswered: Option<Duration> = None;
        let st = self.state(&id);
        let ask = self.tmdb.is_some()
            && (forced.is_some()
                || !st.blocked(now)
                || self.waiting(|w| w.get(&id).is_some_and(|at| !rests(*at, now)))?);
        if ask {
            match self.online(&row, nfo.as_ref(), forced).await {
                Ok(Some((d, tmdb_id))) => {
                    online = true;
                    rating_open = d.unread;
                    if d.unread {
                        // The title is filled; the age rating or the ids are asked for again, ever
                        // more rarely.
                        let again = st.after_failure(now, None);
                        unanswered = Some(crate::backoff::retry_delay(again.failures));
                        self.set_state(&id, again);
                    } else {
                        self.set_state(&id, MetaState::default());
                    }
                    if row.kind == ItemKind::Movie || row.kind == ItemKind::Series {
                        // A match fixed by hand stays fixed: a refresh never lowers it.
                        let fixed_here = self.env.refs.list(id)?.iter().any(|r| {
                            r.provider == Provider::Tmdb
                                && r.confidence >= Some(1.0)
                                && r.external_id == tmdb_id.to_string()
                        });
                        let conf = if forced.is_some() || fixed_here {
                            1.0
                        } else {
                            0.9
                        };
                        self.env.refs.set(ProviderRef {
                            item_id: id,
                            provider: Provider::Tmdb,
                            external_id: tmdb_id.to_string(),
                            confidence: Some(conf),
                            fetched_at: now,
                        })?;
                    }
                    patch = overlay(patch, d.patch.clone());
                    details = Some((d, tmdb_id));
                }
                Ok(None) => {}
                Err(TmdbError::NotFound) => {
                    self.set_state(&id, MetaState::after_no_match(now));
                    tracing::info!(title = %row.title, kind = ?row.kind, "TMDB has no such title");
                }
                Err(e) => {
                    let ra = e.retry_after();
                    let again = st.after_failure(now, ra);
                    self.set_state(&id, again);
                    unanswered = Some(if e.is_transient() {
                        ra.unwrap_or_default()
                    } else {
                        crate::backoff::retry_delay(again.failures)
                    });
                    deferred = true;
                    tracing::warn!(
                        title = %row.title, kind = ?row.kind, error = %e,
                        "tmdb call failed, will retry later"
                    );
                }
            }
        } else if self.tmdb.is_some() {
            deferred = true;
        }
        // TMDB did not say this time which trailers there are: the known ones stay beside the NFO's.
        if self.tmdb.is_some()
            && patch.trailers.is_some()
            && details
                .as_ref()
                .is_none_or(|(d, _)| d.patch.trailers.is_none())
        {
            let known = self.env.meta.values(id, NetTrailer::VALUE_KIND)?;
            let known = known.iter().filter_map(|v| NetTrailer::from_value(v));
            patch.trailers = crate::trailers::join(patch.trailers, Some(known.collect()));
        }
        crate::sanitize::sanitize(&mut patch);
        // From here on the title counts as done: note first what is still open, a restart may come
        // before its pictures.
        if unanswered.is_some() || details.is_some() {
            self.set_waiting(id, Some(unanswered.unwrap_or_default()))?;
        }
        let mut fields = self.env.meta.apply_meta(id, patch, now)?;
        let rating = engine_domain::meta::field::OFFICIAL_RATING;
        if rated && !fields.iter().any(|f| f == rating) {
            fields.push(rating.to_owned());
        }
        let mut left: Vec<Wanted> = Vec::new();
        // Images: local files win; then provider images for the kinds still missing; frame grabs stay otherwise.
        let mut locals: Vec<LocalImage> = Vec::new();
        for (i, d) in loc.dirs.iter().enumerate() {
            let scope = match row.kind {
                ItemKind::Movie => Scope::Movie,
                ItemKind::Episode => Scope::Episode,
                ItemKind::Season => Scope::Season {
                    number: row.numbers.and_then(|n| n.season).unwrap_or(0),
                    // folder.jpg is the season's only inside a folder that is named like a season
                    generic: i == 0
                        && d.file_name().is_some_and(|n| {
                            swiftly_naming::parse_season_dir(&n.to_string_lossy()).is_some()
                        }),
                },
                _ => Scope::Folder,
            };
            let found = discover(d, loc.stem.as_deref(), scope);
            if !found.is_empty() {
                locals = found;
                break;
            }
        }
        let stored = self.env.images.list(ImageOwner::Item, id)?;
        // What came along from the old server is there already, nothing has to be fetched for it.
        let imported: Vec<String> = stored
            .iter()
            .filter(|i| i.source == IMPORTED && Path::new(&i.path).is_file())
            .map(|i| i.kind.clone())
            .collect();
        // A picture an administrator chose by hand stays through every refresh.
        let chosen: Vec<(String, u32)> = stored
            .into_iter()
            .filter(|i| i.source == "user")
            .map(|i| (i.kind, i.idx))
            .collect();
        for l in &locals {
            if chosen.iter().any(|(k, n)| *n == l.idx && k == l.kind) {
                continue;
            }
            if let Err(e) = self.put_image(ImageOwner::Item, id, l.kind, l.idx, "local", &l.path) {
                tracing::warn!(error = %e, "skipping local image");
            }
        }
        if let Some((d, _)) = &details {
            let have =
                |k: &str| locals.iter().any(|l| l.kind == k) || imported.iter().any(|i| i == k);
            let wanted: Vec<_> = d
                .patch
                .people
                .iter()
                .flatten()
                .filter_map(|c| Some((c.tmdb_id?, c.profile.clone()?)))
                .collect();
            let mut downloads = Vec::new();
            for (kind, size, remote) in provider_images(row.kind, d) {
                let skip = have(kind)
                    || chosen.iter().any(|(k, n)| *n == 0 && k == kind)
                    || (row.kind == ItemKind::Episode && kind == "backdrop");
                let (false, Some(r)) = (skip, remote) else {
                    continue;
                };
                downloads.push(Wanted {
                    owner: ImageOwner::Item,
                    id,
                    kind,
                    size,
                    remote: r.to_owned(),
                });
            }
            // Portraits of the first cast members.
            let people = self.env.meta.people(id)?;
            let later = matches!(row.kind, ItemKind::Season | ItemKind::Episode);
            for pv in people.iter().take(if later { usize::MAX } else { 12 }) {
                let Some((_, remote)) = wanted.iter().find(|(t, _)| Some(*t) == pv.tmdb_id) else {
                    continue;
                };
                if later {
                    if self
                        .env
                        .images
                        .list(ImageOwner::Person, pv.person_id)?
                        .is_empty()
                    {
                        self.portraits
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .insert(pv.person_id, remote.clone());
                    }
                    continue;
                }
                let person = pv.person_id;
                downloads.push(Wanted {
                    owner: ImageOwner::Person,
                    id: person,
                    kind: "primary",
                    size: "w185",
                    remote: remote.clone(),
                });
            }
            if poster_only {
                left = downloads
                    .extract_if(.., |w| w.owner != ImageOwner::Item || w.kind != "primary")
                    .collect();
            }
            // Side by side: one after the other they are most of the time a title takes.
            let downloads = downloads.iter().map(|w| self.take_picture(w)).collect();
            for (owner, open) in together(downloads, PICTURES_AT_ONCE).await {
                // A title without its picture is asked for again, a face comes with the refresh.
                if owner == ImageOwner::Item {
                    unanswered = unanswered.max(open);
                }
            }
        }
        if !left.is_empty() {
            self.set_waiting(id, Some(unanswered.unwrap_or_default()))?;
            self.rest().push_back(Rest {
                title: id,
                open: unanswered,
                pictures: left,
            });
        } else if ask {
            self.set_waiting(id, unanswered)?;
        }
        if self.looks_up_rating(&row) {
            if self.tmdb.is_none() {
                if self.net_later.load(Ordering::Relaxed) {
                    self.env.meta.rating_read(id, Some("rating"))?;
                }
            } else if ask {
                let why = (deferred || rating_open).then_some("rating");
                self.env.meta.rating_read(id, why)?;
            } else if st.negative {
                self.env.meta.rating_read(id, None)?;
            }
        }
        if deferred && fields.is_empty() && !online {
            return Ok(Outcome::Deferred);
        }
        if !online && self.tmdb.is_some() && self.state(&id).negative && fields.is_empty() {
            return Ok(Outcome::NoMatch);
        }
        Ok(Outcome::Updated { fields, online })
    }

    /// Fetches one picture and stores it at once, so the first one shows while others still load.
    /// When TMDB did not answer: how long it wants to be left alone.
    async fn take_picture(&self, w: &Wanted) -> (ImageOwner, Option<Duration>) {
        let open = match self.fetch_checked(w.size, &w.remote).await {
            Ok(p) => {
                let _ = self.put_fetched(w, p).await;
                None
            }
            Err(e) if e.is_transient() => {
                tracing::warn!(error = %e, "a picture failed, will retry later");
                Some(e.retry_after().unwrap_or_default())
            }
            Err(_) => None,
        };
        (w.owner, open)
    }

    /// [`Self::put_image`] for a picture from TMDB, decoded beside the runtime: several titles are
    /// fetched at the same time and none waits for the picture of another to be read.
    async fn put_fetched(&self, w: &Wanted, path: PathBuf) -> Result<()> {
        let Some(tag) = self.new_tag(w.owner, w.id, w.kind, 0, &path)? else {
            return Ok(());
        };
        let of = path.clone();
        let d = tokio::task::spawn_blocking(move || engine_images::describe(&of))
            .await
            .map_err(|e| EngineError::Io(e.to_string()))?
            .map_err(not_a_picture)?;
        self.store_image(w.owner, w.id, w.kind, 0, "tmdb", &path, tag, d)
    }

    /// Takes over the pictures Jellyfin fetched itself (`<config>/metadata/library`): they are on the
    /// disk, so nobody waits for TMDB. `same`: its films and series and what they are here. First
    /// every poster in the order people see them, then backdrops and logos. What a title has already
    /// stays. Answers how many were taken. It reads and decodes files: not for a runtime.
    pub fn take_over(&self, library: &Path, same: &[(Id, Id)]) -> Result<u32> {
        let library = fs::canonicalize(library).map_err(|_| EngineError::NotFound)?;
        let order = self.env.meta.without_poster(i64::MAX, u32::MAX)?;
        let place: HashMap<Id, usize> = order.iter().enumerate().map(|(n, id)| (*id, n)).collect();
        let mut same: Vec<&(Id, Id)> = same.iter().collect();
        same.sort_by_key(|(_, here)| place.get(here).copied().unwrap_or(usize::MAX));
        let mut taken = 0;
        for (kind, names) in JELLYFIN_PICTURES {
            for (there, here) in &same {
                let has = |i: &ImageRow| {
                    i.kind == kind
                        && i.idx == 0
                        // A poster TMDB chose is nobody's choice: the one people know wins.
                        && !["generated", "tmdb"].contains(&i.source.as_str())
                        && Path::new(&i.path).is_file()
                };
                if self
                    .env
                    .images
                    .list(ImageOwner::Item, *here)?
                    .iter()
                    .any(has)
                {
                    continue;
                }
                let id: String = there
                    .as_bytes()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                let dir = library.join(id.get(..2).unwrap_or_default()).join(&id);
                if let Some(file) = jellyfin_picture(&library, &dir, names)
                    && self.copy_imported(*here, kind, &file).is_some()
                {
                    taken += 1;
                }
            }
        }
        Ok(taken)
    }

    /// The copy lies beside the pictures from TMDB; the folder of Jellyfin may go away.
    fn copy_imported(&self, id: Id, kind: &str, file: &Path) -> Option<()> {
        engine_images::check_original(file).ok()?;
        let ext = file.extension()?.to_str()?.to_lowercase();
        let dir = self.lost.folder().join(IMPORTED);
        let dest = dir.join(format!("{id}-{kind}.{ext}"));
        let n = PART.fetch_add(1, Ordering::Relaxed);
        let tmp = dest.with_extension(format!("{n}.part"));
        fs::create_dir_all(&dir).ok()?;
        fs::copy(file, &tmp).ok()?;
        fs::rename(&tmp, &dest).ok()?;
        self.put_image(ImageOwner::Item, id, kind, 0, IMPORTED, &dest)
            .ok()
    }

    fn rest(&self) -> std::sync::MutexGuard<'_, std::collections::VecDeque<Rest>> {
        self.rest.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Films and series with their texts and posters, [`TITLES_AT_ONCE`] at the same time. `next` is
    /// asked whenever one is done, so what somebody looks at meanwhile comes right after. `done`
    /// hears of each title, `None`: it failed.
    pub async fn run_posters(
        self: &std::sync::Arc<Self>,
        mut next: impl FnMut() -> Option<Id>,
        mut done: impl FnMut(Option<Outcome>),
    ) where
        T: Send + Sync + 'static,
    {
        let mut running = tokio::task::JoinSet::new();
        loop {
            while running.len() < TITLES_AT_ONCE
                && let Some(id) = next()
            {
                let job = std::sync::Arc::clone(self);
                running.spawn(async move { (id, job.run_poster(id).await) });
            }
            match running.join_next().await {
                None => return,
                Some(Ok((_, Ok(o)))) => done(Some(o)),
                Some(Ok((id, Err(e)))) => {
                    tracing::warn!(item = %id, error = %e, "metadata failed for an item");
                    done(None);
                }
                Some(Err(e)) => {
                    tracing::error!(error = %e, "metadata task panicked");
                    done(None);
                }
            }
        }
    }

    /// Fetches what [`Self::run_poster`] left of up to `titles` titles: backdrops and logos, then
    /// people. False when none is left.
    pub async fn fetch_rest(&self, titles: usize) -> Result<bool> {
        let mut batch: Vec<Rest> = {
            let mut all = self.rest();
            let n = titles.min(all.len());
            all.drain(..n).collect()
        };
        if batch.is_empty() {
            return Ok(false);
        }
        let mut pictures = Vec::new();
        for (n, r) in batch.iter_mut().enumerate() {
            for w in std::mem::take(&mut r.pictures) {
                // Chosen by hand or found beside the file in the meantime: that one stays.
                let kept = w.owner == ImageOwner::Item
                    && self
                        .env
                        .images
                        .list(w.owner, w.id)?
                        .iter()
                        .any(|i| i.kind == w.kind && i.idx == 0 && i.source != "tmdb");
                if !kept {
                    pictures.push((n, w));
                }
            }
        }
        pictures.sort_by_key(|(_, w)| w.owner != ImageOwner::Item);
        let all = pictures
            .iter()
            .map(|(n, w)| async move { (*n, self.take_picture(w).await) })
            .collect();
        for (n, (owner, open)) in together(all, PICTURES_AT_ONCE).await {
            if owner == ImageOwner::Item
                && let Some(r) = batch.get_mut(n)
            {
                r.open = r.open.max(open);
            }
        }
        for r in batch {
            self.set_waiting(r.title, r.open)?;
        }
        Ok(true)
    }

    async fn put_portrait(&self, person: Id, remote: &str) {
        if let Some(p) = self.fetch_remote_image("w185", remote).await {
            let _ = self.put_image(ImageOwner::Person, person, "primary", 0, "tmdb", &p);
        }
    }

    /// Fetches up to `limit` of the portraits that seasons and episodes left for later. False
    /// when none is left. After a restart the list is empty; the weekly refresh fills it again.
    pub async fn fetch_portraits(&self, limit: usize) -> Result<bool> {
        for _ in 0..limit {
            let next = {
                let mut m = self.portraits.lock().unwrap_or_else(|p| p.into_inner());
                let id = m.keys().next().copied();
                id.and_then(|id| m.remove_entry(&id))
            };
            let Some((person, remote)) = next else {
                return Ok(false);
            };
            if self.env.images.list(ImageOwner::Person, person)?.is_empty() {
                self.put_portrait(person, &remote).await;
            }
        }
        Ok(true)
    }

    /// Runs up to `limit` items that have no metadata yet (or older than `older_than_ms`).
    pub async fn run_pending(&self, limit: u32, older_than_ms: i64) -> Result<Vec<(Id, Outcome)>> {
        let ids = self.env.meta.pending_meta(
            &["movie", "series", "season", "episode", "album", "artist"],
            older_than_ms,
            limit,
        )?;
        let mut out = Vec::new();
        for id in ids {
            out.push((id, self.run_item(id).await?));
        }
        Ok(out)
    }

    /// Search by hand (Identify dialog).
    pub async fn search_remote(
        &self,
        kind: Kind,
        name: &str,
        year: Option<i32>,
    ) -> std::result::Result<Vec<crate::tmdb::SearchHit>, TmdbError> {
        match &self.tmdb {
            Some(c) if usable_query(name) => c.search(kind, name, year).await,
            _ => Ok(Vec::new()),
        }
    }

    /// Fixes the match to `tmdb_id` and refreshes the item, ignoring the negative cache. The
    /// match is then locked: no automatic refresh and no rescan moves the item to another id.
    /// Pictures of the old match (provider or hand-chosen) are dropped, the new ones fetched.
    /// Fields an administrator edited by hand (`locked_fields`) keep their values.
    pub async fn identify(&self, id: Id, tmdb_id: i64) -> Result<Outcome> {
        let Some(row) = self.env.items.by_id(id)? else {
            return Err(EngineError::NotFound);
        };
        let Some(kind) = kind_of(row.kind) else {
            return Err(EngineError::invalid(
                "id",
                "only movies and series can be matched",
            ));
        };
        let Some(client) = &self.tmdb else {
            return Err(EngineError::invalid(
                "provider",
                "no metadata provider is configured",
            ));
        };
        // Look the id up first: a wrong id must not cost the item its pictures.
        let (l, c) = self.library_lang(row.library_id);
        let d = crate::tmdb::with_library_lang(l, c, client.details(kind, tmdb_id));
        let d = d.await.map_err(|e| match e {
            TmdbError::NotFound => EngineError::invalid("id", "the provider does not know this id"),
            e => EngineError::Invalid {
                field: "tmdb".into(),
                message: e.to_string(),
            },
        })?;
        let keep: Vec<_> = self
            .env
            .images
            .list(ImageOwner::Item, id)?
            .into_iter()
            .filter(|i| {
                !(i.idx == 0
                    && matches!(i.source.as_str(), "tmdb" | "user")
                    && provider_images(row.kind, &d)
                        .iter()
                        .any(|(k, _, _)| *k == i.kind))
            })
            .collect();
        self.env.images.delete_for_owner(ImageOwner::Item, id)?;
        for i in keep {
            self.env.images.set(i)?;
        }
        self.run_inner(id, Some(tmdb_id), false).await
    }

    /// Seasons and episodes below a series (they follow a new match of the series).
    pub fn descendants(&self, series: Id) -> Result<Vec<Id>> {
        Ok(self
            .env
            .items
            .query(&engine_domain::ItemQuery {
                parent: Some(series),
                recursive: true,
                kinds: vec![ItemKind::Season, ItemKind::Episode],
                limit: engine_domain::ItemQuery::MAX_LIMIT,
                ..Default::default()
            })?
            .items
            .into_iter()
            .map(|r| r.id)
            .collect())
    }

    /// The pictures TMDB has for the matched item, for one kind (`primary`, `backdrop`, `logo`;
    /// empty = all). `Ok(empty)` without a provider or a match.
    pub async fn remote_images(&self, id: Id, kind: &str) -> Result<Vec<crate::tmdb::ImageHit>> {
        let Some(row) = self.env.items.by_id(id)? else {
            return Err(EngineError::NotFound);
        };
        let (Some(client), Some(k)) = (&self.tmdb, kind_of(row.kind)) else {
            return Ok(Vec::new());
        };
        let tmdb = row
            .provider_ids
            .iter()
            .find(|(p, _)| *p == Provider::Tmdb)
            .and_then(|(_, v)| v.parse::<i64>().ok());
        let Some(tmdb) = tmdb else {
            return Ok(Vec::new());
        };
        let all = client
            .images(k, tmdb)
            .await
            .map_err(|e| EngineError::Invalid {
                field: "tmdb".into(),
                message: e.to_string(),
            })?;
        Ok(all
            .into_iter()
            .filter(|h| kind.is_empty() || h.kind == kind)
            .collect())
    }

    /// Takes one TMDB picture (`path` like `/abc.jpg`) as the item's picture of `kind` and locks
    /// it against refreshes (source `user`). Only the fixed image host is ever contacted.
    pub async fn set_remote_image(&self, id: Id, kind: &str, path: &str) -> Result<()> {
        let size = match kind {
            "primary" => "original",
            "backdrop" => "w1280",
            "logo" => "w500",
            _ => return Err(EngineError::invalid("type", "Primary, Backdrop or Logo")),
        };
        let Some(row) = self.env.items.by_id(id)? else {
            return Err(EngineError::NotFound);
        };
        if kind_of(row.kind).is_none() {
            return Err(EngineError::invalid(
                "id",
                "only movies and series take a chosen picture",
            ));
        }
        if !crate::tmdb::valid_image_path(path) {
            return Err(EngineError::invalid("imageUrl", "not a TMDB picture"));
        }
        let Some(p) = self.fetch_remote_image(size, path).await else {
            return Err(EngineError::invalid(
                "imageUrl",
                "the picture could not be fetched",
            ));
        };
        self.put_image(ImageOwner::Item, id, kind, 0, "user", &p)
    }
}

/// Blocking adapter for `engine_domain::Identifier` (called from `spawn_blocking` workers).
pub struct BlockingIdentifier<T> {
    pub job: Arc<MetaJob<T>>,
    pub handle: tokio::runtime::Handle,
}

impl<T: HttpTransport + 'static> engine_domain::Identifier for BlockingIdentifier<T> {
    fn search(
        &self,
        kind: &str,
        name: &str,
        year: Option<i32>,
    ) -> Result<Vec<engine_domain::RemoteHit>> {
        let k = if kind.eq_ignore_ascii_case("series") || kind.eq_ignore_ascii_case("tv") {
            Kind::Tv
        } else {
            Kind::Movie
        };
        let hits = self
            .handle
            .block_on(self.job.search_remote(k, name, year))
            .map_err(|e| EngineError::Db(format!("provider: {e}")))?;
        Ok(hits
            .into_iter()
            .map(|h| engine_domain::RemoteHit {
                provider: Provider::Tmdb,
                external_id: h.id.to_string(),
                title: h.title,
                year: h.year,
                overview: None,
                kind: None,
            })
            .collect())
    }

    fn identify(&self, item: Id, provider: Provider, external_id: &str) -> Result<()> {
        if provider != Provider::Tmdb {
            return Err(EngineError::Invalid {
                field: "provider".into(),
                message: "only tmdb".into(),
            });
        }
        let id: i64 = external_id.parse().map_err(|_| EngineError::Invalid {
            field: "id".into(),
            message: "not a number".into(),
        })?;
        self.handle.block_on(self.job.identify(item, id))?;
        // A series: its seasons and episodes follow the new match in the background.
        if let Ok(kids) = self.job.descendants(item)
            && !kids.is_empty()
        {
            let job = Arc::clone(&self.job);
            self.handle.spawn(async move {
                for k in kids {
                    let _ = job.run_item(k).await;
                }
            });
        }
        Ok(())
    }

    fn remote_images(&self, item: Id, kind: &str) -> Result<Vec<engine_domain::RemoteImage>> {
        let k = match kind.to_ascii_lowercase().as_str() {
            "primary" | "poster" => "primary",
            "backdrop" => "backdrop",
            "logo" => "logo",
            "" => "",
            _ => return Ok(Vec::new()),
        };
        let hits = self.handle.block_on(self.job.remote_images(item, k))?;
        Ok(hits
            .into_iter()
            .map(|h| {
                let thumb = match h.kind {
                    "backdrop" => "w300",
                    "logo" => "w185",
                    _ => "w342",
                };
                let full = match h.kind {
                    "backdrop" => "w1280",
                    "logo" => "w500",
                    _ => "original",
                };
                engine_domain::RemoteImage {
                    kind: h.kind.to_owned(),
                    url: format!("https://{}/t/p/{full}{}", crate::tmdb::IMAGE_HOST, h.path),
                    thumb_url: format!("https://{}/t/p/{thumb}{}", crate::tmdb::IMAGE_HOST, h.path),
                    width: h.width,
                    height: h.height,
                    language: h.language,
                    rating: Some(h.rating),
                    votes: Some(h.votes),
                }
            })
            .collect())
    }

    fn set_remote_image(&self, item: Id, kind: &str, url: &str) -> Result<()> {
        let k = match kind.to_ascii_lowercase().as_str() {
            "primary" | "poster" => "primary",
            "backdrop" => "backdrop",
            "logo" => "logo",
            _ => return Err(EngineError::invalid("type", "Primary, Backdrop or Logo")),
        };
        // Only a URL of the fixed image host in the exact shape `remote_images` hands out.
        let bad = || EngineError::invalid("imageUrl", "not a TMDB picture");
        let u = swiftly_net::Url::parse(url).map_err(|_| bad())?;
        let segs: Vec<&str> = u.path_segments().ok_or_else(bad)?.collect();
        if u.scheme() != "https"
            || u.host_str() != Some(crate::tmdb::IMAGE_HOST)
            || u.port().is_some()
            || !u.username().is_empty()
            || u.query().is_some()
            || segs.len() != 4
            || segs[..2] != ["t", "p"]
        {
            return Err(bad());
        }
        let path = format!("/{}", segs[3]);
        self.handle
            .block_on(self.job.set_remote_image(item, k, &path))
    }
}

#[allow(dead_code)]
/// So many pictures of one title are fetched at the same time.
const PICTURES_AT_ONCE: usize = 6;
/// The `source` of pictures taken over from the server somebody moved from.
pub const IMPORTED: &str = "import";
/// Films and series that get their texts and poster at the same time. The client keeps the rate.
const TITLES_AT_ONCE: usize = 8;

/// Number of the next unfinished picture file.
static PART: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Runs all of them, at most `at_once` at the same time; the answers come as they are ready.
async fn together<F: Future>(all: Vec<F>, at_once: usize) -> Vec<F::Output> {
    let mut waiting = all.into_iter();
    let mut running: Vec<std::pin::Pin<Box<F>>> = Vec::new();
    let mut done = Vec::new();
    std::future::poll_fn(move |cx| {
        loop {
            while running.len() < at_once.max(1)
                && let Some(f) = waiting.next()
            {
                running.push(Box::pin(f));
            }
            let before = done.len();
            running.retain_mut(|f| match f.as_mut().poll(cx) {
                std::task::Poll::Ready(x) => {
                    done.push(x);
                    false
                }
                std::task::Poll::Pending => true,
            });
            if running.is_empty() && waiting.len() == 0 {
                return std::task::Poll::Ready(std::mem::take(&mut done));
            }
            if done.len() == before {
                return std::task::Poll::Pending;
            }
        }
    })
    .await
}

const _RETRY: Duration = Duration::from_secs(0);

/// Searches by the full name, then by its head part, each with the year and then without it.
/// When the provider's language finds nothing, the same searches run in English (a folder with
/// the English title of a German show), and last the aliases of the best hits of the year are
/// compared with the name. A hit of the same name from another year ("Nosferatu" of 2024 for the
/// folder "Nosferatu (1922)") only counts when none of that finds one of the asked year.
pub(crate) async fn find_id<T: HttpTransport>(
    client: &TmdbClient<T>,
    kind: Kind,
    title: &str,
    year: Option<i32>,
) -> std::result::Result<Option<i64>, TmdbError> {
    let years: Vec<Option<i32>> = if year.is_some() {
        vec![year, None]
    } else {
        vec![None]
    };
    let mut variants = crate::matcher::query_variants(title);
    variants.retain(|q| crate::matcher::usable_query(q));
    if variants.is_empty() {
        return Ok(None);
    }
    // One search per (language, text, year) in a run: the alias step reuses the first one.
    type Slot<'a> = (Option<&'a str>, String, Option<i32>);
    let mut cache: HashMap<Slot<'_>, Vec<crate::tmdb::SearchHit>> = HashMap::new();
    let mut languages = vec![None];
    if client.wants_fallback() {
        languages.push(Some("en-US"));
    }
    let mut other_year = None;
    for lang in languages {
        for q in &variants {
            for y in &years {
                let slot = (lang, q.clone(), *y);
                if !cache.contains_key(&slot) {
                    let found = match lang {
                        Some(l) => client.search_in(l, kind, q, *y).await?,
                        None => client.search(kind, q, *y).await?,
                    };
                    cache.insert(slot.clone(), found);
                }
                let hits = &cache[&slot];
                if let Some(p) = pick(hits, q, year) {
                    return Ok(Some(p.id));
                }
                if other_year.is_none() {
                    other_year = pick(hits, q, *y).map(|p| p.id);
                }
            }
        }
    }
    // Aliases: only for a name with a year, and only the first few hits of that year.
    if let (Some(y), Some(q)) = (year, variants.first()) {
        let slot = (None, q.clone(), Some(y));
        let hits = match cache.remove(&slot) {
            Some(h) => h,
            None => client.search(kind, q, Some(y)).await?,
        };
        for h in hits.iter().filter(|h| h.year == Some(y)).take(3) {
            let alts = client.alternative_titles(kind, h.id).await?;
            if alts.iter().any(|a| crate::matcher::same_title(a, q)) {
                return Ok(Some(h.id));
            }
        }
    }
    // Last: TMDB does not know the folder's name at all (an English or release name of a German
    // show). TVmaze lists such names as aliases and gives the TheTVDB id, which TMDB resolves.
    if kind == Kind::Tv
        && let Some(q) = variants.first()
        && let Some(id) = via_tvmaze(client, q, year).await?
    {
        return Ok(Some(id));
    }
    Ok(other_year)
}

async fn via_tvmaze<T: HttpTransport>(
    client: &TmdbClient<T>,
    title: &str,
    year: Option<i32>,
) -> std::result::Result<Option<i64>, TmdbError> {
    let shows = client.tvmaze_shows(title).await?;
    let Some(s) = crate::matcher::pick_tvmaze(&shows, title, year) else {
        return Ok(None);
    };
    if let Some(tvdb) = s.tvdb
        && let Some(id) = client.find_tvdb(tvdb).await?
    {
        return Ok(Some(id));
    }
    if let Some(imdb) = &s.imdb
        && let Some((Kind::Tv, id)) = client.find_imdb(imdb).await?
    {
        return Ok(Some(id));
    }
    Ok(None)
}

/// The provider pictures of an item with the size to download: posters at the original (their
/// download is capped at 20 MB and decoded under the 50 MP guard), an episode's still at w780,
/// backdrops at w1280, logos at w500.
fn provider_images(kind: ItemKind, d: &Details) -> [(&'static str, &'static str, Option<&str>); 3] {
    [
        (
            "primary",
            if kind == ItemKind::Episode {
                "w780"
            } else {
                "original"
            },
            d.poster.as_deref(),
        ),
        ("backdrop", "w1280", d.backdrop.as_deref()),
        ("logo", "w500", d.logo.as_deref()),
    ]
}
