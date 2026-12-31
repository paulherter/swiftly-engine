//! The percent of a running download, as fresh as Radarr or Sonarr give it while somebody looks. The full round
//! (`poll_queue`) judges the download as well and stays as rare as it is; this one only reads the queue.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use engine_domain::requests::{Request, RequestKind, RequestState};
use engine_domain::{EngineError, Id, Result};

use super::Requests;
use super::file_delete::title_id;
use crate::arr::{ArrApi, QueueItem};

/// A page without a socket asks at least this often while a request is under way, so it counts as looking for so long.
const LOOK_COUNTS_MS: i64 = 20_000;
/// Between the end of a download and its film in the library lie the import and a scan. The queue no longer names the
/// download then; for this long it is not taken for one that is searched again.
const IMPORT_MS: i64 = 600_000;

/// Somebody looks at requests as long as this lives (`Requests::watch`).
pub struct Watching(Arc<AtomicUsize>);

impl Drop for Watching {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Requests {
    /// A download that left the queue without a failure: did the service import it? Asked once, then the 100 percent
    /// stand for it until the library has the title, for [`IMPORT_MS`] at most.
    pub(super) async fn came_in(&self, r: &Request, api: &dyn ArrApi) -> bool {
        if r.state != RequestState::Processing {
            return false;
        }
        match r.progress {
            None => false,
            Some(100) => self.now() - r.updated_at < IMPORT_MS,
            Some(_) => {
                let (Some(number), Some(title)) = (r.arr_id, title_id(r)) else {
                    return false;
                };
                // A film answers as season 0.
                api.files(number, title).await.is_ok_and(|have| {
                    have.iter().any(|n| {
                        r.kind == RequestKind::Movie || r.seasons.iter().any(|s| s.season == *n)
                    })
                })
            }
        }
    }

    /// A socket that wants to hear of requests is open.
    pub fn watch(&self) -> Watching {
        self.watching.fetch_add(1, Ordering::Relaxed);
        Watching(Arc::clone(&self.watching))
    }

    /// Somebody read requests over HTTP: a page behind a proxy without sockets looks again and again.
    pub fn looked(&self) {
        let now = self.now();
        self.rt().looked_at = Some(now);
    }

    /// Does anybody look right now?
    pub fn watched(&self) -> bool {
        let now = self.now();
        self.watching.load(Ordering::Relaxed) > 0
            || self
                .rt()
                .looked_at
                .is_some_and(|at| (0..LOOK_COUNTS_MS).contains(&(now - at)))
    }

    /// The library item a fulfilled request led to. Whether a person may open it is not decided here.
    pub fn library_item(&self, r: &Request) -> Option<Id> {
        let here = matches!(
            r.state,
            RequestState::Available | RequestState::PartiallyAvailable
        );
        let tmdb = r.tmdb_id.filter(|_| here)?;
        self.c.avail.library_item(r.kind, tmdb).ok().flatten()
    }

    /// Every library item with this TMDB id. Whether a person may open one is not decided here.
    pub fn library_items(&self, kind: RequestKind, tmdb_id: i64) -> Vec<Id> {
        let found = self.c.avail.library_items(kind, tmdb_id);
        found.unwrap_or_default()
    }

    /// Did the last look at the queues see a download that is not complete yet? Asks neither the database nor a service.
    pub fn loading(&self) -> bool {
        self.rt().downloads.values().any(|q| q.progress < 100)
    }

    /// Reads the queues of the services something loads from and stores the percent, nothing else. True when a download
    /// left its queue: what that means the full round finds out.
    pub async fn poll_progress(&self) -> Result<bool> {
        let open = self.blocking(|s| s.c.repo.open()).await?;
        let known: Vec<Id> = {
            let mut rt = self.rt();
            // What is here or gone meanwhile loads no more.
            rt.downloads
                .retain(|id, _| open.iter().any(|r| r.id == *id));
            rt.downloads.keys().copied().collect()
        };
        let mut by_svc: BTreeMap<Id, Vec<Request>> = BTreeMap::new();
        for r in open {
            if let Some(sid) = r.arr_service_id
                && r.arr_id.is_some()
                && known.contains(&r.id)
            {
                by_svc.entry(sid).or_default().push(r);
            }
        }
        let mut left = false;
        for (sid, reqs) in by_svc {
            if self.blocked(sid) {
                continue;
            }
            let Ok(svc) = self.c.arr.get(sid) else {
                continue;
            };
            let Ok(key) = self.key_of(&svc) else { continue };
            let Ok(api) = self.client(&svc, &key) else {
                continue;
            };
            let queue = match api.queue().await {
                Ok(q) => q,
                Err(e) => {
                    self.note_fail(sid, &e);
                    continue;
                }
            };
            self.note_ok(sid);
            for r in reqs {
                let Some(q) = download_in(&queue, &r) else {
                    left = true;
                    continue;
                };
                let (id, p, now) = (r.id, q.progress, self.now());
                self.rt().downloads.insert(id, q);
                if r.progress == Some(p) {
                    continue;
                }
                match self
                    .blocking(move |s| s.c.repo.set_progress(id, Some(p), now))
                    .await
                {
                    Ok(true) => self.emit(id),
                    Ok(false) | Err(EngineError::NotFound) => {}
                    Err(e) => tracing::warn!(error = %e, "storing a download's progress failed"),
                }
            }
        }
        Ok(left)
    }
}

/// What the queue says of this request; another season of the show is somebody else's download.
pub(super) fn download_in(queue: &[QueueItem], r: &Request) -> Option<QueueItem> {
    QueueItem::joined(queue.iter().filter(|q| {
        Some(q.arr_id) == r.arr_id
            && q.season
                .is_none_or(|n| r.seasons.iter().any(|s| s.season == n))
    }))
}
