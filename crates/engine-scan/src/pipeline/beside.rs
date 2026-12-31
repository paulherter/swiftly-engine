//! Pictures and NFO files beside the media. They are no part of a folder's fingerprint, so a new,
//! moved or deleted one is found here, and the metadata job is asked to look at its title again
//! instead of a week later.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use engine_domain::{DirRef, DirRow, Id, ImageOwner, ItemKind, LibraryKind, Result};

use super::Run;
use crate::walk::DirListing;

/// A file may land in a folder while that folder is being read: this much is looked at twice.
const OVERLAP_MS: i64 = 60_000;

/// A file the metadata job reads: an NFO or a picture.
pub(super) fn is_beside(name: &str) -> bool {
    !name.starts_with('.')
        && name.rsplit_once('.').is_some_and(|(_, ext)| {
            ["nfo", "jpg", "jpeg", "png", "webp"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        })
}

/// When the file came to its place: a copy that keeps its old date is new all the same.
fn arrived_ms(meta: &std::fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ctime()
            .saturating_mul(1000)
            .saturating_add(meta.ctime_nsec() / 1_000_000)
    }
    #[cfg(not(unix))]
    {
        crate::walk::mtime_ns(meta) / 1_000_000
    }
}

fn arrived_since(dir: &Path, since: i64) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok().filter(|n| is_beside(n))?;
            let meta = e.metadata().ok()?;
            (meta.is_file() && arrived_ms(&meta) >= since).then_some(name)
        })
        .collect()
}

fn lies_in(path: &Path, folders: &[PathBuf]) -> bool {
    folders.iter().any(|f| path.starts_with(f))
}

fn stem(name: &str) -> String {
    name.rsplit_once('.').map_or(name, |x| x.0).to_lowercase()
}

impl Run<'_> {
    /// Titles whose pictures or NFO files changed since the last scan are filled again soon.
    /// `touched` are such files a file event named; `away` are folders nothing is known about now
    /// (a drive that is not there): what lies in them is not gone. `stale` are titles already known
    /// to need it.
    pub(super) fn look_beside(
        &mut self,
        listings: &[DirListing],
        known: &HashMap<&Path, &DirRow>,
        touched: &[PathBuf],
        away: &[PathBuf],
        mut stale: BTreeSet<Id>,
    ) -> Result<()> {
        // In a photo library the pictures are the titles.
        let Some(meta) = self.s.meta.clone() else {
            return Ok(());
        };
        if self.lib.kind == LibraryKind::Photos {
            return Ok(());
        }
        let mut maybe_dead: BTreeSet<Id> = BTreeSet::new();
        for item in std::mem::take(&mut self.moved) {
            maybe_dead.insert(item);
            maybe_dead.extend(self.above(item)?);
        }
        for l in listings.iter().filter(|l| !lies_in(&l.path, away)) {
            let Some(d) = known.get(l.path.as_path()) else {
                continue; // new here: its titles are filled anyway
            };
            let mut names: Vec<String> = touched
                .iter()
                .filter(|p| p.parent() == Some(l.path.as_path()))
                .filter_map(|p| Some(p.file_name()?.to_str()?.to_owned()))
                .collect();
            if l.mtime_ns != d.mtime_ns {
                let (at, since) = (l.path.clone(), d.seen_at - OVERLAP_MS);
                let new = self.ask_at(&l.path, move || arrived_since(&at, since));
                let Some(new) = new else {
                    continue; // its drive hangs: looked at again next time
                };
                names.extend(new);
                let healthy = d.missing_since.is_none() && d.unreadable_since.is_none();
                if healthy && l.fingerprint == d.fingerprint {
                    let at = DirRef {
                        library: self.lib.id,
                        abs_path: l.path.clone(),
                    };
                    self.s.repos.dirs.upsert(
                        &at,
                        d.parent_id,
                        d.fingerprint,
                        l.mtime_ns,
                        l.subdirs,
                        self.now,
                    )?;
                }
            } else if names.is_empty() {
                continue;
            }
            let (named, all) = self.titles_of(d, &names, known)?;
            stale.extend(named);
            maybe_dead.extend(all);
        }
        for id in maybe_dead {
            if self.drop_dead_pictures(id, away)? {
                stale.insert(id);
            }
        }
        let stale: Vec<Id> = stale.into_iter().collect();
        for chunk in stale.chunks(500) {
            meta.mark_meta_stale(chunk)?;
        }
        Ok(())
    }

    /// Titles with a picture that was written over in place: its folder keeps its time, so only size
    /// and time of the picture itself tell. Asks only where the walk has just been, and opens nothing.
    /// When the system answered the whole walk from memory, this may wake a sleeping disk once.
    pub(super) fn pictures_written_over(
        &self,
        root: &Path,
        listings: &[DirListing],
        out: &mut BTreeSet<Id>,
    ) -> Result<()> {
        const PAGE: u32 = 1000;
        if self.s.meta.is_none() || self.lib.kind == LibraryKind::Photos {
            return Ok(());
        }
        let walked: HashSet<&Path> = listings.iter().map(|l| l.path.as_path()).collect();
        let root = root.to_string_lossy();
        let mut by_folder: BTreeMap<PathBuf, Vec<(Id, PathBuf, String)>> = BTreeMap::new();
        let mut after = 0;
        loop {
            let page = self.s.repos.images.list_below(&root, after, PAGE)?;
            let whole = page.len() == PAGE as usize;
            for (n, i) in page {
                after = n;
                let path = PathBuf::from(&i.path);
                let Some(folder) = path.parent().filter(|f| walked.contains(f)) else {
                    continue;
                };
                if i.owner == ImageOwner::Item && i.source == "local" {
                    let folder = folder.to_path_buf();
                    let all = by_folder.entry(folder).or_default();
                    all.push((i.owner_id, path, i.tag));
                }
            }
            if !whole {
                break;
            }
        }
        for (folder, pictures) in by_folder {
            if self.s.cancel.load(Ordering::Relaxed) {
                break;
            }
            let changed = self.ask_at(&folder, move || {
                let other = |(item, path, tag): (Id, PathBuf, String)| {
                    let meta = std::fs::symlink_metadata(&path).ok()?;
                    let new =
                        meta.is_file() && engine_meta::local::picture_tag(&path, &meta) != tag;
                    new.then(|| (item, arrived_ms(&meta)))
                };
                pictures.into_iter().filter_map(other).collect::<Vec<_>>()
            });
            // A drive that hangs is looked at again next time.
            for (item, at) in changed.unwrap_or_default() {
                // One the title was filled with since and that did not do is not asked for again.
                let filled = self.s.repos.items.by_id(item)?.and_then(|i| i.metadata_at);
                if filled.is_some_and(|f| at + OVERLAP_MS >= f) {
                    out.insert(item);
                }
            }
        }
        Ok(())
    }

    /// The titles these files of a folder belong to, and every title with files in the folder.
    fn titles_of(
        &self,
        dir: &DirRow,
        names: &[String],
        known: &HashMap<&Path, &DirRow>,
    ) -> Result<(BTreeSet<Id>, BTreeSet<Id>)> {
        let live = |d: Id| -> Result<Vec<(String, Id)>> {
            let rows = self.s.repos.files.list_dir(d)?;
            Ok(rows
                .into_iter()
                .filter(|f| f.missing_since.is_none())
                .filter_map(|f| Some((stem(&f.name), f.item_id?)))
                .collect())
        };
        let files = live(dir.id)?;
        // Whom `poster.jpg` or `tvshow.nfo` speaks for: a film, or what lies above the episodes.
        let mut holders: BTreeSet<Id> = BTreeSet::new();
        let mut seen: BTreeSet<Id> = BTreeSet::new();
        let mut hold = |item: Id| -> Result<()> {
            let Some(row) = self.s.repos.items.by_id(item)? else {
                return Ok(());
            };
            if row.kind == ItemKind::Movie {
                holders.insert(item);
            } else if row.parent_id.is_some_and(|p| seen.insert(p)) {
                holders.extend(self.above(item)?);
            }
            Ok(())
        };
        for (_, item) in &files {
            hold(*item)?;
        }
        if files.is_empty() {
            // The folder of a series or an artist: one file of each folder below says whose it is.
            for d in known
                .values()
                .filter(|d| d.path.parent() == Some(dir.path.as_path()))
            {
                if let Some((_, item)) = live(d.id)?.first() {
                    hold(*item)?;
                }
            }
        }
        let mut named = BTreeSet::new();
        for name in names {
            let name = stem(name);
            let own: Vec<Id> = files
                .iter()
                .filter(|(f, _)| {
                    name.strip_prefix(f.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
                })
                .map(|(_, item)| *item)
                .collect();
            if own.is_empty() {
                named.extend(&holders);
            } else {
                named.extend(own);
            }
        }
        holders.extend(files.iter().map(|(_, item)| *item));
        Ok((named, holders))
    }

    /// What `call` finds out at a place in the library, `None` when its drive hangs.
    fn ask_at<T: Send + 'static>(
        &self,
        at: &Path,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let roots = self.lib.roots.iter().filter(|r| at.starts_with(r));
        let root = roots.max_by_key(|r| r.components().count());
        let drive = self.s.reach.drive(at, root.map_or(at, PathBuf::as_path));
        self.s.reach.ask(&drive, call)
    }

    /// The containers around an item: season and series, album and artist.
    fn above(&self, item: Id) -> Result<Vec<Id>> {
        let items = &self.s.repos.items;
        let mut out = Vec::new();
        let mut at = items.by_id(item)?.and_then(|i| i.parent_id);
        while let Some(p) = at.filter(|_| out.len() < 8) {
            out.push(p);
            at = items.by_id(p)?.and_then(|i| i.parent_id);
        }
        Ok(out)
    }

    /// Takes away the pictures of an item that lay beside the media and are gone or moved on with
    /// the folder; true when there was one.
    fn drop_dead_pictures(&self, item: Id, away: &[PathBuf]) -> Result<bool> {
        let images = &self.s.repos.images;
        let all = images.list(ImageOwner::Item, item)?;
        let dead = |path: &str| {
            !lies_in(Path::new(path), away) && {
                let at = PathBuf::from(path);
                self.ask_at(Path::new(path), move || super::is_gone(&at)) == Some(true)
            }
        };
        let (gone, stay): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|i| i.source == "local" && dead(&i.path));
        if gone.is_empty() {
            return Ok(false);
        }
        images.delete_for_owner(ImageOwner::Item, item)?;
        for i in stay {
            images.set(i)?;
        }
        Ok(true)
    }
}
