//! Following an artist: a person marks library artists, a scan that adds an album by one of
//! them tells that person (`engine-notify`). Needs `with_follows`; without the store the
//! routes answer 404 as for any feature that is not switched on.

use std::sync::Arc;

use engine_domain::follow::ArtistFollowRepo;
use engine_domain::{EngineError, Id, ItemKind, Result};

use crate::library::ItemView;
use crate::{Core, Session};

impl Core {
    /// The followed-artists store. Call right after construction.
    pub fn with_follows(mut self, repo: Arc<dyn ArtistFollowRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.follows = Some(repo);
        } else {
            debug_assert!(
                false,
                "Core::with_* must be called before the Core is cloned"
            );
        }
        self
    }

    fn follows(&self) -> Result<&Arc<dyn ArtistFollowRepo>> {
        self.inner.follows.as_ref().ok_or(EngineError::NotFound)
    }

    /// Follows a visible artist. Following twice keeps the first day; anything that is no
    /// artist is `NotFound`.
    pub fn follow_artist(&self, s: &Session, artist: Id) -> Result<()> {
        let repo = self.follows()?;
        let row = self.visible_row(s, artist)?;
        if row.kind != ItemKind::Artist {
            return Err(EngineError::NotFound);
        }
        repo.follow(s.user.id, row.id, self.now())
    }

    /// Stops following; also fine when the person never followed or the artist is gone.
    pub fn unfollow_artist(&self, s: &Session, artist: Id) -> Result<()> {
        let repo = self.follows()?;
        let id = self.r().items.by_id(artist)?.map_or(artist, |row| row.id);
        repo.unfollow(s.user.id, id)
    }

    /// The artists the person follows that they still may see, the newest follow first.
    pub fn followed_artists(&self, s: &Session) -> Result<Vec<ItemView>> {
        let mut out = Vec::new();
        for (id, _) in self.follows()?.followed(s.user.id)? {
            match self.item(s, id) {
                Ok(v) if v.row.kind == ItemKind::Artist => out.push(v),
                Ok(_) | Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}
