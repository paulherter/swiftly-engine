//! Libraries for folders that appear while the server runs. Boot makes a library for every top
//! folder of the media dir (`ensure_libraries` logic in lib.rs); this module repeats that for
//! folders that are new since boot, so "just create /media/Shows" needs no restart.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use engine_db::Store;
use engine_domain::LibraryRepo;

use crate::config::Config;
use crate::scanner::LibraryScanner;

pub struct NewLibraries {
    store: Store,
    cfg: Config,
    scanner: Arc<dyn LibraryScanner>,
    /// Folders already seen (boot or an earlier check). A folder in here is never added again:
    /// a library the admin removed stays removed, also after a restart (`LibraryRepo::left_out`).
    known: Mutex<HashSet<PathBuf>>,
    /// New folders with no media file yet (just created, still being copied, or holding other
    /// files, books or photos): looked into again only when their modification time changes, at
    /// most every `RECHECK` otherwise, so an unrelated folder does not keep a NAS disk awake.
    waiting: Mutex<HashMap<PathBuf, Waiting>>,
}

struct Waiting {
    modified: Option<SystemTime>,
    looked: Instant,
    /// The log has its line about a folder of books or photos.
    logged: bool,
}

/// How often a waiting folder whose own modification time did not change is looked into again
/// (files copied deep into it do not change it).
const RECHECK: Duration = Duration::from_secs(30 * 60);

impl NewLibraries {
    /// `None` when `SWIFTLY_LIBRARIES` is set: the admin chose the libraries, nothing is added.
    pub fn new(
        store: &Store,
        cfg: &Config,
        scanner: Arc<dyn LibraryScanner>,
        boot_roots: Vec<PathBuf>,
    ) -> Option<Arc<Self>> {
        if cfg.libraries.is_some() {
            return None;
        }
        Some(Arc::new(Self {
            store: store.clone(),
            cfg: cfg.clone(),
            scanner,
            known: Mutex::new(boot_roots.into_iter().collect()),
            waiting: Mutex::new(HashMap::new()),
        }))
    }

    /// Reads the media dir's top level (one `read_dir`), adds libraries for new folders exactly
    /// as boot does, then scans them. Only new folders are looked into, and a folder is typed
    /// only once it holds a media file (an empty folder would fall back to "movies" for good).
    /// Returns the number of libraries created.
    pub fn check(&self) -> usize {
        let specs: Vec<_> = {
            let known = self.known.lock().unwrap_or_else(|p| p.into_inner());
            let mut waiting = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
            let existing = LibraryRepo::list(&self.store).unwrap_or_default();
            let left_out = LibraryRepo::left_out(&self.store).unwrap_or_default();
            let top = crate::detect::top_folders(&self.cfg.media_dir);
            waiting.retain(|root, _| top.iter().any(|(_, r)| r == root));
            let now = Instant::now();
            let fresh: Vec<_> = top
                .into_iter()
                .filter(|(_, root)| !known.contains(root) && !left_out.contains(root))
                // A folder inside an existing library (also the "Media" library for loose files at
                // the top) is part of it, not a new library.
                .filter(|(_, root)| {
                    !existing
                        .iter()
                        .flat_map(|l| &l.roots)
                        .any(|r| root.starts_with(r) || r.starts_with(root))
                })
                .collect();
            fresh
                .into_iter()
                .filter_map(|(name, root)| {
                    let modified = std::fs::metadata(&root).and_then(|m| m.modified()).ok();
                    let before = waiting.get(&root);
                    if before.is_some_and(|w| {
                        w.modified == modified && now.duration_since(w.looked) < RECHECK
                    }) {
                        return None;
                    }
                    let mut logged = before.is_some_and(|w| w.logged);
                    let kind = match crate::detect::kind_of_folder(&name, &root) {
                        Some(k) if crate::detect::adds_itself(k) => k,
                        // Nothing yet, or books and photos: other files may follow.
                        found => {
                            if let Some(k) = found
                                && !logged
                            {
                                tracing::info!(
                                    folder = %root.display(), kind = k.as_str(),
                                    "folder not added as a library: books and photos are not shown"
                                );
                                logged = true;
                            }
                            waiting.insert(
                                root,
                                Waiting {
                                    modified,
                                    looked: now,
                                    logged,
                                },
                            );
                            return None;
                        }
                    };
                    waiting.remove(&root);
                    Some(crate::detect::LibrarySpec { name, root, kind })
                })
                .collect()
        };
        if specs.is_empty() {
            return 0;
        }
        let roots: Vec<PathBuf> = specs.iter().map(|s| s.root.clone()).collect();
        let mut problems = Vec::new();
        let ids = crate::apply_libraries(&self.store, &self.cfg, specs, &mut problems);
        for p in &problems {
            tracing::warn!(problem = %p.id, "new library not added");
        }
        // Only a folder that is a library now is known; a refused one (a permission or a cache
        // folder inside it at that moment) is tried again at the next check, as a restart would.
        let existing = LibraryRepo::list(&self.store).unwrap_or_default();
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        for root in roots {
            let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if existing
                .iter()
                .any(|l| l.roots.contains(&root) || l.roots.contains(&canonical))
            {
                known.insert(root);
            }
        }
        drop(known);
        for id in &ids {
            self.scanner.scan_library(*id);
        }
        ids.len()
    }
}
