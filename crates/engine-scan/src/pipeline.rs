//! One scan run: P0 check, P1 walk, P2a parse + persist, P2b probe, P3 reconcile.

mod beside;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use engine_domain::LibraryKind;
use engine_domain::namesakes::{Namesakes, SongKey, one_name};
use engine_domain::{
    DirRef, DirRow, EngineError, Event, FileKind, FileRow, FileUpsert, Id, ImageOwner, ImageRow,
    ItemKind, ItemQuery, ItemUpsert, Library, ParentRef, ProbeError, Result, ScanState,
};

use crate::plan::{self, Leaf};
use crate::reach::Reach;
use crate::walk::{self, DirListing, Start, Walk, WalkResult};
use crate::{ScanReport, Scanner, keys, now_ms, state};

pub(crate) enum Scope {
    Full,
    Paths {
        starts: Vec<Start>,
        deleted: Vec<PathBuf>,
        /// The pictures and NFO files among the paths.
        touched: Vec<PathBuf>,
        /// Below a start only the folders nobody has read yet are entered.
        flat: bool,
    },
}

/// The roots of other libraries inside this one's folders, and the folders closed when such a
/// library went away. A folder belongs to the innermost library around it, else its titles would be
/// there twice.
fn inner_roots(lib: &Library, all: &[Library], closed: &[PathBuf]) -> Vec<PathBuf> {
    all.iter()
        .filter(|l| l.id != lib.id)
        .flat_map(|l| &l.roots)
        .chain(closed)
        .filter(|r| !lib.roots.contains(r) && lib.roots.iter().any(|own| r.starts_with(own)))
        .cloned()
        .collect()
}

/// `p` lies in an inner library, and not in a folder of this one that is deeper still.
fn is_inner(lib: &Library, inner: &[PathBuf], p: &Path) -> bool {
    let depth = |roots: &[PathBuf]| {
        let around = roots.iter().filter(|r| p.starts_with(r));
        around.map(|r| r.components().count()).max()
    };
    depth(inner) > depth(&lib.roots)
}

/// So many paths are asked for at once, so a slow disk is not taken for one that hangs.
const LOOK_CHUNK: usize = 200;

/// What `look` says about each of these paths. One whose drive gives no answer is not in it.
fn ask_each<T: Send + 'static>(
    reach: &Reach,
    roots: &[PathBuf],
    paths: impl Iterator<Item = PathBuf>,
    look: impl Fn(&Path) -> T + Clone + Send + 'static,
) -> HashMap<PathBuf, T> {
    let mut by_drive: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for p in paths {
        let around = roots.iter().filter(|r| p.starts_with(r));
        let root = around.max_by_key(|r| r.components().count());
        let drive = reach.drive(&p, root.map_or(p.as_path(), PathBuf::as_path));
        by_drive.entry(drive).or_default().push(p);
    }
    let mut out = HashMap::new();
    for (drive, all) in by_drive {
        for part in all.chunks(LOOK_CHUNK) {
            let (part, look) = (part.to_vec(), look.clone());
            let said = reach.ask(&drive, move || {
                let one = |p: PathBuf| {
                    let said = look(&p);
                    (p, said)
                };
                part.into_iter().map(one).collect::<Vec<_>>()
            });
            let Some(said) = said else {
                break;
            };
            out.extend(said);
        }
    }
    out
}

/// It is not there. Any other error says nothing about that.
fn is_gone(path: &Path) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    std::fs::symlink_metadata(path).is_err_and(|e| matches!(e.kind(), NotFound | NotADirectory))
}

/// What a path of a file event is now.
enum Now {
    Folder,
    File,
    /// Gone, with the nearest folder around it that is still there.
    Gone(Option<PathBuf>),
    Unknown,
}

fn path_now(p: &Path, roots: &[PathBuf]) -> Now {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => Now::Folder,
        Ok(_) => Now::File,
        Err(_) if is_gone(p) => {
            let inside = |a: &&Path| roots.iter().any(|r| a.starts_with(r));
            let mut above = p.ancestors().skip(1).take_while(inside);
            Now::Gone(above.find(|a| a.is_dir()).map(Path::to_path_buf))
        }
        Err(_) => Now::Unknown,
    }
}

/// A watcher event batch to a scope, `None` when no path lies in a root of the library.
pub(crate) fn scope_for_paths(reach: &Reach, lib: &Library, paths: &[PathBuf]) -> Option<Scope> {
    let mut starts: Vec<Start> = Vec::new();
    let mut deleted = Vec::new();
    let mut touched = Vec::new();
    let mut asked: Vec<&PathBuf> = Vec::new();
    for p in paths {
        let Some(root) = lib.roots.iter().find(|r| p.starts_with(r)) else {
            continue;
        };
        let rel = p.strip_prefix(root).unwrap_or(p);
        let junky = rel.components().any(|c| match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                n.starts_with('.') || n.eq_ignore_ascii_case("@eaDir") || n == "#recycle"
            }
            _ => false,
        });
        if junky {
            continue; // SCAN-17: events inside ignored folders start no scan
        }
        let name = p.file_name().map(|n| n.to_string_lossy());
        if name.is_some_and(|n| beside::is_beside(&n)) {
            touched.push(p.clone());
        }
        asked.push(p);
    }
    let roots = lib.roots.clone();
    let mut now = ask_each(
        reach,
        &lib.roots,
        asked.iter().copied().cloned(),
        move |p| path_now(p, &roots),
    );
    for p in asked {
        match now.remove(p) {
            Some(Now::Folder) => starts.push(Start {
                path: p.clone(),
                recursive: true,
            }),
            Some(Now::File) => {
                if let Some(parent) = p.parent() {
                    starts.push(Start {
                        path: parent.to_path_buf(),
                        recursive: false,
                    });
                }
            }
            Some(Now::Gone(above)) => {
                // SCAN-16: gone. Scan the nearest parent that still exists.
                deleted.push(p.clone());
                starts.extend(above.map(|path| Start {
                    path,
                    recursive: false,
                }));
            }
            // The walk can not read it either, and says so: whoever asked asks again.
            Some(Now::Unknown) | None => starts.push(Start {
                path: p.clone(),
                recursive: true,
            }),
        }
    }
    (!starts.is_empty() || !deleted.is_empty()).then_some(Scope::Paths {
        starts,
        deleted,
        touched,
        flat: false,
    })
}

/// Folders in which something came or went: each is read by itself, with the folders below it that
/// are new. What lies in the others has a date of its own.
pub(crate) fn scope_for_folders(
    reach: &Reach,
    lib: &Library,
    folders: &[PathBuf],
    known: &[DirRow],
) -> Option<Scope> {
    let mut scope = scope_for_paths(reach, lib, folders)?;
    if let Scope::Paths {
        starts,
        deleted,
        flat,
        ..
    } = &mut scope
    {
        *flat = true;
        let here: HashSet<&Path> = starts
            .iter_mut()
            .map(|s| {
                s.recursive = false;
                s.path.as_path()
            })
            .collect();
        let below = known
            .iter()
            .filter(|d| d.missing_since.is_none())
            .filter(|d| d.path.parent().is_some_and(|p| here.contains(p)))
            .map(|d| d.path.clone());
        let gone = ask_each(reach, &lib.roots, below, is_gone);
        deleted.extend(gone.into_iter().filter(|(_, gone)| *gone).map(|(p, _)| p));
    }
    Some(scope)
}

/// A full scan of one library as the current rules read it: one read under older naming rules is
/// read again, folder by folder.
pub(crate) fn run_full(s: &Scanner, id: Id) -> Result<ScanReport> {
    s.repos.libraries.set_scan_rules(id, crate::SCAN_RULES)?;
    run(s, id, Scope::Full)
}

pub(crate) fn run(s: &Scanner, id: Id, scope: Scope) -> Result<ScanReport> {
    let lib = s.repos.libraries.get(id)?;
    let mut r = Run::new(s, lib);
    let done = {
        let _running = s.running(id);
        r.go(scope, false)
    };
    match done {
        _ if r.outdated() => run_full(s, id),
        Ok(_) => read_again(s, id, std::mem::take(&mut r.again)).map(|()| r.report),
        Err(e) => {
            r.set_state(ScanState::Failed {
                reason: e.to_string(),
            });
            Err(e)
        }
    }
}

/// Files the songs of these folders once more, see `Run::settle_artists`.
fn read_again(s: &Scanner, id: Id, folders: Vec<PathBuf>) -> Result<()> {
    if folders.is_empty() {
        return Ok(());
    }
    let start = |path| Start {
        path,
        recursive: false,
    };
    let scope = Scope::Paths {
        starts: folders.into_iter().map(start).collect(),
        deleted: Vec::new(),
        touched: Vec::new(),
        flat: false,
    };
    let mut r = Run::new(s, s.repos.libraries.get(id)?);
    r.settling = true;
    let _running = s.running(id);
    let done = r.go(scope, false).map(|_| ());
    // A library that changed meanwhile is read anew by whoever changed it.
    if let Err(e) = &done {
        r.set_state(ScanState::Failed {
            reason: e.to_string(),
        });
    }
    done
}

/// Scans several libraries in two rounds: every library is walked, parsed and persisted first
/// (its items are listable at once), and only then are the files probed, library by library.
/// One library's slow probe pass never keeps another library's items out of the listing.
pub(crate) fn run_all(s: &Scanner, ids: &[Id]) -> Vec<Result<ScanReport>> {
    let mut out: Vec<Option<Result<ScanReport>>> = ids.iter().map(|_| None).collect();
    let mut pending: Vec<(usize, Run<'_>, Pending)> = Vec::new();
    // Music reads the tags of every audio file before it can build its plan (one ffprobe each),
    // which is slow: it goes last, so video libraries are listable first.
    let mut order: Vec<(usize, Id)> = ids.iter().copied().enumerate().collect();
    let music = |id: Id| {
        let l = s.repos.libraries.get(id);
        l.is_ok_and(|l| l.kind == LibraryKind::Music)
    };
    order.sort_by_key(|(_, id)| music(*id));
    for (i, id) in order {
        s.serve_asked();
        // As it is now: it may have changed, or gone, while the others were read.
        let lib = s
            .repos
            .libraries
            .set_scan_rules(id, crate::SCAN_RULES)
            .and_then(|()| s.repos.libraries.get(id));
        let lib = match lib {
            Ok(l) => l,
            Err(e) => {
                out[i] = Some(Err(e));
                continue;
            }
        };
        let mut r = Run::new(s, lib);
        let done = {
            let _running = s.running(id);
            r.go(Scope::Full, true)
        };
        match done {
            // Its description changed meanwhile: it is read again when the others are listed.
            Err(_) | Ok(None) if r.outdated() => {}
            Ok(Some(p)) => pending.push((i, r, p)),
            Ok(None) => {
                let again = read_again(s, id, std::mem::take(&mut r.again));
                out[i] = Some(again.map(|()| r.report));
            }
            Err(e) => {
                r.set_state(ScanState::Failed {
                    reason: e.to_string(),
                });
                out[i] = Some(Err(e));
            }
        }
    }
    for (i, id) in ids.iter().enumerate() {
        let skipped = out[i].is_none() && !pending.iter().any(|(p, _, _)| *p == i);
        if skipped {
            out[i] = Some(run_full(s, *id));
        }
    }
    for (i, mut r, p) in pending {
        let id = r.lib.id;
        let done = if r.outdated() {
            Ok(())
        } else {
            let _running = s.running(id);
            r.finish(p)
        };
        out[i] = Some(match done {
            _ if r.outdated() => run_full(s, id),
            Ok(()) => read_again(s, id, std::mem::take(&mut r.again)).map(|()| r.report),
            Err(e) => {
                r.set_state(ScanState::Failed {
                    reason: e.to_string(),
                });
                Err(e)
            }
        });
    }
    out.into_iter()
        .map(|o| o.unwrap_or(Err(EngineError::NotFound)))
        .collect()
}

/// What is left of a library scan once its items are persisted: the probe pass and the reconcile.
struct Pending {
    probe_jobs: Vec<ProbeJob>,
    dir_ids: HashMap<PathBuf, Id>,
    ok_roots: Vec<(PathBuf, PathBuf)>,
    added: Vec<Id>,
    updated: Vec<Id>,
}

struct Run<'a> {
    s: &'a Scanner,
    lib: Library,
    now: i64,
    t0: Instant,
    report: ScanReport,
    state: ScanState,
    searchable: bool,
    /// Embedded music tags per `(dir, file name)`, read before the plan.
    tags: HashMap<(PathBuf, String), engine_domain::MusicTags>,
    /// EXIF summary per photo `(dir, file name)`, read before the plan.
    exif: HashMap<(PathBuf, String), engine_domain::PhotoExif>,
    /// Header reads made for the tags: new or changed audio files need no second probe.
    pre_probed: HashMap<(PathBuf, String), engine_domain::Tier1Info>,
    /// Cue sheets of the changed folders and the length of their audio files.
    cues: plan::CueInput,
    /// Items an earlier leaf of this pass already reuses: two leaves never write the same item.
    items_taken: HashSet<Id>,
    /// Items made in this run: the parts after the first find them stored, and treat them as what
    /// they are, not as something that was there before.
    created: HashSet<Id>,
    /// Folders whose drive stopped to answer when their files were read.
    away: HashSet<PathBuf>,
    /// Items whose file was found again under another name or in another folder.
    moved: BTreeSet<Id>,
    /// Entries that went out of the lists in this run.
    hidden: Vec<Id>,
    /// Every folder of the library was listed without trouble.
    whole: bool,
    full: bool,
    /// Songs whose file is gone, for a file that is one of them under another name and with other tags.
    lost: Lost,
    /// Folders to file once more, and whether this run is the one that does.
    again: Vec<PathBuf>,
    settling: bool,
}

/// Songs whose file is gone: as files until somebody asks who they were.
enum Lost {
    Files(Vec<FileRow>),
    Songs(LostSongs),
}

#[derive(Default)]
struct LostSongs {
    all: Vec<LostSong>,
    by_title: HashMap<String, Vec<usize>>,
    by_inode: HashMap<u64, Vec<usize>>,
}

struct LostSong {
    id: Id,
    key: String,
    inode: Option<u64>,
    duration_ms: Option<i64>,
}

/// At most this many left-over files are probed again by a small scan, and at most this many that
/// failed before, or have no picture, by a full one.
const BACKFILL_PROBES: u32 = 500;
/// So often per start a video without a picture is asked for a frame again.
const STILL_TRIES: u8 = 3;
/// At most this many audio files get their tags read again per scan (older tag version).
const TAG_BACKFILL: u32 = 3000;

/// What the parts of one run have in common.
struct Stored {
    /// Content key of a container -> its item.
    containers: HashMap<String, Id>,
    /// The logical keys of all containers so far.
    planned: HashSet<String>,
    dir_ids: HashMap<PathBuf, Id>,
    /// Folders with something that could not be stored or read: they are read again next time.
    failed_dirs: HashSet<PathBuf>,
    /// Folders that are done, by the first look into a new library.
    done_dirs: HashSet<PathBuf>,
    claimed: HashSet<Id>,
    probe_jobs: Vec<ProbeJob>,
    added: Vec<Id>,
    updated: Vec<Id>,
    /// Nothing was known of this library when the run began.
    fresh: bool,
}

impl Stored {
    fn new(known: &[DirRow]) -> Self {
        Stored {
            containers: HashMap::new(),
            planned: HashSet::new(),
            dir_ids: known.iter().map(|d| (d.path.clone(), d.id)).collect(),
            failed_dirs: HashSet::new(),
            done_dirs: HashSet::new(),
            claimed: HashSet::new(),
            probe_jobs: Vec::new(),
            added: Vec::new(),
            updated: Vec::new(),
            fresh: known.is_empty(),
        }
    }
}

/// A stored track: its item, its content key, and its cut when it is a slice of an album file.
type CueMark = (Id, String, Option<plan::CueLeaf>);

struct ProbeJob {
    dir: PathBuf,
    name: String,
    /// Read already: only the picture (the embedded cover, a frame of a video) is still missing.
    cover_only: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn fresh_id() -> Id {
    let state = std::collections::hash_map::RandomState::new();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut bytes = [0u8; 16];
    for (i, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut h = state.build_hasher();
        h.write_u64(i as u64);
        h.write_u128(nanos);
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    Id::from_bytes(bytes)
}

impl<'a> Run<'a> {
    fn emit_progress(&self) {
        self.s.events.emit(Event::ScanProgress {
            library: self.lib.id,
            state: self.state.clone(),
            searchable: self.searchable,
        });
    }

    fn set_state(&mut self, next: ScanState) {
        debug_assert!(
            state::legal(&self.state, &next),
            "{:?} -> {:?}",
            self.state,
            next
        );
        let write = std::mem::discriminant(&self.state) != std::mem::discriminant(&next)
            || matches!(next, ScanState::Parsing { .. });
        self.state = next;
        // An outdated run says nothing about the library: it stays "not read yet".
        if write
            && !self.outdated()
            && let Err(e) = self.s.repos.libraries.set_state(self.lib.id, &self.state)
        {
            self.error(format!("state write failed: {e}"));
        }
        self.emit_progress();
    }

    /// The library got another type or other folders since this run read it (wizard, import), or
    /// is gone: what is stored belongs to the old description, so it is read once more as it is now.
    fn outdated(&self) -> bool {
        match self.s.repos.libraries.get(self.lib.id) {
            Ok(l) => l.kind != self.lib.kind || l.roots != self.lib.roots,
            Err(e) => e == EngineError::NotFound,
        }
    }

    /// Does `work` for 0..`n` in the probe threads until all is done, the scan is cancelled or the
    /// library is outdated. Libraries somebody waits for are read in between.
    fn each_job(&self, n: usize, work: impl Fn(usize) + Sync) {
        let s = self.s;
        let next = AtomicUsize::new(0);
        let stop = || s.cancel.load(Ordering::SeqCst) || self.outdated();
        while next.load(Ordering::SeqCst) < n && !stop() {
            s.serve_asked();
            std::thread::scope(|scope| {
                for _ in 0..s.cfg.probe_threads.max(1) {
                    scope.spawn(|| {
                        behind_others();
                        while !stop() && s.asked().is_none() {
                            let i = next.fetch_add(1, Ordering::SeqCst);
                            if i >= n {
                                break;
                            }
                            work(i);
                        }
                    });
                }
            });
        }
    }

    fn error(&mut self, text: String) {
        if self.report.errors.len() < 200 {
            self.report.errors.push(text);
        }
    }

    fn new(s: &'a Scanner, lib: Library) -> Self {
        let id = lib.id;
        Run {
            s,
            lib,
            now: now_ms(),
            t0: Instant::now(),
            report: ScanReport {
                library: Some(id),
                ..ScanReport::default()
            },
            state: ScanState::Idle,
            searchable: false,
            tags: HashMap::new(),
            exif: HashMap::new(),
            pre_probed: HashMap::new(),
            cues: plan::CueInput::default(),
            items_taken: HashSet::new(),
            created: HashSet::new(),
            away: HashSet::new(),
            moved: BTreeSet::new(),
            hidden: Vec::new(),
            whole: false,
            full: false,
            lost: Lost::Songs(LostSongs::default()),
            again: Vec::new(),
            settling: false,
        }
    }

    /// Items with this logical key. When none has it, the key the engine gave the same names
    /// before NFC normalisation (`legacy`, built per name from the raw names) is tried too, so a
    /// rescan keeps the item and its watch state instead of making a second one.
    fn find_by_logical(
        &self,
        logical: &str,
        legacy: Option<&str>,
    ) -> Result<Vec<engine_domain::Candidate>> {
        let lib = self.lib.id;
        let cands = self.s.repos.items.find_by_logical_key(lib, logical)?;
        match legacy {
            Some(old) if cands.is_empty() => self.s.repos.items.find_by_logical_key(lib, old),
            _ => Ok(cands),
        }
    }

    /// Walks, parses and persists. With `defer_probe` the probe pass is handed back instead of run.
    fn go(&mut self, scope: Scope, defer_probe: bool) -> Result<Option<Pending>> {
        let repos = self.s.repos.clone();
        let id = self.lib.id;
        self.set_state(ScanState::Checking);
        // Until they are read, whatever ends this run before that.
        if let Scope::Paths { starts, .. } = &scope {
            self.report.missed = starts.iter().map(|s| s.path.clone()).collect();
        }

        // P0: which roots can be trusted. An unreachable root, or one that is completely empty
        // although something was found in it before (an unmounted share), is offline: nothing is
        // touched and nothing is marked missing there (SCAN-01).
        let known_dirs: Arc<Vec<DirRow>> = Arc::new(repos.dirs.list(id)?);
        self.s.reach.learn_drives();
        let mut ok_roots: Vec<(PathBuf, PathBuf)> = Vec::new();
        for root in self.lib.roots.clone() {
            let looked = {
                let (at, rows) = (root.clone(), Arc::clone(&known_dirs));
                self.s.reach.ask(&root, move || {
                    let canonical = std::fs::canonicalize(&at)?;
                    Ok::<_, std::io::Error>((canonical, walk::holds_nothing(&at, &rows)))
                })
            };
            let (canonical, empty) = match looked {
                Some(Ok(found)) => found,
                Some(Err(_)) => {
                    self.report.stats.offline_roots += 1;
                    self.error(format!("{} is not reachable", root.display()));
                    continue;
                }
                None => {
                    self.report.stats.offline_roots += 1;
                    self.error(format!("{} does not answer", root.display()));
                    continue;
                }
            };
            let cache = std::fs::canonicalize(&self.s.cfg.cache_dir)
                .unwrap_or_else(|_| self.s.cfg.cache_dir.clone());
            if canonical == Path::new("/")
                || cache.starts_with(&canonical)
                || canonical.starts_with(&cache)
            {
                self.error(format!(
                    "{} is refused as a library root (it is `/` or overlaps the cache)",
                    root.display()
                ));
                continue;
            }
            let empty = match empty {
                Ok(empty) => empty,
                Err(_) => {
                    self.report.stats.offline_roots += 1;
                    self.error(format!("{} is not readable", root.display()));
                    continue;
                }
            };
            if empty && self.s.held_something(&root, &known_dirs) {
                self.report.stats.offline_roots += 1;
                self.error(format!("{} is empty: treated as offline", root.display()));
                continue;
            }
            ok_roots.push((canonical, root));
        }
        if ok_roots.is_empty() {
            self.report.offline = true;
            self.set_state(ScanState::Offline);
            return Ok(None);
        }

        let full_scan = matches!(scope, Scope::Full);
        let inner = inner_roots(
            &self.lib,
            &repos.libraries.list()?,
            &repos.libraries.closed_folders()?,
        );
        let (starts, deleted, touched, flat) = match scope {
            Scope::Full => (
                ok_roots
                    .iter()
                    .map(|(_, c)| Start {
                        path: c.clone(),
                        recursive: true,
                    })
                    .collect::<Vec<_>>(),
                Vec::new(),
                Vec::new(),
                false,
            ),
            Scope::Paths {
                starts,
                deleted,
                touched,
                flat,
            } => (
                starts
                    .into_iter()
                    .filter(|s| ok_roots.iter().any(|(_, c)| s.path.starts_with(c)))
                    .filter(|s| !is_inner(&self.lib, &inner, &s.path))
                    .collect(),
                deleted
                    .into_iter()
                    .filter(|d| ok_roots.iter().any(|(_, c)| d.starts_with(c)))
                    .collect(),
                touched,
                flat,
            ),
        };
        // P1: walk.
        self.set_state(ScanState::Walking { dirs_seen: 0 });
        let mut st = Stored::new(&known_dirs);
        let tagged = self.lib.kind == LibraryKind::Music && self.lib.music_enabled;
        let mut steps = tagged.then(|| plan::MusicSteps::new(&self.lib.roots));
        if let Some(steps) = steps.as_mut().filter(|_| !st.fresh) {
            steps.knows(&repos.items.artist_parts(id)?);
        }
        let what = Walk {
            starts: starts.clone(),
            roots: ok_roots.clone(),
            without: inner,
            known: flat.then(|| {
                let there = known_dirs.iter().filter(|d| d.missing_since.is_none());
                there.map(|d| d.path.clone()).collect()
            }),
            threads: self.s.cfg.walk_threads,
            images: self.lib.kind == LibraryKind::Photos,
            books: self.lib.kind == LibraryKind::Books,
            music: self.lib.kind == LibraryKind::Music,
            first: None,
        };
        // Listing a large collection takes minutes on slow disks, reading its tags an hour. A new
        // library shows its first albums before both.
        if let Some(steps) = steps.as_mut()
            && full_scan
            && st.fresh
            && !self.first_songs(&what, steps, &ok_roots, &mut st)?
        {
            return Ok(None);
        }
        let mut walked = walk::walk(what, &self.s.cancel, &self.s.reach);
        let mut deferred = self.defer_growing(&mut walked, &ok_roots);
        let growing: BTreeSet<&Path> = deferred.iter().filter_map(|f| f.parent()).collect();
        self.report.growing = growing.into_iter().map(Path::to_path_buf).collect();
        deferred.extend(self.leave_held_back(&mut walked));
        // A drive inside the library folder that is away: its titles stay, like those of a whole
        // folder that is offline.
        let empty = |at: &Path| {
            let (drive, at) = (
                self.s.reach.drive(at, root_of(at, &ok_roots)),
                at.to_path_buf(),
            );
            let look = move || walk::holds_nothing(&at, &[]).unwrap_or(true);
            self.s.reach.ask(&drive, look).unwrap_or(true)
        };
        for at in self.s.mounts.compare(&walked.listings, empty) {
            self.error(format!("{} is empty: treated as offline", at.display()));
            walked.failed.push(at);
        }
        self.report.skipped_symlinks = walked.skipped_symlinks;
        // The "not read" list describes the whole library: a scan of a few paths keeps the
        // last full list instead of replacing it with a part.
        self.report.stats.unread = match &self.lib.state {
            ScanState::Done { stats } if !full_scan => stats.unread.clone(),
            _ if full_scan => walked.unread.clone(),
            _ => Vec::new(),
        };
        for w in &walked.warnings {
            self.error(w.clone());
        }
        if walked.cancelled {
            self.report.cancelled = true;
            self.set_state(ScanState::Failed {
                reason: "cancelled".to_owned(),
            });
            return Ok(None);
        }
        self.set_state(ScanState::Walking {
            dirs_seen: walked.listings.len() as u64,
        });
        self.report.stats.files_seen = walked.listings.iter().map(|l| l.files.len() as u64).sum();

        // Which folders changed, and which known files vanished.
        let known: HashMap<&Path, &DirRow> =
            known_dirs.iter().map(|d| (d.path.as_path(), d)).collect();
        let failed: HashSet<&Path> = walked.failed.iter().map(PathBuf::as_path).collect();
        let changed: Vec<&DirListing> = walked
            .listings
            .iter()
            .filter(|l| {
                known.get(l.path.as_path()).is_none_or(|d| {
                    d.fingerprint != l.fingerprint
                        || d.missing_since.is_some()
                        || d.unreadable_since.is_some()
                })
            })
            .collect();
        // A book spans folders (`CD1`, `CD2`): when one changed, the whole book is read again,
        // or the part numbers would count only the changed folder's files.
        let changed: Vec<&DirListing> = if self.lib.kind == LibraryKind::Books {
            let audio = |l: &DirListing| {
                l.files
                    .iter()
                    .any(|f| f.kind == swiftly_naming::FileKind::Audio)
            };
            let hit: HashSet<PathBuf> = changed
                .iter()
                .map(|l| plan::group_dir(&l.path, audio(l)))
                .collect();
            walked
                .listings
                .iter()
                .filter(|l| hit.contains(&plan::group_dir(&l.path, audio(l))))
                .collect()
        } else {
            changed
        };
        let songs = self.lib.kind == LibraryKind::Music;
        // The second part of a run goes on with what its first one began.
        if songs && !self.settling {
            repos.items.songs_start_moving(id)?;
        }
        let (vanished, gone_dirs) =
            self.find_vanished(&known_dirs, &walked, &starts, &deleted, &deferred)?;
        let mut affected_items: BTreeSet<Id> = BTreeSet::new();
        for row in &vanished {
            if repos.files.mark_missing(row.id, self.now).is_ok() {
                self.report.stats.missing += 1;
                affected_items.extend(row.item_id);
                // The tracks cut from an album file go missing with it.
                affected_items.extend(repos.items.cue_items_of_file(row.id).unwrap_or_default());
            }
        }
        if songs {
            self.lost = Lost::Files(vanished.clone());
        }
        for dir_id in gone_dirs {
            let _ = repos.dirs.mark_missing(dir_id, self.now);
        }
        for path in &walked.failed {
            if let Some(d) = known.get(path.as_path()) {
                let _ = repos.dirs.mark_unreadable(d.id, self.now);
            }
        }

        // P2a: parse, build the hierarchy, persist.
        let changed: Vec<&DirListing> = changed
            .into_iter()
            .filter(|l| !st.done_dirs.contains(&l.path))
            .collect();
        let stored = if let Some(steps) = steps.as_mut() {
            self.store_songs(
                &changed,
                &known,
                &failed,
                &ok_roots,
                !vanished.is_empty(),
                steps,
                &mut st,
            )?
        } else {
            if self.lib.kind == LibraryKind::Photos {
                self.read_exif(&changed, &known, &ok_roots);
            }
            let plan = plan::build(
                self.lib.kind,
                self.lib.music_enabled,
                &self.lib.roots,
                &changed,
                &self.tags,
                &self.cues,
            );
            self.store_part(&changed, &plan, &known, &failed, &mut st, true)?
        };
        if !stored {
            return Ok(None);
        }
        if let Some(steps) = steps
            && !self.report.cancelled
        {
            self.settle_artists(steps)?;
        }
        let complete = !self.report.cancelled && st.failed_dirs.is_empty();
        let Stored {
            mut dir_ids,
            mut probe_jobs,
            mut added,
            mut updated,
            containers,
            ..
        } = st;
        // A series or season made only for entries that lay there is no news either.
        if !updated.is_empty() && added.iter().all(|a| containers.values().any(|c| c == a)) {
            updated.append(&mut added);
        }
        if !self.report.cancelled {
            self.report.missed.retain(|p| {
                failed.contains(p.as_path())
                    || self.away.iter().any(|a| a.starts_with(p))
                    || !ok_roots.iter().any(|(_, c)| p.starts_with(c))
            });
            let offline = |r: &&PathBuf| !ok_roots.iter().any(|(_, ok)| ok == *r);
            let away: Vec<PathBuf> = walked
                .failed
                .iter()
                .chain(self.lib.roots.iter().filter(offline))
                .cloned()
                .collect();
            let mut changed = BTreeSet::new();
            if full_scan {
                for (_, root) in &ok_roots {
                    self.pictures_written_over(root, &walked.listings, &mut changed)?;
                }
            }
            self.look_beside(&walked.listings, &known, &touched, &away, changed)?;
        }
        if tagged {
            self.store_tree_playlists(&walked.listings, &ok_roots, full_scan && complete);
        }
        // Before the probe pass, which can take hours: a stop in it would leave titles without a
        // file in the lists, and no later scan would look at them again.
        if !self.report.cancelled {
            self.rollup_missing(&affected_items)?;
            if full_scan || !affected_items.is_empty() || !updated.is_empty() {
                let empty = repos.items.hide_empty(id, self.now)?;
                self.hidden.extend(empty);
            }
            // With folders to file once more, when they are.
            if songs && self.again.is_empty() {
                repos.items.songs_have_moved(id)?;
            }
        }
        self.full = full_scan;
        self.whole = full_scan
            && !self.report.cancelled
            && failed.is_empty()
            && self.report.errors.is_empty();
        self.searchable = true;
        self.report.searchable_ms = self.t0.elapsed().as_millis() as u64;

        // Files an earlier pass left behind (scan cut short, restart) are picked up again, even in
        // folders that did not change: a full scan takes all of them, a small one a few.
        if !self.s.cancel.load(Ordering::SeqCst)
            && let Ok(left) = repos.files.needing_probe(id, false, u32::MAX)
        {
            let have: HashSet<(PathBuf, String)> = probe_jobs
                .iter()
                .map(|j| (j.dir.clone(), j.name.clone()))
                .collect();
            let (failed, mut rest): (Vec<_>, Vec<_>) = {
                let failed = lock(&self.s.probe_failed);
                left.into_iter()
                    .filter(|f| !have.contains(f))
                    .partition(|(dir, name)| failed.contains(&dir.join(name)))
            };
            if !full_scan {
                rest.truncate(BACKFILL_PROBES as usize);
            }
            let room = (BACKFILL_PROBES as usize).saturating_sub(rest.len());
            rest.extend(failed.into_iter().take(room));
            for (dir, name) in rest {
                if let Some(d) = known.get(dir.as_path()) {
                    dir_ids.entry(dir.clone()).or_insert(d.id);
                    probe_jobs.push(ProbeJob {
                        dir,
                        name,
                        cover_only: false,
                    });
                }
            }
        }

        // Videos without any picture get another try for a frame, a few times per start. Like the
        // two below only in a full scan: one new file must not read hundreds of old ones.
        if full_scan
            && !self.s.cancel.load(Ordering::SeqCst)
            && self.s.thumbs.is_some()
            && self.s.cfg.thumbnails
            && let Ok(left) = repos.files.needing_probe(id, true, u32::MAX)
        {
            let have: HashSet<(PathBuf, String)> = probe_jobs
                .iter()
                .map(|j| (j.dir.clone(), j.name.clone()))
                .collect();
            let mut tried = lock(&self.s.still_tried);
            let mut taken = 0u32;
            for (dir, name) in left {
                if taken >= BACKFILL_PROBES {
                    break;
                }
                let Some(d) = known.get(dir.as_path()) else {
                    continue;
                };
                if have.contains(&(dir.clone(), name.clone())) {
                    continue;
                }
                let tries = tried.entry(dir.join(&name)).or_insert(0);
                if *tries >= STILL_TRIES {
                    continue;
                }
                *tries += 1;
                taken += 1;
                dir_ids.entry(dir.clone()).or_insert(d.id);
                probe_jobs.push(ProbeJob {
                    dir,
                    name,
                    cover_only: true,
                });
            }
        }

        // Tracks whose tags an older version read (no lyrics, no track artist yet) are read
        // again, a batch per scan, with no prompt for a full re-scan.
        if full_scan
            && !self.s.cancel.load(Ordering::SeqCst)
            && let Ok(left) = repos.files.needing_tags(id, TAG_BACKFILL)
        {
            let have: HashSet<(PathBuf, String)> = probe_jobs
                .iter()
                .map(|j| (j.dir.clone(), j.name.clone()))
                .collect();
            for (dir, name) in left {
                if have.contains(&(dir.clone(), name.clone())) {
                    continue;
                }
                let dir_id = dir_ids
                    .get(&dir)
                    .copied()
                    .or_else(|| known.get(dir.as_path()).map(|d| d.id));
                if let Some(d) = dir_id {
                    dir_ids.entry(dir.clone()).or_insert(d);
                    probe_jobs.push(ProbeJob {
                        dir,
                        name,
                        cover_only: false,
                    });
                }
            }
        }

        // Tracks get their embedded cover once they have an item: a small scan those in its own
        // folders, a full one those of earlier scans too (once per start).
        if !self.s.cancel.load(Ordering::SeqCst)
            && self.s.thumbs.is_some()
            && self.s.cfg.thumbnails
            && let Ok(left) = repos.files.needing_cover(id, u32::MAX)
        {
            let here: HashSet<&Path> = walked.listings.iter().map(|l| l.path.as_path()).collect();
            let have: HashSet<(PathBuf, String)> = probe_jobs
                .iter()
                .map(|j| (j.dir.clone(), j.name.clone()))
                .collect();
            let tried = lock(&self.s.cover_tried);
            let mut taken = 0u32;
            for (dir, name) in left {
                if taken >= BACKFILL_PROBES {
                    break;
                }
                if !full_scan && !here.contains(dir.as_path()) {
                    continue;
                }
                if have.contains(&(dir.clone(), name.clone())) || tried.contains(&dir.join(&name)) {
                    continue;
                }
                let dir_id = dir_ids
                    .get(&dir)
                    .copied()
                    .or_else(|| known.get(dir.as_path()).map(|d| d.id));
                if let Some(d) = dir_id {
                    dir_ids.entry(dir.clone()).or_insert(d);
                    probe_jobs.push(ProbeJob {
                        dir,
                        name,
                        cover_only: true,
                    });
                    taken += 1;
                }
            }
        }

        let pending = Pending {
            probe_jobs,
            dir_ids,
            ok_roots,
            added,
            updated,
        };
        if defer_probe {
            return Ok(Some(pending));
        }
        self.finish(pending)?;
        Ok(None)
    }

    /// The first albums of a library nobody has read yet: a short walk in the order of the paths,
    /// so that what comes later adds to it as if all had been read at once. `false`: the run is over.
    fn first_songs(
        &mut self,
        what: &Walk,
        steps: &mut plan::MusicSteps,
        roots: &[(PathBuf, PathBuf)],
        st: &mut Stored,
    ) -> Result<bool> {
        let what = Walk {
            first: Some(plan::FIRST_STEP),
            ..what.clone()
        };
        let mut walked = walk::walk(what, &self.s.cancel, &self.s.reach);
        if walked.cancelled {
            return Ok(true); // the walk after this one says so
        }
        // A file that still grows waits, and so does its folder.
        let mut growing = self.defer_growing(&mut walked, roots);
        growing.extend(self.leave_held_back(&mut walked));
        let growing: HashSet<&Path> = growing.iter().filter_map(|f| f.parent()).collect();
        let failed: HashSet<&Path> = walked.failed.iter().map(PathBuf::as_path).collect();
        let part: Vec<&DirListing> = walked
            .listings
            .iter()
            .filter(|l| !growing.contains(l.path.as_path()) && !failed.contains(l.path.as_path()))
            .collect();
        // The top folder alone says nothing yet, and a drive that turns out to be away must not
        // look like one that was read.
        if !part.iter().any(|l| has_audio(l)) {
            return Ok(true);
        }
        let none = HashMap::new();
        self.store_step(&part, &none, &failed, roots, steps, st)
    }

    /// The changed folders of a music library, a step at a time: read, stored, shown, forgotten.
    /// A scan that is cut short goes on behind the last step. `false`: the run is over.
    #[allow(clippy::too_many_arguments)]
    fn store_songs(
        &mut self,
        changed: &[&DirListing],
        known: &HashMap<&Path, &DirRow>,
        failed: &HashSet<&Path>,
        roots: &[(PathBuf, PathBuf)],
        vanished: bool,
        steps: &mut plan::MusicSteps,
        st: &mut Stored,
    ) -> Result<bool> {
        // Folders with other files than before, or perhaps under another name, come last and
        // together: whether an artist was renamed is seen only when all of the files are read.
        // One that is only read again (new rules, a scan cut short) is like a new one.
        let mut before: Vec<&DirListing> = Vec::new();
        let mut new: Vec<&DirListing> = Vec::new();
        for l in changed {
            let moved = |f: &walk::WalkFile| {
                let files = &self.s.repos.files;
                f.inode != 0
                    && files
                        .find_by_inode(self.lib.id, f.size, f.mtime_ns, f.inode)
                        .is_ok_and(|rows| !rows.is_empty())
            };
            let other = match known.get(l.path.as_path()) {
                Some(d) => !self.same_songs(d.id, l),
                None => vanished && l.files.iter().any(moved),
            };
            if other {
                before.push(l);
            } else {
                new.push(l);
            }
        }
        let songs = |all: &[&DirListing]| -> u64 {
            let audio = |l: &&DirListing| l.files.iter().filter(|f| is_audio(f)).count() as u64;
            all.iter().map(audio).sum()
        };
        let total = songs(changed);
        let mut parts: Vec<&[&DirListing]> = Vec::new();
        let mut from = 0;
        for to in plan::cuts(&new, plan::FIRST_STEP) {
            parts.push(&new[from..to]);
            from = to;
        }
        if !before.is_empty() || parts.is_empty() {
            parts.push(&before);
        }
        let mut done = 0;
        self.set_state(ScanState::Parsing { done, total });
        let last = parts.len() - 1;
        for (i, part) in parts.into_iter().enumerate() {
            let shown = st.added.len();
            if !self.store_step(part, known, failed, roots, steps, st)? {
                return Ok(false);
            }
            if self.report.cancelled {
                break;
            }
            done += songs(part);
            self.set_state(ScanState::Parsing { done, total });
            if i < last && st.added.len() > shown {
                // Lists that are kept for a while are made anew. What is new is announced once,
                // at the end.
                self.s.events.emit(Event::LibraryChanged {
                    added: Vec::new(),
                    removed: Vec::new(),
                    updated: st.added[shown..].iter().take(100).copied().collect(),
                });
            }
        }
        Ok(true)
    }

    /// What was learnt about artists of one name: who the stored ones are, and which folders are
    /// filed under another of them than all that is known now says. Those are read once more right
    /// after this run, or by the next full scan.
    fn settle_artists(&mut self, steps: plan::MusicSteps) -> Result<()> {
        let (fixes, unsettled) = steps.finish();
        for (artist, who) in fixes {
            self.s.repos.items.settle_artist(artist, &who)?;
        }
        if self.settling {
            return Ok(());
        }
        let dirs = &self.s.repos.dirs;
        for path in unsettled {
            let at = DirRef {
                library: self.lib.id,
                abs_path: path,
            };
            let Some(d) = dirs.find(&at)?.filter(|d| d.missing_since.is_none()) else {
                continue;
            };
            let old = engine_domain::READ_BY_OLDER_RULES;
            dirs.upsert(&at, d.parent_id, old, d.mtime_ns, d.num_subdirs, d.seen_at)?;
            self.again.push(at.abs_path);
        }
        Ok(())
    }

    /// Whether the songs of a folder are the ones that were stored.
    fn same_songs(&self, dir: Id, l: &DirListing) -> bool {
        let Ok(rows) = self.s.repos.files.list_dir(dir) else {
            return false;
        };
        let rows: HashMap<&str, (u64, i64)> = rows
            .iter()
            .map(|r| (r.name.as_str(), (r.size, r.mtime_ns)))
            .collect();
        let mut songs = l.files.iter().filter(|f| is_audio(f));
        songs.all(|f| rows.get(f.name.as_str()) == Some(&(f.size, f.mtime_ns)))
    }

    /// Reads the tags of these folders and stores what is in them. `false`: the run is over.
    fn store_step(
        &mut self,
        part: &[&DirListing],
        known: &HashMap<&Path, &DirRow>,
        failed: &HashSet<&Path>,
        roots: &[(PathBuf, PathBuf)],
        steps: &mut plan::MusicSteps,
        st: &mut Stored,
    ) -> Result<bool> {
        let unread = self.read_tags(part, known, roots, st);
        if self.outdated() {
            return Ok(false);
        }
        // Without all tags the names of the files would stand in for them, and stay.
        if self.s.cancel.load(Ordering::SeqCst) {
            self.report.cancelled = true;
            return Ok(true);
        }
        let part: Vec<&DirListing> = part
            .iter()
            .copied()
            .filter(|l| !unread.contains(&l.path))
            .collect();
        self.read_cues(&part, roots);
        let (items, lib, fresh) = (&self.s.repos.items, self.lib.id, st.fresh);
        let look = |key: &str| match fresh {
            true => Ok(Namesakes::default()),
            false => items.namesakes(lib, key),
        };
        let plan = steps.add(&part, &self.tags, &self.cues, &look)?;
        for (artist, who) in &plan.found {
            let (logical, content) = (format!("artist:{who}"), keys::artist_key(who));
            self.s
                .repos
                .items
                .artist_becomes(*artist, &logical, &content)?;
        }
        let going = self.store_part(&part, &plan, known, failed, st, false)?;
        st.done_dirs.extend(part.iter().map(|l| l.path.clone()));
        // Read by now, and for a cover perhaps once more later.
        self.let_go(roots);
        self.tags.clear();
        self.cues = plan::CueInput::default();
        Ok(going)
    }

    /// Lets go of what the system keeps of the files that were read before their plan was made.
    fn let_go(&mut self, roots: &[(PathBuf, PathBuf)]) {
        for (dir, name) in std::mem::take(&mut self.pre_probed).into_keys() {
            if let Some(Some(path)) = ask_inside(self.s, &dir.join(name), roots) {
                crate::forget::forget(&path);
            }
        }
    }

    /// Stores a plan and marks its folders as read. `alone`: it is all of this run, so its
    /// progress is that of the run. `false`: the library changed meanwhile, the run is over.
    fn store_part(
        &mut self,
        part: &[&DirListing],
        plan: &plan::Plan,
        known: &HashMap<&Path, &DirRow>,
        failed: &HashSet<&Path>,
        st: &mut Stored,
        alone: bool,
    ) -> Result<bool> {
        // Reading the tags or pictures before takes long.
        if self.outdated() {
            return Ok(false);
        }
        self.report.unmatched += plan.unmatched;
        self.report.extras_skipped += plan.extras;
        let total = plan.leaves.len() as u64 + plan.containers.len() as u64;
        let mut done = 0;
        if alone {
            self.set_state(ScanState::Parsing { done, total });
        }
        self.persist_containers(plan, known, st)?;
        done += plan.containers.len() as u64;
        if alone {
            self.set_state(ScanState::Parsing { done, total });
        }

        let mut cue_done: Vec<CueMark> = Vec::new();
        let mut remark: Vec<(Id, i64)> = Vec::new();
        // One batch at a time: all of a large library would be in memory three times.
        for leaves in plan.leaves.chunks(self.s.cfg.batch_items.max(1)) {
            if self.outdated() {
                return Ok(false);
            }
            let mut upserts: Vec<ItemUpsert> = Vec::with_capacity(leaves.len());
            let mut of: Vec<&Leaf> = Vec::with_capacity(leaves.len());
            for leaf in leaves {
                if self.s.cancel.load(Ordering::SeqCst) {
                    self.report.cancelled = true;
                    break;
                }
                if let Some(up) = self.leaf_upsert(leaf, known, st, &mut remark)? {
                    upserts.push(up);
                    of.push(leaf);
                }
            }
            match self.s.repos.items.upsert_batch(upserts.clone()) {
                Ok(ids) => self.leaves_stored(&of, &upserts, &ids, known, st, &mut cue_done),
                Err(_) => {
                    // One bad item never stops the scan: retry one by one.
                    for (leaf, one) in of.iter().zip(&upserts) {
                        match self.s.repos.items.upsert_batch(vec![one.clone()]) {
                            Ok(ids) => self.leaves_stored(
                                &[*leaf],
                                std::slice::from_ref(one),
                                &ids,
                                known,
                                st,
                                &mut cue_done,
                            ),
                            Err(e) => {
                                self.error(format!("{}: {e}", one.title));
                                self.report.stats.unreadable += 1;
                                let dirs = one.files.iter().map(|f| f.dir.abs_path.clone());
                                st.failed_dirs.extend(dirs);
                            }
                        }
                    }
                }
            }
            if self.report.cancelled {
                break;
            }
            done += leaves.len() as u64;
            if alone {
                self.set_state(ScanState::Parsing { done, total });
            }
        }
        let complete = !self.report.cancelled && st.failed_dirs.is_empty();
        self.store_cue_tracks(&cue_done, st.fresh, complete);
        self.hide_empty_stand_in_seasons(plan, &st.containers);
        self.persist_extras(plan, known, &mut remark, st)?;
        for (file_id, at) in remark {
            let _ = self.s.repos.files.mark_unreadable(file_id, at);
        }
        // Stopped in between: a folder that counts as read would never be looked at again, and
        // what is missing of it stays missing.
        if !self.report.cancelled {
            self.persist_dirs(part, failed, st)?;
        }
        Ok(true)
    }

    /// What belongs to tracks and books beside their items, and the count.
    fn leaves_stored(
        &mut self,
        leaves: &[&Leaf],
        upserts: &[ItemUpsert],
        ids: &[Id],
        known: &HashMap<&Path, &DirRow>,
        st: &mut Stored,
        cue_done: &mut Vec<CueMark>,
    ) {
        self.count_ids(upserts, ids, known, &mut st.added, &mut st.updated);
        for ((leaf, up), id) in leaves.iter().zip(upserts).zip(ids) {
            if let Some(m) = &leaf.book {
                self.store_book_meta(*id, m);
            }
            if leaf.kind != ItemKind::Track {
                continue;
            }
            // A new track has no lyrics until somebody says so.
            if (leaf.has_lyrics || up.existing.is_some())
                && let Err(e) = self.s.repos.items.set_has_lyrics(*id, leaf.has_lyrics)
            {
                tracing::warn!(item = %id, error = %e, "lyrics flag not stored");
            }
            cue_done.push((*id, leaf.content.clone(), leaf.cue.clone()));
        }
    }

    /// Cue sheet tracks: each names the file of the first slice of its sheet and its cut. A track
    /// that is no slice (any more) loses an old cut; a fresh library has none to lose.
    fn store_cue_tracks(&mut self, done: &[CueMark], fresh: bool, complete: bool) {
        if !fresh && complete {
            self.drop_stale_cue_tracks(done);
        }
        let by_content: HashMap<&str, Id> = done
            .iter()
            .filter(|d| d.2.is_some())
            .map(|d| (d.1.as_str(), d.0))
            .collect();
        for (id, _, cue) in done {
            let slice = match cue {
                Some(c) => {
                    let Some(anchor) = by_content.get(c.anchor.as_str()) else {
                        continue;
                    };
                    Some(engine_domain::CueSlice {
                        anchor: *anchor,
                        offset_ms: c.offset_ms,
                        duration_ms: c.duration_ms,
                    })
                }
                None if !fresh => None,
                None => continue,
            };
            if let Err(e) = self.s.repos.items.set_cue_track(*id, slice) {
                tracing::warn!(item = %id, error = %e, "cue track not stored");
                self.error(format!("cue track of {id} not stored: {e}"));
            }
        }
    }

    /// Tracks cut from a file by an older sheet that the new plan no longer holds (the sheet was
    /// deleted or lists fewer tracks, the audio file stays): they lose their cut and go missing
    /// like the items of a deleted file. Only tracks 2..N can be such; track 1 owns the file row
    /// and is in `done`.
    fn drop_stale_cue_tracks(&mut self, done: &[CueMark]) {
        let repos = self.s.repos.clone();
        let planned: HashSet<Id> = done.iter().map(|d| d.0).collect();
        let tracks: Vec<Id> = done.iter().map(|d| d.0).collect();
        let Ok(old) = repos.items.cue_tracks(&tracks) else {
            return;
        };
        let files: BTreeSet<Id> = old.values().map(|c| c.file_id).collect();
        let mut stale: Vec<Id> = Vec::new();
        for file in files {
            for item in repos.items.cue_items_of_file(file).unwrap_or_default() {
                if !planned.contains(&item) {
                    stale.push(item);
                }
            }
        }
        for id in &stale {
            if let Err(e) = repos.items.set_cue_track(*id, None) {
                tracing::warn!(item = %id, error = %e, "stale cue track not dropped");
                self.error(format!("stale cue track of {id} not dropped: {e}"));
            }
        }
        if !stale.is_empty() {
            if let Err(e) = repos.items.mark_missing(&stale, self.now) {
                self.error(format!("stale cue tracks not marked missing: {e}"));
            }
            self.report.stats.missing += stale.len() as u64;
        }
    }

    /// Author, narrator, series and ids of a book just stored.
    fn store_book_meta(&mut self, id: Id, m: &engine_domain::BookMeta) {
        if let Err(e) = self.s.repos.items.set_book_meta(id, m) {
            tracing::warn!(item = %id, error = %e, "book fields not stored");
            self.error(format!("book fields of {id} not stored: {e}"));
        }
    }

    /// P2b and P3: probe new or changed files, then reconcile.
    fn finish(&mut self, pending: Pending) -> Result<()> {
        let repos = self.s.repos.clone();
        let id = self.lib.id;
        let Pending {
            probe_jobs,
            dir_ids,
            ok_roots,
            added,
            updated,
        } = pending;
        // P2b: probe new or changed files.
        let n = probe_jobs.len() as u64;
        self.set_state(ScanState::Probing { done: 0, total: n });
        if !self.outdated() {
            self.probe_all(&probe_jobs, &dir_ids, &ok_roots);
        }
        self.let_go(&ok_roots);
        if self.s.cancel.load(Ordering::SeqCst) {
            self.report.cancelled = true;
        }

        // P3: reconcile.
        self.set_state(ScanState::Reconciling);
        if !self.outdated() && !self.report.cancelled {
            let _ = repos.libraries.set_last_scan(id, now_ms());
        }
        self.report.stats.ms = self.t0.elapsed().as_millis() as u64;
        self.report.stats.whole_at = match &self.lib.state {
            _ if self.whole => Some(now_ms()),
            ScanState::Done { stats } if !self.full => stats.whole_at,
            _ => None,
        };
        let stats = match &self.lib.state {
            // This run is the end of the one before it, which says what was seen.
            ScanState::Done { stats } if self.settling => stats.clone(),
            _ => self.report.stats.clone(),
        };
        self.set_state(ScanState::Done { stats });
        let removed = std::mem::take(&mut self.hidden);
        if !(added.is_empty() && updated.is_empty() && removed.is_empty()) {
            self.s.events.emit(Event::LibraryChanged {
                added,
                removed,
                updated,
            });
        }
        Ok(())
    }

    /// Tags of every audio file in the changed folders: stored ones for unchanged files, a header
    /// read now for new or changed ones (kept in `pre_probed`, so the probe step skips them).
    /// Returns the folders whose drive gave no answer: they are left as they are. A folder with a
    /// file that could not be read this once is stored and read again by the next scan.
    fn read_tags(
        &mut self,
        listings: &[&DirListing],
        known: &HashMap<&Path, &DirRow>,
        roots: &[(PathBuf, PathBuf)],
        st: &mut Stored,
    ) -> HashSet<PathBuf> {
        let s = self.s;
        let mut todo: Vec<(PathBuf, String)> = Vec::new();
        for l in listings {
            for f in l
                .files
                .iter()
                .filter(|f| f.kind == swiftly_naming::FileKind::Audio)
            {
                let key = (l.path.clone(), f.name.clone());
                let row = known
                    .get(l.path.as_path())
                    .and_then(|d| s.repos.files.find_by_dir_name(d.id, &f.name).ok().flatten());
                if let Some(r) = row
                    && r.size == f.size
                    && r.mtime_ns == f.mtime_ns
                    && r.probe_tier >= 2
                    && let Ok(Some(info)) = s.repos.files.media_info(r.id)
                {
                    if let Some(ms) = info.duration_ms {
                        self.cues.durations.insert(key.clone(), ms);
                    }
                    if let Some(t) = info.tags {
                        self.tags.insert(key, t);
                    }
                    continue;
                }
                todo.push(key);
            }
        }
        let found: Mutex<Vec<((PathBuf, String), engine_domain::Tier1Info)>> =
            Mutex::new(Vec::new());
        let away: Mutex<HashSet<PathBuf>> = Mutex::default();
        let again: Mutex<HashSet<PathBuf>> = Mutex::default();
        self.each_job(todo.len(), |i| {
            let (dir, name) = &todo[i];
            let at = dir.join(name);
            let Some(inside) = ask_inside(s, &at, roots) else {
                lock(&away).insert(dir.clone());
                return;
            };
            let drive = s.reach.drive(&at, root_of(&at, roots));
            let Some(path) = inside else {
                // The folder of a drive that is gone is there and empty. A link that leads out of
                // the library keeps its name.
                let link = at.clone();
                if s.reach.ask(&drive, move || link.canonicalize().is_ok()) != Some(true) {
                    lock(&away).insert(dir.clone());
                }
                return;
            };
            let mut probed = s.probe.probe(&path, s.cfg.budget);
            let mut looked = Look::Reads;
            if probed.is_err() {
                // The tool says "broken" about a file on a drive that is gone, too. And nobody
                // starts another one for a file that does not even give its first byte.
                let file = path.clone();
                match s.reach.ask(&drive, move || look(&file)) {
                    None | Some(Look::Gone) => {
                        lock(&away).insert(dir.clone());
                        return;
                    }
                    // One bad spot on a disk, or all of it: that shows with the next scan.
                    Some(Look::Broken) if lock(&s.tags_failed).insert(at.clone()) => {
                        lock(&away).insert(dir.clone());
                        return;
                    }
                    Some(l) => looked = l,
                }
                // A sleeping disk needs its time once.
                if looked == Look::Reads {
                    probed = s.probe.probe(&path, s.cfg.budget);
                }
            }
            match (probed, looked) {
                (Ok(info), _) => lock(&found).push(((dir.clone(), name.clone()), info)),
                (Err(_), Look::Broken) | (Err(ProbeError::Io), Look::Reads) => {
                    lock(&again).insert(dir.clone());
                }
                (Err(ProbeError::OverBudget), _) | (Err(_), Look::Refused) => {
                    if lock(&s.tags_failed).insert(at) {
                        lock(&again).insert(dir.clone());
                    }
                }
                (Err(_), _) => {} // no tags to be had: its name has to do
            }
        });
        st.failed_dirs
            .extend(again.into_inner().unwrap_or_else(|p| p.into_inner()));
        let away = away.into_inner().unwrap_or_else(|p| p.into_inner());
        for dir in &away {
            self.error(format!("{} does not answer", dir.display()));
        }
        self.away.extend(away.iter().cloned());
        for (key, info) in found.into_inner().unwrap_or_default() {
            if let Some(ms) = info.duration_ms {
                self.cues.durations.insert(key.clone(), ms);
            }
            if let Some(t) = &info.tags {
                self.tags.insert(key.clone(), t.clone());
            }
            self.pre_probed.insert(key, info);
        }
        away
    }

    /// The playlist files (`.m3u`, `.m3u8`) of the walked folders, read and matched to tracks by
    /// path: a line is the track whose file lies at that path (relative to the list's folder, or
    /// absolute inside a library root); a line that finds none is counted, not made up. The lists
    /// are matched against the stored files, so a list whose tracks lie in folders that did not
    /// change still finds them. Only written when a list differs from the stored one. When the
    /// walk was whole, lists whose file is gone are removed.
    fn store_tree_playlists(
        &mut self,
        listings: &[DirListing],
        roots: &[(PathBuf, PathBuf)],
        replace_all: bool,
    ) {
        let repos = self.s.repos.clone();
        let lib = self.lib.id;
        let is_list = |name: &str| {
            name.rsplit_once('.').is_some_and(|(_, e)| {
                e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8")
            })
        };
        let mut dir_ids: HashMap<PathBuf, Option<Id>> = HashMap::new();
        let mut lists: Vec<engine_domain::TreePlaylist> = Vec::new();
        for l in listings {
            for f in l.files.iter().filter(|f| is_list(&f.name)) {
                if self.s.cancel.load(Ordering::SeqCst) {
                    return;
                }
                let file = l.path.join(&f.name);
                if f.size > engine_media::m3u::MAX_M3U_BYTES as u64 {
                    self.error(format!("{}: playlist is too large, skipped", f.name));
                    continue;
                }
                let Some(bytes) = read_inside(self.s, &file, roots) else {
                    continue;
                };
                let Some(rel) = roots.iter().find_map(|(c, _)| file.strip_prefix(c).ok()) else {
                    continue;
                };
                let mut tracks: Vec<Id> = Vec::new();
                let mut missing = 0u32;
                for entry in engine_media::m3u::parse(&bytes) {
                    let hit = lexical_join(&l.path, &entry)
                        .filter(|t| roots.iter().any(|(c, _)| t.starts_with(c)))
                        .and_then(|t| {
                            let name = t.file_name()?.to_str()?.to_owned();
                            Some((t.parent()?.to_path_buf(), name))
                        })
                        .and_then(|(dir, name)| {
                            let dir_id = *dir_ids.entry(dir.clone()).or_insert_with(|| {
                                repos
                                    .dirs
                                    .find(&DirRef {
                                        library: lib,
                                        abs_path: dir,
                                    })
                                    .ok()
                                    .flatten()
                                    .map(|d| d.id)
                            });
                            repos.files.find_by_dir_name(dir_id?, &name).ok().flatten()
                        })
                        .filter(|r| r.missing_since.is_none() && r.kind == FileKind::Audio)
                        .and_then(|r| r.item_id);
                    match hit {
                        Some(id) => tracks.push(id),
                        None => missing += 1,
                    }
                }
                self.report.playlists += 1;
                self.report.playlist_lines_missing += u64::from(missing);
                lists.push(engine_domain::TreePlaylist {
                    rel_path: rel.to_string_lossy().into_owned(),
                    name: f
                        .name
                        .rsplit_once('.')
                        .map_or(f.name.as_str(), |x| x.0)
                        .to_owned(),
                    tracks,
                    missing,
                });
            }
        }
        let stored = repos.items.tree_playlists(lib).unwrap_or_default();
        let same = lists.iter().all(|l| stored.iter().any(|s| &s.list == l));
        let gone = replace_all
            && stored
                .iter()
                .any(|s| !lists.iter().any(|l| l.rel_path == s.list.rel_path));
        if same && !gone {
            return;
        }
        if let Err(e) = repos
            .items
            .set_tree_playlists(lib, lists, replace_all, self.now)
        {
            tracing::warn!(error = %e, "playlist files not stored");
            self.error(format!("playlist files not stored: {e}"));
        }
    }

    /// The cue sheets in the changed folders, parsed. Only a folder that holds both a sheet and
    /// an audio file is read; a sheet is read through the same root check as every media file.
    fn read_cues(&mut self, listings: &[&DirListing], roots: &[(PathBuf, PathBuf)]) {
        for l in listings {
            if !l
                .files
                .iter()
                .any(|f| f.kind == swiftly_naming::FileKind::Audio)
            {
                continue;
            }
            for f in l.files.iter().filter(|f| {
                f.name
                    .rsplit_once('.')
                    .is_some_and(|(_, e)| e.eq_ignore_ascii_case("cue"))
            }) {
                if f.size > engine_media::cue::MAX_CUE_BYTES as u64 {
                    continue;
                }
                let Some(bytes) = read_inside(self.s, &l.path.join(&f.name), roots) else {
                    continue;
                };
                self.cues.sheets.insert(
                    (l.path.clone(), f.name.clone()),
                    engine_media::cue::parse(&bytes),
                );
            }
        }
    }

    /// EXIF of every photo in the changed folders: stored for unchanged files, a header read now
    /// (one small read, no decoding, no ffprobe) for new or changed ones. The result goes to
    /// `pre_probed`, so the probe pass never opens a photo.
    fn read_exif(
        &mut self,
        listings: &[&DirListing],
        known: &HashMap<&Path, &DirRow>,
        roots: &[(PathBuf, PathBuf)],
    ) {
        let s = self.s;
        for l in listings {
            for f in l
                .files
                .iter()
                .filter(|f| f.kind == swiftly_naming::FileKind::Image)
            {
                if self.s.cancel.load(Ordering::SeqCst) {
                    return;
                }
                let key = (l.path.clone(), f.name.clone());
                let row = known
                    .get(l.path.as_path())
                    .and_then(|d| s.repos.files.find_by_dir_name(d.id, &f.name).ok().flatten());
                if let Some(r) = row
                    && r.size == f.size
                    && r.mtime_ns == f.mtime_ns
                    && r.probe_tier >= 2
                    && let Ok(Some(info)) = s.repos.files.media_info(r.id)
                {
                    if let Some(x) = info.tags.and_then(|t| t.exif) {
                        self.exif.insert(key, x);
                    }
                    continue;
                }
                let x = read_there(s, &l.path.join(&f.name), roots, |path| {
                    engine_media::exif::read_photo(path).unwrap_or_default()
                });
                let Some(x) = x else {
                    continue;
                };
                let mut info = engine_domain::Tier1Info {
                    container: f
                        .name
                        .rsplit_once('.')
                        .map(|(_, e)| e.to_ascii_lowercase())
                        .unwrap_or_default(),
                    ..Default::default()
                };
                info.streams.push(engine_domain::StreamRow {
                    kind: Some(engine_domain::StreamKind::Video),
                    width: x.width,
                    height: x.height,
                    is_default: true,
                    ..Default::default()
                });
                info.tags = Some(engine_domain::MusicTags {
                    exif: Some(x.clone()),
                    ..Default::default()
                });
                self.exif.insert(key.clone(), x);
                self.pre_probed.insert(key, info);
            }
        }
    }

    /// A photo's own file is its Primary image: the image service renders the sizes clients ask
    /// for (and warms them in the idle window), so a grid never loads the original. HEIC and HEIF
    /// the resizer cannot decode: ffmpeg makes one upright JPEG preview under the cache dir and
    /// that is the Primary image (no ffmpeg, no preview, no image).
    fn photo_images(&self, chunk: &[ItemUpsert], ids: &[Id]) {
        for (up, id) in chunk.iter().zip(ids) {
            if up.kind != ItemKind::Photo {
                continue;
            }
            let Some(f) = up.files.first() else { continue };
            let ext = f.name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            let heif = matches!(ext.as_str(), "heic" | "heif");
            if !heif && !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif") {
                continue;
            }
            let tag = format!("{}-{}", f.size, f.mtime_ns);
            let orig = f.dir.abs_path.join(&f.name);
            // A renamed photo is its own picture under the new path.
            let have = self
                .s
                .repos
                .images
                .list(ImageOwner::Item, *id)
                .is_ok_and(|v| {
                    v.iter().any(|i| {
                        i.kind == "primary" && i.tag == tag && (heif || Path::new(&i.path) == orig)
                    })
                });
            if have {
                continue;
            }
            let x = self.exif.get(&(f.dir.abs_path.clone(), f.name.clone()));
            let (path, width, height) = if heif {
                match heif_preview(self.s, &orig, *id) {
                    Some(p) => {
                        let d = engine_media::exif::read_photo(&p);
                        (
                            p,
                            d.as_ref().and_then(|d| d.width),
                            d.as_ref().and_then(|d| d.height),
                        )
                    }
                    None => continue,
                }
            } else {
                // The size of the picture as it is served: upright, like the image route.
                let (w, h) = (x.and_then(|x| x.width), x.and_then(|x| x.height));
                if x.and_then(|x| x.orientation).is_some_and(|o| o >= 5) {
                    (orig, h, w)
                } else {
                    (orig, w, h)
                }
            };
            let _ = self.s.repos.images.set(ImageRow {
                id: fresh_id(),
                owner: ImageOwner::Item,
                owner_id: *id,
                kind: "primary".to_owned(),
                idx: 0,
                source: "local".to_owned(),
                path: path.to_string_lossy().into_owned(),
                width,
                height,
                blurhash: None,
                dominant_rgb: None,
                tag,
                fetched_at: self.now,
            });
        }
    }

    /// Genres from the tags go to the metadata store of each stored track.
    fn apply_genres(&self, chunk: &[ItemUpsert], ids: &[Id]) {
        let Some(meta) = &self.s.meta else { return };
        for (up, id) in chunk.iter().zip(ids) {
            let Some(f) = up.files.first() else { continue };
            let Some(t) = self.tags.get(&(f.dir.abs_path.clone(), f.name.clone())) else {
                continue;
            };
            if t.genres.is_empty() {
                continue;
            }
            let patch = engine_domain::MetaPatch {
                genres: Some(t.genres.clone()),
                ..Default::default()
            };
            let _ = meta.apply_meta(*id, patch, self.now);
        }
    }

    fn count_ids(
        &mut self,
        chunk: &[ItemUpsert],
        ids: &[Id],
        known: &HashMap<&Path, &DirRow>,
        added: &mut Vec<Id>,
        updated: &mut Vec<Id>,
    ) {
        self.apply_genres(chunk, ids);
        self.photo_images(chunk, ids);
        for (up, id) in chunk.iter().zip(ids) {
            if up.existing.is_none() {
                self.report.stats.items_added += 1;
                self.created.insert(*id);
                if self.lay_there(up, known) {
                    updated.push(*id);
                } else {
                    added.push(*id);
                }
            } else {
                self.report.stats.items_updated += 1;
                updated.push(*id);
            }
        }
    }

    /// Whether every file of a new entry lay there when the library was last read: newer rules read
    /// its folder once more and see it now. Nobody is told of a new title then.
    fn lay_there(&self, up: &ItemUpsert, known: &HashMap<&Path, &DirRow>) -> bool {
        let Some(last) = self.lib.last_scan_at else {
            return false;
        };
        !up.files.is_empty()
            && up.files.iter().all(|f| {
                known
                    .get(f.dir.abs_path.as_path())
                    .is_some_and(|d| d.fingerprint == engine_domain::READ_BY_OLDER_RULES)
                    && f.mtime_ns / 1_000_000 < last
            })
    }

    /// SCAN-15: files modified a moment ago are looked at twice, `stable_interval` apart. A file
    /// that changed in between is taken out of this scan (it comes with the next one) and never
    /// counts as vanished. Returns the full paths of the deferred files.
    fn defer_growing(
        &mut self,
        walked: &mut WalkResult,
        roots: &[(PathBuf, PathBuf)],
    ) -> HashSet<PathBuf> {
        let cfg = &self.s.cfg;
        let mut deferred = HashSet::new();
        if cfg.stable_interval.is_zero() {
            return deferred;
        }
        let window = i64::try_from(cfg.stable_window.as_nanos()).unwrap_or(i64::MAX);
        let now_ns = self.now.saturating_mul(1_000_000);
        let trusted: Vec<PathBuf> = self
            .s
            .trust_stable
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect();
        let young = |f: &walk::WalkFile| now_ns.saturating_sub(f.mtime_ns) < window;
        // A file the download app reported is complete; its neighbours still wait.
        let waits = |dir: &Path, f: &walk::WalkFile| {
            young(f) && !trusted.iter().any(|t| dir.join(&f.name).starts_with(t))
        };
        if !walked
            .listings
            .iter()
            .any(|l| l.files.iter().any(|f| waits(&l.path, f)))
        {
            return deferred;
        }
        std::thread::sleep(cfg.stable_interval);
        for l in &mut walked.listings {
            let before = l.files.len();
            l.files.retain(|f| {
                if !waits(&l.path, f) {
                    return true;
                }
                let at = l.path.join(&f.name);
                let drive = self.s.reach.drive(&at, root_of(&at, roots));
                let now = self.s.reach.ask(&drive, move || {
                    let meta = std::fs::metadata(at).ok()?;
                    Some((meta.len(), walk::mtime_ns(&meta)))
                });
                let same = now.flatten() == Some((f.size, f.mtime_ns));
                if !same {
                    deferred.insert(l.path.join(&f.name));
                }
                same
            });
            if l.files.len() != before {
                // The stored fingerprint must differ from the next walk's, which has the file.
                l.fingerprint = walk::fingerprint(&l.files, l.subdirs);
            }
        }
        deferred
    }

    /// Takes out what somebody still decides on ([`crate::Scanner::with_held_back`]). Never counts as vanished either.
    fn leave_held_back(&self, walked: &mut WalkResult) -> HashSet<PathBuf> {
        let mut out = HashSet::new();
        let Some(held) = self
            .s
            .held_back
            .as_ref()
            .filter(|_| self.lib.kind == engine_domain::LibraryKind::Music)
        else {
            return out;
        };
        for l in &mut walked.listings {
            let before = l.files.len();
            l.files.retain(|f| {
                let at = l.path.join(&f.name);
                let wait = f.kind == swiftly_naming::FileKind::Audio && held(&at);
                if wait {
                    out.insert(at);
                }
                !wait
            });
            if l.files.len() != before {
                // The stored fingerprint must differ from that of the walk that has the file.
                l.fingerprint = walk::fingerprint(&l.files, l.subdirs);
            }
        }
        out
    }

    /// Known live files that are no longer on disk, and known folders that are gone. Only
    /// folders inside the scanned region count; an unreadable folder keeps its files (SCAN-22).
    fn find_vanished(
        &mut self,
        known_dirs: &[DirRow],
        walked: &WalkResult,
        starts: &[Start],
        deleted: &[PathBuf],
        deferred: &HashSet<PathBuf>,
    ) -> Result<(Vec<FileRow>, Vec<Id>)> {
        let repos = self.s.repos.clone();
        let listed: HashMap<&Path, &DirListing> = walked
            .listings
            .iter()
            .map(|l| (l.path.as_path(), l))
            .collect();
        let failed: HashSet<&Path> = walked.failed.iter().map(PathBuf::as_path).collect();
        let in_region = |p: &Path| {
            starts.iter().any(|s| {
                if s.recursive {
                    p.starts_with(&s.path)
                } else {
                    p == s.path
                }
            }) || deleted.iter().any(|d| p.starts_with(d))
        };
        let mut vanished = Vec::new();
        let mut gone = Vec::new();
        for d in known_dirs {
            if !in_region(&d.path) {
                continue;
            }
            match listed.get(d.path.as_path()) {
                Some(l) => {
                    if failed.contains(d.path.as_path()) {
                        continue;
                    }
                    if l.fingerprint == d.fingerprint && d.missing_since.is_none() {
                        continue;
                    }
                    let names: HashSet<&str> = l.files.iter().map(|f| f.name.as_str()).collect();
                    for row in repos.files.list_dir(d.id)? {
                        if row.missing_since.is_none()
                            && !names.contains(row.name.as_str())
                            && !deferred.contains(&d.path.join(&row.name))
                        {
                            vanished.push(row);
                        }
                    }
                }
                None => {
                    if d.path.ancestors().any(|a| failed.contains(a)) {
                        continue;
                    }
                    for row in repos.files.list_dir(d.id)? {
                        if row.missing_since.is_none() {
                            vanished.push(row);
                        }
                    }
                    if d.missing_since.is_none() {
                        gone.push(d.id);
                    }
                }
            }
        }
        Ok((vanished, gone))
    }

    /// Series/artists first, then seasons/albums.
    fn persist_containers(
        &mut self,
        plan: &plan::Plan,
        known: &HashMap<&Path, &DirRow>,
        st: &mut Stored,
    ) -> Result<()> {
        let repos = self.s.repos.clone();
        let fresh = st.fresh;
        let ids = &mut st.containers;
        // Photo albums nest as deep as the folders: one layer per depth, parents first.
        let parent_of: HashMap<&str, Option<&str>> = plan
            .containers
            .iter()
            .map(|c| (c.content.as_str(), c.parent.as_deref()))
            .collect();
        // The leaves below each container, for a container whose name is new.
        let mut below: HashMap<&str, Vec<&Leaf>> = HashMap::new();
        if !fresh {
            for l in &plan.leaves {
                let mut at = l.parent.as_deref();
                for _ in 0..64 {
                    let Some(p) = at else { break };
                    below.entry(p).or_default().push(l);
                    at = parent_of.get(p).copied().flatten();
                }
            }
        }
        st.planned
            .extend(plan.containers.iter().map(|c| c.logical.clone()));
        let planned = &st.planned;
        let mut renamed: HashSet<Id> = HashSet::new();
        let depth = |c: &plan::Container| {
            let mut d = 0usize;
            let mut at = c.parent.as_deref();
            while let Some(p) = at {
                d += 1;
                at = parent_of.get(p).copied().flatten();
                if d > 64 {
                    break;
                }
            }
            d
        };
        let max_album_depth = plan
            .containers
            .iter()
            .filter(|c| matches!(c.kind, ItemKind::PhotoAlbum | ItemKind::Folder))
            .map(depth)
            .max();
        let mut layers: Vec<(Vec<ItemKind>, Option<usize>)> = vec![
            (vec![ItemKind::Series, ItemKind::Artist], None),
            (vec![ItemKind::Season, ItemKind::Album], None),
        ];
        layers.extend(
            (0..=max_album_depth.unwrap_or(0))
                .filter(|_| max_album_depth.is_some())
                .map(|d| (vec![ItemKind::PhotoAlbum, ItemKind::Folder], Some(d))),
        );
        for (layer, at_depth) in layers {
            let mut batch: Vec<ItemUpsert> = Vec::new();
            let mut keys_of: Vec<String> = Vec::new();
            for c in plan
                .containers
                .iter()
                .filter(|c| layer.contains(&c.kind) && at_depth.is_none_or(|d| depth(c) == d))
            {
                let mut existing = None;
                if let Some(id) = ids.get(&c.content) {
                    // An earlier part made it, and this one knows more about it.
                    if !self.created.contains(id) {
                        continue;
                    }
                    existing = Some(*id);
                } else if !fresh {
                    let cands = self.find_by_logical(&c.logical, c.legacy.as_deref())?;
                    if let Some(alive) = cands.iter().find(|x| x.has_live_file) {
                        ids.insert(c.content.clone(), alive.id);
                        continue;
                    }
                    if cands.len() == 1 {
                        existing = Some(cands[0].id);
                    }
                    if cands.is_empty()
                        && let Some(leaves) = below.get(c.content.as_str())
                        && let Some(old) = self.old_container(c, leaves, known)?
                        && !planned.contains(&old.logical_key)
                        && renamed.insert(old.id)
                    {
                        existing = Some(old.id);
                    }
                }
                let parent = c
                    .parent
                    .as_ref()
                    .and_then(|p| ids.get(p))
                    .map(|id| ParentRef::Existing(*id));
                batch.push(ItemUpsert {
                    library: self.lib.id,
                    kind: c.kind,
                    parent,
                    existing,
                    logical_key: c.logical.clone(),
                    content_key: c.content.clone(),
                    title: c.title.clone(),
                    original_title: None,
                    sort_title: keys::sort_title(&c.title),
                    year: c.year,
                    premiere_at: None,
                    numbers: c.numbers,
                    confidence: engine_domain::Confidence::Strict,
                    provider_ids: c.provider_ids.clone(),
                    files: Vec::new(),
                });
                keys_of.push(c.content.clone());
            }
            for (chunk, keys) in batch
                .chunks(self.s.cfg.batch_items.max(1))
                .zip(keys_of.chunks(self.s.cfg.batch_items.max(1)))
            {
                let out = repos.items.upsert_batch(chunk.to_vec())?;
                for ((up, key), id) in chunk.iter().zip(keys).zip(out) {
                    ids.insert(key.clone(), id);
                    if up.existing.is_none() {
                        self.report.stats.items_added += 1;
                        self.created.insert(id);
                        st.added.push(id);
                    }
                }
            }
        }
        Ok(())
    }

    /// The row of a file found on disk: by its place, else the one that vanished elsewhere.
    fn stored_file(
        &self,
        lf: &plan::LeafFile,
        known: &HashMap<&Path, &DirRow>,
    ) -> Result<Option<FileRow>> {
        let files = &self.s.repos.files;
        let f = &lf.file;
        if let Some(d) = known.get(lf.dir.as_path())
            && let Some(row) = files.find_by_dir_name(d.id, &f.name)?
        {
            return Ok(Some(row));
        }
        if f.inode == 0 {
            return Ok(None);
        }
        let mut rows = files.find_by_inode(self.lib.id, f.size, f.mtime_ns, f.inode)?;
        Ok((rows.len() == 1).then(|| rows.remove(0)))
    }

    /// The entry of a container under its old name (a renamed series folder, a retagged album):
    /// the one container that held the same files and keeps no other. Reused, it keeps its
    /// favourites, collections, hand edits and pictures.
    fn old_container(
        &self,
        c: &plan::Container,
        leaves: &[&Leaf],
        known: &HashMap<&Path, &DirRow>,
    ) -> Result<Option<engine_domain::ItemRow>> {
        if !matches!(
            c.kind,
            ItemKind::Series
                | ItemKind::Season
                | ItemKind::Artist
                | ItemKind::Album
                | ItemKind::PhotoAlbum
        ) {
            return Ok(None);
        }
        let items = &self.s.repos.items;
        let mut moved: HashSet<Id> = HashSet::new();
        let mut old: Option<engine_domain::ItemRow> = None;
        // Direct parent -> the container of this kind above it.
        let mut above: HashMap<Id, Option<Id>> = HashMap::new();
        for leaf in leaves {
            // Folders nest: only the pictures of the folder itself speak for it.
            if c.kind == ItemKind::PhotoAlbum && leaf.parent.as_deref() != Some(c.content.as_str())
            {
                continue;
            }
            for lf in &leaf.files {
                let Some(row) = self.stored_file(lf, known)? else {
                    continue;
                };
                let Some(item) = row.item_id.map(|i| items.by_id(i)).transpose()?.flatten() else {
                    continue;
                };
                // Another file under a used name is no rename.
                let same = row.size == lf.file.size && row.mtime_ns == lf.file.mtime_ns;
                if !same && keys::norm(&item.title) != keys::norm(&leaf.title) {
                    continue;
                }
                let Some(direct) = item.parent_id else {
                    continue;
                };
                moved.insert(item.id);
                let found = if let Some(f) = above.get(&direct) {
                    *f
                } else {
                    let mut at = Some(direct);
                    let mut found = None;
                    for _ in 0..8 {
                        let Some(p) = at.map(|i| items.by_id(i)).transpose()?.flatten() else {
                            break;
                        };
                        // An album filed under another artist by hand says nothing about its tags.
                        if c.kind == ItemKind::Artist
                            && p.locked_fields
                                .iter()
                                .any(|f| f == engine_domain::meta::field::ALBUM_ARTIST)
                        {
                            return Ok(None);
                        }
                        if p.kind == c.kind {
                            found = Some(p.id);
                            break;
                        }
                        at = p.parent_id;
                    }
                    above.insert(direct, found);
                    found
                };
                match (old.as_ref().map(|o| o.id), found) {
                    (_, None) => {}
                    (Some(a), Some(b)) if a == b => {}
                    (Some(_), Some(_)) => return Ok(None),
                    (None, Some(id)) => old = items.by_id(id)?,
                }
            }
        }
        let Some(old) = old else { return Ok(None) };
        let season = |n: Option<engine_domain::Numbers>| n.and_then(|n| n.season);
        if c.kind == ItemKind::Season && season(c.numbers) != season(old.numbers) {
            return Ok(None);
        }
        // The same songs under quite another artist are that artist's.
        if c.kind == ItemKind::Artist {
            let (a, b) = (keys::norm(&c.title), keys::norm(&old.title));
            if !a.contains(&b) && !b.contains(&a) {
                return Ok(None);
            }
        }
        let mut q = ItemQuery {
            library: Some(self.lib.id),
            parent: Some(old.id),
            recursive: true,
            kinds: ItemKind::ALL
                .iter()
                .copied()
                .filter(|k| !k.is_container() && *k != ItemKind::Extra)
                .collect(),
            hide_missing: true,
            skip_total: true,
            limit: ItemQuery::MAX_LIMIT,
            ..ItemQuery::default()
        };
        loop {
            let page = items.query(&q)?.items;
            let stays = page.iter().any(|i| {
                !moved.contains(&i.id) && i.files.iter().any(|f| f.missing_since.is_none())
            });
            if stays {
                return Ok(None);
            }
            if page.len() < ItemQuery::MAX_LIMIT as usize {
                return Ok(Some(old));
            }
            q.start += ItemQuery::MAX_LIMIT;
        }
    }

    /// A season made only for stand-in episodes (absolute number, no season in the name) stays
    /// hidden when every one of them was mapped to another season.
    fn hide_empty_stand_in_seasons(&self, plan: &plan::Plan, ids: &HashMap<String, Id>) {
        let repos = self.s.repos.clone();
        // Season -> whether all of its episodes are stand-ins.
        let mut only: HashMap<&str, bool> = HashMap::new();
        for l in plan.leaves.iter().filter(|l| l.kind == ItemKind::Episode) {
            if let Some(p) = l.parent.as_deref() {
                *only.entry(p).or_insert(true) &= l.numbers.is_some_and(|n| n.abs_provisional);
            }
        }
        for c in plan
            .containers
            .iter()
            .filter(|c| c.kind == ItemKind::Season)
        {
            if only.get(c.content.as_str()) != Some(&true) {
                continue;
            }
            let Some(id) = ids.get(&c.content).copied() else {
                continue;
            };
            // Hidden (missing) children do not keep a stand-in season alive.
            let visible = repos.items.query(&engine_domain::ItemQuery {
                parent: Some(id),
                hide_missing: true,
                limit: 1,
                ..Default::default()
            });
            if visible.is_ok_and(|p| p.items.is_empty()) {
                let _ = repos.items.mark_missing(&[id], now_ms());
            }
        }
    }

    /// Stores the extras of this pass under their movie or series. The parent is looked up in
    /// the database (files of the owner folder, or the series by key), so an extras folder that
    /// changed alone still finds it. An extra without a parent is skipped.
    fn persist_extras(
        &mut self,
        plan: &plan::Plan,
        known: &HashMap<&Path, &DirRow>,
        remark: &mut Vec<(Id, i64)>,
        st: &mut Stored,
    ) -> Result<()> {
        let repos = self.s.repos.clone();
        // One item per (parent, type, name): files of the same name in two folders join.
        let mut leaves: Vec<(Id, Leaf)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for cand in &plan.extra_cands {
            if self.s.cancel.load(Ordering::SeqCst) {
                self.report.cancelled = true;
                break;
            }
            let Some(parent) = self.extra_parent(cand)? else {
                self.report.extras_skipped += 1;
                continue;
            };
            let name = keys::norm(cand.title.as_str());
            let logical = engine_domain::extra_logical_key(cand.kind, &parent.content_key, &name);
            let legacy = keys::legacy_of(&logical, || {
                engine_domain::extra_logical_key(
                    cand.kind,
                    &parent.content_key,
                    &keys::norm(cand.title.as_str()),
                )
            });
            let file = plan::LeafFile {
                dir: cand.dir.clone(),
                file: cand.file.clone(),
                part_no: None,
                version_label: None,
            };
            match at.get(&logical) {
                Some(i) => leaves[*i].1.files.push(file),
                None => {
                    at.insert(logical.clone(), leaves.len());
                    leaves.push((
                        parent.id,
                        Leaf {
                            kind: ItemKind::Extra,
                            parent: None,
                            content: logical.clone(),
                            logical,
                            legacy,
                            title: cand.title.clone(),
                            year: None,
                            numbers: None,
                            confidence: engine_domain::Confidence::Strict,
                            provider_ids: Vec::new(),
                            files: vec![file],
                            book: None,
                            has_lyrics: false,
                            cue: None,
                        },
                    ));
                }
            }
        }
        let mut upserts = Vec::new();
        for (parent, leaf) in &leaves {
            let Some(mut up) = self.leaf_upsert(leaf, known, st, remark)? else {
                continue;
            };
            up.parent = Some(ParentRef::Existing(*parent));
            upserts.push(up);
        }
        for chunk in upserts.chunks(self.s.cfg.batch_items.max(1)) {
            if repos.items.upsert_batch(chunk.to_vec()).is_err() {
                for one in chunk {
                    if let Err(e) = repos.items.upsert_batch(vec![one.clone()]) {
                        self.error(format!("{}: {e}", one.title));
                        self.report.stats.unreadable += 1;
                        st.failed_dirs
                            .extend(one.files.iter().map(|f| f.dir.abs_path.clone()));
                    }
                }
            }
        }
        Ok(())
    }

    /// The movie or series an extra belongs to.
    fn extra_parent(&self, cand: &plan::ExtraCand) -> Result<Option<engine_domain::ItemRow>> {
        let repos = &self.s.repos;
        let lib = self.lib.id;
        let Some((logical, top)) = &cand.series else {
            // Movie: the item whose files lie in the owner folder.
            let dir = DirRef {
                library: lib,
                abs_path: cand.owner.clone(),
            };
            let Some(dir) = repos.dirs.find(&dir)? else {
                return Ok(None);
            };
            let mut movies: Vec<engine_domain::ItemRow> = Vec::new();
            for f in repos.files.list_dir(dir.id)? {
                let Some(item) = f.item_id.filter(|_| f.missing_since.is_none()) else {
                    continue;
                };
                if movies.iter().any(|m| m.id == item) {
                    continue;
                }
                if let Some(row) = repos.items.by_id(item)?
                    && row.kind == ItemKind::Movie
                    && row.missing_since.is_none()
                {
                    movies.push(row);
                }
            }
            if movies.len() > 1 && !cand.hint.is_empty() {
                movies.retain(|m| {
                    keys::norm(&m.title) == cand.hint
                        || m.files.iter().any(|f| {
                            keys::norm(f.name.rsplit_once('.').map_or(f.name.as_str(), |x| x.0))
                                == cand.hint
                        })
                });
            }
            return Ok((movies.len() == 1).then(|| movies.remove(0)));
        };
        let found = repos.items.find_by_logical_key(lib, logical)?;
        let pick = found
            .iter()
            .find(|c| c.has_live_file)
            .or(found.first())
            .map(|c| c.id);
        if let Some(row) = pick.and_then(|id| repos.items.by_id(id).ok().flatten()) {
            return Ok(Some(row));
        }
        // The series key changed (metadata match): find it through an episode below the folder.
        for d in repos
            .dirs
            .list(lib)?
            .into_iter()
            .filter(|d| d.path.starts_with(top))
        {
            for f in repos.files.list_dir(d.id)? {
                let mut cur = f.item_id.and_then(|i| repos.items.by_id(i).ok().flatten());
                for _ in 0..4 {
                    let Some(row) = cur else { break };
                    if row.kind == ItemKind::Series {
                        return Ok(Some(row));
                    }
                    cur = row
                        .parent_id
                        .and_then(|p| repos.items.by_id(p).ok().flatten());
                }
            }
        }
        Ok(None)
    }

    /// The song this file was before it got another name and other tags at once, or before a better
    /// copy took its place: the one lost song with the same title, artist and length, of the same
    /// album first. Never one of several.
    fn lost_song(&mut self, leaf: &Leaf) -> Result<Option<Id>> {
        if let Lost::Files(files) = &mut self.lost {
            let files = std::mem::take(files);
            let of: Vec<Id> = files.iter().filter_map(|f| f.item_id).collect();
            let items = self.s.repos.items.by_ids(&of)?;
            let of: Vec<Id> = files.iter().map(|f| f.id).collect();
            let long = self.s.repos.files.durations(&of)?;
            let mut songs = LostSongs::default();
            for f in files {
                let Some(i) = f.item_id.and_then(|i| items.get(&i)) else {
                    continue;
                };
                if i.kind != ItemKind::Track || i.files.iter().any(|f| f.missing_since.is_none()) {
                    continue;
                }
                let Some(k) = SongKey::parse(&i.logical_key) else {
                    continue;
                };
                let n = songs.all.len();
                songs.by_title.entry(one_name(k.title)).or_default().push(n);
                if let Some(inode) = f.inode.filter(|i| *i != 0) {
                    songs.by_inode.entry(inode).or_default().push(n);
                }
                songs.all.push(LostSong {
                    id: i.id,
                    key: i.logical_key.clone(),
                    inode: f.inode,
                    duration_ms: long.get(&f.id).copied(),
                });
            }
            self.lost = Lost::Songs(songs);
        }
        let Lost::Songs(lost) = &self.lost else {
            return Ok(None);
        };
        let (Some(lf), Some(me)) = (leaf.files.first(), SongKey::parse(&leaf.logical)) else {
            return Ok(None);
        };
        if lost.all.is_empty() {
            return Ok(None);
        }
        let now = self
            .pre_probed
            .get(&(lf.dir.clone(), lf.file.name.clone()))
            .and_then(|m| m.duration_ms);
        let (artist, title) = (one_name(me.artist), one_name(me.title));
        // How sure it is; the best one counts when it is alone.
        let mut best: Vec<(u8, Id)> = Vec::new();
        let named = lost.by_title.get(&title).into_iter().flatten();
        let there = lost.by_inode.get(&lf.file.inode).into_iter().flatten();
        let some: BTreeSet<usize> = named.chain(there).copied().collect();
        for l in some.into_iter().filter_map(|n| lost.all.get(n)) {
            if self.items_taken.contains(&l.id) {
                continue;
            }
            let Some(k) = SongKey::parse(&l.key) else {
                continue;
            };
            // A length nobody knows speaks against nothing.
            let apart = l
                .duration_ms
                .zip(now)
                .map(|(a, b)| ((a - b).abs(), a.max(b)));
            if apart.is_some_and(|(d, long)| d * 50 > long) {
                continue;
            }
            let called = one_name(k.title) == title && one_name(k.artist) == artist;
            let place = k.album == me.album && (k.disc, k.no) == (me.disc, me.no);
            let written_over = l.inode.is_some_and(|i| i != 0 && i == lf.file.inode);
            let sure = match (called, place, written_over) {
                (true, true, _) => 4,
                (true, _, true) => 3,
                (_, true, true) => 2,
                (true, ..) => 1,
                _ => continue,
            };
            best.push((sure, l.id));
        }
        let most = best.iter().map(|b| b.0).max();
        best.retain(|b| Some(b.0) == most);
        Ok(match best[..] {
            [(_, id)] if self.items_taken.insert(id) => {
                self.moved.insert(id);
                Some(id)
            }
            _ => None,
        })
    }

    fn leaf_upsert(
        &mut self,
        leaf: &Leaf,
        known: &HashMap<&Path, &DirRow>,
        st: &mut Stored,
        remark: &mut Vec<(Id, i64)>,
    ) -> Result<Option<ItemUpsert>> {
        let repos = self.s.repos.clone();
        let lib = self.lib.id;
        let fresh = st.fresh;
        let parent = match &leaf.parent {
            Some(key) => match st.containers.get(key) {
                Some(id) => Some(ParentRef::Existing(*id)),
                None => {
                    self.error(format!("{}: parent was not stored", leaf.title));
                    return Ok(None);
                }
            },
            None => None,
        };
        let mut existing_item: Option<Id> = None;
        let (mut logical, mut content) = (leaf.logical.clone(), leaf.content.clone());
        let mut files = Vec::with_capacity(leaf.files.len());
        for lf in &leaf.files {
            let f = &lf.file;
            let mut existing_file = None;
            let mut tier = 0u8;
            let mut row: Option<FileRow> = None;
            if let Some(d) = known.get(lf.dir.as_path()) {
                row = repos.files.find_by_dir_name(d.id, &f.name)?;
            }
            let mut unchanged = false;
            match row {
                Some(r) => {
                    existing_item = existing_item.or(r.item_id);
                    if r.size == f.size && r.mtime_ns == f.mtime_ns {
                        unchanged = true;
                        tier = r.probe_tier;
                        if let Some(at) = r.unreadable_since {
                            remark.push((r.id, at));
                        }
                    }
                    if unchanged && r.unreadable_since.is_some() {
                        tier = tier.max(1); // do not probe a known-broken, unchanged file again
                    }
                }
                None if !fresh && f.inode != 0 => {
                    // Moved or renamed: same inode, size and mtime as a row that just vanished.
                    let rows = repos
                        .files
                        .find_by_inode(lib, f.size, f.mtime_ns, f.inode)?;
                    if let Some(r) = rows.into_iter().find(|r| !st.claimed.contains(&r.id)) {
                        st.claimed.insert(r.id);
                        existing_file = Some(r.id);
                        existing_item = existing_item.or(r.item_id);
                        self.moved.extend(r.item_id);
                        tier = r.probe_tier;
                        unchanged = true;
                        if let Some(at) = r.unreadable_since {
                            remark.push((r.id, at));
                            tier = tier.max(1);
                        }
                    }
                }
                None => {}
            }
            let pre = (!unchanged || tier == 0)
                .then(|| self.pre_probed.get(&(lf.dir.clone(), f.name.clone())))
                .flatten()
                .cloned();
            let is_book_file = f.kind == swiftly_naming::FileKind::Other;
            if is_book_file || pre.is_some() {
                tier = 2;
            } else if !unchanged || tier == 0 {
                st.probe_jobs.push(ProbeJob {
                    dir: lf.dir.clone(),
                    name: f.name.clone(),
                    cover_only: false,
                });
            }
            files.push(FileUpsert {
                dir: DirRef {
                    library: lib,
                    abs_path: lf.dir.clone(),
                },
                name: f.name.clone(),
                size: f.size,
                mtime_ns: f.mtime_ns,
                created_ms: (f.created_ms > 0).then_some(f.created_ms),
                inode: (f.inode != 0).then_some(f.inode),
                kind: match f.kind {
                    swiftly_naming::FileKind::Audio => FileKind::Audio,
                    swiftly_naming::FileKind::Image => FileKind::Image,
                    swiftly_naming::FileKind::Other => FileKind::Book,
                    _ => FileKind::Video,
                },
                part_no: lf.part_no,
                version_label: lf.version_label.clone(),
                probe_tier: tier,
                media: pre,
                existing_file,
            });
        }
        // Files that shared one item before (two copies with the same tags) and now belong to
        // different leaves: the first leaf keeps the item, the others become items of their own.
        if let Some(id) = existing_item
            && !self.items_taken.insert(id)
        {
            existing_item = None;
        }
        if existing_item.is_none() && !fresh {
            // The rescan rule (2.2): reuse an item by logical key only when exactly one
            // candidate exists and it has no live file. Never guess between two.
            let mut cands = self.find_by_logical(&leaf.logical, leaf.legacy.as_deref())?;
            // The first read of this library was cut short: a second copy of a track that was
            // stored then gets the key it would have had in one go.
            if leaf.kind == ItemKind::Track
                && leaf.cue.is_none()
                && self.lib.last_scan_at.is_none()
                && cands
                    .iter()
                    .any(|c| c.has_live_file && !self.created.contains(&c.id))
                && let Some(lf) = leaf.files.first()
                && let Some(rel) = plan::rel_path(&self.lib.roots, &lf.dir, &lf.file.name)
            {
                content = format!("{content}:{}", keys::norm(rel.as_str()));
                logical = format!("track:{content}");
            }
            // What an earlier batch of this run made was not there before it.
            cands.retain(|c| !self.created.contains(&c.id));
            // A second copy of an episode that arrives later is one more file of it, as it is when
            // both are read at once.
            if cands.len() == 1
                && (!cands[0].has_live_file || leaf.kind == ItemKind::Episode)
                && self.items_taken.insert(cands[0].id)
            {
                existing_item = Some(cands[0].id);
            }
        }
        if existing_item.is_none() && !fresh && leaf.kind == ItemKind::Track && leaf.cue.is_none() {
            existing_item = self.lost_song(leaf)?;
        }
        // A photo's date taken is its premiere date (Jellyfin: `DateCreated` of the photo).
        let taken = (leaf.kind == ItemKind::Photo)
            .then(|| {
                leaf.files
                    .first()
                    .and_then(|lf| self.exif.get(&(lf.dir.clone(), lf.file.name.clone())))
                    .and_then(|x| x.taken_ms)
            })
            .flatten();
        Ok(Some(ItemUpsert {
            library: lib,
            kind: leaf.kind,
            parent,
            existing: existing_item,
            logical_key: logical,
            content_key: content,
            title: leaf.title.clone(),
            original_title: None,
            sort_title: keys::sort_title(&leaf.title),
            year: taken.map(engine_media::exif::year_of_ms).or(leaf.year),
            premiere_at: taken,
            numbers: leaf.numbers,
            confidence: leaf.confidence,
            provider_ids: leaf.provider_ids.clone(),
            files,
        }))
    }

    /// Records the fingerprint of every folder that was processed without a failure, parents
    /// first. A folder with a failed item keeps fingerprint 0 and is read again next time.
    fn persist_dirs(
        &mut self,
        changed: &[&DirListing],
        failed: &HashSet<&Path>,
        st: &mut Stored,
    ) -> Result<()> {
        let repos = self.s.repos.clone();
        let lib = self.lib.id;
        let ids = &mut st.dir_ids;
        for l in changed {
            let dref = DirRef {
                library: lib,
                abs_path: l.path.clone(),
            };
            if failed.contains(l.path.as_path()) || st.failed_dirs.contains(&l.path) {
                if let Some(row) = repos.dirs.find(&dref)? {
                    ids.insert(l.path.clone(), row.id);
                }
                continue;
            }
            let parent_id = l.path.parent().and_then(|p| ids.get(p)).copied();
            let row = repos.dirs.upsert(
                &dref,
                parent_id,
                l.fingerprint,
                l.mtime_ns,
                l.subdirs,
                self.now,
            )?;
            ids.insert(l.path.clone(), row.id);
        }
        if self.outdated() {
            // These fingerprints would make the next run skip folders read as the wrong type.
            repos.libraries.set_scan_rules(lib, 0)?;
        }
        Ok(())
    }

    fn probe_all(
        &mut self,
        jobs: &[ProbeJob],
        dir_ids: &HashMap<PathBuf, Id>,
        roots: &[(PathBuf, PathBuf)],
    ) {
        let s = self.s;
        let lib = self.lib.id;
        let total = jobs.len() as u64;
        let done = AtomicU64::new(0);
        let ok = AtomicU64::new(0);
        let over = AtomicU64::new(0);
        let broken = AtomicU64::new(0);
        let thumbs = AtomicU64::new(0);
        let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let now = self.now;
        let chapters = self.lib.kind == LibraryKind::Books;
        self.each_job(jobs.len(), |i| {
            match probe_one(s, &jobs[i], dir_ids, roots, now, chapters) {
                Outcome::Ok { thumb } => {
                    ok.fetch_add(1, Ordering::SeqCst);
                    if thumb {
                        thumbs.fetch_add(1, Ordering::SeqCst);
                    }
                }
                Outcome::Cover(thumb) => {
                    if thumb {
                        thumbs.fetch_add(1, Ordering::SeqCst);
                    }
                }
                Outcome::Broken(over_budget, text) => {
                    broken.fetch_add(1, Ordering::SeqCst);
                    if over_budget {
                        over.fetch_add(1, Ordering::SeqCst);
                    }
                    let mut e = lock(&errors);
                    if e.len() < 100 {
                        e.push(text);
                    }
                }
                Outcome::Skipped => {}
            }
            let d = done.fetch_add(1, Ordering::SeqCst) + 1;
            if d.is_multiple_of(25) || d == total {
                s.events.emit(Event::ScanProgress {
                    library: lib,
                    state: ScanState::Probing { done: d, total },
                    searchable: true,
                });
            }
        });
        self.report.stats.tier1_ok += ok.load(Ordering::SeqCst);
        self.report.stats.tier1_over_budget += over.load(Ordering::SeqCst);
        self.report.stats.unreadable += broken.load(Ordering::SeqCst);
        self.report.thumbnails += thumbs.load(Ordering::SeqCst);
        for e in lock(&errors).iter() {
            self.error(e.clone());
        }
    }

    /// Items whose every file is missing become missing; so do containers without a live
    /// descendant. Nothing is ever deleted here.
    fn rollup_missing(&mut self, affected: &BTreeSet<Id>) -> Result<()> {
        let repos = self.s.repos.clone();
        let mut dead: Vec<Id> = Vec::new();
        let mut parents: BTreeSet<Id> = BTreeSet::new();
        for id in affected {
            let Some(item) = repos.items.by_id(*id)? else {
                continue;
            };
            if item.kind.is_container() {
                continue;
            }
            if item.files.iter().all(|f| f.missing_since.is_some()) && item.missing_since.is_none()
            {
                // Copied to another disk first and deleted after: the copy is the same film.
                if item.kind == ItemKind::Movie {
                    let same = repos
                        .items
                        .find_by_logical_key(self.lib.id, &item.logical_key)?;
                    let mut twins = same.iter().filter(|c| c.has_live_file && c.id != item.id);
                    if let (Some(twin), None) = (twins.next(), twins.next())
                        && repos.items.take_over(item.id, twin.id)?
                    {
                        continue;
                    }
                }
                // The better copy was there for a while before the old file went.
                if item.kind == ItemKind::Track {
                    repos.items.song_lives_on(item.id)?;
                }
                dead.push(item.id);
            }
            // An extra going missing says nothing about its movie or series.
            if item.kind != ItemKind::Extra {
                parents.extend(item.parent_id);
            }
        }
        if !dead.is_empty() {
            repos.items.mark_missing(&dead, self.now)?;
            self.hidden.extend(&dead);
        }
        let mut seen: HashSet<Id> = HashSet::new();
        let mut queue: Vec<Id> = parents.into_iter().collect();
        while let Some(p) = queue.pop() {
            if !seen.insert(p) {
                continue;
            }
            // One live leaf anywhere below is enough: asked for directly, never read off the
            // first page of all descendants (a series with 1000 missing episodes before its
            // live one would have been marked missing).
            let q = ItemQuery {
                library: Some(self.lib.id),
                parent: Some(p),
                recursive: true,
                kinds: ItemKind::ALL
                    .iter()
                    .copied()
                    .filter(|k| !k.is_container())
                    .collect(),
                hide_missing: true,
                skip_total: true,
                limit: 1,
                ..ItemQuery::default()
            };
            let live = !repos.items.query(&q)?.items.is_empty();
            if live {
                continue;
            }
            repos.items.mark_missing(&[p], self.now)?;
            self.hidden.push(p);
            if let Some(row) = repos.items.by_id(p)?
                && let Some(up) = row.parent_id
            {
                queue.push(up);
            }
        }
        Ok(())
    }
}

enum Outcome {
    Ok {
        thumb: bool,
    },
    /// A cover-only job: no header read, only the embedded picture.
    Cover(bool),
    Broken(bool, String),
    Skipped,
}

/// `entry` (a path from a playlist line) below `dir` when it is relative, or as it is when it is
/// absolute; `.` and `..` are resolved by name only, nothing is read. `None` when `..` would leave
/// the filesystem root.
fn lexical_join(dir: &Path, entry: &str) -> Option<PathBuf> {
    let raw = Path::new(entry);
    let mut out = if raw.is_absolute() {
        PathBuf::new()
    } else {
        dir.to_path_buf()
    };
    for c in raw.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            c => out.push(c.as_os_str()),
        }
    }
    Some(out)
}

/// The canonical path of `path` when it still lies inside a library root (SEC-23: a file
/// swapped for a symlink after the walk is refused).
fn inside_root(path: &Path, roots: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    roots
        .iter()
        .any(|(c, _)| canonical.starts_with(c))
        .then_some(canonical)
}

/// [`inside_root`] for a drive that may hang; `None` when it gives no answer.
fn ask_inside(s: &Scanner, path: &Path, roots: &[(PathBuf, PathBuf)]) -> Option<Option<PathBuf>> {
    let (at, all) = (path.to_path_buf(), roots.to_vec());
    let drive = s.reach.drive(path, root_of(path, roots));
    s.reach.ask(&drive, move || inside_root(&at, &all))
}

/// What `read` makes of the file `path`; `None` when it left the library or its drive hangs.
fn read_there<T: Send + 'static>(
    s: &Scanner,
    path: &Path,
    roots: &[(PathBuf, PathBuf)],
    read: impl FnOnce(&Path) -> T + Send + 'static,
) -> Option<T> {
    let (at, all) = (path.to_path_buf(), roots.to_vec());
    let drive = s.reach.drive(path, root_of(path, roots));
    s.reach
        .ask(&drive, move || inside_root(&at, &all).map(|p| read(&p)))
        .flatten()
}

fn read_inside(s: &Scanner, path: &Path, roots: &[(PathBuf, PathBuf)]) -> Option<Vec<u8>> {
    read_there(s, path, roots, |p| std::fs::read(p).ok()).flatten()
}

fn is_audio(f: &walk::WalkFile) -> bool {
    f.kind == swiftly_naming::FileKind::Audio
}

fn has_audio(l: &DirListing) -> bool {
    l.files.iter().any(is_audio)
}

/// The configured library folder `path` lies in (the path itself when it lies in none).
pub(crate) fn root_of<'a>(path: &'a Path, roots: &'a [(PathBuf, PathBuf)]) -> &'a Path {
    roots
        .iter()
        .filter(|(_, r)| path.starts_with(r))
        .max_by_key(|(_, r)| r.components().count())
        .map_or(path, |(_, r)| r.as_path())
}

/// What a file says when it is read without any tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Reads,
    /// No rights.
    Refused,
    /// It is there and cannot be read.
    Broken,
    /// Not there (any more).
    Gone,
}

fn look(path: &Path) -> Look {
    use std::io::{ErrorKind, Read};
    let read = std::fs::File::open(path).and_then(|mut f| f.read(&mut [0u8; 1]));
    match read.map_err(|e| e.kind()) {
        Ok(_) => Look::Reads,
        Err(ErrorKind::PermissionDenied) => Look::Refused,
        Err(ErrorKind::NotFound | ErrorKind::NotADirectory) => Look::Gone,
        Err(_) => Look::Broken,
    }
}

fn can_read(path: &Path) -> bool {
    look(path) == Look::Reads
}

fn probe_one(
    s: &Scanner,
    job: &ProbeJob,
    dir_ids: &HashMap<PathBuf, Id>,
    roots: &[(PathBuf, PathBuf)],
    now: i64,
    chapters: bool,
) -> Outcome {
    let Some(dir_id) = dir_ids.get(&job.dir) else {
        return Outcome::Skipped;
    };
    let Ok(Some(row)) = s.repos.files.find_by_dir_name(*dir_id, &job.name) else {
        return Outcome::Skipped;
    };
    let at = job.dir.join(&job.name);
    // A drive that dropped out or hangs says nothing about the file: the next scan tries again.
    let away = || Outcome::Broken(false, format!("{}: not reachable", job.name));
    let Some(inside) = ask_inside(s, &at, roots) else {
        return away();
    };
    let Some(path) = inside else {
        let (drive, link) = (s.reach.drive(&at, root_of(&at, roots)), at.clone());
        if s.reach.ask(&drive, move || link.canonicalize().is_ok()) != Some(true) {
            return away();
        }
        let _ = s.repos.files.mark_unreadable(row.id, now);
        return Outcome::Broken(false, format!("{}: left the library root", job.name));
    };
    let _after = crate::forget::ForgetAfter(&path);
    if job.cover_only {
        let info = s.repos.files.media_info(row.id).ok().flatten();
        let duration = info.and_then(|i| i.duration_ms);
        return Outcome::Cover(thumbnail(s, &row, &path, duration, now));
    }
    let read = || {
        if chapters && row.kind == FileKind::Audio {
            s.probe.probe_with_chapters(&path, s.cfg.budget)
        } else {
            s.probe.probe(&path, s.cfg.budget).map(|i| (i, Vec::new()))
        }
    };
    let file = path.clone();
    let drive = s.reach.drive(&at, root_of(&at, roots));
    let readable = || {
        let file = file.clone();
        s.reach.ask(&drive, move || can_read(&file))
    };
    let mut probed = read();
    // A sleeping disk needs its time once. One that hangs gets no second tool to hang.
    if matches!(probed, Err(ProbeError::OverBudget)) && readable().is_some() {
        probed = read();
    }
    match probed {
        Ok((info, marks)) => {
            let duration = info.duration_ms;
            if let Err(e) = s.repos.files.set_probe(row.id, info) {
                return Outcome::Broken(false, format!("{}: {e}", job.name));
            }
            if chapters && row.kind == FileKind::Audio {
                // The file's own chapters, or one mark for the whole file named after it.
                let marks = if marks.is_empty() {
                    let stem = job
                        .name
                        .rsplit_once('.')
                        .map_or(job.name.as_str(), |(s, _)| s);
                    vec![(0, Some(stem.to_owned()))]
                } else {
                    marks
                };
                let _ = s.repos.files.set_chapters(row.id, &marks);
            }
            Outcome::Ok {
                thumb: thumbnail(s, &row, &path, duration, now),
            }
        }
        Err(e) => {
            // The mark stays until the file changes, so it is only for a file that can be read
            // and still makes no sense, not for a missing drive, missing rights or ffprobe.
            if e != ProbeError::Io && readable() == Some(true) {
                let _ = s.repos.files.mark_unreadable(row.id, now);
            } else {
                lock(&s.probe_failed).insert(path.clone());
            }
            Outcome::Broken(
                e == ProbeError::OverBudget,
                format!("{}: probe failed: {e}", job.name),
            )
        }
    }
}

/// The fallback primary image: one frame at 10 % of the duration, kept under the cache dir
/// with a server-built name (the file id), written through a temp file and a rename.
fn thumbnail(s: &Scanner, row: &FileRow, path: &Path, duration_ms: Option<i64>, now: i64) -> bool {
    if row.kind == FileKind::Audio {
        return embedded_cover(s, row, path, now);
    }
    let (true, Some(item), FileKind::Video) = (s.cfg.thumbnails, row.item_id, row.kind) else {
        return false;
    };
    let has_primary = s
        .repos
        .images
        .list(ImageOwner::Item, item)
        .is_ok_and(|v| v.iter().any(|i| i.kind == "primary"));
    if has_primary {
        return false;
    }
    let Some(dest) = make_still(s, row, path, duration_ms) else {
        return false;
    };
    s.repos
        .images
        .set(ImageRow {
            id: fresh_id(),
            owner: ImageOwner::Item,
            owner_id: item,
            kind: "primary".to_owned(),
            idx: 0,
            source: "embedded".to_owned(),
            path: dest.to_string_lossy().into_owned(),
            width: Some(engine_media::THUMB_WIDTH),
            height: None,
            blurhash: None,
            dominant_rgb: None,
            tag: format!("{}-{}", row.size, row.mtime_ns),
            fetched_at: now,
        })
        .is_ok()
}

/// Writes the frame of a video below `<cache>/thumbs/`.
pub(crate) fn make_still(
    s: &Scanner,
    row: &FileRow,
    path: &Path,
    duration_ms: Option<i64>,
) -> Option<PathBuf> {
    let at = duration_ms.unwrap_or(0).max(0) as f64 / 1000.0 * 0.10;
    let bytes = s.thumbs.as_ref()?.thumbnail_at(path, at).ok()?;
    let name = row.id.to_string();
    let dir = s
        .cfg
        .cache_dir
        .join("thumbs")
        .join(&name[..2.min(name.len())]);
    write_picture(&dir, &format!("{name}.jpg"), &bytes)
}

/// Writes the picture inside a music file below `<cache>/thumbs/covers/`, named by its bytes.
pub(crate) fn make_cover(s: &Scanner, path: &Path) -> Option<PathBuf> {
    let bytes = s.thumbs.as_ref()?.embedded_cover(path).ok()?;
    let name = format!("{}.jpg", &blake3::hash(&bytes).to_hex()[..32]);
    let dir = s.cfg.cache_dir.join("thumbs").join("covers");
    let dest = dir.join(&name);
    if dest.is_file() {
        return Some(dest);
    }
    write_picture(&dir, &name, &bytes)
}

/// The upright JPEG preview of a HEIC/HEIF photo: `<cache>/thumbs/photos/<item id>.jpg`.
pub(crate) fn heif_preview(s: &Scanner, orig: &Path, item: Id) -> Option<PathBuf> {
    let bytes = s.thumbs.as_ref()?.photo_preview(orig).ok()?;
    let dir = s.cfg.cache_dir.join("thumbs").join("photos");
    write_picture(&dir, &format!("{item}.jpg"), &bytes)
}

/// Through a temp file and a rename, so nobody ever reads half a picture.
fn write_picture(dir: &Path, name: &str, bytes: &[u8]) -> Option<PathBuf> {
    make_private_dirs(dir).ok()?;
    let dest = dir.join(name);
    let tmp = dir.join(format!("{name}.{}.tmp", fresh_id()));
    if write_new_file(&tmp, bytes).is_err() || std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(dest)
}

/// The picture embedded in a music file (ID3 APIC, FLAC PICTURE, MP4 `covr`) becomes the track's
/// primary image, as in Jellyfin. The JPEG is kept under `<cache>/thumbs/covers/` by the hash of
/// its bytes, so the tracks of one album share one file. A file that changed gets its cover
/// replaced; a primary image from anywhere else (folder art, a provider) is never overwritten.
fn embedded_cover(s: &Scanner, row: &FileRow, path: &Path, now: i64) -> bool {
    let (true, true, Some(item)) = (s.thumbs.is_some(), s.cfg.thumbnails, row.item_id) else {
        return false;
    };
    lock(&s.cover_tried).insert(path.to_path_buf());
    let tag = format!("{}-{}", row.size, row.mtime_ns);
    let own = s
        .repos
        .images
        .list(ImageOwner::Item, item)
        .ok()
        .and_then(|v| v.into_iter().find(|i| i.kind == "primary"));
    if own
        .as_ref()
        .is_some_and(|i| i.source != "embedded" || i.tag == tag)
    {
        return false;
    }
    let Some(dest) = make_cover(s, path) else {
        return false;
    };
    s.repos
        .images
        .set(ImageRow {
            id: fresh_id(),
            owner: ImageOwner::Item,
            owner_id: item,
            kind: "primary".to_owned(),
            idx: 0,
            source: "embedded".to_owned(),
            path: dest.to_string_lossy().into_owned(),
            width: None,
            height: None,
            blurhash: None,
            dominant_rgb: None,
            tag,
            fetched_at: now,
        })
        .is_ok()
}

/// This thread and the tools it starts leave processor and disk to whoever watches or searches.
/// Only for threads that end with their work. Only on Linux: elsewhere it is for the whole program.
fn behind_others() {
    #[cfg(target_os = "linux")]
    let _ = rustix::process::nice(10);
}

fn _kind_used(_: LibraryKind, _: EngineError) {}

/// Cache folders: mode 0750.
fn make_private_dirs(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o750);
    b.create(dir)
}

/// A new file (`create_new`, never through a symlink, mode 0640); a stale temp from a crash is
/// removed first.
fn write_new_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o640)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    o.open(path)?.write_all(bytes)
}
