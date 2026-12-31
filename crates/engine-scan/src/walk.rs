//! The parallel directory walker. Streams `read_dir` over a bounded thread pool, prunes junk,
//! never leaves the library roots through a symlink (SECURITY.md 2.5), survives unreadable
//! folders and symlink loops.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use engine_domain::{DirRow, UnreadClass, UnreadReason};
use swiftly_naming::FileKind;

use crate::pipeline;
use crate::reach::Reach;

/// A media file found in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkFile {
    pub name: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// Creation time in Unix ms, the mtime when the file system has none.
    pub created_ms: i64,
    pub inode: u64,
    pub kind: FileKind,
}

/// One folder with its relevant files.
#[derive(Debug, Clone)]
pub struct DirListing {
    pub path: PathBuf,
    pub mtime_ns: i64,
    /// The file system the folder lies on (0 where there is no such number).
    pub dev: u64,
    pub subdirs: u32,
    pub files: Vec<WalkFile>,
    /// Over sorted (name, size, mtime) of the media files, the subfolder count and the rule
    /// version. Equal to the stored one: nothing to do for this folder.
    pub fingerprint: i64,
}

#[derive(Debug, Default)]
pub struct WalkResult {
    pub listings: Vec<DirListing>,
    /// Folders that could not be read; their files are never marked missing.
    pub failed: Vec<PathBuf>,
    pub skipped_symlinks: u64,
    pub cancelled: bool,
    /// Things the admin should know (unusable or over-limit `.ignore` files).
    pub warnings: Vec<String>,
    /// Files seen and left out, per extension and reason (never `.ignore`d or hidden files).
    pub unread: Vec<UnreadClass>,
}

/// Where a walk starts and whether it descends.
#[derive(Debug, Clone)]
pub struct Start {
    pub path: PathBuf,
    pub recursive: bool,
}

/// Folder names the scanner never enters (hidden folders are skipped separately).
fn junk_dir(name: &str) -> bool {
    let l = name.to_lowercase();
    name.starts_with('.')
        || matches!(
            l.as_str(),
            "@eadir"
                | "#recycle"
                | "$recycle.bin"
                | "lost+found"
                | "system volume information"
                | "extrafanart"
                | "extrathumbs"
                | "metadata"
        )
        || l.ends_with(".trickplay")
}

/// The folder the server puts imported music into, below the first folder of a music library.
const IMPORT: &str = "Swiftly Import";

/// True when a library folder holds nothing but hidden files, junk folders and what Windows leaves
/// everywhere: it counts as empty, like the bare mount point of a share that is not mounted. An
/// import folder alone counts as empty too when `known`, the folder rows of the library, has others
/// below `root`: it was made in the mount point.
pub fn holds_nothing(root: &Path, known: &[DirRow]) -> std::io::Result<bool> {
    let mut import = false;
    for entry in std::fs::read_dir(root)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name == IMPORT {
            import = true;
        } else if !junk_dir(&name)
            && !name.eq_ignore_ascii_case("thumbs.db")
            && !name.eq_ignore_ascii_case("desktop.ini")
        {
            return Ok(false);
        }
    }
    let import_dir = root.join(IMPORT);
    Ok(!import
        || known.iter().any(|d| {
            d.missing_since.is_none()
                && d.path != root
                && d.path.starts_with(root)
                && !d.path.starts_with(&import_dir)
        }))
}

/// Media files only: video and audio. `.strm` is ignored (SECURITY.md: `.strm` can name any URL
/// or path). Partial downloads have other extensions and fall out here too.
fn relevant(
    name: &str,
    in_video_ts: bool,
    images: bool,
    books: bool,
    music: bool,
) -> Option<FileKind> {
    if name.starts_with('.') {
        return None;
    }
    let (_, ext) = name.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("strm") {
        return None;
    }
    match swiftly_naming::extension_kind(ext) {
        // A DVD folder: its `.vob` and `.ifo` files are the disc (one movie, see the plan).
        FileKind::DiscPart if in_video_ts => Some(FileKind::DiscPart),
        k @ (FileKind::Video | FileKind::MaybeVideo | FileKind::Audio) => Some(k),
        // Photo libraries only: pictures are the items there, artwork everywhere else.
        FileKind::Image if images && photo_ext(ext) => Some(FileKind::Image),
        // Book libraries: e-book and comic files are the items (kept as `Other`).
        FileKind::Other if books && crate::plan::is_book_ext(name) => Some(FileKind::Other),
        // Music libraries: lyric sidecars (`.lrc`, `.elrc`, `.txt`) are listed so the plan can set
        // `has_lyrics` and an added sidecar changes the folder fingerprint; they are never items.
        FileKind::Lyrics if music => Some(FileKind::Lyrics),
        FileKind::Other if music && ext.eq_ignore_ascii_case("txt") => Some(FileKind::Other),
        // A cue sheet splits one album file into tracks (read by the scan, never an item).
        FileKind::Other if music && ext.eq_ignore_ascii_case("cue") => Some(FileKind::Other),
        // A playlist file becomes a playlist of the library (read by the scan, never an item).
        FileKind::Other
            if music && (ext.eq_ignore_ascii_case("m3u") || ext.eq_ignore_ascii_case("m3u8")) =>
        {
            Some(FileKind::Other)
        }
        _ => None,
    }
}

/// Whether `dir` is a DVD's `VIDEO_TS` folder (any case).
pub(crate) fn is_video_ts(dir: &Path) -> bool {
    dir.file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("VIDEO_TS"))
}

/// Whether `dir` is a Blu-ray's `BDMV/STREAM` folder (any case): its `.m2ts` files are the disc.
pub(crate) fn is_bdmv_stream(dir: &Path) -> bool {
    let name = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    name(Some(dir)).eq_ignore_ascii_case("STREAM")
        && name(dir.parent()).eq_ignore_ascii_case("BDMV")
}

/// A file no library reads, with the reason. Only classes a person would miss: disc images,
/// `.strm` files and DVD parts outside a `VIDEO_TS` folder.
fn unread_reason(name: &str) -> Option<(String, UnreadReason)> {
    if name.starts_with('.') {
        return None;
    }
    let (_, ext) = name.rsplit_once('.')?;
    let reason = if ext.eq_ignore_ascii_case("strm") {
        UnreadReason::Strm
    } else {
        match swiftly_naming::extension_kind(ext) {
            FileKind::DiscImage => UnreadReason::DiscImage,
            FileKind::DiscPart => UnreadReason::DiscPart,
            _ => return None,
        }
    };
    Some((ext.to_ascii_lowercase(), reason))
}

/// The picture formats a photo library keeps (no `.tbn` thumbnails, no `.bmp`).
pub(crate) fn photo_ext(ext: &str) -> bool {
    ["jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "avif"]
        .iter()
        .any(|e| ext.eq_ignore_ascii_case(e))
}

pub(crate) fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

/// When the file arrived: the older of its creation time and its mtime (Jellyfin's rule), the
/// mtime alone when the file system has no creation time. The older one, because a file that is
/// rewritten in place (a backup restore, a tag editor) gets a new creation time on some file
/// systems while it is not new.
fn created_ms(meta: &std::fs::Metadata) -> i64 {
    let ms = |t: std::time::SystemTime| {
        t.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_millis()).ok())
            .filter(|v| *v > 0)
    };
    let born = meta.created().ok().and_then(ms);
    let written = meta.modified().ok().and_then(ms);
    match (born, written) {
        (Some(b), Some(w)) => b.min(w),
        (b, w) => b.or(w).unwrap_or(0),
    }
}

#[cfg(unix)]
fn device(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::dev(meta)
}
#[cfg(not(unix))]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}
#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> u64 {
    0
}

fn fnv(hash: &mut u64, bytes: &[u8]) {
    for b in bytes {
        *hash ^= u64::from(*b);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

pub(crate) fn fingerprint(files: &[WalkFile], subdirs: u32) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    fnv(&mut h, &swiftly_naming::RULE_VERSION.to_le_bytes());
    fnv(&mut h, &subdirs.to_le_bytes());
    for f in files {
        fnv(&mut h, f.name.as_bytes());
        fnv(&mut h, &[0]);
        fnv(&mut h, &f.size.to_le_bytes());
        fnv(&mut h, &f.mtime_ns.to_le_bytes());
    }
    // Never 0: 0 is the fingerprint of a folder row nobody has processed yet.
    i64::from_le_bytes(h.to_le_bytes()) | 1
}

/// Limits of a `.ignore` file (a hostile one must not cost much time).
const MAX_PATTERNS: usize = 256;
const MAX_STARS: usize = 4;
const MAX_PATTERN_LEN: usize = 255;

/// Simple patterns of a `.ignore` file: one per line, `*` wildcard, `#` comments. An empty
/// file ignores the whole folder.
struct IgnoreRules {
    all: bool,
    patterns: Vec<String>,
    /// Patterns dropped because of the limits.
    skipped: usize,
}

impl IgnoreRules {
    /// `Ok(None)`: no `.ignore`. `Err`: it exists but cannot be used (unreadable, not UTF-8,
    /// too big); the caller keeps the folder's items and reports it.
    fn read(dir: &Path) -> Result<Option<IgnoreRules>, String> {
        let path = dir.join(".ignore");
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if !meta.is_file() {
            return Ok(None);
        }
        if meta.len() > 64 * 1024 {
            return Err(format!("{}: larger than 64 KiB", path.display()));
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text =
            String::from_utf8(bytes).map_err(|_| format!("{}: not valid UTF-8", path.display()))?;
        let mut patterns: Vec<String> = Vec::new();
        let mut skipped = 0;
        let mut star_all = false;
        for line in text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let p = line.trim_matches('/');
            if p == "*" {
                star_all = true;
            }
            if patterns.len() >= MAX_PATTERNS
                || p.len() > MAX_PATTERN_LEN
                || p.matches('*').count() > MAX_STARS
            {
                skipped += 1;
                continue;
            }
            patterns.push(p.to_owned());
        }
        let all = star_all || (patterns.is_empty() && skipped == 0);
        Ok(Some(IgnoreRules {
            all,
            patterns,
            skipped,
        }))
    }

    fn matches(&self, name: &str) -> bool {
        self.all || self.patterns.iter().any(|p| glob(p, name))
    }
}

/// Wildcard match with `*` only. Iterative, backtracking to the last `*` only: O(n*m).
fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if pi < p.len() && p[pi] == n[ni] {
            pi += 1;
            ni += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// What a walk goes through.
#[derive(Debug, Clone, Default)]
pub struct Walk {
    pub starts: Vec<Start>,
    /// `(canonical, configured)` pairs of the library roots: a symlink is followed only when its
    /// canonical target lies inside one of them, and is then walked under its configured-root path.
    pub roots: Vec<(PathBuf, PathBuf)>,
    /// These folders are left out.
    pub without: Vec<PathBuf>,
    /// Also a start that does not descend enters the subfolders that are not in it.
    pub known: Option<HashSet<PathBuf>>,
    pub threads: usize,
    pub images: bool,
    pub books: bool,
    pub music: bool,
    /// Only the first folders, in the order of their paths, until they hold this many audio files.
    pub first: Option<usize>,
}

/// One entry of a folder that is entered next.
struct Sub {
    path: PathBuf,
    /// Found through a link: `path` is the real one, and counts only where it was found first.
    linked: bool,
}

/// What a look into one folder found. Nothing of it counts before the walk takes it: a look that
/// was given up may still end, much later.
#[derive(Default)]
struct Listed {
    warnings: Vec<String>,
    /// Not everything could be read.
    failed: bool,
    /// The folder counts as listed (an ignored one does not, nor one that could not be opened).
    listed: bool,
    files: Vec<WalkFile>,
    subs: Vec<Sub>,
    skipped_symlinks: u64,
    unread: Vec<(String, UnreadReason)>,
    mtime_ns: i64,
    dev: u64,
}

/// A folder that is being listed.
struct Busy {
    path: PathBuf,
    recursive: bool,
    drive: PathBuf,
    /// Moves with every entry: a folder with many files on a slow disk takes long and is no
    /// drive that hangs.
    beat: Arc<AtomicU64>,
    seen: u64,
    since: Instant,
}

#[derive(Default)]
struct Inside {
    queue: VecDeque<(PathBuf, bool)>,
    busy: HashMap<u64, Busy>,
    next: u64,
    out: WalkResult,
    visited: HashSet<PathBuf>,
    audio: usize,
    over: bool,
}

type List = fn(&Walk, &Path, &AtomicU64) -> Listed;

struct Shared {
    walk: Walk,
    starts: HashSet<PathBuf>,
    reach: Arc<Reach>,
    list: List,
    inside: Mutex<Inside>,
    cv: Condvar,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// Walks with [`Walk::threads`] workers. A drive that gives no answer for a while is given up: the
/// folder counts as failed, like every other one waiting on that drive, and the rest goes on.
pub(crate) fn walk(walk: Walk, cancel: &AtomicBool, reach: &Arc<Reach>) -> WalkResult {
    walk_with(walk, cancel, reach, list_dir)
}

fn walk_with(walk: Walk, cancel: &AtomicBool, reach: &Arc<Reach>, list: List) -> WalkResult {
    let mut inside = Inside {
        visited: walk.without.iter().cloned().collect(),
        ..Inside::default()
    };
    let mut starts: Vec<&Start> = walk.starts.iter().collect();
    if walk.first.is_some() {
        starts.sort_by(|a, b| b.path.cmp(&a.path));
    }
    for s in starts {
        if inside.visited.insert(s.path.clone()) {
            inside.queue.push_back((s.path.clone(), s.recursive));
        }
    }
    let threads = if walk.first.is_some() {
        1
    } else {
        walk.threads.max(1)
    };
    let shared = Arc::new(Shared {
        starts: walk.starts.iter().map(|s| s.path.clone()).collect(),
        walk,
        reach: Arc::clone(reach),
        list,
        inside: Mutex::new(inside),
        cv: Condvar::new(),
    });
    let mut workers = (0..threads).filter(|_| spawn(&shared)).count();
    let within = reach.within();
    let tick = (within / 4).clamp(Duration::from_millis(5), Duration::from_millis(100));
    let mut inside = lock(&shared.inside);
    while !(inside.queue.is_empty() && inside.busy.is_empty()) {
        if workers == 0 {
            // No thread to be had: nothing is known about what is left.
            let left: Vec<PathBuf> = inside.queue.drain(..).map(|(p, _)| p).collect();
            inside.out.failed.extend(left);
            break;
        }
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        inside = match shared.cv.wait_timeout(inside, tick) {
            Ok((g, _)) => g,
            Err(p) => p.into_inner().0,
        };
        let mut hung: Vec<u64> = Vec::new();
        for (id, b) in &mut inside.busy {
            let beat = b.beat.load(Ordering::Relaxed);
            if beat != b.seen {
                (b.seen, b.since) = (beat, Instant::now());
            } else if b.since.elapsed() > within {
                hung.push(*id);
            }
        }
        for id in hung {
            let Some(b) = inside.busy.remove(&id) else {
                continue;
            };
            reach.give_up(&b.drive);
            inside.out.failed.push(b.path);
            // Its thread hangs with the drive: another one takes its place.
            if !spawn(&shared) {
                workers -= 1;
            }
        }
    }
    inside.over = true;
    shared.cv.notify_all();
    let mut out = std::mem::take(&mut inside.out);
    drop(inside);
    out.cancelled = cancel.load(Ordering::SeqCst);
    out.listings.sort_by(|a, b| a.path.cmp(&b.path));
    out.unread
        .sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.ext.cmp(&b.ext)));
    out
}

fn spawn(shared: &Arc<Shared>) -> bool {
    let sh = Arc::clone(shared);
    std::thread::Builder::new()
        .name("scan-walk".into())
        .spawn(move || worker(&sh))
        .inspect_err(|e| tracing::warn!(error = %e, "no thread to read folders"))
        .is_ok()
}

fn worker(sh: &Shared) {
    let mut inside = lock(&sh.inside);
    loop {
        if inside.over {
            return;
        }
        let next = if sh.walk.first.is_some() {
            inside.queue.pop_back()
        } else {
            inside.queue.pop_front()
        };
        let Some((path, recursive)) = next else {
            inside = match sh.cv.wait(inside) {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            continue;
        };
        let root = pipeline::root_of(&path, &sh.walk.roots);
        let drive = sh.reach.drive(&path, root);
        if sh.reach.is_silent(&drive) {
            inside.out.failed.push(path);
            sh.cv.notify_all();
            continue;
        }
        let id = inside.next;
        inside.next += 1;
        let beat = Arc::new(AtomicU64::new(0));
        inside.busy.insert(
            id,
            Busy {
                path: path.clone(),
                recursive,
                drive: drive.clone(),
                beat: Arc::clone(&beat),
                seen: 0,
                since: Instant::now(),
            },
        );
        drop(inside);
        // A panic must still end the look, else the walk waits until it counts as a dead drive.
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sh.reach.look_first(&path);
            (sh.list)(&sh.walk, &path, &beat)
        }));
        let found = found.unwrap_or_else(|_| {
            tracing::warn!(dir = %path.display(), "listing a folder panicked, it counts as failed");
            Listed {
                failed: true,
                ..Listed::default()
            }
        });
        inside = lock(&sh.inside);
        let Some(b) = inside.busy.remove(&id) else {
            // Given up long ago, and another thread took this one's place.
            sh.reach.answers(&drive);
            return;
        };
        take(sh, &mut inside, b, found);
        sh.cv.notify_all();
    }
}

/// Adds what was found in a folder to the walk and queues the folders below it.
fn take(sh: &Shared, inside: &mut Inside, at: Busy, found: Listed) {
    let Listed {
        warnings,
        failed,
        listed,
        files,
        subs,
        skipped_symlinks,
        unread,
        mtime_ns,
        dev,
    } = found;
    let out = &mut inside.out;
    out.warnings.extend(warnings);
    out.skipped_symlinks += skipped_symlinks;
    for (ext, reason) in unread {
        match out
            .unread
            .iter_mut()
            .find(|c| c.ext == ext && c.reason == reason)
        {
            Some(c) => c.count += 1,
            None => out.unread.push(UnreadClass {
                ext,
                reason,
                count: 1,
            }),
        }
    }
    if failed {
        // A partial listing is still a listing, but never trusted for "vanished" decisions.
        out.failed.push(at.path.clone());
    }
    if !listed {
        return;
    }
    let mut subdirs: Vec<PathBuf> = Vec::new();
    // Subfolders that are starts of their own: they count like the others, or the fingerprint of
    // this folder would depend on where the walk began.
    let mut own_starts = 0usize;
    for s in subs {
        if inside.visited.insert(s.path.clone()) {
            subdirs.push(s.path);
        } else if !s.linked && sh.starts.contains(&s.path) {
            own_starts += 1;
        }
    }
    let n_sub = u32::try_from(subdirs.len() + own_starts).unwrap_or(u32::MAX);
    inside.audio += files.iter().filter(|f| f.kind == FileKind::Audio).count();
    out.listings.push(DirListing {
        path: at.path,
        mtime_ns,
        dev,
        subdirs: n_sub,
        fingerprint: fingerprint(&files, n_sub),
        files,
    });
    if !at.recursive {
        match &sh.walk.known {
            Some(known) => subdirs.retain(|s| !known.contains(s)),
            None => subdirs.clear(),
        }
    }
    if let Some(most) = sh.walk.first {
        subdirs.sort_by(|a, b| b.cmp(a));
        if inside.audio >= most {
            inside.queue.clear();
            return;
        }
    }
    inside.queue.extend(subdirs.into_iter().map(|s| (s, true)));
}

/// The configured-root path of a canonical path, `None` when it lies outside every root.
fn inside_roots(walk: &Walk, canonical: &Path) -> Option<PathBuf> {
    walk.roots.iter().find_map(|(canon, configured)| {
        canonical
            .strip_prefix(canon)
            .ok()
            .map(|rest| configured.join(rest))
    })
}

/// The disk or the share gave no answer about this entry (EIO, a stale handle, a timeout), so
/// nobody knows whether it is still there. Gone, forbidden and circular links are answers.
fn no_answer(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound, PermissionDenied};
    // ELOOP has no stable kind: 40 on Linux, 62 on macOS.
    !matches!(e.kind(), NotFound | NotADirectory | PermissionDenied)
        && !matches!(e.raw_os_error(), Some(40 | 62))
}

fn list_dir(walk: &Walk, dir: &Path, beat: &AtomicU64) -> Listed {
    let mut out = Listed::default();
    let Ok(read) = std::fs::read_dir(dir) else {
        out.failed = true;
        return out;
    };
    let ignore = match IgnoreRules::read(dir) {
        Ok(i) => i,
        Err(msg) => {
            // Unusable .ignore: keep the folder's items (it is "failed"), tell the admin.
            out.warnings.push(msg);
            out.failed = true;
            return out;
        }
    };
    if let Some(i) = ignore.as_ref().filter(|i| i.skipped > 0) {
        out.warnings.push(format!(
            "{}: {} .ignore patterns skipped (limits: {MAX_PATTERNS} patterns, {MAX_STARS} stars, {MAX_PATTERN_LEN} chars)",
            dir.display(),
            i.skipped
        ));
    }
    if ignore.as_ref().is_some_and(|i| i.all) {
        return out; // the whole folder is ignored: it is simply not listed
    }
    let in_video_ts = is_video_ts(dir);
    let mut entries = 0u32;
    for entry in read {
        beat.fetch_add(1, Ordering::Relaxed);
        let Ok(entry) = entry else {
            out.failed = true;
            continue;
        };
        entries += 1;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if ignore.as_ref().is_some_and(|i| i.matches(name)) {
            continue;
        }
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                out.failed |= no_answer(&e);
                continue;
            }
        };
        let path = entry.path();
        let (is_dir, is_file, meta) = if ft.is_symlink() {
            let canonical = match std::fs::canonicalize(&path) {
                Ok(c) => c,
                Err(e) => {
                    out.failed |= no_answer(&e); // else a dangling link
                    continue;
                }
            };
            let Some(display) = inside_roots(walk, &canonical) else {
                out.skipped_symlinks += 1;
                continue;
            };
            let meta = match std::fs::metadata(&canonical) {
                Ok(m) => m,
                Err(e) => {
                    out.failed |= no_answer(&e);
                    continue;
                }
            };
            if meta.is_dir() {
                // A linked folder is walked under its real path, once.
                if !junk_dir(name) {
                    out.subs.push(Sub {
                        path: display,
                        linked: true,
                    });
                }
                continue;
            }
            (false, meta.is_file(), Some(meta))
        } else {
            (ft.is_dir(), ft.is_file(), None)
        };
        if is_dir {
            if !junk_dir(name) {
                out.subs.push(Sub {
                    path,
                    linked: false,
                });
            }
        } else if is_file
            && let Some(kind) = relevant(name, in_video_ts, walk.images, walk.books, walk.music)
        {
            let meta = match meta {
                Some(m) => m,
                None => match entry.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        out.failed |= no_answer(&e);
                        continue;
                    }
                },
            };
            out.files.push(WalkFile {
                name: name.to_owned(),
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
                created_ms: created_ms(&meta),
                inode: inode(&meta),
                kind,
            });
        } else if is_file && let Some(unread) = unread_reason(name) {
            out.unread.push(unread);
        }
    }
    if out.failed && entries == 0 {
        return out;
    }
    out.listed = true;
    out.files.sort_by(|a, b| a.name.cmp(&b.name));
    (out.mtime_ns, out.dev) = std::fs::metadata(dir).map_or((0, 0), |m| (mtime_ns(&m), device(&m)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn below(starts: &[&str]) -> Walk {
        let start = |p: &&str| Start {
            path: PathBuf::from(*p),
            recursive: true,
        };
        Walk {
            starts: starts.iter().map(start).collect(),
            roots: starts
                .iter()
                .map(|p| (PathBuf::from(*p), PathBuf::from(*p)))
                .collect(),
            threads: 2,
            ..Walk::default()
        }
    }

    /// The walk in a thread of its own: one that hangs fails the test instead of holding it.
    fn within_ten_seconds(walk: Walk, reach: &Arc<Reach>, list: List) -> WalkResult {
        let (tx, rx) = std::sync::mpsc::channel();
        let reach = Arc::clone(reach);
        std::thread::spawn(move || {
            let _ = tx.send(walk_with(walk, &AtomicBool::new(false), &reach, list));
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the walk hangs")
    }

    fn folder(subs: &[&Path]) -> Listed {
        Listed {
            listed: true,
            subs: subs
                .iter()
                .map(|p| Sub {
                    path: p.to_path_buf(),
                    linked: false,
                })
                .collect(),
            ..Listed::default()
        }
    }

    #[test]
    fn a_panicking_folder_does_not_hang_the_walk() {
        fn boom(_: &Walk, _: &Path, _: &AtomicU64) -> Listed {
            panic!("listing failed");
        }
        let reach = Arc::new(Reach::new(Duration::from_secs(60)));
        let out = within_ten_seconds(below(&["/a", "/b", "/c"]), &reach, boom);
        assert_eq!(out.failed.len(), 3);
    }

    #[test]
    fn a_drive_that_hangs_while_it_is_listed_is_given_up_and_the_others_are_read() {
        static HANGS: AtomicBool = AtomicBool::new(true);
        // `/dead` answers, everything below it hangs; `/fine` has a hundred folders.
        fn list(_: &Walk, dir: &Path, _: &AtomicU64) -> Listed {
            while dir.starts_with("/dead")
                && dir != Path::new("/dead")
                && HANGS.load(Ordering::SeqCst)
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            if dir.components().count() > 2 {
                return folder(&[]);
            }
            let all: Vec<PathBuf> = (0..100).map(|n| dir.join(n.to_string())).collect();
            folder(&all.iter().map(PathBuf::as_path).collect::<Vec<_>>())
        }
        let reach = Arc::new(Reach::new(Duration::from_millis(200)));
        let out = within_ten_seconds(below(&["/dead", "/fine"]), &reach, list);
        let fine = |p: &&PathBuf| p.starts_with("/fine");
        assert_eq!(
            out.listings.len(),
            102,
            "both tops and all of the good drive"
        );
        assert_eq!(out.failed.len(), 100, "whatever lies on the dead one");
        assert_eq!(out.failed.iter().filter(fine).count(), 0);
        assert!(reach.is_silent(Path::new("/dead")));
        // As long as it hangs nobody waits for it again.
        let at = Instant::now();
        let out = within_ten_seconds(below(&["/dead"]), &reach, list);
        assert!(
            at.elapsed() < Duration::from_millis(190),
            "{:?}",
            at.elapsed()
        );
        assert_eq!(out.failed, [PathBuf::from("/dead")]);
        HANGS.store(false, Ordering::SeqCst);
        let end = Instant::now() + Duration::from_secs(5);
        while reach.is_silent(Path::new("/dead")) {
            assert!(Instant::now() < end, "it answers again");
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = within_ten_seconds(below(&["/dead"]), &reach, list);
        assert_eq!((out.listings.len(), out.failed.len()), (101, 0));
    }

    #[test]
    fn a_large_folder_on_a_slow_disk_is_no_drive_that_hangs() {
        fn slow(_: &Walk, _: &Path, beat: &AtomicU64) -> Listed {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(20));
                beat.fetch_add(1, Ordering::Relaxed);
            }
            folder(&[])
        }
        let reach = Arc::new(Reach::new(Duration::from_millis(300)));
        let out = within_ten_seconds(below(&["/slow"]), &reach, slow);
        assert_eq!((out.listings.len(), out.failed.len()), (1, 0));
    }

    #[test]
    fn the_first_folders_are_those_of_a_whole_walk_in_its_order() {
        fn list(_: &Walk, dir: &Path, _: &AtomicU64) -> Listed {
            if dir.components().count() < 4 {
                let all: Vec<PathBuf> = (0..5).rev().map(|n| dir.join(n.to_string())).collect();
                return folder(&all.iter().map(PathBuf::as_path).collect::<Vec<_>>());
            }
            let song = |n: u32| WalkFile {
                name: format!("{n}.mp3"),
                size: 1,
                mtime_ns: 1,
                created_ms: 1,
                inode: 0,
                kind: FileKind::Audio,
            };
            Listed {
                files: (0..3).map(song).collect(),
                ..folder(&[])
            }
        }
        let reach = Arc::new(Reach::new(Duration::from_secs(60)));
        let all = within_ten_seconds(below(&["/b", "/a"]), &reach, list).listings;
        let some = Walk {
            first: Some(20),
            ..below(&["/b", "/a"])
        };
        let some = within_ten_seconds(some, &reach, list).listings;
        assert_eq!(all.len(), 62);
        let print = |l: &DirListing| (l.path.clone(), l.fingerprint);
        assert_eq!(some.iter().filter(|l| !l.files.is_empty()).count(), 7);
        assert!(
            some.iter()
                .map(print)
                .eq(all.iter().take(some.len()).map(print))
        );
    }

    #[test]
    fn glob_matches() {
        assert!(glob("*.nfo", "a.nfo"));
        assert!(glob("a*c", "abbc"));
        assert!(!glob("a*c", "abbd"));
        assert!(glob("exact", "exact"));
        assert!(!glob("exact", "exacts"));
    }

    #[test]
    fn glob_is_not_exponential() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let name = "a".repeat(255);
            let t = std::time::Instant::now();
            let hit = glob("*a*a*a*a*a*a*a*a*b", &name);
            let _ = tx.send((hit, t.elapsed()));
        });
        let (hit, took) = rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("glob did not finish");
        assert!(!hit);
        assert!(took < std::time::Duration::from_millis(10), "{took:?}");
    }

    #[test]
    fn glob_backtracks_correctly() {
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXbYbZc"));
        assert!(glob("*ab*", "xxabxx"));
        assert!(!glob("a*b*c", "aXbYbZ"));
        assert!(glob("é*", "éa"));
        assert!(glob("**x", "x"));
    }

    #[test]
    fn ignore_limits_and_errors() {
        let d = std::env::temp_dir().join(format!("walk-ignore-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join(".ignore");
        std::fs::write(&f, [0xFF, 0xFE, b'a']).unwrap();
        assert!(IgnoreRules::read(&d).is_err());
        std::fs::write(&f, b"").unwrap();
        assert!(IgnoreRules::read(&d).unwrap().unwrap().all);
        let mut text = String::from("a*b*c*d*e*f\n");
        text.push_str(&"x".repeat(300));
        text.push_str("\nok*\n");
        for i in 0..300 {
            text.push_str(&format!("p{i}\n"));
        }
        std::fs::write(&f, text).unwrap();
        let r = IgnoreRules::read(&d).unwrap().unwrap();
        assert!(r.skipped >= 2 && r.patterns.len() <= 256 && !r.all);
        assert!(r.patterns.iter().any(|p| p == "ok*"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn junk_and_relevance() {
        assert!(junk_dir(".recycle") && junk_dir(".downloads") && junk_dir("@eaDir"));
        assert!(!junk_dir("Movies"));
        assert!(
            relevant("a.mkv", false, false, false, false).is_some()
                && relevant("a.FLAC", false, false, false, false).is_some()
        );
        assert!(
            relevant("a.strm", false, false, false, false).is_none()
                && relevant("a.srt", false, false, false, false).is_none()
        );
        assert!(
            relevant(".hidden.mkv", false, false, false, false).is_none()
                && relevant("a.mkv.part", false, false, false, false).is_none()
        );
        // Lyric sidecars are listed in music libraries only.
        assert!(relevant("a.lrc", false, false, false, true) == Some(FileKind::Lyrics));
        assert!(relevant("a.txt", false, false, false, true) == Some(FileKind::Other));
        assert!(relevant("a.lrc", false, false, false, false).is_none());
        assert!(relevant("a.txt", false, false, false, false).is_none());
    }

    #[test]
    fn disc_parts_are_read_only_inside_video_ts() {
        assert_eq!(
            relevant("VTS_01_1.VOB", true, false, false, false),
            Some(FileKind::DiscPart)
        );
        assert!(relevant("VTS_01_1.VOB", false, false, false, false).is_none());
        assert!(is_video_ts(Path::new("/m/Film/video_ts")));
        assert!(!is_video_ts(Path::new("/m/Film")));
        assert!(is_bdmv_stream(Path::new("/m/Film/bdmv/Stream")));
        assert!(!is_bdmv_stream(Path::new("/m/Film/STREAM")));
        assert!(!is_bdmv_stream(Path::new("/m/Film/BDMV")));
        assert_eq!(
            unread_reason("A.ISO"),
            Some(("iso".to_owned(), UnreadReason::DiscImage))
        );
        assert_eq!(
            unread_reason("a.strm").map(|c| c.1),
            Some(UnreadReason::Strm)
        );
        assert_eq!(
            unread_reason("a.vob").map(|c| c.1),
            Some(UnreadReason::DiscPart)
        );
        assert!(unread_reason("a.txt").is_none() && unread_reason(".a.iso").is_none());
    }
}

#[cfg(test)]
mod created_tests {
    use super::*;

    #[test]
    fn created_ms_is_the_file_date_never_zero() {
        let dir = std::env::temp_dir().join(format!("walk-created-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.mkv");
        std::fs::write(&f, b"x").unwrap();
        let meta = std::fs::metadata(&f).unwrap();
        let at = created_ms(&meta);
        let now = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        // Creation time where the file system has it, the mtime otherwise: just now either way.
        assert!(at > 0 && (now - at).abs() < 60_000, "{at} vs {now}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
