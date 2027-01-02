//! In-memory repositories with the same rules as `engine-db` (ARCHITECTURE.md 2.2, 4, 7.1):
//! ids are never computed from keys, a file belongs to one item per library, `dir` rows are per
//! library, `logical_key` is not unique, user data hangs on `content_key`, a key change cascades,
//! roots may not overlap, unknown ids resolve through redirects. A failed batch changes nothing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use engine_domain::missing::{missing_changed, missing_stamp, scan_running};
use engine_domain::roots::{rewrite_prefix, validate_roots};
use engine_domain::{
    ApiKey, ApiKeyRepo, Candidate, ChildCounts, Device, DeviceRepo, DirRef, DirRepo, DirRow,
    EngineError, FileRepo, FileRow, Id, ImageOwner, ImageRepo, ImageRow, ItemKind, ItemQuery,
    ItemRepo, ItemRow, ItemUpsert, JobKind, JobRepo, JobRow, JobSpec, JobState, Known, Library,
    LibraryRepo, MissingTitle, MissingTitles, NewLibrary, NewUser, Page, ParentRef, PlayEvent,
    PlayEventRepo, Policy, Provider, ProviderRef, ProviderRefRepo, Result, RootChange, ScanState,
    SeriesStatus, SettingRepo, SortField, SortOrder, SyncBatch, SyncChange, SyncPos, SyncRepo,
    Tier1Info, User, UserItemData, UserItemDataRepo, UserRepo,
};

const MAX_ATTEMPTS: u32 = 5;

/// A title of its own: neither holds only others nor hangs on one.
fn is_title(kind: ItemKind) -> bool {
    !kind.is_container() && kind != ItemKind::Extra
}

/// All repository traits over one shared in-memory state. Clone it freely: clones share state.
#[derive(Clone)]
pub struct FakeRepos {
    state: Arc<Mutex<State>>,
}

#[derive(Clone)]
struct State {
    counter: u128,
    heard: std::collections::BTreeSet<(Id, String, i64)>,
    dismissed: BTreeMap<(Id, String), i64>,
    /// Rows handed out by `ItemRepo::query`.
    listed: usize,
    now: i64,
    libraries: BTreeMap<Id, Library>,
    closed: Vec<PathBuf>,
    dirs: BTreeMap<Id, DirRow>,
    files: BTreeMap<Id, FileRow>,
    media: BTreeMap<Id, Tier1Info>,
    /// Items without `files` and `provider_ids` (filled on read).
    items: BTreeMap<Id, ItemRow>,
    provider_refs: Vec<ProviderRef>,
    redirects: HashMap<Id, Id>,
    users: BTreeMap<Id, User>,
    /// alias -> user
    user_aliases: BTreeMap<Id, Id>,
    devices: BTreeMap<Id, Device>,
    known: BTreeMap<(Id, &'static str, String), i64>,
    api_keys: BTreeMap<Id, ApiKey>,
    play_events: Vec<PlayEvent>,
    /// (user, artist) -> day the follow started.
    follows: BTreeMap<(Id, Id), i64>,
    activity: Vec<engine_domain::ActivityEntry>,
    user_data: BTreeMap<(Id, String), UserItemData>,
    jobs: BTreeMap<Id, JobRow>,
    settings: BTreeMap<String, serde_json::Value>,
    invites: Vec<engine_domain::Invite>,
    music_requests: Vec<engine_domain::music_requests::MusicRequest>,
    images: Vec<ImageRow>,
    /// Genres per item, set by tests with `set_genres`.
    genres: HashMap<Id, Vec<String>>,
    /// Tags per item, set by tests with `set_tags`.
    tags: HashMap<Id, Vec<String>>,
    /// State per series, set by tests with `set_series_status`.
    series_status: HashMap<Id, SeriesStatus>,
    /// Members per collection, told by [`crate::FakeCollections`].
    boxes: BTreeMap<Id, Vec<Id>>,
    /// Chapter marks per file, as stored (no ordering: the real store's order is the caller's concern).
    chapters: HashMap<Id, Vec<(i64, Option<String>)>>,
    book_meta: HashMap<Id, engine_domain::BookMeta>,
    /// Tracks the scan marked as having lyrics (sidecar or embedded).
    has_lyrics: HashSet<Id>,
    /// Cue sheet tracks: item to (file, offset, duration).
    cue: HashMap<Id, engine_domain::CueTrack>,
    /// Playlist files of music libraries: (library, list).
    tree_playlists: Vec<(Id, engine_domain::TreePlaylist)>,
    /// Global monotonic revision; `item.rev`, `library.rev` and `user_rev` come from it.
    rev: u64,
    generation: u64,
    /// Tombstones below this seq are gone (clients with an older cursor must resync).
    horizon: u64,
    user_rev: BTreeMap<(Id, String), u64>,
    sync_epoch: BTreeMap<Id, u32>,
    tombstones: Vec<(u64, Tombstone)>,
}

#[derive(Clone)]
enum Tombstone {
    Item { id: Id, library: Id },
    Library { id: Id },
}

impl State {
    fn next_rev(&mut self) -> u64 {
        self.rev += 1;
        self.rev
    }

    /// A new rev for the item and for every ancestor (a child came, went or changed).
    fn touch_item(&mut self, id: Id) {
        let mut current = Some(id);
        for _ in 0..8 {
            let Some(item_id) = current else { break };
            let rev = self.next_rev();
            let Some(item) = self.items.get_mut(&item_id) else {
                break;
            };
            item.rev = rev;
            current = item.parent_id;
        }
    }

    fn touch_library(&mut self, id: Id) {
        let rev = self.next_rev();
        if let Some(l) = self.libraries.get_mut(&id) {
            l.rev = rev;
        }
    }

    fn touch_file_item(&mut self, file_id: Id) {
        if let Some(item) = self.files.get(&file_id).and_then(|f| f.item_id) {
            self.touch_item(item);
        }
    }

    /// Removes an item row for good: tombstone, and its parent gets a new rev.
    fn drop_item(&mut self, id: Id) {
        let Some(item) = self.items.remove(&id) else {
            return;
        };
        let rev = self.next_rev();
        self.tombstones.push((
            rev,
            Tombstone::Item {
                id,
                library: item.library_id,
            },
        ));
        if let Some(parent) = item.parent_id {
            self.touch_item(parent);
        }
    }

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

    /// The artist tag of a track's file when it is not just the album artist (what the search
    /// index of the real store holds).
    /// When the newest episode of a series that is still there came; of anything else its own date.
    fn newest_content(&self, i: &ItemRow) -> i64 {
        let above = |e: &ItemRow| self.items.get(&e.parent_id?)?.parent_id;
        self.items
            .values()
            .filter(|e| e.kind == ItemKind::Episode && e.missing_since.is_none())
            .filter(|e| i.kind == ItemKind::Series && above(e) == Some(i.id))
            .map(|e| e.added_at)
            .max()
            .unwrap_or(i.added_at)
    }

    fn guest_tag(&self, track: &ItemRow) -> Option<String> {
        let tag = self
            .files
            .values()
            .filter(|f| {
                f.item_id == Some(track.id)
                    && f.kind == engine_domain::FileKind::Audio
                    && f.missing_since.is_none()
            })
            .find_map(|f| self.media.get(&f.id)?.tags.as_ref()?.artist.clone())?;
        let album = track.parent_id.and_then(|p| self.items.get(&p));
        let artist = album
            .and_then(|a| a.parent_id)
            .and_then(|p| self.items.get(&p));
        let same = artist.is_some_and(|a| a.title.eq_ignore_ascii_case(&tag));
        let low = tag.to_lowercase();
        let several = low.contains(';') || low.contains(" feat") || low.contains(" ft");
        (!same || several).then_some(tag)
    }

    fn item_view(&self, id: Id) -> Option<ItemRow> {
        let mut row = self.items.get(&id)?.clone();
        row.files = self
            .files
            .values()
            .filter(|f| {
                f.item_id == Some(id) || self.cue.get(&id).is_some_and(|c| c.file_id == f.id)
            })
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

    /// Same rules as `push_filter` of the SQL store.
    fn passes(
        &self,
        i: &ItemRow,
        f: &engine_domain::ItemFilter,
        by_episodes: bool,
        data: Option<&UserItemData>,
    ) -> bool {
        use engine_domain::{LIKED_RATING, Resolution, StreamKind, fold_name};
        let name = fold_name(&i.sort_title);
        let of = |season: bool| {
            let n = i.numbers?;
            match i.kind {
                ItemKind::Season => (!season).then_some(n.season)?,
                ItemKind::Episode | ItemKind::Track => {
                    if season {
                        n.season
                    } else {
                        n.episode
                    }
                }
                _ => None,
            }
        };
        let episode_of = |e: Id| {
            let up = |x: Id| self.items.get(&x).and_then(|x| x.parent_id);
            self.items
                .get(&e)
                .is_some_and(|e| e.kind == ItemKind::Episode)
                && (up(e) == Some(i.id) || up(e).and_then(up) == Some(i.id))
        };
        let streams = |kind: StreamKind| {
            let shared = by_episodes && i.kind == ItemKind::Series && kind != StreamKind::Subtitle;
            self.files
                .values()
                .filter(move |f| {
                    f.item_id == Some(i.id) || (shared && f.item_id.is_some_and(episode_of))
                })
                .filter(|f| f.missing_since.is_none())
                .filter_map(|f| self.media.get(&f.id))
                .flat_map(|m| &m.streams)
                .filter(move |s| s.kind == Some(kind))
        };
        let below = |group: &[Id]| {
            let mut up = i.parent_id;
            while let Some(p) = up {
                if group.contains(&p) {
                    return true;
                }
                up = self.items.get(&p).and_then(|x| x.parent_id);
            }
            false
        };
        let has_tag = |t: &String| {
            let t = t.trim().to_lowercase();
            self.tags
                .get(&i.id)
                .is_some_and(|have| have.iter().any(|h| h.trim().to_lowercase() == t))
        };
        let rating = i.official_rating.as_deref().filter(|r| !r.is_empty());
        !f.exclude_kinds.contains(&i.kind)
            && !f.exclude_ids.contains(&i.id)
            && (f.provider_ids.is_empty()
                || self.provider_refs.iter().any(|r| {
                    let of = |(p, n): &(Provider, String)| *p == r.provider && *n == r.external_id;
                    r.item_id == i.id && f.provider_ids.iter().any(of)
                }))
            && f.among.as_ref().is_none_or(|a| a.contains(&i.id))
            && f.below.iter().all(|g| below(g))
            && f.name_starts_with
                .as_ref()
                .is_none_or(|n| name.starts_with(&fold_name(n)))
            && f.name_from.as_ref().is_none_or(|n| name >= fold_name(n))
            && f.name_before.as_ref().is_none_or(|n| name < fold_name(n))
            && f.parent_number.is_none_or(|n| of(true) == Some(n))
            && f.number.is_none_or(|n| of(false) == Some(n))
            && (f.tags.is_empty() || f.tags.iter().any(has_tag))
            && (f.official_ratings.is_empty()
                || rating.is_some_and(|r| f.official_ratings.iter().any(|w| w == r)))
            && f.has_official_rating.is_none_or(|v| rating.is_some() == v)
            && f.min_community_rating
                .is_none_or(|v| i.community_rating.is_some_and(|r| r >= v))
            && f.min_critic_rating
                .is_none_or(|v| i.critic_rating.is_some_and(|r| f64::from(r) >= v))
            && f.premiere_from
                .is_none_or(|v| i.premiere_at.is_some_and(|p| p >= v))
            && f.premiere_to
                .is_none_or(|v| i.premiere_at.is_some_and(|p| p <= v))
            && f.has_subtitles
                .is_none_or(|v| streams(StreamKind::Subtitle).next().is_some() == v)
            && (f.resolutions.is_empty()
                || streams(StreamKind::Video)
                    .filter_map(|s| Some(Resolution::of(s.width?, s.height?)))
                    .any(|r| f.resolutions.contains(&r)))
            && (f.audio.is_empty()
                || streams(StreamKind::Audio).any(|s| {
                    let code = s.language.as_deref().map(str::to_lowercase);
                    code.is_some_and(|c| f.audio.contains(&c))
                }))
            && f.is_liked.is_none_or(|v| {
                data.is_some_and(|d| d.is_favorite || d.rating.is_some_and(|r| r >= LIKED_RATING))
                    == v
            })
            && (f.series_status.is_empty()
                || i.kind == ItemKind::Series
                    && self
                        .series_status
                        .get(&i.id)
                        .is_some_and(|s| f.series_status.contains(s)))
    }

    /// The runtime an item shows, by the same rule as the SQL store.
    fn length_of(&self, i: &ItemRow) -> Option<i64> {
        let of = |item: Id, parts: bool| {
            let mut files: Vec<&FileRow> = self
                .files
                .values()
                .filter(|f| f.item_id == Some(item) && f.missing_since.is_none())
                .filter(|f| !parts || f.part_no.is_some())
                .collect();
            files.sort_by(|a, b| a.name.cmp(&b.name));
            files
                .into_iter()
                .filter_map(|f| self.media.get(&f.id)?.duration_ms.filter(|d| *d > 0))
                .collect::<Vec<i64>>()
        };
        let sum = |all: Vec<i64>| (!all.is_empty()).then(|| all.iter().sum());
        sum(of(i.id, true))
            .or_else(|| of(i.id, false).first().copied())
            .or_else(|| {
                let tracks = self
                    .items
                    .values()
                    .filter(|t| i.kind == ItemKind::Album && t.parent_id == Some(i.id));
                sum(tracks.flat_map(|t| of(t.id, false)).collect())
            })
            .or(i.runtime_ms)
    }

    /// The sort name of the nearest item of `kind` above `i`.
    fn name_above(&self, i: &ItemRow, kind: ItemKind) -> Option<String> {
        let mut up = i.parent_id;
        while let Some(p) = up.and_then(|p| self.items.get(&p)) {
            if p.kind == kind {
                return Some(p.sort_title.to_lowercase());
            }
            up = p.parent_id;
        }
        None
    }

    fn children(&self, id: Id) -> Vec<Id> {
        self.items
            .values()
            .filter(|i| i.parent_id == Some(id))
            .map(|i| i.id)
            .collect()
    }

    /// Tags of an item and its two nearest ancestors.
    fn inherited_tags(&self, id: Id) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = Some(id);
        for _ in 0..3 {
            let Some(i) = at else { break };
            out.extend(self.tags.get(&i).cloned().unwrap_or_default());
            at = self.items.get(&i).and_then(|r| r.parent_id);
        }
        out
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

    /// Every entry missing since before `at` with everything in it, in the order of the ids. A
    /// container that still holds something visible is not one of them, and without `shells`
    /// neither is one that holds no title at all.
    fn gone(&self, library: Option<Id>, at: i64, shells: bool) -> Vec<Id> {
        let mut out: Vec<Id> = Vec::new();
        let old = |i: &&ItemRow| {
            library.is_none_or(|l| i.library_id == l) && i.missing_since.is_some_and(|m| m < at)
        };
        for item in self.items.values().filter(old) {
            let family = self.descendants(item.id);
            let visible = |i: &Id| {
                let x = &self.items[i];
                x.missing_since.is_none() && x.kind != ItemKind::Extra
            };
            let title = |i: &Id| is_title(self.items[i].kind);
            let lost = shells || title(&item.id) || family.iter().any(title);
            if lost && !family.iter().any(visible) {
                out.push(item.id);
                out.extend(family);
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn purge_missing(&mut self, library: Option<Id>, at: i64, shells: bool) -> u32 {
        let doomed = self.gone(library, at, shells);
        let files: Vec<Id> = self
            .files
            .values()
            .filter(|f| f.item_id.is_some_and(|i| doomed.contains(&i)))
            .map(|f| f.id)
            .collect();
        for file_id in files {
            self.remove_file(file_id);
        }
        for id in &doomed {
            self.drop_item(*id);
        }
        self.provider_refs.retain(|r| !doomed.contains(&r.item_id));
        // `user_data` and redirects stay.
        doomed.len() as u32
    }

    fn missing_titles(&self, library: Id) -> MissingTitles {
        let gone = self.gone(Some(library), i64::MAX, false);
        let part = |i: &Id| is_title(self.items[i].kind);
        let by_hand = |i: &Id| {
            !self.items[i].locked_fields.is_empty()
                || (self.provider_refs.iter()).any(|r| r.item_id == *i && r.confidence >= Some(1.0))
                || (self.images.iter())
                    .any(|m| m.owner == ImageOwner::Item && m.owner_id == *i && m.source == "user")
        };
        let within = |item: &ItemRow| {
            let mut up = item.parent_id;
            while let Some(p) = up.and_then(|p| self.items.get(&p)) {
                if !matches!(p.kind, ItemKind::Season | ItemKind::Episode) {
                    return Some(p.title.clone());
                }
                up = p.parent_id;
            }
            None
        };
        let mut tops: Vec<&ItemRow> = gone
            .iter()
            .map(|i| &self.items[i])
            .filter(|i| i.parent_id.is_none_or(|p| !gone.contains(&p)))
            .collect();
        tops.sort_by(|a, b| {
            (b.missing_since, &a.sort_title, a.id).cmp(&(a.missing_since, &b.sort_title, b.id))
        });
        MissingTitles {
            total: tops.len() as u32,
            stamp: missing_stamp(gone.iter().map(|i| (*i, self.items[i].missing_since))),
            titles: tops
                .into_iter()
                .map(|i| {
                    let family = self.descendants(i.id);
                    MissingTitle {
                        id: i.id,
                        kind: i.kind,
                        title: i.title.clone(),
                        year: i.year,
                        within: within(i),
                        missing_since: i.missing_since.unwrap_or_default(),
                        parts: family.iter().filter(|x| part(x)).count() as u32,
                        edited: by_hand(&i.id) || family.iter().any(by_hand),
                        collected: (self.boxes.values().flatten())
                            .any(|m| *m == i.id || family.contains(m)),
                    }
                })
                .collect(),
        }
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
        self.touch_library(id);
        self.library(id).cloned()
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
        let known = previous.is_some();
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
            rev: 0,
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
        // Like the real store: `added_at` follows the oldest file date and never moves forward, and
        // every container above takes the earliest of its content.
        if let Some(at) = up.files.iter().filter_map(|f| f.created_ms).min() {
            if let Some(item) = self.items.get_mut(&id) {
                item.added_at = if known { item.added_at.min(at) } else { at };
            }
            let mut up_id = self.items.get(&id).and_then(|i| i.parent_id);
            while let Some(p) = up_id {
                let Some(parent) = self.items.get_mut(&p) else {
                    break;
                };
                parent.added_at = parent.added_at.min(at);
                up_id = parent.parent_id;
            }
        }
        self.touch_item(id);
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
            let Some(mut row) = self.user_data.remove(&(user, key.clone())) else {
                continue;
            };
            self.user_rev.remove(&(user, key));
            row.content_key = new_key.to_owned();
            let slot = (user, new_key.to_owned());
            if let Some(existing) = self.user_data.get(&slot) {
                // A clash merges: flags ORed, larger count, the rest from the newer side.
                let (n, o) = if newer(&row, existing) {
                    (row.clone(), existing.clone())
                } else {
                    (existing.clone(), row.clone())
                };
                row = UserItemData {
                    user_id: user,
                    content_key: new_key.to_owned(),
                    played: n.played || o.played,
                    play_count: n.play_count.max(o.play_count),
                    position_ms: n.position_ms,
                    position_file: n.position_file,
                    is_favorite: n.is_favorite || o.is_favorite,
                    favorited_at: n.favorited_at.max(o.favorited_at),
                    rating: n.rating.or(o.rating),
                    last_played_at: n.last_played_at.or(o.last_played_at),
                    updated_at: n.updated_at.max(o.updated_at),
                };
            }
            let rev = self.next_rev();
            self.user_rev.insert(slot.clone(), rev);
            self.user_data.insert(slot, row);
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
    /// See [`LibraryRepo::closed_folders`].
    pub fn close_folder(&self, folder: PathBuf) {
        self.lock().closed.push(folder);
    }

    pub fn new() -> Self {
        FakeRepos {
            state: Arc::new(Mutex::new(State {
                heard: std::collections::BTreeSet::new(),
                dismissed: BTreeMap::new(),
                counter: 0x1000,
                listed: 0,
                now: 1_000_000,
                libraries: BTreeMap::new(),
                closed: Vec::new(),
                dirs: BTreeMap::new(),
                files: BTreeMap::new(),
                media: BTreeMap::new(),
                items: BTreeMap::new(),
                provider_refs: Vec::new(),
                redirects: HashMap::new(),
                users: BTreeMap::new(),
                user_aliases: BTreeMap::new(),
                devices: BTreeMap::new(),
                known: BTreeMap::new(),
                api_keys: BTreeMap::new(),
                play_events: Vec::new(),
                follows: BTreeMap::new(),
                activity: Vec::new(),
                user_data: BTreeMap::new(),
                jobs: BTreeMap::new(),
                settings: BTreeMap::new(),
                invites: Vec::new(),
                music_requests: Vec::new(),
                images: Vec::new(),
                genres: HashMap::new(),
                tags: HashMap::new(),
                series_status: HashMap::new(),
                boxes: BTreeMap::new(),
                chapters: HashMap::new(),
                book_meta: HashMap::new(),
                has_lyrics: HashSet::new(),
                cue: HashMap::new(),
                tree_playlists: Vec::new(),
                rev: 0,
                generation: 1,
                horizon: 0,
                user_rev: BTreeMap::new(),
                sync_epoch: BTreeMap::new(),
                tombstones: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Gives an item genres, for queries with a genre filter (the fake holds nothing else).
    pub fn set_genres(&self, item: Id, genres: &[&str]) {
        self.lock()
            .genres
            .insert(item, genres.iter().map(|g| (*g).to_owned()).collect());
    }

    /// Gives an item tags (the parental tag rules read them; a season's or series' tags apply to
    /// everything below).
    pub fn set_tags(&self, item: Id, tags: &[&str]) {
        self.lock()
            .tags
            .insert(item, tags.iter().map(|g| (*g).to_owned()).collect());
    }

    /// Says whether a series still runs.
    pub fn set_series_status(&self, item: Id, status: SeriesStatus) {
        self.lock().series_status.insert(item, status);
    }

    pub(crate) fn series_status(&self, item: Id) -> Option<SeriesStatus> {
        self.lock().series_status.get(&item).copied()
    }

    /// The members of a collection, for lists that fold them.
    pub fn set_box(&self, collection: Id, members: Vec<Id>) {
        self.lock().boxes.insert(collection, members);
    }

    /// Test helper: rewrites the logical key of an item, to stand in for a library scanned by an
    /// older engine (keys built by an older rule).
    pub fn set_logical_key(&self, id: Id, key: &str) {
        if let Some(i) = self.lock().items.get_mut(&id) {
            i.logical_key = key.to_owned();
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

    /// The current global revision (every synced write raises it).
    pub fn current_rev(&self) -> u64 {
        self.lock().rev
    }

    /// Test helper for a metadata write: sets the official rating of an item (new rev).
    pub fn set_official_rating(&self, id: Id, rating: Option<&str>) -> Result<()> {
        let mut state = self.lock();
        state
            .items
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .official_rating = rating.map(str::to_owned);
        state.touch_item(id);
        Ok(())
    }

    /// Test helper for a metadata write: changes any field of an item (new rev).
    pub fn rows_listed(&self) -> usize {
        self.lock().listed
    }

    /// Test helper: changes a stored row.
    pub fn edit_item(&self, id: Id, change: impl FnOnce(&mut ItemRow)) -> Result<()> {
        let mut state = self.lock();
        change(state.items.get_mut(&id).ok_or(EngineError::NotFound)?);
        state.touch_item(id);
        Ok(())
    }

    /// Test helper for a metadata write: sets the overview of an item (new rev).
    pub fn set_overview(&self, id: Id, text: Option<&str>) -> Result<()> {
        let mut state = self.lock();
        state
            .items
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .overview = text.map(str::to_owned);
        state.touch_item(id);
        Ok(())
    }

    /// Test helper: a restore or import starts a new generation; old cursors expire.
    pub fn new_generation(&self) {
        self.lock().generation += 1;
    }

    /// Test helper: the tombstone cleanup job; cursors below the current rev expire.
    pub fn expire_tombstones(&self) {
        let mut state = self.lock();
        state.horizon = state.rev;
        state.tombstones.clear();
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
            kind_chosen: false,
            created_at: new.now,
            last_scan_at: None,
            state: ScanState::Idle,
            options: Default::default(),
            rev: 0,
        };
        state.libraries.insert(id, library);
        state.touch_library(id);
        state.library(id).cloned()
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

    fn closed_folders(&self) -> Result<Vec<PathBuf>> {
        Ok(self.lock().closed.clone())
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
        let rev = state.next_rev();
        state.tombstones.push((rev, Tombstone::Library { id }));
        Ok(())
    }

    fn set_state(&self, id: Id, scan_state: &ScanState) -> Result<()> {
        let mut state = self.lock();
        state
            .libraries
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .state = scan_state.clone();
        state.touch_library(id);
        Ok(())
    }

    fn set_last_scan(&self, id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .libraries
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .last_scan_at = Some(at);
        state.touch_library(id);
        Ok(())
    }

    fn set_scan_rules(&self, id: Id, version: u32) -> Result<()> {
        let mut state = self.lock();
        let lib = state.libraries.get_mut(&id).ok_or(EngineError::NotFound)?;
        if lib.scan_rule_version != version {
            lib.scan_rule_version = version;
            for d in state
                .dirs
                .values_mut()
                .filter(|d| d.library == id && d.fingerprint != 0)
            {
                d.fingerprint = if version == 0 {
                    0
                } else {
                    engine_domain::READ_BY_OLDER_RULES
                };
            }
            state.touch_library(id);
        }
        Ok(())
    }

    fn set_kind(&self, id: Id, kind: engine_domain::LibraryKind) -> Result<()> {
        let mut state = self.lock();
        let lib = state.libraries.get_mut(&id).ok_or(EngineError::NotFound)?;
        if lib.kind != kind {
            lib.kind = kind;
            for d in state.dirs.values_mut().filter(|d| d.library == id) {
                d.fingerprint = 0;
            }
            state.touch_library(id);
        }
        Ok(())
    }

    fn rename(&self, id: Id, name: &str) -> Result<Library> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EngineError::invalid("name", "a library needs a name"));
        }
        let mut state = self.lock();
        let same = |l: &Library| l.id != id && l.name.to_lowercase() == name.to_lowercase();
        if state.libraries.values().any(same) {
            return Err(EngineError::invalid(
                "name",
                "a library with this name exists",
            ));
        }
        let lib = state.libraries.get_mut(&id).ok_or(EngineError::NotFound)?;
        if lib.name != name {
            lib.kind_chosen |= engine_domain::LibraryKind::from_name(&lib.name).is_some();
            name.clone_into(&mut lib.name);
            state.touch_library(id);
        }
        state.library(id).cloned()
    }

    fn save_choices(
        &self,
        new: Vec<NewLibrary>,
        retype: Vec<(Id, engine_domain::LibraryKind)>,
    ) -> Result<Vec<Id>> {
        // Check everything first, then change: like the one transaction of the real store.
        for n in &new {
            if n.name.trim().is_empty() {
                return Err(EngineError::invalid("name", "a library needs a name"));
            }
            validate_roots(&n.roots)?;
        }
        {
            let state = self.lock();
            for (id, _) in &retype {
                state.libraries.get(id).ok_or(EngineError::NotFound)?;
            }
        }
        let mut created = Vec::with_capacity(new.len());
        for n in new {
            created.push(LibraryRepo::create(self, n)?.id);
        }
        for (id, kind) in &retype {
            LibraryRepo::set_kind(self, *id, *kind)?;
        }
        let mut state = self.lock();
        for id in created.iter().chain(retype.iter().map(|(id, _)| id)) {
            let lib = state.libraries.get_mut(id).ok_or(EngineError::NotFound)?;
            if !lib.kind_chosen {
                lib.kind_chosen = true;
                state.touch_library(*id);
            }
        }
        Ok(created)
    }

    fn set_options(
        &self,
        id: Id,
        language: Option<String>,
        country: Option<String>,
        options: engine_domain::LibraryOptions,
    ) -> Result<Library> {
        let mut state = self.lock();
        let lib = state.libraries.get_mut(&id).ok_or(EngineError::NotFound)?;
        lib.language = language;
        lib.country = country;
        lib.options = options;
        state.touch_library(id);
        state.library(id).cloned()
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
        state.touch_file_item(file_id);
        Ok(())
    }

    fn media_info(&self, file_id: Id) -> Result<Option<Tier1Info>> {
        Ok(self.lock().media.get(&file_id).cloned())
    }

    fn chapters(&self, file_id: Id) -> Result<Vec<(i64, Option<String>)>> {
        Ok(self
            .lock()
            .chapters
            .get(&file_id)
            .cloned()
            .unwrap_or_default())
    }

    fn set_chapters(&self, file_id: Id, chapters: &[(i64, Option<String>)]) -> Result<()> {
        self.lock().chapters.insert(file_id, chapters.to_vec());
        Ok(())
    }

    fn needing_probe(
        &self,
        library: Id,
        frame_grabs: bool,
        limit: u32,
    ) -> Result<Vec<(PathBuf, String)>> {
        let state = self.lock();
        Ok(state
            .files
            .values()
            .filter(|f| {
                f.kind == engine_domain::FileKind::Video
                    && f.missing_since.is_none()
                    && f.unreadable_since.is_none()
                    && f.item_id.is_some_and(|item| {
                        f.probe_tier == 0
                            || (frame_grabs
                                && !state.images.iter().any(|i| {
                                    i.owner == ImageOwner::Item
                                        && i.owner_id == item
                                        && i.kind == "primary"
                                }))
                    })
            })
            .filter_map(|f| {
                let d = state.dirs.get(&f.dir_id)?;
                (d.library == library && d.missing_since.is_none() && d.unreadable_since.is_none())
                    .then(|| (d.path.clone(), f.name.clone()))
            })
            .take(limit as usize)
            .collect())
    }

    fn needing_cover(&self, library: Id, limit: u32) -> Result<Vec<(PathBuf, String)>> {
        let state = self.lock();
        Ok(state
            .files
            .values()
            .filter(|f| {
                f.kind == engine_domain::FileKind::Audio
                    && f.probe_tier >= 1
                    && f.missing_since.is_none()
                    && f.unreadable_since.is_none()
                    && f.item_id.is_some_and(|item| {
                        let parent = state.items.get(&item).and_then(|r| r.parent_id);
                        !state.images.iter().any(|i| {
                            i.owner == ImageOwner::Item
                                && (i.owner_id == item || Some(i.owner_id) == parent)
                                && matches!(i.kind.as_str(), "primary" | "poster")
                        })
                    })
            })
            .filter_map(|f| {
                let d = state.dirs.get(&f.dir_id)?;
                (d.library == library && d.missing_since.is_none() && d.unreadable_since.is_none())
                    .then(|| (d.path.clone(), f.name.clone()))
            })
            .take(limit as usize)
            .collect())
    }

    fn mark_missing(&self, file_id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .files
            .get_mut(&file_id)
            .ok_or(EngineError::NotFound)?
            .missing_since = Some(at);
        state.touch_file_item(file_id);
        Ok(())
    }

    fn mark_unreadable(&self, file_id: Id, at: i64) -> Result<()> {
        let mut state = self.lock();
        state
            .files
            .get_mut(&file_id)
            .ok_or(EngineError::NotFound)?
            .unreadable_since = Some(at);
        state.touch_file_item(file_id);
        Ok(())
    }

    fn retry_unreadable(&self, file_ids: &[Id]) -> Result<()> {
        let mut state = self.lock();
        for id in file_ids {
            let Some(f) = state.files.get_mut(id) else {
                continue;
            };
            if f.unreadable_since.take().is_some() {
                f.probe_tier = 0;
                state.touch_file_item(*id);
            }
        }
        Ok(())
    }

    fn delete(&self, file_id: Id) -> Result<()> {
        let mut state = self.lock();
        if !state.files.contains_key(&file_id) {
            return Err(EngineError::NotFound);
        }
        state.touch_file_item(file_id);
        state.remove_file(file_id);
        Ok(())
    }
}

impl ItemRepo for FakeRepos {
    fn all_tags(&self) -> Result<Vec<String>> {
        let mut all: Vec<String> = self
            .lock()
            .tags
            .values()
            .flatten()
            .map(|t| t.trim().to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        all.sort();
        all.dedup();
        Ok(all)
    }
    fn inherited_tags(&self, item: Id) -> Result<Vec<String>> {
        Ok(self.lock().inherited_tags(item))
    }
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

    fn titles_like(
        &self,
        kinds: &[ItemKind],
        scope: &engine_domain::search_text::TitleScope,
    ) -> Result<Vec<engine_domain::search_text::TitleRow>> {
        use engine_domain::search_text::TitleScope;
        let state = self.lock();
        let fold = engine_domain::fold_name;
        Ok(state
            .items
            .values()
            .filter(|i| kinds.contains(&i.kind) && i.missing_since.is_none())
            .filter_map(|i| {
                let artist = (i.kind == ItemKind::Track)
                    .then(|| state.guest_tag(i))
                    .flatten();
                let texts = [
                    Some(fold(&i.title)),
                    i.original_title.as_deref().map(fold),
                    artist.as_deref().map(fold),
                ];
                let meant = match scope {
                    TitleScope::Words(words) => texts
                        .iter()
                        .flatten()
                        .any(|t| words.iter().any(|w| t.contains(w.as_str()))),
                    TitleScope::Start(s) => {
                        fold(&i.title).starts_with(s.as_str())
                            || fold(&i.sort_title).starts_with(s.as_str())
                    }
                    TitleScope::All => true,
                };
                let parent = i.parent_id.and_then(|p| state.items.get(&p));
                let grand = parent
                    .and_then(|p| p.parent_id)
                    .and_then(|p| state.items.get(&p));
                meant.then(|| engine_domain::search_text::TitleRow {
                    id: i.id,
                    kind: i.kind,
                    title: i.title.clone(),
                    original_title: i.original_title.clone(),
                    sort_title: i.sort_title.clone(),
                    year: i.year,
                    artist,
                    above: [parent, grand]
                        .into_iter()
                        .flatten()
                        .map(|a| a.title.clone())
                        .collect(),
                })
            })
            .collect())
    }

    fn track_artist_tags(&self, query: &ItemQuery) -> Result<Vec<String>> {
        let pairs = self.track_artist_albums(query)?;
        let tags: std::collections::BTreeSet<String> = pairs.into_iter().map(|p| p.0).collect();
        Ok(tags.into_iter().collect())
    }

    fn track_artist_albums(&self, query: &ItemQuery) -> Result<Vec<(String, Id)>> {
        let mut q = query.clone();
        q.kinds = vec![ItemKind::Track];
        q.ids = Vec::new();
        q.limit = ItemQuery::MAX_LIMIT;
        let mut out = std::collections::BTreeSet::new();
        loop {
            let page = self.query(&q)?;
            let state = self.lock();
            for row in &page.items {
                for f in row.files.iter().filter(|f| {
                    f.kind == engine_domain::FileKind::Audio
                        && f.missing_since.is_none()
                        && f.unreadable_since.is_none()
                }) {
                    let tag = state
                        .media
                        .get(&f.id)
                        .and_then(|m| m.tags.as_ref())
                        .and_then(|t| t.artist.clone())
                        .filter(|a| !a.trim().is_empty());
                    out.extend(tag.zip(row.parent_id));
                }
            }
            drop(state);
            if page.items.len() < ItemQuery::MAX_LIMIT as usize {
                break;
            }
            q.start += ItemQuery::MAX_LIMIT;
        }
        Ok(out.into_iter().collect())
    }

    /// As the real store: a track without genres has its album's, else its artist's.
    fn track_genres(&self, query: &ItemQuery) -> Result<Option<Vec<(String, u64, u64)>>> {
        let mut q = query.clone();
        q.kinds = vec![ItemKind::Track];
        q.start = 0;
        let mut found: std::collections::BTreeMap<String, (u64, HashSet<Id>)> = Default::default();
        loop {
            let page = self.query(&q)?;
            let state = self.lock();
            for row in &page.items {
                let album = row.parent_id;
                let artist = album
                    .and_then(|a| state.items.get(&a))
                    .and_then(|a| a.parent_id);
                let own = [Some(row.id), album, artist]
                    .into_iter()
                    .flatten()
                    .find_map(|id| state.genres.get(&id).filter(|g| !g.is_empty()));
                for g in own.into_iter().flatten() {
                    let e = found.entry(g.clone()).or_default();
                    e.0 += 1;
                    e.1.extend(album);
                }
            }
            drop(state);
            let n = page.items.len() as u32;
            if n < q.limit {
                break;
            }
            q.start += n;
        }
        let rows = found
            .into_iter()
            .map(|(g, (songs, albums))| (g, songs, albums.len() as u64));
        Ok(Some(rows.collect()))
    }

    fn distinct(&self, query: &ItemQuery, what: engine_domain::Distinct) -> Result<Vec<String>> {
        let mut q = query.clone();
        (q.start, q.limit) = (0, ItemQuery::MAX_LIMIT);
        let mut out = std::collections::BTreeSet::new();
        loop {
            let page = self.query(&q)?;
            let state = self.lock();
            for row in &page.items {
                match what {
                    engine_domain::Distinct::Year => out.extend(row.year.map(|y| y.to_string())),
                    engine_domain::Distinct::Tag => {
                        out.extend(state.tags.get(&row.id).into_iter().flatten().cloned());
                    }
                }
            }
            drop(state);
            if page.items.len() < ItemQuery::MAX_LIMIT as usize {
                return Ok(out.into_iter().collect());
            }
            q.start += ItemQuery::MAX_LIMIT;
        }
    }

    fn query(&self, query: &ItemQuery) -> Result<Page<ItemRow>> {
        if query.ids.len() > query.ids_allowed() {
            return Err(EngineError::invalid("ids", "too many values"));
        }
        let needs_user = query.is_played.is_some()
            || query.is_favorite.is_some()
            || query.is_resumable.is_some()
            || query.filter.is_liked.is_some();
        if needs_user && query.user.is_none() {
            return Err(EngineError::invalid(
                "user",
                "played/favorite/resumable filters need a user",
            ));
        }
        let mut state = self.lock();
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
        let search = query.search.as_ref().map(|s| engine_domain::fold_name(s));
        let data_of = |item: &ItemRow| -> Option<&UserItemData> {
            query
                .user
                .and_then(|u| state.user_data.get(&(u, item.content_key.clone())))
        };
        let may_see = |i: &ItemRow| -> bool {
            let v = &query.visibility;
            let rating = || {
                i.official_rating
                    .clone()
                    .filter(|r| !r.is_empty())
                    .or_else(|| {
                        engine_domain::inherited_rating(i, |id| state.items.get(&id).cloned())
                    })
                    .as_deref()
                    .and_then(engine_domain::rating_age)
            };
            let in_reach = v
                .libraries
                .as_ref()
                .is_none_or(|libs| libs.contains(&i.library_id))
                && !v.hidden_libraries.contains(&i.library_id)
                && v.max_age
                    .is_none_or(|max| rating().map_or(v.unrated_by_list, |age| age <= max))
                && (!v.block_unrated.contains(&i.kind) || rating().is_some());
            if !in_reach || (v.blocked_tags.is_empty() && v.allowed_tags.is_empty()) {
                return in_reach;
            }
            let have: Vec<String> = state
                .inherited_tags(i.id)
                .iter()
                .map(|t| t.trim().to_lowercase())
                .collect();
            !v.blocked_tags.iter().any(|b| have.contains(b))
                && (v.allowed_tags.is_empty() || v.allowed_tags.iter().any(|a| have.contains(a)))
        };
        let own_played =
            |i: &ItemRow| !i.kind.played_by_children() && data_of(i).is_some_and(|d| d.played);
        // Same rule as the SQL: a series asked for by its kind is what its episodes are. Has it
        // any, is one started or played, is one not played.
        let is_series =
            |i: &ItemRow| i.kind == ItemKind::Series && query.kinds.contains(&ItemKind::Series);
        let episodes_of = |series: &ItemRow| -> (bool, bool, bool) {
            let (mut any, mut touched, mut open) = (false, false, false);
            for id in state.descendants(series.id) {
                let Some(e) = state.items.get(&id) else {
                    continue;
                };
                if e.kind != ItemKind::Episode || e.missing_since.is_some() || !may_see(e) {
                    continue;
                }
                let data = data_of(e);
                let played = data.is_some_and(|d| d.played);
                any = true;
                touched |= played || data.is_some_and(|d| d.position_ms > 0);
                open |= !played;
            }
            (any, touched, open)
        };
        let mut rows: Vec<&ItemRow> = state
            .items
            .values()
            .filter(|i| query.library.is_none_or(|l| i.library_id == l))
            .filter(|i| {
                // Same rule as the SQL store: a photo library is browsed level by level.
                let by_level = query.library.is_some()
                    && query.parent.is_none()
                    && !query.recursive
                    && query.kinds.iter().any(|k| {
                        matches!(k, ItemKind::Photo | ItemKind::PhotoAlbum | ItemKind::Folder)
                    });
                !by_level
                    || i.parent_id.is_none()
                    || state
                        .libraries
                        .get(&i.library_id)
                        .is_none_or(|l| l.kind != engine_domain::LibraryKind::Photos)
            })
            .filter(|i| may_see(i))
            .filter(|i| family.as_ref().is_none_or(|f| f.contains(&i.id)))
            .filter(|i| !query.hide_missing || i.missing_since.is_none())
            // Same rule as the SQL: an artist without any child is in no list.
            .filter(|i| {
                i.kind != engine_domain::ItemKind::Artist
                    || state.items.values().any(|c| {
                        c.parent_id == Some(i.id) && c.kind != engine_domain::ItemKind::Extra
                    })
            })
            .filter(|i| {
                if query.kinds.is_empty() {
                    i.kind != engine_domain::ItemKind::Extra
                } else {
                    query.kinds.contains(&i.kind)
                }
            })
            .filter(|i| {
                // Same rule as the SQL: a track without genres takes its album's, else the
                // artist's; an album without genres takes its tracks'.
                let own = |id: &Id| state.genres.get(id).filter(|g| !g.is_empty());
                let effective: Vec<String> = match own(&i.id) {
                    Some(g) => g.clone(),
                    None if i.kind == engine_domain::ItemKind::Track => {
                        let album = i.parent_id;
                        let artist = album
                            .and_then(|a| state.items.get(&a))
                            .and_then(|a| a.parent_id);
                        [album, artist]
                            .into_iter()
                            .flatten()
                            .find_map(|id| own(&id).cloned())
                            .unwrap_or_default()
                    }
                    None if i.kind == engine_domain::ItemKind::Album => state
                        .items
                        .values()
                        .filter(|c| c.parent_id == Some(i.id))
                        .flat_map(|c| own(&c.id).cloned().unwrap_or_default())
                        .collect(),
                    None => Vec::new(),
                };
                query.genres.is_empty() || effective.iter().any(|x| query.genres.contains(x))
            })
            .filter(|i| {
                let by_episodes = query.kinds.contains(&ItemKind::Series);
                state.passes(i, &query.filter, by_episodes, data_of(i))
            })
            .filter(|i| query.ids.is_empty() || wanted_ids.contains(&i.id))
            .filter(|i| query.years.is_empty() || i.year.is_some_and(|y| query.years.contains(&y)))
            .filter(|i| {
                // The real rule (ARCHITECTURE.md 2.2): under 3 characters a prefix of the sort
                // title (trigram search finds nothing there), otherwise a substring.
                search.as_ref().is_none_or(|s| {
                    let fold = engine_domain::fold_name;
                    if s.chars().count() < 3 {
                        fold(&i.sort_title).starts_with(s.as_str())
                    } else {
                        fold(&i.title).contains(s.as_str())
                            || i.original_title
                                .as_ref()
                                .is_some_and(|o| fold(o).contains(s.as_str()))
                            || (i.kind == ItemKind::Track
                                && state
                                    .guest_tag(i)
                                    .is_some_and(|t| fold(&t).contains(s.as_str())))
                    }
                })
            })
            .filter(|i| {
                query.is_played.is_none_or(|v| {
                    if is_series(i) {
                        let (any, _, open) = episodes_of(i);
                        return if v { any && !open } else { open };
                    }
                    let since = query.filter.watched_again_since.unwrap_or(i64::MAX);
                    let again = i.kind.watched_or_begun()
                        && data_of(i).is_some_and(|d| {
                            d.position_ms > 0 && d.last_played_at.unwrap_or(0) >= since
                        });
                    (own_played(i) && !again) == v
                })
            })
            .filter(|i| {
                query
                    .is_favorite
                    .is_none_or(|v| data_of(i).is_some_and(|d| d.is_favorite) == v)
            })
            .filter(|i| {
                query.is_resumable.is_none_or(|v| {
                    if is_series(i) {
                        let (_, touched, open) = episodes_of(i);
                        return (touched && open) == v;
                    }
                    let since = query.filter.watched_again_since.unwrap_or(i64::MIN);
                    data_of(i).is_some_and(|d| {
                        d.position_ms > 0 && (!d.played || d.last_played_at.unwrap_or(0) >= since)
                    }) == v
                })
            })
            .collect();
        if query.filter.fold_collections {
            let v = &query.visibility;
            let seen = |b: &Id| {
                state.items.get(b).filter(|i| {
                    v.libraries
                        .as_ref()
                        .is_none_or(|l| l.contains(&i.library_id))
                        && !v.hidden_libraries.contains(&i.library_id)
                })
            };
            let boxes: Vec<(&ItemRow, &Vec<Id>)> = state
                .boxes
                .iter()
                .filter_map(|(b, m)| Some((seen(b)?, m)))
                .collect();
            let mut add: Vec<&ItemRow> = Vec::new();
            for (row, members) in &boxes {
                if rows.iter().any(|r| members.contains(&r.id))
                    && !rows.iter().any(|r| r.id == row.id)
                {
                    add.push(row);
                }
            }
            rows.retain(|r| !boxes.iter().any(|(_, m)| m.contains(&r.id)));
            rows.extend(add);
        }

        let sort = query.effective_sort();
        rows.sort_by(|a, b| {
            let mut order = std::cmp::Ordering::Equal;
            for (field, direction) in &sort {
                let step = match field {
                    SortField::SortName => a
                        .sort_title
                        .to_lowercase()
                        .cmp(&b.sort_title.to_lowercase()),
                    SortField::DateCreated => a.added_at.cmp(&b.added_at),
                    SortField::DateLastContentAdded => {
                        state.newest_content(a).cmp(&state.newest_content(b))
                    }
                    SortField::PremiereDate => a.premiere_at.cmp(&b.premiere_at),
                    SortField::CommunityRating => a
                        .community_rating
                        .partial_cmp(&b.community_rating)
                        .unwrap_or(std::cmp::Ordering::Equal),
                    SortField::Runtime => state.length_of(a).cmp(&state.length_of(b)),
                    SortField::TrackNumber => {
                        let no = |r: &ItemRow| {
                            r.numbers.map_or(0, |n| {
                                n.season.unwrap_or(0) * 10_000 + n.episode.unwrap_or(0)
                            })
                        };
                        no(a).cmp(&no(b))
                    }
                    SortField::Year => a.year.cmp(&b.year),
                    SortField::CriticRating => a.critic_rating.cmp(&b.critic_rating),
                    SortField::OfficialRating => {
                        let age = |r: &ItemRow| {
                            r.official_rating
                                .as_deref()
                                .and_then(engine_domain::rating_age)
                        };
                        age(a).cmp(&age(b))
                    }
                    SortField::SeriesName => state
                        .name_above(a, ItemKind::Series)
                        .cmp(&state.name_above(b, ItemKind::Series)),
                    SortField::Album => state
                        .name_above(a, ItemKind::Album)
                        .cmp(&state.name_above(b, ItemKind::Album)),
                    SortField::Artist => state
                        .name_above(a, ItemKind::Artist)
                        .cmp(&state.name_above(b, ItemKind::Artist)),
                    // The fake holds no studios.
                    SortField::Studio => std::cmp::Ordering::Equal,
                    SortField::Played => own_played(a).cmp(&own_played(b)),
                    SortField::Favorite => data_of(a)
                        .is_some_and(|d| d.is_favorite)
                        .cmp(&data_of(b).is_some_and(|d| d.is_favorite)),
                    SortField::Folder => a.kind.is_folder().cmp(&b.kind.is_folder()),
                    SortField::Shuffle(seed) => {
                        // The store shuffles its row numbers; any number of the item will do here.
                        let at = |r: &ItemRow| {
                            let row =
                                r.id.as_bytes().iter().fold(0u64, |n, b| {
                                    n.wrapping_mul(31).wrapping_add(u64::from(*b))
                                });
                            engine_domain::shuffle_key(row, *seed)
                        };
                        at(a).cmp(&at(b))
                    }
                    SortField::PlayCount => data_of(a)
                        .map(|d| d.play_count)
                        .cmp(&data_of(b).map(|d| d.play_count)),
                    SortField::DatePlayed => data_of(a)
                        .and_then(|d| d.last_played_at)
                        .cmp(&data_of(b).and_then(|d| d.last_played_at)),
                    SortField::DateSeen => {
                        let seen = |r: &ItemRow| {
                            let below = |at: Option<Id>| {
                                at == Some(r.id)
                                    || at
                                        .and_then(|p| state.items.get(&p))
                                        .is_some_and(|p| p.parent_id == Some(r.id))
                            };
                            if r.kind != ItemKind::Series {
                                return data_of(r).and_then(|d| d.last_played_at);
                            }
                            state
                                .items
                                .values()
                                .filter(|e| e.kind == ItemKind::Episode && below(e.parent_id))
                                .filter_map(|e| data_of(e)?.last_played_at)
                                .max()
                        };
                        let (x, y) = (seen(a), seen(b));
                        // Never watched comes last in both directions.
                        if x.is_none() != y.is_none() {
                            return x.is_none().cmp(&y.is_none());
                        }
                        x.cmp(&y)
                    }
                    SortField::DateFavorited => data_of(a)
                        .and_then(|d| d.favorited_at)
                        .cmp(&data_of(b).and_then(|d| d.favorited_at)),
                };
                let step = if *direction == SortOrder::Descending {
                    step.reverse()
                } else {
                    step
                };
                // Without a year or a score a title comes last in both directions.
                let lacks = |r: &ItemRow| match field {
                    SortField::Year => r.year.is_none(),
                    SortField::CommunityRating => r.community_rating.is_none(),
                    SortField::CriticRating => r.critic_rating.is_none(),
                    _ => false,
                };
                order = order.then(lacks(a).cmp(&lacks(b)).then(step));
            }
            order.then(a.id.cmp(&b.id))
        });
        let total = rows.len() as u64;
        let limit = query.limit.min(query.most()) as usize;
        let items = rows
            .into_iter()
            .skip(query.start as usize)
            .take(limit)
            .filter_map(|i| state.item_view(i.id))
            .collect::<Vec<ItemRow>>();
        state.listed += items.len();
        Ok(Page {
            items,
            total: Some(total),
            start: query.start,
        })
    }

    fn book_meta(&self, item: Id) -> Result<Option<engine_domain::BookMeta>> {
        Ok(self.lock().book_meta.get(&item).cloned())
    }

    fn set_book_meta(&self, item: Id, meta: &engine_domain::BookMeta) -> Result<()> {
        let mut state = self.lock();
        let e = state.book_meta.entry(item).or_default();
        let mut merged = meta.clone();
        merged.fill_from(e);
        *e = merged;
        Ok(())
    }

    fn set_cue_track(&self, item: Id, cue: Option<engine_domain::CueSlice>) -> Result<()> {
        let mut state = self.lock();
        match cue {
            None => {
                state.cue.remove(&item);
            }
            Some(c) => {
                let file = state
                    .files
                    .values()
                    .find(|f| f.item_id == Some(c.anchor))
                    .map(|f| f.id)
                    .ok_or(EngineError::NotFound)?;
                state.cue.insert(
                    item,
                    engine_domain::CueTrack {
                        file_id: file,
                        offset_ms: c.offset_ms,
                        duration_ms: c.duration_ms,
                    },
                );
            }
        }
        Ok(())
    }

    fn cue_tracks(&self, ids: &[Id]) -> Result<HashMap<Id, engine_domain::CueTrack>> {
        let state = self.lock();
        Ok(ids
            .iter()
            .filter_map(|i| state.cue.get(i).map(|c| (*i, *c)))
            .collect())
    }

    fn set_tree_playlists(
        &self,
        library: Id,
        lists: Vec<engine_domain::TreePlaylist>,
        replace_all: bool,
        _now: i64,
    ) -> Result<()> {
        let mut state = self.lock();
        let keep: HashSet<String> = lists.iter().map(|l| l.rel_path.clone()).collect();
        state
            .tree_playlists
            .retain(|(lib, l)| *lib != library || (!replace_all && !keep.contains(&l.rel_path)));
        for l in lists {
            state.tree_playlists.push((library, l));
        }
        Ok(())
    }

    fn tree_playlists(&self, library: Id) -> Result<Vec<engine_domain::TreePlaylistRow>> {
        let state = self.lock();
        let mut out: Vec<_> = state
            .tree_playlists
            .iter()
            .filter(|(lib, _)| *lib == library)
            .map(|(lib, l)| engine_domain::TreePlaylistRow {
                id: {
                    // Stable per (library, path), like the stored row keeps its id.
                    use std::hash::{Hash, Hasher};
                    let mut b = [0u8; 16];
                    for (i, half) in b.chunks_mut(8).enumerate() {
                        let mut h = std::collections::hash_map::DefaultHasher::new();
                        (i, lib, &l.rel_path).hash(&mut h);
                        half.copy_from_slice(&h.finish().to_le_bytes());
                    }
                    Id::from_bytes(b)
                },
                library: *lib,
                list: l.clone(),
            })
            .collect();
        out.sort_by_key(|r| r.list.name.to_lowercase());
        Ok(out)
    }

    fn cue_items_of_file(&self, file: Id) -> Result<Vec<Id>> {
        let state = self.lock();
        Ok(state
            .cue
            .iter()
            .filter(|(_, c)| c.file_id == file)
            .map(|(i, _)| *i)
            .collect())
    }

    fn set_has_lyrics(&self, item: Id, has: bool) -> Result<()> {
        let mut state = self.lock();
        if has {
            state.has_lyrics.insert(item);
        } else {
            state.has_lyrics.remove(&item);
        }
        Ok(())
    }

    fn gains_of(&self, ids: &[Id]) -> Result<HashMap<Id, engine_domain::Gain>> {
        let state = self.lock();
        let gain_of_item = |item: Id| {
            state
                .files
                .values()
                .filter(|f| f.item_id == Some(item) && f.missing_since.is_none())
                .find_map(|f| state.media.get(&f.id).and_then(|m| m.tags.as_ref()?.gain))
        };
        let mut out = HashMap::new();
        for id in ids {
            if let Some(g) = gain_of_item(*id) {
                out.insert(*id, g);
                continue;
            }
            // An album: the album gain of the first of its tracks that has one.
            let album = state
                .items
                .values()
                .filter(|t| t.parent_id == Some(*id) && t.kind == ItemKind::Track)
                .find_map(|t| gain_of_item(t.id).filter(|g| g.album_db.is_some()));
            if let Some(g) = album {
                out.insert(
                    *id,
                    engine_domain::Gain {
                        track_db: None,
                        track_peak: None,
                        ..g
                    },
                );
            }
        }
        Ok(out)
    }

    fn tracks_with_lyrics(&self, ids: &[Id]) -> Result<HashSet<Id>> {
        let state = self.lock();
        Ok(ids
            .iter()
            .filter(|i| state.has_lyrics.contains(i))
            .copied()
            .collect())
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

    fn versions_of(&self, ids: &[Id]) -> Result<HashMap<Id, Vec<Id>>> {
        let state = self.lock();
        let no = |id: Id, p: Provider| {
            (state.provider_refs.iter())
                .find(|r| r.item_id == id && r.provider == p)
                .map(|r| r.external_id.clone())
        };
        // Like engine-db: step by step over both numbers, then TMDB decides.
        let mut out = HashMap::new();
        for id in ids {
            let Some(me) = state.items.get(id) else {
                continue;
            };
            let films: Vec<Id> = (state.items.values())
                .filter(|i| i.kind == ItemKind::Movie && i.library_id == me.library_id)
                .map(|i| i.id)
                .collect();
            if !films.contains(id) {
                continue;
            }
            let shares = |a: Id, b: Id| {
                [Provider::Tmdb, Provider::Imdb]
                    .into_iter()
                    .any(|p| no(a, p).is_some() && no(a, p) == no(b, p))
            };
            let mut same = vec![*id];
            let mut at = 0;
            while at < same.len() {
                for f in &films {
                    if !same.contains(f) && shares(same[at], *f) {
                        same.push(*f);
                    }
                }
                at += 1;
            }
            let mine = no(*id, Provider::Tmdb);
            let numbers: std::collections::HashSet<String> =
                same.iter().filter_map(|x| no(*x, Provider::Tmdb)).collect();
            if numbers.len() > 1 {
                same.retain(|x| mine.is_some() && no(*x, Provider::Tmdb) == mine);
            }
            same.retain(|x| x != id);
            same.sort_unstable();
            if !same.is_empty() {
                out.insert(*id, same);
            }
        }
        Ok(out)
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
            state.touch_item(item_id);
            state.move_user_data(&old_key, &new_item_key);
        }
        Ok(())
    }

    fn children_counts(&self, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>> {
        let state = self.lock();
        Ok(parents
            .iter()
            .map(|id| {
                let is_extra = |i: &Id| {
                    state
                        .items
                        .get(i)
                        .is_some_and(|r| r.kind == engine_domain::ItemKind::Extra)
                };
                let extras: Vec<engine_domain::ExtraType> = state
                    .children(*id)
                    .iter()
                    .filter(|i| is_extra(i))
                    .filter_map(|i| state.items.get(i))
                    .filter(|r| r.missing_since.is_none())
                    .filter_map(|r| engine_domain::extra_type_of(&r.logical_key))
                    .collect();
                let counts = ChildCounts {
                    children: state.children(*id).iter().filter(|i| !is_extra(i)).count() as u32,
                    recursive: state
                        .descendants(*id)
                        .iter()
                        .filter(|i| !is_extra(i))
                        .count() as u32,
                    trailers: extras
                        .iter()
                        .filter(|t| **t == engine_domain::ExtraType::Trailer)
                        .count() as u32,
                    features: extras
                        .iter()
                        .filter(|t| **t != engine_domain::ExtraType::Trailer)
                        .count() as u32,
                };
                (*id, counts)
            })
            .collect())
    }

    fn album_runtimes(&self, albums: &[Id]) -> Result<HashMap<Id, i64>> {
        let state = self.lock();
        let mut out = HashMap::new();
        for album in albums {
            let mut total = 0;
            for t in state.items.values() {
                if t.parent_id != Some(*album) || t.kind != ItemKind::Track {
                    continue;
                }
                let mut files: Vec<&FileRow> = state
                    .files
                    .values()
                    .filter(|f| f.item_id == Some(t.id))
                    .filter(|f| f.missing_since.is_none() && f.unreadable_since.is_none())
                    .collect();
                files.sort_by_key(|f| (f.part_no.unwrap_or(0), f.name.clone()));
                let probed = files
                    .iter()
                    .filter_map(|f| state.media.get(&f.id).and_then(|i| i.duration_ms))
                    .find(|d| *d > 0);
                total += probed.or(t.runtime_ms).unwrap_or(0);
            }
            if total > 0 {
                out.insert(*album, total);
            }
        }
        Ok(out)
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
            state.touch_item(*id);
        }
        Ok(())
    }

    fn purge_missing_before(&self, at: i64) -> Result<u32> {
        Ok(self.lock().purge_missing(None, at, true))
    }

    fn purge_missing_in_library(&self, library: Id, at: i64) -> Result<u32> {
        Ok(self.lock().purge_missing(Some(library), at, true))
    }

    fn missing_titles(&self, library: Id, offset: u32, limit: u32) -> Result<MissingTitles> {
        let mut all = self.lock().missing_titles(library);
        all.titles = (all.titles.into_iter())
            .skip(offset as usize)
            .take(limit as usize)
            .collect();
        Ok(all)
    }

    fn remove_missing(&self, library: Id, stamp: &str) -> Result<u32> {
        let mut state = self.lock();
        let lib = state.libraries.get(&library).ok_or(EngineError::NotFound)?;
        if !lib.state.is_terminal() {
            return Err(scan_running());
        }
        let list = state.missing_titles(library);
        if list.stamp != stamp {
            return Err(missing_changed());
        }
        state.purge_missing(Some(library), i64::MAX, false);
        Ok(list.total)
    }

    fn add_redirect(&self, old_id: Id, new_id: Id, _reason: &str, _at: i64) -> Result<()> {
        if old_id == new_id {
            return Err(EngineError::invalid(
                "redirect",
                "old and new id are the same",
            ));
        }
        let mut state = self.lock();
        state.redirects.insert(old_id, new_id);
        state.touch_item(old_id);
        state.next_rev();
        Ok(())
    }
}

impl UserRepo for FakeRepos {
    fn by_alias(&self, alias: Id) -> Result<Option<Id>> {
        Ok(self.lock().user_aliases.get(&alias).copied())
    }

    fn aliases(&self, user: Id) -> Result<Vec<Id>> {
        Ok(self
            .lock()
            .user_aliases
            .iter()
            .filter(|(_, u)| **u == user)
            .map(|(a, _)| *a)
            .collect())
    }

    fn add_alias(&self, user: Id, alias: Id, _source: &str, _now: i64) -> Result<bool> {
        let mut state = self.lock();
        if state.users.contains_key(&alias) {
            return Ok(alias == user);
        }
        if let Some(owner) = state.user_aliases.get(&alias) {
            return Ok(*owner == user);
        }
        state.user_aliases.insert(alias, user);
        Ok(true)
    }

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
            config: engine_domain::start_config(),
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
        let mut state = self.lock();
        state
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .policy = policy;
        *state.sync_epoch.entry(id).or_insert(0) += 1;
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

    fn set_auth_provider(&self, id: Id, provider: &str) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .auth_provider = provider.to_owned();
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

    fn set_pin_hash(&self, id: Id, hash: Option<String>) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .pin_hash = hash;
        Ok(())
    }

    fn set_config(&self, id: Id, config: serde_json::Value) -> Result<()> {
        self.lock()
            .users
            .get_mut(&id)
            .ok_or(EngineError::NotFound)?
            .config = config;
        Ok(())
    }

    fn delete(&self, id: Id) -> Result<()> {
        let mut state = self.lock();
        state.users.remove(&id).ok_or(EngineError::NotFound)?;
        state.devices.retain(|_, d| d.user_id != id);
        state.user_data.retain(|(u, _), _| *u != id);
        state.play_events.retain(|e| e.user_id != id);
        state.follows.retain(|(u, _), _| *u != id);
        Ok(())
    }
}

impl engine_domain::ActivityRepo for FakeRepos {
    fn add_activity(&self, mut entry: engine_domain::ActivityEntry) -> Result<()> {
        let mut state = self.lock();
        entry.id = state.activity.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        state.activity.push(entry);
        Ok(())
    }

    fn activity(
        &self,
        q: &engine_domain::ActivityQuery,
    ) -> Result<(Vec<engine_domain::ActivityEntry>, u64)> {
        let mut v: Vec<_> = self
            .lock()
            .activity
            .iter()
            .filter(|e| q.min_at.is_none_or(|m| e.at >= m))
            .filter(|e| q.has_user.is_none_or(|h| e.user_id.is_some() == h))
            .cloned()
            .collect();
        v.sort_by_key(|e| std::cmp::Reverse((e.at, e.id)));
        let total = v.len() as u64;
        let page = v
            .into_iter()
            .skip(q.start as usize)
            .take(q.limit as usize)
            .collect();
        Ok((page, total))
    }

    fn prune_activity_before(&self, before: i64) -> Result<u32> {
        let mut state = self.lock();
        let n = state.activity.len();
        state.activity.retain(|e| e.at >= before);
        Ok((n - state.activity.len()) as u32)
    }
}

impl engine_domain::follow::ArtistFollowRepo for FakeRepos {
    fn follow(&self, user: Id, artist: Id, now: i64) -> Result<()> {
        self.lock().follows.entry((user, artist)).or_insert(now);
        Ok(())
    }

    fn unfollow(&self, user: Id, artist: Id) -> Result<()> {
        self.lock().follows.remove(&(user, artist));
        Ok(())
    }

    fn followed(&self, user: Id) -> Result<Vec<(Id, i64)>> {
        let mut v: Vec<(Id, i64)> = self
            .lock()
            .follows
            .iter()
            .filter(|((u, _), _)| *u == user)
            .map(|((_, a), at)| (*a, *at))
            .collect();
        v.sort_by_key(|(a, at)| (std::cmp::Reverse(*at), *a));
        Ok(v)
    }

    fn followers(&self, artist: Id) -> Result<Vec<Id>> {
        Ok(self
            .lock()
            .follows
            .keys()
            .filter(|(_, a)| *a == artist)
            .map(|(u, _)| *u)
            .collect())
    }
}

impl PlayEventRepo for FakeRepos {
    fn insert(&self, event: PlayEvent) -> Result<()> {
        self.lock().play_events.push(event);
        Ok(())
    }

    fn recent(&self, limit: u32) -> Result<Vec<PlayEvent>> {
        let mut v = self.lock().play_events.clone();
        v.sort_by_key(|e| std::cmp::Reverse(e.at));
        v.truncate(limit as usize);
        Ok(v)
    }

    fn prune_before(&self, before: i64) -> Result<u32> {
        let mut state = self.lock();
        let n = state.play_events.len();
        state.play_events.retain(|e| e.at >= before);
        Ok((n - state.play_events.len()) as u32)
    }

    fn clear(&self) -> Result<u32> {
        let mut state = self.lock();
        let n = state.play_events.len();
        state.play_events.clear();
        Ok(n as u32)
    }
}

impl DeviceRepo for FakeRepos {
    fn known(&self, user: Id, device_id: &str, address: &str, since: i64) -> Result<Known> {
        let state = self.lock();
        let noted = |kind, value: &str| {
            let at = state.known.get(&(user, kind, value.to_owned()));
            at.is_some_and(|at| *at >= since)
        };
        Ok(Known {
            device: noted("device", device_id),
            address: noted("address", address)
                || state.devices.values().any(|d| {
                    d.user_id == user
                        && d.last_ip.as_deref() == Some(address)
                        && d.last_seen_at >= since
                        && !d.pin_login
                }),
        })
    }

    fn note_known(&self, user: Id, device_id: &str, address: &str, now: i64) -> Result<()> {
        let mut state = self.lock();
        for (kind, value) in [("device", device_id), ("address", address)] {
            if !value.is_empty() {
                state.known.insert((user, kind, value.to_owned()), now);
            }
        }
        Ok(())
    }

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

    fn delete_for_user(&self, user: Id, except: Option<Id>) -> Result<u32> {
        let mut state = self.lock();
        let before = state.devices.len();
        state
            .devices
            .retain(|id, d| d.user_id != user || Some(*id) == except);
        Ok((before - state.devices.len()) as u32)
    }

    fn prune_idle_before(&self, before: i64) -> Result<u32> {
        let mut state = self.lock();
        let n = state.devices.len();
        state.devices.retain(|_, d| d.last_seen_at >= before);
        Ok(u32::try_from(n - state.devices.len()).unwrap_or(u32::MAX))
    }
}

impl ApiKeyRepo for FakeRepos {
    fn create(&self, key: ApiKey) -> Result<ApiKey> {
        let mut state = self.lock();
        if state.api_keys.values().any(|k| k.key_hash == key.key_hash) {
            return Err(EngineError::invalid("key_hash", "key hash already in use"));
        }
        state.api_keys.insert(key.id, key.clone());
        Ok(key)
    }

    fn by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>> {
        Ok(self
            .lock()
            .api_keys
            .values()
            .find(|k| k.key_hash == key_hash)
            .cloned())
    }

    fn list(&self) -> Result<Vec<ApiKey>> {
        Ok(self.lock().api_keys.values().cloned().collect())
    }

    fn delete(&self, id: Id) -> Result<()> {
        self.lock()
            .api_keys
            .remove(&id)
            .map(|_| ())
            .ok_or(EngineError::NotFound)
    }

    fn mark_used(&self, id: Id, at: i64) -> Result<()> {
        if let Some(k) = self.lock().api_keys.get_mut(&id)
            && k.last_used_at.is_none_or(|t| t <= at - 60_000)
        {
            k.last_used_at = Some(at);
        }
        Ok(())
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
        let mut state = self.lock();
        let rev = state.next_rev();
        let slot = (data.user_id, data.content_key.clone());
        state.user_rev.insert(slot.clone(), rev);
        state.user_data.insert(slot, data);
        Ok(())
    }

    fn note_heard(&self, user: Id, content_key: &str, at: i64) -> Result<bool> {
        Ok(self.lock().heard.insert((user, content_key.to_owned(), at)))
    }

    fn dismiss_next(&self, user: Id, series_key: &str, at: i64) -> Result<()> {
        let slot = (user, series_key.to_owned());
        self.lock().dismissed.insert(slot, at);
        Ok(())
    }

    fn dismissed_next(&self, user: Id) -> Result<HashMap<String, i64>> {
        let all = &self.lock().dismissed;
        let mine = all.iter().filter(|((u, _), _)| *u == user);
        Ok(mine.map(|((_, k), at)| (k.clone(), *at)).collect())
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
                    JobState::Failed
                        if matches!(
                            spec.kind,
                            JobKind::Trickplay
                                | JobKind::Segments
                                | JobKind::Subtitles
                                | JobKind::Optimize
                        ) && job
                            .finished_at
                            .is_some_and(|t| now.saturating_sub(t) < 24 * 3600 * 1000) => {}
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

    fn put_back(&self, id: Id, error: &str, not_before: i64) -> Result<()> {
        let mut state = self.lock();
        let job = state.jobs.get_mut(&id).ok_or(EngineError::NotFound)?;
        job.state = JobState::Queued;
        job.attempts = job.attempts.saturating_sub(1);
        job.error = Some(error.to_owned());
        job.spec.not_before = Some(not_before);
        job.leased_until = None;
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

    fn remove(&self, key: &str) -> Result<()> {
        self.lock().settings.remove(key);
        Ok(())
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
        let (owner, owner_id) = (image.owner, image.owner_id);
        state.images.push(image);
        if owner == ImageOwner::Item {
            state.touch_item(owner_id);
        }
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

    fn delete_one(&self, owner: ImageOwner, owner_id: Id, kind: &str, idx: u32) -> Result<()> {
        let mut state = self.lock();
        state.images.retain(|i| {
            !(i.owner == owner && i.owner_id == owner_id && i.kind == kind && i.idx == idx)
        });
        if owner == ImageOwner::Item {
            state.touch_item(owner_id);
        }
        Ok(())
    }

    fn list_below(&self, folder: &str, after: i64, limit: u32) -> Result<Vec<(i64, ImageRow)>> {
        let below = format!("{folder}/");
        Ok((1..)
            .zip(self.lock().images.iter())
            .filter(|(n, i)| *n > after && i.path.starts_with(&below))
            .take(limit as usize)
            .map(|(n, i)| (n, i.clone()))
            .collect())
    }

    fn list_warmable(&self, owner: ImageOwner) -> Result<Vec<ImageRow>> {
        let mut v: Vec<ImageRow> = self
            .lock()
            .images
            .iter()
            .filter(|i| {
                i.owner == owner
                    && i.idx == 0
                    && matches!(i.kind.as_str(), "primary" | "poster" | "backdrop" | "thumb")
            })
            .cloned()
            .collect();
        v.sort_by_key(|i| std::cmp::Reverse(i.fetched_at));
        Ok(v)
    }

    fn delete_for_owner(&self, owner: ImageOwner, owner_id: Id) -> Result<()> {
        let mut state = self.lock();
        state
            .images
            .retain(|i| !(i.owner == owner && i.owner_id == owner_id));
        if owner == ImageOwner::Item {
            state.touch_item(owner_id);
        }
        Ok(())
    }
}

impl ProviderRefRepo for FakeRepos {
    fn set(&self, reference: ProviderRef) -> Result<()> {
        let mut state = self.lock();
        state
            .provider_refs
            .retain(|r| !(r.item_id == reference.item_id && r.provider == reference.provider));
        let item = reference.item_id;
        state.provider_refs.push(reference);
        state.touch_item(item);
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

impl SyncRepo for FakeRepos {
    fn position(&self, user: Id) -> Result<SyncPos> {
        let state = self.lock();
        state.users.get(&user).ok_or(EngineError::NotFound)?;
        Ok(SyncPos {
            generation: state.generation,
            epoch: state.sync_epoch.get(&user).copied().unwrap_or(0),
            seq: state.rev,
        })
    }

    fn changes(&self, user: Id, since: Option<SyncPos>, limit: u32) -> Result<SyncBatch> {
        let state = self.lock();
        let policy = state
            .users
            .get(&user)
            .ok_or(EngineError::NotFound)?
            .policy
            .clone();
        let epoch = state.sync_epoch.get(&user).copied().unwrap_or(0);
        if let Some(p) = since
            && (p.generation != state.generation || p.epoch != epoch || p.seq < state.horizon)
        {
            return Err(EngineError::CursorExpired);
        }
        let first = since.is_none();
        let from = since.map_or(0, |p| p.seq);
        let mut out: Vec<(u64, SyncChange)> = Vec::new();

        for library in state.libraries.values().filter(|l| l.rev > from) {
            if policy.can_see_library(library.id) {
                out.push((library.rev, SyncChange::Library(library.clone())));
            }
        }
        for item in state.items.values().filter(|i| i.rev > from) {
            let view = state.item_view(item.id);
            match view {
                Some(row) if sees(&state, &policy, &row) && row.missing_since.is_none() => {
                    let rev = row.rev;
                    if let Some(data) = state.user_data.get(&(user, row.content_key.clone())) {
                        out.push((
                            rev,
                            SyncChange::UserData {
                                item: row.id,
                                data: data.clone().for_kind(row.kind),
                            },
                        ));
                    }
                    out.push((rev, SyncChange::Item(row)));
                }
                _ if !first => {
                    out.push((
                        item.rev,
                        SyncChange::ItemRemoved {
                            id: item.id,
                            library: item.library_id,
                        },
                    ));
                }
                _ => {}
            }
        }
        for ((owner, key), rev) in &state.user_rev {
            if *owner != user || *rev <= from {
                continue;
            }
            let Some(data) = state.user_data.get(&(*owner, key.clone())) else {
                continue;
            };
            for item in state.items.values().filter(|i| &i.content_key == key) {
                let Some(row) = state.item_view(item.id) else {
                    continue;
                };
                if sees(&state, &policy, &row) && row.missing_since.is_none() {
                    out.push((
                        *rev,
                        SyncChange::UserData {
                            item: row.id,
                            data: data.clone().for_kind(row.kind),
                        },
                    ));
                }
            }
        }
        if !first {
            for (rev, tomb) in state.tombstones.iter().filter(|(r, _)| *r > from) {
                match tomb {
                    Tombstone::Library { id } if policy.can_see_library(*id) => {
                        out.push((*rev, SyncChange::LibraryRemoved { id: *id }));
                    }
                    Tombstone::Library { .. } => {}
                    Tombstone::Item { id, library } if policy.can_see_library(*library) => {
                        out.push((
                            *rev,
                            SyncChange::ItemRemoved {
                                id: *id,
                                library: *library,
                            },
                        ));
                    }
                    Tombstone::Item { .. } => {}
                }
            }
        }
        out.sort_by_key(|(rev, _)| *rev);
        // `limit` is soft: a group with the same rev is never split.
        let limit = limit.max(1) as usize;
        let mut cut = out.len().min(limit);
        while cut < out.len() && out[cut].0 == out[cut - 1].0 {
            cut += 1;
        }
        let has_more = cut < out.len();
        let seq = if has_more { out[cut - 1].0 } else { state.rev };
        let changes = out.into_iter().take(cut).map(|(_, c)| c).collect();
        Ok(SyncBatch {
            changes,
            next: SyncPos {
                generation: state.generation,
                epoch,
                seq,
            },
            has_more,
        })
    }
}

impl engine_domain::InviteRepo for FakeRepos {
    fn create_invite(&self, v: engine_domain::Invite) -> Result<()> {
        let mut state = self.lock();
        state
            .invites
            .retain(|i| !(i.user_id == v.user_id && i.claimed_at.is_none()));
        state.invites.push(v);
        Ok(())
    }
    fn invite_by_hash(&self, token_hash: &str) -> Result<Option<engine_domain::Invite>> {
        Ok(self
            .lock()
            .invites
            .iter()
            .find(|i| i.token_hash == token_hash)
            .cloned())
    }
    fn claim_invite(&self, id: Id, now: i64) -> Result<bool> {
        let mut state = self.lock();
        match state.invites.iter_mut().find(|i| i.id == id) {
            Some(i) if i.claimed_at.is_none() && i.expires_at > now => {
                i.claimed_at = Some(now);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    fn close_invites(&self, user: Id, now: i64) -> Result<()> {
        for i in &mut self.lock().invites {
            if i.user_id == user && i.claimed_at.is_none() {
                i.claimed_at = Some(now);
            }
        }
        Ok(())
    }
    fn has_open_invite(&self, user: Id, now: i64) -> Result<bool> {
        let open = |i: &engine_domain::Invite| i.claimed_at.is_none() && i.expires_at > now;
        Ok(self
            .lock()
            .invites
            .iter()
            .any(|i| i.user_id == user && open(i)))
    }
    fn unclaimed_users(&self) -> Result<Vec<Id>> {
        let state = self.lock();
        let mut out: Vec<Id> = Vec::new();
        for i in &state.invites {
            let claimed = state
                .invites
                .iter()
                .any(|o| o.user_id == i.user_id && o.claimed_at.is_some());
            if !claimed && !out.contains(&i.user_id) {
                out.push(i.user_id);
            }
        }
        Ok(out)
    }
}

impl engine_domain::music_requests::MusicRequestRepo for FakeRepos {
    fn insert_unique(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
    ) -> Result<Option<engine_domain::music_requests::MusicRequest>> {
        let mut state = self.lock();
        if let Some(old) = state
            .music_requests
            .iter()
            .rev()
            .find(|o| o.kind == r.kind && o.mbid == r.mbid && o.state.is_active())
        {
            return Ok(Some(old.clone()));
        }
        state.music_requests.push(r.clone());
        Ok(None)
    }
    fn insert_again(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
    ) -> Result<Option<engine_domain::music_requests::MusicRequest>> {
        let mut state = self.lock();
        let there = |o: &&engine_domain::music_requests::MusicRequest| {
            o.kind == r.kind
                && o.mbid == r.mbid
                && o.state.is_active()
                && o.state != engine_domain::requests::RequestState::Available
        };
        if let Some(old) = state.music_requests.iter().rev().find(there) {
            return Ok(Some(old.clone()));
        }
        state.music_requests.push(r.clone());
        Ok(None)
    }
    fn get(&self, id: Id) -> Result<engine_domain::music_requests::MusicRequest> {
        self.lock()
            .music_requests
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or(engine_domain::EngineError::NotFound)
    }
    fn update_if_state(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        let mut state = self.lock();
        if engine_domain::music_requests::comes_back(expected, r.state)
            && state.music_requests.iter().any(|o| {
                let over = o.state == engine_domain::requests::RequestState::Available
                    && o.created_at <= r.created_at;
                o.id != r.id && o.kind == r.kind && o.mbid == r.mbid && o.state.is_active() && !over
            })
        {
            return Ok(false);
        }
        match state
            .music_requests
            .iter_mut()
            .find(|o| o.id == r.id && o.state == expected)
        {
            Some(o) => {
                o.state = r.state;
                o.approved_by = r.approved_by;
                o.updated_at = r.updated_at;
                o.error.clone_from(&r.error);
                Ok(true)
            }
            None => Ok(false),
        }
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.lock().music_requests.retain(|r| r.id != id);
        Ok(())
    }
    fn delete_if_state(
        &self,
        id: Id,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        let mut state = self.lock();
        let had = state.music_requests.len();
        state
            .music_requests
            .retain(|r| r.id != id || r.state != expected);
        Ok(state.music_requests.len() < had)
    }
    fn list(
        &self,
        f: &engine_domain::music_requests::MusicRequestFilter,
    ) -> Result<Vec<engine_domain::music_requests::MusicRequest>> {
        let limit = if f.limit == 0 { 50 } else { f.limit.min(200) } as usize;
        Ok(self
            .lock()
            .music_requests
            .iter()
            .rev()
            .filter(|r| f.user.is_none_or(|u| r.user_id == u))
            .filter(|r| f.state.is_none_or(|s| r.state == s))
            .skip(f.offset as usize)
            .take(limit)
            .cloned()
            .collect())
    }
    fn count_since(&self, user: Id, since: i64) -> Result<u32> {
        Ok(self
            .lock()
            .music_requests
            .iter()
            .filter(|r| r.user_id == user && r.created_at >= since)
            .count() as u32)
    }
}

fn sees(state: &State, policy: &Policy, row: &ItemRow) -> bool {
    (!policy.is_limited() || policy.tags_allow(&state.inherited_tags(row.id)))
        && policy.can_see_inherited(row, || {
            engine_domain::inherited_rating(row, |id| state.items.get(&id).cloned())
        })
}
