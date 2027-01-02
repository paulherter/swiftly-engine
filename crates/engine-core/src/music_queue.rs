//! The music play queue of one person: the track ids in play order, the current place, and the
//! shuffle and repeat state. It lives in the settings store under a key of the person's own, so
//! another device of the same person picks it up. Tracks that were deleted, marked missing or
//! became hidden (parental rules, library access) drop out when the queue is read.

use std::collections::HashSet;

use engine_domain::{EngineError, Id, ItemKind, Result};
use serde::{Deserialize, Serialize};

use crate::{Core, Session};

/// Most tracks one queue holds: a whole playlist fits.
pub const QUEUE_MAX: usize = 50_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    /// The whole queue again.
    All,
    /// The current track again.
    One,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MusicQueue {
    /// In play order. With `shuffle` on, the client has already put them in the shuffled order.
    pub track_ids: Vec<Id>,
    /// The track that plays now (0 when the queue is empty).
    pub index: usize,
    /// Where the current track stands, in ms.
    pub position_ms: i64,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// Unix ms of the last change (0 for a queue that was never saved).
    pub updated_at: i64,
}

fn key(s: &Session) -> String {
    format!("music.queue.{}", s.user.id)
}

impl Core {
    /// Which of these are tracks the person can see and that are there: a few reads, however long the queue is.
    fn queue_tracks(&self, s: &Session, ids: &[Id]) -> Result<HashSet<Id>> {
        let mut out = HashSet::with_capacity(ids.len());
        for some in ids.chunks(1000) {
            let rows = self.r().items.by_ids(some)?;
            let mut rows: Vec<_> = rows.into_values().collect();
            rows.retain(|r| r.kind == ItemKind::Track);
            out.extend(self.only_visible(s, rows)?.into_iter().map(|r| r.id));
        }
        Ok(out)
    }

    /// The person's queue; tracks they can no longer see are dropped and the index follows.
    pub fn music_queue(&self, s: &Session) -> Result<MusicQueue> {
        let Some(v) = self.r().settings.get(&key(s))? else {
            return Ok(MusicQueue::default());
        };
        let mut q: MusicQueue = serde_json::from_value(v).unwrap_or_default();
        let there = self.queue_tracks(s, &q.track_ids)?;
        let ok: Vec<bool> = q.track_ids.iter().map(|id| there.contains(id)).collect();
        if ok.iter().all(|k| *k) {
            q.index = q.index.min(q.track_ids.len().saturating_sub(1));
            return Ok(q);
        }
        // Something dropped out: the index counts what is left before the old place, and a
        // position only stays when the current track itself is still there.
        let current_ok = ok.get(q.index).copied().unwrap_or(false);
        let index = ok.iter().take(q.index).filter(|k| **k).count();
        if !current_ok {
            q.position_ms = 0;
        }
        let kept: Vec<Id> = q
            .track_ids
            .iter()
            .zip(&ok)
            .filter(|(_, k)| **k)
            .map(|(id, _)| *id)
            .collect();
        q.index = if kept.is_empty() {
            0
        } else {
            index.min(kept.len() - 1)
        };
        q.track_ids = kept;
        Ok(q)
    }

    /// Replaces the queue. Every id must be a track the person can see (else `NotFound`, like any
    /// hidden item); at most [`QUEUE_MAX`] tracks. The index is clamped into the list.
    pub fn set_music_queue(&self, s: &Session, q: MusicQueue) -> Result<MusicQueue> {
        let _g = self.queue_lock();
        self.store_music_queue(s, q, &HashSet::new())
    }

    /// Reads the queue, changes it and writes it back in one turn, so changes from two devices at
    /// the same moment both stay.
    pub fn edit_music_queue(
        &self,
        s: &Session,
        edit: impl FnOnce(&mut MusicQueue) -> Result<()>,
    ) -> Result<MusicQueue> {
        let _g = self.queue_lock();
        let mut q = self.music_queue(s)?;
        // The read has looked at these already.
        let seen: HashSet<Id> = q.track_ids.iter().copied().collect();
        edit(&mut q)?;
        self.store_music_queue(s, q, &seen)
    }

    fn queue_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.inner
            .queue_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Under `queue_lock`. `seen`: tracks known to be there for this person.
    fn store_music_queue(
        &self,
        s: &Session,
        mut q: MusicQueue,
        seen: &HashSet<Id>,
    ) -> Result<MusicQueue> {
        self.require_playback(s)?;
        if q.track_ids.len() > QUEUE_MAX {
            return Err(EngineError::invalid("trackIds", "too many tracks"));
        }
        if q.position_ms < 0 {
            return Err(EngineError::invalid("positionMs", "must not be negative"));
        }
        let new: Vec<Id> = q
            .track_ids
            .iter()
            .filter(|id| !seen.contains(id))
            .copied()
            .collect();
        let there = self.queue_tracks(s, &new)?;
        if new.iter().any(|id| !there.contains(id)) {
            return Err(EngineError::NotFound);
        }
        q.index = if q.track_ids.is_empty() {
            0
        } else {
            q.index.min(q.track_ids.len() - 1)
        };
        q.updated_at = self.now();
        let v = serde_json::to_value(&q).map_err(|e| EngineError::Io(e.to_string()))?;
        self.r().settings.set(&key(s), v, q.updated_at)?;
        Ok(q)
    }

    /// Adds tracks at the end, or (`next`) right after the current one.
    pub fn append_music_queue(&self, s: &Session, ids: Vec<Id>, next: bool) -> Result<MusicQueue> {
        self.edit_music_queue(s, |q| {
            let at = if next && !q.track_ids.is_empty() {
                q.index + 1
            } else {
                q.track_ids.len()
            };
            let tail = q.track_ids.split_off(at);
            q.track_ids.extend(ids);
            q.track_ids.extend(tail);
            Ok(())
        })
    }

    /// Empties the queue.
    pub fn clear_music_queue(&self, s: &Session) -> Result<()> {
        let _g = self.queue_lock();
        self.r().settings.remove(&key(s))
    }
}
