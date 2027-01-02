//! Media files that are being read for somebody right now: a download, a stream, a conversion. Nothing may delete one of them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A download comes in pieces, with pauses between them.
const AFTER_A_DOWNLOAD: Duration = Duration::from_secs(60 * 60);

#[derive(Default)]
struct Use {
    readers: usize,
    /// Somebody fetches it to keep it: not before then.
    until: Option<Instant>,
}

static ALL: Mutex<BTreeMap<PathBuf, Use>> = Mutex::new(BTreeMap::new());

fn all() -> MutexGuard<'static, BTreeMap<PathBuf, Use>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The file is in use as long as this lives.
#[derive(Debug)]
pub struct InUse(PathBuf);

impl InUse {
    pub fn new(path: &Path) -> Self {
        let path = real(path);
        all().entry(path.clone()).or_default().readers += 1;
        Self(path)
    }

    /// It is fetched to be kept: the next piece may come a while after this one.
    pub fn to_keep(&self) {
        if let Some(u) = all().get_mut(&self.0) {
            u.until = Instant::now().checked_add(AFTER_A_DOWNLOAD);
        }
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut all = all();
        if let Some(u) = all.get_mut(&self.0) {
            u.readers = u.readers.saturating_sub(1);
            if u.until.is_some() {
                u.until = Instant::now().checked_add(AFTER_A_DOWNLOAD);
            }
        }
        let now = Instant::now();
        all.retain(|_, u| u.readers > 0 || u.until.is_some_and(|t| t > now));
    }
}

pub fn is_in_use(path: &Path) -> bool {
    let now = Instant::now();
    all()
        .get(&real(path))
        .is_some_and(|u| u.readers > 0 || u.until.is_some_and(|t| t > now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_in_use_while_read_and_a_while_after_a_download() {
        let (a, b) = (Path::new("/in-use/a.flac"), Path::new("/in-use/b.flac"));
        let two = (InUse::new(a), InUse::new(a));
        drop(two.0);
        assert!(is_in_use(a) && !is_in_use(b));
        drop(two.1);
        assert!(!is_in_use(a));
        let kept = InUse::new(b);
        kept.to_keep();
        drop(kept);
        assert!(is_in_use(b));
    }
}
