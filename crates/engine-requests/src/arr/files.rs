//! The files of one title in Radarr or Sonarr: what the service says about them, word for word, and deleting one by its number.
//! Nothing here judges anything: an answer that lacks a field leaves it `None`, and what that means is for
//! `service::file_delete`. No other file of the workspace may delete a file through these services (see `tests/it/one_place.rs`).

use serde_json::{Value, json};
use swiftly_net::{HttpTransport, Method};

use super::{ArrError, ArrHttp, AtWork, Search, refuse, s};
use crate::service::file_delete::{Doomed, Quiet};

/// Everything one service says about one title at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Holding {
    pub number: Option<i64>,
    /// TMDB id of a film, TVDB id of a show.
    pub title: Option<i64>,
    /// When the title was added to the service: a service that was set up anew gives another time.
    pub added: Option<String>,
    pub folder: Option<String>,
    /// How many episodes with a file the entry itself says it has; a film: 0 or 1.
    pub filled: Option<u64>,
    /// Is the title looked for at all? `None`: it does not say.
    pub watched: Option<bool>,
    /// Shows only: the seasons with the same.
    pub seasons: Vec<(Option<u32>, Option<bool>)>,
    pub files: Option<Vec<FileRow>>,
    /// Shows only.
    pub episodes: Option<Vec<EpisodeRow>>,
    pub history: Option<Vec<HistoryRow>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileRow {
    pub id: Option<i64>,
    /// The number of the title it belongs to.
    pub owner: Option<i64>,
    /// Shows only.
    pub season: Option<u32>,
    pub path: Option<String>,
    pub size: Option<u64>,
    /// When the service took it in (Unix seconds).
    pub added: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EpisodeRow {
    pub id: Option<i64>,
    pub owner: Option<i64>,
    pub season: Option<u32>,
    pub number: Option<u32>,
    pub has_file: Option<bool>,
    /// 0: none.
    pub file: Option<i64>,
    pub watched: Option<bool>,
    /// Counted through the whole show.
    pub absolute: Option<u32>,
}

/// What Sonarr reads in the path of a file (`Parser.ParsePath`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    /// It clearly reads no episode at all.
    pub nothing: bool,
    /// It may be a special, which is found by its title.
    pub special: bool,
    pub season: Option<u32>,
    pub episodes: Vec<u32>,
    pub absolute: Vec<u32>,
    pub full_season: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HistoryRow {
    pub id: Option<i64>,
    pub owner: Option<i64>,
    /// "grabbed", "downloadFolderImported", ...
    pub kind: Option<String>,
    pub download: Option<String>,
    /// Where an import put the file.
    pub path: Option<String>,
    pub size: Option<u64>,
    pub file: Option<i64>,
    /// Unix seconds.
    pub at: Option<i64>,
}

/// One row of the queue. A download of a whole season has one row per episode, all with the same `download`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DownloadRow {
    pub id: i64,
    /// `None`: the service does not know what it is.
    pub owner: Option<i64>,
    /// Shows only.
    pub season: Option<u32>,
    pub name: String,
    /// The number the download program gave it; `None` while it waits to be handed over.
    pub download: Option<String>,
    pub size: u64,
    pub left: u64,
}

/// A subtitle or another file the service keeps with a film.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExtraRow {
    /// The file it goes with.
    pub file: Option<i64>,
    /// Below the folder of the entry.
    pub path: Option<String>,
}

/// Where a title lies that the service has files of.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Home {
    pub number: Option<i64>,
    pub folder: Option<String>,
}

/// A file in a folder the service shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lying {
    pub name: Option<String>,
    /// When it was written (Unix seconds).
    pub modified: Option<i64>,
}

/// A disk (or another mounted folder) as the service sees it, in bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskRow {
    pub path: String,
    pub free: Option<u64>,
    pub total: Option<u64>,
}

/// `2026-12-25T14:43:00Z` (fractions and nothing else after the seconds) as Unix seconds.
fn unix(v: &Value, k: &str) -> Option<i64> {
    unix_of(v.get(k)?.as_str()?)
}
pub(crate) fn unix_of(t: &str) -> Option<i64> {
    let t = t.strip_suffix('Z')?;
    let t = match t.split_once('.') {
        Some((t, f)) if f.bytes().all(|b| b.is_ascii_digit()) => t,
        Some(_) => return None,
        None => t,
    };
    let (day, clock) = t.split_once('T')?;
    let three = |t: &str, by: char| -> Option<[i64; 3]> {
        let l: Vec<i64> = t.split(by).map(|x| x.parse().ok()).collect::<Option<_>>()?;
        l.try_into().ok()
    };
    let ([y, m, d], [h, min, sec]) = (three(day, '-')?, three(clock, ':')?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since 1970 with years that start in March, so the leap day is the last one.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60 + sec)
}

fn int(v: &Value, k: &str) -> Option<i64> {
    v.get(k)?.as_i64()
}
fn small(v: &Value, k: &str) -> Option<u32> {
    u32::try_from(v.get(k)?.as_u64()?).ok()
}
fn flag(v: &Value, k: &str) -> Option<bool> {
    v.get(k).and_then(Value::as_bool)
}
/// The history writes numbers as text.
fn loose(v: &Value, k: &str) -> Option<i64> {
    let x = v.get("data")?.get(k)?;
    x.as_i64().or_else(|| x.as_str()?.parse().ok())
}
fn rows<T>(v: &Value, row: impl Fn(&Value) -> T) -> Option<Vec<T>> {
    Some(v.as_array()?.iter().map(row).collect())
}

/// The words Radarr and Sonarr use for the same things.
pub(super) struct Words {
    pub entry: &'static str,
    pub title: &'static str,
    pub files: &'static str,
    pub owner: &'static str,
    pub history: &'static str,
}

pub(super) const RADARR: Words = Words {
    entry: "/movie",
    title: "tmdbId",
    files: "/moviefile",
    owner: "movieId",
    history: "/history/movie",
};
pub(super) const SONARR: Words = Words {
    entry: "/series",
    title: "tvdbId",
    files: "/episodefile",
    owner: "seriesId",
    history: "/history/series",
};

pub(super) fn download_rows(w: &Words, all: &Value) -> Result<Vec<DownloadRow>, ArrError> {
    let bytes =
        |r: &Value, k: &str| r.get(k).and_then(Value::as_f64).unwrap_or(0.0).max(0.0) as u64;
    all.as_array()
        .ok_or(ArrError::Parse)?
        .iter()
        .map(|r| {
            Ok(DownloadRow {
                id: int(r, "id").ok_or(ArrError::Parse)?,
                owner: int(r, w.owner),
                season: super::season_of(r),
                name: s(r, "title").unwrap_or_default(),
                download: s(r, "downloadId").filter(|d| !d.is_empty()),
                size: bytes(r, "size"),
                left: bytes(r, "sizeleft"),
            })
        })
        .collect()
}

/// Does a command speak of the entry `number`? Radarr and Sonarr name it as `movieId`, `movieIds`, `seriesId` or `seriesIds`.
fn speaks_of(command: &Value, w: &Words, number: i64) -> bool {
    let body = command.get("body").unwrap_or(command);
    let many = format!("{}s", w.owner);
    int(body, w.owner) == Some(number)
        || body
            .get(&many)
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(|n| n.as_i64() == Some(number)))
}

/// Commands that touch no file of a title. Every other one without a title may be an import, a scan or a search over all of them.
const HARMLESS: &[&str] = &[
    "ApplicationUpdate",
    "ApplicationUpdateCheck",
    "ApplicationCheckUpdate",
    "Backup",
    "CheckHealth",
    "CleanUpRecycleBin",
    "Housekeeping",
    "ImportListSync",
    "MessagingCleanup",
    "RefreshCollections",
    "RefreshMonitoredDownloads",
    "UpdateSceneMapping",
];

/// Does a command name no entry at all? The import of finished downloads, a manual import and a scan of a folder do not say whose
/// files they bring.
fn speaks_of_none(command: &Value, w: &Words) -> bool {
    let body = command.get("body").unwrap_or(command);
    let many = body
        .get(format!("{}s", w.owner))
        .and_then(Value::as_array)
        .is_some_and(|l| !l.is_empty());
    !many && int(body, w.owner).is_none_or(|n| n <= 0)
}

/// Imports somebody ordered: they bring files without a download in the queue.
const BY_HAND: &[&str] = &[
    "DownloadedEpisodesScan",
    "DownloadedMoviesScan",
    "ManualImport",
];

fn is_over(command: &Value) -> bool {
    s(command, "status").is_some_and(|s| {
        ["completed", "failed", "aborted", "cancelled", "orphaned"]
            .iter()
            .any(|d| s.eq_ignore_ascii_case(d))
    })
}

/// What a command searches for, when it is one that searches and this title is among it.
fn search_of(command: &Value, w: &Words, number: i64) -> Option<Search> {
    let body = command.get("body").unwrap_or(command);
    let name = s(command, "name")?.to_lowercase();
    let mine = speaks_of(command, w, number);
    match name.as_str() {
        "moviessearch" | "seriessearch" if mine => Some(Search::Title),
        "seasonsearch" if mine => small(body, "seasonNumber").map(Search::Season),
        "episodesearch" => {
            let l = body.get("episodeIds")?.as_array()?;
            Some(Search::Episodes(
                l.iter().filter_map(Value::as_i64).collect(),
            ))
        }
        "missingmoviessearch" | "missingepisodesearch" if mine || speaks_of_none(command, w) => {
            Some(Search::Title)
        }
        _ => None,
    }
}

/// The entries an import by hand names with its files; empty when it does not say it of every file.
fn import_of(command: &Value, w: &Words) -> Vec<i64> {
    let body = command.get("body").unwrap_or(command);
    let files = body.get("files").and_then(Value::as_array);
    let of = |f: &Value| int(f, w.owner).filter(|n| *n > 0);
    files
        .and_then(|l| l.iter().map(of).collect::<Option<Vec<i64>>>())
        .unwrap_or_default()
}

impl<T: HttpTransport> ArrHttp<T> {
    async fn file_rows(&self, w: &Words, number: i64) -> Result<Option<Vec<FileRow>>, ArrError> {
        let v = self.get(w.files, &[(w.owner, &number.to_string())]).await?;
        Ok(rows(&v, |f| FileRow {
            id: int(f, "id"),
            owner: int(f, w.owner),
            season: small(f, "seasonNumber"),
            path: s(f, "path"),
            size: f.get("size").and_then(Value::as_u64),
            added: unix(f, "dateAdded"),
        }))
    }

    async fn episode_rows(&self, number: i64) -> Result<Option<Vec<EpisodeRow>>, ArrError> {
        let owner = SONARR.owner;
        let v = self
            .get("/episode", &[(owner, &number.to_string())])
            .await?;
        Ok(rows(&v, |e| EpisodeRow {
            id: int(e, "id"),
            owner: int(e, owner),
            season: small(e, "seasonNumber"),
            number: small(e, "episodeNumber"),
            has_file: e.get("hasFile").and_then(Value::as_bool),
            file: int(e, "episodeFileId"),
            watched: flag(e, "monitored"),
            absolute: small(e, "absoluteEpisodeNumber"),
        }))
    }

    /// How Sonarr reads the path of a file, as it sees it. It only looks at the path, but asks for a title.
    /// `title`: a word of ours that has to come back, or it is no answer to this question.
    pub(super) async fn reads(&self, path: &str, title: &str) -> Result<Reading, ArrError> {
        let v = self
            .get("/parse", &[("title", title), ("path", path)])
            .await?;
        if s(&v, "title").as_deref() != Some(title) {
            return Err(ArrError::Parse);
        }
        let Some(x) = v.get("parsedEpisodeInfo") else {
            // All that is left of its answer (4.0.20) when it reads nothing.
            v.get("customFormatScore").ok_or(ArrError::Parse)?;
            return Ok(Reading {
                nothing: true,
                ..Reading::default()
            });
        };
        let numbers = |k: &str| -> Result<Vec<u32>, ArrError> {
            let l = x.get(k).and_then(Value::as_array).ok_or(ArrError::Parse)?;
            let one = |n: &Value| n.as_u64().and_then(|n| u32::try_from(n).ok());
            l.iter()
                .map(one)
                .collect::<Option<_>>()
                .ok_or(ArrError::Parse)
        };
        Ok(Reading {
            season: small(x, "seasonNumber"),
            episodes: numbers("episodeNumbers")?,
            absolute: numbers("absoluteEpisodeNumbers")?,
            full_season: flag(x, "fullSeason").ok_or(ArrError::Parse)?,
            nothing: false,
            special: ["special", "isPossibleSpecialEpisode"]
                .iter()
                // Only a clear no is one.
                .any(|k| flag(x, k) != Some(false)),
        })
    }

    /// What the service says about its entry `number`. Without that number the error tells whether it has `title` elsewhere.
    pub(super) async fn holding(
        &self,
        w: &Words,
        number: i64,
        title: i64,
    ) -> Result<Holding, ArrError> {
        let entry = match self.get(&format!("{}/{number}", w.entry), &[]).await {
            Err(ArrError::NotFound) => {
                let all = self.get(w.entry, &[(w.title, &title.to_string())]).await?;
                if all.as_array().ok_or(ArrError::Parse)?.is_empty() {
                    return Err(ArrError::Gone);
                }
                return refuse(
                    "Radarr oder Sonarr führt diesen Titel jetzt unter einer anderen Nummer.",
                );
            }
            v => v?,
        };
        let of = number.to_string();
        let show = w.owner == SONARR.owner;
        let episodes = if show {
            self.episode_rows(number).await?
        } else {
            None
        };
        let v = self.get(w.history, &[(w.owner, &of)]).await?;
        let history = rows(&v, |h| HistoryRow {
            id: int(h, "id"),
            owner: int(h, w.owner),
            kind: s(h, "eventType"),
            download: s(h, "downloadId"),
            path: h.get("data").and_then(|d| s(d, "importedPath")),
            size: loose(h, "size").and_then(|n| u64::try_from(n).ok()),
            file: loose(h, "fileId"),
            at: unix(h, "date"),
        });
        Ok(Holding {
            number: int(&entry, "id"),
            title: int(&entry, w.title),
            added: s(&entry, "added"),
            folder: s(&entry, "path"),
            filled: if show {
                entry
                    .pointer("/statistics/episodeFileCount")
                    .and_then(Value::as_u64)
            } else {
                entry.get("hasFile").and_then(Value::as_bool).map(u64::from)
            },
            watched: flag(&entry, "monitored"),
            seasons: entry
                .get("seasons")
                .and_then(|l| rows(l, |x| (small(x, "seasonNumber"), flag(x, "monitored"))))
                .unwrap_or_default(),
            files: self.file_rows(w, number).await?,
            episodes,
            history,
        })
    }

    /// The seasons the show `number` has files of right now, if it is the show `tvdb`. Any doubt is an error.
    pub(super) async fn seasons_with_files(
        &self,
        number: i64,
        tvdb: i64,
    ) -> Result<Vec<u32>, ArrError> {
        let w = &SONARR;
        let show = self.must_be(w.entry, number, w.title, tvdb).await?;
        let list = self.file_rows(w, number).await?.ok_or(ArrError::Parse)?;
        let eps = self.episode_rows(number).await?.ok_or(ArrError::Parse)?;
        let mut seasons = std::collections::BTreeSet::new();
        let mut known = std::collections::BTreeSet::new();
        for f in &list {
            match (f.id.filter(|n| *n > 0), f.season) {
                (Some(id), Some(season)) if f.owner == Some(number) => {
                    known.insert(id);
                    seasons.insert(season);
                }
                _ => return Err(ArrError::Parse),
            }
        }
        for e in &eps {
            let season = e.season.ok_or(ArrError::Parse)?;
            if e.owner.is_some_and(|n| n != number) {
                return Err(ArrError::Parse);
            }
            if let Some(file) = e.file.filter(|n| *n > 0) {
                if !known.contains(&file) {
                    return Err(ArrError::Parse);
                }
                seasons.insert(season);
            }
        }
        // It counts episodes: one file may hold several.
        let counted = show
            .pointer("/statistics/episodeFileCount")
            .and_then(Value::as_u64);
        if list.is_empty() && counted.is_some_and(|n| n > 0) {
            return Err(ArrError::Parse);
        }
        Ok(seasons.into_iter().collect())
    }

    /// Every file this service has of `title`, under whatever number.
    pub(super) async fn title_files(
        &self,
        w: &Words,
        title: i64,
    ) -> Result<Vec<FileRow>, ArrError> {
        let all = self.get(w.entry, &[(w.title, &title.to_string())]).await?;
        let mut out = Vec::new();
        for x in all.as_array().ok_or(ArrError::Parse)? {
            // A service that ignores the question answers with everything it has.
            match (int(x, "id"), int(x, w.title)) {
                (Some(number), Some(t)) if t == title => {
                    out.extend(self.file_rows(w, number).await?.ok_or(ArrError::Parse)?);
                }
                (Some(_), Some(_)) => {}
                _ => return Err(ArrError::Parse),
            }
        }
        Ok(out)
    }

    /// The number of the newest history row; 0 for an empty history.
    pub(super) async fn history_end(&self) -> Result<i64, ArrError> {
        let query = [
            ("page", "1"),
            ("pageSize", "10"),
            ("sortKey", "date"),
            ("sortDirection", "descending"),
        ];
        let v = self.get("/history", &query).await?;
        let l = v
            .get("records")
            .and_then(Value::as_array)
            .ok_or(ArrError::Parse)?;
        let ids: Option<Vec<i64>> = l.iter().map(|r| int(r, "id")).collect();
        Ok(ids.ok_or(ArrError::Parse)?.into_iter().max().unwrap_or(0))
    }

    /// The service stops looking for what goes; everything else of the title stays watched as it was.
    pub(super) async fn quiet(&self, w: &Words, q: &Quiet) -> Result<(), ArrError> {
        let path = format!("{}/{}", w.entry, q.number());
        let mut entry = self.get(&path, &[]).await?;
        if q.film() || q.whole() {
            entry["monitored"] = json!(false);
        }
        for x in entry
            .get_mut("seasons")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if q.whole() || small(x, "seasonNumber").is_some_and(|n| q.seasons().contains(&n)) {
                x["monitored"] = json!(false);
            }
        }
        if q.film() || q.whole() || !q.seasons().is_empty() {
            self.call(Method::Put, &path, &[], Some(&entry)).await?;
        }
        if !q.episodes().is_empty() {
            let body = json!({"episodeIds": q.episodes(), "monitored": false});
            self.call(Method::Put, "/episode/monitor", &[], Some(&body))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn is_quiet(&self, w: &Words, q: &Quiet) -> Result<bool, ArrError> {
        let entry = self
            .get(&format!("{}/{}", w.entry, q.number()), &[])
            .await?;
        let off = |v: &Value| v.get("monitored").and_then(Value::as_bool) == Some(false);
        if (q.film() || q.whole()) && !off(&entry) {
            return Ok(false);
        }
        if q.film() {
            return Ok(true);
        }
        let of = |x: &Value| {
            small(x, "seasonNumber").is_none_or(|n| q.whole() || q.seasons().contains(&n))
        };
        let seasons = entry
            .get("seasons")
            .and_then(Value::as_array)
            .ok_or(ArrError::Parse)?;
        if seasons.iter().any(|x| of(x) && !off(x)) {
            return Ok(false);
        }
        let v = self
            .get("/episode", &[(w.owner, &q.number().to_string())])
            .await?;
        let mut open = v.as_array().ok_or(ArrError::Parse)?.iter();
        Ok(!open.any(|e| int(e, "id").is_none_or(|n| q.episodes().contains(&n)) && !off(e)))
    }

    pub(super) async fn searches(&self, w: &Words, number: i64) -> Result<Vec<Search>, ArrError> {
        let v = self.get("/command", &[]).await?;
        let all = v.as_array().ok_or(ArrError::Parse)?.iter();
        let all = all.filter(|c| !is_over(c));
        Ok(all.filter_map(|c| search_of(c, w, number)).collect())
    }

    pub(super) async fn at_work(&self, w: &Words, number: i64) -> Result<AtWork, ArrError> {
        let v = self.get("/command", &[]).await?;
        let all = v.as_array().ok_or(ArrError::Parse)?.iter();
        let of = |c: &Value| {
            let name = s(c, "name").unwrap_or_default();
            let is = |l: &[&str]| l.iter().any(|x| x.eq_ignore_ascii_case(&name));
            if is_over(c) {
                return AtWork::Nothing;
            }
            let files = import_of(c, w);
            if speaks_of(c, w, number) || files.contains(&number) {
                AtWork::This
            } else if !speaks_of_none(c, w) || is(HARMLESS) {
                AtWork::Nothing
            } else if files.is_empty() && is(BY_HAND) {
                AtWork::This
            } else {
                AtWork::Something
            }
        };
        Ok(all.map(of).max().unwrap_or(AtWork::Nothing))
    }

    pub(super) async fn still(
        &self,
        w: &Words,
        number: i64,
        title: i64,
        f: &Doomed,
    ) -> Result<bool, ArrError> {
        self.must_be(w.entry, number, w.title, title).await?;
        let v = match self.get(&format!("{}/{}", w.files, f.file()), &[]).await {
            Err(ArrError::NotFound) => return Ok(false),
            v => v?,
        };
        Ok(int(&v, "id") == Some(f.file())
            && int(&v, w.owner) == Some(number)
            && s(&v, "path").as_deref() == Some(f.path())
            && v.get("size").and_then(Value::as_u64) == Some(f.size()))
    }

    /// Gone from the queue already is what was wanted.
    pub(super) async fn cancel(&self, row: i64) -> Result<(), ArrError> {
        let query = [
            ("removeFromClient", "true"),
            ("blocklist", "false"),
            ("skipRedownload", "true"),
        ];
        let path = format!("/queue/{row}");
        match self.call(Method::Delete, &path, &query, None).await {
            Ok(_) | Err(ArrError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn extras(&self, number: i64) -> Result<Option<Vec<ExtraRow>>, ArrError> {
        let of = number.to_string();
        let v = match self.get("/extrafile", &[(RADARR.owner, &of)]).await {
            Err(ArrError::NotFound) => return Ok(None),
            v => v?,
        };
        let row = |x: &Value| ExtraRow {
            file: int(x, "movieFileId"),
            path: s(x, "relativePath"),
        };
        rows(&v, row).map(Some).ok_or(ArrError::Parse)
    }

    /// The folder of every title there is.
    pub(super) async fn folders(&self, w: &Words) -> Result<Vec<String>, ArrError> {
        let v = self.get(w.entry, &[]).await?;
        let l = rows(&v, |x| s(x, "path")).ok_or(ArrError::Parse)?;
        l.into_iter().collect::<Option<_>>().ok_or(ArrError::Parse)
    }

    /// Every title the service has files of. One that does not say whether it has any is among them.
    pub(super) async fn homes(&self, w: &Words) -> Result<Vec<Home>, ArrError> {
        let v = self.get(w.entry, &[]).await?;
        let all = v.as_array().ok_or(ArrError::Parse)?.iter();
        let count = |x: &Value| {
            x.pointer("/statistics/episodeFileCount")
                .and_then(Value::as_u64)
        };
        let filled = all.filter(|x| flag(x, "hasFile") != Some(false) && count(x) != Some(0));
        let home = |x: &Value| Home {
            number: int(x, "id"),
            folder: s(x, "path"),
        };
        Ok(filled.map(home).collect())
    }

    /// What lies in one folder of the disk the service sees; `None`: it does not tell.
    pub(crate) async fn lying(&self, folder: &str) -> Result<Option<Vec<Lying>>, ArrError> {
        let query = [
            ("path", folder),
            ("includeFiles", "true"),
            ("allowFoldersWithoutTrailingSlashes", "true"),
        ];
        let v = match self.get("/filesystem", &query).await {
            Err(ArrError::NotFound | ArrError::Http(..)) => return Ok(None),
            v => v?,
        };
        let row = |f: &Value| Lying {
            name: s(f, "name"),
            modified: unix(f, "lastModified"),
        };
        Ok(v.get("files").and_then(|l| rows(l, row)))
    }

    pub(crate) async fn disks(&self) -> Result<Vec<DiskRow>, ArrError> {
        let v = match self.get("/diskspace", &[]).await {
            Err(ArrError::NotFound | ArrError::Http(..) | ArrError::Parse) => return Ok(Vec::new()),
            v => v?,
        };
        let bytes = |x: &Value, k: &str| x.get(k).and_then(Value::as_u64);
        let row = |x: &Value| {
            Some(DiskRow {
                path: s(x, "path")?,
                free: bytes(x, "freeSpace"),
                total: bytes(x, "totalSpace"),
            })
        };
        Ok(rows(&v, row)
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .collect())
    }

    /// Deletes one file. Only `service::file_delete` can make a [`Doomed`].
    pub(super) async fn delete_file(&self, w: &Words, f: &Doomed) -> Result<(), ArrError> {
        let path = format!("{}/{}", w.files, f.file());
        match self.call(Method::Delete, &path, &[], None).await {
            Ok(_) | Err(ArrError::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_or_unknown() {
        let t = |s: &str| unix(&json!({"t": s}), "t");
        assert_eq!(t("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(t("2000-02-29T12:00:00Z"), Some(951_825_600));
        assert_eq!(t("2026-12-25T13:43:00.123Z"), Some(1_798_206_180));
        for odd in [
            "",
            "2026-12-25",
            "2026-12-25T13:43:00",
            "2026-13-01T00:00:00Z",
            "x-y-zT1:2:3Z",
            "2026-12-25T13:43:00+01:00",
        ] {
            assert_eq!(t(odd), None, "{odd}");
        }
    }
}
