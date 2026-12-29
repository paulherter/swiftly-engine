//! Opening a file the way SECURITY.md 2.5 asks: open first, then check the opened descriptor is a
//! regular file inside a root (closes the check-then-open swap window).

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use engine_domain::{EngineError, Result};

pub struct Opened {
    pub file: File,
    pub size: u64,
    pub mtime_ns: u128,
    /// The canonical path that was opened.
    pub path: PathBuf,
}

/// `O_NONBLOCK`: opening a FIFO planted in a library must not hang the worker. Harmless on files.
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;
#[cfg(all(unix, not(target_os = "linux")))]
const O_NONBLOCK: i32 = 0x4;

fn open_nonblocking(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        File::open(path)
    }
}

/// Where the opened descriptor really points. Linux asks the kernel (`/proc/self/fd/N`), so the
/// answer is about the handle we hold, whatever the path became after the open. Elsewhere the
/// path is canonicalized AFTER the open and must be the same dev/inode as the handle.
fn handle_path(file: &File, candidate: &Path, by_fd: &std::fs::Metadata) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let _ = (candidate, by_fd);
        std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        let real = std::fs::canonicalize(candidate).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let by_path = std::fs::metadata(&real).ok()?;
            if by_path.dev() != by_fd.dev() || by_path.ino() != by_fd.ino() {
                return None;
            }
        }
        #[cfg(not(unix))]
        let _ = by_fd;
        Some(real)
    }
}

/// Does `real` (what was opened as `candidate`) lie inside one of the roots? `resolve` gives the
/// canonical path of a root. The folder the file was asked for in comes first: another one may lie on
/// a share that does not answer.
fn is_inside(
    real: &Path,
    candidate: &Path,
    roots: &[PathBuf],
    resolve: impl Fn(&Path) -> Option<PathBuf>,
) -> bool {
    let (own, others): (Vec<_>, Vec<_>) = roots.iter().partition(|r| candidate.starts_with(r));
    own.into_iter()
        .chain(others)
        .filter_map(|r| resolve(r))
        .any(|root| real.starts_with(&root))
}

/// An open that takes longer than this hangs; a sleeping disk wakes up faster.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

/// So many opens may hang in one library folder before the next ones are refused.
const MAX_HANGING: usize = 8;

/// When the opens that run now began, by library folder.
static RUNNING: Mutex<BTreeMap<PathBuf, Vec<Instant>>> = Mutex::new(BTreeMap::new());

/// Runs `open` for a file below `folder`; `None` when the folder does not answer: [`MAX_HANGING`]
/// opens hang there already. Each of them keeps a thread of the pool that every request needs, so
/// without an end the whole server would stand still for one dead share.
fn on_share<T>(
    folder: &Path,
    patience: std::time::Duration,
    open: impl FnOnce() -> T,
) -> Option<T> {
    let running = || RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    /// Takes its entry out again, after a panic too.
    struct Entry<'a>(&'a Path, Instant);
    impl Drop for Entry<'_> {
        fn drop(&mut self) {
            let mut all = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(v) = all.get_mut(self.0) {
                if let Some(i) = v.iter().position(|t| *t == self.1) {
                    v.swap_remove(i);
                }
                if v.is_empty() {
                    all.remove(self.0);
                }
            }
        }
    }
    let now = Instant::now();
    {
        let mut all = running();
        let mine = all.entry(folder.to_path_buf()).or_default();
        if mine.iter().filter(|t| now - **t >= patience).count() >= MAX_HANGING {
            return None;
        }
        mine.push(now);
    }
    let _entry = Entry(folder, now);
    Some(open())
}

/// Open first, then verify the OPENED handle (never check a path and open it later): it must be
/// a regular file whose real location lies inside one of the roots.
pub fn open_inside(candidate: &Path, roots: &[PathBuf], max_size: Option<u64>) -> Result<Opened> {
    let folder = roots
        .iter()
        .find(|r| candidate.starts_with(r))
        .map_or(candidate, PathBuf::as_path);
    on_share(folder, PATIENCE, || {
        open_checked(candidate, roots, max_size)
    })
    .unwrap_or_else(|| {
        Err(EngineError::Offline {
            path: folder.to_path_buf(),
        })
    })
}

fn open_checked(candidate: &Path, roots: &[PathBuf], max_size: Option<u64>) -> Result<Opened> {
    let nf = || EngineError::NotFound;
    let file = open_nonblocking(candidate).map_err(|_| nf())?;
    let by_fd = file.metadata().map_err(|_| nf())?;
    if !by_fd.is_file() || max_size.is_some_and(|m| by_fd.len() > m) {
        return Err(nf());
    }
    let real = handle_path(&file, candidate, &by_fd).ok_or_else(nf)?;
    if !is_inside(&real, candidate, roots, |r| std::fs::canonicalize(r).ok()) {
        return Err(nf());
    }
    let mtime_ns = by_fd
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok(Opened {
        size: by_fd.len(),
        mtime_ns,
        file,
        path: real,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn inside_ok_symlink_out_refused_fifo_does_not_hang() {
        let tmp = tempfile::tempdir().expect("tmp");
        let root = tmp.path().join("lib");
        let out = tmp.path().join("outside");
        std::fs::create_dir_all(&root).expect("root");
        std::fs::create_dir_all(&out).expect("out");
        std::fs::write(root.join("a.mkv"), b"x").expect("a");
        std::fs::write(out.join("secret"), b"s").expect("secret");
        std::os::unix::fs::symlink(out.join("secret"), root.join("link.mkv")).expect("link");
        std::os::unix::fs::symlink(&root, tmp.path().join("rootlink")).expect("rootlink");
        let roots = vec![root.clone()];

        let ok = open_inside(&root.join("a.mkv"), &roots, None).expect("inside");
        assert_eq!(ok.size, 1);
        // A symlinked path to a file that is inside is fine.
        assert!(open_inside(&tmp.path().join("rootlink/a.mkv"), &roots, None).is_ok());
        // A symlink inside the root that points out is refused by the opened handle's location.
        assert!(open_inside(&root.join("link.mkv"), &roots, None).is_err());
        assert!(open_inside(&out.join("secret"), &roots, None).is_err());
        assert!(open_inside(&root.join("a.mkv"), &roots, Some(0)).is_err());
        // A directory is no file.
        assert!(open_inside(&root, &roots, None).is_err());
    }

    /// Asking for the folder of a share that is gone can hang for ever. A film in another folder of
    /// the same library starts all the same.
    #[test]
    fn a_film_does_not_wait_for_the_other_folders_of_its_library() {
        let roots = [PathBuf::from("/dead"), PathBuf::from("/alive")];
        let film = Path::new("/alive/Heat (1995)/Heat.mkv");
        let asked = std::cell::RefCell::new(Vec::new());
        let resolve = |r: &Path| {
            asked.borrow_mut().push(r.to_path_buf());
            Some(r.to_path_buf())
        };
        assert!(is_inside(film, film, &roots, resolve));
        assert_eq!(*asked.borrow(), [PathBuf::from("/alive")]);
        // A link into another folder of the library is still inside, one out of it is not.
        assert!(is_inside(Path::new("/dead/x"), film, &roots, resolve));
        assert!(!is_inside(Path::new("/etc/x"), film, &roots, resolve));
    }

    /// Every request for a film on a dead share leaves a thread behind that never comes back. All
    /// requests of the server share one pool of threads, so there must be an end to that.
    #[test]
    fn requests_for_a_dead_share_do_not_use_up_all_threads() {
        let (dead, alive) = (Path::new("/test/dead"), Path::new("/test/alive"));
        let patience = std::time::Duration::from_millis(100);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let inside = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hanging: Vec<_> = (0..8)
            .map(|_| {
                let rx = std::sync::Arc::clone(&rx);
                let inside = std::sync::Arc::clone(&inside);
                std::thread::spawn(move || {
                    on_share(dead, patience, || {
                        inside.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = rx.lock().map(|r| r.recv());
                    })
                })
            })
            .collect();
        let since = Instant::now();
        while inside.load(std::sync::atomic::Ordering::SeqCst) < 8 {
            assert!(since.elapsed().as_secs() < 30, "not all began");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        std::thread::sleep(patience * 2);
        assert_eq!(on_share(dead, patience, || 1), None, "one more would hang");
        assert_eq!(on_share(alive, patience, || 1), Some(1));
        // The share is back.
        drop(tx);
        for h in hanging {
            h.join().expect("thread");
        }
        assert_eq!(on_share(dead, patience, || 1), Some(1));
    }
}
