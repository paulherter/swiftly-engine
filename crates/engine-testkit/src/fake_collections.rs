//! An in-memory `MetaRepo` that only knows collections (box sets) on top of a `FakeRepos`: the
//! collection items are real rows of the fake item store, members live in this struct.

use std::sync::Mutex;

use engine_domain::{
    Confidence, EngineError, Id, ItemKind, ItemRepo, ItemUpsert, MetaPatch, MetaRepo, Result,
    SeriesStatus,
};

use crate::FakeRepos;

#[derive(Default)]
pub struct FakeCollections {
    repos: Mutex<Option<FakeRepos>>,
    /// `(collection, members in order)`.
    sets: Mutex<Vec<(Id, Vec<Id>)>>,
}

impl FakeCollections {
    /// Call once the world's item store exists.
    pub fn attach(&self, repos: FakeRepos) {
        *self.repos.lock().unwrap_or_else(|e| e.into_inner()) = Some(repos);
    }

    /// Puts an existing item (made by the test) in as a collection with these members.
    pub fn seed(&self, collection: Id, members: Vec<Id>) {
        self.sets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((collection, members));
        self.tell(collection);
    }

    /// The item store folds lists by the same members.
    fn tell(&self, collection: Id) {
        let members = self.collection_members(collection).unwrap_or_default();
        if let Ok(r) = self.repos() {
            r.set_box(collection, members);
        }
    }

    fn repos(&self) -> Result<FakeRepos> {
        self.repos
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(EngineError::NotFound)
    }
}

impl MetaRepo for FakeCollections {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, item: Id, kind: &str) -> Result<Vec<String>> {
        let status = self.repos().ok().and_then(|r| r.series_status(item));
        Ok(status
            .filter(|_| kind == SeriesStatus::VALUE_KIND)
            .map(|s| s.as_str().to_owned())
            .into_iter()
            .collect())
    }
    fn people(&self, _: Id) -> Result<Vec<engine_domain::PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
    fn collection_members(&self, collection: Id) -> Result<Vec<Id>> {
        let sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        Ok(sets
            .iter()
            .find(|s| s.0 == collection)
            .map(|s| s.1.clone())
            .unwrap_or_default())
    }
    fn collections_of(&self, item: Id) -> Result<Vec<(Id, String)>> {
        let repos = self.repos()?;
        let ids: Vec<Id> = self
            .sets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|s| s.1.contains(&item))
            .map(|s| s.0)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(r) = ItemRepo::by_id(&repos, id)? {
                out.push((id, r.title));
            }
        }
        out.sort_by(|a, b| a.1.cmp(&b.1));
        Ok(out)
    }
    fn create_collection(&self, library: Id, name: &str, _: Option<Id>, _: i64) -> Result<Id> {
        let repos = self.repos()?;
        let key = format!(
            "collection:user:{}",
            self.sets.lock().unwrap_or_else(|e| e.into_inner()).len()
        );
        let id = ItemRepo::upsert_batch(
            &repos,
            vec![ItemUpsert {
                library,
                kind: ItemKind::Collection,
                parent: None,
                existing: None,
                logical_key: key.clone(),
                content_key: key,
                title: name.into(),
                original_title: None,
                sort_title: name.to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![],
            }],
        )?[0];
        self.seed(id, Vec::new());
        Ok(id)
    }
    fn rename_collection(&self, id: Id, name: &str, _: i64) -> Result<()> {
        // The fake item store has no rename: record it through an upsert of the same row.
        let repos = self.repos()?;
        let row = ItemRepo::by_id(&repos, id)?.ok_or(EngineError::NotFound)?;
        ItemRepo::upsert_batch(
            &repos,
            vec![ItemUpsert {
                library: row.library_id,
                kind: ItemKind::Collection,
                parent: None,
                existing: Some(id),
                logical_key: row.logical_key,
                content_key: row.content_key,
                title: name.into(),
                original_title: None,
                sort_title: name.to_lowercase(),
                year: None,
                premiere_at: None,
                numbers: None,
                confidence: Confidence::Strict,
                provider_ids: vec![],
                files: vec![],
            }],
        )?;
        Ok(())
    }
    fn add_collection_items(&self, id: Id, items: &[Id], _: i64) -> Result<u32> {
        let mut sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        let set = sets
            .iter_mut()
            .find(|s| s.0 == id)
            .ok_or(EngineError::NotFound)?;
        let mut n = 0;
        for i in items {
            if !set.1.contains(i) {
                set.1.push(*i);
                n += 1;
            }
        }
        drop(sets);
        self.tell(id);
        Ok(n)
    }
    fn remove_collection_items(&self, id: Id, items: &[Id], _: i64) -> Result<u32> {
        let mut sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        let set = sets
            .iter_mut()
            .find(|s| s.0 == id)
            .ok_or(EngineError::NotFound)?;
        let before = set.1.len();
        set.1.retain(|m| !items.contains(m));
        let gone = u32::try_from(before - set.1.len()).unwrap_or(u32::MAX);
        drop(sets);
        self.tell(id);
        Ok(gone)
    }
    fn delete_collection(&self, id: Id) -> Result<()> {
        let mut sets = self.sets.lock().unwrap_or_else(|e| e.into_inner());
        let before = sets.len();
        sets.retain(|s| s.0 != id);
        if sets.len() == before {
            return Err(EngineError::NotFound);
        }
        // The fake item store cannot delete a row: the collection stays an item but loses its set,
        // so it reads as empty. Tests of the delete path check the set, not the item row.
        Ok(())
    }
}
