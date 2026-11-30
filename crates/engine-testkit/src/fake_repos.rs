//! In-memory repositories with the same rules as `engine-db` (ARCHITECTURE.md 2.2, 4, 7.1):
//! ids are never computed from keys, a file belongs to one item per library, `dir` rows are per
//! library, `logical_key` is not unique, user data hangs on `content_key`, a key change cascades,
//! roots may not overlap, unknown ids resolve through redirects. A failed batch changes nothing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use engine_domain::roots::{rewrite_prefix, validate_roots};
use engine_domain::{
    Candidate, ChildCounts, Device, DeviceRepo, DirRef, DirRepo, DirRow, EngineError, FileRepo,
    FileRow, Id, ImageOwner, ImageRepo, ImageRow, ItemKind, ItemQuery, ItemRepo, ItemRow,
    ItemUpsert, JobKind, JobRepo, JobRow, JobSpec, JobState, Library, LibraryRepo, NewLibrary,
    NewUser, Page, ParentRef, Policy, Provider, ProviderRef, ProviderRefRepo, Result, RootChange,
    ScanState, SettingRepo, SortField, SortOrder, Tier1Info, User, UserItemData, UserItemDataRepo,
    UserRepo,
};

const MAX_ATTEMPTS: u32 = 5;

/// All repository traits over one shared in-memory state. Clone it freely: clones share state.
#[derive(Clone)]
pub struct FakeRepos {
    state: Arc<Mutex<State>>,
}

#[derive(Clone)]
struct State {
    counter: u128,
    now: i64,
    libraries: BTreeMap<Id, Library>,
    dirs: BTreeMap<Id, DirRow>,
    files: BTreeMap<Id, FileRow>,
    media: BTreeMap<Id, Tier1Info>,
    /// Items without `files` and `provider_ids` (filled on read).
    items: BTreeMap<Id, ItemRow>,
    provider_refs: Vec<ProviderRef>,
    redirects: HashMap<Id, Id>,
    users: BTreeMap<Id, User>,
    devices: BTreeMap<Id, Device>,
    user_data: BTreeMap<(Id, String), UserItemData>,
    jobs: BTreeMap<Id, JobRow>,
    settings: BTreeMap<String, serde_json::Value>,
    images: Vec<ImageRow>,
}

impl State {
    fn new_id(&mut self) -> Id {
        self.counter += 1;
        Id::from_bytes(self.counter.to_be_bytes())
    }

    fn library(&self, id: Id) -> Result<&Library> {
        self.libraries.get(&id).ok_or(EngineError::NotFound)
    }

    fn resolve(&self, id: Id) -> Option<Id> {
        let mut current = id;
        for _ in 0..8 {
            if self.items.contains_key(&current) {
                return Some(current);
            }
            current = *self.redirects.get(&current)?;
        }
        None
    }

    fn item_view(&self, id: Id) -> Option<ItemRow> {
        let mut row = self.items.get(&id)?.clone();
        row.files = self
            .files
            .values()
            .filter(|f| f.item_id == Some(id))
            .cloned()
            .collect();
        row.provider_ids = self
            .provider_refs
            .iter()
            .filter(|r| r.item_id == id)
            .map(|r| (r.provider, r.external_id.clone()))
            .collect();
        Some(row)
    }

    fn children(&self, id: Id) -> Vec<Id> {
        self.items
            .values()
            .filter(|i| i.parent_id == Some(id))
            .map(|i| i.id)
            .collect()
    }

    fn descendants(&self, id: Id) -> Vec<Id> {
        let mut out = Vec::new();
        let mut stack = self.children(id);
        while let Some(next) = stack.pop() {
            out.push(next);
            stack.extend(self.children(next));
        }
        out.sort();
        out
    }

    /// A file of the item or of any descendant that is not marked missing.
    fn has_live_descendant_file(&self, id: Id) -> bool {
        let mut family = self.descendants(id);
        family.push(id);
        self.files
            .values()
            .any(|f| f.missing_since.is_none() && f.item_id.is_some_and(|i| family.contains(&i)))
    }

    /// Deletes a file row and its header data.
    fn remove_file(&mut self, id: Id) {
        self.files.remove(&id);
        self.media.remove(&id);
    }

    fn apply_root_changes(&mut self, id: Id, changes: &[RootChange], now: i64) -> Result<Library> {
        let new_roots = validate_roots(&changes.iter().map(|c| c.new.clone()).collect::<Vec<_>>())?;
        let old_roots = self.library(id)?.roots.clone();
        let mut named: Vec<&PathBuf> = Vec::new();
        for old in changes.iter().filter_map(|c| c.old.as_ref()) {
            if !old_roots.contains(old) {
                return Err(EngineError::invalid(
                    "roots",
                    format!("{} is not a folder of this library", old.display()),
                ));
            }
            if named.contains(&old) {
                return Err(EngineError::invalid(
                    "roots",
                    format!("{} is changed twice", old.display()),
                ));
            }
            named.push(old);
        }
        // Plan everything on the OLD paths first; nothing changes unless the whole plan is valid.
        let mut renamed: HashMap<Id, PathBuf> = HashMap::new();
        for (change, new) in changes.iter().zip(new_roots.iter()) {
            let Some(old) = &change.old else { continue };
            if old == new {
                continue;
            }
            for dir in self.dirs.values().filter(|d| d.library == id) {
                if let Some(path) = rewrite_prefix(&dir.path, old, new) {
                    renamed.insert(dir.id, path);
                }
            }
        }
        let removed: Vec<&PathBuf> = old_roots.iter().filter(|r| !named.contains(r)).collect();
        let mut final_paths: HashSet<&PathBuf> = HashSet::new();
        for dir in self.dirs.values().filter(|d| d.library == id) {
            let path = renamed.get(&dir.id).unwrap_or(&dir.path);
            if !final_paths.insert(path) {
                return Err(EngineError::invalid(
                    "roots",
                    format!("{} would exist twice", path.display()),
                ));
            }
        }
        let gone: Vec<Id> = self
            .dirs
            .values()
            .filter(|d| d.library == id && removed.iter().any(|r| d.path.starts_with(r)))
            .map(|d| d.id)
            .collect();
        for (dir_id, path) in renamed {
            if let Some(dir) = self.dirs.get_mut(&dir_id) {
                dir.path = path;
            }
        }
        for dir_id in gone {
            if let Some(dir) = self.dirs.get_mut(&dir_id) {
                dir.missing_since.get_or_insert(now);
            }
        }
        let library = self.libraries.get_mut(&id).ok_or(EngineError::NotFound)?;
        library.roots = new_roots;
        Ok(library.clone())
    }

    fn ensure_dir(&mut self, dir: &DirRef) -> Result<Id> {
        self.library(dir.library)?;
        if let Some(found) = self
            .dirs
            .values()
            .find(|d| d.library == dir.library && d.path == dir.abs_path)
        {
            return Ok(found.id);
        }
        let id = self.new_id();
        let now = self.now;
        self.dirs.insert(
            id,
            DirRow {
                id,
                library: dir.library,
                path: dir.abs_path.clone(),
                parent_id: None,
                fingerprint: 0,
                mtime_ns: 0,
                num_subdirs: 0,
                seen_at: now,
                missing_since: None,
                unreadable_since: None,
            },
        );
        Ok(id)
    }

    fn upsert_one(&mut self, up: &ItemUpsert, done: &[Id], position: usize) -> Result<Id> {
        self.library(up.library)?;
        if up.content_key.is_empty() {
            return Err(EngineError::invalid("content_key", "never empty"));
        }
        let parent_id = match up.parent {
            None => None,
            Some(ParentRef::Existing(id)) => {
                if !self.items.contains_key(&id) {
                    return Err(EngineError::NotFound);
                }
                Some(id)
            }
            Some(ParentRef::InBatch(index)) => match done.get(index) {
                Some(id) if index < position => Some(*id),
                _ => {
                    return Err(EngineError::invalid(
                        "parent",
                        format!("InBatch({index}) must point at an earlier item of the batch"),
                    ));
                }
            },
        };
        let now = self.now;
        let id = match up.existing {
            Some(existing) => {
                if !self.items.contains_key(&existing) {
                    return Err(EngineError::NotFound);
                }
                existing
            }
            None => self.new_id(),
        };
        if up.content_key == id.to_string() {
            return Err(EngineError::invalid("content_key", "never the item id"));
        }
        let previous = self.items.get(&id);
        let row = ItemRow {
            id,
            library_id: up.library,
            kind: up.kind,
            parent_id,
            logical_key: up.logical_key.clone(),
            content_key: up.content_key.clone(),
            title: up.title.clone(),
            original_title: up.original_title.clone(),
            sort_title: up.sort_title.clone(),
            year: up.year,
            premiere_at: up.premiere_at,
            overview: previous.and_then(|p| p.overview.clone()),
            tagline: previous.and_then(|p| p.tagline.clone()),
            runtime_ms: previous.and_then(|p| p.runtime_ms),
            official_rating: previous.and_then(|p| p.official_rating.clone()),
            community_rating: previous.and_then(|p| p.community_rating),
            critic_rating: previous.and_then(|p| p.critic_rating),
            confidence: up.confidence,
            locked_fields: previous
                .map(|p| p.locked_fields.clone())
                .unwrap_or_default(),
            numbers: up.numbers,
            provider_ids: Vec::new(),
            added_at: previous.map_or(now, |p| p.added_at),
            modified_at: now,
            metadata_at: previous.and_then(|p| p.metadata_at),
            missing_since: None,
            files: Vec::new(),
        };
        self.items.insert(id, row);

        for (provider, external_id) in &up.provider_ids {
            self.provider_refs
                .retain(|r| !(r.item_id == id && r.provider == *provider));
            self.provider_refs.push(ProviderRef {
                item_id: id,
                provider: *provider,
                external_id: external_id.clone(),
                confidence: None,
                fetched_at: now,
            });
        }

        for file in &up.files {
            let dir_id = self.ensure_dir(&file.dir)?;
            let at_target = self
                .files
                .values()
                .find(|f| f.dir_id == dir_id && f.name == file.name)
                .map(|f| f.id);
            let file_id = match (file.existing_file, at_target) {
                (Some(moved), at) => {
                    if !self.files.contains_key(&moved) {
                        return Err(EngineError::NotFound);
                    }
                    if at.is_some_and(|other| other != moved) {
                        return Err(EngineError::invalid(
                            "files",
                            format!("{} already holds another file row", file.name),
                        ));
                    }
                    moved
                }
                (None, Some(found)) => found,
                (None, None) => self.new_id(),
            };
            self.files.insert(
                file_id,
                FileRow {
                    id: file_id,
                    dir_id,
                    name: file.name.clone(),
                    size: file.size,
                    mtime_ns: file.mtime_ns,
                    kind: file.kind,
                    item_id: Some(id),
                    part_no: file.part_no,
                    version_label: file.version_label.clone(),
                    probe_tier: file.probe_tier,
                    missing_since: None,
                    unreadable_since: None,
                    inode: file.inode,
                },
            );
            if let Some(info) = &file.media {
                self.media.insert(file_id, info.clone());
            }
        }
        Ok(id)
    }

    /// `(old key, new key)` pairs of a key change, the item itself first.
    fn cascade(&self, id: Id, new_key: &str) -> Vec<(Id, String, String)> {
        let Some(item) = self.items.get(&id) else {
            return Vec::new();
        };
        let old_key = item.content_key.clone();
        let mut out = vec![(id, old_key.clone(), new_key.to_owned())];
        let wants_tracks = item.kind == ItemKind::Album;
        let wants_tree = item.kind == ItemKind::Series;
        if wants_tree || wants_tracks {
            for child_id in self.descendants(id) {
                let Some(child) = self.items.get(&child_id) else {
                    continue;
                };
                let rewritten = if wants_tracks {
                    let old_prefix = format!("name:track:{old_key}");
                    child
                        .content_key
                        .strip_prefix(&old_prefix)
                        .map(|rest| format!("name:track:{new_key}{rest}"))
                } else {
                    child
                        .content_key
                        .strip_prefix(&old_key)
                        .map(|rest| format!("{new_key}{rest}"))
                };
                if let Some(new_child_key) = rewritten {
                    out.push((child_id, child.content_key.clone(), new_child_key));
                }
            }
        }
        out
    }

    fn move_user_data(&mut self, old_key: &str, new_key: &str) {
        if old_key == new_key {
            return;
        }
        let moving: Vec<(Id, String)> = self
            .user_data
            .keys()
            .filter(|(_, key)| key == old_key)
            .cloned()
            .collect();
        for (user, key) in moving {
            let Some(mut row) = self.user_data.remove(&(user, key)) else {
                continue;
            };
            row.content_key = new_key.to_owned();
            let slot = (user, new_key.to_owned());
            match self.user_data.get(&slot) {
                Some(existing) if !newer(&row, existing) => {}
                _ => {
                    self.user_data.insert(slot, row);
                }
            }
        }
    }
}

/// On a key clash the row with the newer `last_played_at` wins (then the newer `updated_at`).
fn newer(a: &UserItemData, b: &UserItemData) -> bool {
    (a.last_played_at, a.updated_at) > (b.last_played_at, b.updated_at)
}

impl Default for FakeRepos {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeRepos {
    pub fn new() -> Self {
        FakeRepos {
            state: Arc::new(Mutex::new(State {
                counter: 0x1000,
                now: 1_000_000,
                libraries: BTreeMap::new(),
                dirs: BTreeMap::new(),
                files: BTreeMap::new(),
                media: BTreeMap::new(),
                items: BTreeMap::new(),
                provider_refs: Vec::new(),
                redirects: HashMap::new(),
                users: BTreeMap::new(),
                devices: BTreeMap::new(),
                user_data: BTreeMap::new(),
                jobs: BTreeMap::new(),
                settings: BTreeMap::new(),
                images: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The clock used for `added_at`, `seen_at` and similar stamps (Unix ms).
    pub fn set_now(&self, now: i64) {
        self.lock().now = now;
    }

    /// All items with files, in id order (for assertions).
    pub fn all_items(&self) -> Vec<ItemRow> {
        let state = self.lock();
        state
            .items
            .keys()
            .filter_map(|id| state.item_view(*id))
            .collect()
    }

    /// All dir rows, in id order.
    pub fn all_dirs(&self) -> Vec<DirRow> {
        self.lock().dirs.values().cloned().collect()
    }

    /// All file rows, in id order.
    pub fn all_files(&self) -> Vec<FileRow> {
        self.lock().files.values().cloned().collect()
    }
}

impl LibraryRepo for FakeRepos {
    fn create(&self, new: NewLibrary) -> Result<Library> {
        if new.name.trim().is_empty() {
            return Err(EngineError::invalid("name", "a library needs a name"));
        }
        let roots = validate_roots(&new.roots)?;
        let mut state = self.lock();
        let id = state.new_id();
        let library = Library {
            id,
            name: new.name,
            kind: new.kind,
            roots,
            language: new.language,
            country: new.country,
            scan_rule_version: 0,
            music_enabled: new.music_enabled,
            created_at: new.now,
            last_scan_at: None,
            state: ScanState::Idle,
        };
        state.libraries.insert(id, library.clone());
        Ok(library)
    }

    fn update_roots(&self, id: Id, roots: Vec<PathBuf>) -> Result<Library> {
        let roots = validate_roots(&roots)?;
        let mut state = self.lock();
        let old_roots = state.library(id)?.roots.clone();
        let same_set =
            roots.len() == old_roots.len() && roots.iter().all(|r| old_roots.contains(r));
        if same_set {
            return state.library(id).cloned();
        }
        let changes: Vec<RootChange> = roots
            .iter()
            .map(|r| RootChange {
                old: old_roots.contains(r).then(|| r.clone()),
                new: r.clone(),
            })
            .collect();
        let now = state.now;
        state.apply_root_changes(id, &changes, now)
    }

    fn change_roots(&self, id: Id, changes: Vec<RootChange>, now: i64) -> Result<Library> {
        self.lock().apply_root_changes(id, &changes, now)
    }

    fn get(&self, id: Id) -> Result<Library> {
        self.lock().library(id).cloned()
    }

    fn list(&self) -> Result<Vec<Library>> {
        Ok(self.lock().libraries.values().cloned().collect())
    }

    fn delete(&self, id: Id) -> Result<()> {
        let mut state = self.lock();
        state.library(id)?;
        let dir_ids: Vec<Id> = state
            .dirs
            .values()
            .filter(|d| d.library == id)
            .map(|d| d.id)
            .collect();
        let file_ids: Vec<Id> = state
            .files
            .values()
            .filter(|f| dir_ids.contains(&f.dir_id))
            .map(|f| f.id)
            .collect();
        for file_id in file_ids {
            state.files.remove(&file_id);
            state.media.remove(&file_id);
        }
        for dir_id in dir_ids {
            state.dirs.remove(&dir_id);
        }
        let item_ids: Vec<Id> = state
            .items
            .values()
            .filter(|i| i.library_id == id)
            .map(|i| i.id)
            .collect();
        for item_id in &item_ids {
            state.items.remove(item_id);
        }
        state
            .provider_refs
            .retain(|r| !item_ids.contains(&r.item_id));
        // `user_data` stays: it hangs on content_key, not on items.
        state.libraries.remove(&id);
        Ok(())
    }

    fn set_state(&self, id: Id, scan_state: &ScanState) -> Result<()> {
        let mut state = self.lock();
        state
            .libraries
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .state = scan_state.clone();
        Ok(())
    }

    fn set_last_scan(&self, id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .libraries
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .last_scan_at = Some(at);
        Ok(())
    }
}

impl DirRepo for FakeRepos {
    fn upsert(
        &self,
        dir: &DirRef,
        parent_id: Option<Id>,
        fingerprint: i64,
        mtime_ns: i64,
        num_subdirs: u32,
        seen_at: i64,
    ) -> Result<DirRow> {
        let mut state = self.lock();
        let id = state.ensure_dir(dir)?;
        let row = state.dirs.get_mut(&id).ok_or(EngineError::NotFound)?;
        row.parent_id = parent_id;
        row.fingerprint = fingerprint;
        row.mtime_ns = mtime_ns;
        row.num_subdirs = num_subdirs;
        row.seen_at = seen_at;
        row.missing_since = None;
        row.unreadable_since = None;
        Ok(row.clone())
    }

    fn find(&self, dir: &DirRef) -> Result<Option<DirRow>> {
        let state = self.lock();
        Ok(state
            .dirs
            .values()
            .find(|d| d.library == dir.library && d.path == dir.abs_path)
            .cloned())
    }

    fn get(&self, id: Id) -> Result<Option<DirRow>> {
        Ok(self.lock().dirs.get(&id).cloned())
    }

    fn list(&self, library: Id) -> Result<Vec<DirRow>> {
        Ok(self
            .lock()
            .dirs
            .values()
            .filter(|d| d.library == library)
            .cloned()
            .collect())
    }

    fn mark_missing(&self, id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .dirs
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .missing_since = Some(at);
        Ok(())
    }

    fn mark_unreadable(&self, id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .dirs
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .unreadable_since = Some(at);
        Ok(())
    }

    fn delete(&self, id: Id) -> Result<()> {
        let mut state = self.lock();
        state.dirs.remove(&id).ok_or(EngineError::NotFound)?;
        let files: Vec<Id> = state
            .files
            .values()
            .filter(|f| f.dir_id == id)
            .map(|f| f.id)
            .collect();
        for file_id in files {
            state.remove_file(file_id);
        }
        for dir in state.dirs.values_mut().filter(|d| d.parent_id == Some(id)) {
            dir.parent_id = None;
        }
        Ok(())
    }
}

impl FileRepo for FakeRepos {
    fn find_by_dir_name(&self, dir_id: Id, name: &str) -> Result<Option<FileRow>> {
        let state = self.lock();
        Ok(state
            .files
            .values()
            .find(|f| f.dir_id == dir_id && f.name == name)
            .cloned())
    }

    fn find_by_inode(
        &self,
        library: Id,
        size: u64,
        mtime_ns: i64,
        inode: u64,
    ) -> Result<Vec<FileRow>> {
        let state = self.lock();
        Ok(state
            .files
            .values()
            .filter(|f| {
                f.size == size
                    && f.mtime_ns == mtime_ns
                    && f.inode == Some(inode)
                    && f.missing_since.is_some()
                    && state
                        .dirs
                        .get(&f.dir_id)
                        .is_some_and(|d| d.library == library)
            })
            .cloned()
            .collect())
    }

    fn get(&self, id: Id) -> Result<Option<FileRow>> {
        Ok(self.lock().files.get(&id).cloned())
    }

    fn list_dir(&self, dir_id: Id) -> Result<Vec<FileRow>> {
        Ok(self
            .lock()
            .files
            .values()
            .filter(|f| f.dir_id == dir_id)
            .cloned()
            .collect())
    }

    fn set_probe(&self, file_id: Id, info: Tier1Info) -> Result<()> {
        let mut state = self.lock();
        let file = state.files.get_mut(&file_id).ok_or(EngineError::NotFound)?;
        file.probe_tier = file.probe_tier.max(1);
        state.media.insert(file_id, info);
        Ok(())
    }

    fn media_info(&self, file_id: Id) -> Result<Option<Tier1Info>> {
        Ok(self.lock().media.get(&file_id).cloned())
    }

    fn mark_missing(&self, file_id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .files
            .get_mut(&file_id)
            .ok_or(EngineError::NotFound)?
            .missing_since = Some(at);
        Ok(())
    }

    fn mark_unreadable(&self, file_id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .files
            .get_mut(&file_id)
            .ok_or(EngineError::NotFound)?
            .unreadable_since = Some(at);
        Ok(())
    }

    fn delete(&self, file_id: Id) -> Result<()> {
        let mut state = self.lock();
        if !state.files.contains_key(&file_id) {
            return Err(EngineError::NotFound);
        }
        state.remove_file(file_id);
        Ok(())
    }
}

impl ItemRepo for FakeRepos {
    fn upsert_batch(&self, batch: Vec<ItemUpsert>) -> Result<Vec<Id>> {
        let mut state = self.lock();
        let snapshot = state.clone();
        let mut ids: Vec<Id> = Vec::with_capacity(batch.len());
        for (position, up) in batch.iter().enumerate() {
            match state.upsert_one(up, &ids, position) {
                Ok(id) => ids.push(id),
                Err(e) => {
                    *state = snapshot;
                    return Err(e);
                }
            }
        }
        Ok(ids)
    }

    fn by_id(&self, id: Id) -> Result<Option<ItemRow>> {
        let state = self.lock();
        Ok(state.resolve(id).and_then(|real| state.item_view(real)))
    }

    fn query(&self, query: &ItemQuery) -> Result<Page<ItemRow>> {
        if !query.genres.is_empty() {
            return Err(EngineError::invalid(
                "genres",
                "the fake repositories hold no genres",
            ));
        }
        let needs_user = query.is_played.is_some()
            || query.is_favorite.is_some()
            || query.is_resumable.is_some();
        if needs_user && query.user.is_none() {
            return Err(EngineError::invalid(
                "user",
                "played/favorite/resumable filters need a user",
            ));
        }
        let state = self.lock();
        let wanted_ids: Vec<Id> = query
            .ids
            .iter()
            .filter_map(|id| state.resolve(*id))
            .collect();
        let family: Option<Vec<Id>> = query.parent.map(|p| {
            if query.recursive {
                state.descendants(p)
            } else {
                state.children(p)
            }
        });
        let search = query.search.as_ref().map(|s| s.to_lowercase());
        let data_of = |item: &ItemRow| -> Option<&UserItemData> {
            query
                .user
                .and_then(|u| state.user_data.get(&(u, item.content_key.clone())))
        };
        let mut rows: Vec<&ItemRow> = state
            .items
            .values()
            .filter(|i| query.library.is_none_or(|l| i.library_id == l))
            .filter(|i| family.as_ref().is_none_or(|f| f.contains(&i.id)))
            .filter(|i| query.kinds.is_empty() || query.kinds.contains(&i.kind))
            .filter(|i| query.ids.is_empty() || wanted_ids.contains(&i.id))
            .filter(|i| query.years.is_empty() || i.year.is_some_and(|y| query.years.contains(&y)))
            .filter(|i| {
                // The real rule (ARCHITECTURE.md 2.2): under 3 characters a prefix of the sort
                // title (trigram search finds nothing there), otherwise a substring.
                search.as_ref().is_none_or(|s| {
                    if s.chars().count() < 3 {
                        i.sort_title.to_lowercase().starts_with(s.as_str())
                    } else {
                        i.title.to_lowercase().contains(s.as_str())
                            || i.original_title
                                .as_ref()
                                .is_some_and(|o| o.to_lowercase().contains(s.as_str()))
                    }
                })
            })
            .filter(|i| {
                query
                    .is_played
                    .is_none_or(|v| data_of(i).is_some_and(|d| d.played) == v)
            })
            .filter(|i| {
                query
                    .is_favorite
                    .is_none_or(|v| data_of(i).is_some_and(|d| d.is_favorite) == v)
            })
            .filter(|i| {
                query
                    .is_resumable
                    .is_none_or(|v| data_of(i).is_some_and(|d| d.position_ms > 0 && !d.played) == v)
            })
            .collect();

        let sort = if query.sort.is_empty() {
            vec![(SortField::SortName, SortOrder::Ascending)]
        } else {
            query.sort.clone()
        };
        rows.sort_by(|a, b| {
            let mut order = std::cmp::Ordering::Equal;
            for (field, direction) in &sort {
                let step = match field {
                    SortField::SortName => a
                        .sort_title
                        .to_lowercase()
                        .cmp(&b.sort_title.to_lowercase()),
                    SortField::DateCreated => a.added_at.cmp(&b.added_at),
                    SortField::PremiereDate => a.premiere_at.cmp(&b.premiere_at),
                    SortField::CommunityRating => a
                        .community_rating
                        .partial_cmp(&b.community_rating)
                        .unwrap_or(std::cmp::Ordering::Equal),
                    SortField::Runtime => a.runtime_ms.cmp(&b.runtime_ms),
                    SortField::PlayCount => data_of(a)
                        .map(|d| d.play_count)
                        .cmp(&data_of(b).map(|d| d.play_count)),
                    SortField::DatePlayed => data_of(a)
                        .and_then(|d| d.last_played_at)
                        .cmp(&data_of(b).and_then(|d| d.last_played_at)),
                };
                let step = if *direction == SortOrder::Descending {
                    step.reverse()
                } else {
                    step
                };
                order = order.then(step);
            }
            order.then(a.id.cmp(&b.id))
        });
        let total = rows.len() as u64;
        let limit = query.limit.min(ItemQuery::MAX_LIMIT) as usize;
        let items = rows
            .into_iter()
            .skip(query.start as usize)
            .take(limit)
            .filter_map(|i| state.item_view(i.id))
            .collect();
        Ok(Page {
            items,
            total: Some(total),
            start: query.start,
        })
    }

    fn find_by_logical_key(&self, library: Id, key: &str) -> Result<Vec<Candidate>> {
        let state = self.lock();
        Ok(state
            .items
            .values()
            .filter(|i| i.library_id == library && i.logical_key == key)
            .map(|i| Candidate {
                id: i.id,
                has_live_file: state.has_live_descendant_file(i.id),
            })
            .collect())
    }

    fn find_by_content_key(&self, key: &str) -> Result<Vec<Id>> {
        Ok(self
            .lock()
            .items
            .values()
            .filter(|i| i.content_key == key)
            .map(|i| i.id)
            .collect())
    }

    fn set_content_key(&self, id: Id, new_key: &str) -> Result<()> {
        if new_key.is_empty() {
            return Err(EngineError::invalid("content_key", "never empty"));
        }
        let mut state = self.lock();
        if !state.items.contains_key(&id) {
            return Err(EngineError::NotFound);
        }
        if new_key == id.to_string() {
            return Err(EngineError::invalid("content_key", "never the item id"));
        }
        for (item_id, old_key, new_item_key) in state.cascade(id, new_key) {
            if let Some(item) = state.items.get_mut(&item_id) {
                item.content_key = new_item_key.clone();
            }
            state.move_user_data(&old_key, &new_item_key);
        }
        Ok(())
    }

    fn children_counts(&self, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>> {
        let state = self.lock();
        Ok(parents
            .iter()
            .map(|id| {
                let counts = ChildCounts {
                    children: state.children(*id).len() as u32,
                    recursive: state.descendants(*id).len() as u32,
                };
                (*id, counts)
            })
            .collect())
    }

    fn mark_missing(&self, ids: &[Id], at: i64) -> Result<()> {
        let mut state = self.lock();
        if ids.iter().any(|id| !state.items.contains_key(id)) {
            return Err(EngineError::NotFound);
        }
        for id in ids {
            if let Some(item) = state.items.get_mut(id) {
                item.missing_since.get_or_insert(at);
            }
        }
        Ok(())
    }

    fn purge_missing_before(&self, at: i64) -> Result<u32> {
        let mut state = self.lock();
        let mut doomed: Vec<Id> = Vec::new();
        for item in state.items.values() {
            if item.missing_since.is_some_and(|m| m < at) {
                doomed.push(item.id);
                doomed.extend(state.descendants(item.id));
            }
        }
        doomed.sort();
        doomed.dedup();
        let files: Vec<Id> = state
            .files
            .values()
            .filter(|f| f.item_id.is_some_and(|i| doomed.contains(&i)))
            .map(|f| f.id)
            .collect();
        for file_id in files {
            state.remove_file(file_id);
        }
        for id in &doomed {
            state.items.remove(id);
        }
        state.provider_refs.retain(|r| !doomed.contains(&r.item_id));
        // `user_data` and redirects stay.
        Ok(doomed.len() as u32)
    }

    fn add_redirect(&self, old_id: Id, new_id: Id, _reason: &str, _at: i64) -> Result<()> {
        if old_id == new_id {
            return Err(EngineError::invalid(
                "redirect",
                "old and new id are the same",
            ));
        }
        self.lock().redirects.insert(old_id, new_id);
        Ok(())
    }
}

impl UserRepo for FakeRepos {
    fn create(&self, new: NewUser) -> Result<User> {
        let mut state = self.lock();
        if state
            .users
            .values()
            .any(|u| u.name.eq_ignore_ascii_case(&new.name))
        {
            return Err(EngineError::invalid("name", "a user with this name exists"));
        }
        let id = state.new_id();
        let user = User {
            id,
            name: new.name,
            password_hash: new.password_hash,
            auth_provider: "local".to_owned(),
            pin_hash: None,
            policy: new.policy,
            config: serde_json::Value::Object(serde_json::Map::new()),
            created_at: new.now,
            last_login_at: None,
            failed_logins: 0,
            locked_until: None,
        };
        state.users.insert(id, user.clone());
        Ok(user)
    }

    fn get(&self, id: Id) -> Result<Option<User>> {
        Ok(self.lock().users.get(&id).cloned())
    }

    fn by_name(&self, name: &str) -> Result<Option<User>> {
        Ok(self
            .lock()
            .users
            .values()
            .find(|u| u.name.eq_ignore_ascii_case(name))
            .cloned())
    }

    fn list(&self) -> Result<Vec<User>> {
        Ok(self.lock().users.values().cloned().collect())
    }

    fn set_policy(&self, id: Id, policy: Policy) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .policy = policy;
        Ok(())
    }

    fn set_password_hash(&self, id: Id, hash: Option<String>) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .password_hash = hash;
        Ok(())
    }

    fn record_login(&self, id: Id, success: bool, at: i64) -> Result<()> {
        let mut state = self.lock();
        let user = state.users.get_mut(&id).ok_or(EngineError::NotFound)?;
        if success {
            user.failed_logins = 0;
            user.last_login_at = Some(at);
        } else {
            user.failed_logins += 1;
        }
        Ok(())
    }

    fn set_locked_until(&self, id: Id, until: Option<i64>) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .locked_until = until;
        Ok(())
    }
}

impl DeviceRepo for FakeRepos {
    fn replace_on_login(&self, device: Device) -> Result<Device> {
        let mut state = self.lock();
        let replaced: Vec<Id> = state
            .devices
            .values()
            .filter(|d| d.user_id == device.user_id && d.device_id == device.device_id)
            .map(|d| d.id)
            .collect();
        for id in &replaced {
            state.devices.remove(id);
        }
        if state
            .devices
            .values()
            .any(|d| d.token_hash == device.token_hash)
        {
            return Err(EngineError::invalid(
                "token_hash",
                "token hash already in use",
            ));
        }
        state.devices.insert(device.id, device.clone());
        Ok(device)
    }

    fn by_token_hash(&self, token_hash: &str) -> Result<Option<Device>> {
        Ok(self
            .lock()
            .devices
            .values()
            .find(|d| d.token_hash == token_hash)
            .cloned())
    }

    fn touch(&self, id: Id, at: i64, ip: Option<&str>) -> Result<()> {
        let mut state = self.lock();
        let device = state.devices.get_mut(&id).ok_or(EngineError::NotFound)?;
        device.last_seen_at = at;
        if let Some(ip) = ip {
            device.last_ip = Some(ip.to_owned());
        }
        Ok(())
    }

    fn list_seen_since(&self, since: i64) -> Result<Vec<Device>> {
        Ok(self
            .lock()
            .devices
            .values()
            .filter(|d| d.last_seen_at >= since)
            .cloned()
            .collect())
    }

    fn delete(&self, id: Id) -> Result<()> {
        self.lock()
            .devices
            .remove(&id)
            .map(|_| ())
            .ok_or(EngineError::NotFound)
    }
}

impl UserItemDataRepo for FakeRepos {
    fn get(&self, user: Id, content_key: &str) -> Result<Option<UserItemData>> {
        Ok(self
            .lock()
            .user_data
            .get(&(user, content_key.to_owned()))
            .cloned())
    }

    fn set(&self, data: UserItemData) -> Result<()> {
        self.lock()
            .user_data
            .insert((data.user_id, data.content_key.clone()), data);
        Ok(())
    }

    fn get_many(&self, user: Id, content_keys: &[String]) -> Result<Vec<UserItemData>> {
        let state = self.lock();
        Ok(content_keys
            .iter()
            .filter_map(|k| state.user_data.get(&(user, k.clone())).cloned())
            .collect())
    }

    fn list_for_user(&self, user: Id) -> Result<Vec<UserItemData>> {
        Ok(self
            .lock()
            .user_data
            .values()
            .filter(|d| d.user_id == user)
            .cloned()
            .collect())
    }
}

impl JobRepo for FakeRepos {
    fn enqueue(&self, spec: JobSpec, now: i64) -> Result<Id> {
        let mut state = self.lock();
        let existing = state
            .jobs
            .values()
            .find(|j| j.spec.kind == spec.kind && j.spec.key == spec.key)
            .map(|j| j.id);
        if let Some(id) = existing {
            if let Some(job) = state.jobs.get_mut(&id) {
                match job.state {
                    JobState::Queued | JobState::Running => {
                        job.spec.priority = job.spec.priority.max(spec.priority);
                    }
                    JobState::Done | JobState::Failed => {
                        job.spec = spec;
                        job.state = JobState::Queued;
                        job.attempts = 0;
                        job.leased_until = None;
                        job.error = None;
                        job.finished_at = None;
                    }
                }
            }
            return Ok(id);
        }
        let id = state.new_id();
        state.jobs.insert(
            id,
            JobRow {
                id,
                spec,
                state: JobState::Queued,
                attempts: 0,
                leased_until: None,
                progress: serde_json::Value::Null,
                error: None,
                created_at: now,
                finished_at: None,
            },
        );
        Ok(id)
    }

    fn claim(&self, kind: JobKind, now: i64, lease_ms: i64) -> Result<Option<JobRow>> {
        let mut state = self.lock();
        let next = state
            .jobs
            .values()
            .filter(|j| {
                j.state == JobState::Queued
                    && j.spec.kind == kind
                    && j.spec.not_before.is_none_or(|t| t <= now)
            })
            .max_by(|a, b| a.spec.priority.cmp(&b.spec.priority).then(b.id.cmp(&a.id)))
            .map(|j| j.id);
        let Some(id) = next else { return Ok(None) };
        let job = state.jobs.get_mut(&id).ok_or(EngineError::NotFound)?;
        job.state = JobState::Running;
        job.attempts += 1;
        job.leased_until = Some(now + lease_ms);
        Ok(Some(job.clone()))
    }

    fn heartbeat(&self, id: Id, now: i64, lease_ms: i64) -> Result<()> {
        let mut state = self.lock();
        let job = state.jobs.get_mut(&id).ok_or(EngineError::NotFound)?;
        job.leased_until = Some(now + lease_ms);
        Ok(())
    }

    fn complete(&self, id: Id, now: i64) -> Result<()> {
        let mut state = self.lock();
        let job = state.jobs.get_mut(&id).ok_or(EngineError::NotFound)?;
        job.state = JobState::Done;
        job.leased_until = None;
        job.finished_at = Some(now);
        Ok(())
    }

    fn fail(&self, id: Id, error: &str, now: i64) -> Result<()> {
        let mut state = self.lock();
        let job = state.jobs.get_mut(&id).ok_or(EngineError::NotFound)?;
        job.error = Some(error.to_owned());
        job.leased_until = None;
        if job.attempts >= MAX_ATTEMPTS {
            job.state = JobState::Failed;
            job.finished_at = Some(now);
        } else {
            job.state = JobState::Queued;
        }
        Ok(())
    }

    fn get(&self, id: Id) -> Result<Option<JobRow>> {
        Ok(self.lock().jobs.get(&id).cloned())
    }

    fn requeue_expired(&self, now: i64) -> Result<u32> {
        let mut state = self.lock();
        let mut count = 0;
        for job in state.jobs.values_mut() {
            if job.state == JobState::Running && job.leased_until.is_some_and(|t| t < now) {
                job.state = JobState::Queued;
                job.leased_until = None;
                count += 1;
            }
        }
        Ok(count)
    }
}

impl SettingRepo for FakeRepos {
    fn get(&self, key: &str) -> Result<Option<serde_json::Value>> {
        Ok(self.lock().settings.get(key).cloned())
    }

    fn set(&self, key: &str, value: serde_json::Value, _now: i64) -> Result<()> {
        self.lock().settings.insert(key.to_owned(), value);
        Ok(())
    }

    fn list(&self) -> Result<Vec<(String, serde_json::Value)>> {
        Ok(self
            .lock()
            .settings
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect())
    }
}

impl ImageRepo for FakeRepos {
    fn set(&self, image: ImageRow) -> Result<()> {
        let mut state = self.lock();
        state.images.retain(|i| {
            !(i.owner == image.owner
                && i.owner_id == image.owner_id
                && i.kind == image.kind
                && i.idx == image.idx)
        });
        state.images.push(image);
        Ok(())
    }

    fn list(&self, owner: ImageOwner, owner_id: Id) -> Result<Vec<ImageRow>> {
        Ok(self
            .lock()
            .images
            .iter()
            .filter(|i| i.owner == owner && i.owner_id == owner_id)
            .cloned()
            .collect())
    }

    fn delete_for_owner(&self, owner: ImageOwner, owner_id: Id) -> Result<()> {
        self.lock()
            .images
            .retain(|i| !(i.owner == owner && i.owner_id == owner_id));
        Ok(())
    }
}

impl ProviderRefRepo for FakeRepos {
    fn set(&self, reference: ProviderRef) -> Result<()> {
        let mut state = self.lock();
        state
            .provider_refs
            .retain(|r| !(r.item_id == reference.item_id && r.provider == reference.provider));
        state.provider_refs.push(reference);
        Ok(())
    }

    fn list(&self, item: Id) -> Result<Vec<ProviderRef>> {
        Ok(self
            .lock()
            .provider_refs
            .iter()
            .filter(|r| r.item_id == item)
            .cloned()
            .collect())
    }

    fn find(&self, provider: Provider, external_id: &str) -> Result<Vec<Id>> {
        Ok(self
            .lock()
            .provider_refs
            .iter()
            .filter(|r| r.provider == provider && r.external_id == external_id)
            .map(|r| r.item_id)
            .collect())
    }
}
