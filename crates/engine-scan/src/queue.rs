//! Libraries somebody waits for (the wizard, an import) while another scan runs. A first scan of a
//! large collection probes for hours; it stops between two files, reads them and goes on.

use std::collections::HashMap;
use std::sync::MutexGuard;
use std::sync::atomic::Ordering;

use engine_domain::{Id, Result};

use crate::{ScanReport, Scanner, pipeline};

#[derive(Default)]
pub(crate) struct Queue {
    next: u64,
    waiting: Vec<(u64, Id)>,
    done: HashMap<u64, Result<ScanReport>>,
    /// Libraries being read right now, the innermost last.
    running: Vec<Id>,
}

/// Marks a library as being read for as long as it lives.
pub(crate) struct Running<'a>(&'a Scanner, Id);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut q = self.0.queue();
        if let Some(i) = q.running.iter().rposition(|l| *l == self.1) {
            q.running.remove(i);
        }
    }
}

impl Scanner {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn ask(&self, id: Id) -> u64 {
        let mut q = self.queue();
        q.next += 1;
        let ticket = q.next;
        q.waiting.push((ticket, id));
        ticket
    }

    /// The report when another scan has done it; else the ticket is the caller's to serve.
    pub(crate) fn collect(&self, ticket: u64) -> Option<Result<ScanReport>> {
        let mut q = self.queue();
        q.waiting.retain(|(t, _)| *t != ticket);
        q.done.remove(&ticket)
    }

    pub(crate) fn running(&self, id: Id) -> Running<'_> {
        self.queue().running.push(id);
        Running(self, id)
    }

    /// The next library somebody waits for. One that is being read is not read inside itself.
    pub(crate) fn asked(&self) -> Option<Id> {
        if self.cancel.load(Ordering::SeqCst) {
            return None;
        }
        let q = self.queue();
        let mut ids = q.waiting.iter().map(|(_, id)| *id);
        ids.find(|id| !q.running.contains(id))
    }

    /// Reads the libraries somebody waits for. Only for the holder of `run_lock`.
    pub(crate) fn serve_asked(&self) {
        while let Some(id) = self.asked() {
            // Whoever asks from now on may have changed something since: that is a new turn.
            let tickets: Vec<u64> = {
                let q = self.queue();
                let mine = q.waiting.iter().filter(|(_, l)| *l == id);
                mine.map(|(t, _)| *t).collect()
            };
            let r = pipeline::run_full(self, id);
            if self.cancel.load(Ordering::SeqCst) {
                return;
            }
            let mut q = self.queue();
            for t in tickets {
                // Gone when its caller stopped waiting.
                if let Some(i) = q.waiting.iter().position(|(w, _)| *w == t) {
                    q.waiting.remove(i);
                    q.done.insert(t, r.clone());
                }
            }
        }
    }
}
