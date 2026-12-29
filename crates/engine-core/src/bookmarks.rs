//! Bookmarks in songs (OpenSubsonic): one place per person and song, with a comment. They lie in
//! the settings store under a key of the person's own, like the play queue
//! ([`crate::music_queue`]). They are not the resume point, which moves by itself.

use engine_domain::{EngineError, Id, ItemKind, Result};
use serde::{Deserialize, Serialize};

use crate::library::ItemView;
use crate::{Core, Session};

/// Most bookmarks one person keeps; the one that was not touched the longest goes first.
pub const BOOKMARKS_MAX: usize = 500;
const COMMENT_MAX: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub item: Id,
    pub position_ms: i64,
    pub comment: String,
    /// Unix ms.
    pub created: i64,
    pub changed: i64,
}

fn key(s: &Session) -> String {
    format!("music.bookmarks.{}", s.user.id)
}

impl Core {
    fn stored_bookmarks(&self, s: &Session) -> Result<Vec<Bookmark>> {
        let v = self.r().settings.get(&key(s))?;
        Ok(v.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    fn store_bookmarks(&self, s: &Session, list: &[Bookmark]) -> Result<()> {
        if list.is_empty() {
            return self.r().settings.remove(&key(s));
        }
        let v = serde_json::to_value(list).map_err(|e| EngineError::Io(e.to_string()))?;
        self.r().settings.set(&key(s), v, self.now())
    }

    /// The person's bookmarks, last changed first. Songs that are gone or hidden are left out.
    pub fn bookmarks(&self, s: &Session) -> Result<Vec<(Bookmark, ItemView)>> {
        let mut list = self.stored_bookmarks(s)?;
        list.sort_by_key(|b| std::cmp::Reverse(b.changed));
        let mut out = Vec::with_capacity(list.len());
        for b in list {
            match self.item(s, b.item) {
                Ok(v) if v.row.missing_since.is_none() => out.push((b, v)),
                Ok(_) | Err(EngineError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Sets the bookmark of a song; the one it had is written over.
    pub fn set_bookmark(
        &self,
        s: &Session,
        item: Id,
        position_ms: i64,
        comment: &str,
    ) -> Result<()> {
        if position_ms < 0 {
            return Err(EngineError::invalid("position", "must not be negative"));
        }
        let row = self.visible_row(s, item)?;
        if row.kind != ItemKind::Track {
            return Err(EngineError::NotFound);
        }
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut list = self.stored_bookmarks(s)?;
        let now = self.now();
        let old = list.iter().position(|b| b.item == row.id);
        let created = old.map_or(now, |i| list.remove(i).created);
        list.push(Bookmark {
            item: row.id,
            position_ms,
            comment: comment.chars().take(COMMENT_MAX).collect(),
            created,
            changed: now,
        });
        if list.len() > BOOKMARKS_MAX {
            list.sort_by_key(|b| b.changed);
            list.drain(..list.len() - BOOKMARKS_MAX);
        }
        self.store_bookmarks(s, &list)
    }

    /// Removes the bookmark of a song; `NotFound` when it has none.
    pub fn delete_bookmark(&self, s: &Session, item: Id) -> Result<()> {
        let _g = self
            .inner
            .prefs_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let mut list = self.stored_bookmarks(s)?;
        let had = list.len();
        list.retain(|b| b.item != item);
        if list.len() == had {
            return Err(EngineError::NotFound);
        }
        self.store_bookmarks(s, &list)
    }
}
