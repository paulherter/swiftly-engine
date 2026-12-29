//! Pictures whose `image` row is there while the file below `/cache` is gone: the cache was
//! emptied, the database kept (new disk, restored backup). Whoever made such a picture makes it
//! again from this list: the scanner from the media file, the metadata jobs from their source.
//!
//! The rows are compared with the folders once per start and once more when a folder was emptied
//! while the server ran (its marker file is gone): one listing per folder, no look at each file,
//! and nothing but one look at the marker on every other call. A picture is handed out once; one
//! that can not be made again is not asked for until the next start.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use engine_domain::{ImageOwner, ImageRepo, ImageRow, Result};

/// Lies in a folder that was compared with the database; gone when somebody emptied the folder.
const MARKER: &str = ".compared";
const PAGE: u32 = 2000;
/// After a source did not answer.
pub(crate) const RETRY_AFTER_MS: i64 = 10 * 60 * 1000;

#[derive(Default)]
struct State {
    looked: bool,
    /// The marker could be written, so a missing one means something.
    marked: bool,
    queue: VecDeque<ImageRow>,
    /// Asked for again with [`LostPictures::ask_again`] only.
    parked: Vec<ImageRow>,
    retry_at: i64,
}

/// The lost pictures below one folder of the cache.
pub struct LostPictures {
    folder: PathBuf,
    state: Mutex<State>,
}

impl LostPictures {
    pub fn new(folder: PathBuf) -> Self {
        LostPictures {
            folder,
            state: Mutex::default(),
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The next picture whose file is still missing; `None` when there is none, or when its
    /// source did not answer a moment ago.
    pub fn next(&self, images: &dyn ImageRepo, now: i64) -> Result<Option<ImageRow>> {
        let mut st = self.state();
        if crate::backoff::rests(st.retry_at, now) {
            return Ok(None);
        }
        let marker = self.folder.join(MARKER);
        if !st.looked || (st.marked && !marker.exists()) {
            st.queue = lost_below(images, &self.folder)?.into();
            st.parked.clear();
            st.looked = true;
            st.marked = std::fs::create_dir_all(&self.folder)
                .and_then(|()| std::fs::write(&marker, b""))
                .is_ok();
            if !st.queue.is_empty() {
                tracing::info!(
                    pictures = st.queue.len(),
                    folder = %self.folder.display(),
                    "pictures are missing in the cache, they are made again"
                );
            }
        }
        while let Some(row) = st.queue.pop_front() {
            // Another picture with the same file, a scan or a refresh may have been faster.
            let current = images
                .list(row.owner, row.owner_id)?
                .iter()
                .any(|i| i.kind == row.kind && i.idx == row.idx && i.path == row.path);
            if current && !Path::new(&row.path).is_file() {
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    /// The source did not answer: this picture and the rest wait a while.
    pub fn retry_later(&self, row: ImageRow, now: i64) {
        let mut st = self.state();
        st.queue.push_back(row);
        st.retry_at = now + RETRY_AFTER_MS;
    }

    /// The media file is not there right now (a share that is not mounted).
    pub fn park(&self, row: ImageRow) {
        self.state().parked.push(row);
    }

    /// Puts the parked pictures back in the list.
    pub fn ask_again(&self) {
        let mut st = self.state();
        let parked = std::mem::take(&mut st.parked);
        st.queue.extend(parked);
    }
}

/// The rows below `folder` without a file: titles before people, covers before the rest.
fn lost_below(images: &dyn ImageRepo, folder: &Path) -> Result<Vec<ImageRow>> {
    let mut dirs: HashMap<PathBuf, Option<HashSet<OsString>>> = HashMap::new();
    let mut lost = Vec::new();
    let mut after = 0;
    loop {
        let page = images.list_below(&folder.to_string_lossy(), after, PAGE)?;
        let Some(last) = page.last() else { break };
        after = last.0;
        for (_, row) in page {
            let path = Path::new(&row.path);
            let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
                continue;
            };
            if !dirs.contains_key(dir) {
                dirs.insert(dir.to_path_buf(), names_in(dir));
            }
            // A folder that can not be read says nothing about its files.
            if let Some(Some(names)) = dirs.get(dir)
                && !names.contains(name)
            {
                lost.push(row);
            }
        }
    }
    lost.sort_by_key(|r| {
        (
            r.owner != ImageOwner::Item,
            !matches!(r.kind.as_str(), "primary" | "poster"),
        )
    });
    Ok(lost)
}

/// The file names in a folder; empty when the folder is gone, `None` when it can not be read.
fn names_in(dir: &Path) -> Option<HashSet<OsString>> {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<_>>()
            .ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(HashSet::new()),
        Err(_) => None,
    }
}
