//! The backup folder behind the "Sicherungen" page: list, make one now, download, restore.

use std::sync::Arc;

use engine_api_swiftly::{BackupError, BackupHost, BackupInfo, RestoreInfo, SecondPlace};
use engine_db::Store;

use crate::clock::Clock;
use crate::config::Config;
use crate::dbsafe::{self, BackupEntry, RestoreError};
use crate::ops::Maintenance;
use crate::recovery::{self, CodeError};
use crate::requests::stored_master_key;
use crate::second::There;
use crate::tasks::TaskBoard;

pub struct Backups {
    pub store: Store,
    pub cfg: Config,
    pub clock: Arc<dyn Clock>,
    pub tasks: TaskBoard,
    pub maintenance: Arc<Maintenance>,
    /// Ends the process so the container starts it again (a staged restore is swapped in at start).
    pub restart: Arc<dyn Fn() + Send + Sync>,
}

fn info(b: BackupEntry) -> BackupInfo {
    BackupInfo {
        id: b.id,
        created_ms: i64::try_from(b.time.saturating_mul(1000)).unwrap_or(i64::MAX),
        bytes: b.bytes,
        reason: b.reason,
    }
}

fn info_there(c: &There) -> BackupInfo {
    let id = c.id();
    info(BackupEntry {
        reason: dbsafe::reason_of(&id),
        id,
        time: c.time,
        bytes: c.bytes,
    })
}

impl Backups {
    /// The file of a backup, from the listing of one of the two folders.
    fn find(&self, id: &str) -> Option<std::path::PathBuf> {
        dbsafe::backup_path(&self.cfg, id).or_else(|| {
            let seen = self.maintenance.second().look();
            seen.copies
                .into_iter()
                .find(|c| c.id() == id)
                .map(|c| c.path)
        })
    }

    /// Ends the process a moment later, so that the answer to the request goes out first.
    fn restart_soon(&self) {
        let restart = Arc::clone(&self.restart);
        let _ = std::thread::Builder::new()
            .name("restore-restart".into())
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                restart();
            });
    }
}

impl BackupHost for Backups {
    fn list(&self) -> Vec<BackupInfo> {
        dbsafe::list_backups(&self.cfg)
            .into_iter()
            .map(info)
            .collect()
    }

    fn second(&self) -> Option<SecondPlace> {
        let second = self.maintenance.second();
        let seen = second.look();
        Some(SecondPlace {
            folder: second.dir().display().to_string(),
            state: seen.state.as_str(),
            newest_ms: seen.copies.first().map(|c| info_there(c).created_ms),
            only_there: second.only_there(&seen).iter().map(info_there).collect(),
        })
    }

    fn recovery_code(&self) -> Option<String> {
        stored_master_key(&self.cfg.config_dir).map(|k| recovery::code_of(&k))
    }

    fn unreadable(&self) -> Vec<String> {
        recovery::unreadable(
            &self.store,
            stored_master_key(&self.cfg.config_dir)
                .as_ref()
                .map(|k| k.as_slice()),
            self.cfg.music,
        )
    }

    fn enter_code(&self, code: &str) -> Result<bool, BackupError> {
        let stamp = dbsafe::stamp(self.clock.now_secs());
        let new = recovery::enter(&self.cfg.config_dir, &self.store, code, &stamp).map_err(
            |e| match e {
                CodeError::Mistyped => BackupError::Invalid(
                    "Das ist kein Wiederherstellungscode. Prüfe, ob du dich vertippt hast.".into(),
                ),
                CodeError::OtherServer => {
                    BackupError::Invalid("Dieser Code gehört zu einem anderen Server.".into())
                }
                CodeError::Failed(why) => BackupError::Failed(why),
            },
        )?;
        if new {
            tracing::warn!("a recovery code was entered, the server restarts");
            self.restart_soon();
        }
        Ok(new)
    }

    fn schedule(&self) -> (u64, usize, usize) {
        (
            self.cfg.backup_every_hours.max(1),
            self.cfg.backup_keep,
            self.cfg.backup_weekly_keep,
        )
    }

    fn create(&self) -> Result<BackupInfo, BackupError> {
        let guard = self.tasks.begin("backup").ok_or(BackupError::Busy)?;
        self.maintenance.manual_backup(guard);
        // The run that just ended recorded its own result; the file tells whether it worked.
        let run = self.tasks.last_run("backup");
        if let Some(r) = run.filter(|r| !r.ok) {
            let why = r.error.unwrap_or_else(|| "backup failed".into());
            return Err(BackupError::Failed(why));
        }
        dbsafe::list_backups(&self.cfg)
            .into_iter()
            .find(|b| b.reason == "manual")
            .map(info)
            .ok_or_else(|| BackupError::Failed("the new backup is missing".into()))
    }

    fn file(&self, id: &str) -> Option<std::path::PathBuf> {
        self.find(id)
    }

    fn restore(&self, id: &str) -> Result<RestoreInfo, BackupError> {
        let src = self.find(id).ok_or(BackupError::NotFound)?;
        let safety = dbsafe::stage_restore(&self.store, &self.cfg, &src, self.clock.now_secs())
            .map_err(|e| match e {
                RestoreError::Invalid(why) => BackupError::Invalid(why),
                RestoreError::Failed(why) => BackupError::Failed(why),
            })?;
        tracing::warn!(backup = id, "restore staged, the server restarts");
        self.restart_soon();
        Ok(RestoreInfo {
            safety_copy: info(safety),
        })
    }
}

/// Production restart: SIGTERM to the own process, which shuts down cleanly (database checkpointed
/// and closed) and exits; Docker's restart policy then starts it again.
#[must_use]
pub fn terminate_self() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {
        #[cfg(unix)]
        let _ =
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::TERM);
    })
}
