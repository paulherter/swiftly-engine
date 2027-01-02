//! An administrator deletes a film or seasons of a show from the library, no matter whether somebody asked for it: the files, the
//! downloads, the requests and what the library shows. Radarr and Sonarr delete the files, one by one by their numbers; the entry
//! stays there and is not looked for any more. What may go is decided in `judge` alone, and read again right before.
//!
//! They take what lies beside a file along with it. So the preview lists all of that, the person confirms the list, and no file goes
//! that is not in it (docs/API.md, `list`). Names only sort the list; what is in it comes from the disk.
//!
//! The way: look and compare with what the person saw, tell the service to stop looking, cancel its downloads, look once more,
//! delete file by file and see on the disk that it is gone, then the requests, then the library. Whatever breaks off names what is
//! gone and what is not, and a second delete does the rest.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use engine_domain::requests::{
    LibraryFile, LibraryTitle, Request, RequestFilter, RequestKind, RequestState,
};
use engine_domain::{EngineError, Event, Id};
use futures_util::StreamExt as _;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::file_delete::{Place as Spot, name, order, orders, tail};
use super::{Actor, Requests};
use crate::arr::{ArrApi, ArrError, AtWork, DownloadRow, Holding, Search};
pub use disk::FileKind;
use disk::OnDisk;
pub(super) use disk::{alike, seasons_in};
use judge::{Asked, Case, Entry, Facts, Place, Row, Service, Target, judge};
use said::{list_changed, say};

mod disk;
mod judge;
mod own;
pub(crate) mod place;
mod said;

pub use said::{Code, Said};

/// Not released: the engine deletes files itself when neither Radarr nor Sonarr knows the title. A switch of its own beside
/// `RELEASED.delete_title`, which has to be open too. Fixed in code like that one.
pub(super) const OWN_WAY: bool = false;

/// So many files that stay are named one by one per part.
const NAMED: usize = 20;
/// How long a service gets to finish what it is doing, and to let go of a download.
const PATIENCE: u32 = 20;
const STEP: Duration = Duration::from_millis(500);
/// So many files of a show Sonarr is asked about at one look, so many at once, and so long; what is left counts as one of every season.
const QUESTIONS: usize = 3000;
const AT_ONCE: usize = 8;
const READING: Duration = Duration::from_secs(20);
/// How long one may think about whether it has a title at all.
const SOON: Duration = Duration::from_secs(3);

/// The requests whose title is being deleted right now. After a restart in the middle nothing comes for them any more.
const NOTE_KEY: &str = "requests.deleting";
/// By request the seasons that go; `None`: everything it is for.
type Ending = BTreeMap<Id, Option<BTreeSet<u32>>>;
/// Files a service was told to delete, as they lay on the disk right before. One that vanishes only after the wait (a recycle bin on
/// another disk, a network drive that answers from memory) can leave an empty folder, which alone would look like a disk that is away.
const ORDERED_KEY: &str = "requests.ordered";
type Ordered = BTreeMap<PathBuf, (i64, Spot)>;
/// So long this is kept; the scan has seen the folder by then.
const ORDERED_FOR_MS: i64 = 7 * 24 * 3_600_000;
const NOT_COMING: &str = engine_domain::requests::REMOVED_HERE;

/// Why nothing was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A sentence of the table in docs/API.md.
    Said(Box<Said>),
    Engine(EngineError),
}

impl From<EngineError> for Refusal {
    fn from(e: EngineError) -> Self {
        Refusal::Engine(e)
    }
}

impl From<Said> for Refusal {
    fn from(s: Said) -> Self {
        Refusal::Said(Box::new(s))
    }
}

impl Refusal {
    /// While a Seerr holds the requests nothing is deleted here.
    pub fn elsewhere() -> Self {
        say(Code::DeleteElsewhere, []).into()
    }

    /// An app from before the list: whoever used it has not seen what goes along.
    pub fn without_list() -> Self {
        say(Code::ListMissing, []).into()
    }
}

/// Which of these titles, seasons and episodes the person who asks may not see. An administrator can have limits, too.
pub type Sight = Arc<dyn Fn(&[Id]) -> engine_domain::Result<Vec<Id>> + Send + Sync>;

type Out<T> = std::result::Result<T, Refusal>;

/// A file that stays, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stay {
    pub name: String,
    #[serde(flatten)]
    said: StayView,
    #[serde(skip)]
    path: PathBuf,
    /// A video that may be the title: while it is there the title is not surely gone.
    #[serde(skip)]
    version: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct StayView {
    code: Code,
    values: Option<Map<String, Value>>,
    text: String,
}

impl From<Said> for StayView {
    fn from(said: Said) -> Self {
        StayView {
            code: said.code,
            values: said.values,
            text: said.text,
        }
    }
}

impl From<&Stay> for Said {
    fn from(s: &Stay) -> Self {
        Said {
            code: s.said.code,
            values: s.said.values.clone(),
            text: s.said.text.clone(),
        }
    }
}

impl Stay {
    fn new(path: &Path, said: Said) -> Stay {
        Stay {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            said: said.into(),
            path: path.to_owned(),
            version: false,
        }
    }

    pub fn code(&self) -> Code {
        self.said.code
    }
}

/// A file that can go with a part, as the preview shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    /// Of this very file as it is now.
    pub id: String,
    /// Below the folder of the title.
    pub path: String,
    pub kind: FileKind,
    /// It is not surely of a video of this part: the person has to tick it.
    pub needs_tick: bool,
    /// A folder of preview pictures has neither.
    pub bytes: Option<u64>,
    pub count: Option<u32>,
    /// The parts that all have to be chosen for it to go; `None`: it goes with this one.
    pub only_with: Option<Vec<String>>,
    /// It lies in a folder like `extras`, and the service has it as no episode or film in the same look. An app shows all of these in one line that unfolds.
    pub extra: bool,
    /// A video outside such a folder that only its name calls a trailer or another extra (`-trailer`), and that Sonarr knows as a video
    /// but has as no episode. It is asked about like any other file.
    pub trailer: bool,
    #[serde(skip)]
    file: PathBuf,
}

/// A file that is not there any more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Gone {
    pub path: String,
    pub kind: FileKind,
    /// It was in the confirmed list.
    pub listed: bool,
}

/// A file that was to go and is still there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    pub path: String,
    pub kind: FileKind,
    #[serde(flatten)]
    said: StayView,
}

/// `why` with its `code` and `values`, all three or none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Why {
    pub why: Option<String>,
    pub code: Option<Code>,
    pub values: Option<Map<String, Value>>,
}

impl From<Option<&Said>> for Why {
    fn from(s: Option<&Said>) -> Self {
        s.map_or_else(Why::default, |s| Why {
            why: Some(s.text.clone()),
            code: Some(s.code),
            values: s.values.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemView {
    pub id: String,
    /// `movie` or `series`.
    pub kind: &'static str,
    pub title: String,
    pub year: Option<i32>,
}

/// `GET /items/{id}/delete-preview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TitlePreview {
    pub fingerprint: String,
    pub item: ItemView,
    pub running: bool,
    pub possible: bool,
    #[serde(flatten)]
    pub why: Why,
    pub parts: Vec<PartView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartView {
    pub id: String,
    pub season: Option<u32>,
    /// `hd` or `4k`.
    pub quality: &'static str,
    pub picture: Option<&'static str>,
    pub service: Option<String>,
    /// `radarr`, `sonarr`, `engine` or none.
    pub way: Option<&'static str>,
    pub files: usize,
    pub episodes: u32,
    pub bytes: u64,
    pub downloads: Vec<DownloadView>,
    pub requests: usize,
    /// Which ones: a request over several seasons stands at each of them.
    #[serde(rename = "requestIds")]
    pub request_ids: Vec<String>,
    /// It is ticked at the service: that takes what comes along, for it or a better file of it.
    pub watched: bool,
    /// The service searches for it right now.
    pub searching: bool,
    pub possible: bool,
    #[serde(flatten)]
    pub why: Why,
    pub list: Vec<Listed>,
    pub stays: Vec<Stay>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DownloadView {
    pub name: String,
    pub bytes: u64,
    pub progress: u8,
}

/// `POST /items/{id}/delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleDeleted {
    /// Every chosen video is gone, seen on the disk, and cleaned up. What lay beside them: `gone` and `left`.
    pub done: bool,
    pub text: Option<String>,
    pub code: Option<Code>,
    pub values: Option<Map<String, Value>>,
    pub parts: Vec<PartDone>,
    pub stays: Vec<Stay>,
    /// What was in the folders before and is not any more.
    pub gone: Vec<Gone>,
    /// What was confirmed and is still there.
    pub left: Vec<Left>,
    pub requests: usize,
    pub downloads: usize,
    pub item_gone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PartDone {
    pub id: String,
    pub season: Option<u32>,
    pub quality: &'static str,
    pub files: usize,
    pub bytes: u64,
    pub left: usize,
    #[serde(flatten)]
    pub why: Why,
}

fn quality(is_4k: bool) -> &'static str {
    if is_4k { "4k" } else { "hd" }
}

/// The number the services know the title by.
fn number_in(titles: &[LibraryTitle], kind: RequestKind) -> Option<i64> {
    titles.iter().find_map(|t| match kind {
        RequestKind::Movie => t.tmdb_id,
        RequestKind::Tv => t.tvdb_id,
    })
}

/// What a service that did not answer as it should means for the whole.
fn trouble(e: &ArrError, service: &str) -> Said {
    let code = match e {
        ArrError::Unauthorized => Code::ServiceKey,
        ArrError::Parse | ArrError::Invalid(_) | ArrError::Gone => Code::ServiceTitleUnclear,
        _ => Code::ServiceSilent,
    };
    say(code, [("service", json!(service))])
}

/// The title is being deleted until this is dropped, however that ends.
struct Running {
    all: Requests,
    ids: Vec<Id>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut rt = self.all.rt();
        for id in &self.ids {
            rt.deleting.remove(id);
        }
    }
}

/// A file that was in the folders of what goes before anything was deleted.
#[derive(Clone)]
struct Before {
    file: PathBuf,
    /// The folder it was found in.
    top: PathBuf,
    path: String,
    kind: FileKind,
    listed: bool,
}

/// How far a delete came.
struct Work {
    /// The ids of the files the person confirmed, and what lay there then.
    confirmed: BTreeSet<String>,
    before: Vec<Before>,
    facts: Facts,
    case: Case,
    chosen: BTreeSet<usize>,
    /// By part.
    done: BTreeMap<usize, PartDone>,
    /// Parts with everything of them gone.
    finished: BTreeSet<usize>,
    /// Files of the library that are gone from the disk.
    gone: Vec<Id>,
    /// So many files are still to go; one of several seasons is one file.
    left: usize,
    downloads: usize,
    /// A service was told something, so "nothing happened" is no longer true.
    told: Option<String>,
    /// The first service that confirmed that it does not look for it any more.
    quiet: Option<String>,
    /// Where nothing is looked for any more, by the word of the service or because none has the title.
    ended: BTreeSet<Place>,
    /// A service took the order for a file that is still seen, or did not answer: it may go at any moment.
    ordered: bool,
}

impl Requests {
    /// The turn of a title in Radarr and Sonarr, see `sending`.
    fn turn_of(&self, kind: RequestKind, tmdb: Option<i64>) -> Arc<tokio::sync::Mutex<()>> {
        let mut rt = self.rt();
        rt.sending.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(rt.sending.entry((kind.as_str(), tmdb)).or_default())
    }

    /// Administrators only, and only in a version that may delete.
    pub fn may_delete_titles(&self, a: &Actor) -> Out<()> {
        if !a.admin {
            return Err(EngineError::Forbidden.into());
        }
        if !self.released.delete_title {
            return Err(say(Code::DeleteLocked, []).into());
        }
        Ok(())
    }

    /// Whether this server names the feature: it is released, and somebody is there who could delete.
    pub fn deletes_titles(&self) -> bool {
        self.released.delete_title
            && (self.own_way || self.c.arr.list().is_ok_and(|l| !l.is_empty()))
    }

    pub(super) async fn titles_of(&self, item: Id, sight: &Sight) -> Out<Vec<LibraryTitle>> {
        let sight = Arc::clone(sight);
        let l = self
            .blocking(move |s| {
                if sight(&[item])?.contains(&item) {
                    return Err(EngineError::NotFound);
                }
                s.cleanup_repo()?.title(item)
            })
            .await?;
        if l.is_empty() {
            return Err(EngineError::NotFound.into());
        }
        Ok(l)
    }

    /// Every request for the title, whatever became of it.
    fn asked_for(&self, titles: &[LibraryTitle]) -> engine_domain::Result<Vec<Request>> {
        let same = |a: Option<i64>, b: Option<i64>| a.is_some() && a == b;
        let of = |r: &Request| {
            titles.iter().any(|t| {
                r.kind == t.kind
                    && (same(t.tmdb_id, r.tmdb_id)
                        || (t.kind == RequestKind::Tv && same(t.tvdb_id, r.tvdb_id)))
            })
        };
        let mut out = Vec::new();
        loop {
            let page = self.c.repo.list(&RequestFilter {
                limit: 200,
                offset: out.len() as u32,
                ..Default::default()
            })?;
            let n = page.len();
            out.extend(page);
            if n < 200 {
                break;
            }
        }
        out.retain(of);
        Ok(out)
    }

    /// Everything there is to know about the title right now. Reads only.
    async fn gather(&self, item: Id, sight: &Sight) -> Out<Facts> {
        let titles = self.titles_of(item, sight).await?;
        let kind = titles.first().map_or(RequestKind::Movie, |t| t.kind);
        let mine = titles.clone();
        let see = Arc::clone(sight);
        let (rows, services, asked) = self
            .blocking(move |s| {
                let ids: Vec<Id> = mine.iter().map(|t| t.id).collect();
                let mut rows: BTreeMap<PathBuf, Row> = BTreeMap::new();
                let files = s.cleanup_repo()?.title_files(&ids)?;
                let of: Vec<Id> = files.iter().map(|f| f.item).collect();
                let closed: BTreeSet<Id> = see(&of)?.into_iter().collect();
                for f in files {
                    let hidden = closed.contains(&f.item);
                    let live = !f.missing;
                    let row = rows.entry(f.file.path.clone()).or_insert_with(|| Row {
                        ids: Vec::new(),
                        hidden: false,
                        disk: disk::on_disk(&f.file.path, &f.file.roots),
                        link: disk::is_link(&f.file.path),
                        modified: disk::modified(&f.file.path),
                        path: f.file.path.clone(),
                        roots: f.file.roots.clone(),
                        size: f.file.size,
                        season: f.file.season,
                        episodes: f.episodes,
                        uhd: f.uhd,
                        extra: f.extra,
                        live,
                    });
                    row.ids.push(f.file.id);
                    row.live |= live;
                    row.hidden |= hidden;
                }
                if rows.values().any(|r| r.disk == OnDisk::Away) {
                    let ordered = s.ordered()?;
                    for r in rows.values_mut().filter(|r| r.disk == OnDisk::Away) {
                        // The folder it lay in is still the same one on the same disk: that is no disk that went away.
                        if ordered.get(&r.path).is_some_and(|(_, spot)| spot.gone()) {
                            r.disk = OnDisk::Gone;
                        }
                    }
                }
                let mut services = s.c.arr.list()?;
                services.retain(|x| x.kind.request_kind() == kind);
                let mut asked = Vec::new();
                // Without a file that went, an "available" of this moment may be ahead of the scan.
                let went = rows.values().any(|r| !r.live && !r.extra);
                for r in s.asked_for(&mine)? {
                    // What came and is gone again stays in the list of requests, but nobody waits for it.
                    let r = if went {
                        s.without_gone(r)?
                    } else {
                        s.still_active(r)?
                    };
                    let Some(r) = r else { continue };
                    if r.state != RequestState::Declined {
                        asked.push(Asked {
                            id: r.id,
                            is_4k: r.is_4k,
                            seasons: r.seasons.iter().map(|s| s.season).collect(),
                            service: s.pick_service(&r)?.map(|x| x.id),
                        });
                    }
                }
                Ok::<_, EngineError>((rows.into_values().collect::<Vec<Row>>(), services, asked))
            })
            .await?;
        let number = number_in(&titles, kind);
        let mut said = Vec::new();
        let mut proven = Vec::new();
        for svc in services {
            let mut one = Service {
                entry: None,
                queue: Vec::new(),
                svc,
            };
            let mut whereabouts = place::Whereabouts::default();
            if let Some(title) = number {
                whereabouts = self
                    .ask(&mut one, title, &rows)
                    .await
                    .map_err(|e| trouble(&e, &one.svc.name))?;
            }
            proven.push(whereabouts);
            said.push(one);
        }
        let facts = Facts {
            titles,
            rows,
            services: said,
            proven: Vec::new(),
            asked,
            namesakes: Vec::new(),
            neighbours: Vec::new(),
            hidden: BTreeSet::new(),
            folders: BTreeMap::new(),
            marks: BTreeMap::new(),
            reads: Vec::new(),
            seasons: BTreeSet::new(),
            own: None,
        };
        let sight = Arc::clone(sight);
        let mut facts = self
            .blocking(move |s| {
                let mut facts = facts;
                facts.seasons = facts.rows.iter().filter_map(|r| r.season).collect();
                for e in facts.services.iter().filter_map(|s| s.entry.as_ref()) {
                    let h = &e.holding;
                    let of = h.seasons.iter().filter_map(|(n, _)| *n);
                    let of = of.chain(h.episodes.iter().flatten().filter_map(|e| e.season));
                    facts.seasons.extend(of);
                    let of = h.files.iter().flatten().filter_map(|f| f.season);
                    facts.seasons.extend(of);
                }
                let of = facts.services.iter().zip(&proven);
                facts.proven = of.map(|(s, w)| place::proven(s, w, &facts.rows)).collect();
                s.around(facts, &sight)
            })
            .await?;
        facts.reads = self.read_by_sonarr(&facts, None).await;
        if self.own_way {
            facts.own = Some(self.own_facts(&facts).await?);
        }
        Ok(facts)
    }

    /// What Sonarr itself reads in the files whose names alone prove nothing, asked anew with every look. A question without an answer is
    /// left out, and so are all behind the limits: what is not in here counts as one of every season. What it says counts only when it
    /// reads a file it has on record, and as one of the season it has it in, in the same look.
    async fn read_by_sonarr(
        &self,
        f: &Facts,
        again: Option<&BTreeSet<u32>>,
    ) -> Vec<BTreeMap<PathBuf, BTreeSet<u32>>> {
        // It has to come back with the answer: nothing on the way can have kept an old one.
        let word = || format!("{:016x}", rand::random::<u64>());
        let mut out = vec![BTreeMap::new(); f.services.len()];
        let mut by: BTreeMap<usize, Vec<(PathBuf, String)>> = BTreeMap::new();
        for (at, file, path) in judge::to_ask(f, again) {
            by.entry(at).or_default().push((file, path));
        }
        let asking = async {
            for (at, files) in by {
                let Some((s, e)) = f
                    .services
                    .get(at)
                    .and_then(|s| Some((s, s.entry.as_ref()?)))
                else {
                    continue;
                };
                let api = self
                    .key_of(&s.svc)
                    .ok()
                    .and_then(|k| self.client(&s.svc, &k).ok());
                let Some(api) = api else {
                    continue;
                };
                let mut failed = 0;
                let reads = match judge::surely_read(f, at) {
                    Some((path, season)) => {
                        let r = api.reads(path, &word()).await;
                        r.is_ok_and(|r| judge::is_read_right(&r, season, &e.holding))
                    }
                    None => false,
                };
                if !reads {
                    continue;
                }
                let asked = files.into_iter().take(QUESTIONS).map(|(file, path)| {
                    let (api, word) = (Arc::clone(&api), word());
                    async move { (file, api.reads(&path, &word).await) }
                });
                // In their order: which answers count must not hang on which came first.
                let mut answers = futures_util::stream::iter(asked).buffered(AT_ONCE);
                while let Some((file, answer)) = answers.next().await {
                    match answer {
                        Ok(r) => {
                            if let (Some(l), Some(all)) =
                                (judge::seasons_read(&r, &e.holding), out.get_mut(at))
                            {
                                all.insert(file, l);
                            }
                        }
                        Err(e) => {
                            failed += 1;
                            tracing::debug!(error = ?e, "Sonarr does not say how it reads a file");
                            if failed == 3 {
                                break;
                            }
                        }
                    }
                }
            }
        };
        if tokio::time::timeout(READING, asking).await.is_err() {
            tracing::warn!("Sonarr takes too long to say how it reads the files of a show");
        }
        out
    }

    async fn ask(
        &self,
        one: &mut Service,
        title: i64,
        rows: &[Row],
    ) -> Result<place::Whereabouts, ArrError> {
        let key = self.key_of(&one.svc).map_err(|_| ArrError::Unauthorized)?;
        let api = self.client(&one.svc, &key)?;
        let Some(number) = api.number_of(title).await? else {
            return Ok(place::Whereabouts::default());
        };
        one.entry = Some(Entry {
            number,
            holding: api.holding(number, title).await?,
            extras: api.extras(number).await?,
        });
        one.queue = api.downloads().await?;
        place::ask(api.as_ref(), one, rows).await
    }

    /// Fills in what lies around the files, on the disk and in the library.
    fn around(&self, mut f: Facts, sight: &Sight) -> engine_domain::Result<Facts> {
        let mut names: Vec<(String, u64)> = Vec::new();
        let mut tops: BTreeSet<PathBuf> = BTreeSet::new();
        for h in f
            .services
            .iter()
            .filter_map(|s| Some(&s.entry.as_ref()?.holding))
        {
            for x in h.files.iter().flatten() {
                let (Some(path), Some(size), Some(folder)) = (&x.path, x.size, &h.folder) else {
                    continue;
                };
                names.push((name(path).to_owned(), size));
                let Some(end) = tail(folder, path) else {
                    continue;
                };
                for r in f.rows.iter().filter(|r| judge::ends_with(&r.path, &end)) {
                    tops.extend(r.path.ancestors().nth(end.len() - 1).map(Path::to_owned));
                }
            }
        }
        for r in f.rows.iter().filter(|r| !r.extra && r.live) {
            if let Some(dir) = r
                .path
                .parent()
                .filter(|d| !tops.iter().any(|t| d.starts_with(t)))
            {
                tops.insert(dir.to_owned());
            }
        }
        let repo = self.cleanup_repo()?;
        f.namesakes = repo.namesakes(&names)?;
        let list: Vec<PathBuf> = tops.iter().cloned().collect();
        let mut near = repo.files_below(&list)?;
        near.retain(|(p, _)| !f.rows.iter().any(|r| r.path == *p));
        let of: Vec<Id> = near.iter().map(|(_, item)| *item).collect();
        let closed: BTreeSet<Id> = sight(&of)?.into_iter().collect();
        let hidden = near.iter().filter(|(_, item)| closed.contains(item));
        f.hidden = hidden.map(|(p, _)| p.clone()).collect();
        f.neighbours = near.into_iter().map(|(p, _)| p).collect();
        let film = f
            .titles
            .first()
            .is_some_and(|t| t.kind == RequestKind::Movie);
        for top in tops {
            // Films may lie loose in the folder of the library: the folders of the others are not looked into.
            let root = f.rows.iter().any(|r| r.roots.contains(&top));
            let there = if root && !film {
                None
            } else {
                disk::files_in(&top, !root)
            };
            f.folders.insert(top, there);
        }
        f.marks = marks(&f.folders, &f.rows);
        Ok(f)
    }

    /// Is there anybody who could delete the title? Then the entry "Löschen" is shown. A service that does not answer in a moment
    /// may have it: then the preview says why nothing can go.
    pub async fn delete_offered(&self, a: &Actor, item: Id, sight: &Sight) -> Out<bool> {
        self.may_delete_titles(a)?;
        let titles = self.titles_of(item, sight).await?;
        if self.own_way {
            return Ok(true);
        }
        let kind = titles.first().map_or(RequestKind::Movie, |t| t.kind);
        let Some(number) = number_in(&titles, kind) else {
            return Ok(false);
        };
        let mut services = self.blocking(|s| s.c.arr.list()).await?;
        services.retain(|x| x.kind.request_kind() == kind);
        for svc in services {
            let has = async {
                let key = self.key_of(&svc).map_err(|_| ArrError::Unauthorized)?;
                self.client(&svc, &key)?.number_of(number).await
            };
            match tokio::time::timeout(SOON, has).await {
                Ok(Ok(None)) => {}
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    /// What deleting the title would take, and what not. Reads only.
    pub async fn preview_title(&self, a: &Actor, item: Id, sight: &Sight) -> Out<TitlePreview> {
        self.may_delete_titles(a)?;
        let titles = self.titles_of(item, sight).await?;
        let running = {
            let rt = self.rt();
            titles.iter().any(|t| rt.deleting.contains(&t.id))
        };
        let first = titles.first().ok_or(EngineError::NotFound)?;
        let mut view = TitlePreview {
            fingerprint: String::new(),
            item: ItemView {
                id: item.to_string(),
                kind: match first.kind {
                    RequestKind::Movie => "movie",
                    RequestKind::Tv => "series",
                },
                title: first.title.clone(),
                year: first.year,
            },
            running,
            possible: false,
            why: Why::default(),
            parts: Vec::new(),
        };
        if running {
            view.why = Some(&say(Code::DeleteRunning, [])).into();
            return Ok(view);
        }
        let judged = match self.gather(item, sight).await {
            Ok(facts) => judge(&facts).map(|case| (facts, case)),
            Err(Refusal::Said(s)) => Err(*s),
            Err(e) => return Err(e),
        };
        match judged {
            Err(s) => view.why = Some(&s).into(),
            Ok((facts, case)) => {
                view.fingerprint = fingerprint(&facts, &case);
                let searches = self.searches(&facts, &case).await;
                view.parts = parts_view(&facts, &case, &searches);
                view.possible = view.parts.iter().any(|p| p.possible);
                if !view.possible {
                    view.why = match case.parts.first() {
                        Some(p) => p.why.as_ref().into(),
                        None => Some(&say(Code::TitleEmpty, [])).into(),
                    };
                }
            }
        }
        Ok(view)
    }

    /// What the services search for right now, by service. No answer: nothing is said about it.
    async fn searches(&self, f: &Facts, case: &Case) -> BTreeMap<usize, Vec<Search>> {
        let asked = f.services.iter().enumerate().filter_map(|(at, s)| {
            let looked = |p: &judge::Part| p.watched && p.place == Place::Service(at);
            let e = s.entry.as_ref()?;
            case.parts.iter().any(looked).then_some(async move {
                let ask = async {
                    let key = self.key_of(&s.svc).map_err(|_| ArrError::Unauthorized)?;
                    self.client(&s.svc, &key)?.searches(e.number).await
                };
                let l = tokio::time::timeout(SOON, ask).await.ok()?.ok()?;
                Some((at, l))
            })
        });
        // All at once: the slowest one is what the window waits for.
        let l = futures_util::future::join_all(asked).await;
        l.into_iter().flatten().collect()
    }

    /// Deletes the chosen parts, if everything still is as the preview said. `files`: the ids of everything in the lists of these parts;
    /// nothing goes that is not in there. The work goes on when the caller is gone.
    pub async fn delete_title(
        &self,
        a: &Actor,
        item: Id,
        seen: &str,
        parts: &[String],
        files: &[String],
        sight: &Sight,
    ) -> Out<TitleDeleted> {
        self.delete_claimed(a, item, seen, parts, files, sight, ())
            .await
    }

    /// [`Requests::delete_title`]; `held` is kept until the work is over, also when the caller is gone.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn delete_claimed(
        &self,
        a: &Actor,
        item: Id,
        seen: &str,
        parts: &[String],
        files: &[String],
        sight: &Sight,
        held: impl Send + 'static,
    ) -> Out<TitleDeleted> {
        self.may_delete_titles(a)?;
        let titles = self.titles_of(item, sight).await?;
        let ids: Vec<Id> = titles.iter().map(|t| t.id).collect();
        let running = {
            let mut rt = self.rt();
            if ids.iter().any(|id| rt.deleting.contains(id)) {
                return Err(say(Code::DeleteRunning, []).into());
            }
            rt.deleting.extend(&ids);
            Running {
                all: self.clone(),
                ids,
            }
        };
        let (me, seen) = (self.clone(), seen.to_owned());
        let (parts, files) = (parts.to_vec(), files.to_vec());
        let sight = Arc::clone(sight);
        let by = a.id;
        let work = tokio::spawn(async move {
            let (running, held) = (running, held);
            let out = me.delete_parts(item, &seen, &parts, &files, &sight).await;
            if out.is_ok() {
                me.blocking(move |s| s.answer_asks(&titles, by)).await;
            }
            drop(held);
            drop(running);
            if let Err(Refusal::Said(s)) = &out {
                tracing::info!(code = s.code.as_str(), "a title was not deleted");
            }
            out
        });
        match work.await {
            Ok(out) => out,
            Err(e) => {
                tracing::error!(error = %e, "deleting a title broke off");
                Err(EngineError::Io("task failed".into()).into())
            }
        }
    }

    async fn delete_parts(
        &self,
        item: Id,
        seen: &str,
        parts: &[String],
        files: &[String],
        sight: &Sight,
    ) -> Out<TitleDeleted> {
        let titles = self.titles_of(item, sight).await?;
        let kind = titles.first().ok_or(EngineError::NotFound)?.kind;
        // A send of this title under way ends first, and none starts before this is over. The turn of a request goes by its own
        // TMDB number, which the library may not have.
        let mut numbers: BTreeSet<Option<i64>> = titles.iter().map(|t| t.tmdb_id).collect();
        let asked = self.blocking(move |s| s.asked_for(&titles)).await?;
        numbers.extend(asked.iter().map(|r| r.tmdb_id));
        let mut turns = Vec::new();
        for n in numbers {
            turns.push(self.turn_of(kind, n).lock_owned().await);
        }
        let facts = self.gather(item, sight).await?;
        let case = judge(&facts)?;
        let now = fingerprint(&facts, &case);
        if now != seen {
            let title = |s: &str| s.split_once('.').map(|(title, _)| title.to_owned());
            if title(&now) != title(seen) {
                return Err(say(Code::DeleteChanged, []).into());
            }
            let all = case.parts.iter().enumerate();
            let of = all.filter(|(_, p)| parts.contains(&p.id)).map(|(i, _)| i);
            let list = case.listed(&of.collect());
            let new = list.iter().find(|x| !files.contains(&x.id));
            return Err(list_changed(new.map(|x| x.path.clone())).into());
        }
        let chosen = choose(&case, parts)?;
        let confirmed = confirm(&case, &chosen, files)?;
        let before = before(&facts, &case, &chosen);
        let done = chosen
            .iter()
            .filter_map(|i| Some((*i, case.parts.get(*i)?)))
            .map(|(i, p)| {
                let one = PartDone {
                    id: p.id.clone(),
                    season: p.season,
                    quality: quality(p.is_4k),
                    files: 0,
                    bytes: 0,
                    left: 0,
                    why: Why::default(),
                };
                (i, one)
            })
            .collect();
        let mut w = Work {
            confirmed,
            before,
            facts,
            case,
            chosen,
            done,
            finished: BTreeSet::new(),
            gone: Vec::new(),
            left: 0,
            downloads: 0,
            told: None,
            quiet: None,
            ended: BTreeSet::new(),
            ordered: false,
        };
        let asked: Vec<Id> = w
            .of_chosen()
            .flat_map(|p| p.requests.iter().copied())
            .collect();
        // Nobody takes one of them back alone meanwhile.
        let _busy: Vec<_> = asked.iter().map(|id| self.busy(*id)).collect();
        let services: BTreeSet<usize> = w
            .of_chosen()
            .filter_map(|p| match p.place {
                Place::Service(i) => Some(i),
                Place::Loose(_) => None,
            })
            .collect();
        let out = self.delete_chosen(item, &mut w, services, sight).await;
        // Refused before a service was told anything: they go on as before.
        let (told, ending) = (out.is_ok(), w.ending());
        self.blocking(move |s| s.delete_over(&ending, told)).await;
        out
    }

    async fn delete_chosen(
        &self,
        item: Id,
        w: &mut Work,
        services: BTreeSet<usize>,
        sight: &Sight,
    ) -> Out<TitleDeleted> {
        for at in 0..w.facts.services.len() {
            let all = w.case.going(at, &w.chosen).into_iter();
            for t in all.filter(|t| !t.gone) {
                w.left += 1;
                for i in w.case.parts_with(Place::Service(at), &t.seasons) {
                    if let Some(d) = w.done.get_mut(&i) {
                        d.left += 1;
                    }
                }
            }
        }
        for at in services {
            if w.facts.services.get(at).is_some_and(|s| s.entry.is_none()) {
                w.ended.insert(Place::Service(at));
            }
            let broke = self.through_service(item, at, w, sight).await.err();
            if let Some(s) = &broke
                && w.told.is_none()
            {
                return Err(s.said.clone().into());
            }
            for i in w.chosen.clone() {
                if w.case.parts.get(i).map(|p| p.place) != Some(Place::Service(at)) {
                    continue;
                }
                let Some(d) = w.done.get_mut(&i) else {
                    continue;
                };
                match &broke {
                    Some(b) if d.left > 0 || b.all => d.why = Some(&b.said).into(),
                    _ => drop(w.finished.insert(i)),
                }
            }
        }
        w.ended.extend([Place::Loose(false), Place::Loose(true)]);
        if let Err(e) = self.note_ending(w).await {
            if w.told.is_none() {
                return Err(e.into());
            }
            tracing::warn!(error = %e, "a delete could not be noted");
        }
        let broke = self.through_the_engine(item, w, sight).await.err();
        if let Some(s) = &broke
            && w.told.is_none()
        {
            return Err(s.said.clone().into());
        }
        for i in &w.chosen {
            let Some(p) = w.case.parts.get(*i) else {
                continue;
            };
            w.gone.extend(&p.ghosts);
            if !matches!(p.place, Place::Loose(_)) {
                continue;
            }
            match (&broke, w.done.get_mut(i)) {
                (Some(b), Some(d)) if d.left > 0 || b.all => d.why = Some(&b.said).into(),
                _ => drop(w.finished.insert(*i)),
            }
        }
        self.clean_up(item, w).await
    }

    /// Everything one service has to do with the chosen parts.
    async fn through_service(
        &self,
        item: Id,
        at: usize,
        w: &mut Work,
        sight: &Sight,
    ) -> Result<(), Broke> {
        let Some(s) = w.facts.services.get(at) else {
            return Ok(());
        };
        let Some(entry) = &s.entry else {
            return Ok(());
        };
        let (who, number) = (s.svc.name.clone(), entry.number);
        let named = |code: Code| Broke::all(say(code, [("service", json!(who))]));
        let lost = |e: ArrError| {
            tracing::warn!(error = %e, "a service failed while a title was deleted");
            named(Code::ServiceGone)
        };
        let title = entry.holding.title.unwrap_or(0);
        let kind = s.svc.kind.request_kind();
        let whole = w.case.whole(at, &w.chosen);
        let seasons = w.case.seasons(at, &w.chosen);
        let mut targets: Vec<Target> = w.case.going(at, &w.chosen).into_iter().cloned().collect();
        targets.sort_by(|a, b| (&a.seasons, &a.path).cmp(&(&b.seasons, &b.path)));
        let list: Vec<_> = targets
            .iter()
            .filter_map(|t| Some((&t.known, *t.ids.first()?)))
            .collect();
        let (doomed, quiet) = orders(&entry.holding, number, kind, &list, &seasons, whole);
        let key = self.key_of(&s.svc).map_err(|_| named(Code::ServiceKey))?;
        let api = self.client(&s.svc, &key).map_err(lost)?;
        let api: &dyn ArrApi = api.as_ref();

        // A search or an import under way would bring something behind our back.
        if idle(api, number).await.map_err(lost)? != AtWork::Nothing {
            return Err(named(Code::ServiceBusy));
        }
        let before = w.downloads;
        w.told = Some(who.clone());
        if api.quiet(&quiet).await.is_err() || !matches!(api.is_quiet(&quiet).await, Ok(true)) {
            return Err(named(Code::StillWatched));
        }
        w.quiet.get_or_insert_with(|| who.clone());
        // From here on nothing comes for its requests, not even after a restart in the middle.
        w.ended.insert(Place::Service(at));
        if let Err(e) = self.note_ending(w).await {
            tracing::warn!(error = %e, "a delete could not be noted");
            return Err(Broke::all(say(Code::DeleteChanged, [])));
        }
        let all = whole || kind == RequestKind::Movie;
        let mine = |d: &DownloadRow| {
            if all {
                return Hit::Whole;
            }
            let mut of = disk::seasons_loading(&d.name);
            of.extend(d.season);
            if of.is_disjoint(&seasons) {
                Hit::No
            } else if of.is_subset(&seasons) {
                Hit::Whole
            } else {
                Hit::Partly
            }
        };
        w.downloads += clear_queue(api, number, &mine)
            .await
            .map_err(|()| named(Code::DownloadStuck))?;
        if !targets.is_empty() {
            self.unchanged(item, at, &targets, w, sight).await?;
            self.delete_all(api, (number, title), &who, &targets, &doomed, at, w)
                .await?;
        }
        // What came in between.
        w.downloads += clear_queue(api, number, &mine)
            .await
            .map_err(|()| named(Code::DownloadStuck))?;
        // An import that had begun ends first: what it brought is there now. The one of finished downloads is of another title when
        // this one had none; one by hand may be of any.
        match idle(api, number).await.map_err(lost)? {
            AtWork::This => return Err(named(Code::ServiceBusy)),
            AtWork::Something if w.downloads > before => return Err(named(Code::ServiceBusy)),
            _ => {}
        }
        let now = api.holding(number, title).await.map_err(lost)?;
        let came = self.just_brought(at, &now, &seasons, all, w).await;
        came.map_or(Ok(()), |file| {
            let values = [("file", json!(file)), ("service", json!(who))];
            Err(Broke::all(say(Code::FileCameIn, values)))
        })
    }

    /// A file of what was chosen that was not there before, by the word of the service or on the disk.
    async fn just_brought(
        &self,
        at: usize,
        now: &Holding,
        seasons: &BTreeSet<u32>,
        all: bool,
        w: &Work,
    ) -> Option<String> {
        let mine = |of: &BTreeSet<u32>| all || of.is_empty() || !of.is_disjoint(seasons);
        let had: BTreeSet<Option<i64>> = {
            let e = w.facts.services.get(at)?.entry.as_ref()?;
            e.holding.files.iter().flatten().map(|f| f.id).collect()
        };
        for f in now.files.iter().flatten().filter(|f| !had.contains(&f.id)) {
            let path = f.path.as_deref().unwrap_or_default();
            let mut of = seasons_in(Path::new(name(path)));
            of.extend(f.season);
            if mine(&of) {
                return Some(name(path).to_owned());
            }
        }
        // Below the folder of the library itself lie the files of others as well.
        let root = |d: &Path| w.facts.rows.iter().any(|r| r.roots.iter().any(|x| x == d));
        let folders: Vec<(PathBuf, Vec<PathBuf>)> = (w.facts.folders.iter())
            .filter(|(d, _)| !root(d))
            .filter_map(|(d, l)| Some((d.clone(), l.clone()?)))
            .collect();
        let new = self
            .blocking(move |_| {
                let mut out = Vec::new();
                for (dir, had) in folders {
                    let there = disk::files_in(&dir, true).unwrap_or_default();
                    let new = there.into_iter();
                    out.extend(new.filter(|p| disk::is_video(p) && !had.contains(p)));
                }
                out
            })
            .await;
        let mut new = new.iter().filter(|p| mine(&w.facts.seasons_in(p)));
        let first = new.next()?.file_name()?;
        Some(first.to_string_lossy().into_owned())
    }

    /// Looks at everything once more: are the files of this service still exactly the ones to go?
    async fn unchanged(
        &self,
        item: Id,
        at: usize,
        targets: &[Target],
        w: &Work,
        sight: &Sight,
    ) -> Result<(), Broke> {
        let again = match self.gather(item, sight).await {
            Ok(f) => f,
            Err(Refusal::Said(s)) => return Err(Broke::all(*s)),
            Err(Refusal::Engine(e)) => {
                tracing::warn!(error = %e, "reading a title once more failed");
                return Err(Broke::all(say(Code::DeleteChanged, [])));
            }
        };
        let case = judge(&again).map_err(Broke::all)?;
        let same_entry = |f: &Facts| {
            let s = f.services.get(at)?;
            let e = s.entry.as_ref()?;
            Some((
                s.svc.id,
                s.svc.url.clone(),
                e.number,
                e.holding.added.clone(),
            ))
        };
        // The chosen parts by their ids: a download that went may have been a part of its own.
        let ids: BTreeSet<&str> = w.of_chosen().map(|p| p.id.as_str()).collect();
        let chosen: BTreeSet<usize> = case
            .parts
            .iter()
            .enumerate()
            .filter(|(_, p)| ids.contains(p.id.as_str()))
            .map(|(i, _)| i)
            .collect();
        for i in &chosen {
            if let Some(s) = case.parts.get(*i).and_then(|p| p.why.as_ref()) {
                return Err(Broke::all(s.clone()));
            }
        }
        let sorted = |l: Vec<&Target>| {
            let mut l: Vec<Target> = l.into_iter().cloned().collect();
            l.sort_by(|a, b| (&a.seasons, &a.path).cmp(&(&b.seasons, &b.path)));
            // Read or not read yet makes no other file of it.
            l.iter_mut().for_each(|t| t.uhd = None);
            l
        };
        let same = same_entry(&again).is_some()
            && same_entry(&again) == same_entry(&w.facts)
            && sorted(case.going(at, &chosen)) == sorted(targets.iter().collect());
        if !same {
            return Err(Broke::all(say(Code::DeleteChanged, [])));
        }
        w.differs(&again, &case, &chosen)
            .map_or(Ok(()), |s| Err(Broke::all(s)))
    }

    /// Looks into the folders around this file again: is everything that can go with it still what the person confirmed?
    async fn nothing_new_beside(&self, at: usize, t: &Target, w: &mut Work) -> Result<(), Said> {
        let around = w.facts.folders.iter();
        let tops: Vec<PathBuf> = around
            .filter(|(top, there)| there.is_some() && t.path.starts_with(top))
            .map(|(top, _)| top.clone())
            .collect();
        let rows = w.facts.rows.clone();
        let (now, marks) = self
            .blocking(move |_| {
                let read = |top: PathBuf| {
                    let root = rows.iter().any(|r| r.roots.contains(&top));
                    let there = disk::files_in(&top, !root);
                    (top, there)
                };
                let now: BTreeMap<PathBuf, _> = tops.into_iter().map(read).collect();
                let marks = marks(&now, &rows);
                (now, marks)
            })
            .await;
        // Only for this look: what came in meanwhile is found by the first list.
        let mut before = Vec::new();
        for (top, there) in now {
            if let Some(old) = w.facts.folders.insert(top.clone(), there) {
                before.push((top, old));
            }
        }
        let marks = std::mem::replace(&mut w.facts.marks, marks);
        // What was left out on Sonarr's word is asked again: without it, or with another one, it is something new.
        let fresh = self.read_by_sonarr(&w.facts, Some(&t.seasons)).await;
        let companions: Vec<_> = (0..w.facts.reads.len())
            .map(|at| judge::is_companion(&w.facts, at))
            .collect();
        let news = fresh.into_iter().zip(companions);
        for (old, (fresh, companion)) in w.facts.reads.iter_mut().zip(news) {
            // The picture of a season is left out whatever it reads: no answer from before counts for it.
            let tops = &w.facts.folders;
            let picture = |p: &Path| tops.keys().any(|t| disk::is_season_picture(p, t).is_some());
            old.retain(|p, l| companion(p) || (t.seasons.is_subset(l) && !picture(p)));
            old.extend(fresh);
        }
        let answer = judge(&w.facts).and_then(|case| {
            let parts = case.parts_with(Place::Service(at), &t.seasons);
            let mut why = parts.iter().filter_map(|i| case.parts.get(*i)?.why.clone());
            let why = why.next();
            why.or_else(|| w.differs(&w.facts, &case, &parts.into_iter().collect()))
                .map_or(Ok(()), Err)
        });
        w.facts.folders.extend(before);
        w.facts.marks = marks;
        answer
    }

    /// One file after the other, each only when the one before is gone from the disk.
    #[allow(clippy::too_many_arguments)]
    async fn delete_all(
        &self,
        api: &dyn ArrApi,
        (number, title): (i64, i64),
        who: &str,
        targets: &[Target],
        doomed: &[super::file_delete::Doomed],
        at: usize,
        w: &mut Work,
    ) -> Result<(), Broke> {
        for (t, d) in targets.iter().zip(doomed) {
            let file = name(d.path());
            // No file is left of one that is gone already that would keep its part open.
            let here = |said| Broke { said, all: t.gone };
            let of_file = |code| here(say(code, [("file", json!(file))]));
            let named = |code| here(say(code, [("service", json!(who))]));
            let spot = if t.gone {
                None
            } else {
                let l = LibraryFile {
                    id: t
                        .ids
                        .first()
                        .copied()
                        .ok_or_else(|| of_file(Code::FileChanged))?,
                    path: t.path.clone(),
                    size: t.known.size,
                    season: None,
                    roots: t.roots.clone(),
                };
                let spot = self.blocking(move |_| Spot::of(&l)).await;
                Some(spot.ok_or_else(|| of_file(Code::FileNotSeen))?)
            };
            match api.still(number, title, d).await {
                Ok(true) => {}
                // The service forgot it by itself, and it is gone.
                Ok(false) if t.gone => {
                    w.gone.extend(&t.ids);
                    continue;
                }
                Ok(false) => return Err(of_file(Code::FileChanged)),
                Err(ArrError::Invalid(_) | ArrError::Gone) => {
                    return Err(named(Code::ServiceTitleUnclear));
                }
                Err(_) => return Err(named(Code::ServiceGone)),
            }
            // The files before this one took their time: something may lie beside it by now. Of one that is gone already the service
            // still deletes what lies beside it.
            self.nothing_new_beside(at, t, w).await.map_err(here)?;
            if let Some(spot) = spot.clone() {
                let path = t.path.clone();
                let noted = self
                    .blocking(move |s| s.note_ordered(path, Some(spot)))
                    .await;
                if let Err(e) = noted {
                    tracing::warn!(error = %e, "a file to be deleted could not be noted");
                }
            }
            let answer = order(api, d).await;
            if let Some(mut spot) = spot {
                // Whatever the service answered: the disk decides.
                let mut gone = false;
                for wait in [0, 100, 200, 400, 800, 1500, 3000] {
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    (spot, gone) = self
                        .blocking(move |_| {
                            // A network drive looks again when its folder is read.
                            spot.read_again();
                            let gone = spot.gone();
                            (spot, gone)
                        })
                        .await;
                    if gone {
                        break;
                    }
                }
                if !gone {
                    let (path, roots) = (t.path.clone(), t.roots.clone());
                    let now = self.blocking(move |_| disk::on_disk(&path, &roots)).await;
                    let both = say(
                        Code::FileStillThere,
                        [("file", json!(file)), ("service", json!(who))],
                    );
                    let refused =
                        matches!(answer, Err(ArrError::Http(..) | ArrError::Unauthorized));
                    w.ordered |= !refused;
                    return Err(match (now, answer) {
                        (OnDisk::Here(_), Ok(())) => Broke::here(both),
                        (OnDisk::Here(_), Err(ArrError::Http(..) | ArrError::Unauthorized)) => {
                            named(Code::ServiceRefused)
                        }
                        (OnDisk::Here(_), Err(_)) => named(Code::ServiceGone),
                        _ => of_file(Code::FileNotSeen),
                    });
                }
                let path = t.path.clone();
                if let Err(e) = self.blocking(move |s| s.note_ordered(path, None)).await {
                    tracing::warn!(error = %e, "the note of a deleted file stays for a while");
                }
                let parts = w.case.parts_with(Place::Service(at), &t.seasons);
                w.went(&parts, t.known.size);
            } else if answer.is_err() {
                return Err(named(Code::ServiceGone));
            }
            w.gone.extend(&t.ids);
        }
        Ok(())
    }

    /// The requests of the finished parts, then the library. What is left is told.
    async fn clean_up(&self, item: Id, w: &Work) -> Out<TitleDeleted> {
        let mut asked: BTreeMap<Id, (BTreeSet<Option<u32>>, bool)> = BTreeMap::new();
        for (i, p) in w.case.parts.iter().enumerate() {
            for r in &p.requests {
                let one = asked.entry(*r).or_insert((BTreeSet::new(), true));
                if w.finished.contains(&i) {
                    one.0.insert(p.season);
                } else {
                    one.1 = false;
                }
            }
        }
        asked.retain(|_, (seasons, _)| !seasons.is_empty());
        let (requests, all_asked) = self
            .blocking(move |s| {
                let (mut n, mut all) = (0, true);
                for (id, (seasons, whole)) in asked {
                    match s.let_go(id, &seasons, whole) {
                        Ok(true) => n += 1,
                        Ok(false) => {}
                        Err(e) => {
                            tracing::warn!(error = %e, "a request of a deleted title stays");
                            all = false;
                        }
                    }
                }
                (n, all)
            })
            .await;
        let (gone, ids) = (
            w.gone.clone(),
            w.facts.titles.iter().map(|t| t.id).collect::<Vec<Id>>(),
        );
        let shown = self
            .blocking(move |s| {
                let repo = s.cleanup_repo()?;
                let removed = repo.forget_files(&gone, s.now())?;
                let left = repo.title_files(&[item])?;
                Ok::<_, EngineError>((removed, !left.iter().any(|f| !f.missing && !f.extra)))
            })
            .await;
        let (library, item_gone) = match shown {
            Ok((removed, item_gone)) => {
                let updated = ids.into_iter().filter(|id| !removed.contains(id)).collect();
                self.c.sink.emit(Event::LibraryChanged {
                    added: Vec::new(),
                    removed,
                    updated,
                });
                (true, item_gone)
            }
            Err(e) => {
                tracing::warn!(error = %e, "the library could not forget a deleted title");
                (false, false)
            }
        };
        // Radarr and Sonarr delete what they keep with a file a moment after their answer.
        let beside: Vec<PathBuf> = (w.before.iter())
            .filter(|b| b.listed && !w.is_own(&b.file))
            .map(|b| b.file.clone())
            .collect();
        for _ in 0..20 {
            let beside = beside.clone();
            let there = move |_: &Requests| beside.iter().any(|p| disk::holds_a_file(p));
            if w.gone.is_empty() || !self.blocking(there).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        // It could take something along after all that it reads nothing in: then the answer has to say so.
        let unlisted = w.before.iter().any(|b| !b.listed);
        // The whole time, whatever is gone already: one that went says nothing about the others.
        if unlisted && !w.gone.is_empty() {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        let stays = w.what_stays();
        let versions = w.versions_left();
        let (stays, version, (went, left_there)) = self
            .blocking({
                let (before, videos, mine) = (w.before.clone(), w.gone_videos(), w.gone_by_me());
                let roots: BTreeSet<PathBuf> =
                    w.facts.rows.iter().flat_map(|r| r.roots.clone()).collect();
                move |_| {
                    let stays: Vec<Stay> = stays
                        .into_iter()
                        .filter(|s| s.path.as_os_str().is_empty() || s.path.exists())
                        .collect();
                    let version = versions.into_iter().find(|p| p.exists());
                    let version =
                        version.and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()));
                    let roots: Vec<PathBuf> = roots.into_iter().collect();
                    let beside = left_beside(&mine);
                    (
                        stays,
                        version,
                        what_became(before, &videos, &beside, &roots),
                    )
                }
            })
            .await;
        let gone: usize = w.done.values().map(|d| d.files).sum();
        let left = w.left;
        let all = w.finished.len() == w.chosen.len();
        let nothing = gone == 0 && w.downloads == 0 && !w.ordered;
        let stopped = w.quiet.as_ref().filter(|_| nothing);
        let text = if let (false, Some(who)) = (all, stopped) {
            Some(say(Code::DeleteStopped, [("service", json!(who))]))
        } else if !all {
            Some(say(
                Code::DeleteUnfinished,
                [("gone", json!(gone)), ("left", json!(left))],
            ))
        } else if !all_asked {
            Some(say(Code::RequestsLeft, []))
        } else if library {
            version.map(|file| say(Code::VersionLeft, [("file", json!(file))]))
        } else {
            Some(say(Code::LibraryLeft, []))
        };
        let why = Why::from(text.as_ref());
        Ok(TitleDeleted {
            done: text.is_none(),
            text: why.why,
            code: why.code,
            values: why.values,
            parts: w.done.values().cloned().collect(),
            stays,
            gone: went,
            left: left_there,
            requests,
            downloads: w.downloads,
            item_gone,
        })
    }

    fn noted(&self) -> engine_domain::Result<Ending> {
        let v = self.c.settings.get(NOTE_KEY)?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    async fn note_ending(&self, w: &Work) -> engine_domain::Result<()> {
        let ending = w.ending();
        self.blocking(move |s| s.note_delete(&ending)).await
    }

    /// The files a service was told to delete and that were not seen to go.
    fn ordered(&self) -> engine_domain::Result<Ordered> {
        let v = self.c.settings.get(ORDERED_KEY)?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// `None`: it went.
    fn note_ordered(&self, path: PathBuf, spot: Option<Spot>) -> engine_domain::Result<()> {
        // A name that is no text can not be written down.
        if path.to_str().is_none() {
            return Ok(());
        }
        let _one = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        let (now, mut all) = (self.now(), self.ordered()?);
        all.retain(|_, (at, _)| now - *at < ORDERED_FOR_MS);
        match spot {
            Some(spot) => drop(all.insert(path, (now, spot))),
            None => drop(all.remove(&path)),
        }
        self.c.settings.set(ORDERED_KEY, json!(all), now)
    }

    /// Nothing is looked for any more for these: from here on nothing may come for them.
    fn note_delete(&self, asked: &Ending) -> engine_domain::Result<()> {
        if asked.is_empty() {
            return Ok(());
        }
        let _one = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        self.rt().deleting_asked.extend(asked.keys());
        let mut all = self.noted()?;
        all.extend(asked.clone());
        self.c.settings.set(NOTE_KEY, json!(all), self.now())
    }

    /// The delete is over, however it ended. A request that is left and waits for a download would wait for ever.
    fn delete_over(&self, asked: &Ending, told: bool) {
        let _one = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        self.end(asked, told);
    }

    /// Only while `notes` is held.
    fn end(&self, asked: &Ending, told: bool) {
        if asked.is_empty() {
            return;
        }
        for (id, seasons) in asked.iter().filter(|_| told) {
            let left = match seasons {
                None => self.not_coming(*id),
                Some(seasons) => self.not_coming_in(*id, seasons),
            };
            if let Err(e) = left {
                tracing::warn!(error = %e, "a request of a deleted title still says it is loading");
            }
        }
        let left = self.noted().and_then(|mut all| {
            all.retain(|id, _| !asked.contains_key(id));
            self.c.settings.set(NOTE_KEY, json!(all), self.now())
        });
        if let Err(e) = left {
            tracing::warn!(error = %e, "the note of a delete stays until the next look");
        }
        self.rt()
            .deleting_asked
            .retain(|id| !asked.contains_key(id));
    }

    /// Deletes the server went down in.
    pub(super) fn broken_off_deletes(&self) {
        // A delete that starts or ends meanwhile would be taken for one the server went down in.
        let _one = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        let Ok(mut old) = self.noted() else {
            return;
        };
        let now = self.rt().deleting_asked.clone();
        old.retain(|id, _| !now.contains(id));
        self.end(&old, true);
    }

    /// The service does not look for it any more: the request says so instead of loading on.
    fn not_coming(&self, id: Id) -> engine_domain::Result<()> {
        let r = match self.c.repo.get(id) {
            // One that was not sent yet would be sent now, and load the title again.
            Ok(r) if matches!(r.state, RequestState::Processing | RequestState::Approved) => r,
            // Part of it is here: only the rest does not come.
            Ok(r) if r.state == RequestState::PartiallyAvailable => {
                return self.not_coming_in(id, &r.seasons.iter().map(|s| s.season).collect());
            }
            Ok(_) | Err(EngineError::NotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        let was = r.state;
        self.fail_from(r, NOT_COMING, was).map(drop)
    }

    /// The same for some seasons of a request: it goes on without those that are not here. They can be asked for again.
    fn not_coming_in(&self, id: Id, seasons: &BTreeSet<u32>) -> engine_domain::Result<()> {
        let mut r = match self.c.repo.get(id) {
            Err(EngineError::NotFound) => return Ok(()),
            r => r?,
        };
        let (was, had) = (r.state, r.seasons.len());
        r.seasons
            .retain(|s| s.state == RequestState::Available || !seasons.contains(&s.season));
        if r.seasons.len() == had || r.seasons.is_empty() {
            return Ok(());
        }
        r.updated_at = self.now();
        self.evaluate_one(&mut r)?;
        if self.c.repo.update_if_state(&r, was)? {
            self.emit(id);
        }
        Ok(())
    }

    /// A request goes, or loses the seasons that are gone. `whole`: nothing of the title it was for is left.
    fn let_go(
        &self,
        id: Id,
        seasons: &BTreeSet<Option<u32>>,
        whole: bool,
    ) -> engine_domain::Result<bool> {
        let mut r = match self.c.repo.get(id) {
            Err(EngineError::NotFound) => return Ok(false),
            r => r?,
        };
        let had = r.seasons.len();
        r.seasons.retain(|s| !seasons.contains(&Some(s.season)));
        let all = if had == 0 {
            r.kind == RequestKind::Movie || whole
        } else {
            // Neither does it stay for seasons that went before.
            r.seasons.is_empty() || self.still_active(r.clone())?.is_none()
        };
        if all {
            match self.c.repo.delete(id) {
                Ok(()) | Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
            self.forget_sent(id)?;
        } else if r.seasons.len() < had {
            r.updated_at = self.now();
            self.evaluate_one(&mut r)?;
            self.c.repo.update(&r)?;
        } else {
            return Ok(false);
        }
        self.emit(id);
        Ok(true)
    }
}

/// Where a service stopped.
struct Broke {
    said: Said,
    /// It says something about every part, not only about those with files left.
    all: bool,
}

impl Broke {
    fn all(said: Said) -> Broke {
        Broke { said, all: true }
    }
    fn here(said: Said) -> Broke {
        Broke { said, all: false }
    }
}

impl Work {
    fn of_chosen(&self) -> impl Iterator<Item = &judge::Part> {
        self.chosen.iter().filter_map(|i| self.case.parts.get(*i))
    }

    /// The requests of what was chosen for which nothing comes any more. Where a service did not confirm that, it goes on.
    fn ending(&self) -> Ending {
        let of = |ended: bool| {
            let parts = self.case.parts.iter().enumerate();
            let parts = parts.filter(move |(i, p)| {
                (self.chosen.contains(i) && self.ended.contains(&p.place)) == ended
            });
            let l = parts.flat_map(|(_, p)| p.requests.iter().map(|id| (*id, p.season)));
            l.collect::<BTreeSet<(Id, Option<u32>)>>()
        };
        let (go, stay) = (of(true), of(false));
        let mut out = Ending::new();
        for (id, season) in &go {
            if !stay.iter().any(|(other, _)| other == id) {
                out.insert(*id, None);
            } else if let Some(n) = season.filter(|_| !stay.contains(&(*id, *season))) {
                out.entry(*id)
                    .or_default()
                    .get_or_insert_default()
                    .insert(n);
            }
        }
        out
    }

    /// A file of these parts is gone from the disk: counted with the first, no longer open in any.
    fn went(&mut self, parts: &[usize], bytes: u64) {
        self.left = self.left.saturating_sub(1);
        for (n, i) in parts.iter().enumerate() {
            let Some(d) = self.done.get_mut(i) else {
                continue;
            };
            d.left = d.left.saturating_sub(1);
            if n == 0 {
                d.files += 1;
                d.bytes += bytes;
            }
        }
    }

    /// What the preview named for the chosen parts, without the files that went after all.
    fn what_stays(&self) -> Vec<Stay> {
        let mut out: Vec<Stay> = Vec::new();
        for s in self.of_chosen().flat_map(|p| &p.stays) {
            if !out.contains(s) {
                out.push(s.clone());
            }
        }
        out
    }

    /// Videos beside what was chosen that may be the title as well: while they are there it is not surely gone.
    fn versions_left(&self) -> Vec<PathBuf> {
        let of = |p: &judge::Part, s: &Stay| {
            let seasons = self.facts.seasons_in(&s.path);
            // Whatever the name says, the library shows it there.
            let mut rows = self.facts.rows.iter();
            s.version
                && (rows.any(|r| r.path == s.path && r.season == p.season)
                    || p.season
                        .is_none_or(|n| seasons.is_empty() || seasons.contains(&n)))
        };
        self.of_chosen()
            .flat_map(|p| p.stays.iter().filter(move |s| of(p, s)))
            .map(|s| s.path.clone())
            .collect()
    }

    /// Is there something in the folders that the person did not confirm? `f` and `case` are what is there now, `parts` the ones to
    /// look at. What went meanwhile is no reason to stop.
    fn differs(&self, f: &Facts, case: &Case, parts: &BTreeSet<usize>) -> Option<Said> {
        let ids: BTreeSet<&str> = self.of_chosen().map(|p| p.id.as_str()).collect();
        let all = case.parts.iter().enumerate();
        let chosen = all.filter(|(_, p)| ids.contains(p.id.as_str()));
        let chosen: BTreeSet<usize> = chosen.map(|(i, _)| i).collect();
        let looked = || parts.iter().filter_map(|i| case.parts.get(*i));
        for x in case.listed(&chosen) {
            let here = looked().any(|p| p.list.iter().any(|l| l.id == x.id));
            if here && !self.confirmed.contains(&x.id) && f.marks.contains_key(&x.file) {
                return Some(list_changed(Some(x.path.clone())));
            }
        }
        // Another video changes whose the files beside it may be.
        let film = f.titles.first().is_some_and(is_film);
        let had: BTreeSet<&Path> = self.before.iter().map(|b| b.file.as_path()).collect();
        let tops: BTreeSet<&Path> = self.before.iter().map(|b| b.top.as_path()).collect();
        let new = |top: &Path, x: &Path| {
            let of = f.seasons_in(x);
            let mine = |p: &judge::Part| p.season.is_none_or(|n| of.is_empty() || of.contains(&n));
            disk::is_video(x)
                && !had.contains(x)
                && disk::seen(x.strip_prefix(top).unwrap_or(x), film) != disk::Seen::Never
                && looked().any(mine)
        };
        for (top, there) in f
            .folders
            .iter()
            .filter(|(top, _)| tops.contains(top.as_path()))
        {
            if let Some(x) = there.iter().flatten().find(|x| new(top, x)) {
                return Some(list_changed(Some(judge::shown(top, x))));
            }
        }
        None
    }

    /// Is it a video of the title itself?
    fn is_own(&self, file: &Path) -> bool {
        self.facts.rows.iter().any(|r| r.path == file)
    }

    /// The videos of the title that surely are gone.
    fn gone_videos(&self) -> BTreeSet<PathBuf> {
        let gone: BTreeSet<&Id> = self.gone.iter().collect();
        let rows = self.facts.rows.iter();
        rows.filter(|r| r.ids.iter().any(|id| gone.contains(id)))
            .map(|r| r.path.clone())
            .collect()
    }

    /// Those of them the engine deleted itself.
    fn gone_by_me(&self) -> Vec<PathBuf> {
        let by_service: BTreeSet<&Path> = (self.case.targets.values().flatten())
            .map(|t| t.path.as_path())
            .collect();
        let gone = self.gone_videos().into_iter();
        gone.filter(|p| !by_service.contains(p.as_path())).collect()
    }
}

fn is_film(t: &LibraryTitle) -> bool {
    t.kind == RequestKind::Movie
}

/// What every file in these folders and every file of the title is right now.
fn marks(
    folders: &BTreeMap<PathBuf, Option<Vec<PathBuf>>>,
    rows: &[Row],
) -> BTreeMap<PathBuf, disk::Mark> {
    let all = folders.values().flatten().flatten();
    let all = all.chain(rows.iter().map(|r| &r.path));
    all.filter_map(|p| Some((p.clone(), disk::mark(p)?)))
        .collect()
}

/// The ids of everything that goes with these parts, if the person confirmed all of it and nothing else.
fn confirm(case: &Case, chosen: &BTreeSet<usize>, files: &[String]) -> Out<BTreeSet<String>> {
    let files: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let list = case.listed(chosen);
    let missing: Vec<_> = (list.iter())
        .filter(|x| !files.contains(x.id.as_str()))
        .collect();
    if let Some(first) = missing.first() {
        let values = [("file", json!(first.path)), ("files", json!(missing.len()))];
        return Err(say(Code::ListUnconfirmed, values).into());
    }
    // Every one of the list is in there, so one more is a strange one.
    if files.len() > list.len() {
        return Err(EngineError::invalid("files", "not in the lists of the chosen parts").into());
    }
    Ok(list.into_iter().map(|x| x.id.clone()).collect())
}

/// Everything in the folders of what goes.
fn before(f: &Facts, case: &Case, chosen: &BTreeSet<usize>) -> Vec<Before> {
    let list = case.listed(chosen);
    let mut out: BTreeMap<&Path, Before> = BTreeMap::new();
    let tops = f.folders.iter();
    for (top, there) in tops.filter(|(top, _)| list.iter().any(|x| x.file.starts_with(top))) {
        // A folder that had no file in it from the start loses nothing: it would be told as gone.
        for file in there.iter().flatten().filter(|p| disk::holds_a_file(p)) {
            let one = Before {
                file: file.clone(),
                top: top.clone(),
                path: judge::shown(top, file),
                kind: disk::kind(file),
                listed: false,
            };
            out.insert(file, one);
        }
    }
    // Two folders can have a `poster.jpg`, here too.
    let listed: BTreeMap<&Path, &str> =
        (list.iter().map(|x| (x.file.as_path(), x.path.as_str()))).collect();
    let shown = |b: &Before| listed.get(b.file.as_path()).map(|n| (*n).to_owned());
    let all: Vec<(PathBuf, String)> = (out.values())
        .map(|b| (b.file.clone(), shown(b).unwrap_or_else(|| b.path.clone())))
        .collect();
    let names = judge::apart(all.iter().map(|(f, n)| (f.as_path(), n.as_str())));
    for b in out.values_mut() {
        if let Some(n) = names.get(&b.file) {
            b.path.clone_from(n);
        }
    }
    for x in list {
        let one = out.entry(&x.file).or_insert_with(|| Before {
            file: x.file.clone(),
            top: x.file.parent().unwrap_or(&x.file).to_owned(),
            path: String::new(),
            kind: x.kind,
            listed: true,
        });
        one.path.clone_from(&x.path);
        one.kind = x.kind;
        one.listed = true;
    }
    out.into_values().collect()
}

/// What of it is gone and what is left, by the disk. What can not be seen is only called gone when a video of the same folder surely
/// is: otherwise it may be the whole disk that is away. `videos` are the ones that surely are gone, `beside` files the engine left.
fn what_became(
    before: Vec<Before>,
    videos: &BTreeSet<PathBuf>,
    beside: &BTreeSet<PathBuf>,
    roots: &[PathBuf],
) -> (Vec<Gone>, Vec<Left>) {
    let (mut gone, mut left) = (Vec::new(), Vec::new());
    for b in before {
        let there = disk::holds_a_file(&b.file);
        // An empty folder is there to be seen, so its disk is too.
        let proven =
            b.file.is_dir() || videos.iter().any(|v| *v == b.file || v.starts_with(&b.top));
        let is_gone = !there && (proven || disk::on_disk(&b.file, roots) == OnDisk::Gone);
        let kind = b.kind;
        if is_gone {
            gone.push(Gone {
                path: b.path,
                kind,
                listed: b.listed,
            });
        } else if b.listed || beside.contains(&b.file) {
            left.push(Left {
                path: b.path,
                kind,
                said: say(Code::LeftThere, []).into(),
            });
        }
    }
    gone.sort_by(|a, b| a.path.cmp(&b.path));
    left.sort_by(|a, b| a.path.cmp(&b.path));
    (gone, left)
}

/// Subtitles and pictures with the name of a file that went and that are still there.
fn left_beside(gone: &[PathBuf]) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    let mut read: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for path in gone {
        let Some(dir) = path.parent() else {
            continue;
        };
        let there = read
            .entry(dir.to_owned())
            .or_insert_with(|| disk::files_in(dir, false).unwrap_or_default());
        // With a video that is still there it may be the subtitle of that one.
        let still = there.iter().filter(|p| disk::is_video(p) && *p != path);
        let mut videos: Vec<&Path> = still.map(PathBuf::as_path).collect();
        videos.push(path);
        let of = |f: &Path| disk::whose(f, videos.iter().copied()) == [path.as_path()];
        let own = there.iter().filter(|f| !disk::is_video(f) && of(f));
        found.extend(own.cloned());
    }
    found
}

/// The parts with these ids, if they all can go together.
fn choose(case: &Case, ids: &[String]) -> Out<BTreeSet<usize>> {
    if ids.is_empty() {
        return Err(EngineError::invalid("parts", "choose at least one").into());
    }
    let mut chosen = BTreeSet::new();
    for id in ids {
        let i = case.parts.iter().position(|p| p.id == *id);
        let i = i.ok_or_else(|| say(Code::PartUnknown, []))?;
        if let Some(s) = case.parts.get(i).and_then(|p| p.why.as_ref()) {
            return Err(s.clone().into());
        }
        chosen.insert(i);
    }
    for i in &chosen {
        let Some(p) = case.parts.get(*i) else {
            continue;
        };
        let (at, season) = match (p.place, p.season) {
            (Place::Service(at), Some(season)) => (at, season),
            (Place::Loose(is_4k), Some(season)) => {
                let seasons = case.loose_seasons(is_4k, &chosen);
                let tied: Vec<_> = case.tied_with(is_4k, season).collect();
                if p.loose.is_empty()
                    && !tied.is_empty()
                    && !tied.iter().any(|t| t.seasons.is_subset(&seasons))
                {
                    let others: BTreeSet<u32> = tied
                        .iter()
                        .flat_map(|t| t.seasons.difference(&seasons).copied())
                        .collect();
                    return Err(say(Code::TiedAlone, [("seasons", json!(others))]).into());
                }
                continue;
            }
            _ => continue,
        };
        let seasons = case.seasons(at, &chosen);
        for l in case.loading.get(&at).into_iter().flatten() {
            if l.seasons.contains(&season) && !l.seasons.is_subset(&seasons) {
                let others: Vec<&u32> = l.seasons.difference(&seasons).collect();
                return Err(say(
                    Code::DownloadOtherSeason,
                    [("name", json!(l.name)), ("seasons", json!(others))],
                )
                .into());
            }
        }
        // Nothing of the season would go, only its request: that is not what was asked for.
        let tied: Vec<&Target> = case
            .targets
            .get(&at)
            .into_iter()
            .flatten()
            .filter(|t| t.seasons.contains(&season))
            .collect();
        if !tied.is_empty() && tied.iter().all(|t| !t.seasons.is_subset(&seasons)) {
            let others: BTreeSet<u32> = tied
                .iter()
                .flat_map(|t| t.seasons.difference(&seasons).copied())
                .collect();
            return Err(say(Code::TiedAlone, [("seasons", json!(others))]).into());
        }
    }
    Ok(chosen)
}

/// Waits until the service has nothing to do that could touch the title. The answer is what it is still at when it takes too long.
async fn idle(api: &dyn ArrApi, number: i64) -> Result<AtWork, ArrError> {
    let mut now = AtWork::Nothing;
    for _ in 0..PATIENCE {
        now = api.at_work(number).await?;
        if now == AtWork::Nothing {
            break;
        }
        tokio::time::sleep(STEP).await;
    }
    Ok(now)
}

/// How much of a download is for what was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    No,
    Partly,
    Whole,
}

/// Cancels every download of the entry that is for something chosen, and waits until the service has let go of them. The answer is
/// how many there were.
async fn clear_queue(
    api: &dyn ArrApi,
    number: i64,
    mine: &(dyn Fn(&DownloadRow) -> Hit + Send + Sync),
) -> Result<usize, ()> {
    let mut ordered: BTreeSet<String> = BTreeSet::new();
    for round in 0..PATIENCE {
        if round > 0 {
            tokio::time::sleep(STEP).await;
        }
        let rows = api.downloads().await.map_err(|_| ())?;
        let key = |d: &DownloadRow| {
            d.download
                .clone()
                .unwrap_or_else(|| format!("row {}", d.id))
        };
        let of: Vec<_> = rows
            .iter()
            .filter(|d| d.owner == Some(number) && mine(d) != Hit::No)
            .collect();
        if of.is_empty() {
            return Ok(ordered.len());
        }
        for d in of {
            let k = key(d);
            if ordered.contains(&k) {
                continue;
            }
            // It would take something along that nobody chose.
            if rows
                .iter()
                .any(|o| key(o) == k && (o.owner != Some(number) || mine(o) != Hit::Whole))
            {
                return Err(());
            }
            api.cancel(d.id).await.map_err(|_| ())?;
            ordered.insert(k);
        }
    }
    Err(())
}

/// Stands for everything the preview is made of, in two halves: the title, and the files that can go with it. How far a download is does
/// not count.
fn fingerprint(f: &Facts, case: &Case) -> String {
    let mut h = blake3::Hasher::new();
    let mut add = |v: Value| {
        h.update(v.to_string().as_bytes()).update(b"\n");
    };
    let text = |p: &Path| p.to_string_lossy().into_owned();
    for t in &f.titles {
        add(json!(["title", t.id.to_string(), t.tmdb_id, t.tvdb_id]));
    }
    for r in &f.rows {
        let ids: Vec<String> = r.ids.iter().map(ToString::to_string).collect();
        add(json!([
            "file",
            ids,
            text(&r.path),
            r.size,
            r.season,
            r.live,
            format!("{:?}", r.disk)
        ]));
    }
    for (i, s) in f.services.iter().enumerate() {
        let e = s
            .entry
            .as_ref()
            .map(|e| (e.number, e.holding.added.clone()));
        add(json!([
            "service",
            s.svc.id.to_string(),
            s.svc.name,
            s.svc.url,
            s.svc.is_4k,
            e
        ]));
        for t in case.targets.get(&i).into_iter().flatten() {
            add(json!([
                "goes",
                t.known.file,
                t.known.path,
                t.known.size,
                t.known.parts,
                text(&t.path)
            ]));
        }
        for l in case.loading.get(&i).into_iter().flatten() {
            add(json!(["loads", l.key, l.name, l.seasons]));
        }
    }
    for p in &case.parts {
        let asked: Vec<String> = p.requests.iter().map(ToString::to_string).collect();
        let stays: Vec<_> = p
            .stays
            .iter()
            .map(|s| (&s.name, s.code().as_str()))
            .collect();
        let why = p.why.as_ref().map(|s| &s.text);
        // `loose` stands for rows of the library, which are all in here with their paths.
        add(json!([
            "part",
            p.id,
            p.files.len(),
            p.loose.len(),
            p.ghosts.len(),
            asked,
            stays,
            p.watched,
            why
        ]));
    }
    let mut l = blake3::Hasher::new();
    for x in case
        .parts
        .iter()
        .flat_map(|p| p.list.iter().map(move |x| (&p.id, x)))
    {
        l.update(json!(x).to_string().as_bytes()).update(b"\n");
    }
    let half = |h: blake3::Hasher| h.finalize().to_hex().chars().take(32).collect::<String>();
    format!("{}.{}", half(h), half(l))
}

fn parts_view(f: &Facts, case: &Case, searches: &BTreeMap<usize, Vec<Search>>) -> Vec<PartView> {
    case.parts
        .iter()
        .map(|p| {
            let at = match p.place {
                Place::Service(i) => Some(i),
                Place::Loose(_) => None,
            };
            let list = at.and_then(|i| case.targets.get(&i));
            let goes: Vec<&Target> = p
                .files
                .iter()
                .filter_map(|i| list?.get(*i))
                .filter(|t| !t.gone)
                .collect();
            let loose: Vec<&Row> = p.loose.iter().filter_map(|i| f.rows.get(*i)).collect();
            let seen: Vec<Option<bool>> = goes
                .iter()
                .map(|t| t.uhd)
                .chain(loose.iter().map(|r| r.uhd))
                .collect();
            let picture = if seen.contains(&Some(true)) {
                Some("4k")
            } else if !seen.is_empty() && seen.iter().all(Option::is_some) {
                Some("hd")
            } else {
                None
            };
            let bytes = goes
                .iter()
                .map(|t| t.known.size)
                .chain(loose.iter().map(|r| r.size));
            let loading = at.and_then(|i| case.loading.get(&i)).into_iter().flatten();
            // A download is named after its title.
            let told = p.why.as_ref().is_none_or(|s| s.code != Code::Hidden);
            let loading = loading.filter(move |_| told);
            let service = at.and_then(|i| f.services.get(i));
            let episodes = service.and_then(|s| s.entry.as_ref()?.holding.episodes.as_ref());
            let episodes = episodes.into_iter().flatten();
            let of_season: Vec<i64> = episodes
                .filter(|e| p.season.is_some() && e.season == p.season)
                .filter_map(|e| e.id)
                .collect();
            let mut runs = at.and_then(|i| searches.get(&i)).into_iter().flatten();
            // Requests alone, or files that are gone already: the engine clears that up itself.
            let way = match (service, &p.why) {
                (Some(s), _) => Some(s.svc.kind.as_str()),
                (None, None) => Some("engine"),
                (None, Some(_)) => None,
            };
            PartView {
                id: p.id.clone(),
                season: p.season,
                quality: quality(p.is_4k),
                picture,
                service: service.map(|s| s.svc.name.clone()),
                way,
                files: goes.len() + loose.len(),
                episodes: p.episodes,
                bytes: bytes.sum(),
                downloads: loading
                    .filter(|l| p.season.is_none_or(|n| l.seasons.contains(&n)))
                    .map(|l| DownloadView {
                        name: l.name.clone(),
                        bytes: l.size,
                        progress: u8::try_from(l.size.saturating_sub(l.left) * 100 / l.size.max(1))
                            .unwrap_or(100),
                    })
                    .collect(),
                requests: p.requests.len(),
                request_ids: p.requests.iter().map(ToString::to_string).collect(),
                watched: p.watched,
                searching: p.watched && runs.any(|s| s.is_for(p.season, &of_season)),
                possible: p.why.is_none(),
                why: p.why.as_ref().into(),
                list: p.list.clone(),
                stays: p.stays.clone(),
            }
        })
        .collect()
}
