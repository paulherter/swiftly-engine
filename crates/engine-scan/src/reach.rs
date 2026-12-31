//! Looks at library folders that may never answer (a disk or a share that hangs). Such a call can
//! not be stopped, so it runs in a thread of its own and is given up after a while: one dead drive
//! never holds up the libraries on the others.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// See [`crate::Scanner::with_first_look`].
pub type FirstLook = Arc<dyn Fn(&Path) + Send + Sync>;

pub(crate) struct Reach {
    /// A sleeping disk needs up to about ten seconds to start.
    within: Duration,
    pub(crate) first: Option<FirstLook>,
    /// Folders with a call that was given up and still hangs: nobody waits for them again.
    /// Each with the mount it lay on: another one there is another drive.
    silent: Silent,
    /// Where drives are mounted, as of the last [`Reach::learn_drives`].
    drives: Mutex<Vec<Mount>>,
    /// The drives are given (tests can not mount one).
    given: bool,
}

type Silent = Arc<Mutex<HashMap<PathBuf, Option<String>>>>;

#[derive(Clone, Debug)]
struct Mount {
    /// The number the system gave this mount, and what is mounted.
    id: String,
    at: PathBuf,
}

/// The mounts of `/proc/self/mountinfo`.
fn mounts(mountinfo: &str) -> Vec<Mount> {
    let one = |l: &str| {
        let f: Vec<&str> = l.split_whitespace().take(5).collect();
        Some(Mount {
            id: format!("{} {}", f.first()?, f.get(2)?),
            at: PathBuf::from(f.get(4)?.replace("\\040", " ")),
        })
    };
    mountinfo.lines().filter_map(one).collect()
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Takes the folder off the list of silent ones when it goes.
struct Answers(Silent, PathBuf);

impl Drop for Answers {
    fn drop(&mut self) {
        lock(&self.0).remove(&self.1);
    }
}

impl Reach {
    pub fn new(within: Duration) -> Self {
        Reach {
            within,
            first: None,
            silent: Arc::default(),
            drives: Mutex::default(),
            given: false,
        }
    }

    pub fn fix_drives(&mut self, drives: Vec<PathBuf>) {
        let mount = |at| Mount {
            id: String::new(),
            at,
        };
        self.drives = Mutex::new(drives.into_iter().map(mount).collect());
        self.given = true;
    }

    pub fn within(&self) -> Duration {
        self.within
    }

    /// Reads where drives are mounted. Asks the system alone, never a drive.
    pub fn learn_drives(&self) {
        if !self.given {
            let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
            *lock(&self.drives) = mounts(&text);
        }
    }

    /// The mount `path` lay on when the drives were learned; of several on one folder the last one
    /// counts.
    fn mount(&self, path: &Path) -> Option<String> {
        // Asked before the first scan: not knowing the mount would look like another one later.
        if lock(&self.drives).is_empty() {
            self.learn_drives();
        }
        lock(&self.drives)
            .iter()
            .filter(|d| path.starts_with(&d.at))
            .max_by_key(|d| d.at.components().count())
            .map(|d| d.id.clone())
    }

    /// The drive `path` lies on, as far as it matters for the library folder `root`: the innermost
    /// one mounted below that folder, else the folder itself. One that hangs says nothing about
    /// the rest of the library.
    pub fn drive(&self, path: &Path, root: &Path) -> PathBuf {
        lock(&self.drives)
            .iter()
            .map(|d| &d.at)
            .filter(|d| path.starts_with(d) && d.starts_with(root))
            .max_by_key(|d| d.components().count())
            .map_or_else(|| root.to_path_buf(), Clone::clone)
    }

    /// An earlier call still hangs there. A call into a drive that was taken off by force never
    /// ends; once something else is mounted in its place, that one is asked anew.
    pub fn is_silent(&self, drive: &Path) -> bool {
        let Some(then) = lock(&self.silent).get(drive).cloned() else {
            return false;
        };
        self.learn_drives();
        if self.mount(drive) == then {
            return true;
        }
        lock(&self.silent).remove(drive);
        false
    }

    /// Somebody gave up waiting for this drive and says so with [`Reach::answers`] once it is back.
    pub fn give_up(&self, drive: &Path) {
        let mount = self.mount(drive);
        let before = lock(&self.silent).insert(drive.to_path_buf(), mount);
        if before.is_none() {
            tracing::warn!(folder = %drive.display(), "a drive does not answer");
        }
    }

    pub fn answers(&self, drive: &Path) {
        lock(&self.silent).remove(drive);
    }

    pub fn look_first(&self, at: &Path) {
        if let Some(f) = &self.first {
            f(at);
        }
    }

    /// What `call` finds out below the library folder `root`; `None` when the drive gives no
    /// answer in time, and at once while an earlier call still hangs there.
    pub fn ask<T: Send + 'static>(
        &self,
        root: &Path,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        if self.is_silent(root) {
            return None;
        }
        let mount = self.mount(root);
        let (tx, rx) = mpsc::channel();
        let (first, silent) = (self.first.clone(), Arc::clone(&self.silent));
        let at = root.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("scan-look".into())
            .spawn(move || {
                if let Some(f) = first {
                    f(&at);
                }
                // Goes last, also after a panic: a waiter that holds the lock sees the answer first.
                let _answers = Answers(silent, at);
                let _ = tx.send(call());
            });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "no thread to look at a library folder");
            return None;
        }
        match rx.recv_timeout(self.within) {
            Ok(v) => Some(v),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                let mut silent = lock(&self.silent);
                let late = rx.try_recv();
                if matches!(late, Err(TryRecvError::Empty)) {
                    tracing::warn!(folder = %root.display(), "a library folder does not answer");
                    silent.insert(root.to_path_buf(), mount);
                }
                late.ok()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_folder_that_hangs_is_given_up_once_and_asked_again_when_it_answers() {
        let r = Reach::new(Duration::from_millis(100));
        let (dead, fine) = (Path::new("/dead"), Path::new("/fine"));
        let (wake, wait) = mpsc::channel::<()>();
        assert_eq!(r.ask(dead, move || wait.recv().is_ok()), None);
        let at = Instant::now();
        assert_eq!(r.ask(dead, || 1), None, "still hanging");
        assert!(
            at.elapsed() < Duration::from_millis(90),
            "nobody waits twice"
        );
        assert_eq!(r.ask(fine, || 2), Some(2));
        wake.send(()).expect("the first call still waits");
        let until = Instant::now() + Duration::from_secs(5);
        while r.ask(dead, || 3) != Some(3) {
            assert!(Instant::now() < until, "asked again once it answers");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_drive_inside_a_library_folder_is_one_of_its_own() {
        let mut r = Reach::new(Duration::ZERO);
        r.given = true;
        r.drives = Mutex::new(mounts(
            "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
             40 22 0:35 / /media/my\\040disk rw - ext4 /dev/sdb1 rw\n",
        ));
        let root = Path::new("/media");
        let at = |p: &str| r.drive(Path::new(p), root);
        assert_eq!(at("/media/my disk/Film"), Path::new("/media/my disk"));
        assert_eq!(at("/media/Film"), root);
        assert_eq!(at("/media/my disks"), root);
    }

    #[test]
    fn another_drive_mounted_where_one_hangs_is_asked_while_the_old_call_still_hangs() {
        let mut r = Reach::new(Duration::from_millis(50));
        r.given = true;
        let now = |text: &str| *lock(&r.drives) = mounts(text);
        let root = "22 1 8:1 / / rw - ext4 /dev/sda1 rw\n";
        let (disk, lib) = (Path::new("/media/nas"), Path::new("/media/nas/films"));
        now(&format!(
            "{root}40 22 0:35 / /media/nas rw - nfs nas:/x rw\n"
        ));
        let (_wake, wait) = mpsc::channel::<()>();
        assert_eq!(r.ask(lib, move || wait.recv().is_ok()), None);
        r.give_up(disk);
        assert_eq!(r.ask(lib, || 1), None);
        assert!(r.is_silent(disk));
        now(&format!(
            "{root}57 22 0:41 / /media/nas rw - nfs nas:/x rw\n"
        ));
        assert!(!r.is_silent(disk));
        assert_eq!(r.ask(lib, || 1), Some(1));
        assert_eq!(r.ask(lib, || 2), Some(2));
    }

    #[test]
    fn a_call_that_panics_is_no_answer_and_leaves_nothing_behind() {
        let r = Reach::new(Duration::from_secs(5));
        let p = Path::new("/p");
        assert_eq!(r.ask(p, || -> u8 { panic!("boom") }), None);
        assert_eq!(r.ask(p, || 1), Some(1));
    }
}
