//! The way of the scanner to ask a drive that may never answer, for the work on files that runs
//! outside a scan.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::reach::Reach;

pub struct Drives(Reach);

impl Drives {
    /// A folder that gives no answer for `within` counts as offline, until it answers again.
    pub fn new(within: Duration) -> Self {
        Drives(Reach::new(within))
    }

    /// Called with the folder before it is asked (tests let it hang there).
    pub fn with_first_look(mut self, look: impl Fn(&Path) + Send + Sync + 'static) -> Self {
        self.0.first = Some(Arc::new(look));
        self
    }

    /// What `call` finds out below `folder`; `None` when the drive does not answer in time, and at
    /// once while an earlier call still hangs there.
    pub fn ask<T: Send + 'static>(
        &self,
        folder: &Path,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        self.0.ask(folder, call)
    }
}
