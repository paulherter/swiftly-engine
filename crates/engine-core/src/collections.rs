//! Collections (box sets) edited by administrators: create, rename, add and remove members,
//! delete. Members stay what they are; a collection only groups them. Reads for everyone live in
//! `library.rs` (`collection_items`) and here (`collections_of`, the box sets of one title).

use std::sync::Arc;

use engine_domain::{EngineError, Id, ItemKind, LibraryKind, MetaRepo, Result};

use crate::{Core, Session};

const MAX_NAME_CHARS: usize = 200;
/// Most ids one call takes.
pub const MAX_COLLECTION_IDS: usize = 10_000;

impl Core {
    fn coll_repo(&self) -> Result<&Arc<dyn MetaRepo>> {
        self.inner.meta.as_ref().ok_or(EngineError::NotFound)
    }

    pub(crate) fn collection_admin(s: &Session) -> Result<()> {
        if s.is_admin() {
            Ok(())
        } else {
            Err(EngineError::Forbidden)
        }
    }

    fn collection_name(name: &str) -> Result<String> {
        let n = name.trim();
        if n.is_empty() {
            return Err(EngineError::invalid("name", "a collection needs a name"));
        }
        if n.chars().count() > MAX_NAME_CHARS {
            return Err(EngineError::invalid("name", "at most 200 characters"));
        }
        Ok(n.to_owned())
    }

    /// Ids that can be members: visible movies, series and videos. Unknown or hidden ids are
    /// `NotFound`, other kinds are invalid. Duplicates are dropped, the order stays.
    fn collection_members_ok(&self, s: &Session, ids: &[Id]) -> Result<Vec<Id>> {
        if ids.len() > MAX_COLLECTION_IDS {
            return Err(EngineError::invalid("ids", "at most 10000 items per call"));
        }
        let mut out: Vec<Id> = Vec::new();
        for id in ids {
            let row = self.visible_row(s, *id)?;
            if !matches!(
                row.kind,
                ItemKind::Movie | ItemKind::Series | ItemKind::Video
            ) {
                return Err(EngineError::invalid(
                    "ids",
                    "only movies, series and videos go into a collection",
                ));
            }
            if !out.contains(id) {
                out.push(*id);
            }
        }
        Ok(out)
    }

    fn visible_collection(&self, s: &Session, id: Id) -> Result<()> {
        let row = self.visible_row(s, id)?;
        if row.kind == ItemKind::Collection {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    /// The collections a title belongs to that the user may see: `(id, title)`, A to Z.
    pub fn collections_of(&self, s: &Session, item: Id) -> Result<Vec<(Id, String)>> {
        let Some(m) = &self.inner.meta else {
            return Ok(Vec::new());
        };
        let mut out: Vec<(Id, String)> = Vec::new();
        let versions = self.with_other_versions(&[item])?;
        for version in &versions {
            for (id, title) in m.collections_of(*version)? {
                if !out.iter().any(|(x, _)| *x == id) && self.visible_row(s, id).is_ok() {
                    out.push((id, title));
                }
            }
        }
        if versions.len() > 1 {
            out.sort_by_key(|(id, title)| (title.to_lowercase(), *id));
        }
        Ok(out)
    }

    /// Makes a collection with the given members (admins only). It lives in the library of the
    /// first member, or in the first movie library when it starts empty.
    pub fn create_collection(&self, s: &Session, name: &str, ids: &[Id]) -> Result<Id> {
        Self::collection_admin(s)?;
        let m = self.coll_repo()?;
        let name = Self::collection_name(name)?;
        let members = self.collection_members_ok(s, ids)?;
        let library = match members.first() {
            Some(first) => self.visible_row(s, *first)?.library_id,
            None => self
                .r()
                .libraries
                .list()?
                .into_iter()
                .find(|l| l.kind == LibraryKind::Movies)
                .map(|l| l.id)
                .ok_or_else(|| EngineError::invalid("ids", "there is no movie library"))?,
        };
        let now = self.now();
        let id = m.create_collection(library, &name, Some(s.user.id), now)?;
        if !members.is_empty() {
            m.add_collection_items(id, &members, now)?;
        }
        Ok(id)
    }

    pub fn rename_collection(&self, s: &Session, id: Id, name: &str) -> Result<()> {
        Self::collection_admin(s)?;
        let name = Self::collection_name(name)?;
        self.visible_collection(s, id)?;
        self.coll_repo()?.rename_collection(id, &name, self.now())
    }

    /// Returns how many members were new.
    pub fn add_to_collection(&self, s: &Session, id: Id, ids: &[Id]) -> Result<u32> {
        Self::collection_admin(s)?;
        self.visible_collection(s, id)?;
        let members = self.collection_members_ok(s, ids)?;
        self.coll_repo()?
            .add_collection_items(id, &members, self.now())
    }

    /// Returns how many members were taken out. Ids that are not members are ignored.
    pub fn remove_from_collection(&self, s: &Session, id: Id, ids: &[Id]) -> Result<u32> {
        Self::collection_admin(s)?;
        self.visible_collection(s, id)?;
        if ids.len() > MAX_COLLECTION_IDS {
            return Err(EngineError::invalid("ids", "at most 10000 items per call"));
        }
        // The collection shows a film with two versions once: both go.
        let ids = self.with_other_versions(ids)?;
        self.coll_repo()?
            .remove_collection_items(id, &ids, self.now())
    }

    pub fn delete_collection(&self, s: &Session, id: Id) -> Result<()> {
        Self::collection_admin(s)?;
        self.visible_collection(s, id)?;
        self.coll_repo()?.delete_collection(id)
    }
}
