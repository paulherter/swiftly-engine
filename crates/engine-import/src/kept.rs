//! What one step of a move read from the old server and the next one needs again: looking for the
//! libraries, taking them over, the preview and the move itself. Only names, ids and places of titles
//! and which of them are in which collection. That opens nothing to anybody; people, rights and states
//! are asked for anew every time. When one of those names a title that is not here, the titles are read
//! again; what a search kept is gone with the next search. In memory only, and gone after [`KEEP`].

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use swiftly_proto::Id;

use crate::source::SrcItem;

/// How long something is kept after it was read.
const KEEP: Duration = Duration::from_secs(600);
/// A server with more titles, or more places in collections, is read anew for every step.
const MOST: usize = 300_000;

/// What is in each collection, and the server's mark for how the collection was then.
pub(crate) type Members = HashMap<Id, (String, Vec<Id>)>;

struct Held<T> {
    /// Which server and which libraries it is from.
    source: String,
    read: Instant,
    what: T,
}

struct Slot<T>(Arc<Mutex<Option<Held<T>>>>);

impl<T> Clone for Slot<T> {
    fn clone(&self) -> Slot<T> {
        Slot(Arc::clone(&self.0))
    }
}

impl<T: Clone + Send + 'static> Slot<T> {
    fn new() -> Slot<T> {
        Slot(Arc::default())
    }

    fn get(&self, source: &str, keep: Duration) -> Option<T> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let h = held.as_ref()?;
        (h.source == source && h.read.elapsed() < keep).then(|| h.what.clone())
    }

    fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Keeps `what` and drops it after `keep`, unless something newer is there by then.
    fn put(&self, source: &str, keep: Duration, what: T) {
        let read = Instant::now();
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Held {
            source: source.to_owned(),
            read,
            what,
        });
        let slot = Arc::downgrade(&self.0);
        std::thread::spawn(move || {
            std::thread::sleep(keep);
            if let Some(slot) = slot.upgrade() {
                let mut held = slot.lock().unwrap_or_else(PoisonError::into_inner);
                held.take_if(|h| h.read == read);
            }
        });
    }
}

/// Clones share the same things.
#[derive(Clone)]
pub struct Kept {
    titles: Slot<Vec<SrcItem>>,
    /// Titles that no reading of the libraries brings, though something names them.
    strangers: Slot<HashSet<Id>>,
    members: Slot<Members>,
    keep: Duration,
}

impl Default for Kept {
    fn default() -> Kept {
        Kept::lasting(KEEP)
    }
}

impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Kept")
    }
}

impl Kept {
    fn lasting(keep: Duration) -> Kept {
        Kept {
            titles: Slot::new(),
            strangers: Slot::new(),
            members: Slot::new(),
            keep,
        }
    }

    pub(crate) fn titles(&self, source: &str) -> Option<Vec<SrcItem>> {
        self.titles.get(source, self.keep)
    }

    pub(crate) fn keep_titles(&self, source: &str, items: &[SrcItem]) {
        if items.len() <= MOST {
            self.titles.put(source, self.keep, items.to_vec());
        }
    }

    pub(crate) fn strangers(&self, source: &str) -> HashSet<Id> {
        self.strangers.get(source, self.keep).unwrap_or_default()
    }

    pub(crate) fn keep_strangers(&self, source: &str, ids: HashSet<Id>) {
        if ids.len() <= MOST {
            self.strangers.put(source, self.keep, ids);
        }
    }

    /// The next step reads everything anew.
    pub(crate) fn forget(&self) {
        self.titles.clear();
        self.strangers.clear();
        self.members.clear();
    }

    pub(crate) fn members(&self, source: &str) -> Members {
        self.members.get(source, self.keep).unwrap_or_default()
    }

    pub(crate) fn keep_members(&self, source: &str, members: Members) {
        if members.values().map(|(_, m)| m.len() + 1).sum::<usize>() <= MOST {
            self.members.put(source, self.keep, members);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn it_is_only_for_its_server_and_goes_by_itself() {
        let kept = Kept::lasting(Duration::from_millis(400));
        let id = Id::from_bytes([1; 16]);
        kept.keep_titles("a", &[]);
        kept.keep_members("a", HashMap::from([(id, (String::new(), vec![id]))]));
        assert!(kept.titles("a").is_some() && kept.titles("b").is_none());
        assert!(kept.members("a").len() == 1 && kept.members("b").is_empty());
        let end = Instant::now() + Duration::from_secs(20);
        let there =
            || kept.titles.0.lock().unwrap().is_some() || kept.members.0.lock().unwrap().is_some();
        while there() {
            assert!(Instant::now() < end, "still there");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
