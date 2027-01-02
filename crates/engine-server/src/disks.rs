//! Is the disk a folder lies on awake anyway? Work that can wait any number of days does not
//! start a sleeping disk: it looks at the kernel's counters once a minute and begins when somebody
//! else has just read or written. Only files of `/proc` and `/sys` are read, never the disk.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Two looks further apart than this say nothing about now.
const FRESH: Duration = Duration::from_secs(180);

/// What the kernel says, so that tests can say something else.
pub trait Kernel: Send {
    fn read(&self, path: &str) -> Option<String>;
}

pub struct System;

impl Kernel for System {
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

/// Where a folder is mounted from.
enum Place {
    /// A disk or partition by its number `8:1`.
    Device(String),
    /// On some disk of this machine; which one the system does not say (btrfs, zfs).
    Local,
    /// A share, or nothing that can be told.
    Unknown,
}

fn place(mountinfo: &str, folder: &Path) -> Place {
    let best = mountinfo
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(' ').collect();
            let at = f.get(4)?.replace("\\040", " ");
            folder.starts_with(&at).then_some((at.len(), f))
        })
        // The later line of the same place lies on top.
        .max_by_key(|(len, _)| *len);
    let Some((_, f)) = best else {
        return Place::Unknown;
    };
    let number = f.get(2).copied().unwrap_or_default();
    if !number.is_empty() && !number.starts_with("0:") {
        return Place::Device(number.to_owned());
    }
    let mut tail = f.iter().skip_while(|x| **x != "-").skip(1);
    let (kind, source) = (tail.next(), tail.next());
    if kind == Some(&"zfs") || source.is_some_and(|s| s.starts_with("/dev/")) {
        Place::Local
    } else {
        Place::Unknown
    }
}

pub struct DiskWatch {
    kernel: Box<dyn Kernel>,
    /// Reads and writes of a disk at the last look.
    last: HashMap<String, (u64, Instant)>,
}

impl DiskWatch {
    pub fn new(kernel: Box<dyn Kernel>) -> Self {
        DiskWatch {
            kernel,
            last: HashMap::new(),
        }
    }

    /// `Some(true)` when the disk of `folder` cannot sleep (no moving parts) or was used since the
    /// last look, `None` when the system does not tell.
    pub fn awake(&mut self, folder: &Path) -> Option<bool> {
        let mounts = self.kernel.read("/proc/self/mountinfo")?;
        let stats = self.kernel.read("/proc/diskstats")?;
        // number, name, reads and writes
        let disks: Vec<(String, &str, u64)> = stats
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split_whitespace().collect();
                let used = f.get(3)?.parse::<u64>().ok()? + f.get(7)?.parse::<u64>().ok()?;
                Some((format!("{}:{}", f.first()?, f.get(1)?), *f.get(2)?, used))
            })
            .collect();
        match place(&mounts, folder) {
            Place::Unknown => None,
            Place::Device(number) => {
                let (_, _, used) = disks.iter().find(|d| d.0 == number)?;
                let turns = |p: &str| self.kernel.read(&format!("/sys/dev/block/{number}/{p}"));
                let turns = turns("queue/rotational").or_else(|| turns("../queue/rotational"))?;
                if turns.trim() == "0" {
                    return Some(true);
                }
                Some(self.used(number, *used))
            }
            Place::Local => {
                let turning: Vec<u64> = disks
                    .iter()
                    .filter(|d| d.1.starts_with("sd") || d.1.starts_with("hd"))
                    .filter(|d| {
                        let at = format!("/sys/block/{}/queue/rotational", d.1);
                        self.kernel.read(&at).is_some_and(|r| r.trim() == "1")
                    })
                    .map(|d| d.2)
                    .collect();
                if turning.is_empty() {
                    return Some(true);
                }
                Some(self.used("any".into(), turning.iter().sum()))
            }
        }
    }

    fn used(&mut self, disk: String, used: u64) -> bool {
        let before = self.last.insert(disk, (used, Instant::now()));
        before.is_some_and(|(was, at)| was != used && at.elapsed() < FRESH)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<HashMap<String, String>>>);
    impl Fake {
        fn set(&self, path: &str, text: &str) {
            self.0.lock().unwrap().insert(path.into(), text.into());
        }
        /// `sda` is a hard disk with one partition, `sdb` a disk without moving parts.
        fn disks(&self, hard: u64, flash: u64) {
            self.set(
                "/proc/diskstats",
                &format!(
                    "   8       0 sda {hard} 0 9 0 0 0 0 0 0 0 0\n   8       1 sda1 {hard} 0 9 0 0 0 0 0 0 0 0\n\
                     \x20  8      16 sdb {flash} 0 9 0 0 0 0 0 0 0 0\n"
                ),
            );
        }
    }
    impl Kernel for Fake {
        fn read(&self, path: &str) -> Option<String> {
            self.0.lock().unwrap().get(path).cloned()
        }
    }

    fn machine() -> (Fake, DiskWatch) {
        let k = Fake::default();
        k.set(
            "/proc/self/mountinfo",
            "1 0 8:16 / / rw - ext4 /dev/sdb rw\n\
             2 1 8:1 / /music rw master:1 - ext4 /dev/sda1 rw\n\
             3 1 0:40 / /pool rw - btrfs /dev/mapper/cachedev_0 rw\n\
             4 1 0:41 / /share rw - nfs4 nas:/music rw\n",
        );
        k.set("/sys/dev/block/8:1/../queue/rotational", "1\n");
        k.set("/sys/dev/block/8:16/queue/rotational", "0\n");
        k.set("/sys/block/sda/queue/rotational", "1\n");
        k.set("/sys/block/sdb/queue/rotational", "0\n");
        k.disks(100, 100);
        let w = DiskWatch::new(Box::new(k.clone()));
        (k, w)
    }

    #[test]
    fn a_hard_disk_counts_as_awake_only_after_somebody_else_used_it() {
        for folder in ["/music/Artist", "/pool/music"] {
            let (k, mut w) = machine();
            let folder = Path::new(folder);
            assert_eq!(w.awake(folder), Some(false), "the first look knows nothing");
            k.disks(100, 200);
            assert_eq!(w.awake(folder), Some(false), "only the other disk was used");
            k.disks(101, 200);
            assert_eq!(w.awake(folder), Some(true));
            assert_eq!(w.awake(folder), Some(false), "quiet again");
        }
    }

    #[test]
    fn a_disk_without_moving_parts_never_sleeps_and_a_share_is_unknown() {
        let (_, mut w) = machine();
        assert_eq!(w.awake(Path::new("/home/music")), Some(true));
        assert_eq!(w.awake(Path::new("/share/music")), None);
        let mut none = DiskWatch::new(Box::new(Fake::default()));
        assert_eq!(none.awake(Path::new("/music")), None, "no /proc here");
    }
}
