//! What a running move tells the outside, and how the outside ends it. The caller keeps one clone of
//! the handle and gives the other to the work.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use engine_domain::{EngineError, Result};
use serde::Serialize;

use crate::kept::Kept;

/// What is being done. The words for it are the screen's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Libraries and people of the old server; no numbers.
    Server,
    /// Films, series and episodes: rows.
    Titles,
    /// Collections: lists.
    Collections,
    /// What people with a limit are shown: people.
    Rights,
    /// Playlists: lists.
    Playlists,
    /// Watched, favourites and resume points: people.
    States,
    /// The same of music: people.
    Music,
    /// Comparing with what is here; no numbers.
    Compare,
    /// Writing; from here on it can not be cancelled any more. No numbers.
    Write,
}

/// Where the work is. `total` 0: not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct At {
    pub step: Step,
    pub done: u64,
    pub total: u64,
}

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    at: Mutex<Option<At>>,
    in_full: AtomicU32,
}

#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<Inner>, Option<Kept>);

impl Progress {
    /// Titles that were read for an earlier step are taken from there, and kept there for the next.
    pub fn with_titles(kept: &Kept) -> Progress {
        Progress(Arc::default(), Some(kept.clone()))
    }

    pub(crate) fn titles(&self) -> Option<&Kept> {
        self.1.as_ref()
    }

    /// Nothing is asked of the old server after this and nothing is written.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    /// An error once it was cancelled: `field` is `cancelled`.
    pub fn go_on(&self) -> Result<()> {
        if self.cancelled() {
            return Err(EngineError::invalid("cancelled", "the move was cancelled"));
        }
        Ok(())
    }

    /// How many people had to be read title by title instead of only what they marked.
    pub fn read_in_full(&self) -> u32 {
        self.0.in_full.load(Ordering::Relaxed)
    }

    pub(crate) fn one_in_full(&self) {
        self.0.in_full.fetch_add(1, Ordering::Relaxed);
    }

    /// `None` until the work has begun.
    pub fn at(&self) -> Option<At> {
        *self.0.at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, step: Step, done: u64, total: u64) {
        let mut at = self.0.at.lock().unwrap_or_else(PoisonError::into_inner);
        *at = Some(At { step, done, total });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_clones_see_the_same() {
        let work = Progress::default();
        assert!(work.at().is_none() && work.go_on().is_ok());
        let screen = work.clone();
        work.set(Step::States, 4, 25);
        let at = At {
            step: Step::States,
            done: 4,
            total: 25,
        };
        assert_eq!(screen.at(), Some(at));
        screen.cancel();
        assert!(work.cancelled() && work.go_on().is_err());
    }
}
