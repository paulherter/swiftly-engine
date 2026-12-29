//! Cache limits (ARCHITECTURE.md 2.12, ZIELE "Cache-Grenzen"): every folder below /cache has a
//! size limit and an age limit; the oldest go first. Symlinks are never followed or removed
//! through, and nothing outside the folder is touched.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// What one entry of the swept folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// Every regular file below the folder, however deep.
    File,
    /// Each direct child (a file or a whole folder, like one trickplay set) lives and dies whole.
    Child,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub dir: PathBuf,
    pub max_bytes: u64,
    pub max_age_secs: u64,
    pub unit: Unit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub removed: usize,
    pub freed_bytes: u64,
    /// What is left below the folder.
    pub kept_bytes: u64,
}

struct Entry {
    path: PathBuf,
    bytes: u64,
    mtime: u64,
    is_dir: bool,
}

fn mtime_secs(m: &std::fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// (bytes, newest mtime) of a folder tree; symlinks count as nothing.
fn tree(path: &Path) -> (u64, u64) {
    let (mut bytes, mut newest) = (0, 0);
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&p) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                stack.push(e.path());
            } else if m.is_file() {
                bytes += m.len();
                newest = newest.max(mtime_secs(&m));
            }
        }
    }
    (bytes, newest)
}

fn entries(rule: &Rule) -> Vec<Entry> {
    let mut out = Vec::new();
    // The rule's own folder must be a real directory: a symlink there is never followed.
    if !std::fs::symlink_metadata(&rule.dir).is_ok_and(|m| m.is_dir()) {
        return out;
    }
    match rule.unit {
        Unit::Child => {
            for e in std::fs::read_dir(&rule.dir).into_iter().flatten().flatten() {
                let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                    continue;
                };
                if m.is_file() {
                    out.push(Entry {
                        path: e.path(),
                        bytes: m.len(),
                        mtime: mtime_secs(&m),
                        is_dir: false,
                    });
                } else if m.is_dir() {
                    let (bytes, newest) = tree(&e.path());
                    out.push(Entry {
                        path: e.path(),
                        bytes,
                        // A set that is read touches its folder; the newer of both counts.
                        mtime: newest.max(mtime_secs(&m)),
                        is_dir: true,
                    });
                }
            }
        }
        Unit::File => {
            let mut stack = vec![rule.dir.clone()];
            while let Some(p) = stack.pop() {
                for e in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                    let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                        continue;
                    };
                    if m.is_dir() {
                        stack.push(e.path());
                    } else if m.is_file() {
                        out.push(Entry {
                            path: e.path(),
                            bytes: m.len(),
                            mtime: mtime_secs(&m),
                            is_dir: false,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Removes entries older than `max_age_secs`, then the oldest until the folder fits `max_bytes`.
pub fn sweep(rule: &Rule, now_secs: u64) -> SweepReport {
    sweep_unused(rule, now_secs, &HashSet::new())
}

/// Like [`sweep`], but the files in `used` stay and do not count towards the limits: a poster the
/// database points at is shown however old it is, and nobody would fetch it again.
pub fn sweep_unused(rule: &Rule, now_secs: u64, used: &HashSet<PathBuf>) -> SweepReport {
    let (kept, mut list): (Vec<_>, Vec<_>) = entries(rule)
        .into_iter()
        .partition(|e| used.contains(&e.path));
    list.sort_by_key(|e| e.mtime);
    let mut total: u64 = list.iter().map(|e| e.bytes).sum();
    let mut rep = SweepReport::default();
    for e in list {
        let expired = now_secs.saturating_sub(e.mtime) > rule.max_age_secs;
        if !expired && total <= rule.max_bytes {
            break;
        }
        let r = if e.is_dir {
            std::fs::remove_dir_all(&e.path)
        } else {
            std::fs::remove_file(&e.path)
        };
        match r {
            Ok(()) => {
                rep.removed += 1;
                rep.freed_bytes += e.bytes;
                total = total.saturating_sub(e.bytes);
            }
            Err(err) => {
                tracing::warn!(path = %e.path.display(), error = %err, "cache entry not removed")
            }
        }
    }
    rep.kept_bytes = total + kept.iter().map(|e| e.bytes).sum::<u64>();
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn file(p: &Path, bytes: usize, age_secs: u64, now: u64) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![0u8; bytes]).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(now - age_secs))
            .unwrap();
    }

    #[test]
    fn size_limit_removes_the_oldest_first_and_age_limit_removes_the_expired() {
        let d = tempfile::tempdir().unwrap();
        let now = 10_000_000;
        file(&d.path().join("a/old"), 100, 500, now);
        file(&d.path().join("a/mid"), 100, 300, now);
        file(&d.path().join("a/new"), 100, 100, now);
        let rule = Rule {
            dir: d.path().join("a"),
            max_bytes: 200,
            max_age_secs: 1_000,
            unit: Unit::File,
        };
        let r = sweep(&rule, now);
        assert_eq!((r.removed, r.kept_bytes), (1, 200));
        assert!(!d.path().join("a/old").exists() && d.path().join("a/mid").exists());
        // Months later everything is past its age limit.
        let r = sweep(&rule, now + 90 * 86_400);
        assert_eq!((r.removed, r.kept_bytes), (2, 0));
    }

    #[test]
    fn child_units_go_whole_and_symlinks_are_never_followed() {
        let d = tempfile::tempdir().unwrap();
        let now = 10_000_000;
        file(&d.path().join("t/set1/a.jpg"), 60, 900, now);
        file(&d.path().join("t/set1/b.jpg"), 60, 800, now);
        file(&d.path().join("t/set2/a.jpg"), 60, 10, now);
        for (set, age) in [("set1", 800), ("set2", 10)] {
            std::fs::File::open(d.path().join("t").join(set))
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(now - age))
                .unwrap();
        }
        let outside = d.path().join("outside");
        file(&outside, 5000, 99_999, now);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, d.path().join("t/link")).unwrap();
        let rule = Rule {
            dir: d.path().join("t"),
            max_bytes: 100,
            max_age_secs: u64::MAX,
            unit: Unit::Child,
        };
        let r = sweep(&rule, now);
        assert_eq!(r.removed, 1);
        assert!(!d.path().join("t/set1").exists(), "the set goes whole");
        assert!(d.path().join("t/set2/a.jpg").exists());
        assert!(outside.exists(), "a link is not followed");
    }

    #[cfg(unix)]
    #[test]
    fn a_rule_dir_that_is_a_symlink_is_skipped() {
        let d = tempfile::tempdir().unwrap();
        let now = 10_000_000;
        let target = d.path().join("elsewhere");
        file(&target.join("keep.bin"), 500, 99_999, now);
        std::os::unix::fs::symlink(&target, d.path().join("cache")).unwrap();
        for unit in [Unit::File, Unit::Child] {
            let rule = Rule {
                dir: d.path().join("cache"),
                max_bytes: 0,
                max_age_secs: 0,
                unit,
            };
            assert_eq!(sweep(&rule, now), SweepReport::default());
            assert!(target.join("keep.bin").exists(), "{unit:?}");
        }
    }
}
