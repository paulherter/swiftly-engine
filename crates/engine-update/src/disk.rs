//! What is really on the disk, and which version may run on it. The start, a crash, `go-back` and
//! `go-back --to` all decide from here: which versions are intact (or can be repaired), which
//! database schema each of them opens, which schema the database has. The remembered state
//! ([`State`]) only adds what the disk can not say: what is in progress and what failed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::launcher::Opts;
use crate::manifest::ManifestError;
use crate::store::{self, Layout, State, Trial, Unusable};
use crate::version;

/// What to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// The binary of the image.
    Image,
    /// This downloaded version.
    Download(String),
}

/// What the check of a version folder said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    Ok,
    /// Damaged, but its second copy is good.
    Repairable,
    /// A file is missing or its checksum is wrong, in both copies.
    Broken,
    /// The signature is not the one this image trusts.
    Untrusted,
    /// Good, but for a newer image: waits for it.
    ImageTooOld,
    /// Can not be read right now: no verdict about the version.
    Unreadable,
}

/// One version folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    pub check: Check,
    /// It never came up so far.
    pub new: bool,
    /// Its first start may happen now: its snapshot is fresh, or it has begun already.
    pub armed: bool,
    /// Somebody went back from it at this time and installed it again by hand.
    pub again: Option<u64>,
}

/// Does a version open the database of now?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    Yes,
    No,
    Unknown,
}

/// Why a version folder is of no use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    ImageNewer,
    Failed,
    Broken,
    Untrusted,
    /// It ran here and is damaged now.
    Damaged,
    TooMany,
    /// A newer version came before it had its turn.
    Passed,
}

impl Why {
    /// Could it still be the way back? Then it stays until the version that runs has proven itself.
    #[must_use]
    pub fn waits(self) -> bool {
        matches!(
            self,
            Why::ImageNewer | Why::Damaged | Why::TooMany | Why::Passed
        )
    }

    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Why::ImageNewer => "the image is newer or the same",
            Why::Failed => "did not start",
            Why::Broken => "does not verify",
            Why::Untrusted => "not signed by the key of this image",
            Why::Damaged => "damaged, and its second copy too",
            Why::TooMany => "older than the rollback copy",
            Why::Passed => "a newer version runs",
        }
    }
}

/// The decision and the clean-up it implies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub choice: Choice,
    /// Version folders of no use, each with the reason.
    pub stale: Vec<(String, Why)>,
    /// Updates this image can not trust: remembered as bad, or the engine would fetch them again
    /// and again.
    pub refused: Vec<String>,
    /// What should run can not be read: nothing may start now, because an older version may not
    /// know the database any more.
    pub unreadable: Option<String>,
    /// Versions that ran here and are damaged in both copies, newer than the choice, newest first.
    pub damaged: Vec<String>,
    /// Versions to repair from their second copy.
    pub repair: Vec<String>,
}

/// How many good downloads stay: the one that runs and the one to go back to.
const KEEP: usize = 2;

fn newest_first(list: &mut [String]) {
    list.sort_by_key(|v| std::cmp::Reverse(version::parse(v)));
}

/// The choice from the folders found. Pure; the checks of the files are done by the caller.
#[must_use]
pub fn choose(image: &str, found: &[Found], state: &State) -> Plan {
    let mut stale = Vec::new();
    let mut refused = Vec::new();
    let mut damaged = Vec::new();
    let mut usable: Vec<&Found> = Vec::new();
    for f in found {
        let v = &f.version;
        let why = if !version::newer(v, image) {
            Why::ImageNewer
        } else if state.is_bad(v) && (f.again.is_none() || f.again != state.left_at(v)) {
            Why::Failed
        } else {
            match f.check {
                Check::Broken | Check::Untrusted if !f.new => {
                    damaged.push(v.clone());
                    Why::Damaged
                }
                Check::Broken => Why::Broken,
                Check::Untrusted => {
                    refused.push(v.clone());
                    Why::Untrusted
                }
                Check::Ok | Check::Repairable | Check::Unreadable if !f.new || f.armed => {
                    usable.push(f);
                    continue;
                }
                // Downloaded, waiting for its snapshot and its turn; or for a newer image.
                _ => continue,
            }
        };
        stale.push((v.clone(), why));
    }
    usable.sort_by_key(|f| std::cmp::Reverse(version::parse(&f.version)));
    for f in usable.iter().skip(KEEP) {
        stale.push((f.version.clone(), Why::TooMany));
    }
    let best = usable.first();
    // Downloads that never had their turn and are older than what runs: no start takes them.
    for f in found.iter().filter(|f| f.new && !f.armed) {
        if best.is_some_and(|b| version::newer(&b.version, &f.version))
            && !stale.iter().any(|(v, _)| *v == f.version)
        {
            stale.push((f.version.clone(), Why::Passed));
        }
    }
    damaged.retain(|d| best.is_none_or(|b| version::newer(d, &b.version)));
    newest_first(&mut damaged);
    Plan {
        choice: best.map_or(Choice::Image, |b| Choice::Download(b.version.clone())),
        stale,
        refused,
        unreadable: best
            .filter(|b| b.check == Check::Unreadable)
            .map(|b| b.version.clone()),
        damaged,
        repair: usable
            .iter()
            .filter(|f| f.check == Check::Repairable)
            .map(|f| f.version.clone())
            .collect(),
    }
}

/// The disk of now, read once. Looking changes nothing.
#[derive(Debug, Clone)]
pub struct Disk {
    pub image: String,
    pub found: Vec<Found>,
    /// The schema each version works with, as far as known; the image's own included.
    schemas: BTreeMap<String, u32>,
    /// The schema of the database the next engine gets, and whether that is the last word (an open
    /// journal may hold a newer one).
    db: Option<(u32, bool)>,
}

impl Disk {
    /// Reads everything and checks every version.
    ///
    /// # Errors
    /// The folder can not be read right now.
    pub fn look(layout: &Layout, opts: &Opts, state: &State) -> std::io::Result<Disk> {
        let found = layout
            .scan()?
            .into_iter()
            .map(|v| {
                let check = match opts.key {
                    // An image built without a key says nothing about the download.
                    None => Check::ImageTooOld,
                    // No need to hash what an equal or newer image makes useless.
                    Some(_) if !version::newer(&v, &opts.image_version) => Check::Ok,
                    Some(k) => check(layout, opts, &k, &v),
                };
                // As long as the database is on its way back nothing new is tried.
                let armed = state.back.is_none()
                    && (trial_of(layout, state, &v).is_some()
                        || fresh_snapshot(layout, &opts.config_dir, &v).is_some());
                Found {
                    again: again(layout, &v),
                    new: is_new(layout, &v),
                    armed,
                    version: v,
                    check,
                }
            })
            .collect();
        let mut schemas = state.schemas.clone();
        if let Some(s) = opts.image_schema {
            schemas.insert(opts.image_version.clone(), s);
        }
        Ok(Disk {
            image: opts.image_version.clone(),
            found,
            schemas,
            db: schema_of_now(&opts.config_dir),
        })
    }

    /// The same disk with a copy of this schema in the place of the database.
    #[must_use]
    pub fn with_copy(&self, schema: Option<u32>) -> Disk {
        Disk {
            db: schema.map(|s| (s, true)),
            ..self.clone()
        }
    }

    #[must_use]
    pub fn plan(&self, state: &State) -> Plan {
        choose(&self.image, &self.found, state)
    }

    #[must_use]
    pub fn version_of<'a>(&'a self, c: &'a Choice) -> &'a str {
        match c {
            Choice::Image => &self.image,
            Choice::Download(v) => v,
        }
    }

    /// Does `c` open the database? `ran`: newer versions that worked with it; what they know counts
    /// when the file alone does not say everything.
    #[must_use]
    pub fn opens(&self, c: &Choice, ran: &[String]) -> Opens {
        let Some(own) = self.schemas.get(self.version_of(c)).copied() else {
            return Opens::Unknown;
        };
        match self.db {
            Some((s, _)) if own < s => Opens::No,
            Some((_, true)) => Opens::Yes,
            _ => {
                let known: Option<Vec<u32>> =
                    ran.iter().map(|r| self.schemas.get(r).copied()).collect();
                match known.and_then(|k| k.into_iter().max()) {
                    Some(s) if own < s => Opens::No,
                    Some(_) => Opens::Yes,
                    None => Opens::Unknown,
                }
            }
        }
    }

    /// Who takes over when the versions `without` are gone: the newest good version that ran here
    /// before, else the image; never one that is known not to open the database.
    #[must_use]
    pub fn heir(&self, state: &State, without: &[String]) -> Option<Choice> {
        let mut good: Vec<String> = self
            .found
            .iter()
            .filter(|f| {
                !f.new
                    && matches!(f.check, Check::Ok | Check::Repairable | Check::Unreadable)
                    && version::newer(&f.version, &self.image)
                    && !state.is_bad(&f.version)
                    && !without.contains(&f.version)
            })
            .map(|f| f.version.clone())
            .collect();
        newest_first(&mut good);
        good.into_iter()
            .map(Choice::Download)
            .chain([Choice::Image])
            .find(|c| self.opens(c, without) != Opens::No)
    }

    #[must_use]
    pub fn check_of(&self, v: &str) -> Option<Check> {
        self.found.iter().find(|f| f.version == v).map(|f| f.check)
    }
}

/// The binary of a choice. A damaged one that could not be repaired (a full disk) runs from its
/// good second copy.
#[must_use]
pub fn binary_of(layout: &Layout, opts: &Opts, disk: &Disk, choice: &Choice) -> PathBuf {
    if let Choice::Download(v) = choice
        && let Some(d) = layout.version_dir(v)
    {
        return if disk.check_of(v) == Some(Check::Repairable) {
            d.join(store::SPARE).join(store::BINARY)
        } else {
            d.join(store::BINARY)
        };
    }
    opts.image_binary.clone()
}

/// The mark in the folder decides, not the list in the state: a version that was removed and
/// downloaded again starts like any new one.
#[must_use]
pub fn is_new(layout: &Layout, v: &str) -> bool {
    layout
        .version_dir(v)
        .is_some_and(|d| d.join(store::NEW).try_exists().unwrap_or(true))
}

/// Which going back the administrator overrode with this download.
fn again(layout: &Layout, v: &str) -> Option<u64> {
    let f = layout.version_dir(v)?.join(store::AGAIN);
    std::fs::read_to_string(f).ok()?.trim().parse().ok()
}

/// The begun first start of this very download: a later one of the same version has another
/// snapshot.
#[must_use]
pub fn trial_of<'a>(layout: &Layout, state: &'a State, v: &str) -> Option<&'a Trial> {
    let t = state.trying.as_ref().filter(|t| t.version == v)?;
    let same = match std::fs::read_to_string(layout.version_dir(v)?.join(store::SNAPSHOT)) {
        Ok(s) => s.trim() == t.snapshot,
        // Not readable just now is not gone.
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    same.then_some(t)
}

/// The snapshot of a new version: its file name, when the file is there and the database was not
/// used since.
#[must_use]
pub fn fresh_snapshot(layout: &Layout, config_dir: &Path, v: &str) -> Option<String> {
    let marker = layout.version_dir(v)?.join(store::SNAPSHOT);
    let name = std::fs::read_to_string(&marker).ok()?.trim().to_owned();
    if name.contains('/') || name.contains('\\') || !name.ends_with(".db") {
        return None;
    }
    if !config_dir.join("backups").join(&name).is_file() {
        return None;
    }
    let mtime = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let made = mtime(marker)?;
    let used = ["engine.db", "engine.db-wal"]
        .into_iter()
        .filter_map(|f| mtime(config_dir.join(f)))
        .max();
    // The engine notes the snapshot after it closed the database, so any later write counts.
    let stale = used.is_some_and(|u| u > made);
    (!stale).then_some(name)
}

/// Checks one version folder. What does not match is read twice: a checksum that fails once may be
/// the disk or the memory, and a good version is not given up for that. Whatever is wrong with the
/// first copy, also a read error: a whole second one takes its place.
fn check(layout: &Layout, opts: &Opts, key: &[u8; 32], v: &str) -> Check {
    let once = || match store::verify_dir(layout, v, key, &opts.image_version, opts.platform) {
        Ok(_) => Check::Ok,
        Err(Unusable::Unreadable(_)) => Check::Unreadable,
        Err(Unusable::Missing | Unusable::Manifest(ManifestError::BadHash)) => Check::Broken,
        Err(Unusable::Manifest(ManifestError::ImageTooOld { .. })) => Check::ImageTooOld,
        Err(Unusable::Manifest(_)) => Check::Untrusted,
    };
    match once() {
        Check::Broken | Check::Untrusted | Check::Unreadable => match once() {
            Check::Broken | Check::Untrusted | Check::Unreadable
                if store::spare_is_good(layout, v, key, &opts.image_version, opts.platform) =>
            {
                Check::Repairable
            }
            c => c,
        },
        c => c,
    }
}

/// The schema number in the head of a SQLite file (`PRAGMA user_version`).
#[must_use]
pub fn schema_of(file: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = [0u8; 64];
    std::fs::File::open(file).ok()?.read_exact(&mut head).ok()?;
    head.starts_with(b"SQLite format 3\0")
        .then(|| u32::from_be_bytes([head[60], head[61], head[62], head[63]]))
}

/// The schema of the database the next engine gets: a staged copy goes first. The bool: no open
/// journal can hold a newer one.
fn schema_of_now(config_dir: &Path) -> Option<(u32, bool)> {
    if let Some(s) = schema_of(&config_dir.join("restore-pending.db")) {
        return Some((s, true));
    }
    let journal = std::fs::metadata(config_dir.join("engine.db-wal")).is_ok_and(|m| m.len() > 0);
    schema_of(&config_dir.join("engine.db")).map(|s| (s, !journal))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Versions that ran before, verified or broken.
    fn found(list: &[(&str, bool)]) -> Vec<Found> {
        list.iter()
            .map(|(v, ok)| Found {
                version: (*v).to_owned(),
                check: if *ok { Check::Ok } else { Check::Broken },
                new: false,
                armed: false,
                again: None,
            })
            .collect()
    }

    fn bad(vs: &[&str]) -> State {
        let mut s = State::default();
        for v in vs {
            s.mark_bad(v, "crashed", 1);
        }
        s
    }

    #[test]
    fn nothing_downloaded_runs_the_image() {
        let p = choose("0.1.0", &[], &State::default());
        assert_eq!(p.choice, Choice::Image);
        assert!(p.stale.is_empty());
    }

    #[test]
    fn the_newest_verified_download_wins() {
        let p = choose(
            "0.1.0",
            &found(&[("0.2.0", true), ("0.3.0", true)]),
            &State::default(),
        );
        assert_eq!(p.choice, Choice::Download("0.3.0".into()));
        assert!(
            p.stale.is_empty(),
            "both stay: one runs, one is the way back"
        );
    }

    #[test]
    fn a_newer_image_beats_an_older_download_and_cleans_it() {
        let p = choose(
            "0.3.0",
            &found(&[("0.2.0", true), ("0.3.0", true)]),
            &State::default(),
        );
        assert_eq!(p.choice, Choice::Image);
        let gone: Vec<&str> = p.stale.iter().map(|(v, _)| v.as_str()).collect();
        assert_eq!(gone, vec!["0.2.0", "0.3.0"]);
        // A prerelease image against a stable download of the same number: the download is newer.
        let p = choose(
            "0.3.0-beta.1",
            &found(&[("0.3.0", true)]),
            &State::default(),
        );
        assert_eq!(p.choice, Choice::Download("0.3.0".into()));
    }

    #[test]
    fn a_bad_or_unverified_version_is_never_chosen() {
        let p = choose(
            "0.1.0",
            &found(&[("0.2.0", true), ("0.3.0", true), ("0.4.0", false)]),
            &bad(&["0.3.0"]),
        );
        // 0.3.0 failed, 0.4.0 does not verify: back to 0.2.0.
        assert_eq!(p.choice, Choice::Download("0.2.0".into()));
        let gone: Vec<&str> = p.stale.iter().map(|(v, _)| v.as_str()).collect();
        assert!(gone.contains(&"0.3.0") && gone.contains(&"0.4.0"));
        // All failed: the image.
        let p = choose("0.1.0", &found(&[("0.2.0", true)]), &bad(&["0.2.0"]));
        assert_eq!(p.choice, Choice::Image);
    }

    #[test]
    fn only_two_downloads_stay_and_junk_names_go() {
        let p = choose(
            "0.1.0",
            &found(&[
                ("0.2.0", true),
                ("0.3.0", true),
                ("0.4.0", true),
                ("junk", true),
            ]),
            &State::default(),
        );
        assert_eq!(p.choice, Choice::Download("0.4.0".into()));
        let gone: Vec<&str> = p.stale.iter().map(|(v, _)| v.as_str()).collect();
        assert!(gone.contains(&"0.2.0") && gone.contains(&"junk"));
        assert!(!gone.contains(&"0.3.0"));
    }

    #[test]
    fn a_new_version_is_only_tried_with_its_snapshot_and_stays_until_then() {
        let one = |armed, check| {
            vec![Found {
                version: "0.2.0".into(),
                check,
                new: true,
                armed,
                again: None,
            }]
        };
        let p = choose("0.1.0", &one(false, Check::Ok), &State::default());
        assert_eq!((p.choice, p.stale.len()), (Choice::Image, 0));
        let p = choose("0.1.0", &one(true, Check::Ok), &State::default());
        assert_eq!(p.choice, Choice::Download("0.2.0".into()));
        // Back on an older image: not used, not deleted.
        let p = choose("0.1.0", &one(true, Check::ImageTooOld), &State::default());
        assert_eq!((p.choice, p.stale.len()), (Choice::Image, 0));
        // A signature this image does not trust is remembered.
        let p = choose("0.1.0", &one(true, Check::Untrusted), &State::default());
        assert_eq!(p.choice, Choice::Image);
        assert_eq!(p.refused, vec!["0.2.0".to_owned()]);
    }

    /// Downloaded, then a newer release came before it had its turn: nobody ever starts it, so it
    /// must not stay for ever (each one is a whole program in /config).
    #[test]
    fn a_download_that_was_passed_over_goes() {
        let mut all = found(&[("0.4.0", true)]);
        for v in ["0.2.0", "0.3.0", "0.5.0"] {
            all.push(Found {
                version: v.into(),
                check: Check::Ok,
                new: true,
                armed: false,
                again: None,
            });
        }
        let p = choose("0.1.0", &all, &State::default());
        assert_eq!(p.choice, Choice::Download("0.4.0".into()));
        let mut gone: Vec<&str> = p.stale.iter().map(|(v, _)| v.as_str()).collect();
        gone.sort_unstable();
        assert_eq!(gone, ["0.2.0", "0.3.0"], "0.5.0 still waits for its turn");
        // Not before the version that runs has proven itself.
        assert!(p.stale.iter().all(|(_, w)| w.waits()));
    }
}
