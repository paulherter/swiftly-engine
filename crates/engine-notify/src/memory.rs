use std::collections::HashMap;
use std::sync::Mutex;

use engine_domain::{EngineError, Id, NotifyRepo, NotifyTarget, Result};

/// A `NotifyRepo` in memory.
#[derive(Default)]
pub struct MemoryRepo {
    rows: Mutex<Vec<NotifyTarget>>,
    results: Mutex<HashMap<Id, usize>>,
}

impl MemoryRepo {
    fn rows(&self) -> std::sync::MutexGuard<'_, Vec<NotifyTarget>> {
        self.rows.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How many delivery results were recorded for a target.
    pub fn results(&self, id: Id) -> usize {
        let r = self.results.lock().unwrap_or_else(|p| p.into_inner());
        r.get(&id).copied().unwrap_or(0)
    }
}

impl NotifyRepo for MemoryRepo {
    fn list(&self) -> Result<Vec<NotifyTarget>> {
        let mut v = self.rows().clone();
        v.sort_by_key(|t| t.created_at);
        Ok(v)
    }
    fn get(&self, id: Id) -> Result<Option<NotifyTarget>> {
        Ok(self.rows().iter().find(|t| t.id == id).cloned())
    }
    fn insert(&self, t: &NotifyTarget) -> Result<()> {
        self.rows().push(t.clone());
        Ok(())
    }
    fn update(&self, t: &NotifyTarget) -> Result<()> {
        let mut rows = self.rows();
        let row = rows
            .iter_mut()
            .find(|r| r.id == t.id)
            .ok_or(EngineError::NotFound)?;
        let (at, ok, msg) = (row.last_at, row.last_ok, row.last_message.clone());
        *row = t.clone();
        row.last_at = at;
        row.last_ok = ok;
        row.last_message = msg;
        Ok(())
    }
    fn delete(&self, id: Id) -> Result<()> {
        let mut rows = self.rows();
        let n = rows.len();
        rows.retain(|t| t.id != id);
        if rows.len() == n {
            return Err(EngineError::NotFound);
        }
        Ok(())
    }
    fn record_result(&self, id: Id, at: i64, ok: bool, message: &str) -> Result<()> {
        *self
            .results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(id)
            .or_insert(0) += 1;
        if let Some(r) = self.rows().iter_mut().find(|t| t.id == id) {
            r.last_at = Some(at);
            r.last_ok = Some(ok);
            r.last_message = Some(message.to_owned());
        }
        Ok(())
    }
}
