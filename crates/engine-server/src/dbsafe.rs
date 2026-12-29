//! Database safety (ZC-11..18): open, check, restore the newest backup when the file is damaged,
//! keep the broken file aside, and the nightly backup with rotation.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use engine_db::{DbOptions, Store};
use engine_update::kept;
use swiftly_proto::v1::{Problem, Severity};

use crate::checks::problem;
use crate::config::Config;
use crate::pictures;

/// `YYYYMMDD-HHMMSS` in UTC.
pub fn stamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn opts(cfg: &Config) -> DbOptions {
    DbOptions {
        backup_dir: Some(cfg.backup_dir()),
        ..DbOptions::default()
    }
}

/// Why opening the database failed. Only `Corrupt` justifies moving the file aside; a newer
/// schema, a failed migration, a lock, a full disk or missing rights say nothing about the file's
/// health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    Corrupt(String),
    Other(String),
}

impl OpenError {
    fn from_engine(e: &engine_domain::EngineError) -> Self {
        let text = e.to_string();
        let lower = text.to_lowercase();
        let damaged = matches!(e, engine_domain::EngineError::Db(_))
            && !lower.contains("downgrade")
            && (lower.contains("not a database")
                || lower.contains("malformed")
                || lower.contains("corrupt"));
        if damaged {
            Self::Corrupt(text)
        } else {
            Self::Other(text)
        }
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt(m) | Self::Other(m) => f.write_str(m),
        }
    }
}

/// Opens and checks the database. `full` runs the complete `integrity_check` (for backups);
/// opening already refuses a schema from a newer version (`Other`).
fn open_checked(cfg: &Config, full: bool) -> Result<Store, OpenError> {
    let store = Store::open(&cfg.db_path(), opts(cfg)).map_err(|e| {
        match OpenError::from_engine(&e) {
            // The words alone prove nothing (a migration can fail with "malformed JSON"): the file
            // itself is asked.
            OpenError::Corrupt(why)
                if matches!(engine_db::check_file(&cfg.db_path(), true), Ok(true)) =>
            {
                OpenError::Other(why)
            }
            e => e,
        }
    })?;
    let r = if full {
        store.db().integrity_check()
    } else {
        store.db().quick_check()
    };
    match r {
        Ok(true) => Ok(store),
        Ok(false) => Err(OpenError::Corrupt("integrity check failed".into())),
        Err(e) => Err(OpenError::from_engine(&e)),
    }
}

/// Unix seconds of a `YYYYMMDD-HHMMSS` stamp (the inverse of [`stamp`]).
pub fn parse_stamp(text: &str) -> Option<u64> {
    let (date, time) = text.split_once('-')?;
    if date.len() != 8
        || time.len() != 6
        || !(date.bytes().chain(time.bytes())).all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, m, d) = (n(&date[..4])?, n(&date[4..6])?, n(&date[6..])?);
    let (hh, mm, ss) = (n(&time[..2])?, n(&time[2..4])?, n(&time[4..])?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return None;
    }
    // days-from-civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// `(time, path)` of the backups, newest first. `engine-<stamp>.db` is dated by its name (the
/// clock the server ran on), the `pre-<version>.db` files by their modification time.
pub(crate) fn dated_backups(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        // Regular files only: a symlink is never followed.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| e.path().extension().is_some_and(|x| x == "db"))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let named = name
                .strip_prefix("engine-")
                .or_else(|| name.strip_prefix(RESTORE_COPY))
                .and_then(|r| r.strip_suffix(".db"))
                // `engine-<stamp>.db` or `engine-<stamp>-manual.db`.
                .and_then(|r| parse_stamp(r.get(..15)?));
            let t = named.or_else(|| {
                e.metadata()
                    .ok()?
                    .modified()
                    .ok()?
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs())
            })?;
            Some((t, e.path()))
        })
        .collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    v
}

/// 2025-01-01. A clock before this is not set yet (a board without a clock battery starts in 1970)
/// and says nothing about the date of a backup.
const CLOCK_SET: u64 = 1_735_689_600;

/// Is a backup dated in the future? The clock ran ahead when it was made, so its date says nothing:
/// it is never the newest one.
pub(crate) fn ahead(time: u64, now: u64) -> bool {
    now >= CLOCK_SET && time > now.saturating_add(86_400)
}

/// Backups, newest first (`engine-*.db`; the `pre-<version>.db` files count too), those from the
/// future last.
fn backups(dir: &Path, now: u64) -> Vec<PathBuf> {
    let mut v = dated_backups(dir);
    v.sort_by_key(|(t, _)| ahead(*t, now));
    v.into_iter().map(|(_, p)| p).collect()
}

/// Which backup times to keep: the newest of each of the last `daily` days, plus the newest
/// leftover of each of the last `weekly` weeks. The newest backup is always kept.
pub fn select_keep(times: &[u64], daily: usize, weekly: usize) -> std::collections::HashSet<u64> {
    let mut sorted: Vec<u64> = times.to_vec();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    let mut keep = std::collections::HashSet::new();
    let mut days = std::collections::HashSet::new();
    for &t in &sorted {
        if days.len() < daily.max(1) && days.insert(t / 86_400) {
            keep.insert(t);
        }
    }
    let mut weeks = std::collections::HashSet::new();
    // Extra backups of a day that is kept anyway are no weekly candidates.
    let leftover: Vec<u64> = sorted
        .iter()
        .copied()
        .filter(|t| !days.contains(&(t / 86_400)))
        .collect();
    for t in leftover {
        if weeks.len() < weekly && weeks.insert(t / 86_400 / 7) {
            keep.insert(t);
        }
    }
    keep
}

/// How many of the newest backups made by hand stay whatever else their day brings.
const MANUAL_KEEP: usize = 3;

/// The backup times of `files` (newest first) that stay: [`select_keep`], and the newest ones made
/// by hand. Somebody makes one before a step they may want to undo; the backup of the night or a
/// second one of the day must not take it away. The other way round too: one made by hand after a
/// mistake must not take away the backup of the night before the mistake.
pub(crate) fn kept(
    files: &[(u64, PathBuf)],
    daily: usize,
    weekly: usize,
) -> std::collections::HashSet<u64> {
    let times: Vec<u64> = files.iter().map(|(t, _)| *t).collect();
    let mut keep = select_keep(&times, daily, weekly);
    let (by_hand, by_itself): (Vec<_>, Vec<_>) = files.iter().partition(|(_, p)| {
        p.file_stem()
            .is_some_and(|n| reason_of(&n.to_string_lossy()) == "manual")
    });
    let nightly: Vec<u64> = by_itself.iter().map(|(t, _)| *t).collect();
    keep.extend(select_keep(&nightly, daily, weekly));
    keep.extend(by_hand.iter().map(|(t, _)| *t).take(MANUAL_KEEP));
    keep
}

fn remove_db_files(cfg: &Config) {
    let db = cfg.db_path();
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(PathBuf::from(format!("{}{ext}", db.display())));
    }
}

fn aside(cfg: &Config, notes: &mut Vec<Problem>) -> Option<PathBuf> {
    let db = cfg.db_path();
    let broken = cfg
        .config_dir
        .join(format!("engine.db.broken-{}", stamp(now_secs())));
    std::fs::rename(&db, &broken).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o600));
    }
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", db.display()));
        let _ = std::fs::rename(&side, PathBuf::from(format!("{}{ext}", broken.display())));
    }
    prune_broken(
        &cfg.config_dir,
        2,
        broken.file_name().and_then(|n| n.to_str()),
    );
    notes.push(problem(
        "database_damaged",
        Severity::Warning,
        format!(
            "The database was damaged. The broken file is kept as {}.",
            broken.display()
        ),
        "Nothing to do if the restore below worked; keep the file for support.",
    ));
    Some(broken)
}

/// Keeps only the newest `keep` `engine.db.broken-<stamp>` files (with their wal/shm); the
/// stamp sorts by time.
pub fn prune_broken(dir: &Path, keep: usize, newest: Option<&str>) {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            n.strip_prefix("engine.db.broken-").is_some_and(|r| {
                r.len() >= 15
                    && r.as_bytes()[..15]
                        .iter()
                        .all(|b| b.is_ascii_digit() || *b == b'-')
            }) && !n.ends_with("-wal")
                && !n.ends_with("-shm")
        })
        .collect();
    // The file just moved aside always stays, whatever the clock said.
    names.retain(|n| Some(n.as_str()) != newest);
    names.sort_unstable_by(|a, b| b.cmp(a));
    for n in names
        .into_iter()
        .skip(keep.saturating_sub(usize::from(newest.is_some())))
    {
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(dir.join(format!("{n}{ext}")));
        }
    }
}

/// Largest database that gets the full `integrity_check` at start; bigger ones get `quick_check`
/// so a start never takes minutes.
const FULL_CHECK_MAX: u64 = 512 << 20;

/// Opens the database. A damaged file is moved aside and the newest backup that passes a full
/// check (and opens with this version) is put in its place; with no usable backup a fresh
/// database starts (the broken file stays). A backup that can not be read or copied right now is no
/// reason for that: the start ends and nothing is changed.
///
/// On the watched first start of an update nothing is repaired or made new: any error goes to the
/// launcher, which goes back to the version and the database from before.
pub fn open_with_restore(cfg: &Config, notes: &mut Vec<Problem>) -> Result<Store, String> {
    let chosen = apply_pending_restore(cfg, notes)?;
    let store = open_or_repair(cfg, notes)?;
    if !cfg.first_start {
        pictures::bring_back(cfg, &store, chosen, notes);
    }
    Ok(store)
}

fn open_or_repair(cfg: &Config, notes: &mut Vec<Problem>) -> Result<Store, String> {
    if cfg.first_start {
        if !cfg.db_path().exists() {
            return Err("the database is missing".into());
        }
        return open_checked(cfg, false).map_err(|e| {
            format!("the database can not be opened by the new version and was left untouched: {e}")
        });
    }
    let from = cfg.rolled_back.as_deref().filter(|v| !v.is_empty());
    if let Some(v) = from.filter(|_| cfg.gone_back) {
        tracing::info!(version = %v, "the administrator went back from this version");
        notes.push(problem(
            "update_undone",
            Severity::Info,
            format!("Du bist von Version {v} zurückgegangen. Der Server benutzt wieder die vorherige Version."),
            "Du musst nichts tun. Wenn du willst, kannst du die Version wieder installieren.",
        ));
    } else if let Some(v) = from {
        tracing::warn!(version = %v, "the update does not run here, the version before is back");
        notes.push(problem(
            "update_rolled_back",
            Severity::Warning,
            format!(
                "Version {v} läuft hier nicht. Der Server benutzt wieder die vorherige Version."
            ),
            "Du musst nichts tun. Die nächste Version kannst du wie gewohnt installieren.",
        ));
    }
    // Before anything opens the files.
    let written = last_written(cfg);
    if !cfg.db_path().exists() {
        // The damaged file was moved away, then the power went: that is no new server.
        if std::fs::symlink_metadata(restoring_path(cfg)).is_ok() {
            return repair(cfg, notes, written);
        }
        return Store::open(&cfg.db_path(), opts(cfg)).map_err(|e| e.to_string());
    }
    let big = std::fs::metadata(cfg.db_path()).is_ok_and(|m| m.len() > FULL_CHECK_MAX);
    let first = match open_checked(cfg, !big) {
        Ok(s) => return Ok(s),
        Err(OpenError::Other(why)) => {
            tracing::error!(error = %why, "the database can not be opened; it is NOT damaged and stays in place, start aborted");
            return Err(format!(
                "the database can not be opened and was left untouched: {why}"
            ));
        }
        Err(OpenError::Corrupt(e)) => e,
    };
    tracing::error!(error = %first, "database is damaged");
    repair(cfg, notes, written)
}

/// A checked copy of a backup on its way into the place of a damaged database. It is there before
/// the damaged file goes, so a start that finds it without a database goes on with the repair.
fn restoring_path(cfg: &Config) -> PathBuf {
    cfg.config_dir.join("engine.db.restoring")
}

/// When the database was last written (unix seconds, 0 = not known).
fn last_written(cfg: &Config) -> u64 {
    let db = cfg.db_path();
    let wal = PathBuf::from(format!("{}-wal", db.display()));
    [db, wal]
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .max()
        .unwrap_or(0)
}

/// Backups with a date after today: this clock is behind, or it ran ahead when they were made. Which
/// one is the newest can not be told for sure then, so the admin hears which one was taken.
fn doubtful_dates(cfg: &Config, taken: &Path) -> Option<Problem> {
    let all = dated_backups(&cfg.backup_dir());
    let limit = now_secs().saturating_add(86_400);
    let future: Vec<String> = all
        .iter()
        .filter(|(t, _)| *t > limit)
        .filter_map(|(_, p)| Some(p.file_name()?.to_string_lossy().into_owned()))
        .collect();
    if future.is_empty() || all.len() < 2 {
        return None;
    }
    tracing::warn!(taken = %taken.display(), ?future, "backups are dated in the future");
    Some(problem(
        "backup_dates_doubtful",
        Severity::Warning,
        format!(
            "These backups are dated in the future: {}. The server took {} as the newest one.",
            future.join(", "),
            taken.display()
        ),
        "Check the clock of the server. If something newer is missing, put another backup back.",
    ))
}

/// Puts the newest good backup in the place of the damaged (or already moved) database, which was
/// last written at `written`: a clock that is behind that is wrong.
fn repair(cfg: &Config, notes: &mut Vec<Problem>, written: u64) -> Result<Store, String> {
    let ready = restoring_path(cfg);
    let db = cfg.db_path();
    let refuse = |why: &str| {
        tracing::error!(error = %why, "the backups can not be used right now, start aborted");
        format!(
            "the database is damaged and the backups in {} can not be put back right now: {why}. Nothing was changed; it is tried again at the next start",
            cfg.backup_dir().display()
        )
    };
    let mut unread = None;
    for b in backups(&cfg.backup_dir(), now_secs().max(written)) {
        let tmp = match prepare(cfg, &b) {
            Ok(tmp) => tmp,
            // An older backup would fit, but it is not the one to go back to.
            Err(Unusable::NoRoom) => return Err(refuse(&Unusable::NoRoom.english())),
            Err(why) => {
                let text = why.english();
                tracing::warn!(backup = %b.display(), error = %text, "backup skipped");
                if matches!(why, Unusable::NoRights | Unusable::Failed(_)) {
                    unread = unread.or(Some(text));
                }
                continue;
            }
        };
        put_in_place(&tmp, &ready).map_err(|e| {
            drop_files(&tmp);
            refuse(&e.to_string())
        })?;
        if db.exists() && aside(cfg, notes).is_none() {
            drop_files(&ready);
            return Err("the damaged database can not be moved aside".into());
        }
        // Without its main file an old journal would be replayed into the backup.
        remove_db_files(cfg);
        put_in_place(&ready, &db).map_err(|e| refuse(&e.to_string()))?;
        let store = open_checked(cfg, false).map_err(|e| {
            // It was good a moment ago. The next start begins the repair again.
            let _ = std::fs::rename(&db, &ready);
            refuse(&e.to_string())
        })?;
        tracing::warn!(backup = %b.display(), "restored the database from a backup");
        notes.push(problem(
            "database_restored",
            Severity::Warning,
            format!("The database was restored from the backup {}.", b.display()),
            "Changes since that backup (watch progress) may be missing.",
        ));
        notes.extend(doubtful_dates(cfg, &b));
        return Ok(store);
    }
    if let Some(why) = unread {
        return Err(refuse(&why));
    }
    if db.exists() {
        aside(cfg, notes)
            .ok_or_else(|| "the damaged database can not be moved aside".to_string())?;
    }
    drop_files(&ready);
    tracing::error!("no usable backup was found, starting with an empty database");
    notes.push(problem(
        "database_reset",
        Severity::Warning,
        "No usable backup was found; the server started with an empty database.",
        "Sign in again; libraries are found and scanned automatically.",
    ));
    Store::open(&db, opts(cfg)).map_err(|e| e.to_string())
}

/// What one backup run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    pub file: PathBuf,
    pub removed: usize,
}

/// One backup now at `now` (unix seconds): `VACUUM INTO` a `.partial` file (mode 0600), full
/// `integrity_check` of it, atomic rename to `engine-<stamp>.db`, then rotation (7 daily + 4
/// weekly). A backup that fails its check is deleted and nothing is rotated, so the last good
/// backup is never lost.
pub fn backup_once(store: &Store, cfg: &Config, now: u64) -> Result<BackupReport, String> {
    backup_named(store, cfg, &format!("engine-{}", stamp(now)), now)
}

/// A backup that somebody asked for: `engine-<stamp>-manual.db`, the newest three stay (`kept`).
pub fn backup_manual(store: &Store, cfg: &Config, now: u64) -> Result<BackupReport, String> {
    backup_named(store, cfg, &format!("engine-{}-manual", stamp(now)), now)
}

/// The snapshot before a self-update: `pre-update-<version>-<stamp>.db`. The launcher puts it
/// back when the new version does not start.
pub fn backup_pre_update(
    store: &Store,
    cfg: &Config,
    now: u64,
    version: &str,
) -> Result<BackupReport, String> {
    let safe: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .collect();
    let prefix = format!("pre-update-{safe}-");
    drop_older_tries(&cfg.backup_dir(), &prefix);
    backup_named(store, cfg, &format!("{prefix}{}", stamp(now)), now)
}

/// Removes the copies of earlier tries of the same update, so that pressing again neither fills the
/// disk nor pushes the copies of other updates out of the folder. An old one stays: it belongs to an
/// update that happened.
fn drop_older_tries(dir: &Path, prefix: &str) {
    const TRY: std::time::Duration = std::time::Duration::from_secs(2 * 24 * 3600);
    // Exactly this version: `0.2.0-` also begins the copies of `0.2.0-beta.1`.
    let own = |name: &str| {
        name.strip_prefix(prefix)
            .and_then(|r| r.strip_suffix(".db"))
            .is_some_and(|r| parse_stamp(r).is_some())
    };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // A copy that was cut off (`.partial`) is never of use.
        let cut = name.starts_with("pre-update-") && name.ends_with(".partial");
        let young = || {
            e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|m| m.elapsed().is_ok_and(|d| d < TRY))
        };
        if cut || (own(&name) && young()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Start of the name of the copy that a restore makes of the database it replaces.
const RESTORE_COPY: &str = "pre-restore-";

/// Syncs `from`, renames it to `to` and syncs the folder.
fn put_in_place(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::File::open(from)?.sync_all()?;
    std::fs::rename(from, to)?;
    if let Some(d) = to.parent() {
        std::fs::File::open(d)?.sync_all()?;
    }
    Ok(())
}

/// The full check of a plain copy nobody else has open. SQLite puts `-wal` and `-shm` next to it for
/// that; they go again, or they would pile up in the folder.
fn check_copy(copy: &Path) -> engine_domain::Result<bool> {
    let r = engine_db::check_file(copy, true);
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", copy.display()));
    }
    r
}

/// Does a copy pass the full check? Changes nothing.
#[must_use]
pub fn copy_is_good(copy: &Path) -> bool {
    matches!(check_copy(copy), Ok(true))
}

/// The last copy for an update, after the database is closed: takes the place of the snapshot
/// `name` made while the server ran, so that a rollback loses nothing. A plain copy is enough when
/// SQLite left no journal behind; like every backup it counts only after a full check.
pub fn refresh_pre_update(cfg: &Config, name: &str) -> Result<(), String> {
    let dir = cfg.backup_dir();
    let target = dir.join(name);
    let partial = dir.join(format!("{name}.partial"));
    let db = cfg.db_path();
    let _ = std::fs::remove_file(&partial);
    let journal = PathBuf::from(format!("{}-wal", db.display()));
    let copied = if std::fs::metadata(&journal).is_ok_and(|m| m.len() > 0) {
        engine_db::backup_file(&db, &partial).map_err(|e| e.to_string())
    } else {
        std::fs::copy(&db, &partial)
            .map(|_| ())
            .map_err(|e| e.to_string())
    };
    copied
        .and_then(|()| match check_copy(&partial) {
            Ok(true) => Ok(()),
            Ok(false) => Err("the copy failed its integrity check".into()),
            Err(e) => Err(e.to_string()),
        })
        .and_then(|()| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| e.to_string())?;
            }
            put_in_place(&partial, &target).map_err(|e| e.to_string())
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&partial);
        })
}

fn backup_named(store: &Store, cfg: &Config, name: &str, now: u64) -> Result<BackupReport, String> {
    let dir = cfg.backup_dir();
    let partial = dir.join(format!("{name}.partial"));
    let _ = std::fs::remove_file(&partial);
    let copied = store.db().backup_to(&partial).map_err(|e| e.to_string());
    let packed = copied.and_then(|()| {
        // The copy for an update is only for the way back on this disk, where the pictures are.
        if name.starts_with("pre-update-") {
            return Ok(0);
        }
        pictures::pack(cfg, &partial)
    });
    let left_out = packed.inspect_err(|_| {
        // A half copy would keep a full disk full.
        let _ = std::fs::remove_file(&partial);
    })?;
    if left_out > 0 {
        tracing::warn!(
            left_out,
            "profile pictures are not in the backup: not readable, a link, or over 256 MB together"
        );
    }
    match engine_db::check_file(&partial, true) {
        Ok(true) => {}
        Ok(false) => {
            let _ = std::fs::remove_file(&partial);
            return Err("the new backup failed its integrity check and was deleted".into());
        }
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            return Err(format!("the new backup can not be read: {e}"));
        }
    }
    // SQLite does not sync the target of `VACUUM INTO`: without this a power cut could leave a
    // backup with a good name and holes in it.
    let target = dir.join(format!("{name}.db"));
    if let Err(e) = put_in_place(&partial, &target) {
        let _ = std::fs::remove_file(&partial);
        return Err(e.to_string());
    }
    // The copy a restore makes of the live database is never rotated by its own run.
    let removed = if name.starts_with(RESTORE_COPY) {
        0
    } else {
        rotate(&dir, cfg.backup_keep, cfg.backup_weekly_keep, now)
    };
    Ok(BackupReport {
        file: target,
        removed,
    })
}

/// Deletes the backups outside the keep rule; the newest three of the server's own `pre-...` copies
/// stay too. A file somebody put there under another name is never deleted.
/// Nothing is deleted unless the newest `engine-*` backup passes a check right now. One from the
/// future takes no place from the others and stays until its day has come.
fn rotate(dir: &Path, daily: usize, weekly: usize, now: u64) -> usize {
    let all = dated_backups(dir);
    let named = |p: &Path, start: &str| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(start))
    };
    let is_engine = |p: &Path| named(p, "engine-");
    let engine: Vec<(u64, PathBuf)> = all
        .iter()
        .filter(|(t, p)| is_engine(p) && !ahead(*t, now))
        .cloned()
        .collect();
    let Some((_, newest)) = engine.first() else {
        return 0;
    };
    if !matches!(engine_db::check_file(newest, false), Ok(true)) {
        tracing::error!(file = %newest.display(), "newest backup fails its check, no backup is deleted");
        return 0;
    }
    let keep = kept(&engine, daily, weekly);
    let mut removed = 0;
    for (t, p) in &engine {
        if !keep.contains(t) && std::fs::remove_file(p).is_ok() {
            removed += 1;
        }
    }
    let copies = all
        .iter()
        .filter(|(t, p)| named(p, "pre-") && !ahead(*t, now));
    for (_, p) in copies.skip(3) {
        if std::fs::remove_file(p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// One backup file for the admin page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupEntry {
    /// The file name without `.db`.
    pub id: String,
    pub time: u64,
    pub bytes: u64,
    /// `auto`, `manual`, `update` or `restore`.
    pub reason: &'static str,
}

pub(crate) fn reason_of(name: &str) -> &'static str {
    if name.starts_with(RESTORE_COPY) {
        "restore"
    } else if name.starts_with("pre-") {
        "update"
    } else if name.ends_with("-manual") {
        "manual"
    } else {
        "auto"
    }
}

/// Every backup, newest first.
pub fn list_backups(cfg: &Config) -> Vec<BackupEntry> {
    dated_backups(&cfg.backup_dir())
        .into_iter()
        .filter_map(|(time, p)| {
            let id = p.file_stem()?.to_str()?.to_owned();
            let bytes = std::fs::metadata(&p).ok()?.len();
            Some(BackupEntry {
                reason: reason_of(&id),
                id,
                time,
                bytes,
            })
        })
        .collect()
}

/// The file of a backup. Only a name from the folder's own listing resolves, so no path from a
/// request is ever joined.
pub fn backup_path(cfg: &Config, id: &str) -> Option<PathBuf> {
    dated_backups(&cfg.backup_dir())
        .into_iter()
        .map(|(_, p)| p)
        .find(|p| p.file_stem().and_then(|n| n.to_str()) == Some(id))
}

/// Why a restore was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreError {
    /// German text for the admin.
    Invalid(String),
    Failed(String),
}

/// Why a file can not be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unusable {
    Damaged,
    NoDatabase,
    Newer,
    NotOpening,
    NoRoom,
    NoRights,
    Failed(String),
}

impl Unusable {
    fn of(e: &std::io::Error) -> Self {
        use std::io::ErrorKind::{PermissionDenied, QuotaExceeded, StorageFull};
        match e.kind() {
            StorageFull | QuotaExceeded => Self::NoRoom,
            PermissionDenied => Self::NoRights,
            _ => Self::Failed(e.to_string()),
        }
    }

    /// For the command line.
    #[must_use]
    pub fn english(&self) -> String {
        match self {
            Self::Damaged => "this backup is damaged",
            Self::NoDatabase => "this file is not a backup of Swiftly Engine",
            Self::Newer => {
                "this backup comes from a newer version of Swiftly Engine; update the server first"
            }
            Self::NotOpening => "this version can not open this backup",
            Self::NoRoom => "there is not enough free space in the config folder",
            Self::NoRights => "no permission to read this file or to write to the config folder",
            Self::Failed(e) => e,
        }
        .to_owned()
    }
}

impl From<Unusable> for RestoreError {
    fn from(u: Unusable) -> Self {
        Self::Invalid(
            match u {
                Unusable::Damaged => {
                    "Diese Sicherung ist beschädigt und lässt sich nicht wiederherstellen."
                }
                Unusable::NoDatabase => "Diese Datei ist keine Sicherung der Swiftly-Datenbank.",
                Unusable::Newer => {
                    "Diese Sicherung stammt aus einer neueren Version von Swiftly. Aktualisiere zuerst den Server."
                }
                Unusable::NotOpening => {
                    "Diese Sicherung lässt sich mit dieser Version nicht öffnen."
                }
                Unusable::NoRoom => {
                    "Zum Wiederherstellen ist zu wenig Speicherplatz frei. Schaffe Platz im Ordner /config."
                }
                Unusable::NoRights => {
                    "Der Server darf diese Datei nicht lesen. Prüfe die Rechte der Datei."
                }
                Unusable::Failed(e) => return Self::Failed(e),
            }
            .to_owned(),
        )
    }
}

/// The staged restore waits here until the next start.
pub(crate) fn pending_path(cfg: &Config) -> PathBuf {
    cfg.config_dir.join("restore-pending.db")
}

/// Copies `src` next to the database as `restore-pending.db.partial`, checks the copy completely and
/// that this version opens it. On an error nothing is left behind.
fn prepare(cfg: &Config, src: &Path) -> Result<PathBuf, Unusable> {
    let tmp = cfg.config_dir.join("restore-pending.db.partial");
    drop_files(&tmp);
    let checked = (|| {
        std::fs::copy(src, &tmp).map_err(|e| Unusable::of(&e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| Unusable::of(&e))?;
        }
        match engine_db::check_file(&tmp, true) {
            Ok(true) => {}
            Ok(false) => return Err(Unusable::Damaged),
            Err(_) => return Err(Unusable::NoDatabase),
        }
        // This version must open it (a backup of a newer version is refused).
        let copy = DbOptions {
            keep_old: false,
            ..DbOptions::default()
        };
        match Store::open(&tmp, copy) {
            Ok(probe) => probe.db().close(),
            Err(e) if e.to_string().to_lowercase().contains("downgrade") => {
                return Err(Unusable::Newer);
            }
            Err(engine_domain::EngineError::DiskFull) => return Err(Unusable::NoRoom),
            // A migration that ran out of room carries SQLite's own words.
            Err(e) if e.to_string().contains("disk is full") => return Err(Unusable::NoRoom),
            Err(_) => return Err(Unusable::NotOpening),
        }
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", tmp.display()));
        }
        Ok(())
    })();
    if let Err(e) = checked {
        drop_files(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

fn drop_files(db: &Path) {
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", db.display()));
    }
}

/// Prepares a restore: checks a copy of the backup, keeps the current database as
/// `pre-restore-<stamp>.db`, and leaves the copy as `restore-pending.db`. Nothing of the live
/// database changes; the swap happens at the next start ([`apply_pending_restore`]). Returns the
/// copy of the current database.
pub fn stage_restore(
    store: &Store,
    cfg: &Config,
    src: &Path,
    now: u64,
) -> Result<BackupEntry, RestoreError> {
    let tmp = prepare(cfg, src)?;
    // The current database stays as a backup, whatever happens next.
    let name = format!("{RESTORE_COPY}{}", stamp(now));
    if let Err(e) = backup_named(store, cfg, &name, now) {
        drop_files(&tmp);
        return Err(RestoreError::Failed(e));
    }
    if let Err(e) = put_in_place(&tmp, &pending_path(cfg)) {
        drop_files(&tmp);
        return Err(RestoreError::Failed(e.to_string()));
    }
    list_backups(cfg)
        .into_iter()
        .find(|b| b.id == name)
        .ok_or_else(|| RestoreError::Failed("the safety copy is missing".into()))
}

/// The same for the command line, where no server needs to run and there may be no database yet
/// (or a broken one). The database of now is not copied: the start that swaps the files keeps it
/// ([`engine_update::kept`]).
pub fn stage_restore_offline(cfg: &Config, src: &Path) -> Result<(), Unusable> {
    let tmp = prepare(cfg, src)?;
    put_in_place(&tmp, &pending_path(cfg)).map_err(|e| {
        drop_files(&tmp);
        Unusable::of(&e)
    })
}

/// Swaps in a staged restore at start. The staged file is checked once more; with any doubt the
/// current database stays in place and a note says so. The replaced database is kept
/// ([`engine_update::kept`]). `true` = the backup an administrator chose is in place.
///
/// # Errors
/// The launcher staged the copy from before an update and it can not be applied: this version must
/// not touch the database of the failed one. The staged file stays, the launcher looks after it.
fn apply_pending_restore(cfg: &Config, notes: &mut Vec<Problem>) -> Result<bool, String> {
    let pending = pending_path(cfg);
    if std::fs::symlink_metadata(&pending).is_err() {
        // A power cut after the last restore, before the oldest copies were gone.
        kept::tidy(&cfg.config_dir);
        return Ok(false);
    }
    let rollback = cfg.rolled_back.is_some();
    let fail = |notes: &mut Vec<Problem>, why: &str| {
        if rollback {
            return Err(format!(
                "the database from before the update can not be put back: {why}"
            ));
        }
        tracing::error!(error = %why, "staged restore not applied");
        notes.push(problem(
            "restore_failed",
            Severity::Warning,
            "Das Wiederherstellen aus der Sicherung hat nicht geklappt. Die bisherige Datenbank wird weiter benutzt.",
            "Versuche es auf der Seite Sicherungen noch einmal oder wähle eine andere Sicherung.",
        ));
        Ok(false)
    };
    let regular = std::fs::symlink_metadata(&pending).is_ok_and(|m| m.file_type().is_file());
    if !regular || !matches!(check_copy(&pending), Ok(true)) {
        if !rollback {
            let _ = std::fs::remove_file(&pending);
        }
        return fail(notes, "the staged file is not a good database");
    }
    let db = cfg.db_path();
    let mut before = cfg.config_dir.join(if cfg.database_unused {
        kept::FAILED
    } else {
        kept::LAST
    });
    if db.exists() {
        let moved = kept::make_place(&cfg.config_dir, cfg.database_unused).and_then(|place| {
            before = place;
            std::fs::rename(&db, &before)
        });
        if let Err(e) = moved {
            if !rollback {
                let _ = std::fs::remove_file(&pending);
            }
            return fail(notes, &e.to_string());
        }
    }
    // Also when the database is gone already (a power cut in the middle of the last try): the old
    // journal next to the restored file would be replayed into it.
    for ext in ["-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", db.display()));
        if side.exists()
            && std::fs::rename(&side, format!("{}{ext}", before.display())).is_err()
            && let Err(e) = std::fs::remove_file(&side)
        {
            let _ = std::fs::rename(&before, &db);
            return fail(notes, &e.to_string());
        }
    }
    if let Err(e) = std::fs::rename(&pending, &db) {
        // Put the old file back.
        let _ = std::fs::rename(&before, &db);
        return fail(notes, &e.to_string());
    }
    kept::tidy(&cfg.config_dir);
    // The launcher went back from an update; `open_with_restore` says so.
    if cfg.rolled_back.as_deref().is_some_and(|v| !v.is_empty()) {
        return Ok(false);
    }
    tracing::warn!("the database was restored from a backup chosen by an administrator");
    notes.push(problem(
        "database_restored_by_admin",
        Severity::Info,
        "Die Datenbank wurde aus einer Sicherung wiederhergestellt.",
        if cfg.gone_back {
            "Die vorherige Datenbank liegt im Ordner /config als engine.db.before-restore."
        } else {
            "Die vorherige Datenbank liegt unter Sicherungen als \"Vor dem Wiederherstellen\". Auf einem neuen Server fehlen noch eigene Poster, geladene Untertitel und engine.toml: Sie sind in keiner Sicherung, kopiere sie aus dem alten Ordner /config. Profilbilder fehlen nur, wenn die Sicherung aus einer älteren Version stammt, die sie noch nicht mitgesichert hat."
        },
    ));
    Ok(true)
}

/// Unix time of the newest backup, if any; one from the future does not count.
pub fn newest_backup_time(cfg: &Config, now: u64) -> Option<u64> {
    dated_backups(&cfg.backup_dir())
        .into_iter()
        .map(|(t, _)| t)
        .find(|t| !ahead(*t, now))
}

/// Number of `engine-*.db` backups.
pub fn backup_count(cfg: &Config) -> usize {
    dated_backups(&cfg.backup_dir())
        .iter()
        .filter(|(_, p)| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("engine-"))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_is_utc() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_700_000_000), "20231114-221320");
    }

    #[test]
    fn stamp_round_trips() {
        for t in [0, 951_782_400, 1_700_000_000, 1_835_000_123] {
            assert_eq!(parse_stamp(&stamp(t)), Some(t));
        }
        assert_eq!(parse_stamp("2023111-221320"), None);
        assert_eq!(parse_stamp("20231314-221320"), None);
    }

    #[test]
    fn keep_rule_is_seven_days_plus_four_weeks() {
        let day = 86_400u64;
        let times: Vec<u64> = (0..100).map(|d| 1_000_000_000 + d * day + 3600).collect();
        let keep = select_keep(&times, 7, 4);
        assert_eq!(keep.len(), 11);
        assert!(keep.contains(times.last().unwrap()), "newest is kept");
        // Two on one day: only the newer counts as that day's backup.
        let two = [100 * day + 10, 100 * day + 20];
        assert_eq!(select_keep(&two, 7, 4).len(), 1);
        assert_eq!(select_keep(&[], 7, 4).len(), 0);
    }

    #[test]
    fn backups_made_by_hand_outlive_the_others_of_their_day() {
        let day = 1_700_006_400u64;
        let file = |t: u64, tail: &str| (t, PathBuf::from(format!("engine-{}{tail}.db", stamp(t))));
        // By hand in the morning and at noon, the nightly one after them.
        let files = [
            file(day + 80_000, ""),
            file(day + 40_000, "-manual"),
            file(day + 20_000, "-manual"),
            file(day + 10_000, ""),
        ];
        let keep = kept(&files, 7, 4);
        for t in [80_000, 40_000, 20_000] {
            assert!(keep.contains(&(day + t)), "{t}");
        }
        assert!(!keep.contains(&(day + 10_000)));
        // Made by hand after a mistake: the backup of the night before it stays.
        let files = [file(day + 40_000, "-manual"), file(day + 10_000, "")];
        assert_eq!(kept(&files, 7, 4).len(), 2);
        // Only the newest three: they do not pile up.
        let many: Vec<_> = (0..6).rev().map(|n| file(day + n, "-manual")).collect();
        assert_eq!(kept(&many, 7, 4).len(), 3);
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod red_tests {
    use super::*;

    /// A power cut after the old database was moved away, before its journal followed: the journal
    /// must not be replayed into the restored database.
    #[test]
    fn a_start_after_a_cut_restore_takes_the_surplus_copies_away() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            config_dir: d.path().into(),
            ..Config::default()
        };
        let day = std::time::Duration::from_secs(86_400);
        for (n, name) in [
            ".20261220-000000",
            ".20261221-000000",
            ".20261222-000000",
            "",
        ]
        .iter()
        .enumerate()
        {
            let f = std::fs::File::create(d.path().join(format!("{}{name}", kept::LAST))).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + day * (20_000 + n as u32))
                .unwrap();
        }
        assert!(!apply_pending_restore(&cfg, &mut Vec::new()).unwrap());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), kept::KEEP);
        assert!(d.path().join(kept::LAST).exists());
    }

    #[test]
    fn a_restore_cut_in_the_middle_never_mixes_in_the_old_journal() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            config_dir: d.path().join("config"),
            ..Config::default()
        };
        std::fs::create_dir_all(cfg.backup_dir()).unwrap();
        // Closed for sure: a dropped store may still write its journal back when that is deleted.
        Store::open(&pending_path(&cfg), DbOptions::default())
            .unwrap()
            .db()
            .close();
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", pending_path(&cfg).display()));
        }
        let wal = PathBuf::from(format!("{}-wal", cfg.db_path().display()));
        std::fs::write(&wal, b"journal of the old database").unwrap();
        let mut notes = Vec::new();
        apply_pending_restore(&cfg, &mut notes).unwrap();
        assert!(cfg.db_path().is_file() && !pending_path(&cfg).exists());
        assert!(!wal.exists(), "the old journal is out of the way");
        assert!(matches!(
            engine_db::check_file(&cfg.db_path(), true),
            Ok(true)
        ));
    }

    fn with_a_backup(d: &Path) -> Config {
        let cfg = Config {
            config_dir: d.join("config"),
            ..Config::default()
        };
        std::fs::create_dir_all(cfg.backup_dir()).unwrap();
        let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
        engine_domain::SettingRepo::set(&store, "marker", serde_json::json!("mine"), 1).unwrap();
        backup_once(&store, &cfg, 1_700_000_000).unwrap();
        store.db().close();
        remove_db_files(&cfg);
        cfg
    }

    fn marker(store: &Store) -> Option<serde_json::Value> {
        engine_domain::SettingRepo::get(store, "marker").unwrap()
    }

    /// The damaged file was moved away and the power went before the backup took its place: the next
    /// start must go on, not begin with an empty server.
    #[test]
    fn a_repair_cut_in_the_middle_goes_on_at_the_next_start() {
        let d = tempfile::tempdir().unwrap();
        let cfg = with_a_backup(d.path());
        std::fs::write(restoring_path(&cfg), b"half a copy").unwrap();
        let mut notes = Vec::new();
        let store = open_with_restore(&cfg, &mut notes).unwrap();
        assert_eq!(marker(&store), Some(serde_json::json!("mine")));
        assert!(notes.iter().any(|p| p.id == "database_restored"));
        assert!(!restoring_path(&cfg).exists());
    }

    /// A good backup that can not be copied (here: something is in the way) is no reason for an
    /// empty server.
    #[test]
    fn a_backup_that_can_not_be_copied_now_never_ends_in_an_empty_server() {
        let d = tempfile::tempdir().unwrap();
        let cfg = with_a_backup(d.path());
        std::fs::write(cfg.db_path(), vec![0xABu8; 8192]).unwrap();
        let in_the_way = cfg.config_dir.join("restore-pending.db.partial");
        std::fs::create_dir(&in_the_way).unwrap();
        let mut notes = Vec::new();
        let err = open_with_restore(&cfg, &mut notes)
            .err()
            .expect("must abort");
        assert!(err.contains("can not be put back right now"), "{err}");
        assert_eq!(std::fs::read(cfg.db_path()).unwrap(), vec![0xABu8; 8192]);
        assert!(notes.is_empty(), "{notes:?}");
        std::fs::remove_dir(&in_the_way).unwrap();
        let store = open_with_restore(&cfg, &mut notes).unwrap();
        assert_eq!(marker(&store), Some(serde_json::json!("mine")));
    }

    /// A backup from hours in which the clock ran years ahead is not the newest one: the repair must
    /// not throw away everything that came after it.
    #[test]
    fn a_backup_from_the_future_is_not_the_one_to_go_back_to() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            config_dir: d.path().join("config"),
            ..Config::default()
        };
        std::fs::create_dir_all(cfg.backup_dir()).unwrap();
        let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
        let now = now_secs();
        for (word, at) in [("wrong clock", now + 3650 * 86_400), ("today", now)] {
            engine_domain::SettingRepo::set(&store, "marker", serde_json::json!(word), 1).unwrap();
            backup_once(&store, &cfg, at).unwrap();
        }
        store.db().close();
        remove_db_files(&cfg);
        std::fs::write(cfg.db_path(), vec![0xABu8; 8192]).unwrap();
        let store = open_with_restore(&cfg, &mut Vec::new()).unwrap();
        assert_eq!(marker(&store), Some(serde_json::json!("today")));
    }

    /// A server with backups of these ages in days (negative: in the future), whose database broke
    /// after it was last written at `written`.
    fn broken_after(d: &Path, ages: &[(&str, i64)], written: i64) -> Config {
        let cfg = Config {
            config_dir: d.join("config"),
            ..Config::default()
        };
        std::fs::create_dir_all(cfg.backup_dir()).unwrap();
        let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
        let at = |age: i64| now_secs().checked_add_signed(-age * 86_400).unwrap();
        for (word, age) in ages {
            engine_domain::SettingRepo::set(&store, "marker", serde_json::json!(word), 1).unwrap();
            backup_once(&store, &cfg, at(*age)).unwrap();
        }
        store.db().close();
        remove_db_files(&cfg);
        std::fs::write(cfg.db_path(), vec![0xABu8; 8192]).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(cfg.db_path());
        let last = std::time::Duration::from_secs(at(written));
        f.unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + last)
            .unwrap();
        cfg
    }

    /// The clock is a month behind at this start: the backups of that month are real, and the damaged
    /// database shows that they are.
    #[test]
    fn a_clock_that_is_behind_does_not_bring_an_old_backup_back() {
        let d = tempfile::tempdir().unwrap();
        let cfg = broken_after(d.path(), &[("old", 10), ("newest", -30)], -30);
        let mut notes = Vec::new();
        let store = open_with_restore(&cfg, &mut notes).unwrap();
        assert_eq!(marker(&store), Some(serde_json::json!("newest")));
        assert!(notes.iter().any(|p| p.id == "backup_dates_doubtful"));
    }

    /// Which one is the newest can not be told for sure when a date lies in the future: whatever is
    /// taken, the admin hears of the others.
    #[test]
    fn a_repair_with_doubtful_dates_names_the_other_backups() {
        for (written, taken) in [(0, "today"), (-3650, "wrong clock")] {
            let d = tempfile::tempdir().unwrap();
            let cfg = broken_after(d.path(), &[("wrong clock", -3650), ("today", 0)], written);
            let mut notes = Vec::new();
            let store = open_with_restore(&cfg, &mut notes).unwrap();
            assert_eq!(marker(&store), Some(serde_json::json!(taken)));
            let note = notes.iter().find(|p| p.id == "backup_dates_doubtful");
            let future = stamp(now_secs() + 3650 * 86_400);
            assert!(note.unwrap().message.contains(&future[..8]), "{notes:?}");
        }
        let d = tempfile::tempdir().unwrap();
        let cfg = broken_after(d.path(), &[("old", 10), ("today", 0)], 0);
        let mut notes = Vec::new();
        open_with_restore(&cfg, &mut notes).unwrap();
        assert!(notes.iter().all(|p| p.id != "backup_dates_doubtful"));
    }

    /// The README names `before-update.db` for a backup made by hand: the rotation leaves it alone.
    #[test]
    fn the_rotation_deletes_only_what_the_server_named_itself() {
        let d = tempfile::tempdir().unwrap();
        let cfg = with_a_backup(d.path());
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for (n, name) in ["before-update", "pre-1", "pre-2", "pre-3", "pre-4"]
            .iter()
            .enumerate()
        {
            let f = std::fs::File::create(cfg.backup_dir().join(format!("{name}.db"))).unwrap();
            f.set_modified(old + std::time::Duration::from_secs(n as u64))
                .unwrap();
        }
        assert_eq!(rotate(&cfg.backup_dir(), 7, 4, 1_700_000_000), 1);
        let has = |n: &str| cfg.backup_dir().join(n).exists();
        assert!(has("before-update.db") && has("pre-2.db") && !has("pre-1.db"));
    }

    /// Copies from hours in which the clock ran ahead take no place from the real ones, and none is
    /// deleted for them.
    #[test]
    fn update_copies_from_the_future_do_not_push_the_real_ones_out() {
        let d = tempfile::tempdir().unwrap();
        let cfg = with_a_backup(d.path());
        let now = 1_800_000_000;
        let put = |name: &str, at: u64| {
            let f = std::fs::File::create(cfg.backup_dir().join(name)).unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(at))
                .unwrap();
        };
        for n in 0..3 {
            put(&format!("pre-f{n}.db"), now + (3650 + n) * 86_400);
            put(&format!("pre-{n}.db"), now - n * 86_400);
        }
        assert_eq!(rotate(&cfg.backup_dir(), 7, 4, now), 0);
        put("pre-old.db", now - 9 * 86_400);
        assert_eq!(rotate(&cfg.backup_dir(), 7, 4, now), 1);
        assert!(!cfg.backup_dir().join("pre-old.db").exists());
    }

    /// Trying out a backup of an older version must not replace the copy kept for the last update.
    #[test]
    fn a_staged_restore_leaves_the_copy_of_the_last_update_alone() {
        let d = tempfile::tempdir().unwrap();
        let cfg = with_a_backup(d.path());
        let (_, src) = dated_backups(&cfg.backup_dir()).remove(0);
        rusqlite::Connection::open(&src)
            .unwrap()
            .execute_batch("PRAGMA user_version = 53;")
            .unwrap();
        let kept = cfg
            .backup_dir()
            .join(format!("pre-{}.db", engine_db::schema_version()));
        std::fs::write(&kept, b"the state before the update").unwrap();
        stage_restore_offline(&cfg, &src).unwrap();
        assert_eq!(
            std::fs::read(&kept).unwrap(),
            b"the state before the update"
        );
    }

    /// The copy of a beta is not an older try of the release with the same number.
    #[test]
    fn a_new_try_leaves_the_copies_of_other_versions_alone() {
        let d = tempfile::tempdir().unwrap();
        let has = |n: &str| d.path().join(n).exists();
        let (own, beta, cut) = (
            "pre-update-0.2.0-20261222-010203.db",
            "pre-update-0.2.0-beta.1-20261222-010203.db",
            "pre-update-0.3.0-20261222-010203.db.partial",
        );
        for n in [own, beta, cut] {
            std::fs::write(d.path().join(n), b"x").unwrap();
        }
        drop_older_tries(d.path(), "pre-update-0.2.0-");
        assert!(!has(own) && !has(cut));
        assert!(has(beta));
    }

    /// A backup that is a symlink is never followed (it could point anywhere).
    #[test]
    fn symlinked_backup_is_not_restored() {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            config_dir: d.path().join("config"),
            ..Config::default()
        };
        std::fs::create_dir_all(cfg.backup_dir()).unwrap();
        // A valid database elsewhere, linked into the backup folder.
        let other = d.path().join("elsewhere.db");
        drop(Store::open(&other, DbOptions::default()).unwrap());
        std::os::unix::fs::symlink(&other, cfg.backup_dir().join("engine-20260101-000000.db"))
            .unwrap();
        std::fs::write(
            cfg.db_path(),
            b"this is not a database at all, just junk bytes",
        )
        .unwrap();
        let mut notes = Vec::new();
        let store = open_with_restore(&cfg, &mut notes);
        assert!(store.is_ok());
        assert!(
            notes.iter().all(|p| p.id != "database_restored"),
            "{notes:?}"
        );
        assert!(notes.iter().any(|p| p.id == "database_reset"), "{notes:?}");
    }
}
