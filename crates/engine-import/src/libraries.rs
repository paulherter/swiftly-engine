//! Takes over the libraries of the old server: names, kinds, folders, language and switches.
//!
//! Two steps. First every folder of the source is looked for on this host (`find_all`): its text is
//! untrusted, so only what [`MediaFolders::resolve`] allows is ever used. Then, in one transaction,
//! each source library is created or fitted onto what is there already (`decide`): boot has made
//! one library per top folder, and a library somebody uses is never taken apart. A second run
//! changes nothing.
//!
//! Which engine library stands for which old one is kept in the setting [`MAPPING`]; the import of
//! people reads it to translate their folder rights (`targets`, `rights.rs`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use engine_db::sync::Tx;
use engine_db::{Store, repo};
use engine_domain::{EngineError, Library, LibraryKind, LibraryOptions, NewLibrary, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use swiftly_proto::Id;

use crate::source::{SrcDb, SrcLibrary};

/// Which engine libraries stand for an old one ([`Kept`]), written by the take-over.
pub(crate) const MAPPING: &str = "import.libraries";
const LANGUAGE: &str = "metadata.language";
const COUNTRY: &str = "metadata.country";
const LEFT_OUT: &str = "import.left_out_folders";
/// As in the wizard: more libraries in one go are refused.
const MAX_LIBRARIES: usize = 64;
/// Titles looked at to recognise a folder, and how many of them must be there.
const SAMPLES: usize = 20;
const NEEDED: usize = 3;
/// How far the search below the media folders goes.
const MAX_DEPTH: usize = 3;
const MAX_READS: usize = 500;
const MAX_FOLDERS: usize = 5000;

/// What the host allows as a media folder.
pub trait MediaFolders {
    /// The real folder behind `p`, or `None` when it may not be a library (a link, a system
    /// folder, outside the media folders, not there).
    fn resolve(&self, p: &Path) -> Option<PathBuf>;
    /// The media folders themselves.
    fn roots(&self) -> Vec<PathBuf>;
    /// Those of them that hold one library per folder. Such a folder is only ever taken as a whole
    /// when the old titles lie right in it.
    fn containers(&self) -> Vec<PathBuf> {
        self.roots()
    }
}

pub struct LibrarySetup<'a> {
    pub folders: &'a dyn MediaFolders,
    /// `(old prefix, engine prefix)` the person gave; they win over every search.
    pub path_maps: Vec<(String, String)>,
    pub dry_run: bool,
    /// Book and photo libraries are switched on.
    pub books: bool,
    /// The metadata language in use while nobody chose one.
    pub language: Option<String>,
    /// That language is fixed from outside (`SWIFTLY_METADATA_LANGUAGE`).
    pub language_fixed: bool,
    /// Nobody has seen or chosen a library yet (the first-run setup is open): those boot made
    /// for folders the old server did not show go away, see [`left_out_folders`].
    pub first_run: bool,
    /// `SWIFTLY_LIBRARIES` names the libraries: they stay as they are, none is added.
    pub named: bool,
    /// Old libraries (their ids) the person does not want.
    pub leave_out: Vec<Id>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RootReport {
    pub from: String,
    pub to: Option<String>,
    /// `mapped` (by a path map), `same`, `found`, `missing`, `refused`, `inside` (another
    /// library that comes over has it already) or `removed` (it came over once and somebody took
    /// it out here).
    pub status: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LibraryReport {
    /// The library's id on the old server, for `leave_out`.
    pub source: Id,
    pub name: String,
    pub kind: LibraryKind,
    pub language: Option<String>,
    pub roots: Vec<RootReport>,
    /// `create`, `adopt` (an existing library changes), `keep` (nothing to change) or `skip`.
    pub action: &'static str,
    /// Why a library is skipped: `disabled`, `deselected` (the person left it out),
    /// `feature_off`, `folder_missing`, `inside` (a larger library that comes over holds it),
    /// `in_use`, `overlaps`, `named` (`SWIFTLY_LIBRARIES` decides), `removed` (somebody took all
    /// of its folders out here), `too_many`.
    pub reason: Option<&'static str>,
    /// The engine library, once there is one.
    pub id: Option<Id>,
    /// The libraries `reason` is about.
    pub with: Vec<String>,
    /// Automatic libraries here that become part of this one or give way to it.
    pub replaces: Vec<String>,
    /// Libraries here that have a part of the folders and keep it for themselves, because single
    /// people have a right to them: a larger one would show those people more.
    pub beside: Vec<String>,
    /// There is much more in the folders than this library had: people who could not see
    /// everything get no access by themselves.
    pub holds_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LanguageReport {
    pub language: Option<String>,
    pub country: Option<String>,
    /// `take`, `keep` (somebody chose one here already) or `unknown`.
    pub action: &'static str,
}

/// A library boot made by itself that the old server does not have.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    pub name: String,
    pub folder: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LibrariesReport {
    pub dry_run: bool,
    pub libraries: Vec<LibraryReport>,
    pub left_out: Vec<LeftOut>,
    /// False when the source could not say which libraries were switched off (and their language).
    pub settings_known: bool,
    pub language: LanguageReport,
    pub notes: Vec<String>,
}

/// Plans the take-over and, unless `setup.dry_run`, writes it. Also returns the libraries that
/// have to be scanned now.
pub fn take_over(
    store: &Store,
    src: &SrcDb,
    setup: &LibrarySetup<'_>,
) -> Result<(LibrariesReport, Vec<Id>)> {
    let found = find_all(src, setup);
    let (language, country) = server_language(src, setup, &found);
    let own = (language.as_deref(), country.as_deref());
    let old_people = src.users.iter().filter(|u| u.is_limited());
    let job = Job {
        wants: wants(src, setup, &found, own),
        limited: old_people.map(|u| u.name.to_lowercase()).collect(),
        language: language.clone(),
        country: country.clone(),
        current: setup.language.clone(),
        fixed: setup.language_fixed,
        first_run: setup.first_run && !setup.named,
        named: setup.named,
        server: src.server_id.clone(),
    };
    let (rows, left, action, scan) = if setup.dry_run {
        store.db().read_blocking(|c| {
            let d = job.decide(c)?;
            let rows = d.steps.into_iter().map(|s| s.row).collect();
            Ok((rows, d.left, d.language, vec![]))
        })?
    } else {
        store.db().write_blocking(move |tx| job.run(tx))?
    };
    Ok((
        LibrariesReport {
            dry_run: setup.dry_run,
            libraries: rows,
            left_out: left.iter().map(left_out).collect(),
            settings_known: src.libraries.iter().all(|l| l.settings_known),
            language: LanguageReport {
                language,
                country,
                action,
            },
            notes: src.library_note.iter().cloned().collect(),
        },
        scan,
    ))
}

/// Why an old library does not come over whatever is here.
fn unwanted(l: &SrcLibrary, setup: &LibrarySetup<'_>) -> Option<&'static str> {
    if !l.enabled {
        Some("disabled")
    } else if setup.leave_out.contains(&l.id) {
        Some("deselected")
    } else if !setup.books && matches!(l.kind, LibraryKind::Books | LibraryKind::Photos) {
        Some("feature_off")
    } else {
        None
    }
}

/// The language the old server works in: the one that every library names that comes over, else its
/// own setting (many people only ever set it per library and leave the server on its English
/// default). A library that names none follows the server there, so it speaks against the shortcut.
fn server_language(
    src: &SrcDb,
    setup: &LibrarySetup<'_>,
    found: &HashMap<String, Found>,
) -> (Option<String>, Option<String>) {
    let here = |l: &&SrcLibrary| {
        let there = |r: &String| found.get(r).is_some_and(|f| f.0.is_some());
        unwanted(l, setup).is_none() && l.roots.iter().any(there)
    };
    let come: Vec<&SrcLibrary> = src.libraries.iter().filter(here).collect();
    let all = |of: fn(&SrcLibrary) -> Option<&String>| -> Option<String> {
        let first = of(come.first()?)?;
        let same = |l: &&SrcLibrary| of(l).is_some_and(|t| same_text(t, first));
        come.iter().all(same).then(|| first.clone())
    };
    if let Some(language) = all(|l| l.language.as_ref()).filter(|l| is_tag(l)) {
        let country = all(|l| l.country.as_ref()).or_else(|| src.country.clone());
        return (Some(language), country);
    }
    (
        src.language.clone().filter(|l| is_tag(l)),
        src.country.clone(),
    )
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// `de`, `deu`, `pt-BR`: the source's text goes into requests, so nothing else passes.
fn is_tag(t: &str) -> bool {
    let mut p = t.split(['-', '_']);
    let ok = |s: &str| (2..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric());
    p.next().is_some_and(ok) && p.next().is_none_or(ok) && p.next().is_none()
}

// ---- Folders ----

pub(crate) fn parts(p: &str) -> Vec<&str> {
    p.split(['/', '\\']).filter(|c| !c.is_empty()).collect()
}

/// `path` with the first fitting map applied; a map only fits at a folder border.
pub(crate) fn mapped(path: &str, maps: &[(String, String)]) -> Option<PathBuf> {
    let have = parts(path);
    maps.iter().find_map(|(from, to)| {
        let f = parts(from);
        let rest = have.get(f.len()..)?;
        (!f.is_empty() && have[..f.len()] == f[..]).then(|| {
            let mut out = PathBuf::from(to);
            out.extend(rest);
            out
        })
    })
}

/// Folders below the media folders, nearest first; links and hidden folders are left out.
fn folders_below(host: &dyn MediaFolders) -> Vec<PathBuf> {
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut out = Vec::new();
    let mut reads = 0usize;
    for r in host.roots() {
        out.push(r.clone());
        queue.push_back((r, 0));
    }
    while let Some((dir, depth)) = queue.pop_front() {
        if reads >= MAX_READS || out.len() >= MAX_FOLDERS {
            break;
        }
        reads += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| !e.file_name().to_string_lossy().starts_with(['.', '@', '#']))
            .map(|e| e.path())
            .collect();
        names.sort();
        for p in names {
            if depth + 1 < MAX_DEPTH {
                queue.push_back((p.clone(), depth + 1));
            }
            out.push(p);
        }
    }
    out
}

/// Up to [`SAMPLES`] titles below `root`, evenly picked, as paths relative to it.
fn samples<'a>(src: &'a SrcDb, root: &str) -> Vec<Vec<&'a str>> {
    let base = parts(root);
    let below: Vec<Vec<&str>> = src
        .items
        .iter()
        .filter_map(|i| {
            let p = parts(i.path.as_deref()?);
            let rest = p.get(base.len()..)?.to_vec();
            (p[..base.len()] == base[..] && !rest.is_empty() && !rest.contains(&".."))
                .then_some(rest)
        })
        .collect();
    let n = below.len().min(SAMPLES);
    (0..n).map(|i| below[i * below.len() / n].clone()).collect()
}

/// How many samples exist under `dir`; stops early at a folder that has none of the first ones.
fn score(dir: &Path, samples: &[Vec<&str>]) -> usize {
    samples
        .iter()
        .filter(|s| {
            let mut p = dir.to_path_buf();
            p.extend(s.iter());
            p.exists()
        })
        .count()
}

fn needed(samples: &[Vec<&str>]) -> usize {
    NEEDED.min(samples.len()).max(1)
}

/// The one candidate with the most samples, when it has most of them and no other as many. A few
/// equal titles are no proof: they may be copies in a larger library.
fn best(candidates: &[PathBuf], samples: &[Vec<&str>]) -> Option<PathBuf> {
    let need = needed(samples).max(samples.len().div_ceil(2));
    let mut scored: Vec<(usize, &PathBuf)> = candidates
        .iter()
        .map(|c| (score(c, samples), c))
        .filter(|(n, _)| *n >= need)
        .collect();
    scored.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    match scored.as_slice() {
        [(_, p)] => Some((*p).clone()),
        [(a, p), (b, _), ..] if a > b => Some((*p).clone()),
        _ => None,
    }
}

type Found = (Option<PathBuf>, &'static str);

/// Every root of every library, looked for on this host.
fn find_all(src: &SrcDb, setup: &LibrarySetup<'_>) -> HashMap<String, Found> {
    let host = setup.folders;
    let whole = host.containers();
    let mut out: HashMap<String, Found> = HashMap::new();
    let mut below: Option<Vec<PathBuf>> = None;
    // Moves the found folders prove (`/data/media` is `/media` here), for folders without titles.
    let mut moves: Vec<(String, String)> = Vec::new();
    let mut open: Vec<&String> = Vec::new();
    for root in src.libraries.iter().flat_map(|l| &l.roots) {
        if out.contains_key(root) || open.contains(&root) {
            continue;
        }
        if root.contains('\0') || parts(root).contains(&"..") {
            out.insert(root.clone(), (None, "refused"));
            continue;
        }
        if let Some(p) = mapped(root, &setup.path_maps) {
            let real = host.resolve(&p);
            let status = match &real {
                Some(_) => "mapped",
                None if p.exists() => "refused",
                None => "missing",
            };
            out.insert(root.clone(), (real, status));
            continue;
        }
        let s = samples(src, root);
        if let Some(p) = host.resolve(Path::new(root)) {
            // Equal text is no proof: `/media` was the films there and holds everything here.
            let fits = if s.is_empty() {
                !whole.contains(&p)
            } else {
                score(&p, &s) >= needed(&s)
            };
            if fits {
                out.insert(root.clone(), (Some(p), "same"));
                continue;
            }
        }
        let below = below.get_or_insert_with(|| folders_below(host));
        if s.is_empty() {
            open.push(root);
            continue;
        }
        let hit = best(&same_name(root, below), &s).or_else(|| {
            // Another name here: the titles alone decide, so all of the needed ones must be there.
            (s.len() >= NEEDED).then(|| best(below, &s)).flatten()
        });
        let hit = hit.and_then(|p| host.resolve(&p));
        if let Some(p) = &hit {
            moves.extend(moved(root, p));
        }
        out.insert(root.clone(), found(host, root, hit));
    }
    // No titles to go by (music, an empty folder): the move the other folders made, else the only
    // folder of that name.
    open.retain(|root| {
        let hit = mapped(root, &moves).and_then(|p| host.resolve(&p));
        let hit = hit.filter(|p| !whole.contains(p));
        let is = hit.is_some();
        if is {
            out.insert((*root).clone(), found(host, root, hit));
        }
        !is
    });
    let below = below.unwrap_or_default();
    let candidates: Vec<Vec<PathBuf>> = open.iter().map(|r| same_name(r, &below)).collect();
    for (i, root) in open.iter().enumerate() {
        // Only when nobody else may be meant: no second old folder of that name, and no other old
        // folder that is this one already.
        let hit = match candidates[i].as_slice() {
            [only] => {
                let rival = |(j, c): (usize, &Vec<PathBuf>)| j != i && c.contains(only);
                let taken = out.values().any(|(to, _)| to.as_ref() == Some(only));
                let free = !taken && !candidates.iter().enumerate().any(rival);
                free.then(|| host.resolve(only)).flatten()
            }
            _ => None,
        };
        let hit = hit.filter(|p| !whole.contains(p));
        out.insert((*root).clone(), found(host, root, hit));
    }
    out
}

fn found(host: &dyn MediaFolders, root: &str, hit: Option<PathBuf>) -> Found {
    let p = Path::new(root);
    match hit {
        Some(p) => (Some(p), "found"),
        // There, but not a folder the engine may use.
        None if p.is_absolute() && p.exists() && host.resolve(p).is_none() => (None, "refused"),
        None => (None, "missing"),
    }
}

fn same_name(root: &str, below: &[PathBuf]) -> Vec<PathBuf> {
    let Some(last) = parts(root).last().map(|n| n.to_lowercase()) else {
        return Vec::new();
    };
    below
        .iter()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase() == last)
        })
        .cloned()
        .collect()
}

/// About how many of the old folder's titles lie in `dir`, and whether there is much more in it.
fn weigh(src: &SrcDb, root: &str, dir: &Path) -> (usize, bool) {
    let picked = samples(src, root);
    if picked.is_empty() {
        return (0, false);
    }
    let base = parts(root);
    let (mut titles, mut names, mut kinds) = (0, HashSet::new(), HashSet::new());
    for i in src.items.iter().filter(|i| i.kind.has_file()) {
        let p = parts(i.path.as_deref().unwrap_or_default());
        if p.len() > base.len() && p[..base.len()] == base[..] {
            titles += 1;
            names.insert(p[base.len()].to_owned());
            kinds.insert(extension(p[p.len() - 1]));
        }
    }
    let mut new = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let folder = e.file_type().is_ok_and(|t| t.is_dir());
        let counts =
            folder && !name.starts_with(['.', '@', '#']) || kinds.contains(&extension(&name));
        new += usize::from(counts && !names.contains(&name));
    }
    let here = titles * score(dir, &picked) / picked.len();
    (here, !crate::rights::few(new, names.len()))
}

fn extension(name: &str) -> Option<String> {
    let e = Path::new(name).extension()?;
    Some(e.to_string_lossy().to_lowercase())
}

/// The prefixes left when the equal last folders of both paths are cut off.
fn moved(from: &str, to: &Path) -> Option<(String, String)> {
    let to = to.to_str()?;
    let (f, t) = (parts(from), parts(to));
    let same = f
        .iter()
        .rev()
        .zip(t.iter().rev())
        .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
        .count();
    let join = |p: &[&str]| format!("/{}", p.join("/"));
    (same < f.len()).then(|| (join(&f[..f.len() - same]), join(&t[..t.len() - same])))
}

// ---- What to do ----

struct Want {
    source: Id,
    row: LibraryReport,
    /// The folders found, none inside another.
    roots: Vec<PathBuf>,
    /// About how many of its titles lie in each of them.
    titles: HashMap<PathBuf, usize>,
    country: Option<String>,
    options: LibraryOptions,
    /// Why it does not come over whatever is here.
    unwanted: Option<&'static str>,
    /// Name and folders as the old server has them, to know it again.
    old_name: String,
    old_roots: Vec<String>,
}

impl Want {
    /// Switched off there, or left out by the person here.
    fn is_off(&self) -> bool {
        matches!(self.unwanted, Some("disabled" | "deselected"))
    }
}

fn wants(
    src: &SrcDb,
    setup: &LibrarySetup<'_>,
    found: &HashMap<String, Found>,
    (server, land): (Option<&str>, Option<&str>),
) -> Vec<Want> {
    src.libraries
        .iter()
        .map(|l| {
            let mut roots: Vec<PathBuf> = Vec::new();
            let mut rows = Vec::new();
            let (mut titles, mut holds_more) = (HashMap::new(), false);
            for r in &l.roots {
                let (to, status) = found.get(r).cloned().unwrap_or((None, "missing"));
                rows.push(RootReport {
                    from: r.clone(),
                    to: to.as_ref().map(|p| p.display().to_string()),
                    status,
                });
                if let Some(p) = &to {
                    let (n, more) = weigh(src, r, p);
                    *titles.entry(p.clone()).or_default() += n;
                    holds_more |= more;
                }
                if let Some(p) = to
                    && !roots.iter().any(|h| p.starts_with(h))
                {
                    roots.retain(|h| !h.starts_with(&p));
                    roots.push(p);
                }
            }
            // Its own language only when that or the country differs: a library that follows the
            // server keeps following it when the person changes the language here.
            let as_server = |t: &String, s: Option<&str>| s.is_some_and(|s| same_text(s, t));
            let abroad = l.country.as_ref().is_some_and(|c| !as_server(c, land));
            let language = l
                .language
                .clone()
                .filter(|t| is_tag(t) && (abroad || !as_server(t, server)));
            Want {
                source: l.id,
                country: language.as_ref().and(l.country.clone()),
                options: options_of(l),
                unwanted: unwanted(l, setup),
                old_name: l.name.clone(),
                old_roots: l.roots.clone(),
                row: LibraryReport {
                    name: clean_name(&l.name, &roots),
                    kind: l.kind,
                    language,
                    roots: rows,
                    action: "skip",
                    reason: None,
                    id: None,
                    source: l.id,
                    with: Vec::new(),
                    replaces: Vec::new(),
                    beside: Vec::new(),
                    holds_more,
                },
                roots,
                titles,
            }
        })
        .collect()
}

fn clean_name(name: &str, roots: &[PathBuf]) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect::<String>()
        .trim()
        .to_owned();
    if n.is_empty() {
        roots
            .first()
            .and_then(|r| r.file_name())
            .map_or_else(|| "Media".into(), |n| n.to_string_lossy().into_owned())
    } else {
        n
    }
}

fn options_of(l: &SrcLibrary) -> LibraryOptions {
    let d = LibraryOptions::default();
    LibraryOptions {
        watch: l.options.watch.unwrap_or(d.watch),
        trickplay: l.options.trickplay.unwrap_or(d.trickplay),
        chapter_images: l.options.chapter_images.unwrap_or(d.chapter_images),
        nfo_write: l.options.nfo_write.unwrap_or(d.nfo_write),
        ..d
    }
}

/// Boot (or a person who changed nothing) made this library from one folder.
fn is_automatic(l: &Library) -> bool {
    !l.kind_chosen
        && l.language.is_none()
        && l.options == LibraryOptions::default()
        && is_folder_name(l)
}

fn is_folder_name(l: &Library) -> bool {
    let [root] = l.roots.as_slice() else {
        return false;
    };
    l.name == "Media"
        || root
            .file_name()
            .is_some_and(|n| n.to_string_lossy() == l.name)
}

/// Single people have a right to this very library.
fn has_rights(id: Id, users: &[engine_domain::User]) -> bool {
    users.iter().any(|u| {
        u.policy.enabled_folders.contains(&id)
            || u.policy.enable_content_deletion_from_folders.contains(&id)
    })
}

/// Somebody watched, marked, listed or shared something of it.
fn in_use(c: &Connection, id: Id, users: &[engine_domain::User]) -> Result<bool> {
    if has_rights(id, users) {
        return Ok(true);
    }
    c.query_row(
        "SELECT EXISTS(SELECT 1 FROM user_item_data d JOIN item i ON i.content_key = d.content_key WHERE i.library_id = ?1) \
             OR EXISTS(SELECT 1 FROM playlist_entry p JOIN item i ON i.id = p.item_id WHERE i.library_id = ?1) \
             OR EXISTS(SELECT 1 FROM collection_item m JOIN item i ON i.id = m.item_id WHERE i.library_id = ?1)",
        [engine_db::sql::idb(&id)],
        |r| r.get(0),
    )
    .map_err(engine_db::sql::map_sql)
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Clone)]
enum Write {
    Nothing,
    Create,
    Adopt {
        id: Id,
        rename: bool,
        retype: bool,
        extend: bool,
        /// Language, country and switches.
        settings: Option<(Option<String>, Option<String>, LibraryOptions)>,
    },
}

#[derive(Clone)]
struct Step {
    row: LibraryReport,
    /// The folders to write.
    roots: Vec<PathBuf>,
    /// All folders that stand for the old library here, whichever library has them.
    here: Vec<PathBuf>,
    country: Option<String>,
    options: LibraryOptions,
    /// Unused automatic libraries that go away for this one.
    remove: Vec<Id>,
    write: Write,
    /// The engine libraries that stand for this one already.
    stands: Vec<Id>,
}

impl Step {
    /// What became of the folder that was found at `to`.
    fn mark(&mut self, to: &str, status: &'static str) {
        for row in &mut self.row.roots {
            if row.to.as_deref() == Some(to) {
                row.status = status;
            }
        }
    }
}

struct Job {
    wants: Vec<Want>,
    language: Option<String>,
    country: Option<String>,
    /// Lower-case names of the people the old server kept from something.
    limited: HashSet<String>,
    current: Option<String>,
    fixed: bool,
    first_run: bool,
    named: bool,
    /// Which old server this is.
    server: Option<String>,
}

struct Decision {
    steps: Vec<Step>,
    /// Automatic libraries that go away because the old server has nothing like them.
    left: Vec<Library>,
    language: &'static str,
    /// Folders that stay out of a library that comes over, and which one that is.
    closed: Vec<(PathBuf, usize)>,
}

/// The same rights with the libraries spelled out.
fn seen_now(p: &engine_domain::Policy, libs: &[Id]) -> engine_domain::Policy {
    engine_domain::Policy {
        enable_all_folders: false,
        enabled_folders: libs.to_vec(),
        ..p.clone()
    }
}

fn left_out(l: &Library) -> LeftOut {
    LeftOut {
        name: l.name.clone(),
        folder: l
            .roots
            .first()
            .map_or_else(String::new, |r| r.display().to_string()),
    }
}

/// Folders without an automatic library: the old server did not show them either. Boot leaves
/// them alone; a library somebody makes from one counts as any other.
pub fn left_out_folders(store: &Store) -> Result<Vec<PathBuf>> {
    store.db().read_blocking(read_left_out)
}

fn read_left_out(c: &Connection) -> Result<Vec<PathBuf>> {
    let v = repo::misc::setting_get(c, LEFT_OUT)?.unwrap_or(Value::Null);
    let list = v.as_array().into_iter().flatten();
    Ok(list.filter_map(Value::as_str).map(PathBuf::from).collect())
}

/// Kinds that a folder may be mistaken for one another. Home videos count as photos on the old
/// server and look like films to boot.
fn alike(a: LibraryKind, b: LibraryKind) -> bool {
    use LibraryKind as K;
    let family = |k| match k {
        K::Music => 1,
        K::Books => 2,
        K::Photos => 3,
        _ => 0,
    };
    let (a, b) = (family(a), family(b));
    a == b || matches!((a, b), (0, 3) | (3, 0))
}

/// One old library and the engine libraries that stand for it. Ids alone do not name it: Plex and
/// Emby number their libraries, so two servers have the same ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    source: Id,
    server: Option<String>,
    name: String,
    roots: Vec<String>,
    to: Vec<Id>,
    /// The folders it took here.
    here: Vec<PathBuf>,
    /// Which old folder is which one here.
    #[serde(default)]
    folders: Vec<(String, PathBuf)>,
}

impl Kept {
    /// `Some(true)`: the same library for sure. `Some(false)`: it looks like it, but one side does
    /// not say which server it is.
    fn is(&self, id: Id, server: Option<&str>, name: &str, roots: &[String]) -> Option<bool> {
        if self.source != id {
            return None;
        }
        match (self.server.as_deref(), server) {
            (Some(a), Some(b)) => (a == b).then_some(true),
            _ => (self.name == name && self.roots == roots).then_some(false),
        }
    }
}

/// The kept mapping; anything unreadable counts as empty.
pub(crate) fn read_mapping(c: &Connection) -> Result<Vec<Kept>> {
    let v = repo::misc::setting_get(c, MAPPING)?.unwrap_or(Value::Null);
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// Engine libraries that came from an old server.
fn taken_over(c: &Connection) -> Result<HashSet<Id>> {
    Ok(read_mapping(c)?.into_iter().flat_map(|k| k.to).collect())
}

/// What was done: the rows, the libraries left out, the language and what to scan.
type Done = (Vec<LibraryReport>, Vec<Library>, &'static str, Vec<Id>);

impl Job {
    /// Why this library does not come over whatever is here; `None` = it may.
    fn unwanted(&self, w: &Want) -> Option<&'static str> {
        w.unwanted
            .or_else(|| w.roots.is_empty().then_some("folder_missing"))
    }

    /// The library that has `root` of library `i` already: the outermost one around it, or the one
    /// with more titles in the same folder. `out` could not come over and cover nothing.
    fn cover(&self, i: usize, root: &Path, out: &HashMap<usize, Step>) -> Option<(usize, bool)> {
        let weight = |j: usize| {
            let n = self.wants[j].titles.get(root).copied();
            (n.unwrap_or(0), std::cmp::Reverse(j))
        };
        let mut best: Option<(usize, &PathBuf)> = None;
        for (j, w) in self.wants.iter().enumerate() {
            if j == i || out.contains_key(&j) || self.unwanted(w).is_some() {
                continue;
            }
            for a in &w.roots {
                let covers = root.starts_with(a) && (root != a || weight(j) > weight(i));
                let further = |b: &PathBuf| a.components().count() < b.components().count();
                if covers && best.is_none_or(|(_, b)| further(b)) {
                    best = Some((j, a));
                }
            }
        }
        best.map(|(j, a)| (j, a == root))
    }

    /// Reads what is there and decides every library; writes nothing.
    fn decide(&self, c: &Connection) -> Result<Decision> {
        // Whoever is limited is counted with the libraries they see now: none of these grows, and
        // none is added.
        let libs: Vec<Id> = repo::library::list(c)?.iter().map(|l| l.id).collect();
        let mut users = repo::user::list(c)?;
        for u in &mut users {
            if self.stays_as_it_is(u) {
                u.policy = seen_now(&u.policy, &libs);
            }
        }
        let ours = read_mapping(c)?;
        // A larger library that can not come over must not take those inside it along: then they
        // are decided once more without it.
        let mut out: HashMap<usize, Step> = HashMap::new();
        loop {
            let (d, covering) = self.pass(c, (&users, &ours), &out)?;
            let failed: Vec<usize> = covering
                .into_iter()
                .filter(|j| d.steps[*j].row.action == "skip")
                .collect();
            if failed.is_empty() {
                return Ok(d);
            }
            for j in failed {
                out.insert(j, d.steps[j].clone());
            }
        }
    }

    /// One round over all libraries. Also returns those that others were left out for.
    fn pass(
        &self,
        c: &Connection,
        (users, kept): (&[engine_domain::User], &[Kept]),
        out: &HashMap<usize, Step>,
    ) -> Result<(Decision, HashSet<usize>)> {
        let mut libs = repo::library::list(c)?;
        let ours: &HashSet<Id> = &kept.iter().flat_map(|k| k.to.iter().copied()).collect();
        let mut claimed: HashSet<Id> = HashSet::new();
        let mut taken: Vec<PathBuf> = Vec::new();
        let mut covering: HashSet<usize> = HashSet::new();
        let mut count = libs.len();
        let mut steps = Vec::new();
        for (i, w) in self.wants.iter().enumerate() {
            if let Some(s) = out.get(&i) {
                steps.push(s.clone());
                continue;
            }
            let mut s = Step {
                row: w.row.clone(),
                roots: Vec::new(),
                here: Vec::new(),
                country: w.country.clone(),
                options: w.options,
                remove: Vec::new(),
                write: Write::Nothing,
                stands: Vec::new(),
            };
            let mut skip = self.unwanted(w);
            if skip.is_none() {
                let mut same = false;
                for r in &w.roots {
                    let Some((j, equal)) = self.cover(i, r, out) else {
                        s.roots.push(r.clone());
                        continue;
                    };
                    covering.insert(j);
                    same |= equal;
                    let name = &self.wants[j].row.name;
                    if !s.row.with.contains(name) {
                        s.row.with.push(name.clone());
                    }
                    let to = r.display().to_string();
                    s.mark(&to, "inside");
                }
                let nothing = s.roots.is_empty();
                s.here.clone_from(&s.roots);
                for r in self.taken_out(w, kept, &libs) {
                    s.roots.retain(|x| *x != r);
                    s.mark(&r.display().to_string(), "removed");
                }
                skip = if nothing {
                    Some(if same { "overlaps" } else { "inside" })
                } else if s.roots.is_empty() {
                    Some("removed")
                } else {
                    self.fit(
                        c,
                        w,
                        &mut s,
                        &libs,
                        (&claimed, &taken),
                        (users, ours),
                        count,
                    )?
                };
            }
            if let Some(why) = skip {
                s.row.action = "skip";
                s.row.reason = Some(why);
            } else {
                taken.extend(s.here.iter().cloned());
                claimed.extend(s.stands.iter().copied());
            }
            s.row.replaces = libs
                .iter()
                .filter(|l| s.remove.contains(&l.id))
                .map(|l| l.name.clone())
                .collect();
            libs.retain(|l| !s.remove.contains(&l.id));
            count = (count + usize::from(matches!(s.write, Write::Create))) - s.remove.len();
            steps.push(s);
        }
        let mut left = Vec::new();
        if self.first_run && steps.iter().any(|s| s.row.action != "skip") {
            for l in libs {
                let ours_alone = !claimed.contains(&l.id) && !self.asked_for(&l);
                if ours_alone && is_automatic(&l) && !in_use(c, l.id, users)? {
                    left.push(l);
                }
            }
        }
        let chosen = repo::misc::setting_get(c, LANGUAGE)?.is_some();
        let language = match &self.language {
            None => "unknown",
            Some(_) if chosen || self.fixed => "keep",
            Some(_) => "take",
        };
        let closed = self.closed(&steps);
        for (i, _, j) in &closed {
            let name = steps[*j].row.name.clone();
            let with = &mut steps[*i].row.with;
            if !with.contains(&name) {
                with.push(name);
            }
        }
        // Once: whoever opens the folder here later keeps it open.
        let first = |s: &Step| !s.stands.iter().any(|id| ours.contains(id));
        let closed = closed
            .into_iter()
            .filter(|(_, _, j)| first(&steps[*j]))
            .map(|(_, r, j)| (r, j))
            .collect();
        let d = Decision {
            steps,
            left,
            language,
            closed,
        };
        Ok((d, covering))
    }

    /// "All libraries" of this account would open every new one, and somebody kept them from a part of
    /// the old server or keeps them from something here.
    fn stays_as_it_is(&self, u: &engine_domain::User) -> bool {
        let p = &u.policy;
        let limited = p.parental_rating.is_some()
            || !p.block_unrated_items.is_empty()
            || p.has_tag_rules()
            || self.limited.contains(&u.name.to_lowercase());
        p.enable_all_folders && !p.is_administrator && limited
    }

    /// Folders of switched-off or left-out libraries inside one that comes over, with that one's
    /// place: they stay out of it.
    fn closed(&self, steps: &[Step]) -> Vec<(usize, PathBuf, usize)> {
        let mut out = Vec::new();
        for (i, w) in self.wants.iter().enumerate().filter(|(_, w)| w.is_off()) {
            for r in &w.roots {
                let around = steps.iter().enumerate().filter(|(_, s)| {
                    let has = |a: &PathBuf| r.starts_with(a) && r != a;
                    s.row.action != "skip" && s.here.iter().any(has)
                });
                // Nor does a wanted library lie at this very folder.
                let wanted = steps.iter().any(|s| s.here.contains(r));
                if !wanted {
                    out.extend(around.map(|(j, _)| (i, r.clone(), j)));
                }
            }
        }
        out
    }

    /// The folders of this library that came over once and are in no library any more, while the
    /// library is still there: somebody took them out.
    fn taken_out(&self, w: &Want, kept: &[Kept], libs: &[Library]) -> Vec<PathBuf> {
        let server = self.server.as_deref();
        let mine = kept
            .iter()
            .filter(|k| {
                k.is(w.source, server, &w.old_name, &w.old_roots).is_some()
                    && libs.iter().any(|l| k.to.contains(&l.id))
            })
            .flat_map(|k| &k.here);
        let nowhere = |r: &&PathBuf| {
            let mut all = libs.iter().flat_map(|l| &l.roots);
            !all.any(|a| overlap(a, r))
        };
        mine.filter(nowhere).cloned().collect()
    }

    /// The old server has this folder, or a folder not found here that this one may be.
    fn asked_for(&self, l: &Library) -> bool {
        let asked = |w: &&Want| !w.is_off();
        self.wants.iter().filter(asked).any(|w| {
            let touches = |r: &PathBuf| l.roots.iter().any(|a| overlap(a, r));
            w.roots.iter().any(touches)
                || (alike(w.row.kind, l.kind) && w.row.roots.iter().any(|r| r.to.is_none()))
        })
    }

    /// Fits one library onto the existing ones; `Some` = why it is left alone.
    #[allow(clippy::too_many_arguments)]
    fn fit(
        &self,
        c: &Connection,
        w: &Want,
        s: &mut Step,
        libs: &[Library],
        (claimed, taken): (&HashSet<Id>, &[PathBuf]),
        (users, ours): (&[engine_domain::User], &HashSet<Id>),
        count: usize,
    ) -> Result<Option<&'static str>> {
        let overlaps = |a: &PathBuf| s.roots.iter().any(|b| overlap(a, b));
        if taken.iter().any(overlaps) {
            return Ok(Some("overlaps"));
        }
        // A folder belongs to the innermost library around it: one further out does not matter.
        let exact = |b: &PathBuf| libs.iter().any(|l| l.roots.contains(b));
        let touches = |a: &PathBuf| {
            let mut mine = s.roots.iter();
            mine.any(|b| a.starts_with(b) || (b.starts_with(a) && !exact(b)))
        };
        let touching: Vec<&Library> = libs
            .iter()
            .filter(|l| l.roots.iter().any(touches))
            .collect();
        let names = |libs: &[&Library]| libs.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        if touching.iter().any(|l| claimed.contains(&l.id)) {
            s.row.with = names(&touching);
            return Ok(Some("overlaps"));
        }
        let mut free = Vec::with_capacity(touching.len());
        for l in &touching {
            free.push(is_automatic(l) && !in_use(c, l.id, users)?);
        }
        let inside = |l: &&Library| l.roots.iter().all(|r| s.roots.contains(r));
        let fits = !touching.is_empty() && touching.iter().all(inside);
        if self.named && !fits {
            s.row.with = names(&touching);
            return Ok(Some("named"));
        }
        if !fits {
            // Nothing there, or an automatic library around (or across) the wanted folders, for
            // example one for `/media/x` where the old server had `/media/x/films`. Only while
            // nobody has seen it: it may hold more than what comes over.
            if free.contains(&false) || (!touching.is_empty() && !self.first_run) {
                s.row.with = names(&touching);
                return Ok(Some("overlaps"));
            }
            if count >= MAX_LIBRARIES + touching.len() {
                return Ok(Some("too_many"));
            }
            s.remove = touching.iter().map(|l| l.id).collect();
            s.write = Write::Create;
            s.row.action = "create";
            return Ok(None);
        }
        // Everything there is a part of the wanted library.
        if self.named && touching.len() > 1 {
            s.stands = touching.iter().map(|l| l.id).collect();
            s.row.id = s.stands.first().copied();
            s.row.action = "keep";
            return Ok(None);
        }
        let covered = |r: &PathBuf| touching.iter().any(|l| l.roots.contains(r));
        let all_there = s.roots.iter().all(covered);
        if all_there && touching.len() > 1 && touching.iter().all(|l| ours.contains(&l.id)) {
            // An earlier run left them side by side (below).
            s.stands = touching.iter().map(|l| l.id).collect();
            s.row.id = s.stands.first().copied();
            s.row.action = "keep";
            return Ok(None);
        }
        let held: Vec<&Library> = touching
            .iter()
            .copied()
            .filter(|l| has_rights(l.id, users))
            .collect();
        let rest = |r: &&PathBuf| !held.iter().any(|l| l.roots.contains(r));
        let rest: Vec<PathBuf> = s.roots.iter().filter(rest).cloned().collect();
        if !held.is_empty() && !rest.is_empty() {
            // Whoever has a right to one of these would see everything that is added to it: they
            // stay as they are, and the other folders get a library of their own.
            let others: Vec<Library> = libs
                .iter()
                .filter(|l| !held.iter().any(|h| h.id == l.id))
                .cloned()
                .collect();
            s.row.beside = names(&held);
            let ids: Vec<Id> = held.iter().map(|l| l.id).collect();
            s.roots = rest;
            let why = self.fit(c, w, s, &others, (claimed, taken), (users, ours), count)?;
            if why.is_some() {
                s.here.retain(|r| held.iter().any(|l| l.roots.contains(r)));
            }
            s.stands.extend(ids);
            return Ok(why);
        }
        if free.iter().filter(|f| !**f).count() > 1 {
            s.here.retain(covered);
            s.row.with = names(&touching);
            s.stands = touching.iter().map(|l| l.id).collect();
            return Ok(Some("in_use"));
        }
        let keep = free.iter().position(|f| !f).unwrap_or(0);
        let l = touching[keep];
        s.remove = touching
            .iter()
            .map(|t| t.id)
            .filter(|id| *id != l.id)
            .collect();
        s.stands = vec![l.id];
        s.row.id = Some(l.id);
        let rename = !self.named && is_folder_name(l) && l.name != w.row.name;
        let retype = !self.named && !l.kind_chosen && l.kind != w.row.kind;
        let extend = l.roots.len() != s.roots.len();
        // What a person set here (or changed back after an earlier run) stays.
        let settings = (!ours.contains(&l.id))
            .then(|| {
                let own = l.language.is_none() && w.row.language.is_some();
                let language = if own { &w.row.language } else { &l.language };
                let country = if own { &w.country } else { &l.country };
                let options = if l.options == LibraryOptions::default() {
                    w.options
                } else {
                    l.options
                };
                (language.clone(), country.clone(), options)
            })
            .filter(|(a, b, o)| (a, b, o) != (&l.language, &l.country, &l.options));
        if !rename {
            s.row.name.clone_from(&l.name);
        }
        if l.kind_chosen || self.named {
            s.row.kind = l.kind;
        }
        let changes = rename || retype || extend || settings.is_some();
        s.row.action = if changes { "adopt" } else { "keep" };
        s.write = Write::Adopt {
            id: l.id,
            rename,
            retype,
            extend,
            settings,
        };
        Ok(None)
    }

    fn run(self, tx: &mut Tx<'_>) -> Result<Done> {
        let Decision {
            mut steps,
            left,
            language,
            closed,
        } = self.decide(tx.conn())?;
        let now = tx.now();
        let mut scan: Vec<Id> = Vec::new();
        if steps.iter().any(|s| matches!(s.write, Write::Create)) {
            self.keep_views(tx)?;
        }
        for s in &mut steps {
            for id in &s.remove {
                repo::library::delete(tx, *id)?;
            }
            match &s.write {
                Write::Nothing => {}
                Write::Create => {
                    let id = repo::library::create(
                        tx,
                        NewLibrary {
                            name: s.row.name.clone(),
                            kind: s.row.kind,
                            roots: s.roots.clone(),
                            language: s.row.language.clone(),
                            country: s.country.clone(),
                            music_enabled: s.row.kind == LibraryKind::Music,
                            now,
                        },
                    )?;
                    if s.options != LibraryOptions::default() {
                        repo::library::set_options(
                            tx,
                            id,
                            s.row.language.clone(),
                            s.country.clone(),
                            s.options,
                        )?;
                    }
                    repo::library::save_choices(tx, vec![], vec![(id, s.row.kind)])?;
                    s.row.id = Some(id);
                    s.stands.insert(0, id);
                    scan.push(id);
                }
                Write::Adopt {
                    id,
                    rename,
                    retype,
                    extend,
                    settings,
                } => {
                    if *rename {
                        repo::library::rename(tx, *id, &s.row.name)?;
                    }
                    if *extend {
                        repo::library::update_roots(tx, *id, s.roots.clone())?;
                    }
                    if !self.named {
                        // The old server's kind is the owner's word: the sniffer must not guess it
                        // away.
                        repo::library::save_choices(tx, vec![], vec![(*id, s.row.kind)])?;
                    }
                    if *retype || *extend {
                        repo::library::rescan(tx, *id)?;
                        scan.push(*id);
                    }
                    if let Some((language, country, options)) = settings {
                        let before = repo::library::library_by_id(tx.conn(), *id)?.language;
                        repo::library::set_options(
                            tx,
                            *id,
                            language.clone(),
                            country.clone(),
                            *options,
                        )?;
                        if before != *language {
                            repo::library::forget_metadata(tx, Some(*id))?;
                            scan.push(*id);
                        }
                    }
                }
            }
        }
        for (folder, j) in closed {
            repo::library::close_folders(tx, &[folder])?;
            // Boot may have read the folder already.
            for id in &steps[j].stands {
                repo::library::rescan(tx, *id)?;
                scan.push(*id);
            }
        }
        self.write_mapping(tx, &steps)?;
        if !left.is_empty() {
            let mut folders = read_left_out(tx.conn())?;
            for l in &left {
                repo::library::delete(tx, l.id)?;
                folders.extend(l.roots.iter().cloned());
            }
            repo::misc::setting_set(tx, LEFT_OUT, &json!(folders), now)?;
        }
        if language == "take" {
            self.write_language(tx, &mut scan)?;
        }
        scan.sort();
        scan.dedup();
        let rows = steps.into_iter().map(|s| s.row).collect();
        Ok((rows, left, language, scan))
    }

    /// Limited accounts that see "all libraries" see exactly those of now from here on.
    fn keep_views(&self, tx: &mut Tx<'_>) -> Result<()> {
        let libs: Vec<Id> = repo::library::list(tx.conn())?
            .iter()
            .map(|l| l.id)
            .collect();
        for u in repo::user::list(tx.conn())? {
            if !self.stays_as_it_is(&u) {
                continue;
            }
            let p = seen_now(&u.policy, &libs);
            // What the import gave stays known as such, so a later one can work it out anew.
            if u.config.get(crate::plan::GIVEN) == Some(&crate::plan::given(&u.policy)) {
                let mut config = u.config.clone();
                config[crate::plan::GIVEN] = crate::plan::given(&p);
                repo::user::set_config(tx, u.id, &config)?;
            }
            repo::user::set_policy(tx, u.id, &p)?;
        }
        Ok(())
    }

    fn write_mapping(&self, tx: &mut Tx<'_>, steps: &[Step]) -> Result<()> {
        let old = read_mapping(tx.conn())?;
        let mut new = old.clone();
        for (w, s) in self.wants.iter().zip(steps) {
            if s.stands.is_empty() {
                continue;
            }
            let entry = Kept {
                source: w.source,
                server: self.server.clone(),
                name: w.old_name.clone(),
                roots: w.old_roots.clone(),
                to: s.stands.clone(),
                here: s.here.clone(),
                folders: s
                    .row
                    .roots
                    .iter()
                    .filter_map(|r| Some((r.from.clone(), PathBuf::from(r.to.as_ref()?))))
                    .collect(),
            };
            let same = |k: &Kept| {
                k.is(
                    entry.source,
                    self.server.as_deref(),
                    &entry.name,
                    &entry.roots,
                )
                .is_some()
            };
            match new.iter().position(same) {
                Some(i) => new[i] = entry,
                None => new.push(entry),
            }
        }
        if new == old {
            return Ok(());
        }
        let now = tx.now();
        repo::misc::setting_set(tx, MAPPING, &json!(new), now)
    }

    /// The server's language, which nobody chose here yet. Texts boot fetched in another language
    /// are fetched again.
    fn write_language(&self, tx: &mut Tx<'_>, scan: &mut Vec<Id>) -> Result<()> {
        let Some(l) = &self.language else {
            return Ok(());
        };
        let now = tx.now();
        repo::misc::setting_set(tx, LANGUAGE, &json!(l), now)?;
        if let Some(c) = self.country.as_ref().filter(|c| is_tag(c)) {
            repo::misc::setting_set(tx, COUNTRY, &json!(c), now)?;
        }
        let short = |t: &str| t.split(['-', '_']).next().unwrap_or(t).to_lowercase();
        if self.current.as_deref().map(short) != Some(short(l)) {
            repo::library::forget_metadata(tx, None)?;
            scan.extend(
                repo::library::list(tx.conn())?
                    .iter()
                    .filter(|l| l.language.is_none())
                    .map(|l| l.id),
            );
        }
        Ok(())
    }
}

/// A library that was taken over has not been read yet. Importing now would match half the titles
/// and give people half their folders, and their rights are only ever written once.
pub fn waits_for_scan(store: &Store) -> Result<bool> {
    use engine_domain::ScanState as S;
    store.db().read_blocking(|c| {
        let ours = taken_over(c)?;
        for l in repo::library::list(c)? {
            let open = ours.contains(&l.id)
                && match &l.state {
                    S::Idle => l.last_scan_at.is_none(),
                    S::Checking | S::Walking { .. } => true,
                    // The titles are stored once all are parsed, the folders right after; probing
                    // the files goes on for long.
                    S::Parsing { done, total } => {
                        done < total || *total == 0 || crate::stock::folders_open(c, &l)?
                    }
                    _ => false,
                };
            if open {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// Reads the source for the take-over; a source that names no library is an error the person can
/// act on.
pub(crate) fn check(src: &SrcDb) -> Result<()> {
    if src.libraries.is_empty() {
        return Err(EngineError::invalid(
            "source",
            src.library_note
                .clone()
                .unwrap_or_else(|| "this source does not name its libraries".into()),
        ));
    }
    Ok(())
}

// ---- Rights ----

/// Old library id -> the engine libraries that stand for it by their folders: what the take-over
/// kept, else the libraries whose folders all belong to the old one. Never wider than it. Only a
/// hint where to look: whether somebody gets one, its titles decide (`rights.rs`).
pub(crate) fn targets(
    src: &SrcDb,
    libs: &[Library],
    kept: &[Kept],
    maps: &[(String, String)],
) -> HashMap<Id, Vec<Id>> {
    let mut out: HashMap<Id, Vec<Id>> = HashMap::new();
    let within = |e: &Library, roots: &[PathBuf]| e.roots.iter().all(|r| roots.contains(r));
    for l in &src.libraries {
        let mut to: Vec<Id> = Vec::new();
        for k in kept {
            if k.is(l.id, src.server_id.as_deref(), &l.name, &l.roots)
                .is_none()
            {
                continue;
            }
            // Somebody added a folder here since: that is no longer the old library.
            let fits = |e: &&Library| k.to.contains(&e.id) && within(e, &k.here);
            to.extend(libs.iter().filter(fits).map(|e| e.id));
        }
        if to.is_empty() {
            let roots: Vec<PathBuf> = l
                .roots
                .iter()
                .map(|r| mapped(r, maps).unwrap_or_else(|| PathBuf::from(r)))
                .collect();
            to.extend(libs.iter().filter(|e| within(e, &roots)).map(|e| e.id));
        }
        if !to.is_empty() {
            out.insert(l.id, to);
        }
    }
    out
}

/// Old folder -> the folder it is here, as far as the person or the take-over of this very server
/// said so.
pub(crate) fn folders(
    src: &SrcDb,
    kept: &[Kept],
    maps: &[(String, String)],
) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for l in &src.libraries {
        for r in &l.roots {
            if let Some(to) = mapped(r, maps) {
                out.push((r.clone(), to));
            }
        }
        for k in kept {
            if k.is(l.id, src.server_id.as_deref(), &l.name, &l.roots) == Some(true) {
                let mine = |(r, _): &&(String, PathBuf)| l.roots.contains(r);
                out.extend(k.folders.iter().filter(mine).cloned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_map_fits_only_at_a_folder_border() {
        let maps = vec![("D:\\Filme".to_owned(), "/media/Movies".to_owned())];
        assert_eq!(
            mapped("D:\\Filme\\4K", &maps),
            Some(PathBuf::from("/media/Movies/4K"))
        );
        assert_eq!(mapped("D:\\Filme2", &maps), None);
        assert_eq!(mapped("/x", &[(String::new(), "/media".into())]), None);
    }

    #[test]
    fn only_a_language_tag_passes() {
        for ok in ["de", "pt-BR", "zh_Hans"] {
            assert!(is_tag(ok), "{ok}");
        }
        for bad in ["", "d", "de&x=1", "de-DE-x", "../a", "deutsch"] {
            assert!(!is_tag(bad), "{bad}");
        }
    }

    #[test]
    fn a_move_is_what_is_left_of_both_paths() {
        assert_eq!(
            moved("/data/media/movies", Path::new("/media/Movies")),
            Some(("/data".into(), "/".into()))
        );
    }
}
