//! What of a title of the library can go, and through whom. A pure function: from everything the library, the disk and every
//! connected Radarr or Sonarr say right now it makes the parts an administrator can choose from, each with the files that go with
//! it, or the reason why it can not go. A file goes only when the service and the library surely mean the same one: the entry has
//! the id of the title, and exactly one file of the title in the library has the same folder, name and size, on the disk too.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use engine_domain::Id;
use engine_domain::requests::{ArrService, LibraryTitle, RequestKind};
use serde_json::json;
use swiftly_naming::{
    LibraryKind, NamingContext, RelPath, dir_is_extras, normalize_title, parse_video,
};

use super::disk::{self, OnDisk};
use super::place;
use super::said::{Code, Said, say};
use super::{Listed, Stay};
use crate::arr::{DownloadRow, ExtraRow, FileRow, Holding, Reading};
use crate::service::file_delete::{Known, known_files, name, same_file, tail};

/// One file of the title in the library. Two libraries may know the same path.
#[derive(Debug, Clone)]
pub(super) struct Row {
    pub ids: Vec<Id>,
    /// The person who asks may not see it: it stays, and its name is not told.
    pub hidden: bool,
    pub path: PathBuf,
    pub roots: Vec<PathBuf>,
    pub size: u64,
    pub season: Option<u32>,
    pub episodes: u32,
    pub uhd: Option<bool>,
    pub extra: bool,
    /// The library shows it.
    pub live: bool,
    pub disk: OnDisk,
    /// When it was written (Unix seconds).
    pub modified: Option<i64>,
    /// Only a link to a file that lies elsewhere.
    pub link: bool,
}

/// What has to be known when the engine deletes files itself.
#[derive(Debug, Clone, Default)]
pub(super) struct Own {
    /// By service, the names of the folders of all its titles, in small letters; `None`: it does not say.
    pub folders: Vec<(String, Option<BTreeSet<String>>)>,
    /// Every live file of the library with the name and size of one of the title.
    pub namesakes: Vec<Id>,
    /// Folders the engine may not delete in.
    pub locked: BTreeSet<PathBuf>,
}

/// What a connected service says of the title.
#[derive(Debug, Clone)]
pub(super) struct Entry {
    pub number: i64,
    pub holding: Holding,
    /// `None`: the service does not tell what it keeps beside the files.
    pub extras: Option<Vec<ExtraRow>>,
}

#[derive(Debug, Clone)]
pub(super) struct Service {
    pub svc: ArrService,
    /// `None`: it does not have the title.
    pub entry: Option<Entry>,
    /// Its whole queue.
    pub queue: Vec<DownloadRow>,
}

/// A request for the title, of whomever.
#[derive(Debug, Clone)]
pub(super) struct Asked {
    pub id: Id,
    pub is_4k: bool,
    /// None: all of the show.
    pub seasons: Vec<u32>,
    /// The connection it was sent to, or would be.
    pub service: Option<Id>,
}

pub(super) struct Facts {
    /// The title and the others of the library with its id.
    pub titles: Vec<LibraryTitle>,
    pub rows: Vec<Row>,
    pub services: Vec<Service>,
    /// Per service the numbers of its files that surely are the ones of the library, see `place`.
    pub proven: Vec<BTreeSet<i64>>,
    pub asked: Vec<Asked>,
    /// Every live file of the library with the name and size of a file of a service.
    pub namesakes: Vec<Id>,
    /// Every live file of the library in the folders of the title.
    pub neighbours: Vec<PathBuf>,
    /// Those of them the person who asks may not see.
    pub hidden: BTreeSet<PathBuf>,
    /// What lies in the folders of the title, by folder; `None`: it can not be read, or is too much.
    pub folders: BTreeMap<PathBuf, Option<Vec<PathBuf>>>,
    /// What each file in them and each of the title is right now.
    pub marks: BTreeMap<PathBuf, disk::Mark>,
    /// Every season the library or a service knows.
    pub seasons: BTreeSet<u32>,
    /// Per service, the seasons Sonarr reads in a file by its own word, see `to_ask`; none: it clearly reads no episode. Not in here:
    /// nobody knows.
    pub reads: Vec<BTreeMap<PathBuf, BTreeSet<u32>>>,
    /// `None`: the engine does not delete anything itself.
    pub own: Option<Own>,
}

impl Facts {
    /// `disk::seasons_in`, for this title.
    pub fn seasons_in(&self, path: &Path) -> BTreeSet<u32> {
        disk::seasons_in_show(path, &self.seasons)
    }
}

/// A file no service has, with episodes of several seasons by its name: `row` in `Facts::rows`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Tied {
    pub row: usize,
    pub is_4k: bool,
    pub seasons: BTreeSet<u32>,
}

/// Where a part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Place {
    /// With the connection of this place in `Facts::services`.
    Service(usize),
    /// Files no service knows, normal (`false`) or 4K.
    Loose(bool),
}

/// A file a service deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub known: Known,
    /// The same file in the library.
    pub ids: Vec<Id>,
    pub path: PathBuf,
    pub roots: Vec<PathBuf>,
    pub uhd: Option<bool>,
    /// It is gone from the disk already; the service still has to forget it.
    pub gone: bool,
    /// The seasons of its episodes; a film: none.
    pub seasons: BTreeSet<u32>,
}

/// A download that is cancelled with a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Loading {
    /// Every row of the queue it has; cancelling one takes them all.
    pub rows: Vec<i64>,
    pub key: String,
    pub name: String,
    pub size: u64,
    pub left: u64,
    pub seasons: BTreeSet<u32>,
    /// The same download brings something for another title or an unknown one.
    pub shared: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Part {
    pub id: String,
    pub place: Place,
    pub season: Option<u32>,
    pub is_4k: bool,
    /// Into the list of the place: `Case::targets`.
    pub files: Vec<usize>,
    pub episodes: u32,
    /// Files no service knows, and what they measure.
    pub loose: Vec<usize>,
    /// Gone from the disk, but still shown by the library; nobody has to be asked.
    pub ghosts: Vec<Id>,
    pub requests: BTreeSet<Id>,
    pub stays: Vec<Stay>,
    /// Everything that can go with it.
    pub list: Vec<Listed>,
    /// The service looks for it: without a word it would load it again.
    pub watched: bool,
    pub why: Option<Said>,
}

/// The judgement.
#[derive(Debug, Clone, Default)]
pub(super) struct Case {
    pub parts: Vec<Part>,
    /// Per service the files that may go.
    pub targets: BTreeMap<usize, Vec<Target>>,
    pub loading: BTreeMap<usize, Vec<Loading>>,
    pub tied: Vec<Tied>,
}

impl Case {
    /// What goes when exactly these parts go, each file once.
    pub fn listed(&self, chosen: &BTreeSet<usize>) -> Vec<&Listed> {
        let parts = || chosen.iter().filter_map(|i| self.parts.get(*i));
        let ids: BTreeSet<&str> = parts().map(|p| p.id.as_str()).collect();
        let all = |of: &Vec<String>| of.iter().all(|id| ids.contains(id.as_str()));
        let mut had = BTreeSet::new();
        parts()
            .flat_map(|p| &p.list)
            .filter(|x| x.only_with.as_ref().is_none_or(all))
            .filter(|x| had.insert(&x.id))
            .collect()
    }

    /// Does every part of this service go?
    pub fn whole(&self, service: usize, chosen: &BTreeSet<usize>) -> bool {
        let mut all = self.parts.iter().enumerate();
        all.all(|(i, p)| p.place != Place::Service(service) || chosen.contains(&i))
    }

    pub fn seasons(&self, service: usize, chosen: &BTreeSet<usize>) -> BTreeSet<u32> {
        let of = chosen.iter().filter_map(|i| self.parts.get(*i));
        of.filter(|p| p.place == Place::Service(service))
            .filter_map(|p| p.season)
            .collect()
    }

    pub fn loose_seasons(&self, is_4k: bool, chosen: &BTreeSet<usize>) -> BTreeSet<u32> {
        let of = chosen.iter().filter_map(|i| self.parts.get(*i));
        of.filter(|p| p.place == Place::Loose(is_4k))
            .filter_map(|p| p.season)
            .collect()
    }

    pub fn tied_with(&self, is_4k: bool, season: u32) -> impl Iterator<Item = &Tied> {
        self.tied
            .iter()
            .filter(move |t| t.is_4k == is_4k && t.seasons.contains(&season))
    }

    /// The parts of these seasons at this place (no season: a film). A file of several seasons keeps every one of them open, and
    /// is counted with the first.
    pub fn parts_with(&self, place: Place, seasons: &BTreeSet<u32>) -> Vec<usize> {
        let of = |p: &Part| {
            p.place == place
                && p.season
                    .map_or(seasons.is_empty(), |n| seasons.contains(&n))
        };
        let mut l: Vec<usize> = (0..self.parts.len())
            .filter(|i| self.parts.get(*i).is_some_and(of))
            .collect();
        l.sort_by_key(|i| self.parts.get(*i).and_then(|p| p.season));
        l
    }

    /// The files no service has that go with these parts, each with the parts it is of.
    pub fn going_loose(&self, chosen: &BTreeSet<usize>) -> Vec<(usize, Vec<usize>)> {
        let mut out = Vec::new();
        for i in chosen {
            let Some(p) = self.parts.get(*i) else {
                continue;
            };
            let Place::Loose(is_4k) = p.place else {
                continue;
            };
            out.extend(p.loose.iter().map(|row| (*row, vec![*i])));
            let seasons = self.loose_seasons(is_4k, chosen);
            let first =
                |t: &&Tied| t.seasons.first().copied() == p.season && t.seasons.is_subset(&seasons);
            out.extend(
                self.tied
                    .iter()
                    .filter(|t| t.is_4k == is_4k)
                    .filter(first)
                    .map(|t| (t.row, self.parts_with(p.place, &t.seasons))),
            );
        }
        out
    }

    /// The files of the service that go with these parts: all of whose seasons were chosen.
    pub fn going(&self, service: usize, chosen: &BTreeSet<usize>) -> Vec<&Target> {
        let film = chosen
            .iter()
            .filter_map(|i| self.parts.get(*i))
            .any(|p| p.place == Place::Service(service) && p.season.is_none());
        let seasons = self.seasons(service, chosen);
        let all = self.targets.get(&service).into_iter().flatten();
        all.filter(|t| {
            if t.seasons.is_empty() {
                film
            } else {
                t.seasons.is_subset(&seasons)
            }
        })
        .collect()
    }
}

fn hash(words: &[&str]) -> String {
    let mut h = blake3::Hasher::new();
    for w in words {
        h.update(w.as_bytes()).update(&[0]);
    }
    h.finalize().to_hex().chars().take(24).collect()
}

pub(super) fn word(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Movie => "Radarr",
        RequestKind::Tv => "Sonarr",
    }
}

/// What the service looks for by itself: the film, or the seasons. What it does not say counts as looked for.
fn watched(h: &Holding, film: bool) -> BTreeSet<Option<u32>> {
    if h.watched == Some(false) {
        return BTreeSet::new();
    }
    if film {
        return BTreeSet::from([None]);
    }
    let on = |x: Option<bool>| x != Some(false);
    let seasons = h.seasons.iter().filter(|(_, w)| on(*w)).map(|(n, _)| *n);
    let episodes = h.episodes.iter().flatten().filter(|e| on(e.watched));
    // Whichever of its seasons that is.
    let named = seasons.chain(episodes.map(|e| e.season));
    named.map(|n| Some(n.unwrap_or(0))).collect()
}

/// `names`: how the names of the title and its files begin.
fn foreign(path: &Path, facts: &Facts, names: &[String]) -> Stay {
    let extra = facts.rows.iter().any(|r| r.extra && r.path == path);
    let other = facts.neighbours.iter().any(|p| p == path);
    let code = if disk::is_video(path) && is_named_like_the_film(path, facts) {
        Code::Unread
    } else if extra {
        Code::Extra
    } else if other {
        Code::OtherTitle
    } else if disk::is_video(path)
        && (disk::may_be(path, names.iter().map(String::as_str))
            || would_be_read_as(path, facts)
            || is_alone_with_the_film(path, facts))
    {
        Code::Unread
    } else {
        Code::Foreign
    };
    Stay::new(path, say(code, []))
}

/// `The.Big.Short.mkv` is no short film beside it, though its name ends like one: all of it is the title, by the library or by the
/// name of another file of it. In a folder for extras (`trailers/Film.mkv`) it says nothing.
fn is_named_like_the_film(path: &Path, f: &Facts) -> bool {
    let mut titles = f.titles.iter().map(|t| t.title.clone());
    if f.titles
        .first()
        .is_none_or(|t| t.kind != RequestKind::Movie)
        || f.neighbours.iter().any(|p| p == path)
    {
        return false;
    }
    let of_extras = path
        .ancestors()
        .skip(1)
        .take_while(|d| !f.rows.iter().any(|r| r.roots.iter().any(|x| x == d)))
        .filter_map(Path::file_name)
        .any(|n| dir_is_extras(&n.to_string_lossy()));
    let mine = disk::plain(&path.file_stem().unwrap_or_default().to_string_lossy());
    if of_extras || mine.is_empty() {
        return false;
    }
    let of_file = |r: &Row| {
        let name = r.path.file_name().unwrap_or_default().to_string_lossy();
        let context = NamingContext::new(LibraryKind::Movies);
        parse_video(&RelPath::new(name), &context).title
    };
    let mut files = f.rows.iter().filter(|r| !r.extra).map(of_file);
    titles.any(|t| disk::plain(&t) == mine) || files.any(|t| disk::plain(&t) == mine)
}

/// A video in the own folder of a film that no other title has a file in: it may be the film under another title (`Der Pate.mkv` in
/// `The Godfather (1972)`). When the library has read it as something else it is known as that.
fn is_alone_with_the_film(path: &Path, f: &Facts) -> bool {
    let is_film = |t: &LibraryTitle| t.kind == RequestKind::Movie;
    let tops = f.folders.keys().filter(|t| path.starts_with(t));
    let Some(top) = tops.min_by_key(|t| t.as_os_str().len()) else {
        return false;
    };
    let Ok(below) = path.strip_prefix(top) else {
        return false;
    };
    let read = parse_video(
        &RelPath::new(below.to_string_lossy()),
        &NamingContext::new(LibraryKind::Movies),
    );
    f.titles.first().is_some_and(is_film)
        && !f.rows.iter().any(|r| r.roots.contains(top))
        && !f.neighbours.iter().any(|p| p.starts_with(top))
        && disk::seen(below, true) == disk::Seen::Yes
        && read.extra_kind.is_none()
}

/// `Making of.mkv` and what else the library would read as an extra by its name.
fn is_read_as_extra(path: &Path, top: &Path) -> bool {
    let below = path.strip_prefix(top).unwrap_or(path).to_string_lossy();
    let context = NamingContext::new(LibraryKind::Movies);
    parse_video(&RelPath::new(below), &context)
        .extra_kind
        .is_some()
}

/// Would the next scan take this video for the title? A film goes by the name and the numbers of its folder as well, and in the
/// folder of a show an episode needs no name of the show.
fn would_be_read_as(path: &Path, f: &Facts) -> bool {
    let Some(title) = f.titles.first() else {
        return false;
    };
    let film = title.kind == RequestKind::Movie;
    let library = if film {
        LibraryKind::Movies
    } else {
        LibraryKind::Shows
    };
    let roots = || f.rows.iter().flat_map(|r| &r.roots);
    let read = |p: &Path| {
        let root = roots()
            .filter(|r| p.starts_with(r))
            .max_by_key(|r| r.as_os_str().len())?;
        let below = p.strip_prefix(root).ok()?.to_string_lossy();
        let named = parse_video(&RelPath::new(below), &NamingContext::new(library));
        named.extra_kind.is_none().then_some(named)
    };
    let Some(x) = read(path) else {
        return false;
    };
    if !film {
        return x.episode.is_some() || x.abs_ep.is_some() || x.air_date.is_some();
    }
    let own = f.rows.iter().filter(|r| !r.extra);
    own.filter_map(|r| read(&r.path)).any(|o| {
        let year = x.year.zip(o.year).is_none_or(|(a, b)| a == b);
        x.provider_ids.iter().any(|id| o.provider_ids.contains(id))
            || (year && normalize_title(&x.title) == normalize_title(&o.title))
    })
}

/// The number Radarr or Sonarr know the title by.
fn title_number(t: &LibraryTitle) -> Option<i64> {
    match t.kind {
        RequestKind::Movie => t.tmdb_id,
        RequestKind::Tv => t.tvdb_id,
    }
}

/// Why no service can delete a file it does not have.
fn unknown(f: &Facts, kind: RequestKind) -> Said {
    let word = word(kind);
    let known = f.titles.first().and_then(title_number).is_some();
    if f.services.is_empty() {
        say(Code::NoService, [("service", json!(word))])
    } else if !known {
        let source = match kind {
            RequestKind::Movie => "TMDB",
            RequestKind::Tv => "TVDB",
        };
        say(Code::TitleIdMissing, [("source", json!(source))])
    } else {
        say(Code::FilesUnknown, [("service", json!(word))])
    }
}

/// The videos Sonarr has on record, by the folder they lie in here: the name without its ending, and the seasons of the episodes.
#[derive(Default)]
struct Records(BTreeMap<PathBuf, Vec<(String, BTreeSet<u32>)>>);

impl Records {
    fn new(f: &Facts, at: usize) -> Records {
        let mut out = Records::default();
        let Some(e) = f.services.get(at).and_then(|s| s.entry.as_ref()) else {
            return out;
        };
        let folder = e.holding.folder.as_deref().unwrap_or_default();
        let files = known_files(&e.holding, e.number, RequestKind::Tv);
        for k in files.into_iter().flatten() {
            let Some(end) = tail(folder, &k.path) else {
                continue;
            };
            let seasons: BTreeSet<u32> = k.parts.iter().map(|(n, _)| *n).collect();
            for r in f.rows.iter().filter(|r| ends_with(&r.path, &end)) {
                if let Some(dir) = r.path.parent() {
                    let one = (disk::stem(&r.path), seasons.clone());
                    out.0.entry(dir.to_owned()).or_default().push(one);
                }
            }
        }
        out
    }

    /// The seasons a file is of by its name: it has the name of a video beside it and more (`<name>.de.srt`, `<name>-thumb.jpg`), Sonarr has
    /// that video on record, and the season in the name is the one of the record. Without a season in the name Sonarr can read another
    /// one than it has on record: `Season 2/Show - 01.srt` is S01E01.
    fn of(&self, path: &Path) -> Option<BTreeSet<u32>> {
        let marks = disk::seasons_in(path);
        if marks.is_empty() {
            return None;
        }
        let mine = disk::stem(path);
        let mut out: BTreeSet<u32> = BTreeSet::new();
        for (name, seasons) in self.0.get(path.parent()?)? {
            let its = mine.strip_prefix(name.as_str()).is_some_and(|rest| {
                (rest.is_empty() || rest.starts_with(['.', '-'])) && !disk::counts(rest)
            });
            if its {
                out.extend(seasons);
            }
        }
        marks.is_subset(&out).then_some(out)
    }

    /// The seasons of the videos beside it whose whole name it begins with, whatever stands behind (`<name>.2.en.srt`). Alone it says too
    /// little; together with Sonarr reading the same season it does: what it keeps with a video goes where the video goes.
    fn like(&self, path: &Path) -> BTreeSet<u32> {
        let mine = disk::stem(path);
        let near = path.parent().and_then(|d| self.0.get(d));
        let its = near.into_iter().flatten().filter(|(name, _)| {
            let rest = mine.strip_prefix(name.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
        });
        its.flat_map(|(_, seasons)| seasons.iter().copied())
            .collect()
    }
}

fn seen(path: &Path, top: &Path) -> disk::Seen {
    disk::seen(path.strip_prefix(top).unwrap_or(path), false)
}

/// Does it need Sonarr's word? Not what it never looks at, nor a folder of preview pictures, which has no name of its own to it. Every
/// extra does, videos too, but for an episode of the library (`own`). So does a companion of a video on record: Sonarr goes by the name,
/// and in `[Grp] Show - 01 (S02E01).de.srt` it reads S01E01, whatever it has the video as. Not what is listed for every season anyway
/// because of a number in it (`Desk::concerns`), but for what can be left out.
fn is_asked_for(path: &Path, top: &Path, own: &BTreeSet<&Path>) -> bool {
    let seen = seen(path, top);
    if seen == disk::Seen::Never || disk::is_trickplay(path.strip_prefix(top).unwrap_or(path)) {
        return false;
    }
    if seen == disk::Seen::Extra {
        return !own.contains(path);
    }
    !disk::is_known_video(path, false)
        && (disk::is_media(path)
            || disk::is_video(path)
            || disk::is_generic(path)
            || disk::is_litter(path)
            || disk::is_show_note(path, top)
            || !disk::seasons_in(path).is_empty()
            || !disk::has_number(path, top))
}

/// Every file Sonarr is asked about. By service, with its path as that service sees it. `again`: only those that were left out for one of
/// these seasons by its answer at the last look, and the companions of a video nobody asked about yet. What it said of the others of these
/// still counts: a delete goes through a season file by file, and a show can have a thousand of them.
pub(super) fn to_ask(f: &Facts, again: Option<&BTreeSet<u32>>) -> Vec<(usize, PathBuf, String)> {
    let film = (f.titles.first()).is_none_or(|t| t.kind == RequestKind::Movie);
    let own: BTreeSet<&Path> = (f.rows.iter().filter(|r| !r.extra))
        .map(|r| r.path.as_path())
        .collect();
    let mut out = Vec::new();
    for (at, s) in f.services.iter().enumerate().filter(|_| !film) {
        let Some(h) = s.entry.as_ref().map(|e| &e.holding) else {
            continue;
        };
        let records = Records::new(f, at);
        let folder = h.folder.as_deref().unwrap_or_default();
        let mut tops: BTreeSet<&Path> = BTreeSet::new();
        for path in h.files.iter().flatten().filter_map(|x| x.path.as_deref()) {
            let Some(end) = tail(folder, path) else {
                continue;
            };
            let below = end.len().saturating_sub(1).max(1);
            let rows = f.rows.iter().filter(|r| ends_with(&r.path, &end));
            tops.extend(rows.filter_map(|r| r.path.ancestors().nth(below)));
        }
        let left_out = |p: &PathBuf, of: &BTreeSet<u32>| {
            let read = f.reads.get(at).and_then(|l| l.get(p));
            read.is_some_and(|l| !of.is_subset(l))
        };
        let sign = if folder.contains('/') { "/" } else { "\\" };
        // The picture of another season is left out whatever it reads, so its answer has to be there each time.
        let picture = |p: &Path, top: &Path, of: &BTreeSet<u32>| {
            disk::is_season_picture(p, top).is_some_and(|n| of.iter().any(|o| *o != n))
        };
        for top in tops {
            for p in f.folders.get(top).into_iter().flatten().flatten() {
                let once_more = |of: &BTreeSet<u32>| {
                    if records.of(p).is_some() {
                        return f.reads.get(at).is_none_or(|l| !l.contains_key(p));
                    }
                    left_out(p, of) || picture(p, top, of)
                };
                if is_asked_for(p, top, &own) && again.is_none_or(once_more) {
                    let below = shown(top, p).replace('/', sign);
                    let folder = folder.trim_end_matches(['/', '\\']);
                    out.push((at, p.clone(), format!("{folder}{sign}{below}")));
                }
            }
        }
    }
    out
}

/// Is it a companion of a video this service has on record, by its name?
pub(super) fn is_companion(f: &Facts, at: usize) -> impl Fn(&Path) -> bool + use<> {
    let records = Records::new(f, at);
    move |p| records.of(p).is_some()
}

/// A file Sonarr has an episode in by its own record, as it sees it, and the season of that; one with this season in its name if there is one.
/// When it does not read that one right either, nothing it says of others counts. Only one that still lies there: between two files of a
/// delete the record is the one from before, and the first of them is gone already. In HD and 4K a file can have the same name: one of
/// the two that lies there is enough, Sonarr is only asked about the name.
pub(super) fn surely_read(f: &Facts, at: usize) -> Option<(&str, u32)> {
    let h = &f.services.get(at)?.entry.as_ref()?.holding;
    let folder = h.folder.as_deref().unwrap_or_default();
    let there: BTreeSet<&Path> = (f.folders.values().flatten().flatten())
        .map(PathBuf::as_path)
        .collect();
    let lies = |x: &&FileRow| {
        let end = x.path.as_deref().and_then(|p| tail(folder, p));
        end.is_some_and(|end| {
            let mut rows = f.rows.iter().filter(|r| ends_with(&r.path, &end));
            rows.any(|r| there.contains(r.path.as_path()))
        })
    };
    let files = || h.files.iter().flatten().filter(lies);
    let all = || files().filter_map(|x| Some((x.path.as_deref()?, x.season?)));
    let named = |(p, n): &(&str, u32)| disk::seasons_in(Path::new(name(p))).contains(n);
    all().find(named).or_else(|| all().next())
}

/// Does it read that file as one of its season? A day, or a number it does not say the season of, is enough.
pub(super) fn is_read_right(r: &Reading, season: u32, h: &Holding) -> bool {
    !r.nothing && seasons_read(r, h).is_none_or(|l| l.contains(&season))
}

/// The seasons of what Sonarr reads, none when it clearly reads no episode; `None`: it reads something, and nobody knows of which season.
pub(super) fn seasons_read(r: &Reading, h: &Holding) -> Option<BTreeSet<u32>> {
    let mut out = BTreeSet::new();
    if r.nothing {
        return Some(out);
    }
    if r.full_season || !r.episodes.is_empty() {
        out.insert(r.season?);
    }
    for n in &r.absolute {
        let all = h.episodes.iter().flatten();
        let mut of = all.filter(|e| e.absolute == Some(*n)).peekable();
        of.peek()?;
        for e in of {
            out.insert(e.season?);
        }
    }
    // A day, or anything else without a number.
    if out.is_empty() {
        return None;
    }
    if r.special {
        out.insert(0);
    }
    Some(out)
}

struct Desk<'a> {
    f: &'a Facts,
    kind: RequestKind,
    case: Case,
    /// What `Facts::folders` have in them.
    beside: BTreeMap<&'a Path, Vec<Beside<'a>>>,
    /// By service.
    records: Vec<Records>,
}

/// One file in a folder of the title, and whose it is.
struct Beside<'a> {
    path: &'a Path,
    seen: disk::Seen,
    /// A video both sides know: it never goes along with another.
    video: bool,
    /// Something else that may be the film or an episode, `disk::may_be_a_version`: like a video nobody knows.
    version: bool,
    /// A link that leads out of the folder.
    away: bool,
    /// It has the name of a video the person who asks may not see.
    secret: bool,
    /// The videos of the title it surely goes with; none when it may be of somebody else's.
    of: Vec<&'a Path>,
    /// A picture or note a media program made for a folder of the title.
    generic: bool,
    /// A video that may be another film. Not one: another version of the title in the library, a trailer or another extra.
    other_film: bool,
}

fn beside<'a>(top: &'a Path, there: &'a [PathBuf], f: &'a Facts, film: bool) -> Vec<Beside<'a>> {
    let mut rows: BTreeMap<&Path, &Row> = BTreeMap::new();
    for r in f.rows.iter().filter(|r| !r.extra) {
        rows.insert(&r.path, r);
    }
    let homes: BTreeSet<&Path> = rows
        .keys()
        .flat_map(|p| p.ancestors().skip(1))
        .filter(|d| d.starts_with(top))
        .collect();
    let mut videos: BTreeSet<&Path> = f.rows.iter().map(|r| r.path.as_path()).collect();
    videos.extend(
        there
            .iter()
            .filter(|p| disk::is_video(p))
            .map(PathBuf::as_path),
    );
    let away = |p: &Path| f.marks.get(p).is_some_and(|m| m.leads_away);
    let seen = |p: &Path| {
        let below = p.strip_prefix(top).unwrap_or(p);
        // What counts is what is in it.
        if away(p) || disk::is_trickplay(Path::new(p.file_name().unwrap_or_default())) {
            disk::seen(&below.join("x"), film)
        } else {
            disk::seen(below, film)
        }
    };
    // By the rules of the services or read as one, but never what is called like the film itself.
    let extras: BTreeSet<&Path> = (videos.iter().copied())
        .filter(|v| !rows.contains_key(v))
        .filter(|v| seen(v) == disk::Seen::Extra || f.rows.iter().any(|r| r.path == **v))
        .filter(|v| !is_named_like_the_film(v, f) && !f.neighbours.iter().any(|p| p == *v))
        .collect();
    let names: BTreeSet<_> = rows.keys().filter_map(|v| v.file_stem()).collect();
    let mut at: BTreeMap<&Path, Vec<&'a Path>> = BTreeMap::new();
    for v in videos {
        if let Some(d) = v.parent() {
            at.entry(d).or_default().push(v);
        }
    }
    let of_one = |path: &'a PathBuf| {
        // In its own folder, or below it in `Subs/<name of the video>`.
        let near = path.ancestors().skip(1).take(3).filter_map(|d| at.get(d));
        let mut of = if disk::is_trickplay(Path::new(path.file_name().unwrap_or_default())) {
            let here = path.parent().and_then(|d| at.get(d)).into_iter();
            let here = here.flatten().copied();
            here.filter(|v| disk::is_called_like(path, v)).collect()
        } else {
            disk::whose(path, near.flatten().copied())
        };
        // `Subs/2_English.srt` names nobody: it is of the film, not of its trailer.
        of.retain(|v| {
            let below = path.parent() != v.parent();
            let named = v.file_stem().is_some_and(|n| names.contains(n));
            !(below && extras.contains(v) && !named)
        });
        if disk::may_be_of_a_sequel(path, &of, there) {
            of.clear();
        }
        let secret = of
            .iter()
            .any(|v| f.hidden.contains(*v) || rows.get(v).is_some_and(|r| r.hidden));
        let own: Vec<&Row> = of.iter().filter_map(|v| rows.get(v).copied()).collect();
        // Nobody's by its name, or in part somebody else's.
        let ours = own.len() == of.len();
        Beside {
            path,
            seen: seen(path),
            away: away(path),
            secret,
            video: disk::is_known_video(path, film),
            version: disk::may_be_a_version(path, f.marks.get(path).map_or(0, |m| m.size)),
            generic: of.is_empty()
                && disk::is_generic(path)
                && disk::generic_of(path).is_some_and(|d| homes.contains(d)),
            of: if ours { of } else { Vec::new() },
            other_film: disk::is_video(path)
                && seen(path) != disk::Seen::Never
                && !rows.contains_key(path.as_path())
                && !extras.contains(path.as_path()),
        }
    };
    there.iter().map(of_one).collect()
}

/// The parts, or why the whole title can not be judged.
pub(super) fn judge(f: &Facts) -> Result<Case, Said> {
    let first = f.titles.first().ok_or_else(|| say(Code::TitleEmpty, []))?;
    let differ = |a: Option<i64>, b: Option<i64>| a.zip(b).is_some_and(|(a, b)| a != b);
    let all = || f.titles.iter();
    if all().any(|a| all().any(|b| differ(a.tmdb_id, b.tmdb_id) || differ(a.tvdb_id, b.tvdb_id))) {
        return Err(say(Code::TitleIdsClash, []));
    }
    let mut d = Desk {
        f,
        kind: first.kind,
        case: Case::default(),
        beside: BTreeMap::new(),
        records: Vec::new(),
    };
    let film = first.kind == RequestKind::Movie;
    for (top, there) in &f.folders {
        if let Some(l) = there {
            d.beside.insert(top, beside(top, l, f, film));
        }
    }
    if !film {
        d.records = (0..f.services.len())
            .map(|at| Records::new(f, at))
            .collect();
    }
    let mut used: BTreeSet<usize> = BTreeSet::new();
    for (i, s) in f.services.iter().enumerate() {
        if let Some(e) = &s.entry {
            used.extend(d.service(i, s, e)?);
        }
    }
    d.loose(&used);
    d.requests();
    d.only_watched();
    d.lists();
    d.tell_apart();
    d.stays();
    // Without the number of the title nobody could be asked whether it is looked for or being loaded.
    let nameless = title_number(first).is_none() && !f.services.is_empty();
    for p in d
        .case
        .parts
        .iter_mut()
        .filter(|p| nameless && p.why.is_none())
    {
        p.why = Some(unknown(f, first.kind));
    }
    d.case.parts.sort_by_key(|p| (p.season, p.is_4k, p.place));
    // A part with nothing in it but what stays is nothing to choose.
    let empty = |p: &Part| {
        p.season.is_some() && p.files.is_empty() && p.loose.is_empty() && p.ghosts.is_empty()
    };
    for i in 0..d.case.parts.len() {
        let p = &d.case.parts[i];
        let tied = p.stays.iter().any(|s| s.said.code == Code::OtherSeason);
        if tied && empty(p) && p.why.is_none() && !d.tied_can_go(i) {
            d.case.parts[i].why = Some(say(Code::TiedBlocked, []));
            continue;
        }
        // Its only files are counted to another season by the service: nothing of it would go.
        let own = |s: &&Stay| {
            let mut rows = f.rows.iter();
            s.version && rows.any(|r| r.path == s.path && r.season == p.season)
        };
        if let (Some(s), true, None) = (p.stays.iter().find(own), empty(p), &p.why) {
            d.case.parts[i].why = Some(Said::from(s));
        }
    }
    for p in d.case.parts.iter_mut().filter(|p| p.why.is_some()) {
        p.list.clear();
    }
    Ok(d.case)
}

impl Desk<'_> {
    fn part(&mut self, place: Place, season: Option<u32>) -> &mut Part {
        let at = self
            .case
            .parts
            .iter()
            .position(|p| p.place == place && p.season == season);
        let at = at.unwrap_or_else(|| {
            let (svc, is_4k) = match place {
                Place::Service(i) => self.f.services.get(i).map_or((String::new(), false), |s| {
                    (s.svc.id.to_string(), s.svc.is_4k)
                }),
                Place::Loose(is_4k) => (String::new(), is_4k),
            };
            let title = self.f.titles.first();
            let title = title.map_or(String::new(), |t| match (self.kind, t.tmdb_id, t.tvdb_id) {
                (RequestKind::Movie, Some(n), _) => format!("movie {n}"),
                (RequestKind::Tv, _, Some(n)) => format!("tv {n}"),
                _ => t.id.to_string(),
            });
            let season_word = season.map_or(String::new(), |n| n.to_string());
            self.case.parts.push(Part {
                id: hash(&[&title, &svc, if is_4k { "4k" } else { "hd" }, &season_word]),
                place,
                season,
                is_4k,
                files: Vec::new(),
                episodes: 0,
                loose: Vec::new(),
                ghosts: Vec::new(),
                requests: BTreeSet::new(),
                stays: Vec::new(),
                list: Vec::new(),
                watched: false,
                why: None,
            });
            self.case.parts.len() - 1
        });
        &mut self.case.parts[at]
    }

    /// The parts of a service that has the title. The answer is the rows of the library its files are.
    fn service(&mut self, at: usize, s: &Service, e: &Entry) -> Result<BTreeSet<usize>, Said> {
        let f = self.f;
        let who = &s.svc.name;
        let film = self.kind == RequestKind::Movie;
        let h = &e.holding;
        let title = f.titles.iter().find_map(|t| match self.kind {
            RequestKind::Movie => t.tmdb_id,
            RequestKind::Tv => t.tvdb_id,
        });
        if h.number != Some(e.number) || h.title.is_none() || h.title != title {
            return Err(say(Code::ServiceTitleUnclear, [("service", json!(who))]));
        }
        let unclear = || say(Code::ServiceFilesUnclear, [("service", json!(who))]);
        let files = known_files(h, e.number, self.kind).ok_or_else(unclear)?;
        let folder = h.folder.clone().ok_or_else(unclear)?;
        let mut used: BTreeSet<usize> = BTreeSet::new();
        let mut twice: BTreeSet<usize> = BTreeSet::new();
        for k in files {
            let known: BTreeSet<u32> = if film {
                BTreeSet::new()
            } else {
                k.parts.iter().map(|(n, _)| *n).collect()
            };
            // A season only the name speaks of counts as well: a file is never taken from a season nobody chose.
            let mut seasons = known.clone();
            if !film {
                seasons.extend(f.seasons_in(Path::new(name(&k.path))));
            }
            let end = tail(&folder, &k.path).ok_or_else(unclear)?;
            let fits: Vec<usize> = (0..f.rows.len())
                .filter(|i| f.rows.get(*i).is_some_and(|r| alike(r, &end, k.size)))
                .collect();
            let list: Vec<Option<u32>> = if film {
                vec![None]
            } else {
                seasons.iter().copied().map(Some).collect()
            };
            let mut why = None;
            let mut target = None;
            // What lies around a file of two seasons may be of one of them alone: the other one can still go, without this file.
            let mut locks: BTreeMap<Option<u32>, Said> = BTreeMap::new();
            match fits.as_slice() {
                [] => {
                    why = Some(say(
                        Code::FileNotInLibrary,
                        [("file", json!(name(&k.path))), ("service", json!(who))],
                    ));
                }
                [i] => {
                    if !used.insert(*i) {
                        twice.insert(*i);
                    }
                    if f.rows.get(*i).is_some_and(|r| r.hidden) {
                        why = Some(say(Code::Hidden, []));
                    } else if let Some(r) = f.rows.get(*i) {
                        why = self.fits(at, &k, r, film, &known, who);
                        if why.is_none() {
                            let lock = |n: &Option<u32>| {
                                Some((*n, self.hazard((at, &k), r, &folder, e, *n, who)?))
                            };
                            locks = list.iter().filter_map(lock).collect();
                        }
                        if let [only] = list.as_slice() {
                            why = why.or_else(|| locks.remove(only));
                        }
                        target = Some(Target {
                            ids: r.ids.clone(),
                            path: r.path.clone(),
                            roots: r.roots.clone(),
                            uhd: r.uhd,
                            gone: r.disk == OnDisk::Gone,
                            seasons: seasons.clone(),
                            known: k.clone(),
                        });
                    }
                }
                _ => {
                    used.extend(&fits);
                    why = Some(say(
                        Code::FileAmbiguous,
                        [("file", json!(name(&k.path))), ("service", json!(who))],
                    ));
                }
            }
            let place = Place::Service(at);
            let number = self.case.targets.get(&at).map_or(0, Vec::len);
            for season in &list {
                let p = self.part(place, *season);
                if p.why.is_none() {
                    p.why = why.clone().or_else(|| locks.remove(season));
                }
                if let (Some(t), None) = (&target, &why) {
                    if list.len() == 1 {
                        p.files.push(number);
                        if !film && !t.gone {
                            p.episodes += k.parts.len() as u32;
                        }
                    } else {
                        let others: Vec<u32> = seasons
                            .iter()
                            .copied()
                            .filter(|n| Some(*n) != *season)
                            .collect();
                        let said = say(Code::OtherSeason, [("seasons", json!(others))]);
                        p.stays.push(Stay::new(&t.path, said));
                    }
                }
            }
            // The library shows it in a season the service does not count it to: that season is not gone while it is there.
            for r in fits.iter().filter_map(|i| f.rows.get(*i)) {
                let Some(n) = r.season.filter(|n| !film && !seasons.contains(n)) else {
                    continue;
                };
                if r.disk == OnDisk::Gone && !r.live {
                    continue;
                }
                let said = say(
                    Code::FileSeasonDiffers,
                    [("file", json!(name(&k.path))), ("service", json!(who))],
                );
                let mut stay = if r.hidden {
                    Stay {
                        name: "…".into(),
                        ..Stay::new(&r.path, say(Code::Hidden, []))
                    }
                } else {
                    Stay::new(&r.path, said)
                };
                stay.version = true;
                self.part(place, Some(n)).stays.push(stay);
            }
            if let (Some(t), None) = (target, why) {
                self.case.targets.entry(at).or_default().push(t);
            }
        }
        if !twice.is_empty() {
            return Err(unclear());
        }
        self.downloads(at, s, e);
        for season in watched(h, film) {
            self.part(Place::Service(at), season).watched = true;
        }
        Ok(used)
    }

    /// Where the only files are ones nobody can delete here, it would mean nothing that the service stops looking.
    fn only_watched(&mut self) {
        let of = |p: &Part| matches!(p.place, Place::Service(_));
        let bare = |p: &Part| {
            p.files.is_empty() && p.ghosts.is_empty() && p.stays.is_empty() && p.requests.is_empty()
        };
        for i in 0..self.case.parts.len() {
            let p = &self.case.parts[i];
            let near = |q: &&Part| q.season == p.season;
            let held = |q: &Part| of(q) && !bare(q);
            let Place::Service(at) = p.place else {
                continue;
            };
            let l = self.case.loading.get(&at).into_iter().flatten();
            let mut loads = l.filter(|l| p.season.is_none_or(|n| l.seasons.contains(&n)));
            if !p.watched || loads.next().is_some() || self.case.parts.iter().filter(near).any(held)
            {
                continue;
            }
            let mut near = self.case.parts.iter().filter(near);
            let why = near.find_map(|q| q.why.as_ref().filter(|_| !of(q)));
            if let (Some(why), None) = (why.cloned(), &p.why) {
                self.case.parts[i].why = Some(why);
            }
        }
    }

    /// Is there a reason to leave this file alone? `r` is the only one of the library with its folder, name and size.
    fn fits(
        &self,
        at: usize,
        k: &Known,
        r: &Row,
        film: bool,
        seasons: &BTreeSet<u32>,
        who: &str,
    ) -> Option<Said> {
        let f = self.f;
        let file = name(&k.path);
        let of_file = |code| Some(say(code, [("file", json!(file))]));
        let of_both = |code| Some(say(code, [("file", json!(file)), ("service", json!(who))]));
        if r.link {
            return of_file(Code::FileLink);
        }
        match r.disk {
            OnDisk::Away => return of_file(Code::FileNotSeen),
            OnDisk::Here(size) if size != k.size => return of_file(Code::FileChanged),
            OnDisk::Here(_) if !r.live => return of_file(Code::FileHidden),
            OnDisk::Here(_) | OnDisk::Gone => {}
        }
        if !f.proven.get(at).is_some_and(|l| l.contains(&k.file)) {
            let there = place::folder_of(&k.path);
            let here = r.path.parent().unwrap_or(&r.path).to_string_lossy();
            return Some(say(
                Code::FilePlaceUnclear,
                [
                    ("file", json!(file)),
                    ("service", json!(who)),
                    ("there", json!(there)),
                    ("here", json!(here)),
                ],
            ));
        }
        if !film && !r.season.is_some_and(|n| seasons.contains(&n)) {
            return of_both(Code::FileSeasonDiffers);
        }
        for (i, other) in f.services.iter().enumerate() {
            let Some(o) = other.entry.as_ref().filter(|_| i != at) else {
                continue;
            };
            let same = |x: &FileRow| match (x.path.as_deref(), x.size) {
                (Some(p), Some(size)) => same_file((&k.path, k.size), (p, size)),
                _ => true,
            };
            if o.holding.files.iter().flatten().any(same) {
                return Some(say(
                    Code::FileTwoServices,
                    [("file", json!(file)), ("service", json!(other.svc.name))],
                ));
            }
        }
        let ours = |id: &Id| f.rows.iter().any(|x| x.ids.contains(id));
        let size = k.size;
        let same_name = |p: &PathBuf| p.file_name().is_some_and(|n| n == file);
        // A copy under another title: it might be the one the service means.
        if f.namesakes.iter().any(|id| !ours(id))
            && f.rows.iter().any(|x| x.size == size && same_name(&x.path))
        {
            return of_file(Code::FileTwoTitles);
        }
        None
    }

    /// Does the path name something the person who asks may not see?
    fn secret(&self, p: &Path) -> bool {
        self.f.hidden.contains(p) || self.f.rows.iter().any(|r| r.hidden && r.path == p)
    }

    /// Radarr and Sonarr delete what they keep with a file together with it. With every look into the folder that is all that is no
    /// video to them, whatever the setting for extra files says, and nobody knows when they look next. What they can take is in the
    /// list of the part (`goes`). Here is what no list can say: what is behind a link, what can not be read, and another film, which
    /// they do not know as a video. Then nothing goes. `season`: the one it is asked for; a film: none.
    fn hazard(
        &self,
        (at, k): (usize, &Known),
        r: &Row,
        folder: &str,
        e: &Entry,
        season: Option<u32>,
        who: &str,
    ) -> Option<Said> {
        let (code, p) = self.danger((at, k), r, folder, e, season)?;
        if self.secret(&p) {
            return Some(say(Code::Hidden, []));
        }
        let beside = p.file_name().unwrap_or_default().to_string_lossy();
        Some(say(
            code,
            [("file", json!(beside)), ("service", json!(who))],
        ))
    }

    fn danger(
        &self,
        (at, k): (usize, &Known),
        r: &Row,
        folder: &str,
        e: &Entry,
        season: Option<u32>,
    ) -> Option<(Code, PathBuf)> {
        let film = self.kind == RequestKind::Movie;
        let Some(top) = top_of(folder, k, &r.path) else {
            return Some((Code::FolderUnclear, r.path.clone()));
        };
        let unclear = || Some((Code::FolderUnclear, top.to_owned()));
        // In the folder of the library itself lie the ones of all others, and those were not read.
        if r.roots.iter().any(|x| x == top) {
            return unclear();
        }
        let Some(there) = self.beside.get(top) else {
            return unclear();
        };
        let locks = |p: &Path| Some((Code::FileBesideUnsafe, p.to_owned()));
        for x in e.extras.iter().flatten().filter(|x| is_kept_with(x, k)) {
            let Some(path) = x.path.as_deref() else {
                return unclear();
            };
            let below = path.replace('\\', "/");
            let path = top.join(&below);
            let odd = path.components().any(|c| c.as_os_str() == "..");
            if odd || !path.starts_with(top) {
                return locks(&path);
            }
            if disk::is_trickplay(Path::new(&below)) {
                continue;
            }
            let name = disk::alike(&below);
            let found: Vec<&Beside<'_>> =
                there.iter().filter(|x| below_of(x, top) == name).collect();
            let another =
                |x: &&&Beside<'_>| x.path != r.path && (x.version || disk::is_video(x.path));
            if let Some(x) = found.iter().find(another) {
                return locks(x.path);
            }
            // It is gone already, or the disk writes its name in a way nobody can compare. What the services see is listed.
            let like = |x: &Beside<'_>| {
                x.seen != disk::Seen::Yes && x.path.extension() == path.extension()
            };
            if found.is_empty() && there.iter().any(like) {
                return locks(&path);
            }
        }
        let strange = |x: &&Beside<'_>| {
            let film_of_its_own = x.version || (disk::is_video(x.path) && !x.video);
            if x.path == r.path || !(x.away || film_of_its_own) {
                return false;
            }
            match x.seen {
                disk::Seen::Never => return false,
                disk::Seen::Extra if !film || e.extras.is_some() => return false,
                _ => {}
            }
            x.away
                || season.is_none_or(|n| {
                    self.concerns(x, n, &r.path, top) || self.is_read_as(x.path, n, top, at)
                })
        };
        locks(there.iter().find(strange)?.path)
    }

    /// Fills in what can go with every part. A part with something in it the person may not see does not go.
    fn lists(&mut self) {
        for i in 0..self.case.parts.len() {
            let Some(p) = self.case.parts.get(i).filter(|p| p.why.is_none()) else {
                continue;
            };
            let list = self.list_of(p);
            let p = &mut self.case.parts[i];
            // A tick is not enough for something that may be an episode or a film: only a marked extra or trailer can have one.
            let film = |x: &&Listed| {
                let mark = self.f.marks.get(&x.file);
                let size = mark.filter(|m| !m.folder).map_or(0, |m| m.size);
                x.needs_tick
                    && !(x.extra || x.trailer)
                    && (disk::is_video(&x.file) || disk::may_be_a_version(&x.file, size))
            };
            let strange = list.iter().flatten().find(film);
            if let (Some(_), Some(x), Place::Service(at)) = (p.season, strange, p.place) {
                let who = self.f.services.get(at).map(|s| s.svc.name.as_str());
                let file = x.file.file_name().unwrap_or_default().to_string_lossy();
                let values = [("file", json!(file)), ("service", json!(who))];
                p.why = Some(say(Code::FileBesideUnsafe, values));
                continue;
            }
            match list {
                Some(l) => p.list = l,
                None => p.why = Some(say(Code::Hidden, [])),
            }
        }
    }

    /// The same name in two folders (HD and 4K) is no name for two files, and so it is when only one of them can go.
    fn tell_apart(&mut self) {
        let all = self.case.parts.iter().flat_map(|p| &p.list);
        let there: Vec<(&Path, String)> = (self.beside.iter())
            .flat_map(|(top, l)| {
                let l = l.iter().filter(|x| !x.secret);
                l.map(|x| (x.path, shown(top, x.path)))
            })
            .collect();
        let names = apart(
            all.map(|x| (x.file.as_path(), x.path.as_str()))
                .chain(there.iter().map(|(file, name)| (*file, name.as_str()))),
        );
        for p in &mut self.case.parts {
            for x in &mut p.list {
                if let Some(name) = names.get(&x.file) {
                    x.path.clone_from(name);
                }
            }
            p.list.sort_by(|a, b| a.path.cmp(&b.path));
        }
    }

    /// Everything that can go with this part: its videos, and whatever else in the folder the service can take along. `None`: the
    /// person may not see something of it.
    fn list_of(&self, p: &Part) -> Option<Vec<Listed>> {
        let mut out: BTreeMap<&Path, Listed> = BTreeMap::new();
        let Place::Service(at) = p.place else {
            // The engine takes nothing but the videos.
            let tied = self.case.tied.iter().filter(|t| {
                Place::Loose(t.is_4k) == p.place && p.season.is_some_and(|n| t.seasons.contains(&n))
            });
            let alone = p.loose.iter().map(|row| (*row, None));
            for (row, only) in
                alone.chain(tied.map(|t| (t.row, Some(self.all_of(p.place, &t.seasons)))))
            {
                let r = self.f.rows.get(row)?;
                out.insert(&r.path, self.listed(home_of(r), &r.path, false, only));
            }
            return Some(sorted(out));
        };
        let e = self.f.services.get(at).and_then(|s| s.entry.as_ref());
        let (Some(e), Some(all)) = (e, self.case.targets.get(&at)) else {
            return Some(Vec::new());
        };
        let folder = e.holding.folder.as_deref().unwrap_or_default();
        let of = |t: &&Target| p.season.is_none_or(|n| t.seasons.contains(&n));
        let mine: Vec<(&Target, &Path)> = (all.iter().filter(of))
            .filter_map(|t| Some((t, top_of(folder, &t.known, &t.path)?)))
            .collect();
        for (t, top) in mine.iter().filter(|(t, _)| !t.gone) {
            let only = (t.seasons.len() > 1).then(|| self.all_of(p.place, &t.seasons));
            out.insert(&t.path, self.listed(top, &t.path, false, only));
        }
        let kept: BTreeSet<String> = (e.extras.iter().flatten())
            .filter(|x| mine.iter().any(|(t, _)| is_kept_with(x, &t.known)))
            .filter_map(|x| Some(disk::alike(&x.path.as_deref()?.replace('\\', "/"))))
            .collect();
        let named = |x: &Beside<'_>, top: &Path| {
            let name = below_of(x, top);
            let inside = format!("{name}/");
            kept.iter().any(|k| *k == name || k.starts_with(&inside))
        };
        // The look into the folder leaves extras out (`DiskScanService.FilterPaths`), and forgets those kept before
        // (`ImportExistingExtraFilesBase.Clean`). Radarr says itself what it keeps. Sonarr does not: the name of a folder alone leaves
        // nothing out (`extra_goes`).
        let blind = |x: &Beside<'_>| match x.seen {
            disk::Seen::Never => true,
            disk::Seen::Extra => p.season.is_none() && e.extras.is_some(),
            disk::Seen::Yes => false,
        };
        let own = |x: &Path| self.f.rows.iter().any(|r| !r.extra && r.path == x);
        // An episode can lie in such a folder by mistake: one the service has on record in this very look is no extra.
        let held = |x: &Path| {
            let is = |r: &FileRow| {
                let end = r.path.as_deref().and_then(|p| tail(folder, p));
                end.is_none_or(|end| ends_with(x, &end))
            };
            let files = e.holding.files.as_ref();
            files.is_none_or(|l| l.iter().any(is))
        };
        let tops: BTreeSet<&Path> = mine.iter().map(|(_, top)| *top).collect();
        for top in tops {
            for x in self.beside.get(top).into_iter().flatten() {
                // A video is a file of its own: it locks, or stays, or has a part of its own. But for the extras of a show.
                let extra = x.seen == disk::Seen::Extra;
                let below = x.path.strip_prefix(top).unwrap_or(x.path);
                let marked =
                    extra && disk::is_in_extras(below, p.season.is_none()) && !held(x.path);
                // A video only its name calls a trailer: beside the episodes that go it stands in `stays`. Elsewhere it is left out only
                // when Sonarr clearly reads no episode in it; else it has to be ticked.
                let on_record = held(x.path);
                let trailer = extra && p.season.is_some() && x.video && !marked && !on_record;
                if trailer && !own(x.path) && !out.contains_key(x.path) {
                    let mut files = p.files.iter().filter_map(|i| all.get(*i));
                    let beside = files.any(|t| t.path.parent() == x.path.parent());
                    let read = self.f.reads.get(at).and_then(|l| l.get(x.path));
                    let nothing = p.season != Some(0) && read.is_some_and(BTreeSet::is_empty);
                    if beside || nothing {
                        continue;
                    }
                    if x.secret || self.secret(x.path) {
                        return None;
                    }
                    let mut one = self.listed(top, x.path, true, None);
                    one.trailer = true;
                    out.insert(x.path, one);
                    continue;
                }
                let of_show = extra && p.season.is_some() && (marked || on_record || !x.video);
                let video = disk::is_video(x.path) && !of_show;
                let again = out.contains_key(x.path) || (extra && own(x.path));
                if video || again || (blind(x) && !named(x, top)) {
                    continue;
                }
                let Some((tick, only)) = self.goes(x, p, top, &mine) else {
                    continue;
                };
                if x.secret || self.secret(x.path) {
                    return None;
                }
                let mut one = self.listed(top, x.path, tick, only);
                one.extra = marked;
                out.insert(x.path, one);
            }
        }
        Some(sorted(out))
    }

    /// Can it go with this part? Then whether the person has to tick it, and which parts all have to go for that. `mine`: the videos of the
    /// part. In doubt it can, and has to be ticked. What the names say only adds: of another season alone it is by Sonarr's record of the
    /// video it belongs to, never by what Sonarr reads in the name. What it clearly reads nothing in is left out if it `can_be_left_out`.
    fn goes(
        &self,
        x: &Beside<'_>,
        p: &Part,
        top: &Path,
        mine: &[(&Target, &Path)],
    ) -> Option<(bool, Option<Vec<String>>)> {
        let by_name = self.goes_by_name(x, p, top, mine);
        let (Some(season), Place::Service(at)) = (p.season, p.place) else {
            return by_name;
        };
        if x.seen == disk::Seen::Extra {
            let goes = self.extra_goes(x, season, top, at, mine);
            return goes.then(|| (!self.is_free(x.path, top), None));
        }
        let read = self.f.reads.get(at).and_then(|l| l.get(x.path));
        // The picture of another season stays, whatever Sonarr reads in its name, as long as it answers for this very file.
        let picture = disk::is_season_picture(x.path, top).filter(|n| season != 0 && *n != season);
        if picture.is_some() && read.is_some() {
            return None;
        }
        let nothing =
            || self.can_be_left_out(x.path, season, top) && read.is_some_and(BTreeSet::is_empty);
        let may = match by_name {
            // The picture of a season stays with Sonarr even in the folder of that season.
            Some((tick, _)) if (tick || disk::is_kept_for_show(x.path, top)) && nothing() => None,
            Some(may) => Some(may),
            None => self
                .is_read_as(x.path, season, top, at)
                .then_some((true, None)),
        };
        may.map(|(tick, only)| (tick && !self.is_free(x.path, top), only))
    }

    /// The exceptions of the ticks, named all the same: the notes of media programs on a season or the show, and litter of the system.
    fn is_free(&self, path: &Path, top: &Path) -> bool {
        let small = || self.f.marks.get(path).is_some_and(disk::is_small_file);
        disk::is_litter(path)
            || self.is_season_info(path, top)
            || (disk::is_show_note(path, top) && small())
    }

    /// An extra of a show: Sonarr's look into the folder leaves it out, but only its clear answer about this very file does so here.
    /// Where the extras lie with the season that goes, a video or something unknown is always in the list, and a subtitle or note
    /// it reads nothing in.
    fn extra_goes(
        &self,
        x: &Beside<'_>,
        season: u32,
        top: &Path,
        at: usize,
        mine: &[(&Target, &Path)],
    ) -> bool {
        let Some(read) = self.f.reads.get(at).and_then(|l| l.get(x.path)) else {
            return true;
        };
        // The notes on the show are not in their place here.
        if season == 0 || read.contains(&season) || disk::is_show_note(x.path, top) {
            return true;
        }
        let of_season = |d: &Path| {
            let name = d.file_name().unwrap_or_default().to_string_lossy();
            disk::seasons_loading(&name).contains(&season)
        };
        let mut above = x.path.ancestors().skip(1).take_while(|d| *d != top);
        let with = |(t, _): &(&Target, &Path)| {
            let home = t.path.parent().filter(|d| *d != top);
            x.of.contains(&t.path.as_path()) || home.is_some_and(|d| x.path.starts_with(d))
        };
        let near = disk::seasons_in(x.path).contains(&season)
            || above.any(of_season)
            || mine.iter().any(with);
        let unknown = disk::is_video(x.path)
            || (disk::kind(x.path) == disk::FileKind::Other && !disk::is_media(x.path));
        near && (unknown || (read.is_empty() && !self.can_be_left_out(x.path, season, top)))
    }

    /// Is Sonarr's clear "nothing" enough for this file? For pictures, music, litter of the system, the notes on the show in their place
    /// and the `season.nfo` of another season, and never for the specials: it finds one by its title, which it does not say here.
    fn can_be_left_out(&self, path: &Path, season: u32, top: &Path) -> bool {
        let of_another =
            || self.is_season_info(path, top) && disk::season_of_dir(path) != Some(season);
        season != 0
            && (disk::is_media(path)
                || disk::is_litter(path)
                || (disk::is_note_in_place(path, top) && self.is_free(path, top))
                || of_another())
    }

    /// Is it, or may it be, of this season by the word of Sonarr? In doubt it is.
    fn is_read_as(&self, path: &Path, season: u32, top: &Path, at: usize) -> bool {
        if seen(path, top) == disk::Seen::Never {
            return false;
        }
        let read = self.f.reads.get(at).and_then(|l| l.get(path));
        if let Some(l) = self.records.get(at).and_then(|r| r.of(path)) {
            // With another season it goes only when Sonarr reads that one in the name, or does not say what it reads.
            let below = path.strip_prefix(top).unwrap_or(path);
            return l.contains(&season)
                || !disk::is_trickplay(below)
                    && read.is_none_or(|l| {
                        l.contains(&season)
                            || l.is_empty() && !self.can_be_left_out(path, season, top)
                    });
        }
        match read {
            None => true,
            Some(l) if l.is_empty() => !self.can_be_left_out(path, season, top),
            // That it reads another season in the name is no proof: it deletes by its own records, and does not tell them. A subtitle it once
            // took for an episode stays with that file when the episode gets another number. Only what is called like a video it has on
            // record there is surely of that one.
            Some(l) => {
                let like = (self.records.get(at)).map_or_else(BTreeSet::new, |r| r.like(path));
                like.is_empty() || like.contains(&season) || !like.is_subset(l)
            }
        }
    }

    fn is_season_info(&self, path: &Path, top: &Path) -> bool {
        let mark = self.f.marks.get(path);
        self.kind == RequestKind::Tv && mark.is_some_and(|m| disk::is_season_info(path, top, m))
    }

    fn goes_by_name(
        &self,
        x: &Beside<'_>,
        p: &Part,
        top: &Path,
        mine: &[(&Target, &Path)],
    ) -> Option<(bool, Option<Vec<String>>)> {
        let Some(season) = p.season else {
            return Some((!self.is_surely_of(x, None, top, mine), None));
        };
        // Sonarr keeps it with the file of the first episode it reads in the name. When that is the very file it is called like, it
        // goes with that one and never with another.
        let both = |t: &&Target| t.seasons.len() > 1 && x.of.contains(&t.path.as_path());
        let Place::Service(at) = p.place else {
            return None;
        };
        let mut double = self
            .case
            .targets
            .get(&at)
            .into_iter()
            .flatten()
            .filter(both);
        if let Some(t) = double.next() {
            let first = disk::first_episode(x.path);
            if x.of.len() == 1 && first.is_some_and(|n| t.known.parts.contains(&n)) {
                let its = t.seasons.contains(&season);
                return its.then(|| (false, Some(self.all_of(p.place, &t.seasons))));
            }
            if t.seasons.contains(&season) || double.any(|t| t.seasons.contains(&season)) {
                return Some((true, None));
            }
        }
        let made = x.generic || disk::is_litter(x.path);
        if made && season != 0 {
            let named = made_for(x.path);
            // `season02-poster.jpg`, and what is of the whole show: Sonarr finds no episode in it.
            let of_show =
                x.path.parent() == Some(top) && named.is_empty() && !disk::is_numbered(top);
            if of_show || !(named.is_empty() || named.contains(&season)) {
                return None;
            }
        }
        let near = |(t, _): &(&Target, &Path)| self.concerns(x, season, &t.path, top);
        mine.iter()
            .any(near)
            .then(|| (!self.is_surely_of(x, Some(season), top, mine), None))
    }

    /// Is it surely nothing else than a companion of videos of this part alone, or a picture or note a media program made for a folder with
    /// nothing else in it?
    fn is_surely_of(
        &self,
        x: &Beside<'_>,
        season: Option<u32>,
        top: &Path,
        mine: &[(&Target, &Path)],
    ) -> bool {
        if disk::is_litter(x.path) {
            return true;
        }
        let alone = |v: &Path| mine.iter().any(|(t, _)| t.seasons.len() < 2 && t.path == v);
        if !x.of.is_empty() {
            return x.of.iter().all(|v| alone(v));
        }
        if !x.generic {
            return false;
        }
        let named = made_for(x.path);
        // `season02-poster.jpg` lies with the show or with its season; anywhere else it is somebody's own.
        let placed = |(t, _): &(&Target, &Path)| t.path.parent() == x.path.parent();
        if !named.is_empty() && x.path.parent() != Some(top) && !mine.iter().any(placed) {
            return false;
        }
        let home = disk::generic_of(x.path)
            .filter(|_| season.is_some())
            .unwrap_or(top);
        let of_season = !named.is_empty();
        if of_season && !(named.len() == 1 && season.is_some_and(|n| named.contains(&n))) {
            return false;
        }
        let of = |r: &&Row| {
            !r.extra
                && if of_season {
                    r.season == season && r.path.starts_with(top)
                } else {
                    r.path.starts_with(home)
                }
        };
        let mut there = self.beside.get(top).into_iter().flatten();
        self.f.rows.iter().filter(of).all(|r| alone(&r.path))
            && !there.any(|v| v.other_film && v.path.starts_with(home))
    }

    /// The ids of the parts of these seasons.
    fn all_of(&self, place: Place, seasons: &BTreeSet<u32>) -> Vec<String> {
        let of = self.case.parts_with(place, seasons).into_iter();
        of.filter_map(|i| Some(self.case.parts.get(i)?.id.clone()))
            .collect()
    }

    /// `top`: what its path is shown from.
    fn listed(&self, top: &Path, path: &Path, tick: bool, only: Option<Vec<String>>) -> Listed {
        let mark = self.f.marks.get(path);
        // What is in a folder of preview pictures is made again and again: it is always the same one.
        let one = mark.filter(|m| !m.folder);
        let mut h = blake3::Hasher::new();
        h.update(path.as_os_str().as_encoded_bytes()).update(&[0]);
        h.update(format!("{:?}", one.map(|m| (m.size, m.modified, m.changed))).as_bytes());
        h.update(format!("{:?}", mark.map(|m| m.folder)).as_bytes());
        Listed {
            id: h.finalize().to_hex().chars().take(24).collect(),
            path: shown(top, path),
            kind: if self.is_season_info(path, top) {
                disk::FileKind::SeasonInfo
            } else {
                disk::kind(path)
            },
            needs_tick: tick,
            bytes: one.map(|m| m.size),
            count: one.map(|_| 1),
            only_with: only,
            extra: false,
            trailer: false,
            file: path.to_owned(),
        }
    }

    /// May Sonarr take it for something of the episode in `file`, by its names? `true` puts it into the list; `false` is no proof of
    /// anything, then `is_read_as` decides. `Season 2/Show - 01.srt` and `Season 2/Part One.srt` are S01E01 to it, whatever the folder says.
    fn concerns(&self, x: &Beside<'_>, season: u32, file: &Path, top: &Path) -> bool {
        let p = x.path;
        let marks = disk::seasons_in(p);
        let tiles = self.f.marks.get(p).and_then(|m| m.tiles);
        if tiles == Some(season) {
            return true;
        }
        if !marks.is_empty() {
            return marks.contains(&season) || (season == 0 && disk::is_episode_zero(p));
        }
        let of_season = |d: &Path| {
            let name = d.file_name().unwrap_or_default().to_string_lossy();
            disk::seasons_loading(&name).contains(&season)
        };
        let mut above = p.ancestors().skip(1).take_while(|d| *d != top);
        let near = p
            .parent()
            .zip(file.parent())
            .is_none_or(|(a, b)| a.starts_with(b) || b.starts_with(a));
        // It finds a special by the title alone, wherever the file lies.
        season == 0 || near || above.any(of_season) || disk::has_number(p, top)
    }

    fn downloads(&mut self, at: usize, s: &Service, e: &Entry) {
        let film = self.kind == RequestKind::Movie;
        let mut by: BTreeMap<String, Loading> = BTreeMap::new();
        for q in s.queue.iter().filter(|q| q.owner == Some(e.number)) {
            let key = q
                .download
                .clone()
                .unwrap_or_else(|| format!("row {}", q.id));
            let l = by.entry(key.clone()).or_insert(Loading {
                rows: Vec::new(),
                name: q.name.clone(),
                size: 0,
                left: 0,
                seasons: BTreeSet::new(),
                shared: q.download.is_some()
                    && s.queue
                        .iter()
                        .any(|o| o.download == q.download && o.owner != q.owner),
                key,
            });
            l.rows.push(q.id);
            // Every row of a season pack names the size of the whole.
            l.size = l.size.max(q.size);
            l.left = l.left.max(q.left);
            if !film {
                l.seasons.extend(disk::seasons_loading(&q.name));
            }
            match q.season {
                Some(n) if !film => drop(l.seasons.insert(n)),
                // It does not say for what: not to be taken for anything smaller than the whole.
                None if !film => l.shared = true,
                _ => {}
            }
        }
        for l in by.values() {
            let of: Vec<Option<u32>> = if film {
                vec![None]
            } else if l.seasons.is_empty() {
                // Whatever it brings may be of any of them.
                let mine = self
                    .case
                    .parts
                    .iter()
                    .filter(|p| p.place == Place::Service(at));
                mine.map(|p| p.season).collect()
            } else {
                l.seasons.iter().copied().map(Some).collect()
            };
            for season in of {
                let p = self.part(Place::Service(at), season);
                if l.shared && p.why.is_none() {
                    p.why = Some(say(Code::DownloadShared, [("name", json!(l.name))]));
                }
            }
        }
        if !by.is_empty() {
            self.case.loading.insert(at, by.into_values().collect());
        }
    }

    /// Files of the title that belong to no service.
    fn loose(&mut self, used: &BTreeSet<usize>) {
        let f = self.f;
        let film = self.kind == RequestKind::Movie;
        for (i, r) in f.rows.iter().enumerate() {
            // The library calls it missing, but it is there: it would come back with the next scan.
            let back = !r.live && matches!(r.disk, OnDisk::Here(_));
            if used.contains(&i) || r.extra || !(r.live || back) {
                continue;
            }
            if r.hidden && r.disk == OnDisk::Gone {
                continue;
            }
            let season = if film {
                None
            } else {
                Some(r.season.unwrap_or(0))
            };
            let is_4k = r.uhd == Some(true);
            if r.disk == OnDisk::Gone {
                let mut near = self.case.parts.iter().filter(|p| p.season == season);
                let place = near.clone().find(|p| p.is_4k == is_4k).or(near.next());
                let place = place.map_or(Place::Loose(is_4k), |p| p.place);
                self.part(place, season).ghosts.extend(&r.ids);
                continue;
            }
            if r.hidden {
                let p = self.part(Place::Loose(is_4k), season);
                p.why = Some(say(Code::Hidden, []));
                continue;
            }
            if back {
                let file = r.path.file_name().unwrap_or_default().to_string_lossy();
                let p = self.part(Place::Loose(is_4k), season);
                p.loose.push(i);
                p.episodes += r.episodes;
                p.why = Some(say(Code::FileHidden, [("file", json!(file))]));
                continue;
            }
            let why = self.nobody();
            let mine = why.is_none();
            let why = why.or_else(|| self.own(r));
            let seasons = self.f.seasons_in(&r.path);
            if mine
                && !film
                && (seasons.len() > 1 || seasons.first().is_some_and(|n| Some(*n) != season))
            {
                let mut seasons = seasons;
                seasons.extend(season);
                for n in &seasons {
                    let others: Vec<u32> = seasons.iter().copied().filter(|o| o != n).collect();
                    let p = self.part(Place::Loose(is_4k), Some(*n));
                    p.stays.push(Stay::new(
                        &r.path,
                        say(Code::OtherSeason, [("seasons", json!(others))]),
                    ));
                    if p.why.is_none() {
                        p.why.clone_from(&why);
                    }
                }
                self.case.tied.push(Tied {
                    row: i,
                    is_4k,
                    seasons,
                });
                continue;
            }
            let p = self.part(Place::Loose(is_4k), season);
            p.loose.push(i);
            p.episodes += r.episodes;
            let why = if r.disk == OnDisk::Away {
                let file = r.path.file_name().unwrap_or_default().to_string_lossy();
                Some(say(Code::FileNotSeen, [("file", json!(file))]))
            } else {
                why
            };
            if p.why.is_none() {
                p.why = why;
            }
        }
    }

    /// Why the engine does not delete files no service has. `None`: no service has the title, and the engine may.
    fn nobody(&self) -> Option<Said> {
        let services = &self.f.services;
        let known = self.f.titles.first().and_then(title_number).is_some();
        let free = services.is_empty() || (known && services.iter().all(|s| s.entry.is_none()));
        if self.f.own.is_some() && free {
            return None;
        }
        Some(unknown(self.f, self.kind))
    }

    /// Is there a reason for the engine to leave this file alone?
    fn own(&self, r: &Row) -> Option<Said> {
        let f = self.f;
        let own = f.own.as_ref()?;
        let file = r.path.file_name().unwrap_or_default().to_string_lossy();
        let of_file = |code| Some(say(code, [("file", json!(file))]));
        match r.disk {
            OnDisk::Here(size) if size == r.size => {}
            OnDisk::Here(_) => return of_file(Code::FileChanged),
            _ => return of_file(Code::FileNotSeen),
        }
        if r.link {
            return of_file(Code::FileLink);
        }
        if self.kind == RequestKind::Tv && r.season.is_none() {
            return of_file(Code::FileSeasonUnknown);
        }
        // The service has the folder under another title: one of the two is wrong about whose file it is.
        for (who, folders) in &own.folders {
            let Some(folders) = folders else {
                return Some(say(Code::ServiceFoldersUnclear, [("service", json!(who))]));
            };
            let above = r
                .path
                .ancestors()
                .skip(1)
                .take_while(|d| !r.roots.iter().any(|x| x == d));
            for d in above {
                let word = d.file_name().unwrap_or_default().to_string_lossy();
                if folders.contains(&word.to_lowercase()) {
                    return Some(say(
                        Code::FolderOtherTitle,
                        [("file", json!(word)), ("service", json!(who))],
                    ));
                }
            }
        }
        let mine = |id: &Id| f.rows.iter().any(|x| x.ids.contains(id));
        if own.namesakes.iter().any(|id| !mine(id)) {
            return of_file(Code::FileTwoTitles);
        }
        if r.path.parent().is_none_or(|d| own.locked.contains(d)) {
            return of_file(Code::FolderReadOnly);
        }
        None
    }

    fn requests(&mut self) {
        let f = self.f;
        for a in &f.asked {
            let at = f.services.iter().position(|s| Some(s.svc.id) == a.service);
            let has = at.is_some_and(|i| f.services.get(i).is_some_and(|s| s.entry.is_some()));
            let seasons: Vec<Option<u32>> = if self.kind == RequestKind::Movie {
                vec![None]
            } else if a.seasons.is_empty() {
                // For all of the show: with whatever goes last.
                let is_4k = a.is_4k;
                let l = self.case.parts.iter().filter(|p| p.is_4k == is_4k);
                l.map(|p| p.season).collect()
            } else {
                a.seasons.iter().copied().map(Some).collect()
            };
            for season in seasons {
                let loose = Place::Loose(a.is_4k);
                let files = |p: &Part| p.place == loose && p.season == season;
                let place = match at {
                    Some(i) if has || !self.case.parts.iter().any(files) => Place::Service(i),
                    _ => loose,
                };
                self.part(place, season).requests.insert(a.id);
            }
        }
    }

    /// Names what lies beside the files that go and is not the title's.
    fn stays(&mut self) {
        let f = self.f;
        let own: BTreeSet<&Path> = f
            .rows
            .iter()
            .filter(|r| !r.extra)
            .map(|r| r.path.as_path())
            .collect();
        for i in 0..self.case.parts.len() {
            let p = &self.case.parts[i];
            let mut paths: Vec<&Path> = p
                .loose
                .iter()
                .filter_map(|i| Some(f.rows.get(*i)?.path.as_path()))
                .collect();
            if let Place::Service(at) = p.place
                && let Some(l) = self.case.targets.get(&at)
            {
                paths.extend(
                    p.files
                        .iter()
                        .filter_map(|i| Some(l.get(*i)?.path.as_path())),
                );
            }
            let mut names: Vec<String> = f.titles.iter().map(|t| t.title.clone()).collect();
            names.extend(
                paths
                    .iter()
                    .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned())),
            );
            // Every folder of the title, but never the one of the library: a version of the film or an episode of this season can lie
            // in the folder of the other quality, and the answer must not call it gone without a word.
            let targets = self.case.targets.values().flatten();
            let around: Vec<&Path> = (targets.map(|t| t.path.as_path()))
                .chain(own.iter().copied())
                .collect();
            let tops: Vec<&Path> = (self.beside.keys().copied())
                .filter(|t| around.iter().any(|p| p.starts_with(t)))
                .filter(|t| !f.rows.iter().any(|r| r.roots.iter().any(|x| x == t)))
                .collect();
            let of_season = |x: &Path, top: &Path| {
                let mut of = f.seasons_in(x);
                if of.is_empty() {
                    for d in x.ancestors().skip(1).take_while(|d| *d != top) {
                        let name = d.file_name().unwrap_or_default().to_string_lossy();
                        of.extend(disk::seasons_loading(&name));
                    }
                }
                p.season.is_none_or(|n| of.contains(&n))
            };
            let film = self.kind == RequestKind::Movie;
            let extra = |x: &Path| f.rows.iter().any(|r| r.extra && r.path == x);
            let folders = disk::folders(paths.into_iter());
            let root = |d: &PathBuf| f.rows.iter().any(|r| r.roots.contains(d));
            names.extend(
                folders
                    .iter()
                    .filter(|d| self.kind == RequestKind::Movie && !root(d))
                    .filter_map(|d| Some(d.file_name()?.to_string_lossy().into_owned())),
            );
            // Is the title not surely gone while it is there, and is it something the service never takes along?
            let mut found: BTreeMap<&Path, (bool, bool)> = BTreeMap::new();
            let mut secret = false;
            for (top, there) in &self.beside {
                for b in there {
                    let x = b.path;
                    let of_extras = b.seen == disk::Seen::Extra;
                    let near = x.parent().is_some_and(|d| {
                        folders.contains(d)
                            || (of_extras && d.parent().is_some_and(|d| folders.contains(d)))
                            || (film && folders.iter().any(|o| o == *top && d.starts_with(o)))
                    });
                    // A version of it may lie in every folder of the title. An episode whose name says no season may be of each.
                    let one = tops.contains(top)
                        && disk::is_video(x)
                        && b.seen == disk::Seen::Yes
                        && !extra(x)
                        && !(film && is_read_as_extra(x, top));
                    let unsaid = !film && f.seasons_in(x).is_empty();
                    if own.contains(x) || !(near || (one && (unsaid || of_season(x, top)))) {
                        continue;
                    }
                    // A video is always named: it is a file of its own, whatever it is called.
                    let kept = !film && disk::is_kept_for_show(x, top);
                    let picture = kept && x.parent() != Some(top);
                    if p.list.iter().any(|l| l.file == x) {
                        continue;
                    }
                    let known = disk::is_trickplay(x)
                        || (!b.of.is_empty() && !of_extras)
                        || ((kept || disk::is_generic(x)) && !picture)
                        || disk::is_litter(x)
                        || b.seen == disk::Seen::Never;
                    if !disk::is_video(x) && known {
                        continue;
                    }
                    if b.secret || self.secret(x) {
                        secret = true;
                    } else {
                        let version = one && (film || unsaid);
                        let never = !disk::is_video(x) && (of_extras || picture);
                        found.insert(x, (version, never));
                    }
                }
            }
            let more = found.len().saturating_sub(super::NAMED);
            let named = |(x, (version, never)): (&&Path, &(bool, bool))| {
                let other = f.neighbours.iter().any(|p| p == x);
                let mut s = if *version && !film && !other {
                    Stay::new(x, say(Code::Unread, []))
                } else if *never {
                    Stay::new(x, say(Code::Extra, []))
                } else {
                    foreign(x, f, &names)
                };
                s.version = *version || s.code() == Code::Unread;
                s
            };
            let mut l: Vec<Stay> = found.iter().map(named).collect();
            // What may be the title itself is never lost in the count of the rest.
            l.sort_by_key(|s| (!s.version, s.code() != Code::Unread));
            l.truncate(super::NAMED);
            if more > 0 {
                let said = say(Code::More, [("files", json!(more))]);
                l.push(Stay {
                    name: "…".into(),
                    ..Stay::new(Path::new(""), said)
                });
            }
            if secret {
                l.push(Stay {
                    name: "…".into(),
                    ..Stay::new(Path::new(""), say(Code::Hidden, []))
                });
            }
            self.case.parts[i].stays.extend(l);
        }
    }

    /// Could the files this part shares with other seasons go if those were chosen too?
    fn tied_can_go(&self, i: usize) -> bool {
        let Some(p) = self.case.parts.get(i) else {
            return false;
        };
        let can = |n: &u32| {
            self.case
                .parts
                .iter()
                .any(|q| q.place == p.place && q.season == Some(*n) && q.why.is_none())
        };
        let at = match p.place {
            Place::Service(at) => at,
            Place::Loose(is_4k) => {
                let mut l = p
                    .season
                    .into_iter()
                    .flat_map(|n| self.case.tied_with(is_4k, n));
                return l.any(|t| t.seasons.iter().all(can));
            }
        };
        let mut l = self.case.targets.get(&at).into_iter().flatten();
        l.any(|t| {
            t.seasons.len() > 1
                && p.season.is_some_and(|n| t.seasons.contains(&n))
                && t.seasons.iter().all(can)
        })
    }
}

/// The folder of the entry of a service, as it is here: `path` is the file `k`.
fn top_of<'a>(folder: &str, k: &Known, path: &'a Path) -> Option<&'a Path> {
    let below = tail(folder, &k.path)?.len().saturating_sub(1).max(1);
    path.ancestors().nth(below)
}

/// Does the service keep it with this file, or not say with which?
fn is_kept_with(x: &ExtraRow, k: &Known) -> bool {
    x.file.is_none_or(|n| n == k.file || n <= 0)
}

fn below_of(x: &Beside<'_>, top: &Path) -> String {
    let below = x.path.strip_prefix(top).unwrap_or(x.path);
    disk::alike(&below.to_string_lossy())
}

/// The seasons the name of a picture for a folder says: `season01-poster.jpg`.
fn made_for(path: &Path) -> BTreeSet<u32> {
    disk::seasons_loading(&path.file_stem().unwrap_or_default().to_string_lossy())
}

/// The folder of the title a file of the library lies in: the first one below the library.
fn home_of(r: &Row) -> &Path {
    let of = r.roots.iter().filter(|x| r.path.starts_with(x));
    let root = of.max_by_key(|x| x.as_os_str().len());
    let dirs = r.path.ancestors().skip(1);
    let dirs = dirs.take_while(|d| root.is_none_or(|x| *d != x.as_path()));
    dirs.filter(|d| root.is_some() && !d.as_os_str().is_empty())
        .last()
        .or(r.path.parent())
        .unwrap_or(&r.path)
}

pub(super) fn shown(top: &Path, path: &Path) -> String {
    let below = path
        .strip_prefix(top)
        .unwrap_or_else(|_| path.file_name().map_or(path, Path::new));
    let names = below
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    names.collect::<Vec<String>>().join("/")
}

/// Longer names for the files that share the one they are shown with: so many folders in front that each has its own. A longer name can be
/// the one of a third file (`Film/Film/a.srt` is shown as `Film/a.srt`), then these two get longer ones again.
pub(super) fn apart<'a>(
    all: impl Iterator<Item = (&'a Path, &'a str)>,
) -> BTreeMap<PathBuf, String> {
    let mut by: BTreeMap<String, BTreeSet<&Path>> = BTreeMap::new();
    for (file, name) in all {
        by.entry(name.to_owned()).or_default().insert(file);
    }
    let end = |file: &Path, n: usize| {
        let all: Vec<_> = file.components().collect();
        let last = all.get(all.len().saturating_sub(n)..).unwrap_or_default();
        let names = last
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .filter(|c| c != "/");
        names.collect::<Vec<String>>().join("/")
    };
    let mut out = BTreeMap::new();
    // Every turn makes the names of one group longer, up to the whole path, so it ends; the number is for paths no text can tell apart.
    for _ in 0..=by.len() * 64 {
        let Some(name) = (by.iter().find(|(_, l)| l.len() > 1)).map(|(n, _)| n.clone()) else {
            break;
        };
        let files = by.remove(&name).unwrap_or_default();
        let most = files.iter().map(|f| f.components().count()).max();
        let least = name.split('/').count() + 1;
        let differ = |n: &usize| {
            let l: BTreeSet<String> = files.iter().map(|f| end(f, *n)).collect();
            l.len() == files.len()
        };
        let most = most.unwrap_or(least);
        let n = (least..=most).find(differ).unwrap_or(most);
        for f in files {
            let longer = end(f, n);
            by.entry(longer.clone()).or_default().insert(f);
            out.insert(f.to_path_buf(), longer);
        }
    }
    out
}

fn sorted(l: BTreeMap<&Path, Listed>) -> Vec<Listed> {
    let mut l: Vec<Listed> = l.into_values().collect();
    l.sort_by(|a, b| a.path.cmp(&b.path));
    l
}

/// Could this be the file with this end of the path and this size?
fn alike(r: &Row, end: &[&str], size: u64) -> bool {
    !r.extra && r.size == size && ends_with(&r.path, end)
}

pub(super) fn only_one<'a>(rows: &'a [Row], end: &[&str], size: u64) -> Option<&'a Row> {
    let mut l = rows.iter().filter(|r| alike(r, end, size));
    l.next().filter(|_| l.next().is_none())
}

/// Does the path end with these names?
pub(super) fn ends_with(path: &Path, end: &[&str]) -> bool {
    let mut have = path.components().rev();
    end.iter()
        .rev()
        .all(|want| have.next().is_some_and(|c| c.as_os_str() == *want))
}
