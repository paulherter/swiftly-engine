//! Playlists (PL-1): a person's own, ordered lists of items. They live in their own tables, so
//! scans never touch them; an entry whose item is missing, gone or hidden for the viewer stays in
//! the list and is only left out of what the viewer sees. Private to the owner (alpha).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use engine_domain::{
    EngineError, Id, ItemKind, ItemQuery, ItemRow, NewEntry, Page, Playlist, PlaylistMedia,
    PlaylistRepo, Result, SortField, SortOrder,
};

use crate::library::ItemView;
use crate::{Core, Session};

/// Most entries one playlist holds.
pub const MAX_PLAYLIST_ENTRIES: u32 = 50_000;
/// Most ids one create or add call takes.
pub const MAX_IDS_PER_CALL: usize = 10_000;
const MAX_NAME_CHARS: usize = 200;
/// Ids per item query (the query's own limit is 500).
const CHUNK: usize = 500;

/// One visible place in a playlist: the entry id (Jellyfin's `PlaylistItemId`), its place and the item.
#[derive(Debug, Clone)]
pub struct PlaylistItem {
    pub entry: Id,
    pub index: u32,
    pub view: ItemView,
}

impl Core {
    /// The playlist store. Call right after construction.
    pub fn with_playlists(mut self, repo: Arc<dyn PlaylistRepo>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.playlists = Some(repo);
        }
        self
    }

    fn pl(&self) -> Result<&Arc<dyn PlaylistRepo>> {
        self.inner.playlists.as_ref().ok_or(EngineError::NotFound)
    }

    /// The caller's own playlist, or `NotFound` (a stranger's playlist does not exist for you).
    /// A list read from a file of the library is no one's: `Forbidden` (read-only).
    fn own_playlist(&self, s: &Session, id: Id) -> Result<Playlist> {
        match self.inner.playlists.as_ref().map(|r| r.playlist(id)) {
            Some(Ok(Some(p))) if p.owner == s.user.id => Ok(p),
            _ if self.tree_list(s, id)?.is_some() => Err(EngineError::Forbidden),
            Some(Err(e)) => Err(e),
            _ => Err(EngineError::NotFound),
        }
    }

    /// The caller's own playlist whose entries they keep by hand; one that fills itself is `Forbidden`.
    fn kept_playlist(&self, s: &Session, id: Id) -> Result<Playlist> {
        let p = self.own_playlist(s, id)?;
        if p.rule.is_some() {
            return Err(EngineError::Forbidden);
        }
        Ok(p)
    }

    /// The playlist files (`.m3u`, `.m3u8`) of the libraries the caller may see, as the scan
    /// stored them. Library-scoped: no owner, the same for everybody with access, never editable.
    fn tree_lists(&self, s: &Session) -> Result<Vec<engine_domain::TreePlaylistRow>> {
        let sight = self.sight(s);
        let mut out = Vec::new();
        for lib in self.r().libraries.list()? {
            let allowed = sight.libraries.as_ref();
            if allowed.is_some_and(|a| !a.contains(&lib.id))
                || sight.hidden_libraries.contains(&lib.id)
            {
                continue;
            }
            out.extend(self.r().items.tree_playlists(lib.id)?);
        }
        Ok(out)
    }

    fn tree_list(&self, s: &Session, id: Id) -> Result<Option<engine_domain::TreePlaylistRow>> {
        Ok(self.tree_lists(s)?.into_iter().find(|r| r.id == id))
    }

    /// The id of one place in a library playlist: the same on every call, so a client can name it.
    fn tree_entry_id(list: Id, pos: usize) -> Id {
        Self::place_id(list, &(pos as u64).to_le_bytes())
    }

    pub(crate) fn place_id(list: Id, place: &[u8]) -> Id {
        let mut h = blake3::Hasher::new();
        h.update(list.as_bytes());
        h.update(place);
        let mut b = [0u8; 16];
        b.copy_from_slice(&h.finalize().as_bytes()[..16]);
        Id::from_bytes(b)
    }

    fn tree_as_playlist(r: &engine_domain::TreePlaylistRow) -> Playlist {
        Playlist {
            id: r.id,
            owner: Id::from_bytes([0; 16]),
            name: r.list.name.clone(),
            media: PlaylistMedia::Audio,
            created_at: 0,
            updated_at: 0,
            entry_count: u32::try_from(r.list.tracks.len()).unwrap_or(u32::MAX),
            rule: None,
        }
    }

    fn tree_entries(r: &engine_domain::TreePlaylistRow) -> Vec<engine_domain::PlaylistEntry> {
        r.list
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| engine_domain::PlaylistEntry {
                id: Self::tree_entry_id(r.id, i),
                pos: u32::try_from(i).unwrap_or(u32::MAX),
                item: Some(*t),
            })
            .collect()
    }

    /// A list tells somebody with limits only the number of entries they can see.
    fn count_seen(
        &self,
        s: &Session,
        p: &mut Playlist,
        entries: impl FnOnce() -> Result<Vec<engine_domain::PlaylistEntry>>,
    ) -> Result<()> {
        if self.sight(s) != engine_domain::Visibility::default() {
            let seen = self.visible_entries(s, &entries()?)?;
            p.entry_count = u32::try_from(seen.len()).unwrap_or(u32::MAX);
        }
        Ok(())
    }

    /// The playlist and all its entries: the caller's own, or one read from a library file.
    fn playlist_with_entries(
        &self,
        s: &Session,
        id: Id,
    ) -> Result<(Playlist, Vec<engine_domain::PlaylistEntry>)> {
        if let Some(r) = self.tree_list(s, id)? {
            return Ok((Self::tree_as_playlist(&r), Self::tree_entries(&r)));
        }
        let mut p = self.own_playlist(s, id)?;
        let all = match &p.rule {
            Some(rule) => self.rule_entries(s, id, rule)?.to_vec(),
            None => self.pl()?.entries(id)?,
        };
        if p.rule.is_some() {
            p.entry_count = u32::try_from(all.len()).unwrap_or(u32::MAX);
        }
        Ok((p, all))
    }

    fn clean_name(name: &str) -> Result<String> {
        let n = name.trim();
        if n.is_empty() {
            return Err(EngineError::invalid("name", "a playlist needs a name"));
        }
        if n.chars().count() > MAX_NAME_CHARS {
            return Err(EngineError::invalid("name", "at most 200 characters"));
        }
        Ok(n.to_owned())
    }

    /// Which list an item belongs in, `None` when it cannot go into a playlist.
    fn media_of(kind: ItemKind) -> Option<PlaylistMedia> {
        match kind {
            ItemKind::Movie | ItemKind::Episode | ItemKind::Video => Some(PlaylistMedia::Video),
            ItemKind::Track => Some(PlaylistMedia::Audio),
            _ => None,
        }
    }

    /// The playable rows behind the ids, in the order given; folders (series, season, album,
    /// artist, collection) open into their playable children. Ids the user cannot see are left out.
    fn expand_playable(&self, s: &Session, ids: &[Id]) -> Result<Vec<ItemRow>> {
        let mut out = Vec::new();
        for id in ids {
            let Ok(row) = self.visible_row(s, *id) else {
                continue;
            };
            match row.kind {
                ItemKind::Series => {
                    out.extend(self.episodes(s, row.id, None)?.into_iter().map(|v| v.row));
                }
                ItemKind::Season => {
                    if let Some(series) = row.parent_id {
                        out.extend(
                            self.episodes(s, series, Some(row.id))?
                                .into_iter()
                                .map(|v| v.row),
                        );
                    }
                }
                ItemKind::Album | ItemKind::Artist => {
                    out.extend(self.all_visible_rows(
                        s,
                        ItemQuery {
                            parent: Some(row.id),
                            recursive: true,
                            kinds: vec![ItemKind::Track],
                            sort: vec![(SortField::TrackNumber, SortOrder::Ascending)],
                            ..ItemQuery::default()
                        },
                    )?);
                }
                ItemKind::Collection => {
                    let members = match &self.inner.meta {
                        Some(m) => m.collection_members(row.id)?,
                        None => Vec::new(),
                    };
                    out.extend(self.expand_playable(s, &members)?);
                }
                k if Self::media_of(k).is_some() => out.push(row),
                _ => {}
            }
        }
        Ok(out)
    }

    /// New entries for `rows` that fit a `media` list.
    fn new_entries(rows: Vec<ItemRow>, media: PlaylistMedia) -> Vec<NewEntry> {
        rows.into_iter()
            .filter(|r| Self::media_of(r.kind) == Some(media))
            .map(|r| NewEntry {
                item: r.id,
                content_key: r.content_key,
            })
            .collect()
    }

    /// Makes a playlist. `media` comes from the client or from the first playable item (default
    /// audio, as Jellyfin does). Items that are unknown, hidden or of the other media type are skipped.
    pub fn create_playlist(
        &self,
        s: &Session,
        name: &str,
        media: Option<PlaylistMedia>,
        ids: &[Id],
    ) -> Result<Playlist> {
        let name = Self::clean_name(name)?;
        if ids.len() > MAX_IDS_PER_CALL {
            return Err(EngineError::invalid("ids", "at most 10000 items per call"));
        }
        let rows = self.expand_playable(s, ids)?;
        let media = media
            .or_else(|| rows.iter().find_map(|r| Self::media_of(r.kind)))
            .unwrap_or(PlaylistMedia::Audio);
        let mut entries = Self::new_entries(rows, media);
        entries.truncate(MAX_PLAYLIST_ENTRIES as usize);
        let now = self.now();
        let p = Playlist {
            id: Id::from_bytes(rand::random::<[u8; 16]>()),
            owner: s.user.id,
            name,
            media,
            created_at: now,
            updated_at: now,
            entry_count: entries.len() as u32,
            rule: None,
        };
        self.pl()?.create_playlist(p.clone(), entries)?;
        Ok(p)
    }

    /// Makes a list of films or episodes that fills itself.
    pub fn create_rule_playlist(
        &self,
        s: &Session,
        name: &str,
        rule: &crate::list_rule::ListRule,
    ) -> Result<Playlist> {
        let now = self.now();
        let p = Playlist {
            id: Id::from_bytes(rand::random::<[u8; 16]>()),
            owner: s.user.id,
            name: Self::clean_name(name)?,
            media: PlaylistMedia::Video,
            created_at: now,
            updated_at: now,
            entry_count: 0,
            rule: Some(rule.stored()?),
        };
        let id = p.id;
        self.pl()?.create_playlist(p, Vec::new())?;
        self.playlist(s, id)
    }

    /// The caller's playlists, A to Z.
    /// Without a playlist store there are no lists: an empty list, not a 404.
    /// The lists made from `.m3u` files of the person's libraries come with them, read-only.
    pub fn playlists(&self, s: &Session) -> Result<Vec<Playlist>> {
        self.playlists_as(s, None, true)
    }

    /// [`Core::playlists`] for somebody who reads the entries anyway: `entry_count` may name more
    /// than the person can see, and a list that fills itself names nothing.
    pub fn playlists_uncounted(&self, s: &Session) -> Result<Vec<Playlist>> {
        self.playlists_as(s, None, false)
    }

    /// Whether the caller has any: nothing is counted for it.
    pub fn has_playlists(&self, s: &Session) -> Result<bool> {
        if let Some(r) = &self.inner.playlists
            && !r.playlists_of(s.user.id)?.is_empty()
        {
            return Ok(true);
        }
        Ok(!self.tree_lists(s)?.is_empty())
    }

    /// The caller's music playlists, A to Z.
    pub fn music_playlists(&self, s: &Session) -> Result<Vec<Playlist>> {
        self.playlists_as(s, Some(PlaylistMedia::Audio), true)
    }

    fn playlists_as(
        &self,
        s: &Session,
        media: Option<PlaylistMedia>,
        count: bool,
    ) -> Result<Vec<Playlist>> {
        let other = |p: &Playlist| media.is_some_and(|m| m != p.media);
        let mut own = Vec::new();
        if let Some(r) = &self.inner.playlists {
            own = r.playlists_of(s.user.id)?;
            own.retain(|p| !other(p));
            for p in own.iter_mut().filter(|_| count) {
                let id = p.id;
                if let Some(rule) = &p.rule {
                    let all = self.rule_entries(s, id, rule)?;
                    p.entry_count = u32::try_from(all.len()).unwrap_or(u32::MAX);
                    continue;
                }
                self.count_seen(s, p, || r.entries(id))?;
            }
        }
        let tree = self.tree_lists(s)?;
        if !tree.is_empty() {
            for r in &tree {
                let mut p = Self::tree_as_playlist(r);
                if other(&p) {
                    continue;
                }
                if count {
                    self.count_seen(s, &mut p, || Ok(Self::tree_entries(r)))?;
                }
                own.push(p);
            }
            own.sort_by_key(|p| p.name.to_lowercase());
        }
        Ok(own)
    }

    /// Whether this list comes from a file of a library (read-only, no owner).
    pub fn is_library_playlist(&self, s: &Session, id: Id) -> Result<bool> {
        Ok(self.tree_list(s, id)?.is_some())
    }

    pub fn playlist(&self, s: &Session, id: Id) -> Result<Playlist> {
        let (mut p, all) = self.playlist_with_entries(s, id)?;
        self.count_seen(s, &mut p, || Ok(all))?;
        Ok(p)
    }

    pub fn rename_playlist(&self, s: &Session, id: Id, name: &str) -> Result<Playlist> {
        self.own_playlist(s, id)?;
        let name = Self::clean_name(name)?;
        self.pl()?.rename_playlist(id, &name, self.now())?;
        self.playlist(s, id)
    }

    pub fn delete_playlist(&self, s: &Session, id: Id) -> Result<()> {
        self.own_playlist(s, id)?;
        self.pl()?.delete_playlist(id)?;
        Ok(())
    }

    /// Adds items (folders open into their tracks or episodes) at `position` or the end; returns
    /// the new entry ids. Nothing playable = nothing added and an empty answer, as in Jellyfin.
    pub fn add_to_playlist(
        &self,
        s: &Session,
        id: Id,
        ids: &[Id],
        position: Option<i64>,
    ) -> Result<Vec<Id>> {
        let p = self.kept_playlist(s, id)?;
        if ids.len() > MAX_IDS_PER_CALL {
            return Err(EngineError::invalid("ids", "at most 10000 items per call"));
        }
        let rows = self.expand_playable(s, ids)?;
        let entries = Self::new_entries(rows, p.media);
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        if u64::from(p.entry_count) + entries.len() as u64 > u64::from(MAX_PLAYLIST_ENTRIES) {
            return Err(EngineError::invalid(
                "ids",
                "a playlist holds at most 50000 items",
            ));
        }
        self.pl()?.add_entries(id, entries, position, self.now())
    }

    /// Moves an entry so it ends at `new_index` of what the caller sees (Jellyfin counts only visible entries).
    pub fn move_playlist_entry(
        &self,
        s: &Session,
        id: Id,
        entry: Id,
        new_index: i64,
    ) -> Result<()> {
        self.kept_playlist(s, id)?;
        let all = self.pl()?.entries(id)?;
        let seen = self.visible_entries(s, &all)?;
        let Some(want) = all.iter().position(|e| e.id == entry) else {
            return Err(EngineError::NotFound);
        };
        // Hidden entries do not count: the target is the place of the visible entry now at `new_index`.
        let target = if let Some(at_new) = seen.get(usize::try_from(new_index.max(0)).unwrap_or(0))
        {
            all.iter().position(|e| e.id == at_new.id).unwrap_or(want)
        } else {
            all.len().saturating_sub(1)
        };
        let ok =
            self.pl()?
                .move_entry(id, entry, i64::try_from(target).unwrap_or(0), self.now())?;
        if ok {
            Ok(())
        } else {
            Err(EngineError::NotFound)
        }
    }

    pub fn remove_from_playlist(&self, s: &Session, id: Id, entries: &[Id]) -> Result<u32> {
        self.kept_playlist(s, id)?;
        self.pl()?.remove_entries(id, entries, self.now())
    }

    /// The entries of `all` the caller can see right now, in order. A person who has no
    /// restriction needs no per-item check (the repo already left out missing items).
    fn visible_entries(
        &self,
        s: &Session,
        all: &[engine_domain::PlaylistEntry],
    ) -> Result<Vec<engine_domain::PlaylistEntry>> {
        if self.sight(s) == engine_domain::Visibility::default() {
            return Ok(all.iter().filter(|e| e.item.is_some()).cloned().collect());
        }
        let rows = self.rows_of(s, all)?;
        Ok(all
            .iter()
            .filter(|e| e.item.is_some_and(|i| rows.contains_key(&i)))
            .cloned()
            .collect())
    }

    /// The rows the caller can see behind these entries.
    fn rows_of(
        &self,
        s: &Session,
        entries: &[engine_domain::PlaylistEntry],
    ) -> Result<HashMap<Id, ItemRow>> {
        let mut want: Vec<Id> = entries.iter().filter_map(|e| e.item).collect();
        want.sort_unstable();
        want.dedup();
        let mut rows: HashMap<Id, ItemRow> = HashMap::with_capacity(want.len());
        for chunk in want.chunks(CHUNK) {
            for r in self.visible_rows(
                s,
                ItemQuery {
                    ids: chunk.to_vec(),
                    limit: ItemQuery::MAX_LIMIT,
                    skip_total: true,
                    ..ItemQuery::default()
                },
            )? {
                rows.insert(r.id, r);
            }
        }
        Ok(rows)
    }

    /// The tracks among these the person may see.
    pub fn tracks_seen(&self, s: &Session, ids: &[Id]) -> Result<HashSet<Id>> {
        let mut out = HashSet::with_capacity(ids.len());
        for chunk in ids.chunks(CHUNK) {
            let q = ItemQuery {
                ids: chunk.to_vec(),
                kinds: vec![ItemKind::Track],
                limit: ItemQuery::MAX_LIMIT,
                skip_total: true,
                no_files: true,
                ..ItemQuery::default()
            };
            out.extend(self.visible_rows(s, q)?.into_iter().map(|r| r.id));
        }
        Ok(out)
    }

    /// The same for somebody who is not there: a song that arrives is put into the playlist of whoever may see it.
    pub fn tracks_seen_by(&self, user: Id, ids: &[Id]) -> Result<HashSet<Id>> {
        match self.r().users.get(user)? {
            Some(u) => self.tracks_seen(&Session::of_user(u), ids),
            None => Ok(HashSet::new()),
        }
    }

    /// What somebody is called, for lists of what people asked for.
    pub fn user_name(&self, user: Id) -> Option<String> {
        self.r().users.get(user).ok().flatten().map(|u| u.name)
    }

    /// How many of the entries before each place in `gaps` (counted over all entries) the caller sees.
    pub fn playlist_places(&self, s: &Session, id: Id, gaps: &[u32]) -> Result<Vec<u32>> {
        self.kept_playlist(s, id)?;
        let all = self.pl()?.entries(id)?;
        let seen: Vec<u32> = self
            .visible_entries(s, &all)?
            .iter()
            .map(|e| e.pos)
            .collect();
        let before = |g: &u32| u32::try_from(seen.partition_point(|p| p < g)).unwrap_or(u32::MAX);
        Ok(gaps.iter().map(before).collect())
    }

    /// The items the caller sees in a playlist, a page of them (`u32::MAX`: all), with their user data.
    pub fn playlist_items(
        &self,
        s: &Session,
        id: Id,
        start: u32,
        limit: u32,
    ) -> Result<Page<PlaylistItem>> {
        let (_, all) = self.playlist_with_entries(s, id)?;
        let seen = self.visible_entries(s, &all)?;
        let total = seen.len();
        let wanted: Vec<engine_domain::PlaylistEntry> = seen
            .into_iter()
            .skip(start as usize)
            .take(limit as usize)
            .collect();
        let rows = self.rows_of(s, &wanted)?;
        let window: Vec<(engine_domain::PlaylistEntry, ItemRow)> = wanted
            .into_iter()
            .filter_map(|e| {
                let r = rows.get(&e.item?)?.clone();
                Some((e, r))
            })
            .collect();
        // A long playlist is read in parts, as every long list.
        let mut views = Vec::with_capacity(window.len());
        for part in window.chunks(ItemQuery::MAX_LIMIT as usize) {
            let rows = part.iter().map(|(_, r)| r.clone()).collect();
            views.extend(self.enrich(s, rows, false)?);
        }
        let items = window
            .into_iter()
            .zip(views)
            .enumerate()
            .map(|(i, ((e, _), view))| PlaylistItem {
                entry: e.id,
                index: start + i as u32,
                view,
            })
            .collect();
        Ok(Page {
            items,
            total: Some(total as u64),
            start,
        })
    }

    /// Entry id and item id of everything in the list, also of what the caller may not see: only to
    /// look the items up with the caller's rights, as [`Core::song_lengths`] does.
    pub fn playlist_item_ids_unchecked(&self, s: &Session, id: Id) -> Result<Vec<(Id, Id)>> {
        let (_, all) = self.playlist_with_entries(s, id)?;
        Ok(all
            .into_iter()
            .filter_map(|e| Some((e.id, e.item?)))
            .collect())
    }

    /// Entry id and item id of everything the caller sees, in order (Jellyfin `GET /Playlists/{id}`).
    pub fn playlist_item_ids(&self, s: &Session, id: Id) -> Result<Vec<(Id, Id)>> {
        let (_, all) = self.playlist_with_entries(s, id)?;
        Ok(self
            .visible_entries(s, &all)?
            .into_iter()
            .filter_map(|e| Some((e.id, e.item?)))
            .collect())
    }
}
