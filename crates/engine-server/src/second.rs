//! The second place for the backups: a folder on another disk or a network share, mounted at
//! `/backups`. Nothing is to be set: when it is there, the newest backup is copied into it, with
//! the same rotation. The names carry the id of the server, so a fresh server that finds the
//! backups of a lost one never deletes them, and neither does a second server that shares the
//! folder; after a restore the id is the old one again.
//!
//! A dead network share can block every file call for ever, so all of them run in threads of their
//! own and nobody waits for long.

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use engine_db::Store;

use crate::config::Config;
use crate::dbsafe;

/// How the second place is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Missing,
    Ok,
    SameDisk,
    Full,
    NotWritable,
    Failed,
    NoAnswer,
}

impl State {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            State::Missing => "missing",
            State::Ok => "ok",
            State::SameDisk => "same_disk",
            State::Full => "full",
            State::NotWritable => "not_writable",
            State::Failed => "failed",
            State::NoAnswer => "no_answer",
        }
    }

    fn of(e: &std::io::Error) -> State {
        match e.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => State::Full,
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => State::NotWritable,
            _ => State::Failed,
        }
    }
}

/// A backup file in the second place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct There {
    pub time: u64,
    pub path: PathBuf,
    pub bytes: u64,
}

impl There {
    /// The file name without `.db`.
    #[must_use]
    pub fn id(&self) -> String {
        self.path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub state: State,
    /// Newest first.
    pub copies: Vec<There>,
}

#[derive(Default)]
struct Shared {
    seen: Mutex<Seen>,
    /// The last copy failed: how, and when (unix seconds).
    trouble: Mutex<Option<(State, u64)>>,
    /// Since when a thread is looking / copying.
    looking: Mutex<Option<Instant>>,
    copying: Mutex<Option<Instant>>,
}

#[derive(Clone)]
pub struct Second {
    cfg: Config,
    /// Start of the id of this server, part of the file names.
    server: String,
    shared: Arc<Shared>,
}

/// So long a caller waits; a healthy disk answers in no time.
const WAIT: Duration = Duration::from_secs(5);
/// A failed copy is tried again after this many seconds.
const AGAIN: u64 = 600;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Frees the slot of a thread, also when it panics.
struct Slot(Arc<Shared>, fn(&Shared) -> &Mutex<Option<Instant>>);

impl Drop for Slot {
    fn drop(&mut self) {
        *lock((self.1)(&self.0)) = None;
    }
}

impl Second {
    #[must_use]
    pub fn new(cfg: &Config, store: &Store) -> Second {
        let mut server = crate::server_id(store).to_string();
        server.truncate(8);
        Second {
            cfg: cfg.clone(),
            server,
            shared: Arc::default(),
        }
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.cfg.backup_second_dir
    }

    /// Runs `f` in a thread and waits a little. `None`: it is still going, or one is going already.
    fn aside<T: Send + 'static>(
        &self,
        slot: fn(&Shared) -> &Mutex<Option<Instant>>,
        f: impl FnOnce(&Second) -> T + Send + 'static,
    ) -> Option<T> {
        {
            let mut since = lock(slot(&self.shared));
            if since.is_some() {
                return None;
            }
            *since = Some(Instant::now());
        }
        let (free, me) = (Slot(Arc::clone(&self.shared), slot), self.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("backup-second".into())
            .spawn(move || {
                let r = f(&me);
                drop(free);
                let _ = tx.send(r);
            })
            .ok()?;
        rx.recv_timeout(WAIT).ok()
    }

    /// What is there now.
    pub fn look(&self) -> Seen {
        if let Some(seen) = self.aside(|s| &s.looking, Second::read) {
            *lock(&self.shared.seen) = seen;
        } else if lock(&self.shared.looking).is_some_and(|t| t.elapsed() >= WAIT) {
            *lock(&self.shared.seen) = Seen {
                state: State::NoAnswer,
                copies: Vec::new(),
            };
        }
        let mut seen = lock(&self.shared.seen).clone();
        if let (State::Ok | State::SameDisk, Some((state, _))) =
            (seen.state, *lock(&self.shared.trouble))
        {
            seen.state = state;
        }
        seen
    }

    fn read(&self) -> Seen {
        let dir = self.dir();
        if let Err(e) = std::fs::read_dir(dir) {
            let state = match e.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory => State::Missing,
                _ => State::of(&e),
            };
            return Seen {
                state,
                copies: Vec::new(),
            };
        }
        let copies = dbsafe::dated_backups(dir)
            .into_iter()
            .map(|(time, path)| There {
                bytes: std::fs::metadata(&path).map_or(0, |m| m.len()),
                time,
                path,
            })
            .collect();
        Seen {
            state: if same_disk(&self.cfg.config_dir, dir) {
                State::SameDisk
            } else {
                State::Ok
            },
            copies,
        }
    }

    /// Copies the newest backup when it is not there yet, and says how the place is doing. Called
    /// every minute and after a backup.
    pub fn keep_up(&self, now: u64) -> Seen {
        let seen = self.look();
        // A failure in the future is from a clock that ran ahead.
        let waits = lock(&self.shared.trouble).is_some_and(|(_, at)| at <= now && now - at < AGAIN);
        if matches!(seen.state, State::Missing | State::NoAnswer) || waits {
            return seen;
        }
        let Some((from, name)) = self.newest(now) else {
            return seen;
        };
        if seen.copies.iter().any(|c| c.id() == name) {
            return seen;
        }
        self.aside(
            |s| &s.copying,
            move |me| {
                let r = me.copy(&from, &name, now);
                let after = r.as_ref().err().map(|e| (State::of(e), now));
                let before = std::mem::replace(&mut *lock(&me.shared.trouble), after);
                match r {
                    Ok(()) => tracing::info!(name, "backup copied to the second place"),
                    // Tried every ten minutes: said once.
                    Err(e) if before.map(|b| b.0) != after.map(|a| a.0) => {
                        tracing::error!(error = %e, "backup not copied to the second place");
                    }
                    Err(_) => {}
                }
            },
        );
        self.look()
    }

    /// The newest scheduled or hand-made backup and its name in the second place.
    fn newest(&self, now: u64) -> Option<(PathBuf, String)> {
        let here = dbsafe::list_backups(&self.cfg).into_iter();
        here.filter(|b| !dbsafe::ahead(b.time, now)).find_map(|b| {
            let name = self.name_there(&b.id)?;
            Some((dbsafe::backup_path(&self.cfg, &b.id)?, name))
        })
    }

    /// `engine-<stamp>[-manual]` becomes `engine-<stamp>-<server>[-manual]`.
    fn name_there(&self, id: &str) -> Option<String> {
        let rest = id.strip_prefix("engine-")?;
        let (time, tail) = rest.split_at_checked(15)?;
        dbsafe::parse_stamp(time)?;
        matches!(tail, "" | "-manual").then(|| format!("engine-{time}-{}{tail}", self.server))
    }

    /// Is this file name one that this server gave?
    fn is_own(&self, id: &str) -> bool {
        id.strip_prefix("engine-")
            .and_then(|r| r.split_at_checked(15))
            .is_some_and(|(time, tail)| {
                dbsafe::parse_stamp(time).is_some()
                    && tail
                        .strip_prefix('-')
                        .and_then(|t| t.strip_prefix(self.server.as_str()))
                        .is_some_and(|t| matches!(t, "" | "-manual"))
            })
    }

    /// The backups that lie only in the second place.
    #[must_use]
    pub fn only_there(&self, seen: &Seen) -> Vec<There> {
        let here = dbsafe::list_backups(&self.cfg);
        seen.copies
            .iter()
            .filter(|c| {
                let id = c.id();
                !here
                    .iter()
                    .any(|b| b.id == id || self.name_there(&b.id).as_deref() == Some(id.as_str()))
            })
            .cloned()
            .collect()
    }

    /// One copy: a `.partial` file (0600), read back and compared, then the real name; then the
    /// rotation. The source passed its full check when it was made. SQLite itself is not asked:
    /// it can not open a database on every network share.
    fn copy(&self, from: &Path, name: &str, now: u64) -> std::io::Result<()> {
        let dir = self.dir();
        for e in std::fs::read_dir(dir)?.flatten() {
            let left = e.file_name().to_string_lossy().into_owned();
            if left
                .strip_suffix(".db.partial")
                .is_some_and(|l| self.is_own(l))
            {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let mut src = std::fs::File::open(from)?;
        let need = src.metadata()?.len();
        if crate::checks::free_bytes(dir).is_some_and(|free| free < need) {
            return Err(ErrorKind::StorageFull.into());
        }
        let partial = dir.join(format!("{name}.db.partial"));
        let done = (|| {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            let mut to = o.open(&partial)?;
            let want = pour(&mut src, |b| to.write_all(b))?;
            to.sync_all()?;
            drop(to);
            let got = pour(&mut std::fs::File::open(&partial)?, |_| Ok(()))?;
            if want != got {
                return Err(std::io::Error::other("the copy differs from the backup"));
            }
            std::fs::rename(&partial, dir.join(format!("{name}.db")))?;
            // Not every network share can do this.
            let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
            Ok(())
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(&partial);
            return done;
        }
        self.rotate(now);
        Ok(())
    }

    /// 7 daily, 4 weekly and 3 made by hand, like at home. Only files of this server, and none from
    /// the future.
    fn rotate(&self, now: u64) {
        let own: Vec<(u64, PathBuf)> = dbsafe::dated_backups(self.dir())
            .into_iter()
            .filter(|(t, p)| {
                !dbsafe::ahead(*t, now)
                    && p.file_stem()
                        .is_some_and(|n| self.is_own(&n.to_string_lossy()))
            })
            .collect();
        let keep = dbsafe::kept(&own, self.cfg.backup_keep, self.cfg.backup_weekly_keep);
        for (t, p) in own {
            if !keep.contains(&t) {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

/// Reads to the end, hands every piece on, returns the checksum.
fn pour(
    from: &mut std::fs::File,
    mut each: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> std::io::Result<blake3::Hash> {
    let mut sum = blake3::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(sum.finalize());
        }
        sum.update(&buf[..n]);
        each(&buf[..n])?;
    }
}

/// The same file system, or (btrfs: every shared folder of a NAS looks like a disk of its own) one
/// with exactly the same size and free room.
#[cfg(unix)]
fn same_disk(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p| std::fs::metadata(p).map(|m| m.dev()).ok();
    let room = |p| {
        rustix::fs::statvfs(p)
            .map(|s| (s.f_blocks, s.f_frsize, s.f_bfree))
            .ok()
    };
    dev(a) == dev(b) || (room(a).is_some() && room(a) == room(b))
}

#[cfg(not(unix))]
fn same_disk(_: &Path, _: &Path) -> bool {
    false
}
