use std::sync::Mutex;

use engine_domain::{
    Id, Result, SCROBBLE_WAIT_MAX_MS, ScrobbleAccount, ScrobbleJob, ScrobbleRepo, ScrobbleService,
    still_waits,
};

/// A `ScrobbleRepo` in memory.
#[derive(Default)]
pub struct MemoryRepo {
    accounts: Mutex<Vec<ScrobbleAccount>>,
    jobs: Mutex<Vec<ScrobbleJob>>,
}

impl MemoryRepo {
    fn a(&self) -> std::sync::MutexGuard<'_, Vec<ScrobbleAccount>> {
        self.accounts.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn j(&self) -> std::sync::MutexGuard<'_, Vec<ScrobbleJob>> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every queued job (tests).
    pub fn jobs(&self) -> Vec<ScrobbleJob> {
        self.j().clone()
    }

    /// The stored account (tests look at the sealed bytes).
    pub fn raw_account(&self, user: Id, service: ScrobbleService) -> Option<ScrobbleAccount> {
        self.a()
            .iter()
            .find(|a| a.user_id == user && a.service == service)
            .cloned()
    }
}

impl ScrobbleRepo for MemoryRepo {
    fn scrobble_accounts(&self, user: Id) -> Result<Vec<ScrobbleAccount>> {
        Ok(self
            .a()
            .iter()
            .filter(|a| a.user_id == user)
            .cloned()
            .collect())
    }
    fn scrobble_account(
        &self,
        user: Id,
        service: ScrobbleService,
    ) -> Result<Option<ScrobbleAccount>> {
        Ok(self.raw_account(user, service))
    }
    fn scrobble_put_account(&self, a: &ScrobbleAccount) -> Result<()> {
        let mut all = self.a();
        all.retain(|x| !(x.user_id == a.user_id && x.service == a.service));
        all.push(a.clone());
        Ok(())
    }
    fn scrobble_set_state(
        &self,
        user: Id,
        service: ScrobbleService,
        enabled: bool,
        ok_at: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        if let Some(a) = self
            .a()
            .iter_mut()
            .find(|a| a.user_id == user && a.service == service)
        {
            a.enabled = enabled;
            a.last_ok_at = ok_at.or(a.last_ok_at);
            a.last_error = error.map(str::to_owned);
        }
        Ok(())
    }
    fn scrobble_delete_account(&self, user: Id, service: ScrobbleService) -> Result<()> {
        self.a()
            .retain(|a| !(a.user_id == user && a.service == service));
        self.j()
            .retain(|j| !(j.user_id == user && j.service == service));
        Ok(())
    }
    fn queue_push(&self, job: &ScrobbleJob) -> Result<()> {
        self.j().push(job.clone());
        Ok(())
    }
    fn queue_due(&self, now: i64, limit: u32) -> Result<Vec<ScrobbleJob>> {
        let mut v: Vec<_> = self
            .j()
            .iter()
            .filter(|j| !still_waits(j.next_at, now, SCROBBLE_WAIT_MAX_MS))
            .cloned()
            .collect();
        v.sort_by_key(|j| j.created_at);
        v.truncate(limit as usize);
        Ok(v)
    }
    fn queue_next_at(&self) -> Result<Option<i64>> {
        Ok(self.j().iter().map(|j| j.next_at).min())
    }
    fn queue_retry(&self, id: Id, attempts: u32, next_at: i64, error: &str) -> Result<()> {
        if let Some(j) = self.j().iter_mut().find(|j| j.id == id) {
            j.attempts = attempts;
            j.next_at = next_at;
            j.last_error = Some(error.to_owned());
        }
        Ok(())
    }
    fn queue_done(&self, id: Id) -> Result<()> {
        self.j().retain(|j| j.id != id);
        Ok(())
    }
    fn queue_pending(&self, user: Id, service: ScrobbleService) -> Result<u32> {
        let n = self
            .j()
            .iter()
            .filter(|j| j.user_id == user && j.service == service)
            .count();
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }
}
