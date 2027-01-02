//! The titles somebody looks at right now that have no poster yet.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use crate::Id;

/// Titles kept at most: a few screens full.
const KEPT: usize = 200;

/// The lists put in what they showed without a poster, the metadata job takes it out first.
#[derive(Debug, Default)]
pub struct PosterWishes(Mutex<VecDeque<Id>>);

impl PosterWishes {
    /// The page opened last comes first, each page in its own order.
    pub fn add(&self, page: &[Id]) {
        if page.is_empty() {
            return;
        }
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|id| !page.contains(id));
        for id in page.iter().rev() {
            all.push_front(*id);
        }
        all.truncate(KEPT);
    }

    pub fn take(&self) -> Option<Id> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }

    pub fn is_empty(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_opened_last_comes_first_and_keeps_its_order() {
        let id = |n: u8| Id::from_bytes([n; 16]);
        let w = PosterWishes::default();
        w.add(&[id(1), id(2), id(3)]);
        w.add(&[id(4), id(2)]);
        let got: Vec<Id> = std::iter::from_fn(|| w.take()).collect();
        assert_eq!(got, [id(4), id(2), id(1), id(3)]);
        assert!(w.is_empty());
    }
}
