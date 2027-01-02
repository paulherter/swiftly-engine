//! Maintenance without an operator (M8, ZIELE "Betrieb"): backups with rotation, database care
//! (WAL guard, optimize, vacuum, integrity check), expired job leases, cache limits and the
//! traffic lights of the health page. One `run_due` call does whatever is due *now*; the server
//! calls it every minute, tests call it with a fake clock.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use engine_api_swiftly::HealthBoard;
use engine_db::Store;
use engine_domain::{
    DeviceRepo, DirRepo, DirRow, Id, ImageRepo, ItemRepo, JobRepo, LibraryRepo, ScanState,
    SettingRepo, UserRepo,
};
use swiftly_proto::v1::{HealthStatus, Severity};

use crate::cachelimit::{self, Rule, Unit};
use crate::checks::problem;
use crate::clock::Clock;
use crate::config::Config;
use crate::dbsafe;
use crate::second::{self, Second};
use crate::tasks::{RunGuard, TaskBoard};
use crate::watchdog::Watchdog;
use crate::{recovery, requests};

const DAY: u64 = 86_400;
/// The WAL file above this gets a passive checkpoint, above [`WAL_TRUNCATE`] a truncating one.
const WAL_PASSIVE: u64 = 64 << 20;
const WAL_TRUNCATE: u64 = 256 << 20;
const OPTIMIZE_EVERY: u64 = DAY;
const VACUUM_EVERY: u64 = 7 * DAY;
const CHECK_EVERY: u64 = 7 * DAY;
const CACHE_EVERY: u64 = 3600;
/// Rows per read when the pictures of a cache folder are listed.
const PICTURES: u32 = 2000;
/// Items whose files are gone this long are removed from the library, when that is switched on.
const MISSING_KEEP_DAYS: u64 = 30;
/// A vacuum only runs when it gives back at least this much and a quarter of the file.
const VACUUM_MIN_FREE: u64 = 16 << 20;

/// True when the library has roots and every one is a readable, non-empty folder. An empty root
/// counts as offline, like in the scanner (an unmounted share is an empty mount point).
fn roots_reachable(roots: &[PathBuf], known: &[DirRow]) -> bool {
    !roots.is_empty()
        && roots
            .iter()
            .all(|r| engine_scan::holds_nothing(r, known).is_ok_and(|nothing| !nothing))
}

/// How the last run of one task went. A task is never "ok" and "failed" at once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TaskStatus {
    #[default]
    Never,
    Ok {
        at: u64,
    },
    Failed {
        at: u64,
        error: String,
    },
}

impl TaskStatus {
    fn at(&self) -> Option<u64> {
        match self {
            TaskStatus::Never => None,
            TaskStatus::Ok { at } | TaskStatus::Failed { at, .. } => Some(*at),
        }
    }

    /// A run in the future (the clock was set back since) says nothing: due.
    fn due(&self, now: u64, every: u64) -> bool {
        self.at().is_none_or(|t| t > now || now - t >= every)
    }

    fn set(&mut self, now: u64, r: Result<(), String>) {
        *self = match r {
            Ok(()) => TaskStatus::Ok { at: now },
            Err(error) => TaskStatus::Failed { at: now, error },
        };
    }
}

#[derive(Debug, Default)]
struct State {
    backup: TaskStatus,
    optimize: TaskStatus,
    vacuum: TaskStatus,
    check: TaskStatus,
    cache: TaskStatus,
    /// The last integrity check found damage: only a restart (restore) can fix it.
    damaged: bool,
    cache_freed: u64,
    cache_kept: u64,
    backups_written: u64,
}

/// What `run_due` did, for tests and logs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ran {
    pub backup: bool,
    pub optimize: bool,
    pub vacuum: bool,
    pub check: bool,
    pub checkpoint: bool,
    pub cache: bool,
    pub requeued: u32,
}

pub struct Maintenance {
    store: Store,
    cfg: Config,
    clock: Arc<dyn Clock>,
    health: HealthBoard,
    watchdog: Watchdog,
    state: Mutex<State>,
    second: Second,
    started_ms: i64,
    /// Libraries whose last finished scan did not reach every folder.
    offline: Mutex<HashSet<Id>>,
    /// Where every run is recorded for the "Aufgaben" page; none in tests that do not need it.
    tasks: Option<TaskBoard>,
    /// Whether the server can tell who is at home; none in tests that do not need it.
    neighbours: Option<Arc<engine_auth::NeighbourWatch>>,
}

/// Since when and when last somebody missed a rule for home, by the way they came (`engine_auth::HomeDoubt`).
const KEY_HOME_DOUBT: &str = "home_doubt";

impl Maintenance {
    pub fn new(
        store: Store,
        cfg: Config,
        clock: Arc<dyn Clock>,
        health: HealthBoard,
        watchdog: Watchdog,
    ) -> Self {
        Maintenance {
            second: Second::new(&cfg, &store),
            started_ms: clock.now_ms(),
            offline: Mutex::default(),
            store,
            cfg,
            clock,
            health,
            watchdog,
            state: Mutex::new(State::default()),
            tasks: None,
            neighbours: None,
        }
    }

    #[must_use]
    pub fn with_neighbours(mut self, near: Arc<engine_auth::NeighbourWatch>) -> Self {
        let stored = SettingRepo::get(&self.store, KEY_HOME_DOUBT).ok().flatten();
        let spans = stored.and_then(|v| serde_json::from_value(v).ok());
        near.doubt().load(spans.unwrap_or_default());
        self.neighbours = Some(near);
        self
    }

    fn store_doubt(&self, spans: engine_auth::Spans, now_ms: i64) {
        let done = if spans == engine_auth::Spans::default() {
            SettingRepo::remove(&self.store, KEY_HOME_DOUBT)
        } else {
            let value = serde_json::json!(spans);
            SettingRepo::set(&self.store, KEY_HOME_DOUBT, value, now_ms)
        };
        if let Err(e) = done {
            tracing::debug!("{KEY_HOME_DOUBT} not stored: {e}");
        }
    }

    #[must_use]
    pub fn second(&self) -> &Second {
        &self.second
    }

    /// Records every run on the job board.
    #[must_use]
    pub fn with_tasks(mut self, board: TaskBoard) -> Self {
        self.tasks = Some(board);
        self
    }

    /// Starts the record of a run. `Err(())` = the same job runs already (a hand-started one),
    /// the caller skips it; `Ok(None)` = no board.
    #[allow(clippy::result_unit_err)]
    fn begin(&self, key: &str) -> Result<Option<RunGuard>, ()> {
        match &self.tasks {
            None => Ok(None),
            Some(b) => b.begin(key).map(Some).ok_or(()),
        }
    }

    /// Runs one job by hand, the guard comes from the board. Blocking; the caller owns a thread.
    pub fn run_now(&self, key: &str, guard: RunGuard) {
        let now = self.clock.now_secs();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let r = match key {
            "backup" => self.do_backup(&mut st, now, false),
            "db-care" => self.do_care(&mut st, now).0,
            "db-check" => self.do_check(&mut st, now),
            "cache" => self.do_cache(&mut st, now),
            _ => Err("unknown job".into()),
        };
        self.publish(&st, now);
        guard.finish(r);
    }

    /// A backup an administrator asked for, recorded under the guard; blocking.
    pub fn manual_backup(&self, guard: RunGuard) {
        let now = self.clock.now_secs();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let r = self.do_backup(&mut st, now, true);
        self.publish(&st, now);
        guard.finish(r);
    }

    /// One backup now; counts as the backup of this interval.
    fn do_backup(&self, st: &mut State, now: u64, manual: bool) -> Result<(), String> {
        let r = if manual {
            dbsafe::backup_manual(&self.store, &self.cfg, now)
        } else {
            dbsafe::backup_once(&self.store, &self.cfg, now)
        };
        match &r {
            Ok(rep) => {
                st.backups_written += 1;
                tracing::info!(file = %rep.file.display(), rotated = rep.removed, "database backup written and verified");
            }
            Err(e) => tracing::error!(error = %e, "database backup failed"),
        }
        let r = r.map(|_| ());
        st.backup.set(now, r.clone());
        r
    }

    /// Optimize, weekly vacuum when it pays, the notice clean-up and the idle-device clean-up.
    fn do_care(&self, st: &mut State, now: u64) -> (Result<(), String>, bool) {
        let mut result = Ok(());
        let mut vacuumed = false;
        if let Ok(s) = self.store.db().stats() {
            let worth = s.free_bytes >= VACUUM_MIN_FREE && s.free_bytes * 4 >= s.size_bytes;
            if st.vacuum.due(now, VACUUM_EVERY) {
                if worth {
                    vacuumed = true;
                    let r = self.store.db().vacuum().map_err(|e| e.to_string());
                    if let Err(e) = &r {
                        tracing::error!(error = %e, "database vacuum failed");
                        result = Err(e.clone());
                    }
                    st.vacuum.set(now, r);
                } else {
                    st.vacuum.set(now, Ok(()));
                }
            }
        }
        let r = self.store.db().optimize().map_err(|e| e.to_string());
        if let Err(e) = &r {
            tracing::warn!(error = %e, "database optimize failed");
            result = result.and(Err(e.clone()));
        }
        st.optimize.set(now, r);
        // The inbox keeps 90 days.
        match engine_domain::notice::NoticeRepo::prune_before(
            &self.store,
            i64::try_from(now).unwrap_or(i64::MAX).saturating_mul(1000)
                - engine_domain::notice::NOTICE_KEEP_MS,
        ) {
            Ok(n) if n > 0 => tracing::info!(removed = n, "old notices removed"),
            Err(e) => tracing::warn!(error = %e, "notice clean-up failed"),
            _ => {}
        }
        match engine_domain::notice::NoticeRepo::prune_devices_before(
            &self.store,
            i64::try_from(now).unwrap_or(i64::MAX).saturating_mul(1000)
                - engine_domain::notice::DEVICE_KEEP_MS,
        ) {
            Ok(n) if n > 0 => tracing::info!(removed = n, "unused notice devices removed"),
            Err(e) => tracing::warn!(error = %e, "notice device clean-up failed"),
            _ => {}
        }
        // A token idle past 90 days is dead (the lookup refuses it), but nothing else ever
        // removed its row: without this the device table only grows.
        let now_ms = i64::try_from(now).unwrap_or(i64::MAX).saturating_mul(1000);
        match DeviceRepo::prune_idle_before(
            &self.store,
            now_ms.saturating_sub(engine_db::repo::device::TOKEN_IDLE_MS),
        ) {
            Ok(n) if n > 0 => tracing::info!(removed = n, "idle devices removed"),
            Err(e) => tracing::warn!(error = %e, "idle device clean-up failed"),
            _ => {}
        }
        self.purge_long_missing(now);
        (result, vacuumed)
    }

    /// Removes items missing for more than [`MISSING_KEEP_DAYS`], but only in libraries whose root
    /// folders are all reachable right now and that were read as a whole since the start: a share
    /// that is not mounted must never delete anything. A disk below the folder can still look like
    /// deleted titles, so all this is off unless the administrator switched it on.
    /// User data (watch state) hangs on the content key and stays, as in `purge_missing_before`.
    fn purge_long_missing(&self, now: u64) {
        if !self.cfg.purge_missing {
            return;
        }
        let libs = match LibraryRepo::list(&self.store) {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "library list failed, missing entries are kept");
                return;
            }
        };
        let cutoff_ms = i64::try_from(now.saturating_sub(MISSING_KEEP_DAYS * DAY))
            .unwrap_or(0)
            .saturating_mul(1000);
        let mut removed = 0u32;
        for lib in libs {
            let whole = matches!(&lib.state, ScanState::Done { stats }
                if stats.offline_roots == 0 && stats.whole_at.is_some_and(|t| t >= self.started_ms));
            if !whole {
                tracing::debug!(library = %lib.name, "library not read as a whole since the start, nothing purged");
                continue;
            }
            let Ok(known) = DirRepo::list(&self.store, lib.id) else {
                continue;
            };
            if !roots_reachable(&lib.roots, &known) {
                tracing::debug!(library = %lib.name, "library folder unreachable, nothing purged");
                continue;
            }
            match ItemRepo::purge_missing_in_library(&self.store, lib.id, cutoff_ms) {
                Ok(n) => removed += n,
                Err(e) => {
                    tracing::warn!(error = %e, library = %lib.name, "purge of missing entries failed")
                }
            }
        }
        if removed > 0 {
            tracing::info!(
                removed,
                "entries whose files were gone for {MISSING_KEEP_DAYS} days removed"
            );
        }
    }

    /// Integrity check of the live database.
    fn do_check(&self, st: &mut State, now: u64) -> Result<(), String> {
        let r = self.store.db().quick_check();
        st.damaged = !matches!(r, Ok(true));
        if st.damaged {
            tracing::error!(
                "database integrity check failed: restart the server, it restores the newest good backup"
            );
        }
        let r = r.map_err(|e| e.to_string()).and_then(|ok| {
            if ok {
                Ok(())
            } else {
                Err("the database is damaged".to_owned())
            }
        });
        st.check.set(now, r.clone());
        r
    }

    /// Trims the cache folders to their limits.
    fn do_cache(&self, st: &mut State, now: u64) -> Result<(), String> {
        let (mut freed, mut kept) = (0, 0);
        for rule in Self::cache_rules(&self.cfg) {
            // Without the list nothing is known to be unused: the folder waits for the next round.
            let used = match self.pictures_below(&rule.dir) {
                Ok(u) => u,
                Err(e) => {
                    tracing::warn!(dir = %rule.dir.display(), error = %e, "cache not trimmed, its pictures can not be listed");
                    continue;
                }
            };
            let rep = cachelimit::sweep_unused(&rule, now, &used);
            freed += rep.freed_bytes;
            kept += rep.kept_bytes;
            if rep.removed > 0 {
                tracing::info!(dir = %rule.dir.display(), removed = rep.removed, freed_mb = rep.freed_bytes >> 20, "cache trimmed");
            }
        }
        // The previews have a rule of their own: what is watched and new stays, however old.
        match crate::mediajobs::tend_previews(&self.store, &self.cfg.cache_dir) {
            Ok((removed, bytes)) => {
                kept += bytes;
                if removed > 0 {
                    tracing::info!(removed, kept_mb = bytes >> 20, "previews tidied");
                }
            }
            Err(e) => tracing::warn!(error = %e, "previews not tidied"),
        }
        st.cache_freed += freed;
        st.cache_kept = kept;
        st.cache.set(now, Ok(()));
        Ok(())
    }

    /// The files below `folder` that a picture in the database points at.
    fn pictures_below(&self, folder: &Path) -> engine_domain::Result<HashSet<PathBuf>> {
        let (mut used, mut after) = (HashSet::new(), 0);
        loop {
            let page =
                ImageRepo::list_below(&self.store, &folder.to_string_lossy(), after, PICTURES)?;
            let Some(last) = page.last() else {
                return Ok(used);
            };
            after = last.0;
            used.extend(page.into_iter().map(|(_, i)| PathBuf::from(i.path)));
        }
    }

    /// Unix time of the next automatic backup.
    pub fn next_backup_secs(&self) -> u64 {
        let every = self.cfg.backup_every_hours.max(1) * 3600;
        let now = self.clock.now_secs();
        dbsafe::newest_backup_time(&self.cfg, now).map_or(now, |t| (t + every).max(now))
    }

    /// The cache folders and their limits (everything below /cache that grows).
    pub fn cache_rules(cfg: &Config) -> Vec<Rule> {
        let age = cfg.cache_max_age_days.saturating_mul(DAY);
        let gb = |n: u64| n.saturating_mul(1 << 30);
        let rule = |dir: &str, max_bytes, unit| Rule {
            dir: cfg.cache_dir.join(dir),
            max_bytes,
            max_age_secs: age,
            unit,
        };
        vec![
            rule("thumbs", gb(cfg.cache_meta_max_gb), Unit::File),
            rule("tmdb", gb(cfg.cache_meta_max_gb), Unit::File),
            // The resized images are also kept by their own service; this is the backstop
            // for the age limit and for files that service no longer knows.
            rule("images", gb(cfg.cache_images_max_gb), Unit::File),
        ]
    }

    /// Does what is due at the clock's time. Blocking; call from `spawn_blocking`.
    pub fn run_due(&self) -> Ran {
        let now = self.clock.now_secs();
        let mut ran = Ran::default();
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());

        // Backup: due when the newest one is older than the interval (also after a restart).
        let every = self.cfg.backup_every_hours.max(1) * 3600;
        let newest = dbsafe::newest_backup_time(&self.cfg, now);
        let backup_due = newest.is_none_or(|t| now.saturating_sub(t) >= every)
            && match &st.backup {
                // A failed backup is retried after 10 minutes, not every tick.
                failed @ TaskStatus::Failed { .. } => failed.due(now, 600),
                _ => true,
            };
        if backup_due && let Ok(g) = self.begin("backup") {
            ran.backup = true;
            let r = self.do_backup(&mut st, now, false);
            if let Some(g) = g {
                g.finish(r);
            }
        }

        // WAL guard.
        if let Ok(s) = self.store.db().stats() {
            if s.wal_bytes > WAL_TRUNCATE {
                ran.checkpoint = true;
                tracing::warn!(
                    wal_mb = s.wal_bytes >> 20,
                    "WAL file is large, truncating it"
                );
                if let Err(e) = self.store.db().checkpoint() {
                    tracing::error!(error = %e, "WAL checkpoint failed");
                }
            } else if s.wal_bytes > WAL_PASSIVE {
                ran.checkpoint = true;
                if let Err(e) = self.store.db().checkpoint_passive() {
                    tracing::warn!(error = %e, "WAL checkpoint failed");
                }
            }
        }

        // Optimize, weekly vacuum, notice clean-up: one record "Datenbank pflegen".
        if st.optimize.due(now, OPTIMIZE_EVERY)
            && let Ok(g) = self.begin("db-care")
        {
            ran.optimize = true;
            let (r, vacuumed) = self.do_care(&mut st, now);
            ran.vacuum = vacuumed;
            if let Some(g) = g {
                g.finish(r);
            }
        }

        // Integrity check of the live database.
        if st.check.due(now, CHECK_EVERY)
            && let Ok(g) = self.begin("db-check")
        {
            ran.check = true;
            let r = self.do_check(&mut st, now);
            if let Some(g) = g {
                g.finish(r);
            }
        }

        // Jobs whose lease ran out (a worker died or hung) go back to the queue.
        match JobRepo::requeue_expired(&self.store, self.clock.now_ms()) {
            Ok(n) => {
                ran.requeued = n;
                if n > 0 {
                    tracing::warn!(jobs = n, "jobs with an expired lease were queued again");
                }
            }
            Err(e) => tracing::warn!(error = %e, "expired jobs could not be requeued"),
        }

        if st.cache.due(now, CACHE_EVERY)
            && let Ok(g) = self.begin("cache")
        {
            ran.cache = true;
            let r = self.do_cache(&mut st, now);
            if let Some(g) = g {
                g.finish(r);
            }
        }

        self.publish(&st, now);
        ran
    }

    /// Fills the health page from what is known now.
    fn publish(&self, st: &State, now: u64) {
        use HealthStatus::{Broken, Degraded, Ok as Green};
        let h = &self.health;
        self.publish_media();
        let second = self.second.keep_up(now);
        let set = |key: &str, severity: Severity, message: String, fix: &str, on: bool| {
            h.set_runtime(key, on.then(|| problem(key, severity, message, fix)));
        };

        // Database.
        let stats = self.store.db().stats().ok();
        let db_args = stats.as_ref().map_or_else(Vec::new, |s| {
            vec![
                ("size", (s.size_bytes >> 20).to_string()),
                ("wal", (s.wal_bytes >> 20).to_string()),
                ("free", (s.free_bytes >> 20).to_string()),
            ]
        });
        let line = stats.map_or("size unknown".to_string(), |s| {
            format!(
                "{} MB, WAL {} MB, {} MB reusable",
                s.size_bytes >> 20,
                s.wal_bytes >> 20,
                s.free_bytes >> 20
            )
        });
        // Without stats a coded line would render empty numbers; the engine line says "size unknown".
        let coded = |code| (!db_args.is_empty()).then_some(code);
        if st.damaged {
            h.set_light_coded(
                "database",
                Broken,
                format!("damaged ({line})"),
                coded("database_damaged"),
                &db_args,
            );
        } else if st.vacuum.at().is_some() || st.check.at().is_some() {
            h.set_light_coded("database", Green, line, coded("database_ok"), &db_args);
        }
        set(
            "database_damaged_running",
            Severity::Error,
            "The database fails its integrity check.".into(),
            "Restart the server: it restores the newest good backup by itself.",
            st.damaged,
        );

        // Backups.
        let age = dbsafe::newest_backup_time(&self.cfg, now).map(|t| now.saturating_sub(t));
        let count = dbsafe::backup_count(&self.cfg);
        let stale = age.is_none_or(|a| a > 3 * self.cfg.backup_every_hours.max(1) * 3600);
        let failed = matches!(st.backup, TaskStatus::Failed { .. });
        let b_line = match (&st.backup, age) {
            (TaskStatus::Failed { error, .. }, _) => format!("last run failed: {error}"),
            (_, Some(a)) => format!("{count} verified, newest {} h old", a / 3600),
            (_, None) => "none yet".into(),
        };
        let (b_code, b_args) = match (&st.backup, age) {
            (TaskStatus::Failed { error, .. }, _) => {
                ("backup_failed", vec![("error", error.to_string())])
            }
            (_, Some(a)) => (
                "backup_ok",
                vec![
                    ("count", count.to_string()),
                    ("hours", (a / 3600).to_string()),
                ],
            ),
            (_, None) => ("backup_none", Vec::new()),
        };
        h.set_light_coded(
            "backup",
            if failed || stale { Degraded } else { Green },
            b_line,
            Some(b_code),
            &b_args,
        );
        set(
            "backup_stale",
            Severity::Warning,
            "The last good database backup is old or the last backup failed.".into(),
            "Free space on /config; the next backup runs by itself.",
            failed || (stale && st.backup.at().is_some()),
        );

        // The second place for them.
        use second::State;
        let dir = self.second.dir().display();
        let (words, fix) = match second.state {
            State::Ok => (String::new(), ""),
            State::Missing => (
                "Alle Sicherungen liegen auf derselben Platte wie der Server.".to_owned(),
                "Binde einen Ordner auf einer anderen Platte unter /backups ein. Der Server legt dann jede Sicherung auch dort ab.",
            ),
            State::SameDisk => (
                format!("Der Ordner {dir} liegt auf derselben Platte wie /config."),
                "Binde einen Ordner auf einer anderen Platte ein.",
            ),
            State::Full => (
                format!("Der zweite Ort für Sicherungen ({dir}) ist voll."),
                "Schaffe dort Platz. Der Server versucht es von selbst wieder.",
            ),
            State::NotWritable => (
                format!("Der Server darf in {dir} nicht schreiben."),
                "Gib dem Benutzer des Containers (PUID und PGID) Schreibrechte für diesen Ordner.",
            ),
            State::Failed => (
                format!("Die Sicherung ließ sich nicht nach {dir} kopieren."),
                "Prüfe diese Platte. Der Server versucht es von selbst wieder.",
            ),
            State::NoAnswer => (
                format!("Der Ordner {dir} antwortet nicht."),
                "Prüfe die Verbindung zu dieser Platte.",
            ),
        };
        // Nothing is broken without a second place, or with one that is not much use.
        let calm = matches!(second.state, State::Ok | State::Missing | State::SameDisk);
        h.set_light_coded(
            "backup_second",
            if calm { Green } else { Degraded },
            if words.is_empty() {
                format!("{dir}: {} copies", second.copies.len())
            } else {
                words.clone()
            },
            Some(&format!("second_{}", second.state.as_str())),
            &[
                ("path", dir.to_string()),
                ("count", second.copies.len().to_string()),
            ],
        );
        set(
            "backup_second_place",
            if calm {
                Severity::Info
            } else {
                Severity::Warning
            },
            words,
            fix,
            second.state != State::Ok,
        );

        // Home and outside look the same: an entry only when somebody missed a rule for home by it.
        const UNSURE: &str = "In den letzten 7 Tagen sah der Server bei jemandem nicht, von wo die Anmeldung kommt. Kontenliste, PIN und Konten ohne Passwort blieben dann zu.";
        let now_ms = self.clock.now_ms();
        let unsure = self.neighbours.as_ref().is_some_and(|n| {
            let users = || UserRepo::list(&self.store);
            if n.doubt().is_open()
                && users().is_ok_and(|all| !all.iter().any(engine_domain::User::open_at_home))
            {
                n.doubt().settled();
            }
            if let Some(spans) = n.doubt().to_store(now_ms) {
                self.store_doubt(spans, now_ms);
            }
            n.doubt().shown(now_ms)
        });
        if unsure {
            h.set_light_coded("home", Green, UNSURE, Some("home_unsure"), &[]);
        } else {
            h.clear_light("home");
        }
        set(
            "home_unsure",
            Severity::Info,
            UNSURE.into(),
            "Gib den Konten ein Passwort, oder ändere den Aufbau so, dass die echte Adresse ankommt (docs/FAQ.md). Danach verschwindet der Hinweis spätestens nach einer Woche.",
            unsure,
        );
        // A proxy whose visitors can not be told apart. It goes a day after the last one, or once it works.
        use engine_auth::Lost;
        let lost = self
            .neighbours
            .as_ref()
            .and_then(|n| n.lost_proxies().shown(now_ms));
        let addr = lost.map(|p| p.addr.to_string()).unwrap_or_default();
        for (code, why, line, fix) in [
            (
                "proxy_unlisted",
                Lost::Unlisted,
                "Der Server vertraut dem Proxy {} nicht. Wer über ihn kommt, zählt deshalb als außen.",
                "Öffne Verbindungen, Fernzugriff und vertrau {}, wenn er deiner ist (docs/OWN-DOMAIN.md).",
            ),
            (
                "proxy_quiet",
                Lost::Quiet,
                "Der Proxy {} sagt nicht, wer kommt. Wer über ihn kommt, zählt deshalb als außen.",
                "Stell den Proxy {} so ein, dass er X-Forwarded-For mitschickt (docs/FAQ.md).",
            ),
            (
                "proxy_range",
                Lost::Range,
                "In trusted_proxies steht ein Bereich, in dem auch Geräte zu Hause liegen. Über den Proxy {} bleiben Kontenliste, PIN und Konten ohne Passwort deshalb zu.",
                "Trag statt des Bereichs {} unter trusted_proxies in der engine.toml ein und starte den Server neu (docs/FAQ.md).",
            ),
        ] {
            let on = lost.is_some_and(|p| p.why == why);
            let (line, fix) = (line.replace("{}", &addr), fix.replace("{}", &addr));
            if on {
                let args = [("address", addr.clone())];
                h.set_light_coded("proxy", Green, line.clone(), Some(code), &args);
            }
            set(code, Severity::Info, line, &fix, on);
        }
        if lost.is_none() {
            h.clear_light("proxy");
        }
        let locked = recovery::unreadable(
            &self.store,
            requests::stored_master_key(&self.cfg.config_dir)
                .as_ref()
                .map(|k| k.as_slice()),
            self.cfg.music,
        );
        set(
            "keys_unreadable",
            Severity::Warning,
            format!(
                "Die gespeicherten Schlüssel für {} lassen sich nicht lesen.",
                locked.join(", ")
            ),
            "Gib unter Sicherungen den Wiederherstellungscode des alten Servers ein oder trage die Schlüssel in den Einstellungen neu ein.",
            !locked.is_empty(),
        );

        // Disk.
        let free_mb = engine_ffmpeg::proc::free_bytes(&self.cfg.config_dir).map(|b| b >> 20);
        let low = free_mb.is_some_and(|m| m < self.cfg.min_free_mb);
        h.set_light_coded(
            "disk",
            if low { Degraded } else { Green },
            free_mb.map_or("unknown".into(), |m| format!("{m} MB free on /config")),
            Some(if free_mb.is_some() {
                "disk_free"
            } else {
                "disk_unknown"
            }),
            &free_mb
                .map(|m| vec![("mb", m.to_string())])
                .unwrap_or_default(),
        );

        // Jobs and watchdog.
        let stuck = self.watchdog.stuck_now();
        h.set_light(
            "watchdog",
            if stuck.is_empty() { Green } else { Degraded },
            format!(
                "{} running, {} stuck now, {} aborted since start",
                self.watchdog.running(),
                stuck.len(),
                self.watchdog.aborted_total()
            ),
        );
        set(
            "work_stuck",
            Severity::Warning,
            format!(
                "Background work is stuck: {}.",
                stuck
                    .iter()
                    .map(|(k, l)| format!("{k} {l}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "Nothing to do: stuck work is aborted and retried by itself.",
            !stuck.is_empty(),
        );

        // Caches.
        h.set_light_coded(
            "cache",
            Green,
            format!(
                "{} MB in use, {} MB trimmed since start",
                st.cache_kept >> 20,
                st.cache_freed >> 20
            ),
            Some("cache_use"),
            &[
                ("used", (st.cache_kept >> 20).to_string()),
                ("freed", (st.cache_freed >> 20).to_string()),
            ],
        );

        // Outside connections (SEC-84).
        let conns = crate::net::outbound_snapshot();
        let blocked: u64 = conns.iter().map(|c| c.blocked).sum();
        let c_line = if conns.is_empty() {
            "no outside connection since start".to_string()
        } else {
            conns
                .iter()
                .map(|c| format!("{} {} ({} blocked)", c.host, c.allowed, c.blocked))
                .collect::<Vec<_>>()
                .join("; ")
        };
        h.set_light(
            "connections",
            if blocked > 0 { Degraded } else { Green },
            c_line,
        );
    }

    /// Warns when a media folder can not be reached or many titles vanished in one scan.
    fn publish_media(&self) {
        let Ok(libs) = LibraryRepo::list(&self.store) else {
            return;
        };
        let mut offline = self.offline.lock().unwrap_or_else(|p| p.into_inner());
        offline.retain(|id| libs.iter().any(|l| l.id == *id));
        // The first library many titles vanished from: the warning leads there.
        let mut vanished = None;
        for l in &libs {
            match &l.state {
                ScanState::Offline => {
                    offline.insert(l.id);
                }
                ScanState::Done { stats } if stats.offline_roots > 0 => {
                    offline.insert(l.id);
                }
                ScanState::Done { .. } | ScanState::Idle => {
                    offline.remove(&l.id);
                }
                // A scan runs or broke off: what the last one said still counts.
                _ => {}
            }
            if vanished.is_none() && ItemRepo::vanished_at_once(&self.store, l.id).unwrap_or(false)
            {
                vanished = Some(l.id);
            }
        }
        let gone = (
            "media_vanished",
            "Viele Titel sind verschwunden.",
            "Ist das Laufwerk verbunden?",
        );
        let away = (
            "media_offline",
            "Der Medienordner ist nicht erreichbar.",
            "Prüfe, ob die Platte oder das Netzlaufwerk läuft.",
        );
        let mut light = None;
        for ((id, message, fix), on) in [(gone, vanished.is_some()), (away, !offline.is_empty())] {
            let p = on.then(|| problem(id, Severity::Warning, message, fix));
            self.health.set_runtime(id, p);
            if on && light.is_none() {
                light = Some((id, format!("{message} {fix}")));
            }
        }
        let (status, code, line) = match light {
            Some((id, line)) => (HealthStatus::Degraded, id, line),
            None => (
                HealthStatus::Ok,
                "media_ok",
                format!("{} libraries", libs.len()),
            ),
        };
        let library = vanished.map(|id| ("library", id.to_string()));
        self.health
            .set_light_coded("media", status, line, Some(code), library.as_slice());
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.cfg.backup_dir()
    }

    pub fn backups_written(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .backups_written
    }
}
