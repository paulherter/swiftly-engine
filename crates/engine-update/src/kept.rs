//! The databases that a restore or a way back replaced: `engine.db.before-restore` is the last one,
//! `engine.db.before-restore.<time>` are older ones. Going back twice must not cost the only copy of
//! what people did, and the folder must not grow without end: [`KEEP`] stay. The one replaced last
//! always does; first goes one that people went on without for [`LATER`] or more, then the one that
//! was used the shortest (somebody tried a copy and it was the wrong one).
//!
//! The database of an update that never came up holds nothing new; it goes to
//! `engine.db.failed-update`, one at a time, and pushes nothing else out.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::cut;

pub const LAST: &str = "engine.db.before-restore";
pub const FAILED: &str = "engine.db.failed-update";

/// So many replaced databases stay.
pub const KEEP: usize = 3;

/// Used this long without an older one: nobody misses that.
const LATER: Duration = Duration::from_secs(7 * 24 * 3600);

/// The journals first: cut off in between, the next try finds the main file under its old name.
const PARTS: [&str; 3] = ["-wal", "-shm", ""];

fn time(p: &Path) -> SystemTime {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH)
}

/// The kept files with the time of their last change, oldest first; [`LAST`] is always the last.
fn list(config_dir: &Path) -> Vec<(String, SystemTime)> {
    let mut all: Vec<(String, SystemTime)> = fs::read_dir(config_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_str()?.to_owned();
            let older = n.strip_prefix(LAST)?.strip_prefix('.')?;
            older
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-')
                .then(|| (n, time(&e.path())))
        })
        .collect();
    all.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    let last = config_dir.join(LAST);
    if last.is_file() {
        all.push((LAST.to_owned(), time(&last)));
    }
    all
}

/// Which of these (oldest first, the newest is never one of them) go so that [`KEEP`] stay. Pure.
fn surplus(mut all: Vec<(String, SystemTime)>) -> Vec<String> {
    let mut gone = Vec::new();
    while all.len() > KEEP {
        // How long each was in use: since the one before it was replaced.
        let used = |i: usize| {
            i.checked_sub(1)
                .map(|p| all[i].1.duration_since(all[p].1).unwrap_or_default())
        };
        let newest = all.len() - 1;
        let left_behind = (0..newest).find(|i| (i + 1..=newest).any(|j| used(j) >= Some(LATER)));
        let shortest = (1..newest).min_by_key(|i| used(*i)).unwrap_or(0);
        gone.push(all.remove(left_behind.unwrap_or(shortest)).0);
    }
    gone
}

/// The files that will be deleted when the database of now is replaced.
#[must_use]
pub fn would_go(config_dir: &Path) -> Vec<String> {
    let live = config_dir.join("engine.db");
    let mut all = list(config_dir);
    if live.is_file() {
        all.push((String::new(), time(&live)));
    }
    surplus(all)
}

/// `20261222-101500` (UTC).
fn stamp(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (
        doy - (153 * mp + 2) / 5 + 1,
        if mp < 10 { mp + 3 } else { mp - 9 },
    );
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Makes the name free that the database of now gets, and returns it. Only renames: that needs no
/// room. `unused`: the database of an update that never came up.
///
/// # Errors
/// The older one can not be moved; it is still there then.
pub fn make_place(config_dir: &Path, unused: bool) -> std::io::Result<PathBuf> {
    if unused {
        let failed = config_dir.join(FAILED);
        remove(&failed);
        return Ok(failed);
    }
    let last = config_dir.join(LAST);
    if last.exists() {
        let at = time(&last);
        let to = (0..)
            .map(|n| config_dir.join(format!("{LAST}.{}", stamp(at + Duration::from_secs(n)))))
            .find(|p| !p.exists())
            .unwrap_or_else(|| last.clone());
        for ext in PARTS {
            let from = PathBuf::from(format!("{}{ext}", last.display()));
            if from.exists() {
                fs::rename(&from, format!("{}{ext}", to.display()))?;
                cut::step();
            }
        }
    }
    Ok(last)
}

fn remove(file: &Path) {
    for ext in ["", "-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{ext}", file.display()));
        cut::step();
    }
}

/// Deletes what is too much, after the database of now was put away.
pub fn tidy(config_dir: &Path) {
    for name in surplus(list(config_dir)) {
        remove(&config_dir.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn go(days: &[u64]) -> Vec<String> {
        let all = days
            .iter()
            .map(|d| {
                (
                    d.to_string(),
                    UNIX_EPOCH + Duration::from_secs(d * DAY / 10),
                )
            })
            .collect();
        surplus(all)
    }

    #[test]
    fn the_one_used_shortest_goes_and_never_the_newest() {
        // Tenths of days. Used for long, then three wrong copies one after the other.
        assert!(go(&[1000, 1002, 1003]).is_empty());
        assert_eq!(go(&[1000, 1002, 1003, 1010]), vec!["1003"]);
        assert_eq!(go(&[1000, 1002, 1010, 1011]), vec!["1002"]);
    }

    #[test]
    fn what_people_went_on_without_for_a_week_goes_first() {
        assert_eq!(go(&[1000, 1100, 1101, 1102]), vec!["1000"]);
        assert_eq!(go(&[1000, 1001, 1002, 1100]), vec!["1000"]);
    }

    #[test]
    fn a_stamp_reads_as_a_date() {
        let at = |s| stamp(UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(at(0), "19700101-000000");
        assert_eq!(at(1_700_000_000), "20231114-221320");
        assert_eq!(at(951_782_400), "20000229-000000");
    }

    #[test]
    fn every_replaced_database_gets_its_place() {
        let d = tempfile::tempdir().unwrap();
        for text in ["one", "two", "three"] {
            let place = make_place(d.path(), false).unwrap();
            assert!(!place.exists());
            fs::write(place, text).unwrap();
            fs::write(d.path().join(format!("{LAST}-wal")), text).unwrap();
        }
        let all = list(d.path());
        assert_eq!(all.len(), 3);
        assert_eq!(all[2].0, LAST);
        // Each with its own journal.
        for (n, _) in &all {
            let p = d.path().join(n);
            let wal = fs::read(format!("{}-wal", p.display())).unwrap();
            assert_eq!(fs::read(p).unwrap(), wal);
        }
        // The database of a failed update pushes nothing out.
        for _ in 0..3 {
            fs::write(make_place(d.path(), true).unwrap(), "failed").unwrap();
            tidy(d.path());
        }
        assert_eq!(list(d.path()), all);
    }
}
