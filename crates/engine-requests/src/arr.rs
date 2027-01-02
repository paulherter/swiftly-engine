//! Radarr v3 and Sonarr v3 clients. Generic over `HttpTransport`, so tests replay recorded JSON
//! and production uses `net::ArrTransport` (one origin, no redirects, capped answers).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;

use engine_domain::requests::{ArrKind, ArrService};
use serde_json::{Value, json};
use swiftly_net::{HttpRequest, HttpTransport, Method, Url};

use crate::net::{ArrTransport, parse_base_url};
use crate::service::file_delete::{Doomed, Quiet};

mod files;
pub(crate) use files::unix_of;
pub use files::{
    DiskRow, DownloadRow, EpisodeRow, ExtraRow, FileRow, HistoryRow, Holding, Home, Lying, Reading,
};

pub(crate) mod tagging;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArrError {
    #[error("can not reach the service: {0}")]
    Network(String),
    #[error("the service refused the API key")]
    Unauthorized,
    #[error("not found")]
    NotFound,
    #[error("the service answered with a redirect, which is never followed")]
    Redirected,
    #[error("the service answered {0}: {1}")]
    Http(u16, String),
    #[error("the answer is not usable")]
    Parse,
    #[error("{0}")]
    Invalid(String),
    #[error("not supported by this service")]
    Unsupported,
    /// Taken, but not in effect yet: worth another try in a moment.
    #[error("not done yet: {0}")]
    Unfinished(String),
    /// The service answers, but no longer has the title (neither the number nor the TMDB or TVDB id).
    #[error("the service no longer has this title")]
    Gone,
}

impl ArrError {
    /// The service may have done what it was asked for: only its answer is missing or unusable.
    pub fn may_be_done(&self) -> bool {
        match self {
            ArrError::Network(_) | ArrError::Parse | ArrError::Unfinished(_) => true,
            ArrError::Http(code, _) => *code >= 500 || *code == 408,
            ArrError::Unauthorized
            | ArrError::NotFound
            | ArrError::Redirected
            | ArrError::Invalid(_)
            | ArrError::Unsupported
            | ArrError::Gone => false,
        }
    }

    /// Something else may have answered in the place of the service, as a proxy does while the service is away: a page
    /// that is no JSON, "404" or a way to another address. Whether that is so, [`ArrApi::status`] tells.
    pub fn may_be_a_proxy(&self) -> bool {
        matches!(
            self,
            ArrError::Parse | ArrError::NotFound | ArrError::Redirected
        )
    }

    /// The sentence an admin sees in the settings (German, no transport details).
    pub fn user_text(&self) -> String {
        match self {
            ArrError::Network(_) => {
                "Keine Verbindung. Stimmt die Adresse und läuft der Dienst?".into()
            }
            ArrError::Unauthorized => "Der API-Schlüssel stimmt nicht.".into(),
            ArrError::NotFound => "Unter dieser Adresse antwortet kein Radarr oder Sonarr.".into(),
            ArrError::Redirected => {
                "Die Adresse leitet weiter. Trag die Zieladresse direkt ein.".into()
            }
            ArrError::Http(code, _) => format!("Der Dienst antwortet mit Fehler {code}."),
            ArrError::Parse => {
                "Die Antwort passt nicht zu Radarr oder Sonarr. Stimmt die Adresse?".into()
            }
            ArrError::Invalid(m) | ArrError::Unfinished(m) => m.clone(),
            ArrError::Unsupported => "Das kann dieser Dienst nicht.".into(),
            ArrError::Gone => {
                "Radarr oder Sonarr kennt diesen Titel nicht mehr. Es wurde nichts gelöscht.".into()
            }
        }
    }
}

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = Result<T, ArrError>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Named {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RootFolder {
    pub id: i64,
    pub path: String,
    pub free_space: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ArrStatus {
    pub app: String,
    pub version: String,
}

/// How the service rates a download (`trackedDownloadStatus`): worst of all entries of a title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Tracked {
    #[default]
    Ok,
    /// Stalled, blocked import, client trouble: the service may still finish it.
    Warning,
    /// The download or its import failed for real.
    Error,
}

/// Download progress of one title in the queue, for a show of one of its seasons.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueItem {
    /// Radarr movie id or Sonarr series id (the id we stored in `request.arr_id`).
    pub arr_id: i64,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    /// The season of a show, when the service names it.
    pub season: Option<u32>,
    /// 0..=100 over all queue entries of the title.
    pub progress: u8,
    /// The worst rating over all entries of the title.
    pub tracked: Tracked,
    /// The first message of the worst entry (`statusMessages`, else `errorMessage`), shortened.
    pub message: Option<String>,
    /// Bytes over all queue entries of the title (`size`, `sizeleft`).
    pub size: u64,
    pub size_left: u64,
    /// The longest `timeleft` of the entries (`HH:MM:SS`, or `D.HH:MM:SS`); none while the
    /// service has no estimate (paused, stalled, not started).
    pub time_left: Option<String>,
    /// The latest `estimatedCompletionTime` of the entries (ISO 8601 as the service sent it).
    pub eta: Option<String>,
    /// The service's own word for the download (`downloading`, `paused`, `queued`, `warning`,
    /// `failed`, ...): that of the worst entry, else the first.
    pub status: String,
    /// Release title of the first entry.
    pub release: Option<String>,
    pub download_id: Option<String>,
}

impl QueueItem {
    /// Several seasons of one show as one download, by the rules within a season; `None` without any.
    pub fn joined<'a>(items: impl IntoIterator<Item = &'a QueueItem>) -> Option<QueueItem> {
        let mut items = items.into_iter();
        let mut all = items.next()?.clone();
        for q in items {
            all.season = None;
            all.size += q.size;
            all.size_left += q.size_left;
            all.progress = percent(all.size as f64, all.size_left as f64);
            if q.tracked > all.tracked {
                all.tracked = q.tracked;
                all.message.clone_from(&q.message);
                all.status.clone_from(&q.status);
            }
            let secs = |t: &Option<String>| t.as_deref().and_then(time_left_secs);
            if secs(&q.time_left) > secs(&all.time_left) {
                all.time_left.clone_from(&q.time_left);
            }
            if q.eta > all.eta {
                all.eta.clone_from(&q.eta);
            }
            all.release = all.release.or_else(|| q.release.clone());
            all.download_id = all.download_id.or_else(|| q.download_id.clone());
        }
        Some(all)
    }
}

fn percent(size: f64, left: f64) -> u8 {
    if size > 0.0 {
        (((size - left) / size) * 100.0).round().clamp(0.0, 100.0) as u8
    } else {
        0
    }
}

/// The season a record (queue, history, file, episode) is about: its own field, else that of the embedded episode.
fn season_of(r: &Value) -> Option<u32> {
    r.get("seasonNumber")
        .and_then(Value::as_u64)
        .or_else(|| r.pointer("/episode/seasonNumber")?.as_u64())
        .and_then(|n| u32::try_from(n).ok())
}

/// A download the service gave up on (history event `downloadFailed`). Radarr and Sonarr drop such
/// a download from their queue at once, so the queue never shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FailedDownload {
    /// The history row id; rows are read in rising order of it.
    pub history_id: i64,
    /// Radarr movie id or Sonarr series id.
    pub arr_id: i64,
    /// The season of a show, when the service names it.
    pub season: Option<u32>,
    pub download_id: Option<String>,
    /// The reason the service gave (`data.message`), shortened.
    pub message: Option<String>,
}

/// Seconds of a Radarr/Sonarr `timeleft` (`HH:MM:SS`, `D.HH:MM:SS`, optional fraction).
fn time_left_secs(t: &str) -> Option<u64> {
    let (days, rest) = match t.split_once('.') {
        Some((d, r)) if r.contains(':') => (d.parse::<u64>().ok()?, r),
        _ => (0, t),
    };
    let mut it = rest.split(':');
    let (h, m, s) = (it.next()?, it.next()?, it.next()?);
    let s = s.split('.').next()?;
    Some(
        days * 86_400
            + h.parse::<u64>().ok()? * 3600
            + m.parse::<u64>().ok()? * 60
            + s.parse::<u64>().ok()?,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddMovie {
    pub tmdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub profile_id: i64,
    pub root_folder: String,
    pub tags: Vec<i64>,
    pub minimum_availability: String,
    /// "Tag requests": label of the requester's tag; created on the service when missing.
    pub user_tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddSeries {
    pub tvdb_id: i64,
    pub title: String,
    pub profile_id: i64,
    pub root_folder: String,
    pub tags: Vec<i64>,
    /// `standard`, `anime` or `daily`.
    pub series_type: String,
    pub seasons: Vec<u32>,
    /// Sonarr v3 language profile; Sonarr v4 ignores the field.
    pub language_profile_id: Option<i64>,
    pub season_folder: bool,
    /// Watch seasons that appear later (`monitorNewItems`).
    pub monitor_new_seasons: bool,
    /// "Tag requests": label of the requester's tag; created on the service when missing.
    pub user_tag: Option<String>,
}

/// What the use cases need from either service.
pub trait ArrApi: Send + Sync {
    fn status(&self) -> Fut<'_, ArrStatus>;
    fn profiles(&self) -> Fut<'_, Vec<Named>>;
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>>;
    fn tags(&self) -> Fut<'_, Vec<Named>>;
    /// Sonarr v3 language profiles; empty where the service has none (Radarr, Sonarr v4).
    fn language_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Returns the Radarr movie id.
    fn add_movie(&self, add: &AddMovie) -> Fut<'_, i64>;
    /// Returns the Sonarr series id.
    fn add_series(&self, add: &AddSeries) -> Fut<'_, i64>;
    fn queue(&self) -> Fut<'_, Vec<QueueItem>>;
    /// Failed downloads from the service's history, newest first, one per title or season (a season
    /// pack writes one row per episode). Only rows with an id above `after` are returned.
    fn failed_downloads(&self, _after: i64) -> Fut<'_, Vec<FailedDownload>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// True when an empty queue is no sign of trouble: the service already holds a file (Radarr
    /// `hasFile`, Sonarr `statistics.episodeFileCount`), also before the library scanned it, or the
    /// title is not out yet (Radarr `isAvailable` false, Sonarr no monitored episode aired). A title
    /// the service does not know is `false`. Of a show only the `seasons` count, each for itself; none = all of it.
    fn not_stuck<'a>(&'a self, _id: i64, _seasons: &'a [u32]) -> Fut<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Is film number `number` held back until its release, by the service's own word? Then the day of that, when one ahead of
    /// `today` (`yyyy-mm-dd`) is known. Only Radarr answers.
    fn held_until<'a>(&'a self, _number: i64, _today: &'a str) -> Fut<'a, Option<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    /// The number the title `title_id` (TMDB id of a film, TVDB id of a show) has here; `None`: the service does not have it.
    /// Reads only.
    fn number_of(&self, _title_id: i64) -> Fut<'_, Option<i64>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The seasons number `id` has files of right now (a film with a file: `[0]`), if it is the title `title_id` (TMDB id of a
    /// film, TVDB id of a show). An answer that leaves any doubt is an error.
    fn files(&self, _id: i64, _title_id: i64) -> Fut<'_, Vec<u32>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The number of the title `title_id` (TMDB id of a film, TVDB id of a show) and the tags it wears; `None`: the service does
    /// not have it.
    fn title_tags(&self, _title_id: i64) -> Fut<'_, Option<(i64, Vec<i64>)>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Puts one tag on the title `number` or takes it off; nothing else of the title changes.
    fn set_tag(&self, _number: i64, _tag: i64, _on: bool) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The id of the tag `label`, created when the service has none.
    fn make_tag<'a>(&'a self, _label: &'a str) -> Fut<'a, i64> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// How many episodes of each season number `id` has files of, as `(season, episodes)` (a film with a file: `[(0, 1)]`),
    /// under the same rule.
    fn held(&self, _id: i64, _title_id: i64) -> Fut<'_, Vec<(u32, u32)>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Everything the service says about the files of number `number`, which should be the title `title` (TMDB id of a film, TVDB
    /// id of a show).
    fn holding(&self, _number: i64, _title: i64) -> Fut<'_, Holding> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Every file the service has of a title, under whatever number.
    fn title_files(&self, _title: i64) -> Fut<'_, Vec<FileRow>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The number of the newest history row right now.
    fn history_end(&self) -> Fut<'_, i64> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Stops looking for what is about to go.
    fn quiet(&self, _q: &Quiet) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Deletes one file of the list `service::file_delete` made. An error means: nobody knows whether it was done.
    fn delete_file(&self, _f: &Doomed) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Right before the delete: is number `number` still the title `title`, and the file still the very same one of it?
    fn still(&self, _number: i64, _title: i64, _f: &Doomed) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Is nothing of `q` looked for any more, by the service's own word?
    fn is_quiet(&self, _q: &Quiet) -> Fut<'_, bool> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Is the service working on number `number` at this moment (a search, an import, a rename)?
    fn at_work(&self, _number: i64) -> Fut<'_, AtWork> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The searches that run or wait right now and are for the title `number` or for everything.
    fn searches(&self, _number: i64) -> Fut<'_, Vec<Search>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// What a search by hand shows for number `number`, of a show for one season. The service asks its indexers for this, so it is
    /// asked rarely.
    fn offers(&self, _number: i64, _season: Option<u32>) -> Fut<'_, Offers> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Every row of the queue as it is, whatever title it belongs to.
    fn downloads(&self) -> Fut<'_, Vec<DownloadRow>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Takes one download out of the queue and out of the download program, without a search for another one.
    fn cancel(&self, _row: i64) -> Fut<'_, ()> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// What the service keeps beside the files of number `number` and deletes with them; `None`: it does not tell.
    fn extras(&self, _number: i64) -> Fut<'_, Option<Vec<ExtraRow>>> {
        Box::pin(async { Ok(None) })
    }
    /// How Sonarr reads the path of a file, as it sees it. `title` has to be a new word for every question.
    fn reads<'a>(&'a self, _path: &'a str, _title: &'a str) -> Fut<'a, Reading> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// The folders of all titles the service has.
    fn folders(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// Where the titles lie that the service has files of.
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    /// What lies in one folder of the disk the service sees; `None`: it does not tell.
    fn lying(&self, _folder: &str) -> Fut<'_, Option<Vec<Lying>>> {
        Box::pin(async { Ok(None) })
    }
    /// How big the disks are that the service sees; empty: it does not tell.
    fn disks(&self) -> Fut<'_, Vec<DiskRow>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// What the service thinks of the releases it finds for a title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offers {
    /// No release of this title at all.
    Nothing,
    /// At least one it would take.
    Good,
    /// It refuses them all: the reasons against the one with the fewest, in the service's own words.
    Refused(Vec<String>),
}

/// Reasons that speak of another title or season, or of a release the service could not read: the indexer answered with more than
/// was asked for.
const NOT_IT: [&str; 9] = [
    "unknown movie",
    "wrong movie",
    "unknown series",
    "wrong series",
    "wrong season",
    "wrong episode",
    "episode wasn't requested",
    "unable to parse",
    "unable to identify",
];

/// The answer of `/release`. Radarr names a reason as a text, newer versions as `{reason, type}`.
fn parse_offers(v: &Value) -> Result<Offers, ArrError> {
    let reasons = |r: &Value| -> Vec<String> {
        let all = r.get("rejections").and_then(Value::as_array);
        all.into_iter()
            .flatten()
            .filter_map(|x| x.as_str().or_else(|| x.get("reason")?.as_str()))
            .map(|t| {
                let t: String = t.chars().filter(|c| !c.is_control()).take(160).collect();
                t.trim().to_owned()
            })
            .filter(|t| !t.is_empty())
            .collect()
    };
    let mut best: Option<Vec<String>> = None;
    for r in v.as_array().ok_or(ArrError::Parse)? {
        if r.get("rejected").and_then(Value::as_bool) == Some(false) {
            return Ok(Offers::Good);
        }
        let why = reasons(r);
        let other = |t: &String| {
            let t = t.to_lowercase();
            NOT_IT.iter().any(|n| t.starts_with(n))
        };
        if why.is_empty() || why.iter().any(other) {
            continue;
        }
        if best.as_ref().is_none_or(|b| why.len() < b.len()) {
            best = Some(why);
        }
    }
    Ok(best.map_or(Offers::Nothing, Offers::Refused))
}

/// What a service is doing at this moment, as far as a title is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AtWork {
    Nothing,
    /// Something that names no title: it may touch this one as well.
    Something,
    /// Something with this title, or an import by hand that does not say for which.
    This,
}

/// A search a service is at. It passes over what is not ticked there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Search {
    /// For everything of the title.
    Title,
    Season(u32),
    /// The numbers of the episodes, of whichever show.
    Episodes(Vec<i64>),
}

impl Search {
    /// `episodes`: the numbers of the episodes of the season.
    pub fn is_for(&self, season: Option<u32>, episodes: &[i64]) -> bool {
        match self {
            Search::Title => true,
            Search::Season(n) => season == Some(*n),
            Search::Episodes(l) => l.iter().any(|n| episodes.contains(n)),
        }
    }
}

/// Builds a client for a stored service and its plain key.
pub trait ArrConnector: Send + Sync {
    fn connect(&self, svc: &ArrService, key: &str) -> Result<Box<dyn ArrApi>, ArrError>;
}

pub struct HttpConnector;

impl ArrConnector for HttpConnector {
    fn connect(&self, svc: &ArrService, key: &str) -> Result<Box<dyn ArrApi>, ArrError> {
        let base = parse_base_url(&svc.url).map_err(ArrError::Invalid)?;
        let t = ArrTransport::new(&base).map_err(|_| ArrError::Network("no HTTP client".into()))?;
        Ok(match svc.kind {
            ArrKind::Radarr => Box::new(RadarrClient::new(t, base, key)),
            ArrKind::Sonarr => Box::new(SonarrClient::new(t, base, key)),
        })
    }
}

pub(crate) struct ArrHttp<T> {
    pub(crate) t: T,
    pub(crate) base: Url,
    pub(crate) key: String,
    /// `v3` for Radarr and Sonarr, `v1` for Lidarr.
    pub(crate) api: &'static str,
}

/// The words of a plain text error answer; JSON and HTML pages say nothing to a person.
fn plain_text(body: &[u8]) -> Option<String> {
    let t = std::str::from_utf8(body).ok()?.trim();
    (!t.is_empty() && !t.starts_with(['<', '{', '[']) && !t.chars().any(char::is_control))
        .then(|| t.to_owned())
}

impl<T: HttpTransport> ArrHttp<T> {
    fn url(&self, path: &str, query: &[(&str, &str)]) -> Url {
        let mut u = self.base.clone();
        let p = format!(
            "{}/api/{}{path}",
            self.base.path().trim_end_matches('/'),
            self.api
        );
        u.set_path(&p);
        if !query.is_empty() {
            let mut q = u.query_pairs_mut();
            for (k, v) in query {
                q.append_pair(k, v);
            }
        }
        u
    }

    /// The bytes of a file below the API. `None`: there is no such file.
    pub(crate) async fn file(&self, path: &str) -> Result<Option<Vec<u8>>, ArrError> {
        let mut req = HttpRequest::new(Method::Get, self.url(path, &[]));
        req.set_header("X-Api-Key", &self.key);
        req.set_header("Accept", "image/*");
        let resp = self
            .t
            .send(req)
            .await
            .map_err(|e| ArrError::Network(format!("{e:?}").chars().take(120).collect()))?;
        match resp.status {
            200 => Ok(Some(resp.body)),
            404 => Ok(None),
            300..=399 => Err(ArrError::Redirected),
            401 | 403 => Err(ArrError::Unauthorized),
            s => Err(ArrError::Http(s, String::new())),
        }
    }

    pub(crate) async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, ArrError> {
        let mut req = HttpRequest::new(method, self.url(path, query));
        req.set_header("X-Api-Key", &self.key);
        req.set_header("Accept", "application/json");
        if let Some(b) = body {
            req.set_header("Content-Type", "application/json");
            req.body = Some(serde_json::to_vec(b).map_err(|_| ArrError::Parse)?);
        }
        let resp = self
            .t
            .send(req)
            .await
            .map_err(|e| ArrError::Network(format!("{e:?}").chars().take(120).collect()))?;
        match resp.status {
            200..=299 => {
                if resp.body.iter().all(u8::is_ascii_whitespace) {
                    Ok(Value::Null)
                } else {
                    serde_json::from_slice(&resp.body).map_err(|_| ArrError::Parse)
                }
            }
            300..=399 => Err(ArrError::Redirected),
            401 | 403 => Err(ArrError::Unauthorized),
            404 => Err(ArrError::NotFound),
            s => {
                let text = serde_json::from_slice::<Value>(&resp.body)
                    .ok()
                    .and_then(|v| {
                        // slskd names its errors in a bare JSON string or in plain text.
                        if let Value::String(t) = v {
                            return Some(t);
                        }
                        let first = if v.is_array() {
                            v.get(0).cloned()
                        } else {
                            Some(v)
                        }?;
                        ["errorMessage", "message"]
                            .iter()
                            .find_map(|k| first.get(k).and_then(Value::as_str).map(str::to_owned))
                    })
                    .or_else(|| plain_text(&resp.body))
                    .unwrap_or_default();
                Err(ArrError::Http(s, text.chars().take(200).collect()))
            }
        }
    }

    /// Asks the service to look at its download client now (Seerr does the same before every queue
    /// read). Without it the queue only moves when the service's own minute timer fires. The command
    /// is answered before it has run: a queue read right behind the answer still shows what the
    /// service knew the last time it looked. So this waits until the command is done, for a short
    /// time only. A failure is no reason to skip the queue read.
    pub(crate) async fn refresh_downloads(&self) {
        let mut said = self
            .call(
                Method::Post,
                "/command",
                &[],
                Some(&json!({"name": "RefreshMonitoredDownloads"})),
            )
            .await;
        for _ in 0..REFRESH_LOOKS {
            let Ok(command) = &said else { return };
            let runs = matches!(
                command.get("status").and_then(Value::as_str),
                Some("queued" | "started")
            );
            let Some(id) = command.get("id").and_then(Value::as_i64).filter(|_| runs) else {
                return;
            };
            tokio::time::sleep(REFRESH_STEP).await;
            said = self.get(&format!("/command/{id}"), &[]).await;
        }
    }

    /// The id of the tag `label`: found when the service has it, created once when it has not.
    pub(crate) async fn ensure_tag(&self, label: &str) -> Result<i64, ArrError> {
        let known = parse_named(&self.get("/tag", &[]).await?, "label")?;
        if let Some(t) = known.iter().find(|t| t.name.eq_ignore_ascii_case(label)) {
            return Ok(t.id);
        }
        let made = self
            .call(Method::Post, "/tag", &[], Some(&json!({"label": label})))
            .await?;
        made.get("id")
            .and_then(Value::as_i64)
            .ok_or(ArrError::Parse)
    }

    /// `base` plus the requester's tag (when the connection tags requests). A tag that can not be had never stops the title:
    /// it goes without, and `service::name_tags` tries again and says so.
    pub(crate) async fn tags_with_user(&self, base: &[i64], user_tag: Option<&str>) -> Vec<i64> {
        let mut tags = base.to_vec();
        if let Some(l) = user_tag {
            match self.ensure_tag(l).await {
                Ok(id) if !tags.contains(&id) => tags.push(id),
                Ok(_) => {}
                Err(e) => tracing::debug!(error = %e, "a title goes without its tag"),
            }
        }
        tags
    }

    pub(crate) async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, ArrError> {
        self.call(Method::Get, path, query, None).await
    }

    /// Every record of `/queue`, page by page. A page that does not come makes the whole read an error: what stood on it must not
    /// count as gone.
    async fn queue_records(&self, include: &[(&str, &str)]) -> Result<Value, ArrError> {
        let mut records = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for page in 1..=QUEUE_PAGES {
            let n = page.to_string();
            let size = QUEUE_PAGE.to_string();
            // Sorted by something that stays: the default is the time left, which moves records between the pages.
            let mut query = vec![
                ("page", n.as_str()),
                ("pageSize", size.as_str()),
                ("sortKey", "title"),
                ("sortDirection", "ascending"),
            ];
            query.extend_from_slice(include);
            let v = self.get("/queue", &query).await?;
            let list = match &v {
                Value::Array(a) => a,
                o => o
                    .get("records")
                    .and_then(Value::as_array)
                    .ok_or(ArrError::Parse)?,
            };
            records.extend(
                list.iter()
                    .filter(|r| {
                        r.get("id")
                            .and_then(Value::as_i64)
                            .is_none_or(|id| seen.insert(id))
                    })
                    .cloned(),
            );
            let total = v.get("totalRecords").and_then(Value::as_u64).unwrap_or(0);
            if total <= page * QUEUE_PAGE {
                return Ok(Value::Array(records));
            }
            if list.is_empty() {
                break;
            }
        }
        Err(ArrError::Parse)
    }

    /// Before anything is deleted: is the entry `number` of `list` (`/movie`, `/series`) really the title with this id
    /// (`field`: `tmdbId` or `tvdbId`)? A service that was set up anew gives the old number to another title. The answer must
    /// name both.
    async fn must_be(
        &self,
        list: &str,
        number: i64,
        field: &str,
        id: i64,
    ) -> Result<Value, ArrError> {
        match self.get(&format!("{list}/{number}"), &[]).await {
            Ok(v) => {
                let read = |k: &str| v.get(k).and_then(Value::as_i64).filter(|n| *n > 0);
                match read(field) {
                    Some(n) if read("id") == Some(number) && n == id => Ok(v),
                    Some(_) if read("id") == Some(number) => refuse(
                        "Unter der gemerkten Nummer steht in Radarr oder Sonarr ein anderer Titel.",
                    ),
                    _ => refuse("Radarr oder Sonarr sagt nicht, welcher Titel das ist."),
                }
            }
            Err(ArrError::NotFound) => {
                let all = self.get(list, &[(field, &id.to_string())]).await?;
                if all.as_array().ok_or(ArrError::Parse)?.is_empty() {
                    return Err(ArrError::Gone);
                }
                refuse("Radarr oder Sonarr führt diesen Titel jetzt unter einer anderen Nummer.")
            }
            Err(e) => Err(e),
        }
    }

    /// The number of the one entry of `list` with this id. The filter is not trusted: every entry says itself which title it
    /// is, and two of them are no answer.
    async fn number_in(&self, list: &str, field: &str, id: i64) -> Result<Option<i64>, ArrError> {
        let all = self.get(list, &[(field, &id.to_string())]).await?;
        let mut found = all.as_array().ok_or(ArrError::Parse)?.iter();
        let mut next = || found.find(|v| v.get(field).and_then(Value::as_i64) == Some(id));
        let Some(one) = next() else {
            return Ok(None);
        };
        if next().is_some() {
            return Err(ArrError::Parse);
        }
        let number = one.get("id").and_then(Value::as_i64).filter(|n| *n > 0);
        number.map(Some).ok_or(ArrError::Parse)
    }
}

fn refuse<T>(why: &str) -> Result<T, ArrError> {
    Err(ArrError::Invalid(format!(
        "{why} Es wurde nichts gelöscht."
    )))
}

/// The tag label for a user name: Radarr and Sonarr accept only `a-z`, `0-9` and `-`, at most 64.
/// Umlauts and common accents are spelled out; a name with no Latin letters gets a stable hash so
/// two such users never share a tag.
pub fn user_tag_label(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let spelled = match c {
            'ä' | 'æ' => "ae",
            'ö' | 'ø' | 'œ' => "oe",
            'ü' => "ue",
            'ß' => "ss",
            'à' | 'á' | 'â' | 'ã' | 'å' => "a",
            'ç' => "c",
            'è' | 'é' | 'ê' | 'ë' => "e",
            'ì' | 'í' | 'î' | 'ï' => "i",
            'ñ' => "n",
            'ò' | 'ó' | 'ô' | 'õ' => "o",
            'ù' | 'ú' | 'û' => "u",
            'ý' | 'ÿ' => "y",
            c if c.is_ascii_lowercase() || c.is_ascii_digit() => {
                out.push(c);
                continue;
            }
            _ => {
                if !out.ends_with('-') {
                    out.push('-');
                }
                continue;
            }
        };
        out.push_str(spelled);
    }
    let out: String = out.trim_matches('-').chars().take(64).collect();
    let out = out.trim_end_matches('-').to_owned();
    if !out.is_empty() {
        return out;
    }
    // FNV-1a: fixed across versions, unlike the std hasher.
    let h = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("user-{:08x}", h as u32)
}

pub(crate) fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}

pub fn parse_status(v: &Value) -> Result<ArrStatus, ArrError> {
    Ok(ArrStatus {
        app: s(v, "appName").unwrap_or_else(|| "unknown".into()),
        version: s(v, "version").ok_or(ArrError::Parse)?,
    })
}

pub fn parse_named(v: &Value, name_key: &str) -> Result<Vec<Named>, ArrError> {
    v.as_array()
        .ok_or(ArrError::Parse)?
        .iter()
        .map(|x| {
            Ok(Named {
                id: x.get("id").and_then(Value::as_i64).ok_or(ArrError::Parse)?,
                name: s(x, name_key).ok_or(ArrError::Parse)?,
            })
        })
        .collect()
}

pub fn parse_root_folders(v: &Value) -> Result<Vec<RootFolder>, ArrError> {
    v.as_array()
        .ok_or(ArrError::Parse)?
        .iter()
        .map(|x| {
            Ok(RootFolder {
                id: x.get("id").and_then(Value::as_i64).unwrap_or(0),
                path: s(x, "path").ok_or(ArrError::Parse)?,
                free_space: x.get("freeSpace").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// A short, single-line text for a queue message.
fn short_msg(t: &str) -> String {
    t.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

/// How one queue record is rated, with the first message the service gave for it.
fn rate_record(r: &Value) -> (Tracked, Option<String>) {
    let low = |k: &str| s(r, k).map(|v| v.to_ascii_lowercase());
    let status = low("trackedDownloadStatus");
    let state = low("trackedDownloadState");
    let plain = low("status");
    let tracked = if status.as_deref() == Some("error")
        || state.as_deref() == Some("failed")
        || plain.as_deref() == Some("failed")
    {
        Tracked::Error
    } else if status.as_deref() == Some("warning")
        || matches!(
            state.as_deref(),
            Some("failedpending" | "importblocked" | "importfailed")
        )
        || matches!(
            plain.as_deref(),
            Some("warning" | "downloadclientunavailable")
        )
    {
        Tracked::Warning
    } else {
        Tracked::Ok
    };
    let from_list = r
        .get("statusMessages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|m| {
            m.get("messages")
                .and_then(Value::as_array)
                .and_then(|l| l.iter().find_map(Value::as_str))
                .or_else(|| m.get("title").and_then(Value::as_str))
        })
        .map(short_msg);
    let message = from_list
        .or_else(|| s(r, "errorMessage").map(|m| short_msg(&m)))
        .filter(|m| !m.is_empty());
    (tracked, message)
}

/// `records` of `/queue`: percent done per title (for a show per season) over all its entries, and the worst rating.
/// `id_key` is `movieId` or `seriesId`, `inner` the embedded `movie` or `series` object.
pub fn parse_queue(v: &Value, id_key: &str, inner: &str) -> Result<Vec<QueueItem>, ArrError> {
    let records = match v {
        Value::Array(a) => a.as_slice(),
        o => o
            .get("records")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or(ArrError::Parse)?,
    };
    struct Acc {
        size: f64,
        left: f64,
        tmdb: Option<i64>,
        tvdb: Option<i64>,
        tracked: Tracked,
        message: Option<String>,
        time_left: Option<(u64, String)>,
        eta: Option<String>,
        status: Option<String>,
        release: Option<String>,
        download_id: Option<String>,
    }
    let mut by: BTreeMap<(i64, Option<u32>), Acc> = BTreeMap::new();
    for r in records {
        let Some(id) = r.get(id_key).and_then(Value::as_i64) else {
            continue;
        };
        let size = r
            .get("size")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);
        let left = r
            .get("sizeleft")
            .and_then(Value::as_f64)
            .unwrap_or(size)
            .clamp(0.0, size);
        let e = by.entry((id, season_of(r))).or_insert(Acc {
            size: 0.0,
            left: 0.0,
            tmdb: None,
            tvdb: None,
            tracked: Tracked::Ok,
            message: None,
            time_left: None,
            eta: None,
            status: None,
            release: None,
            download_id: None,
        });
        e.size += size;
        if let Some(t) = s(r, "timeleft")
            && let Some(secs) = time_left_secs(&t)
            && e.time_left.as_ref().is_none_or(|(old, _)| secs > *old)
        {
            e.time_left = Some((secs, t));
        }
        if let Some(t) = s(r, "estimatedCompletionTime")
            && e.eta.as_ref().is_none_or(|old| t > *old)
        {
            e.eta = Some(t);
        }
        e.release = e.release.take().or_else(|| s(r, "title"));
        e.download_id = e.download_id.take().or_else(|| s(r, "downloadId"));
        e.left += left;
        if let Some(o) = r.get(inner) {
            e.tmdb = e.tmdb.or_else(|| o.get("tmdbId").and_then(Value::as_i64));
            e.tvdb = e.tvdb.or_else(|| o.get("tvdbId").and_then(Value::as_i64));
        }
        let (t, m) = rate_record(r);
        let word = s(r, "status").map(|v| v.to_ascii_lowercase());
        if t > e.tracked {
            e.tracked = t;
            e.message = m;
            e.status = word.clone().or_else(|| e.status.take());
        } else if t == e.tracked && e.message.is_none() {
            e.message = m;
        }
        if e.status.is_none() {
            e.status = word;
        }
    }
    Ok(by
        .into_iter()
        .map(|((arr_id, season), a)| QueueItem {
            arr_id,
            season,
            tmdb_id: a.tmdb,
            tvdb_id: a.tvdb,
            progress: percent(a.size, a.left),
            tracked: a.tracked,
            message: if a.tracked == Tracked::Ok {
                None
            } else {
                a.message
            },
            size: a.size as u64,
            size_left: a.left as u64,
            time_left: a.time_left.map(|(_, t)| t),
            eta: a.eta,
            status: a.status.unwrap_or_else(|| "downloading".into()),
            release: a.release,
            download_id: a.download_id,
        })
        .collect())
}

/// The `downloadFailed` rows of a history answer (`{records:[...]}`): rows above `after`, newest
/// first, one per title or season. Rows of other event kinds are skipped even when the service ignored the
/// filter.
pub fn parse_failed_history(
    v: &Value,
    id_key: &str,
    after: i64,
) -> Result<Vec<FailedDownload>, ArrError> {
    let records = match v {
        Value::Array(a) => a.as_slice(),
        o => o
            .get("records")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .ok_or(ArrError::Parse)?,
    };
    let is_failed = |r: &Value| match r.get("eventType") {
        Some(Value::String(e)) => e.eq_ignore_ascii_case("downloadFailed"),
        Some(Value::Number(n)) => n.as_i64() == Some(4),
        _ => false,
    };
    let mut out: Vec<FailedDownload> = records
        .iter()
        .filter(|r| is_failed(r))
        .filter_map(|r| {
            let history_id = r.get("id").and_then(Value::as_i64)?;
            let arr_id = r.get(id_key).and_then(Value::as_i64)?;
            (history_id > after).then(|| FailedDownload {
                history_id,
                arr_id,
                season: season_of(r),
                download_id: s(r, "downloadId"),
                message: r
                    .pointer("/data/message")
                    .and_then(Value::as_str)
                    .map(short_msg)
                    .filter(|m| !m.is_empty()),
            })
        })
        .collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.history_id));
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|f| seen.insert((f.arr_id, f.season)));
    Ok(out)
}

fn with_tags(existing: &Value, extra: &[i64]) -> Value {
    let mut all: Vec<i64> = existing
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    for t in extra {
        if !all.contains(t) {
            all.push(*t);
        }
    }
    json!(all)
}

/// How often and how far apart a refresh of the downloads is asked whether it is done: three seconds at most, a
/// download client that hangs must not hold up the round.
const REFRESH_LOOKS: u32 = 12;
const REFRESH_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// Records per page of `/queue`: with the title embedded a page stays well below the cap for answers.
const QUEUE_PAGE: u64 = 200;
/// More pages than any real queue has.
const QUEUE_PAGES: u64 = 100;

/// The history read: the newest failed downloads (`eventType` 4 is `downloadFailed` in Radarr and
/// Sonarr v3 and later).
const HISTORY_QUERY: &[(&str, &str)] = &[
    ("page", "1"),
    ("pageSize", "100"),
    ("sortKey", "date"),
    ("sortDirection", "descending"),
    ("eventType", "4"),
];

pub struct RadarrClient<T> {
    h: ArrHttp<T>,
}

/// The service refused an add that may already have happened: added by hand or by another program at the same moment, or sent
/// before a restart. "Already there" comes as 400 (its own check) or 409 (its database); in the second case the title shows up a
/// moment later. Whoever gets `true` looks once more: a title that is there now counts as added, else the refusal stands.
async fn may_be_there(e: &ArrError) -> bool {
    match e {
        ArrError::Http(409, _) => {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            true
        }
        ArrError::Http(400, _) => true,
        _ => false,
    }
}

impl<T: HttpTransport> RadarrClient<T> {
    pub fn transport(&self) -> &T {
        &self.h.t
    }

    pub fn new(t: T, base: Url, key: &str) -> Self {
        RadarrClient {
            h: ArrHttp {
                t,
                base,
                key: key.to_owned(),
                api: "v3",
            },
        }
    }

    async fn do_add(&self, a: &AddMovie) -> Result<i64, ArrError> {
        let tags = self.h.tags_with_user(&a.tags, a.user_tag.as_deref()).await;
        if let Some(id) = self.adopt(a, &tags).await? {
            return Ok(id);
        }
        match self.add_new(a, &tags).await {
            Err(e) if may_be_there(&e).await => match self.adopt(a, &tags).await {
                Ok(Some(id)) => Ok(id),
                _ => Err(e),
            },
            done => done,
        }
    }

    /// A film Radarr has already is watched and searched; `None` when it does not have it.
    async fn adopt(&self, a: &AddMovie, tags: &[i64]) -> Result<Option<i64>, ArrError> {
        let tmdb = a.tmdb_id.to_string();
        let found = self.h.get("/movie", &[("tmdbId", &tmdb)]).await?;
        if let Some(m) = found.as_array().and_then(|l| l.first()) {
            let id = m.get("id").and_then(Value::as_i64).ok_or(ArrError::Parse)?;
            if m.get("hasFile").and_then(Value::as_bool) == Some(true) {
                return Ok(Some(id));
            }
            if m.get("monitored").and_then(Value::as_bool) != Some(true) {
                let mut body = m.clone();
                body["monitored"] = json!(true);
                body["qualityProfileId"] = json!(a.profile_id);
                body["rootFolderPath"] = json!(a.root_folder);
                body["tags"] = with_tags(m.get("tags").unwrap_or(&Value::Null), tags);
                self.h
                    .call(Method::Put, &format!("/movie/{id}"), &[], Some(&body))
                    .await?;
            }
            self.h
                .call(
                    Method::Post,
                    "/command",
                    &[],
                    Some(&json!({"name": "MoviesSearch", "movieIds": [id]})),
                )
                .await?;
            return Ok(Some(id));
        }
        Ok(None)
    }

    async fn add_new(&self, a: &AddMovie, tags: &[i64]) -> Result<i64, ArrError> {
        let body = json!({
            "title": a.title,
            "tmdbId": a.tmdb_id,
            "year": a.year,
            "qualityProfileId": a.profile_id,
            "rootFolderPath": a.root_folder,
            "monitored": true,
            "minimumAvailability": a.minimum_availability,
            "tags": tags,
            "addOptions": {"searchForMovie": true},
        });
        let made = self
            .h
            .call(Method::Post, "/movie", &[], Some(&body))
            .await?;
        made.get("id")
            .and_then(Value::as_i64)
            .ok_or(ArrError::Parse)
    }
}

impl<T: HttpTransport + 'static> ArrApi for RadarrClient<T> {
    fn status(&self) -> Fut<'_, ArrStatus> {
        Box::pin(async move { parse_status(&self.h.get("/system/status", &[]).await?) })
    }
    fn profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/qualityprofile", &[]).await?, "name") })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        Box::pin(async move { parse_root_folders(&self.h.get("/rootfolder", &[]).await?) })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/tag", &[]).await?, "label") })
    }
    fn title_tags(&self, title_id: i64) -> Fut<'_, Option<(i64, Vec<i64>)>> {
        Box::pin(async move { self.h.title_tags(&tagging::FILMS, title_id).await })
    }
    fn set_tag(&self, number: i64, tag: i64, on: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.h.set_tag(&tagging::FILMS, number, tag, on).await })
    }
    fn make_tag<'a>(&'a self, label: &'a str) -> Fut<'a, i64> {
        Box::pin(async move { self.h.ensure_tag(label).await })
    }
    fn add_movie(&self, add: &AddMovie) -> Fut<'_, i64> {
        let add = add.clone();
        Box::pin(async move { self.do_add(&add).await })
    }
    fn add_series(&self, _add: &AddSeries) -> Fut<'_, i64> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueItem>> {
        Box::pin(async move {
            self.h.refresh_downloads().await;
            let v = self.h.queue_records(&[("includeMovie", "true")]).await?;
            parse_queue(&v, "movieId", "movie")
        })
    }
    fn failed_downloads(&self, after: i64) -> Fut<'_, Vec<FailedDownload>> {
        Box::pin(async move {
            let v = self.h.get("/history", HISTORY_QUERY).await?;
            parse_failed_history(&v, "movieId", after)
        })
    }
    fn held_until<'a>(&'a self, number: i64, today: &'a str) -> Fut<'a, Option<Option<String>>> {
        Box::pin(async move {
            let v = self.h.get(&format!("/movie/{number}"), &[]).await?;
            let is = |k: &str| v.get(k).and_then(Value::as_bool);
            if is("isAvailable") != Some(false) || is("hasFile") != Some(false) {
                return Ok(None);
            }
            let days: &[&str] = match v.get("minimumAvailability").and_then(Value::as_str) {
                Some("inCinemas") => &["inCinemas"],
                _ => &["digitalRelease", "physicalRelease"],
            };
            let day = |k: &&str| v.get(*k)?.as_str()?.get(..10).map(str::to_owned);
            Ok(Some(
                days.iter()
                    .filter_map(day)
                    .filter(|d| d.as_str() > today)
                    .min(),
            ))
        })
    }
    fn not_stuck<'a>(&'a self, id: i64, _: &'a [u32]) -> Fut<'a, bool> {
        Box::pin(async move {
            match self.h.get(&format!("/movie/{id}"), &[]).await {
                Ok(v) => Ok(v.get("hasFile").and_then(Value::as_bool) == Some(true)
                    || v.get("isAvailable").and_then(Value::as_bool) == Some(false)),
                Err(ArrError::NotFound) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }
    fn number_of(&self, tmdb_id: i64) -> Fut<'_, Option<i64>> {
        Box::pin(async move { self.h.number_in("/movie", "tmdbId", tmdb_id).await })
    }
    fn held(&self, id: i64, tmdb_id: i64) -> Fut<'_, Vec<(u32, u32)>> {
        Box::pin(async move {
            let films = self.files(id, tmdb_id).await?;
            Ok(films.into_iter().map(|n| (n, 1)).collect())
        })
    }
    fn files(&self, id: i64, tmdb_id: i64) -> Fut<'_, Vec<u32>> {
        Box::pin(async move {
            let m = self.h.must_be("/movie", id, "tmdbId", tmdb_id).await?;
            match m.get("hasFile").and_then(Value::as_bool) {
                Some(true) => Ok(vec![0]),
                Some(false) => Ok(Vec::new()),
                None => Err(ArrError::Parse),
            }
        })
    }
    fn holding(&self, number: i64, title: i64) -> Fut<'_, Holding> {
        Box::pin(async move { self.h.holding(&files::RADARR, number, title).await })
    }
    fn title_files(&self, title: i64) -> Fut<'_, Vec<FileRow>> {
        Box::pin(async move { self.h.title_files(&files::RADARR, title).await })
    }
    fn history_end(&self) -> Fut<'_, i64> {
        Box::pin(async { self.h.history_end().await })
    }
    fn quiet(&self, q: &Quiet) -> Fut<'_, ()> {
        let q = q.clone();
        Box::pin(async move { self.h.quiet(&files::RADARR, &q).await })
    }
    fn delete_file(&self, f: &Doomed) -> Fut<'_, ()> {
        let f = f.clone();
        Box::pin(async move { self.h.delete_file(&files::RADARR, &f).await })
    }
    fn still(&self, number: i64, title: i64, f: &Doomed) -> Fut<'_, bool> {
        let f = f.clone();
        Box::pin(async move { self.h.still(&files::RADARR, number, title, &f).await })
    }
    fn is_quiet(&self, q: &Quiet) -> Fut<'_, bool> {
        let q = q.clone();
        Box::pin(async move { self.h.is_quiet(&files::RADARR, &q).await })
    }
    fn at_work(&self, number: i64) -> Fut<'_, AtWork> {
        Box::pin(async move { self.h.at_work(&files::RADARR, number).await })
    }
    fn searches(&self, number: i64) -> Fut<'_, Vec<Search>> {
        Box::pin(async move { self.h.searches(&files::RADARR, number).await })
    }
    fn offers(&self, number: i64, _: Option<u32>) -> Fut<'_, Offers> {
        Box::pin(async move {
            let n = number.to_string();
            parse_offers(&self.h.get("/release", &[("movieId", n.as_str())]).await?)
        })
    }
    fn downloads(&self) -> Fut<'_, Vec<DownloadRow>> {
        Box::pin(async move {
            self.h.refresh_downloads().await;
            let all = self.h.queue_records(&[]).await?;
            files::download_rows(&files::RADARR, &all)
        })
    }
    fn cancel(&self, row: i64) -> Fut<'_, ()> {
        Box::pin(async move { self.h.cancel(row).await })
    }
    fn folders(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async move { self.h.folders(&files::RADARR).await })
    }
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        Box::pin(async move { self.h.homes(&files::RADARR).await })
    }
    fn lying(&self, folder: &str) -> Fut<'_, Option<Vec<Lying>>> {
        let folder = folder.to_owned();
        Box::pin(async move { self.h.lying(&folder).await })
    }
    fn disks(&self) -> Fut<'_, Vec<DiskRow>> {
        Box::pin(async move { self.h.disks().await })
    }
    fn extras(&self, number: i64) -> Fut<'_, Option<Vec<ExtraRow>>> {
        Box::pin(async move { self.h.extras(number).await })
    }
}

pub struct SonarrClient<T> {
    h: ArrHttp<T>,
}

impl<T: HttpTransport> SonarrClient<T> {
    pub fn transport(&self) -> &T {
        &self.h.t
    }

    pub fn new(t: T, base: Url, key: &str) -> Self {
        SonarrClient {
            h: ArrHttp {
                t,
                base,
                key: key.to_owned(),
                api: "v3",
            },
        }
    }

    /// `seasons` array of Sonarr with only the wanted seasons monitored (others keep their flag).
    fn season_list(existing: &Value, want: &[u32], reset_others: bool) -> Value {
        let list = existing.as_array().cloned().unwrap_or_default();
        json!(
            list.into_iter()
                .map(|mut x| {
                    let n = x.get("seasonNumber").and_then(Value::as_u64).unwrap_or(0);
                    if u32::try_from(n).is_ok_and(|n| want.contains(&n)) {
                        x["monitored"] = json!(true);
                    } else if reset_others {
                        x["monitored"] = json!(false);
                    }
                    x
                })
                .collect::<Vec<_>>()
        )
    }

    async fn do_add(&self, a: &AddSeries) -> Result<i64, ArrError> {
        let tags = self.h.tags_with_user(&a.tags, a.user_tag.as_deref()).await;
        let id = match self.adopt(a, &tags).await? {
            Some(id) => id,
            None => match self.add_new(a, &tags).await {
                Err(e) if may_be_there(&e).await => match self.adopt(a, &tags).await {
                    Ok(Some(id)) => id,
                    Err(wait @ ArrError::Unfinished(_)) => return Err(wait),
                    _ => return Err(e),
                },
                made => made?,
            },
        };
        // A request counts as sent only when Sonarr itself says that every season is watched.
        for _ in 0..2 {
            if self.unwatched(a).await?.is_empty() {
                return Ok(id);
            }
            self.adopt(a, &tags).await?;
        }
        let missing = self.unwatched(a).await?;
        if missing.is_empty() {
            return Ok(id);
        }
        let list: Vec<String> = missing.iter().map(ToString::to_string).collect();
        Err(ArrError::Unfinished(format!(
            "Sonarr hat Staffel {} noch nicht übernommen. Es wird gleich noch mal versucht.",
            list.join(", ")
        )))
    }

    /// The show as Sonarr has it, and whether Sonarr is done adding it. After an add it scans the show and then writes the
    /// seasons once more from what it had at first; `addOptions` is there until then, and a change before that is lost.
    async fn settled(&self, tvdb_id: i64) -> Result<(Option<Value>, bool), ArrError> {
        let tvdb = tvdb_id.to_string();
        for left in (0..40).rev() {
            let found = self.h.get("/series", &[("tvdbId", &tvdb)]).await?;
            let show = found.as_array().and_then(|l| l.first()).cloned();
            let busy = show
                .as_ref()
                .and_then(|s| s.get("addOptions"))
                .is_some_and(|o| !o.is_null());
            if !busy || left == 0 {
                return Ok((show, !busy));
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        Ok((None, false))
    }

    /// The wanted seasons Sonarr knows but does not watch, or not with every episode still to get. A season it does not list
    /// (announced only) is not one of them.
    async fn unwatched(&self, a: &AddSeries) -> Result<Vec<u32>, ArrError> {
        let (Some(show), _) = self.settled(a.tvdb_id).await? else {
            return Ok(Vec::new());
        };
        let off = |x: &&Value| x.get("monitored").and_then(Value::as_bool) != Some(true);
        let wanted = |x: &Value| {
            let n = u32::try_from(x.get("seasonNumber")?.as_u64()?).ok()?;
            a.seasons.contains(&n).then_some(n)
        };
        let id = show
            .get("id")
            .and_then(Value::as_i64)
            .ok_or(ArrError::Parse)?;
        let eps = self
            .h
            .get("/episode", &[("seriesId", &id.to_string())])
            .await?;
        let seasons = show.get("seasons").and_then(Value::as_array);
        let missing: std::collections::BTreeSet<u32> = seasons
            .into_iter()
            .flatten()
            .filter(off)
            .chain(
                eps.as_array()
                    .into_iter()
                    .flatten()
                    // Sonarr stops watching what it has a file of.
                    .filter(|e| e.get("hasFile").and_then(Value::as_bool) != Some(true))
                    .filter(off),
            )
            .filter_map(wanted)
            .collect();
        Ok(missing.into_iter().collect())
    }

    /// A show Sonarr has already gets the wanted seasons watched and searched; `None` when it does not have it.
    async fn adopt(&self, a: &AddSeries, tags: &[i64]) -> Result<Option<i64>, ArrError> {
        let (show, done) = self.settled(a.tvdb_id).await?;
        if !done {
            return Err(ArrError::Unfinished(
                "Sonarr legt die Serie noch an. Es wird gleich noch mal versucht.".into(),
            ));
        }
        if let Some(sr) = &show {
            let id = sr
                .get("id")
                .and_then(Value::as_i64)
                .ok_or(ArrError::Parse)?;
            let mut body = sr.clone();
            body["monitored"] = json!(true);
            body["tags"] = with_tags(sr.get("tags").unwrap_or(&Value::Null), tags);
            body["seasons"] =
                Self::season_list(sr.get("seasons").unwrap_or(&Value::Null), &a.seasons, false);
            self.h
                .call(Method::Put, &format!("/series/{id}"), &[], Some(&body))
                .await?;
            // Episodes of the wanted seasons must be monitored too, or nothing is searched.
            let eps = self
                .h
                .get("/episode", &[("seriesId", &id.to_string())])
                .await?;
            let ids: Vec<i64> = eps
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter(|e| {
                            e.get("monitored").and_then(Value::as_bool) != Some(true)
                                && e.get("seasonNumber")
                                    .and_then(Value::as_u64)
                                    .and_then(|n| u32::try_from(n).ok())
                                    .is_some_and(|n| a.seasons.contains(&n))
                        })
                        .filter_map(|e| e.get("id").and_then(Value::as_i64))
                        .collect()
                })
                .unwrap_or_default();
            if !ids.is_empty() {
                self.h
                    .call(
                        Method::Put,
                        "/episode/monitor",
                        &[],
                        Some(&json!({"episodeIds": ids, "monitored": true})),
                    )
                    .await?;
            }
            for n in &a.seasons {
                self.h
                    .call(
                        Method::Post,
                        "/command",
                        &[],
                        Some(&json!({"name": "SeasonSearch", "seriesId": id, "seasonNumber": n})),
                    )
                    .await?;
            }
            return Ok(Some(id));
        }
        Ok(None)
    }

    async fn add_new(&self, a: &AddSeries, tags: &[i64]) -> Result<i64, ArrError> {
        let looked = self
            .h
            .get(
                "/series/lookup",
                &[("term", &format!("tvdb:{}", a.tvdb_id))],
            )
            .await?;
        let seasons = looked
            .as_array()
            .and_then(|l| l.first())
            .and_then(|f| f.get("seasons"))
            .cloned()
            .unwrap_or(Value::Null);
        let body = json!({
            "title": a.title,
            "tvdbId": a.tvdb_id,
            "qualityProfileId": a.profile_id,
            "languageProfileId": a.language_profile_id.unwrap_or(1),
            "rootFolderPath": a.root_folder,
            "monitored": true,
            "seasonFolder": a.season_folder,
            "monitorNewItems": if a.monitor_new_seasons { "all" } else { "none" },
            "seriesType": a.series_type,
            "tags": tags,
            "seasons": Self::season_list(&seasons, &a.seasons, true),
            "addOptions": {"ignoreEpisodesWithFiles": true, "searchForMissingEpisodes": true},
        });
        let made = self
            .h
            .call(Method::Post, "/series", &[], Some(&body))
            .await?;
        made.get("id")
            .and_then(Value::as_i64)
            .ok_or(ArrError::Parse)
    }
}

impl<T: HttpTransport + 'static> ArrApi for SonarrClient<T> {
    fn status(&self) -> Fut<'_, ArrStatus> {
        Box::pin(async move { parse_status(&self.h.get("/system/status", &[]).await?) })
    }
    fn profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/qualityprofile", &[]).await?, "name") })
    }
    fn root_folders(&self) -> Fut<'_, Vec<RootFolder>> {
        Box::pin(async move { parse_root_folders(&self.h.get("/rootfolder", &[]).await?) })
    }
    fn tags(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move { parse_named(&self.h.get("/tag", &[]).await?, "label") })
    }
    fn title_tags(&self, title_id: i64) -> Fut<'_, Option<(i64, Vec<i64>)>> {
        Box::pin(async move { self.h.title_tags(&tagging::SHOWS, title_id).await })
    }
    fn set_tag(&self, number: i64, tag: i64, on: bool) -> Fut<'_, ()> {
        Box::pin(async move { self.h.set_tag(&tagging::SHOWS, number, tag, on).await })
    }
    fn make_tag<'a>(&'a self, label: &'a str) -> Fut<'a, i64> {
        Box::pin(async move { self.h.ensure_tag(label).await })
    }
    fn language_profiles(&self) -> Fut<'_, Vec<Named>> {
        Box::pin(async move {
            match self.h.get("/languageprofile", &[]).await {
                // Sonarr v4 still serves the route, with one stub `Deprecated` entry that no
                // request may choose (seen on 4.0.20); only v3 lists real profiles.
                Ok(v) => Ok(parse_named(&v, "name")?
                    .into_iter()
                    .filter(|p| p.name != "Deprecated")
                    .collect()),
                // Older Sonarr v4 builds answer 404 here.
                Err(ArrError::NotFound) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        })
    }
    fn add_movie(&self, _add: &AddMovie) -> Fut<'_, i64> {
        Box::pin(async { Err(ArrError::Unsupported) })
    }
    fn add_series(&self, add: &AddSeries) -> Fut<'_, i64> {
        let add = add.clone();
        Box::pin(async move { self.do_add(&add).await })
    }
    fn queue(&self) -> Fut<'_, Vec<QueueItem>> {
        Box::pin(async move {
            self.h.refresh_downloads().await;
            let v = self
                .h
                .queue_records(&[("includeSeries", "true"), ("includeEpisode", "true")])
                .await?;
            parse_queue(&v, "seriesId", "series")
        })
    }
    fn failed_downloads(&self, after: i64) -> Fut<'_, Vec<FailedDownload>> {
        Box::pin(async move {
            let query = [HISTORY_QUERY, &[("includeEpisode", "true")]].concat();
            let v = self.h.get("/history", &query).await?;
            parse_failed_history(&v, "seriesId", after)
        })
    }
    fn offers(&self, number: i64, season: Option<u32>) -> Fut<'_, Offers> {
        Box::pin(async move {
            // Without a season Sonarr would answer with the newest releases of everything.
            let (n, s) = (
                number.to_string(),
                season.ok_or(ArrError::Unsupported)?.to_string(),
            );
            let of = [("seriesId", n.as_str()), ("seasonNumber", s.as_str())];
            parse_offers(&self.h.get("/release", &of).await?)
        })
    }
    fn not_stuck<'a>(&'a self, id: i64, seasons: &'a [u32]) -> Fut<'a, bool> {
        Box::pin(async move {
            match self.h.get(&format!("/series/{id}"), &[]).await {
                // Sonarr's episodeCount counts monitored episodes that aired or have a file.
                Ok(v) => {
                    let fine = |of: &Value| {
                        let n = |k: &str| {
                            of.pointer(&format!("/statistics/{k}"))
                                .and_then(Value::as_i64)
                        };
                        n("episodeFileCount").is_some_and(|n| n > 0) || n("episodeCount") == Some(0)
                    };
                    let all = v.get("seasons").and_then(Value::as_array);
                    // A season Sonarr says nothing of (it has not heard of it yet): the show as a whole counts.
                    let of = |n: &u32| {
                        all.into_iter()
                            .flatten()
                            .find(|s| {
                                s.get("seasonNumber").and_then(Value::as_u64) == Some((*n).into())
                            })
                            .filter(|s| s.get("statistics").is_some())
                            .unwrap_or(&v)
                    };
                    Ok(if seasons.is_empty() {
                        fine(&v)
                    } else {
                        seasons.iter().all(|n| fine(of(n)))
                    })
                }
                Err(ArrError::NotFound) => Ok(false),
                Err(e) => Err(e),
            }
        })
    }
    fn number_of(&self, tvdb_id: i64) -> Fut<'_, Option<i64>> {
        Box::pin(async move { self.h.number_in("/series", "tvdbId", tvdb_id).await })
    }
    fn held(&self, id: i64, tvdb_id: i64) -> Fut<'_, Vec<(u32, u32)>> {
        Box::pin(async move {
            let show = self.h.must_be("/series", id, "tvdbId", tvdb_id).await?;
            let seasons = show.get("seasons").and_then(Value::as_array);
            let read = |s: &Value| {
                let n = s.get("seasonNumber")?.as_u64()?;
                let have = s.pointer("/statistics/episodeFileCount")?.as_u64()?;
                Some((u32::try_from(n).ok()?, u32::try_from(have).ok()?))
            };
            Ok(seasons.into_iter().flatten().filter_map(read).collect())
        })
    }
    fn files(&self, id: i64, tvdb_id: i64) -> Fut<'_, Vec<u32>> {
        Box::pin(async move { self.h.seasons_with_files(id, tvdb_id).await })
    }
    fn reads<'a>(&'a self, path: &'a str, title: &'a str) -> Fut<'a, Reading> {
        Box::pin(async move { self.h.reads(path, title).await })
    }
    fn holding(&self, number: i64, title: i64) -> Fut<'_, Holding> {
        Box::pin(async move { self.h.holding(&files::SONARR, number, title).await })
    }
    fn title_files(&self, title: i64) -> Fut<'_, Vec<FileRow>> {
        Box::pin(async move { self.h.title_files(&files::SONARR, title).await })
    }
    fn history_end(&self) -> Fut<'_, i64> {
        Box::pin(async { self.h.history_end().await })
    }
    fn quiet(&self, q: &Quiet) -> Fut<'_, ()> {
        let q = q.clone();
        Box::pin(async move { self.h.quiet(&files::SONARR, &q).await })
    }
    fn delete_file(&self, f: &Doomed) -> Fut<'_, ()> {
        let f = f.clone();
        Box::pin(async move { self.h.delete_file(&files::SONARR, &f).await })
    }
    fn still(&self, number: i64, title: i64, f: &Doomed) -> Fut<'_, bool> {
        let f = f.clone();
        Box::pin(async move { self.h.still(&files::SONARR, number, title, &f).await })
    }
    fn is_quiet(&self, q: &Quiet) -> Fut<'_, bool> {
        let q = q.clone();
        Box::pin(async move { self.h.is_quiet(&files::SONARR, &q).await })
    }
    fn at_work(&self, number: i64) -> Fut<'_, AtWork> {
        Box::pin(async move { self.h.at_work(&files::SONARR, number).await })
    }
    fn searches(&self, number: i64) -> Fut<'_, Vec<Search>> {
        Box::pin(async move { self.h.searches(&files::SONARR, number).await })
    }
    fn downloads(&self) -> Fut<'_, Vec<DownloadRow>> {
        Box::pin(async move {
            self.h.refresh_downloads().await;
            let all = self.h.queue_records(&[]).await?;
            files::download_rows(&files::SONARR, &all)
        })
    }
    fn cancel(&self, row: i64) -> Fut<'_, ()> {
        Box::pin(async move { self.h.cancel(row).await })
    }
    fn folders(&self) -> Fut<'_, Vec<String>> {
        Box::pin(async move { self.h.folders(&files::SONARR).await })
    }
    fn homes(&self) -> Fut<'_, Vec<Home>> {
        Box::pin(async move { self.h.homes(&files::SONARR).await })
    }
    fn lying(&self, folder: &str) -> Fut<'_, Option<Vec<Lying>>> {
        let folder = folder.to_owned();
        Box::pin(async move { self.h.lying(&folder).await })
    }
    fn disks(&self) -> Fut<'_, Vec<DiskRow>> {
        Box::pin(async move { self.h.disks().await })
    }
}
