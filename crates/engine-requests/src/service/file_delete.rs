//! The one place that decides which files a delete takes, and the only one that orders it.
//!
//! [`decide`] is a pure function: from the request, what was noted when it was sent, and everything Radarr/Sonarr and the library
//! say right now it makes a list of single files, or a refusal. A file is on the list only when all of this is proven: the service
//! still is the one that took the request, the number still means this title, every episode of the file belongs to what is to go,
//! nothing of it was there before the request, the service itself fetched it afterwards, no other request holds it, no other service
//! and no other title of the library has it. What is surely not ours stays. Anything unclear, about whatever file, and nothing goes.
//!
//! `Requests::delete_files` reads, decides, stops the service from looking again, reads and decides once more, and deletes the list
//! file by file only when it is still the same. The entry in Radarr or Sonarr and its folder stay. Nothing is resumed later:
//! whoever wants the rest gone asks again.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_domain::requests::{ArrService, LibraryFile, Request, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result};

use super::sent::Sent;
use super::title_delete::{alike, seasons_in};
use super::{Requests, arr_invalid};
use crate::arr::{FileRow, HistoryRow, Holding};

/// A season and an episode; a film is `(0, 0)`.
pub(super) type Part = (u32, u32);
const FILM: Part = (0, 0);
/// The import and the file it made are noted within this span.
const SAME_MOMENT_SECS: i64 = 600;

/// One file to delete. Only this module can make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doomed {
    file: i64,
    path: String,
    size: u64,
    parts: BTreeSet<Part>,
    /// The same file in the library.
    library: Option<Id>,
}

impl Doomed {
    /// Its number in Radarr or Sonarr.
    pub fn file(&self) -> i64 {
        self.file
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn size(&self) -> u64 {
        self.size
    }
}

/// What the service stops looking for before anything is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quiet {
    number: i64,
    film: bool,
    /// A show of which nothing stays: it is not looked at any more either.
    whole: bool,
    seasons: Vec<u32>,
    episodes: Vec<i64>,
}

impl Quiet {
    /// Of a request that was taken back.
    pub(super) fn of(
        number: i64,
        film: bool,
        whole: bool,
        seasons: &BTreeSet<u32>,
        episodes: Vec<i64>,
    ) -> Quiet {
        Quiet {
            number,
            film,
            whole,
            seasons: if film {
                Vec::new()
            } else {
                seasons.iter().copied().collect()
            },
            episodes,
        }
    }
    pub fn number(&self) -> i64 {
        self.number
    }
    pub fn film(&self) -> bool {
        self.film
    }
    pub fn whole(&self) -> bool {
        self.whole
    }
    /// Seasons of which nothing stays.
    pub fn seasons(&self) -> &[u32] {
        &self.seasons
    }
    /// The episodes that are not looked for any more.
    pub fn episodes(&self) -> &[i64] {
        &self.episodes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    files: Vec<Doomed>,
    quiet: Quiet,
    /// Files of what should go that stay: somebody else's, there before, or not proven to have come through the request.
    stay: usize,
}

/// Another live request that may mean the same entry of the same service; no seasons: all of it.
#[derive(Debug, Clone)]
pub(super) struct Held {
    pub seasons: Vec<u32>,
}

/// Everything the decision knows.
pub(super) struct Facts<'a> {
    pub request: &'a Request,
    /// The seasons to go; empty: everything the request holds.
    pub seasons: &'a [u32],
    pub note: Option<&'a Sent>,
    /// The connection as it is now.
    pub url: &'a str,
    pub is_4k: bool,
    pub here: &'a Holding,
    /// What each other connection of the kind has of the title; `None`: it did not say.
    pub elsewhere: &'a [Option<Vec<FileRow>>],
    pub others: &'a [Held],
    /// Every live file of the title in the library.
    pub library: &'a [LibraryFile],
    /// Every live file in the library, whatever its title, with the name and size of a file of `here`.
    pub namesakes: &'a [Id],
    /// The rule after watching: only these files of the library may go, and nothing may stay.
    pub seen: Option<&'a BTreeSet<Id>>,
}

type Why = &'static str;
const WHICH: Why = "Radarr oder Sonarr sagt nicht, welcher Titel das ist.";
const UNCLEAR: Why = "Radarr oder Sonarr sagt nicht klar, welche Dateien zu diesem Titel gehören.";
const NOT_OURS: Why = "Keine Datei ist nachweislich über diese Anfrage gekommen.";
const SHARED: Why = "Ein anderes Radarr oder Sonarr führt dieselbe Datei.";
const SILENT: Why = "Ein anderes Radarr oder Sonarr sagt nicht, ob es dieselben Dateien führt.";
const LIBRARY: Why = "In der Mediathek gehört die Datei auch zu etwas anderem.";
const UNSEEN: Why = "Nicht alles davon wurde nachweislich angesehen.";

/// The parts of a path, whichever way its slashes lean. `None`: not a full, plain path.
pub(super) fn steps(path: &str) -> Option<Vec<&str>> {
    let l: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    let full = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
    (full && !l.is_empty() && !l.iter().any(|p| *p == "." || *p == "..")).then_some(l)
}

pub(super) fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Could two services mean the same file? They may see it under different folders, but never under another name or size.
pub(super) fn same_file(a: (&str, u64), b: (&str, u64)) -> bool {
    // A disk may write an umlaut in another way than a service.
    a.0 == b.0 || (alike(name(a.0)) == alike(name(b.0)) && a.1 == b.1)
}

struct Clear<'a> {
    id: i64,
    path: &'a str,
    size: u64,
    added: Option<i64>,
    parts: BTreeSet<Part>,
    episodes: Vec<i64>,
}

/// The files of the entry with what is in them, or `None` when one thing about one of them is unclear.
fn clear_files(here: &Holding, number: i64, kind: RequestKind) -> Option<Vec<Clear<'_>>> {
    let folder = steps(here.folder.as_deref()?)?;
    let mut out: BTreeMap<i64, Clear<'_>> = BTreeMap::new();
    let mut paths = BTreeSet::new();
    for f in here.files.as_ref()? {
        let id = f.id.filter(|n| *n > 0)?;
        let path = f.path.as_deref()?;
        let at = steps(path)?;
        if f.owner != Some(number) || at.len() <= folder.len() || !at.starts_with(&folder) {
            return None;
        }
        let mut parts = BTreeSet::new();
        if kind == RequestKind::Movie {
            parts.insert(FILM);
        }
        let clear = Clear {
            id,
            path,
            size: f.size.filter(|n| *n > 0)?,
            added: f.added,
            parts,
            episodes: Vec::new(),
        };
        if !paths.insert(at) || out.insert(id, clear).is_some() {
            return None;
        }
    }
    // The entry itself must agree on how much there is: else a list is not complete, and a file may hold more than it shows.
    let filled = here.filled?;
    if kind == RequestKind::Movie && filled != out.len() as u64 {
        return None;
    }
    if kind == RequestKind::Tv {
        let mut known = BTreeSet::new();
        for e in here.episodes.as_ref()? {
            let id = e.id.filter(|n| *n > 0)?;
            let part = (e.season?, e.number?);
            if e.owner != Some(number) || !known.insert(id) {
                return None;
            }
            let file = e.file.unwrap_or(0);
            if e.has_file? != (file > 0) {
                return None;
            }
            if file > 0 {
                let f = out.get_mut(&file)?;
                f.parts.insert(part);
                f.episodes.push(id);
            }
        }
        let with_file = |specials: bool| {
            let rows = here.episodes.iter().flatten();
            let rows =
                rows.filter(|e| e.has_file == Some(true) && (specials || e.season != Some(0)));
            rows.count() as u64
        };
        // Some versions leave the specials out of the count.
        if filled != with_file(true) && filled != with_file(false) {
            return None;
        }
        for f in here.files.as_ref()? {
            let of = &out.get(&f.id?)?.parts;
            // A file no episode names, or one that says another season than its episodes.
            if !of.iter().any(|(s, _)| Some(*s) == f.season) {
                return None;
            }
        }
    }
    Some(out.into_values().collect())
}

/// A file of an entry that `title_delete` weighs: what the service says about it, all of it clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Known {
    pub file: i64,
    pub path: String,
    pub size: u64,
    pub parts: BTreeSet<Part>,
}

/// The files of the entry for `title_delete`, or `None` when one thing about one of them is unclear.
pub(super) fn known_files(here: &Holding, number: i64, kind: RequestKind) -> Option<Vec<Known>> {
    let known = |c: Clear<'_>| Known {
        file: c.id,
        path: c.path.to_owned(),
        size: c.size,
        parts: c.parts,
    };
    Some(
        clear_files(here, number, kind)?
            .into_iter()
            .map(known)
            .collect(),
    )
}

/// The path of a file below the folder of its entry, with the name of that folder in front: `["Film (2010)", "Film.mkv"]`. The
/// service and the library may see it under different roots, but never under another end.
pub(super) fn tail<'a>(folder: &str, path: &'a str) -> Option<Vec<&'a str>> {
    let (above, at) = (steps(folder)?.len(), steps(path)?);
    (above > 0 && at.len() > above).then(|| at[above - 1..].to_vec())
}

/// The orders for a title somebody deletes from the library: `files` were proven by `title_delete::judge`, this only writes them
/// down. `seasons` are the ones chosen (a film: none), `whole` says that nothing of the show stays there.
pub(super) fn orders(
    here: &Holding,
    number: i64,
    kind: RequestKind,
    files: &[(&Known, Id)],
    seasons: &BTreeSet<u32>,
    whole: bool,
) -> (Vec<Doomed>, Quiet) {
    let doomed = files.iter().map(|(k, library)| Doomed {
        file: k.file,
        path: k.path.clone(),
        size: k.size,
        parts: k.parts.clone(),
        library: Some(*library),
    });
    let rows = here.episodes.iter().flatten();
    let chosen = rows.filter(|e| whole || e.season.is_some_and(|n| seasons.contains(&n)));
    let quiet = Quiet {
        number,
        film: kind == RequestKind::Movie,
        whole: whole && kind == RequestKind::Tv,
        seasons: seasons.iter().copied().collect(),
        episodes: chosen.filter_map(|e| e.id).collect(),
    };
    (doomed.collect(), quiet)
}

/// The only place that tells a service to delete a file.
pub(super) async fn order(
    api: &dyn crate::arr::ArrApi,
    d: &Doomed,
) -> std::result::Result<(), crate::arr::ArrError> {
    api.delete_file(d).await
}

/// What the entry `number` has files of right now, `None` when that is unclear.
pub(super) fn parts_of(here: &Holding, number: i64, kind: RequestKind) -> Option<Vec<Part>> {
    let files = clear_files(here, number, kind)?;
    let parts: BTreeSet<Part> = files.into_iter().flat_map(|f| f.parts).collect();
    Some(parts.into_iter().collect())
}

/// Did the service fetch this very file by itself, all of it after the request was sent? `end` is the newest history row there was
/// before. A file put there by hand has no import, or one without a download; one that replaced an imported file came at another time.
fn fetched(f: &Clear<'_>, history: &[HistoryRow], end: i64) -> bool {
    let is = |h: &HistoryRow, kind: &str| {
        h.kind
            .as_deref()
            .is_some_and(|k| k.eq_ignore_ascii_case(kind))
    };
    let import = history
        .iter()
        .filter(|h| h.path.as_deref() == Some(f.path))
        .max_by_key(|h| h.id);
    let Some(h) = import.filter(|h| is(h, "downloadFolderImported") && h.id > Some(end)) else {
        return false;
    };
    let Some(download) = h.download.as_deref().filter(|d| !d.is_empty()) else {
        return false;
    };
    let (Some(at), Some(added)) = (h.at, f.added) else {
        return false;
    };
    (at - added).abs() <= SAME_MOMENT_SECS
        && h.file.is_none_or(|n| n == f.id)
        && h.size.is_none_or(|n| n == f.size)
        && history
            .iter()
            .any(|g| is(g, "grabbed") && g.id > Some(end) && g.download.as_deref() == Some(download))
        // Never one of a download that was under way before.
        && !history
            .iter()
            .any(|g| g.id <= Some(end) && g.download.as_deref() == Some(download))
}

pub(super) fn decide(f: &Facts<'_>) -> std::result::Result<Plan, Why> {
    let (r, here) = (f.request, f.here);
    // ---- the same service, the same entry, the same title ----
    let Some(note) = f.note else {
        return Err("Beim Senden wurde nicht festgehalten, was schon da war.");
    };
    let (Some(end), Some(had), Some(added)) = (note.history, &note.parts, &note.added) else {
        return Err("Beim Senden wurde nicht festgehalten, was schon da war.");
    };
    if note.url != f.url {
        return Err(
            "Die Verbindung hat eine neue Adresse. Dort lässt sich der Titel erst löschen, wenn die Anfrage neu gesendet wurde.",
        );
    }
    if r.is_4k != f.is_4k {
        return Err("Die Verbindung ist nicht mehr für dieselbe Auflösung da.");
    }
    let Some(title) = title_id(r) else {
        return Err("Die Anfrage weiß nicht, welcher Titel das in Radarr oder Sonarr ist.");
    };
    let number = r.arr_id.filter(|n| *n > 0).ok_or(WHICH)?;
    if here.number != Some(number) {
        return Err(WHICH);
    }
    match here.title.filter(|n| *n > 0) {
        Some(t) if t == title => {}
        Some(_) => {
            return Err(
                "Unter der gemerkten Nummer steht in Radarr oder Sonarr ein anderer Titel.",
            );
        }
        None => return Err(WHICH),
    }
    match &here.added {
        Some(now) if now == added => {}
        Some(_) => return Err("Der Titel wurde in Radarr oder Sonarr neu angelegt."),
        None => return Err(WHICH),
    }
    let files = clear_files(here, number, r.kind).ok_or(UNCLEAR)?;
    let history = here.history.as_ref().ok_or(UNCLEAR)?;
    if history
        .iter()
        .any(|h| h.id.is_none_or(|n| n <= 0) || h.owner != Some(number) || h.kind.is_none())
    {
        return Err(UNCLEAR);
    }

    // ---- whose files ----
    let film = r.kind == RequestKind::Movie;
    let mine: BTreeSet<u32> = if film {
        [FILM.0].into()
    } else {
        let all = r.seasons.iter().map(|s| s.season);
        all.filter(|n| f.seasons.is_empty() || f.seasons.contains(n))
            .collect()
    };
    if mine.is_empty() && !files.is_empty() {
        return Err("Die Anfrage nennt keine Staffeln, und die Serie hat Dateien.");
    }
    let held = |n: u32| {
        f.others
            .iter()
            .any(|o| film || o.seasons.is_empty() || o.seasons.contains(&n))
    };
    let scope: BTreeSet<u32> = mine.iter().copied().filter(|n| !held(*n)).collect();

    let mut plan = Plan {
        files: Vec::new(),
        quiet: Quiet {
            number,
            film: film && !scope.is_empty(),
            whole: false,
            seasons: Vec::new(),
            episodes: Vec::new(),
        },
        stay: 0,
    };
    let mut unproven = false;
    let mut stays: BTreeSet<u32> = BTreeSet::new();
    for c in files {
        // The name can speak of a season Sonarr does not know the file for.
        let ours = c.parts.iter().all(|(s, _)| scope.contains(s))
            && (film || seasons_in(Path::new(name(c.path))).is_subset(&scope));
        let proven = ours && !c.parts.iter().any(|p| had.contains(p)) && fetched(&c, history, end);
        if !proven {
            stays.extend(c.parts.iter().map(|(s, _)| *s));
            if c.parts.iter().any(|(s, _)| mine.contains(s)) {
                plan.stay += 1;
                unproven |= ours;
            }
            continue;
        }
        plan.quiet.episodes.extend(&c.episodes);
        plan.files.push(Doomed {
            file: c.id,
            path: c.path.to_owned(),
            size: c.size,
            parts: c.parts,
            library: None,
        });
    }
    if !film {
        plan.quiet.seasons = scope.difference(&stays).copied().collect();
    }
    if plan.files.is_empty() && unproven {
        return Err(NOT_OURS);
    }
    if f.seen.is_some() && plan.stay > 0 {
        return Err(UNSEEN);
    }

    // ---- nobody else has one of them ----
    for d in &mut plan.files {
        let me = (d.path.as_str(), d.size);
        for service in f.elsewhere {
            for x in service.as_ref().ok_or(SILENT)? {
                let (Some(path), Some(size)) = (x.path.as_deref(), x.size) else {
                    return Err(SILENT);
                };
                if same_file(me, (path, size)) {
                    return Err(SHARED);
                }
            }
        }
        let found: Vec<&LibraryFile> = f
            .library
            .iter()
            .filter(|l| l.size == d.size && l.path.file_name().is_some_and(|n| n == name(&d.path)))
            .collect();
        // Under the very same path it is this one, and another with its name and size is a copy; else there may be only one, and it
        // lies in the same folders: a copy elsewhere says nothing about this file, least of all that somebody saw it.
        let end = here.folder.as_deref().and_then(|dir| tail(dir, &d.path));
        let end: Option<PathBuf> = end.map(|l| l.iter().collect());
        let same = found.iter().find(|l| l.path == Path::new(&d.path));
        if let Some(l) = same.or(found.first()) {
            let fits = film || d.parts.iter().any(|(s, _)| l.season == Some(*s));
            let there = |l: &LibraryFile| end.as_ref().is_some_and(|e| l.path.ends_with(e));
            if !fits || (same.is_none() && (found.len() > 1 || !there(l))) {
                return Err(LIBRARY);
            }
            d.library = Some(l.id);
        }
        if f.seen
            .is_some_and(|seen| !d.library.is_some_and(|l| seen.contains(&l)))
        {
            return Err(UNSEEN);
        }
    }
    let ours = |id: &Id| plan.files.iter().any(|d| d.library == Some(*id));
    let of_title = |id: &Id| f.library.iter().any(|l| l.id == *id);
    // A namesake inside the title that did not go on the list belongs to a file that stays; one outside is somebody else's.
    if !plan.files.is_empty() && f.namesakes.iter().any(|id| !ours(id) && !of_title(id)) {
        return Err(LIBRARY);
    }
    Ok(plan)
}

/// The id Radarr (TMDB) or Sonarr (TVDB) knows the title by.
pub(super) fn title_id(r: &Request) -> Option<i64> {
    match r.kind {
        RequestKind::Movie => r.tmdb_id,
        RequestKind::Tv => r.tvdb_id,
    }
    .filter(|n| *n > 0)
}

pub(super) fn refuse<T>(why: &str) -> Result<T> {
    Err(EngineError::invalid(
        "service",
        format!("{why} Es wurde nichts gelöscht."),
    ))
}

/// What came of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Done {
    pub gone: usize,
    pub stay: usize,
}

/// A file of the library on the disk, as it was right before.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Place {
    pub(super) id: Id,
    path: PathBuf,
    device: u64,
    /// The folders above it up to that of the library, the nearest first, with device and inode.
    above: Vec<(PathBuf, (u64, u64))>,
}

impl Place {
    /// `None`: not there now, so that it is missing later proves nothing.
    pub(super) fn of(l: &LibraryFile) -> Option<Place> {
        let root = l.roots.iter().find(|r| l.path.starts_with(r))?;
        let device = std::fs::symlink_metadata(&l.path).ok()?.dev();
        let mut above = Vec::new();
        for dir in l.path.ancestors().skip(1) {
            let m = std::fs::metadata(dir).ok()?;
            above.push((dir.to_owned(), (m.dev(), m.ino())));
            if dir == root {
                break;
            }
        }
        Some(Place {
            id: l.id,
            path: l.path.clone(),
            device,
            above,
        })
    }

    /// Reads the folder of the file, so that the answer of `gone` is no old one.
    pub(super) fn read_again(&self) {
        if let Some(l) = self.path.parent().and_then(|d| std::fs::read_dir(d).ok()) {
            l.take(1).for_each(drop);
        }
    }

    /// The file is gone, and the disk it was on is not: the nearest folder that is left is the same one on the same disk.
    pub(super) fn gone(&self) -> bool {
        let missing = |p: &Path| {
            std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        if !missing(&self.path) {
            return false;
        }
        let left = self.above.iter().find(|(dir, _)| !missing(dir));
        left.is_some_and(|(dir, was)| {
            was.0 == self.device && std::fs::metadata(dir).is_ok_and(|m| (m.dev(), m.ino()) == *was)
        })
    }
}

/// Everything read for one decision.
struct Look {
    request: Request,
    note: Option<Sent>,
    svc: ArrService,
    here: Holding,
    elsewhere: Vec<Option<Vec<FileRow>>>,
    others: Vec<Held>,
    library: Vec<LibraryFile>,
    namesakes: Vec<Id>,
}

impl Look {
    fn decide(&self, seasons: &[u32], seen: Option<&BTreeSet<Id>>) -> Result<Plan> {
        decide(&Facts {
            request: &self.request,
            seasons,
            note: self.note.as_ref(),
            url: &self.svc.url,
            is_4k: self.svc.is_4k,
            here: &self.here,
            elsewhere: &self.elsewhere,
            others: &self.others,
            library: &self.library,
            namesakes: &self.namesakes,
            seen,
        })
        .or_else(refuse)
    }
}

impl Requests {
    /// Live requests besides `r` and those that go with it (`together`) that may mean the same entry: the same title, unless they
    /// surely sit at another address. A failed one counts, and so does one that was not sent yet.
    fn other_holders(&self, r: &Request, url: &str, together: &[Id]) -> Result<Vec<Held>> {
        let same = |a: Option<i64>, b: Option<i64>| a.is_some() && a == b;
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self.c.repo.list(&engine_domain::requests::RequestFilter {
                limit: 200,
                offset,
                ..Default::default()
            })?;
            for o in &page {
                if o.id == r.id
                    || together.contains(&o.id)
                    || o.kind != r.kind
                    || o.state == RequestState::Declined
                    || !(same(o.tmdb_id, r.tmdb_id) || same(o.tvdb_id, r.tvdb_id))
                {
                    continue;
                }
                let at = self.pick_service(o)?.map(|s| s.url);
                let was = self.sent(o.id)?.map(|n| n.url);
                if at.is_some_and(|u| u != url) && was.is_none_or(|u| u != url) {
                    continue;
                }
                out.push(Held {
                    seasons: o.seasons.iter().map(|s| s.season).collect(),
                });
            }
            if page.len() < 200 {
                return Ok(out);
            }
            offset += 200;
        }
    }

    async fn look(&self, id: Id, together: &[Id]) -> Result<Look> {
        let together = together.to_vec();
        let (request, note, svc, others, rest) = self
            .blocking(move |s| {
                let r = s.c.repo.get(id)?;
                let all = s.c.arr.list()?;
                // The number means something only to the service that gave it.
                let svc = all.iter().find(|x| Some(x.id) == r.arr_service_id).cloned();
                let Some(svc) = svc else {
                    return refuse(
                        "Das Radarr oder Sonarr dieser Anfrage ist nicht mehr verbunden.",
                    );
                };
                let others = s.other_holders(&r, &svc.url, &together)?;
                let rest: Vec<ArrService> = all
                    .into_iter()
                    .filter(|x| x.kind == svc.kind && x.url != svc.url)
                    .collect();
                Ok::<_, EngineError>((r.clone(), s.sent(id)?, svc, others, rest))
            })
            .await?;
        let (Some(number), Some(title)) = (request.arr_id, title_id(&request)) else {
            return refuse("Die Anfrage weiß nicht, welcher Titel das in Radarr oder Sonarr ist.");
        };
        let api = self
            .client(&svc, &self.key_of(&svc)?)
            .map_err(arr_invalid)?;
        let here = api.holding(number, title).await.map_err(arr_invalid)?;
        let mut elsewhere = Vec::new();
        for x in rest {
            let api = self.key_of(&x).ok().and_then(|k| self.client(&x, &k).ok());
            elsewhere.push(match api {
                Some(api) => api.title_files(title).await.ok(),
                None => None,
            });
        }
        let names: Vec<(String, u64)> = here
            .files
            .iter()
            .flatten()
            .filter_map(|f| Some((name(f.path.as_deref()?).to_owned(), f.size?)))
            .collect();
        let (kind, tmdb, tvdb) = (request.kind, request.tmdb_id, request.tvdb_id);
        let (library, namesakes) = self
            .blocking(move |s| {
                let repo = s.cleanup_repo()?;
                let library = match tmdb {
                    Some(t) => repo.library_files(kind, t, tvdb)?,
                    None => Vec::new(),
                };
                Ok::<_, EngineError>((library, repo.namesakes(&names)?))
            })
            .await?;
        Ok(Look {
            request,
            note,
            svc,
            here,
            elsewhere,
            others,
            library,
            namesakes,
        })
    }

    /// Deletes what [`decide`] allows of a sent request. The caller holds the turn of the title. Files gone from the disk leave the
    /// library, everything else is for the next scan.
    pub(super) async fn delete_files(
        &self,
        id: Id,
        together: &[Id],
        seasons: &[u32],
        seen: Option<&BTreeSet<Id>>,
    ) -> Result<Done> {
        // From here on the request cannot be taken back alone; what was taken back before is not read any more.
        let _busy = self.busy(id);
        let first = self.look(id, together).await?;
        let plan = first.decide(seasons, seen)?;
        let api = self
            .client(&first.svc, &self.key_of(&first.svc)?)
            .map_err(arr_invalid)?;
        if api.quiet(&plan.quiet).await.is_err() {
            return refuse(
                "Radarr oder Sonarr hat nicht bestätigt, dass es den Titel nicht mehr sucht.",
            );
        }
        if plan.files.is_empty() {
            return Ok(Done {
                gone: 0,
                stay: plan.stay,
            });
        }
        let again = self.look(id, together).await?;
        if again.decide(seasons, seen)? != plan {
            return refuse("Gerade hat sich etwas an den Dateien geändert.");
        }
        let library = again.library;
        let doomed: Vec<Id> = plan.files.iter().filter_map(|d| d.library).collect();
        let places: Vec<Place> = self
            .blocking(move |_| {
                let mine = library.iter().filter(|l| doomed.contains(&l.id));
                mine.filter_map(Place::of).collect()
            })
            .await;
        for d in &plan.files {
            // Whether it was done is read back below; after a doubtful one nothing more is ordered.
            if order(api.as_ref(), d).await.is_err() {
                break;
            }
        }
        let mut there = usize::MAX;
        for wait in [0, 200, 400, 800] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let now = api.holding(plan.quiet.number, title_id(&first.request).unwrap_or(0));
            there = match now.await.map(|h| h.files) {
                Ok(Some(l)) => {
                    let left = |d: &&Doomed| l.iter().any(|f| f.id == Some(d.file));
                    plan.files.iter().filter(left).count()
                }
                _ => usize::MAX,
            };
            if there == 0 {
                break;
            }
        }
        self.drop_gone(places).await?;
        if there > 0 {
            return Err(EngineError::invalid(
                "service",
                "Radarr oder Sonarr hat das Löschen nicht bestätigt. Vielleicht sind Dateien schon weg. Versuch es noch mal.",
            ));
        }
        Ok(Done {
            gone: plan.files.len(),
            stay: plan.stay,
        })
    }

    /// Takes the files out of the library that are gone from the disk, waiting a moment for a slow one.
    async fn drop_gone(&self, places: Vec<Place>) -> Result<()> {
        let mut places = places;
        for left in (0..10).rev() {
            let (gone, rest): (Vec<Place>, Vec<Place>) = self
                .blocking(move |_| places.into_iter().partition(Place::gone))
                .await;
            let ids: Vec<Id> = gone.iter().map(|p| p.id).collect();
            if !ids.is_empty() {
                self.blocking(move |s| s.cleanup_repo()?.mark_gone(&ids, s.now()))
                    .await?;
            }
            if rest.is_empty() || left == 0 {
                break;
            }
            places = rest;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    /// Marks the request as one whose files are being deleted until the answer is dropped.
    pub(super) fn busy(&self, id: Id) -> Busy<'_> {
        self.rt().busy.insert(id);
        Busy(self, id)
    }
}

pub(super) struct Busy<'a>(&'a Requests, Id);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.rt().busy.remove(&self.1);
    }
}

#[cfg(test)]
mod tests;
