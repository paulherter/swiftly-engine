//! Drives mounted on a folder inside a library folder (`/media/disk2` in a library on `/media`).
//! When such a drive is away its folder stays and is empty, just as if somebody had deleted all of
//! it. So these folders are remembered, also over a restart: a machine often starts before its
//! drives do. An empty one counts as away, unless the very drive that was seen there with things on it
//! is still mounted: then somebody emptied it. Whoever is done with a drive deletes its folder.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::walk::DirListing;
use crate::watch;

/// The drive that was mounted when there was something in the folder. The system gives the numbers
/// anew at every start, so one says something only until the next.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    dev: u64,
    boot: String,
}

impl Seen {
    /// `path`, tab, number, tab, start of the system.
    fn parse(line: &str) -> Option<(&str, Seen)> {
        let (rest, boot) = line.rsplit_once('\t')?;
        let (path, dev) = rest.rsplit_once('\t')?;
        let seen = Seen {
            dev: dev.parse().ok()?,
            boot: boot.to_owned(),
        };
        Some((path, seen))
    }
}

pub(crate) struct Mounts {
    /// One path per line, with the drive last seen there ([`Seen`]).
    file: PathBuf,
    changing: Mutex<()>,
}

impl Mounts {
    pub fn new(cache_dir: &Path) -> Self {
        Mounts {
            file: cache_dir.join("mounts.txt"),
            changing: Mutex::new(()),
        }
    }

    pub fn list(&self) -> BTreeSet<PathBuf> {
        self.read().into_keys().collect()
    }

    fn read(&self) -> BTreeMap<PathBuf, Option<Seen>> {
        std::fs::read_to_string(&self.file)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with('/'))
            .map(|l| match Seen::parse(l) {
                Some((path, seen)) => (PathBuf::from(path), Some(seen)),
                None => (PathBuf::from(l), None),
            })
            .collect()
    }

    /// Learns from a walk where drives are mounted; returns the walked folders whose drive is away.
    /// `empty` says whether there is nothing in a folder, or no answer to be had.
    pub fn compare(&self, listings: &[DirListing], empty: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        self.compare_on(
            listings,
            read("/proc/sys/kernel/random/boot_id").trim(),
            &read("/proc/self/mountinfo"),
            empty,
        )
    }

    /// `boot` names this run of the machine (empty: nobody knows), `mountinfo` is what is mounted.
    fn compare_on(
        &self,
        listings: &[DirListing],
        boot: &str,
        mountinfo: &str,
        empty: impl Fn(&Path) -> bool,
    ) -> Vec<PathBuf> {
        let _changing = self.changing.lock().unwrap_or_else(|p| p.into_inner());
        let known = self.read();
        let mut now = known.clone();
        let mut away = Vec::new();
        let by_path: HashMap<&Path, &DirListing> =
            listings.iter().map(|l| (l.path.as_path(), l)).collect();
        for l in listings {
            let above = l.path.parent().and_then(|p| by_path.get(p));
            let other_drive = above.map(|a| a.dev != l.dev);
            let bare = l.files.is_empty() && l.subdirs == 0;
            let here = Seen {
                dev: l.dev,
                boot: boot.to_owned(),
            };
            let before = known.get(&l.path);
            if let Some(before) = before
                && bare
            {
                if !empty(&l.path) {
                    continue;
                }
                let same = !boot.is_empty() && l.dev != 0 && before.as_ref() == Some(&here);
                if same && other_drive != Some(false) && is_own_disk(mountinfo, &l.path) {
                    now.remove(&l.path); // the drive is there, and somebody emptied it
                } else {
                    away.push(l.path.clone());
                }
            } else if other_drive == Some(true) && !bare {
                now.insert(l.path.clone(), Some(here));
            } else if other_drive == Some(false) {
                now.remove(&l.path); // a plain folder with things in it by now
            }
        }
        if now != known {
            self.store(&now);
        }
        away
    }

    fn store(&self, all: &BTreeMap<PathBuf, Option<Seen>>) {
        let text: String = all
            .iter()
            .filter_map(|(p, seen)| Some((p.to_str().filter(|p| !p.contains('\n'))?, seen)))
            .map(|(p, seen)| match seen {
                Some(s) => format!("{p}\t{}\t{}\n", s.dev, s.boot),
                None => format!("{p}\n"),
            })
            .collect();
        let tmp = self.file.with_extension("part");
        let done = self
            .file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&tmp, text))
            .and_then(|()| std::fs::rename(&tmp, &self.file));
        if let Err(e) = done {
            tracing::warn!(error = %e, "the list of mounted drives is not stored");
        }
    }
}

/// Behind a share or a pool (`fuse`) a disk may be missing while the mount stays: empty says
/// nothing there. In doubt: no.
fn is_own_disk(mountinfo: &str, path: &Path) -> bool {
    watch::mount_type(mountinfo, path).is_some_and(|t| !t.starts_with("fuse"))
        && !watch::on_network_mount(mountinfo, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bare(at: &Path) -> bool {
        crate::walk::holds_nothing(at, &[]).unwrap_or(true)
    }

    fn dir(path: &Path, dev: u64, subdirs: u32) -> DirListing {
        DirListing {
            path: path.to_path_buf(),
            mtime_ns: 1,
            dev,
            subdirs,
            files: Vec::new(),
            fingerprint: 1,
        }
    }

    #[test]
    fn a_drive_inside_the_library_is_learned_and_forgotten_again() {
        let t = std::env::temp_dir().join(format!("engine-scan-mounts-{}", std::process::id()));
        let (root, disk) = (t.join("media"), t.join("media/disk2"));
        std::fs::create_dir_all(&disk).expect("test folder");
        let m = Mounts::new(&t.join("cache"));
        let look = |dev, subdirs| m.compare(&[dir(&root, 1, 1), dir(&disk, dev, subdirs)], bare);
        assert!(look(1, 3).is_empty(), "a plain folder");
        assert!(look(1, 0).is_empty(), "a plain folder that was emptied");
        assert!(m.list().is_empty());
        assert!(look(2, 3).is_empty());
        assert_eq!(m.list(), BTreeSet::from([disk.clone()]));
        assert_eq!(look(1, 0), std::slice::from_ref(&disk), "the drive is away");
        assert_eq!(
            look(3, 0),
            std::slice::from_ref(&disk),
            "a bind mount of the bare folder"
        );
        assert_eq!(
            Mounts::new(&t.join("cache")).list(),
            m.list(),
            "known after a restart"
        );
        assert!(look(2, 3).is_empty(), "it is back");
        assert_eq!(m.list().len(), 1);
        assert!(
            look(1, 3).is_empty(),
            "its files were moved into the folder"
        );
        assert!(m.list().is_empty());
        std::fs::remove_dir_all(&t).expect("own test folder");
    }

    #[test]
    fn a_drive_that_is_there_and_was_emptied_is_not_away() {
        let t = std::env::temp_dir().join(format!("engine-scan-emptied-{}", std::process::id()));
        let (root, disk) = (t.join("media"), t.join("media/disk2"));
        std::fs::create_dir_all(&disk).expect("test folder");
        let info =
            |kind: &str| format!("40 22 8:2 / {} rw - {kind} /dev/sdb1 rw\n", disk.display());
        let m = Mounts::new(&t.join("cache"));
        let look = |dev, subdirs, boot: &str, kind: &str| {
            let all = [dir(&root, 1, 1), dir(&disk, dev, subdirs)];
            m.compare_on(&all, boot, &info(kind), bare)
        };
        let none: [PathBuf; 0] = [];
        // Emptied while it is mounted: its titles are gone, now and at every later look.
        assert_eq!(look(2, 3, "a", "zfs"), none);
        assert_eq!(look(2, 0, "a", "zfs"), none);
        assert!(m.list().is_empty());
        assert_eq!(look(2, 0, "b", "zfs"), none);
        // Not the drive that was there: the bare folder itself, or another number.
        for dev in [1, 3] {
            assert_eq!(look(2, 3, "a", "zfs"), none);
            assert_eq!(look(dev, 0, "a", "zfs"), std::slice::from_ref(&disk));
        }
        // The number may belong to something else after a restart of the machine.
        assert_eq!(look(2, 0, "b", "zfs"), std::slice::from_ref(&disk));
        // A share or a pool stays mounted while the disks behind it are away.
        for kind in ["nfs4", "fuse.mergerfs"] {
            assert_eq!(look(2, 3, "a", kind), none);
            assert_eq!(look(2, 0, "a", kind), std::slice::from_ref(&disk), "{kind}");
        }
        std::fs::remove_dir_all(&t).expect("own test folder");
    }

    #[test]
    fn the_list_is_read_with_and_without_the_drive() {
        let t = std::env::temp_dir().join(format!("engine-scan-list-{}", std::process::id()));
        std::fs::create_dir_all(&t).expect("test folder");
        let m = Mounts::new(&t);
        std::fs::write(t.join("mounts.txt"), "/a b\n/c\td\t7\tboot\n").expect("written");
        let seen = Seen {
            dev: 7,
            boot: "boot".into(),
        };
        let all = BTreeMap::from([
            (PathBuf::from("/a b"), None),
            (PathBuf::from("/c\td"), Some(seen)),
        ]);
        assert_eq!(m.read(), all);
        m.store(&all);
        assert_eq!(m.read(), all);
        std::fs::remove_dir_all(&t).expect("own test folder");
    }
}
