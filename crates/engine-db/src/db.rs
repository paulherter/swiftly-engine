//! `Db`: one writer thread with a command channel, a pool of `query_only` readers, migrations,
//! backups. ARCHITECTURE.md 2.2 and 5.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use engine_domain::{EngineError, Result};
use rusqlite::{Connection, OpenFlags};
use tokio::sync::{Semaphore, oneshot, watch};

use crate::sql::{DbResult, system_now};
use crate::sync::Tx;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_m4a.sql"),
    include_str!("../migrations/0003_requests.sql"),
    include_str!("../migrations/0004_segments.sql"),
    include_str!("../migrations/0005_file_created.sql"),
    include_str!("../migrations/0006_seerr_user.sql"),
    include_str!("../migrations/0007_added_pinned.sql"),
    include_str!("../migrations/0008_settings.sql"),
    include_str!("../migrations/0009_user_alias.sql"),
    include_str!("../migrations/0010_playlists.sql"),
    include_str!("../migrations/0011_optimized.sql"),
    include_str!("../migrations/0012_invites.sql"),
    include_str!("../migrations/0013_reserved.sql"),
    include_str!("../migrations/0014_playlists.sql"),
    include_str!("../migrations/0015_livetv.sql"),
    include_str!("../migrations/0016_item_kind_added.sql"),
    include_str!("../migrations/0017_ladder_rev.sql"),
    include_str!("../migrations/0018_search_sync.sql"),
    include_str!("../migrations/0019_activity.sql"),
    include_str!("../migrations/0020_airs_after.sql"),
    include_str!("../migrations/0021_notify.sql"),
    include_str!("../migrations/0022_live_health.sql"),
    include_str!("../migrations/0023_livetv_preset.sql"),
    include_str!("../migrations/0024_own_channels.sql"),
    include_str!("../migrations/0025_dvr.sql"),
    include_str!("../migrations/0026_user_external.sql"),
    include_str!("../migrations/0027_episode_abs.sql"),
    include_str!("../migrations/0028_request_perm.sql"),
    include_str!("../migrations/0029_replay.sql"),
    include_str!("../migrations/0030_issues_notify.sql"),
    include_str!("../migrations/0031_music_requests.sql"),
    include_str!("../migrations/0032_notices.sql"),
    include_str!("../migrations/0033_arr_extras.sql"),
    include_str!("../migrations/0034_request_blocklist.sql"),
    include_str!("../migrations/0035_auto_request.sql"),
    include_str!("../migrations/0036_library_options.sql"),
    include_str!("../migrations/0037_scrobble.sql"),
    include_str!("../migrations/0038_tag_version.sql"),
    include_str!("../migrations/0039_webpush.sql"),
    include_str!("../migrations/0040_acoustid.sql"),
    include_str!("../migrations/0041_music_edit.sql"),
    include_str!("../migrations/0042_books.sql"),
    include_str!("../migrations/0043_library_kind_chosen.sql"),
    include_str!("../migrations/0044_track_has_lyrics.sql"),
    include_str!("../migrations/0045_cue_tracks.sql"),
    include_str!("../migrations/0046_stream_video_facts.sql"),
    include_str!("../migrations/0047_tree_playlists.sql"),
    include_str!("../migrations/0048_track_loudness.sql"),
    include_str!("../migrations/0049_music_affinity.sql"),
    include_str!("../migrations/0050_favorited_at.sql"),
    include_str!("../migrations/0051_artist_follow.sql"),
    include_str!("../migrations/0052_notice_push.sql"),
    include_str!("../migrations/0053_sync_run.sql"),
    include_str!("../migrations/0054_moved_accounts.sql"),
    include_str!("../migrations/0055_search_accents_guests.sql"),
    include_str!("../migrations/0056_position_file.sql"),
    include_str!("../migrations/0057_tuner_overlay.sql"),
    include_str!("../migrations/0058_title_rating.sql"),
    include_str!("../migrations/0059_live_channel_gone.sql"),
    include_str!("../migrations/0060_track_album.sql"),
    include_str!("../migrations/0061_newest_episode.sql"),
    include_str!("../migrations/0062_artist_identity.sql"),
    include_str!("../migrations/0063_delete_ask.sql"),
    include_str!("../migrations/0064_playlist_import.sql"),
    include_str!("../migrations/0065_delete_ask_music.sql"),
    include_str!("../migrations/0066_schedule_zone.sql"),
    include_str!("../migrations/0070_what_hangs_on_songs.sql"),
    include_str!("../migrations/0071_item_unread.sql"),
    include_str!("../migrations/0073_heard_play.sql"),
    include_str!("../migrations/0074_watch_sync.sql"),
    include_str!("../migrations/0076_track_sound.sql"),
    include_str!("../migrations/0080_next_dismissed.sql"),
    include_str!("../migrations/0081_playlist_rule.sql"),
    include_str!("../migrations/0086_quality_levels.sql"),
    include_str!("../migrations/0098_song_approved.sql"),
    include_str!("../migrations/0099_sign_in_known.sql"),
];
/// Writer channel capacity (ARCHITECTURE.md 5). A full channel is back-pressure.
pub const WRITER_QUEUE: usize = 1024;
/// How long a caller waits for room in the writer channel before `Busy` (the API answers 503).
const QUEUE_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct DbOptions {
    /// Number of reader connections; `None` = `min(cores, 4)`.
    pub readers: Option<usize>,
    /// `cache_size` of a reader in KiB (small NAS: 8000).
    pub reader_cache_kib: u32,
    /// Where `pre-<version>.db` goes; `None` = `backups/` next to the database.
    pub backup_dir: Option<PathBuf>,
    /// Keep the old state as `pre-<version>.db` before a migration. Off for a file that is a copy
    /// itself: its state would take the place of the one kept for the last update.
    pub keep_old: bool,
}

impl Default for DbOptions {
    fn default() -> Self {
        DbOptions {
            readers: None,
            reader_cache_kib: 8000,
            backup_dir: None,
            keep_old: true,
        }
    }
}

type WriteJob = Box<dyn FnOnce(&mut WriterState) + Send>;

/// The state owned by the writer thread.
pub(crate) struct WriterState {
    conn: Connection,
    /// Highest assigned revision. Advances on rollback too: a gap, never a repeat.
    seq: u64,
    seq_tx: watch::Sender<u64>,
    clock: Arc<AtomicI64>,
}

impl WriterState {
    fn run<T>(&mut self, f: impl FnOnce(&mut Tx<'_>) -> Result<T>) -> Result<T> {
        let now = match self.clock.load(Ordering::Relaxed) {
            0 => system_now(),
            fixed => fixed,
        };
        let raw = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .db()?;
        let mut tx = Tx::new(raw, now);
        let out = f(&mut tx)?; // an Err drops `tx`: rollback
        let head = tx.flush(&mut self.seq)?;
        tx.commit()?;
        self.seq_tx.send_replace(head);
        Ok(out)
    }
}

struct ReaderPool {
    conns: Mutex<Readers>,
    /// A reader came back, or the database closed.
    ready: Condvar,
}

struct Readers {
    idle: Vec<Connection>,
    /// How many are at work.
    out: usize,
    closed: bool,
}

/// How long the end waits for reads that are under way.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

pub(crate) struct Inner {
    path: PathBuf,
    backup_dir: PathBuf,
    writer: Mutex<Option<SyncSender<WriteJob>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    readers: ReaderPool,
    permits: Arc<Semaphore>,
    seq_rx: watch::Receiver<u64>,
    clock: Arc<AtomicI64>,
}

/// Sizes of the database file (`stats`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbStats {
    pub size_bytes: u64,
    pub wal_bytes: u64,
    /// Pages that a `VACUUM` would give back.
    pub free_bytes: u64,
}

/// Opens a database file read-only (no migration, no writes) and runs `integrity_check`
/// (`full`) or `quick_check`. `Ok(false)` = damaged; `Err` = not a database at all.
pub fn check_file(path: &Path, full: bool) -> Result<bool> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .db()?;
    conn.busy_timeout(Duration::from_millis(5000)).db()?;
    let q = if full {
        "PRAGMA integrity_check"
    } else {
        "PRAGMA quick_check"
    };
    let r: String = conn.query_row(q, [], |r| r.get(0)).db()?;
    Ok(r == "ok")
}

/// Online copy of the database file `src` to the new file `dst` (`VACUUM INTO` on a read-only
/// connection, so it is safe while the server runs and does not migrate). `dst` must not exist; it
/// is created private (0600), then fully `integrity_check`ed; a bad or failed copy is removed.
pub fn backup_file(src: &Path, dst: &Path) -> Result<()> {
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(EngineError::invalid("backup", "the target file exists"));
    }
    let text = dst
        .to_str()
        .ok_or_else(|| EngineError::invalid("backup", "path is not UTF-8"))?
        .to_owned();
    let conn = Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .db()?;
    conn.busy_timeout(Duration::from_millis(5000)).db()?;
    // `VACUUM INTO` needs a missing or empty target: the private empty file keeps the mode 0600.
    create_private_file(dst, true)?;
    let r = conn.execute("VACUUM INTO ?1", [&text]).db().map(|_| ());
    let r = r.and_then(|()| {
        if check_file(dst, true)? {
            // `VACUUM INTO` does not sync its target.
            std::fs::File::open(dst)?.sync_all()?;
            Ok(())
        } else {
            Err(EngineError::Db(
                "the copy is corrupt: it failed its integrity check".into(),
            ))
        }
    });
    if r.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    r
}

/// The database handle. Cloning shares everything.
#[derive(Clone)]
pub struct Db {
    pub(crate) inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

thread_local! {
    /// Statements the reader connections ran on this thread (reads run on the caller's thread).
    static READ_STATEMENTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// The reader connection of an open `Db::read_scope` on this thread, with the id of its `Db`.
    static SCOPE: std::cell::RefCell<Option<(usize, Connection)>> = const { std::cell::RefCell::new(None) };
}

/// How many statements reader connections have run on the calling thread so far; the difference
/// across a call is its statement count (a test pins it, so a loop of per-row reads cannot creep
/// back in unseen).
pub fn read_statements() -> u64 {
    READ_STATEMENTS.with(std::cell::Cell::get)
}

fn pragmas(conn: &Connection, cache_kib: u32, query_only: bool) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(5000)).db()?;
    conn.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY; \
         PRAGMA journal_size_limit=67108864;",
    )
    .db()?;
    conn.pragma_update(None, "cache_size", -i64::from(cache_kib))
        .db()?;
    if query_only {
        conn.execute_batch("PRAGMA query_only=ON;").db()?;
    }
    register_functions(conn)
}

/// `ulower(text)`: full Unicode lower-casing (SQLite's `lower` is ASCII only).
/// `rating_age(text)`: the same mapping as `Policy::can_see` (NULL when unknown).
/// `name_fold(text)` and `shuffle(rowid, seed)`: `engine_domain::fold_name` and `shuffle_key`.
fn register_functions(conn: &Connection) -> Result<()> {
    use rusqlite::functions::FunctionFlags;
    conn.create_scalar_function(
        "rating_age",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let s: Option<String> = ctx.get(0)?;
            Ok(s.and_then(|s| engine_domain::rating_age(&s)).map(i64::from))
        },
    )
    .db()?;
    conn.create_scalar_function(
        "ulower",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let s: Option<String> = ctx.get(0)?;
            Ok(s.map(|s| s.to_lowercase()))
        },
    )
    .db()?;
    conn.create_scalar_function(
        "name_fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let s: Option<String> = ctx.get(0)?;
            Ok(s.map(|s| engine_domain::fold_name(&s)))
        },
    )
    .db()?;
    conn.create_scalar_function(
        "shuffle",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let (row, seed): (i64, i64) = (ctx.get(0)?, ctx.get(1)?);
            Ok(engine_domain::shuffle_key(
                row.cast_unsigned(),
                seed.cast_unsigned(),
            ))
        },
    )
    .db()
}

impl Db {
    /// Opens or creates the database, migrates it (with a `pre-<version>.db` backup first) and
    /// starts the writer thread and the reader pool. A database from a newer version is refused.
    pub fn open(path: &Path, opts: DbOptions) -> Result<Db> {
        // The file exists with mode 0600 before SQLite sees it; wal/shm follow below.
        create_private_file(path, false)?;
        let conn = Connection::open(path).db()?;
        conn.pragma_update(None, "journal_mode", "WAL").db()?;
        restrict_sidecars(path);
        pragmas(&conn, 32_000, false)?;
        migrate(&conn, path, &opts)?;
        let seq = init_sync_state(&conn)?;
        restrict_sidecars(path);
        let backup_dir = opts
            .backup_dir
            .clone()
            .or_else(|| path.parent().map(|p| p.join("backups")))
            .ok_or_else(|| EngineError::Io("no backup folder".into()))?;

        let n = opts
            .readers
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(2, std::num::NonZero::get)
            })
            .clamp(1, if opts.readers.is_some() { 64 } else { 4 });
        let mut readers = Vec::with_capacity(n);
        for _ in 0..n {
            let r = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .db()?;
            pragmas(&r, opts.reader_cache_kib, true)?;
            let mut r = r;
            r.trace_v2(
                rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
                Some(|e: rusqlite::trace::TraceEvent<'_>| {
                    // SQLite also reports the statements a virtual table runs inside one of ours
                    // (FTS5 index lookups, one per segment) with a leading "-- ": those are not
                    // statements the engine issues, and their number depends on the index layout.
                    if let rusqlite::trace::TraceEvent::Stmt(_, sql) = &e
                        && !sql.starts_with("--")
                    {
                        READ_STATEMENTS.with(|c| c.set(c.get() + 1));
                    }
                }),
            )
            .db()?;
            readers.push(r);
        }

        let (seq_tx, seq_rx) = watch::channel(seq);
        let clock = Arc::new(AtomicI64::new(0));
        let (tx, rx) = sync_channel::<WriteJob>(WRITER_QUEUE);
        let mut state = WriterState {
            conn,
            seq,
            seq_tx,
            clock: Arc::clone(&clock),
        };
        let thread = std::thread::Builder::new()
            .name("engine-db-writer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    // A panicking job must not take the writer down with it: every later
                    // write would fail with "writer stopped" until a restart. Unwinding drops
                    // the open transaction (rollback) and the caller's reply channel.
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        job(&mut state);
                    }));
                    if outcome.is_err() {
                        tracing::error!(
                            "a database write job panicked; the transaction was rolled back"
                        );
                    }
                }
                // Channel closed: leave the WAL tidy.
                let _ = state.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            })
            .map_err(|e| EngineError::Io(e.to_string()))?;
        Ok(Db {
            inner: Arc::new(Inner {
                path: path.to_path_buf(),
                backup_dir,
                writer: Mutex::new(Some(tx)),
                thread: Mutex::new(Some(thread)),
                readers: ReaderPool {
                    conns: Mutex::new(Readers {
                        idle: readers,
                        out: 0,
                        closed: false,
                    }),
                    ready: Condvar::new(),
                },
                permits: Arc::new(Semaphore::new(n)),
                seq_rx,
                clock,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Fixes the clock for `now` stamps made by the store (tests); 0 = system time.
    pub fn set_clock(&self, now: i64) {
        self.inner.clock.store(now, Ordering::Relaxed);
    }

    pub fn now(&self) -> i64 {
        match self.inner.clock.load(Ordering::Relaxed) {
            0 => system_now(),
            fixed => fixed,
        }
    }

    /// The highest revision that is committed (grows after each commit that touched rows).
    pub fn committed_seq(&self) -> u64 {
        *self.inner.seq_rx.borrow()
    }

    /// A watch on `committed_seq` for the live-update path.
    pub fn watch_committed_seq(&self) -> watch::Receiver<u64> {
        self.inner.seq_rx.clone()
    }

    fn submit(&self, job: WriteJob) -> Result<()> {
        let sender = lock(&self.inner.writer)
            .clone()
            .ok_or_else(|| EngineError::Db("database is closed".into()))?;
        let deadline = Instant::now() + QUEUE_WAIT;
        let mut job = job;
        loop {
            match sender.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => {
                    return Err(EngineError::Db("writer stopped".into()));
                }
                Err(TrySendError::Full(back)) => {
                    if Instant::now() >= deadline {
                        tracing::warn!("database refused a write: writer queue full");
                        return Err(EngineError::Busy {
                            retry_after: Duration::from_secs(1),
                        });
                    }
                    job = back;
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    /// Runs `f` in one write transaction on the writer thread and waits (blocking).
    pub fn write_blocking<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Tx<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // A std channel (not a tokio oneshot): `blocking_recv` panics inside a runtime thread.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.submit(Box::new(move |w| {
            let _ = tx.send(w.run(f));
        }))?;
        rx.recv()
            .map_err(|_| EngineError::Db("writer dropped the job".into()))?
    }

    /// Async variant of [`Db::write_blocking`].
    pub async fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Tx<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.submit(Box::new(move |w| {
            let _ = tx.send(w.run(f));
        }))?;
        rx.await
            .map_err(|_| EngineError::Db("writer dropped the job".into()))?
    }

    fn take_reader(&self) -> Result<Connection> {
        let mut pool = lock(&self.inner.readers.conns);
        loop {
            if pool.closed {
                return Err(EngineError::Db("the database is closed".into()));
            }
            if let Some(c) = pool.idle.pop() {
                pool.out += 1;
                return Ok(c);
            }
            pool = match self.inner.readers.ready.wait(pool) {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
        }
    }

    fn give_back(&self, conn: Connection) {
        let mut pool = lock(&self.inner.readers.conns);
        if pool.closed {
            // Closed before it counts as back: the writer's connection has to be the last one.
            drop(conn);
            pool.out -= 1;
            self.inner.readers.ready.notify_all();
        } else {
            pool.out -= 1;
            pool.idle.push(conn);
            self.inner.readers.ready.notify_one();
        }
    }

    /// Runs `f` on a reader connection inside one read transaction (a consistent snapshot).
    pub fn read_blocking<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let me = Arc::as_ptr(&self.inner) as usize;
        let mut f = Some(f);
        // Inside a `read_scope` of this database the reads share its connection and transaction.
        let scoped = SCOPE.with(|s| match &*s.borrow() {
            Some((id, conn)) if *id == me => f.take().map(|f| f(conn)),
            _ => None,
        });
        if let Some(r) = scoped {
            return r;
        }
        let Some(f) = f else {
            return Err(EngineError::Db("reader closure missing".into()));
        };
        let conn = self.take_reader()?;
        let out = (|| {
            conn.execute_batch("BEGIN").db()?;
            let r = f(&conn);
            let _ = conn.execute_batch("COMMIT");
            r
        })();
        self.give_back(conn);
        out
    }

    /// Runs `f` with every `read_blocking` call on this thread sharing ONE reader connection and
    /// one read transaction: a list answer that needs a dozen reads pays one BEGIN/COMMIT and
    /// sees one consistent snapshot. Nested scopes join the outer one.
    pub fn read_scope<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        struct Guard<'a> {
            db: &'a Db,
            prev: Option<(usize, Connection)>,
        }
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                let mine =
                    SCOPE.with(|s| std::mem::replace(&mut *s.borrow_mut(), self.prev.take()));
                if let Some((_, conn)) = mine {
                    let _ = conn.execute_batch("COMMIT");
                    self.db.give_back(conn);
                }
            }
        }
        let me = Arc::as_ptr(&self.inner) as usize;
        if SCOPE.with(|s| s.borrow().as_ref().is_some_and(|(id, _)| *id == me)) {
            return f();
        }
        let conn = self.take_reader()?;
        if let Err(e) = conn.execute_batch("BEGIN").db() {
            self.give_back(conn);
            return Err(e);
        }
        let prev = SCOPE.with(|s| s.borrow_mut().replace((me, conn)));
        let _guard = Guard { db: self, prev };
        f()
    }

    /// Async variant: waits for one of the reader permits, then runs on the blocking pool.
    pub async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = Arc::clone(&self.inner.permits)
            .acquire_owned()
            .await
            .map_err(|_| EngineError::Db("database is closed".into()))?;
        let db = self.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let r = db.read_blocking(f);
            drop(permit);
            r
        })
        .await;
        joined.map_err(|e| EngineError::Db(format!("reader task failed: {e}")))?
    }

    /// `VACUUM INTO` a new file (mode 0600) inside the configured backup folder (mode 0700). The
    /// target must be a plain file name `[A-Za-z0-9._-]+` in that folder and must not exist (also
    /// not as a symlink). It runs on its own read-only connection and never blocks the writer.
    pub fn backup_to(&self, target: &Path) -> Result<()> {
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| {
                !n.is_empty()
                    && *n != "."
                    && *n != ".."
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            })
            .ok_or_else(|| {
                EngineError::invalid("backup", "the file name may use A-Z a-z 0-9 . _ - only")
            })?
            .to_owned();
        create_private_dir(&self.inner.backup_dir)?;
        let parent = match target.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let inside = parent.canonicalize()? == self.inner.backup_dir.canonicalize()?;
        if !inside {
            return Err(EngineError::invalid(
                "backup",
                "the target is outside the backup folder",
            ));
        }
        let final_path = self.inner.backup_dir.canonicalize()?.join(&name);
        if std::fs::symlink_metadata(&final_path).is_ok() {
            return Err(EngineError::invalid("backup", "the target file exists"));
        }
        create_private_file(&final_path, true)?;
        let text = final_path
            .to_str()
            .ok_or_else(|| EngineError::invalid("backup", "path is not UTF-8"))?
            .to_owned();
        let conn = Connection::open_with_flags(
            &self.inner.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .db()?;
        conn.busy_timeout(Duration::from_millis(5000)).db()?;
        let r = conn.execute("VACUUM INTO ?1", [&text]).db().map(|_| ());
        if r.is_err() {
            let _ = std::fs::remove_file(&final_path);
        }
        r
    }

    /// `PRAGMA quick_check`: false when the file is damaged. On a connection of its own: one that has
    /// searched keeps the state of the search index in memory, and after the next change of a title
    /// its check finds a wrong checksum in a healthy file.
    pub fn quick_check(&self) -> Result<bool> {
        check_file(&self.inner.path, false)
    }

    /// The full `PRAGMA integrity_check` (slower than `quick_check`; used before trusting a backup).
    /// On a connection of its own, as [`Db::quick_check`].
    pub fn integrity_check(&self) -> Result<bool> {
        check_file(&self.inner.path, true)
    }

    /// WAL checkpoint (TRUNCATE) on the writer.
    pub fn checkpoint(&self) -> Result<()> {
        self.writer_exec("PRAGMA wal_checkpoint(TRUNCATE);")
    }

    /// WAL checkpoint (PASSIVE): never waits for readers, never blocks.
    pub fn checkpoint_passive(&self) -> Result<()> {
        self.writer_exec("PRAGMA wal_checkpoint(PASSIVE);")
    }

    /// `PRAGMA optimize` (refreshes the planner statistics where they are stale).
    pub fn optimize(&self) -> Result<()> {
        self.writer_exec("PRAGMA optimize;")
    }

    /// `VACUUM` on the writer (rewrites the file; writes wait meanwhile).
    pub fn vacuum(&self) -> Result<()> {
        self.writer_exec("VACUUM;")
    }

    pub(crate) fn writer_exec(&self, sql: &'static str) -> Result<()> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.submit(Box::new(move |w| {
            let _ = tx.send(w.conn.execute_batch(sql).db());
        }))?;
        rx.recv()
            .map_err(|_| EngineError::Db("writer dropped the job".into()))?
    }

    /// File sizes and reusable space, for the maintenance schedule and the health page.
    pub fn stats(&self) -> Result<DbStats> {
        let (pages, size, free) = self.read_blocking(|c| {
            let n = |q: &str| -> Result<i64> { c.query_row(q, [], |r| r.get(0)).db() };
            Ok((
                n("PRAGMA page_count")?,
                n("PRAGMA page_size")?,
                n("PRAGMA freelist_count")?,
            ))
        })?;
        let wal =
            std::fs::metadata(format!("{}-wal", self.inner.path.display())).map_or(0, |m| m.len());
        let u = |v: i64| u64::try_from(v).unwrap_or(0);
        Ok(DbStats {
            size_bytes: u(pages) * u(size),
            wal_bytes: wal,
            free_bytes: u(free) * u(size),
        })
    }

    /// Stops the writer after it has drained its queue, then checkpoints. The readers close first,
    /// those at work as soon as they are done, so the writer holds the last connection and SQLite
    /// removes `-wal` and `-shm`. A later read gets an error.
    pub fn close(&self) {
        let r = &self.inner.readers;
        {
            let mut pool = lock(&r.conns);
            pool.closed = true;
            pool.idle.clear();
            r.ready.notify_all();
            // One that hangs must not hold the end for ever; SQLite then tidies up at the next start.
            let _ = r.ready.wait_timeout_while(pool, CLOSE_WAIT, |p| p.out > 0);
        }
        lock(&self.inner.writer).take();
        if let Some(t) = lock(&self.inner.thread).take() {
            let _ = t.join();
        }
    }

    /// Every sync cursor given out so far expires.
    pub fn new_generation(&self) -> Result<()> {
        self.write_blocking(|tx| {
            tx.conn().execute("DELETE FROM sync_run", []).db()?;
            begin_sync_run(tx.conn())
        })
    }
}

/// The schema number this build works with.
#[must_use]
pub fn schema_version() -> usize {
    MIGRATIONS.len()
}

fn user_version(conn: &Connection) -> Result<usize> {
    let v: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .db()?;
    Ok(usize::try_from(v).unwrap_or(0))
}

/// The script without its one-line `ALTER TABLE t ADD COLUMN c ...;` statements whose column
/// already exists. A migration runs once per database, but a rewound `user_version` (a restored
/// or hand-edited file) replays it, and SQLite has no `ADD COLUMN IF NOT EXISTS`.
fn without_existing_columns(conn: &Connection, script: &str) -> rusqlite::Result<String> {
    let mut out = String::with_capacity(script.len());
    for line in script.lines() {
        let mut w = line.split_whitespace();
        if let (Some("ALTER"), Some("TABLE"), Some(table), Some("ADD"), Some("COLUMN"), Some(col)) =
            (w.next(), w.next(), w.next(), w.next(), w.next(), w.next())
        {
            let have: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
                [table, col],
                |r| r.get(0),
            )?;
            if have > 0 {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

fn migrate(conn: &Connection, path: &Path, opts: &DbOptions) -> Result<()> {
    let current = user_version(conn)?;
    if current > MIGRATIONS.len() {
        return Err(EngineError::Db(format!(
            "this database is version {current}, this server only knows {}: downgrade is not supported, restore a backup",
            MIGRATIONS.len()
        )));
    }
    if current == MIGRATIONS.len() {
        return Ok(());
    }
    if current > 0 && opts.keep_old {
        let dir = opts
            .backup_dir
            .clone()
            .or_else(|| path.parent().map(|p| p.join("backups")))
            .ok_or_else(|| EngineError::Io("no backup folder".into()))?;
        create_private_dir(&dir)?;
        let target = dir.join(format!("pre-{}.db", MIGRATIONS.len()));
        let partial = target.with_extension("db.partial");
        let _ = std::fs::remove_file(&partial);
        // Checked, then renamed: a bad copy never takes the place of a good one.
        backup_file(path, &partial)?;
        std::fs::rename(&partial, &target)?;
    }
    // All or nothing: a database left between two versions opens neither with this server nor with
    // the one before, and the next try would keep that state as `pre-<version>.db`.
    conn.execute_batch("BEGIN IMMEDIATE").db()?;
    let mut version = current;
    let mut run = || -> rusqlite::Result<()> {
        for script in MIGRATIONS.iter().skip(current) {
            version += 1;
            conn.execute_batch(&without_existing_columns(conn, script)?)?;
            conn.pragma_update(None, "user_version", i64::try_from(version).unwrap_or(0))?;
        }
        conn.execute_batch("COMMIT")
    };
    if let Err(e) = run() {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(EngineError::Db(format!("migration {version} failed: {e}")));
    }
    Ok(())
}

/// How many starts are remembered. An app that was away for more of them loads everything again.
const SYNC_RUNS: i64 = 1000;

/// From here on sync positions carry a new generation (`sync_run`).
fn begin_sync_run(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE sync_state SET generation = ?1",
        [crate::ids::new_generation().as_slice()],
    )
    .db()?;
    conn.execute(
        "INSERT INTO sync_run(generation, from_seq) SELECT generation, seq FROM sync_state",
        [],
    )
    .db()?;
    conn.execute(
        "DELETE FROM sync_run WHERE id <= (SELECT max(id) FROM sync_run) - ?1",
        [SYNC_RUNS],
    )
    .db()?;
    Ok(())
}

/// Makes sure the single `sync_state` row exists and begins a new run; returns the stored `seq`.
fn init_sync_state(conn: &Connection) -> Result<u64> {
    // At once: a command may open the database while the server writes.
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
        .db()?;
    conn.execute(
        "INSERT OR IGNORE INTO sync_state(id, seq, generation, horizon) VALUES (1, 0, ?1, 0)",
        [crate::ids::new_generation().as_slice()],
    )
    .db()?;
    let seq: i64 = conn
        .query_row("SELECT seq FROM sync_state WHERE id = 1", [], |r| r.get(0))
        .db()?;
    begin_sync_run(conn)?;
    tx.commit().db()?;
    Ok(u64::try_from(seq).unwrap_or(0))
}

/// Creates a file with mode 0600 (`exclusive`: it must not exist). An existing file keeps its
/// content; its mode is tightened.
fn create_private_file(path: &Path, exclusive: bool) -> Result<()> {
    use std::fs::OpenOptions;
    let mut o = OpenOptions::new();
    o.write(true);
    if exclusive {
        o.create_new(true);
    } else {
        o.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?;
    set_mode(path, 0o600)
}

/// Creates the folder (if needed) with mode 0700.
fn create_private_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    set_mode(path, 0o700)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

/// `-wal` and `-shm` get mode 0600 when they exist.
fn restrict_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let p = PathBuf::from(name);
        if p.exists() {
            let _ = set_mode(&p, 0o600);
        }
    }
}
