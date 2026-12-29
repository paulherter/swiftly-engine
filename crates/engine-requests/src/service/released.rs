//! What this version may delete. Fixed in code: no setting, no stored value and no request opens it.

use super::Requests;

/// `true` = released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Released {
    /// The rule "Nach dem Ansehen löschen". Not released: it does not exist for a caller and never runs, also when an older
    /// version stored it as on (what is stored stays as it is).
    pub after_watching: bool,
    /// Deleting a request together with its files. Not released: refused before anything is asked or touched.
    pub with_files: bool,
    /// Deleting a title of the library with its files (`title_delete`). A switch of its own: the older way above looks less closely
    /// at what goes, and stays shut whatever this one says.
    pub delete_title: bool,
}

pub const RELEASED: Released = Released {
    after_watching: false,
    with_files: false,
    delete_title: true,
};

impl Requests {
    pub fn released(&self) -> Released {
        self.released
    }

    /// Tests look at both positions; a server build has no such call.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_released(mut self, released: Released) -> Self {
        self.released = released;
        self
    }
}
