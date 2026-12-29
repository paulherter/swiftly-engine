//! The administrator's way out for titles whose files are gone: see which ones, then remove their
//! entries. Files are never touched. Watch state and watchlist hang on the content key and stay.

use std::path::PathBuf;

use engine_domain::{EngineError, Id, MissingTitles, Result};

use crate::{Core, Session};

/// Most entries one page returns.
const MISSING_MAX_LIMIT: u32 = 200;

impl Core {
    /// Administrator: the missing titles of a library, latest first.
    pub fn missing_titles(
        &self,
        s: &Session,
        lib: Id,
        offset: u32,
        limit: u32,
    ) -> Result<MissingTitles> {
        self.require_admin(s)?;
        self.r().libraries.get(lib)?;
        let limit = limit.clamp(1, MISSING_MAX_LIMIT);
        self.r().items.missing_titles(lib, offset, limit)
    }

    /// Administrator, logged: removes the entries of the list with this `stamp` and returns how
    /// many titles it had. `reachable` looks at a folder now: an unplugged disk is no reason to
    /// remove anything, so every folder of the library has to be there and hold something.
    pub fn remove_missing(
        &self,
        s: &Session,
        lib: Id,
        stamp: &str,
        reachable: impl Fn(&PathBuf) -> bool,
    ) -> Result<u32> {
        self.require_admin(s)?;
        let library = self.r().libraries.get(lib)?;
        if library.roots.is_empty() {
            return Err(EngineError::Offline {
                path: PathBuf::new(),
            });
        }
        if let Some(gone) = library.roots.iter().find(|r| !reachable(r)) {
            return Err(EngineError::Offline { path: gone.clone() });
        }
        let n = self.r().items.remove_missing(lib, stamp)?;
        self.audit(s, "library", &("missing titles removed", &library.name, n));
        Ok(n)
    }
}
