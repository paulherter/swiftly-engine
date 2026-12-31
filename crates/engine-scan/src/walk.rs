//! The parallel directory walker. Streams `read_dir` over a bounded thread pool, prunes junk,
//! never leaves the library roots through a symlink (SECURITY.md 2.5), survives unreadable
//! folders and symlink loops.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use engine_domain::{DirRow, UnreadClass, UnreadReason};
use swiftly_naming::FileKind;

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

struct Shared<'a> {
    queue: Mutex<VecDeque<(PathBuf, bool)>>,
    cv: Condvar,
    pending: AtomicUsize,
    out: Mutex<WalkResult>,
    visited: Mutex<HashSet<PathBuf>>,
    skipped: AtomicU64,
    roots: &'a [(PathBuf, PathBuf)],
    cancel: &'a AtomicBool,
    images: bool,
    books: bool,
    music: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// Walks `starts` with `threads` workers. `roots` are `(canonical, configured)` pairs of the
/// library roots: a symlink is followed only when its canonical target lies inside one of
/// them, and is then walked under its configured-root path. The folders in `without` are left out.
#[allow(clippy::too_many_arguments)]
pub fn walk(
    starts: &[Start],
    roots: &[(PathBuf, PathBuf)],
    without: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
    images: bool,
    books: bool,
    music: bool,
) -> WalkResult {
    walk_with(
        starts,
        roots,
        without,
        threads,
        cancel,
        [images, books, music],
        list_dir,
    )
}

fn walk_with(
    starts: &[Start],
    roots: &[(PathBuf, PathBuf)],
    without: &[PathBuf],
    threads: usize,
    cancel: &AtomicBool,
    [images, books, music]: [bool; 3],
    list: fn(&Shared<'_>, &Path, bool),
) -> WalkResult {
    let shared = Shared {
        queue: Mutex::new(VecDeque::new()),
        cv: Condvar::new(),
        pending: AtomicUsize::new(0),
        out: Mutex::new(WalkResult::default()),
        visited: Mutex::new(without.iter().cloned().collect()),
        skipped: AtomicU64::new(0),
        roots,
        cancel,
        images,
        books,
        music,
    };
    {
        let mut q = lock(&shared.queue);
        let mut seen = lock(&shared.visited);
        for s in starts {
            if seen.insert(s.path.clone()) {
                shared.pending.fetch_add(1, Ordering::SeqCst);
                q.push_back((s.path.clone(), s.recursive));
            }
        }
    }
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| worker(&shared, list));
        }
    });
    let mut out = std::mem::take(&mut *lock(&shared.out));
    out.skipped_symlinks = shared.skipped.load(Ordering::SeqCst);
    out.cancelled = cancel.load(Ordering::SeqCst);
    out.listings.sort_by(|a, b| a.path.cmp(&b.path));
    out.unread
        .sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.ext.cmp(&b.ext)));
    out
}

fn worker(sh: &Shared<'_>, list: fn(&Shared<'_>, &Path, bool)) {
    loop {
        let job = {
            let mut q = lock(&sh.queue);
            loop {
                if let Some(job) = q.pop_front() {
                    break Some(job);
                }
                if sh.pending.load(Ordering::SeqCst) == 0 {
                    break None;
                }
                q = match sh.cv.wait(q) {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
            }
        };
        let Some((path, recursive)) = job else {
            sh.cv.notify_all();
            return;
        };
        // A panic must still reach the pending count below, else every other worker waits forever.
        if !sh.cancel.load(Ordering::SeqCst)
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| list(sh, &path, recursive)))
                .is_err()
        {
            tracing::warn!(dir = %path.display(), "listing a folder panicked, it counts as failed");
            lock(&sh.out).failed.push(path);
        }
        let _q = lock(&sh.queue);
        if sh.pending.fetch_sub(1, Ordering::SeqCst) == 1 {
            sh.cv.notify_all();
        }
    }
}

/// The configured-root path of a canonical path, `None` when it lies outside every root.
fn inside_roots(sh: &Shared<'_>, canonical: &Path) -> Option<PathBuf> {
    sh.roots.iter().find_map(|(canon, configured)| {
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

fn list_dir(sh: &Shared<'_>, dir: &Path, recursive: bool) {
    let Ok(read) = std::fs::read_dir(dir) else {
        lock(&sh.out).failed.push(dir.to_path_buf());
        return;
    };
    let ignore = match IgnoreRules::read(dir) {
        Ok(i) => i,
        Err(msg) => {
            // Unusable .ignore: keep the folder's items (it is "failed"), tell the admin.
            let mut out = lock(&sh.out);
            out.warnings.push(msg);
            out.failed.push(dir.to_path_buf());
            return;
        }
    };
    if let Some(i) = ignore.as_ref().filter(|i| i.skipped > 0) {
        lock(&sh.out).warnings.push(format!(
            "{}: {} .ignore patterns skipped (limits: {MAX_PATTERNS} patterns, {MAX_STARS} stars, {MAX_PATTERN_LEN} chars)",
            dir.display(),
            i.skipped
        ));
    }
    if ignore.as_ref().is_some_and(|i| i.all) {
        return; // the whole folder is ignored: it is simply not listed
    }
    let in_video_ts = is_video_ts(dir);
    let mut files: Vec<WalkFile> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut entries = 0u32;
    let mut read_failed = false;
    for entry in read {
        let Ok(entry) = entry else {
            read_failed = true;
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
                read_failed |= no_answer(&e);
                continue;
            }
        };
        let path = entry.path();
        let (is_dir, is_file, meta) = if ft.is_symlink() {
            let canonical = match std::fs::canonicalize(&path) {
                Ok(c) => c,
                Err(e) => {
                    read_failed |= no_answer(&e); // else a dangling link
                    continue;
                }
            };
            let Some(display) = inside_roots(sh, &canonical) else {
                sh.skipped.fetch_add(1, Ordering::SeqCst);
                continue;
            };
            let meta = match std::fs::metadata(&canonical) {
                Ok(m) => m,
                Err(e) => {
                    read_failed |= no_answer(&e);
                    continue;
                }
            };
            if meta.is_dir() {
                // A linked folder is walked under its real path, once.
                if junk_dir(name) || !lock(&sh.visited).insert(display.clone()) {
                    continue;
                }
                subdirs.push(display);
                continue;
            }
            (false, meta.is_file(), Some(meta))
        } else {
            (ft.is_dir(), ft.is_file(), None)
        };
        if is_dir {
            if !junk_dir(name) && lock(&sh.visited).insert(path.clone()) {
                subdirs.push(path);
            }
        } else if is_file
            && let Some(kind) = relevant(name, in_video_ts, sh.images, sh.books, sh.music)
        {
            let meta = match meta {
                Some(m) => m,
                None => match entry.metadata() {
                    Ok(m) => m,
                    Err(e) => {
                        read_failed |= no_answer(&e);
                        continue;
                    }
                },
            };
            files.push(WalkFile {
                name: name.to_owned(),
                size: meta.len(),
                mtime_ns: mtime_ns(&meta),
                created_ms: created_ms(&meta),
                inode: inode(&meta),
                kind,
            });
        } else if is_file && let Some((ext, reason)) = unread_reason(name) {
            let mut out = lock(&sh.out);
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
    }
    if read_failed && entries == 0 {
        lock(&sh.out).failed.push(dir.to_path_buf());
        return;
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let n_sub = u32::try_from(subdirs.len()).unwrap_or(u32::MAX);
    let dir_mtime = std::fs::metadata(dir).map_or(0, |m| mtime_ns(&m));
    let listing = DirListing {
        path: dir.to_path_buf(),
        mtime_ns: dir_mtime,
        subdirs: n_sub,
        fingerprint: fingerprint(&files, n_sub),
        files,
    };
    if read_failed {
        // A partial listing is still a listing, but never trusted for "vanished" decisions.
        lock(&sh.out).failed.push(dir.to_path_buf());
    }
    lock(&sh.out).listings.push(listing);
    if recursive {
        let mut q = lock(&sh.queue);
        for s in subdirs {
            sh.pending.fetch_add(1, Ordering::SeqCst);
            q.push_back((s, true));
        }
        sh.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_folder_does_not_hang_the_walk() {
        fn boom(_: &Shared<'_>, _: &Path, _: bool) {
            panic!("listing failed");
        }
        let starts: Vec<Start> = ["/a", "/b", "/c"]
            .iter()
            .map(|p| Start {
                path: PathBuf::from(p),
                recursive: true,
            })
            .collect();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let out = walk_with(&starts, &[], &[], 2, &cancel, [false; 3], boom);
            let _ = tx.send(out.failed.len());
        });
        let failed = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("walk hung after a panic");
        assert_eq!(failed, 3);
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
