//! Repository traits. Synchronous; `engine-db` implements them, `engine-testkit` has fakes.
//! Async callers use `spawn_blocking` or the `Db` API (never call from an async task directly).

use std::collections::HashMap;
use std::path::PathBuf;

use crate::enums::{ItemKind, Provider};
use crate::error::Result;
use crate::job::{JobKind, JobRow, JobSpec};
use crate::missing::MissingTitles;
use crate::model::{
    ApiKey, Candidate, ChildCounts, Device, DirRow, FileRow, ImageOwner, ImageRow, ItemQuery,
    ItemRow, Library, NewLibrary, NewUser, Page, PlayEvent, Policy, ProviderRef, User,
    UserItemData, Visibility,
};
use crate::roots::RootChange;
use crate::scan::ScanState;
use crate::search_text::{TitleRow, TitleScope};
use crate::upsert::{DirRef, ItemUpsert, Tier1Info};
use swiftly_proto::Id;

/// Fingerprint of a folder that was read whole, under older scan rules.
pub const READ_BY_OLDER_RULES: i64 = 1;

pub trait LibraryRepo: Send + Sync {
    /// Checks the roots (`roots::validate_roots`, `EngineError::Invalid{field: "roots"}`).
    fn create(&self, new: NewLibrary) -> Result<Library>;
    /// Replaces the roots by SET comparison; it can not express a rename. The same set in another
    /// order is a no-op (the stored order stays). Roots that are no longer listed get their dirs
    /// marked missing; new roots are added; no dir is ever re-prefixed. To rename a root use
    /// [`LibraryRepo::change_roots`].
    fn update_roots(&self, id: Id, roots: Vec<PathBuf>) -> Result<Library>;
    /// Explicit root change (see [`RootChange`]), all in ONE transaction: renamed roots re-prefix
    /// their `dir.path`s (planned on the old paths, so swaps work; ids stay), removed roots mark
    /// their dirs missing at `now`, added roots add nothing else. Invalid when an `old` is not a
    /// root of the library or is named twice, or when the new roots overlap or two dirs would
    /// end up with the same path; then nothing changes.
    fn change_roots(&self, id: Id, changes: Vec<RootChange>, now: i64) -> Result<Library>;
    fn get(&self, id: Id) -> Result<Library>;
    fn list(&self) -> Result<Vec<Library>>;
    /// Deletes the library with its dirs, files and items. User data stays (it hangs on
    /// `content_key`, not on items).
    fn delete(&self, id: Id) -> Result<()>;
    /// [`LibraryRepo::delete`] by a person: its folders are remembered in [`LibraryRepo::left_out`]
    /// too, so the server does not make the library again by itself. Never touches a file.
    fn remove(&self, id: Id) -> Result<()> {
        self.delete(id)
    }
    /// A person wants no library for these folders: a library loses them, one with no other folder
    /// goes, and all of them are remembered. All in ONE transaction. Never touches a file.
    fn leave_out(&self, _folders: Vec<PathBuf>) -> Result<()> {
        Ok(())
    }
    /// Folders the server makes no library from by itself.
    fn left_out(&self) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }
    fn set_state(&self, id: Id, state: &ScanState) -> Result<()>;
    fn set_last_scan(&self, id: Id, at: i64) -> Result<()>;
    /// Changes the library type and marks every folder as unprocessed, so the next scan reads
    /// them all again under the new type. No-op when the type is the same.
    fn set_kind(&self, id: Id, kind: crate::LibraryKind) -> Result<()>;
    /// Changes only the name; the id and all that hangs on it stay. A name that said the type
    /// ("Filme") kept boot from guessing it: the type counts as chosen from then on. Invalid when
    /// the name is empty or another library has it.
    fn rename(&self, id: Id, name: &str) -> Result<Library>;
    /// Wizard step 2 in ONE transaction: creates `new` (each with `kind_chosen` set), retypes
    /// `retype` like [`LibraryRepo::set_kind`] and marks them chosen. Returns the ids of the
    /// created libraries in order. Any error (bad name, bad roots, unknown id) leaves nothing
    /// behind: no library made, no type changed, no flag set.
    fn save_choices(
        &self,
        new: Vec<NewLibrary>,
        retype: Vec<(Id, crate::LibraryKind)>,
    ) -> Result<Vec<Id>>;
    /// Records the scan rules the library was last read with. When they differ, every folder is
    /// marked unprocessed, so a library scanned under older naming rules is read again by the
    /// next scan and heals itself. No-op when the version is the same. Folders that were read get
    /// the fingerprint [`READ_BY_OLDER_RULES`], so what newer rules find there is told from what an
    /// interrupted scan left (0); version 0 makes all of them unread.
    fn set_scan_rules(&self, id: Id, version: u32) -> Result<()>;
    /// Saves the metadata language (`de-DE` or `de`), the country (`DE`) and the switches of
    /// the library. `None` language or country means "the server's own". Never starts a scan.
    fn set_options(
        &self,
        id: Id,
        language: Option<String>,
        country: Option<String>,
        options: crate::LibraryOptions,
    ) -> Result<Library>;
    /// Folders inside a library that stay out of it: they had a library of their own that not
    /// everybody could see, and it went away. A library made from such a folder opens it again.
    fn closed_folders(&self) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }
}

pub trait DirRepo: Send + Sync {
    /// Creates the dir row for `(library, abs_path)` or updates it. Never clashes across
    /// libraries: the same physical path in two libraries is two rows.
    fn upsert(
        &self,
        dir: &DirRef,
        parent_id: Option<Id>,
        fingerprint: i64,
        mtime_ns: i64,
        num_subdirs: u32,
        seen_at: i64,
    ) -> Result<DirRow>;
    fn find(&self, dir: &DirRef) -> Result<Option<DirRow>>;
    fn get(&self, id: Id) -> Result<Option<DirRow>>;
    /// Many folders by their id. One read for all.
    fn get_many(&self, ids: &[Id]) -> Result<HashMap<Id, DirRow>> {
        let mut out = HashMap::new();
        for id in ids {
            if let Some(d) = self.get(*id)? {
                out.insert(*id, d);
            }
        }
        Ok(out)
    }
    fn list(&self, library: Id) -> Result<Vec<DirRow>>;
    fn mark_missing(&self, id: Id, at: i64) -> Result<()>;
    fn mark_unreadable(&self, id: Id, at: i64) -> Result<()>;
    /// Deletes the dir row with its files; child dirs lose their `parent_id`. `NotFound` if unknown.
    fn delete(&self, id: Id) -> Result<()>;
}

pub trait FileRepo: Send + Sync {
    fn find_by_dir_name(&self, dir_id: Id, name: &str) -> Result<Option<FileRow>>;
    /// Move detection: rows of THIS library with the same size, mtime and inode that have no
    /// live file, i.e. `missing_since` is set. Never rows of other libraries or live rows.
    fn find_by_inode(
        &self,
        library: Id,
        size: u64,
        mtime_ns: i64,
        inode: u64,
    ) -> Result<Vec<FileRow>>;
    fn get(&self, id: Id) -> Result<Option<FileRow>>;
    fn list_dir(&self, dir_id: Id) -> Result<Vec<FileRow>>;
    fn set_probe(&self, file_id: Id, info: Tier1Info) -> Result<()>;
    /// The stored header data of a file, if any.
    fn media_info(&self, file_id: Id) -> Result<Option<Tier1Info>>;
    /// [`FileRepo::media_info`] of many files. One read for all.
    fn media_infos(&self, file_ids: &[Id]) -> Result<HashMap<Id, Tier1Info>> {
        let mut out = HashMap::new();
        for id in file_ids {
            if let Some(i) = self.media_info(*id)? {
                out.insert(*id, i);
            }
        }
        Ok(out)
    }
    /// The stored duration (ms, above 0 only) of each file that has one. One read for all.
    fn durations(&self, file_ids: &[Id]) -> Result<HashMap<Id, i64>> {
        let mut out = HashMap::new();
        for id in file_ids {
            if let Some(ms) = self
                .media_info(*id)?
                .and_then(|i| i.duration_ms)
                .filter(|d| *d > 0)
            {
                out.insert(*id, ms);
            }
        }
        Ok(out)
    }
    /// How much every video file is worth keeping previews for, higher is more: when the title came
    /// or was last watched by anyone (ms), and a month more for every play, up to a year.
    fn preview_worth(&self) -> Result<HashMap<Id, i64>> {
        Ok(HashMap::new())
    }
    /// Chapter marks of a file as `(start_ms, name)`, in order.
    fn chapters(&self, _file_id: Id) -> Result<Vec<(i64, Option<String>)>> {
        Ok(Vec::new())
    }
    /// Replaces the chapter marks of a file.
    fn set_chapters(&self, _file_id: Id, _chapters: &[(i64, Option<String>)]) -> Result<()> {
        Ok(())
    }
    fn mark_missing(&self, file_id: Id, at: i64) -> Result<()>;
    fn mark_unreadable(&self, file_id: Id, at: i64) -> Result<()>;
    /// Takes the unreadable mark off these files, so the next scan reads them again. Default:
    /// nothing.
    fn retry_unreadable(&self, _file_ids: &[Id]) -> Result<()> {
        Ok(())
    }
    /// Live files of the library that still need the probe or a frame grab: never probed (an
    /// interrupted scan, a restart, a drive that dropped out) or, with `frame_grabs`, a video
    /// without any primary image on its item.
    /// `(dir path, file name)`, at most `limit`; unreadable files are left out.
    fn needing_probe(
        &self,
        library: Id,
        frame_grabs: bool,
        limit: u32,
    ) -> Result<Vec<(PathBuf, String)>>;
    /// Live, probed audio files of the library whose item has no primary image and whose album
    /// has none either (a track that may carry embedded cover art). `(dir path, file name)`,
    /// at most `limit`; unreadable files are left out.
    fn needing_cover(&self, library: Id, limit: u32) -> Result<Vec<(PathBuf, String)>>;
    /// Live, probed audio files of the library whose stored tags were read by an older version
    /// of the tag reading (see `TAGS_VERSION`). `(dir path, file name)`, at most `limit`.
    fn needing_tags(&self, _library: Id, _limit: u32) -> Result<Vec<(PathBuf, String)>> {
        Ok(Vec::new())
    }
    /// Deletes the file row with its stored header data. `NotFound` if unknown.
    fn delete(&self, file_id: Id) -> Result<()>;
}

/// Where a cue sheet track lies in its album file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueTrack {
    pub file_id: Id,
    pub offset_ms: i64,
    /// `None`: to the end of the file.
    pub duration_ms: Option<i64>,
}

/// What the scan stores for a cue sheet track: the track whose file holds the album, and the slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueSlice {
    pub anchor: Id,
    pub offset_ms: i64,
    pub duration_ms: Option<i64>,
}

/// A playlist file (`.m3u`, `.m3u8`) found in a music library, as the scan stores it: the library's
/// own list (not a person's), its tracks in file order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePlaylist {
    /// Path of the list file below its library root (`Lists/Road.m3u`).
    pub rel_path: String,
    /// The file name without its extension.
    pub name: String,
    /// The tracks the lines matched, in order.
    pub tracks: Vec<Id>,
    /// Lines that matched no track of the library.
    pub missing: u32,
}

/// A stored [`TreePlaylist`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreePlaylistRow {
    pub id: Id,
    pub library: Id,
    pub list: TreePlaylist,
}

pub trait ItemRepo: Send + Sync {
    /// Writes a batch in one transaction and returns the ids in input order. `existing` keeps
    /// its id, otherwise a fresh id is made (never computed from keys). `InBatch` parents must
    /// stand before their children. Files are matched by `(dir, name)` and keep their ids.
    fn upsert_batch(&self, batch: Vec<ItemUpsert>) -> Result<Vec<Id>>;
    /// Films, then episodes, by the size of their picture; over the whole server.
    fn size_counts(&self) -> Result<[crate::SizeCounts; 2]> {
        Ok(Default::default())
    }
    /// Resolves unknown ids through `item_redirect`.
    fn by_id(&self, id: Id) -> Result<Option<ItemRow>>;
    /// Runs `f` so that all reads it makes share one read transaction (one snapshot, one BEGIN and
    /// COMMIT). Default: just runs `f`.
    fn read_scope(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        f()
    }
    /// Like [`ItemRepo::by_id`] for many ids at once (one read), keyed by the id that was asked
    /// for (a redirected id answers with the row it points to). Unknown ids are left out.
    fn by_ids(&self, ids: &[Id]) -> Result<HashMap<Id, ItemRow>> {
        let mut out = HashMap::new();
        for id in ids {
            if let Some(row) = self.by_id(*id)? {
                out.insert(*id, row);
            }
        }
        Ok(out)
    }
    /// For each `(root, kind)`: how many descendants of `kind` the user may see and has not
    /// played (`visibility` applies, extras and missing items never count). One read for all.
    fn unplayed_counts(
        &self,
        user: Id,
        visibility: &Visibility,
        roots: &[(Id, crate::enums::ItemKind)],
    ) -> Result<HashMap<Id, u32>> {
        let mut out = HashMap::new();
        for (root, kind) in roots {
            let q = |is_played| ItemQuery {
                parent: Some(*root),
                recursive: true,
                kinds: vec![*kind],
                is_played,
                limit: 0,
                user: Some(user),
                visibility: visibility.clone(),
                hide_missing: true,
                ..ItemQuery::default()
            };
            let total = self.query(&q(None))?.total.unwrap_or(0);
            let played = self.query(&q(Some(true)))?.total.unwrap_or(0);
            out.insert(
                *root,
                u32::try_from(total.saturating_sub(played)).unwrap_or(0),
            );
        }
        Ok(out)
    }
    fn query(&self, query: &ItemQuery) -> Result<Page<ItemRow>>;
    /// The titles of these kinds a search may mean, unsorted and without missing ones. NOT
    /// filtered by what somebody may see: the caller asks [`ItemRepo::query`] for the ids before
    /// anything of them leaves the server.
    fn titles_like(&self, kinds: &[ItemKind], scope: &TitleScope) -> Result<Vec<TitleRow>>;
    /// The distinct artist tags of the audio files of the tracks `query` selects (visibility,
    /// library and parent apply like in `query`; paging does not): an administrator's choice for
    /// a track replaces the file's tag. One read, never one per track; tracks without an artist
    /// tag add nothing. Unsorted.
    fn track_artist_tags(&self, query: &ItemQuery) -> Result<Vec<String>>;
    /// The artist tags of `track_artist_tags`, each with every album it stands in. The search text
    /// of `query` counts: with a name in it only the songs the search index finds are read.
    fn track_artist_albums(&self, query: &ItemQuery) -> Result<Vec<(String, Id)>>;
    /// The genres of the tracks `query` selects, each with its number of tracks and of albums, in
    /// one read; a track without genres of its own has its album's, else its artist's. `None`
    /// from a store that cannot count them.
    fn track_genres(&self, _query: &ItemQuery) -> Result<Option<Vec<(String, u64, u64)>>> {
        Ok(None)
    }
    /// The distinct years or tags of the items `query` selects (visibility, library and parent
    /// apply like in `query`; paging does not), in one read. Unsorted; tags may differ in case only.
    fn distinct(&self, query: &ItemQuery, what: crate::Distinct) -> Result<Vec<String>>;
    fn find_by_logical_key(&self, library: Id, key: &str) -> Result<Vec<Candidate>>;
    /// The book fields of an item (author, narrator, series, ISBN, ASIN ...); none for an item
    /// that has none. Stores without the table return none.
    fn book_meta(&self, _item: Id) -> Result<Option<crate::BookMeta>> {
        Ok(None)
    }
    /// Stores the book fields of an item; a `None` field keeps the stored value.
    fn set_book_meta(&self, _item: Id, _meta: &crate::BookMeta) -> Result<()> {
        Ok(())
    }
    /// Remembers whether a track has lyrics (a sidecar or embedded), as the scan saw it.
    fn set_has_lyrics(&self, _item: Id, _has: bool) -> Result<()> {
        Ok(())
    }
    /// Makes `item` a slice of the audio file of `anchor` (a cue sheet track), or, with `None`,
    /// an ordinary track again. The scan calls it once per track.
    fn set_cue_track(&self, _item: Id, _cue: Option<CueSlice>) -> Result<()> {
        Ok(())
    }
    /// The slice a track is cut from its album file, if it is a cue sheet track.
    fn cue_track(&self, item: Id) -> Result<Option<CueTrack>> {
        Ok(self.cue_tracks(&[item])?.remove(&item))
    }
    /// [`ItemRepo::cue_track`] for many items, one statement per chunk.
    fn cue_tracks(&self, _ids: &[Id]) -> Result<std::collections::HashMap<Id, CueTrack>> {
        Ok(std::collections::HashMap::new())
    }
    /// Stores the playlist files of a library: each list replaces the stored one with the same
    /// `rel_path`. With `replace_all`, stored lists not named here are removed (their file is gone).
    fn set_tree_playlists(
        &self,
        _library: Id,
        _lists: Vec<TreePlaylist>,
        _replace_all: bool,
        _now: i64,
    ) -> Result<()> {
        Ok(())
    }
    /// The playlist files of a library, by name.
    fn tree_playlists(&self, _library: Id) -> Result<Vec<TreePlaylistRow>> {
        Ok(Vec::new())
    }
    /// The cue tracks cut from `file` (to mark them missing with it).
    fn cue_items_of_file(&self, _file: Id) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// ReplayGain of the tracks and albums among `ids` (an album: the album gain of its tracks'
    /// tags); items without any are left out.
    fn gains_of(&self, _ids: &[Id]) -> Result<std::collections::HashMap<Id, crate::Gain>> {
        Ok(std::collections::HashMap::new())
    }
    /// Of `ids`, the tracks marked with lyrics by [`ItemRepo::set_has_lyrics`].
    fn tracks_with_lyrics(&self, _ids: &[Id]) -> Result<std::collections::HashSet<Id>> {
        Ok(std::collections::HashSet::new())
    }
    /// Titles like `item` (same kind, shared genres, tags, studios, people, close year), best
    /// first, inside `visibility`, at most `limit`. Stores without the data return none.
    fn similar(&self, _item: Id, _visibility: &Visibility, _limit: u32) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// The `tag` values of an item and of its season and series (Jellyfin's inherited tags).
    /// Stores without tags return none.
    fn inherited_tags(&self, _item: Id) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// [`ItemRepo::inherited_tags`] for many items; items without tags are left out.
    fn inherited_tags_many(&self, items: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
        let mut out = HashMap::new();
        for id in items {
            let tags = self.inherited_tags(*id)?;
            if !tags.is_empty() {
                out.insert(*id, tags);
            }
        }
        Ok(out)
    }
    /// What of [`ItemRepo::inherited_tags_many`] decides for a person without tag rules: the marks of
    /// unread titles alone.
    fn unread_marks_many(&self, items: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
        self.inherited_tags_many(items)
    }
    /// The rating each of these takes from its parent, or else from its grandparent.
    fn ratings_above(&self, items: &[Id]) -> Result<HashMap<Id, String>> {
        let rows = self.by_ids(items)?;
        let mut above: HashMap<Id, ItemRow> = HashMap::new();
        let mut next: Vec<Id> = rows.values().filter_map(|x| x.parent_id).collect();
        for _ in 0..2 {
            let found = self.by_ids(&next)?;
            next = found.values().filter_map(|x| x.parent_id).collect();
            above.extend(found);
        }
        let of = |row: &ItemRow| crate::inherited_rating(row, |id| above.get(&id).cloned());
        Ok(rows
            .values()
            .filter_map(|row| Some((row.id, of(row)?)))
            .collect())
    }
    /// The files of rows that were read without them ([`ItemQuery::no_files`]).
    fn fill_files(&self, rows: &mut [ItemRow]) -> Result<()> {
        let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        let mut whole = self.by_ids(&ids)?;
        for row in rows {
            if let Some(w) = whole.remove(&row.id) {
                row.files = w.files;
            }
        }
        Ok(())
    }
    /// Every distinct `tag` value in the library (lower-cased, sorted): suggestions for the
    /// parental tag lists. Stores without tags return none.
    fn all_tags(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn find_by_content_key(&self, key: &str) -> Result<Vec<Id>>;
    /// The other versions of the films among `ids`: entries of the same library with the same number
    /// at TMDB or IMDb, also missing ones, never by name. Films without any are left out.
    /// Default: none.
    fn versions_of(&self, _ids: &[Id]) -> Result<HashMap<Id, Vec<Id>>> {
        Ok(HashMap::new())
    }
    /// Changes the key of an item. A series cascades to seasons, episodes and all their
    /// `user_item_data` rows, an album to its tracks, in ONE transaction (prefix replace; on a
    /// clash the newer `last_played_at` wins).
    fn set_content_key(&self, id: Id, new_key: &str) -> Result<()>;
    fn children_counts(&self, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>>;
    /// Total runtime (ms) of the tracks directly under each album: per track the probed duration
    /// of its first readable file, else the metadata runtime. One query for all `albums`; an album
    /// without a known track runtime is absent.
    fn album_runtimes(&self, albums: &[Id]) -> Result<HashMap<Id, i64>>;
    /// Merge, split, re-match or Jellyfin import: `old_id` now resolves to `new_id`.
    /// Marks items as missing at `at`; an item that already has a mark keeps the older one. An
    /// upsert of the item clears the mark. Any unknown id is `NotFound` and nothing changes.
    fn mark_missing(&self, ids: &[Id], at: i64) -> Result<()>;
    /// Marks what a scan left without anything to show: items whose every file is missing, then
    /// containers without a visible child. Returns the ids. Default: nothing.
    fn hide_empty(&self, _library: Id, _at: i64) -> Result<Vec<Id>> {
        Ok(Vec::new())
    }
    /// The artists of a library that go by one name (their keys are `key`, or `key:` and more) with
    /// their songs on disk. Default: knows of none.
    fn namesakes(&self, _library: Id, _key: &str) -> Result<crate::namesakes::Namesakes> {
        Ok(crate::namesakes::Namesakes::default())
    }
    /// An artist nobody could tell turned out to be the one with this key: the entry gets the key
    /// and keeps all it has. When there is an entry with the key already, that one gets the user
    /// data. Default: nothing.
    fn artist_becomes(&self, _artist: Id, _logical: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    /// The key parts of the artists of a music library (`lisa`, `lisa:<id>`), in the order they
    /// came. Default: none.
    fn artist_parts(&self, _library: Id) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    /// A scan of a music library begins: what is new from here on is told from what was there.
    /// Default: nothing.
    fn songs_start_moving(&self, _library: Id) -> Result<()> {
        Ok(())
    }
    /// The scan is over: what people did with albums and artists goes where their songs went since
    /// [`Self::songs_start_moving`]. To all of the new ones when one became several, unless what a
    /// person did with the songs says who was meant. Default: nothing.
    fn songs_have_moved(&self, _library: Id) -> Result<()> {
        Ok(())
    }
    /// The file of this song is gone, and the library has the same song of the same album as another
    /// file: that one gets all that hung on it. Returns which it is. Default: nothing.
    fn song_lives_on(&self, _gone: Id) -> Result<Option<Id>> {
        Ok(None)
    }
    /// A lookup found that these albums of one artist are by several of that name, each with the
    /// MusicBrainz id of who made it: the next scan files them there. Default: nothing.
    fn albums_are_by(&self, _albums: Vec<(Id, String)>) -> Result<()> {
        Ok(())
    }
    /// Corrects who an artist is. An id or a title set by hand stays. With another id, the picture
    /// and the text that were fetched for the old one go. Returns whether anything changed.
    /// Default: nothing.
    fn settle_artist(&self, _artist: Id, _who: &crate::namesakes::ArtistFix) -> Result<bool> {
        Ok(false)
    }
    /// A film moved by copy and delete has two entries with the same `logical_key`: `keep` gets the
    /// files, extras, collections and user data of `from`, whose id redirects to it. `false` and
    /// nothing changes when the two are not the same film or `from` was edited by hand.
    fn take_over(&self, _keep: Id, _from: Id) -> Result<bool> {
        Ok(false)
    }
    /// Deletes every item whose `missing_since` is strictly before `at`, with its descendants,
    /// files, header data and provider refs; returns the number of items removed. User data and
    /// `item_redirect` rows stay.
    fn purge_missing_before(&self, at: i64) -> Result<u32>;
    /// [`ItemRepo::purge_missing_before`] limited to one library (items and their folder rows).
    fn purge_missing_in_library(&self, library: Id, at: i64) -> Result<u32>;
    /// What a removal of everything missing in `library` would take, latest first. What goes with
    /// its series, season or album is counted there and is no entry of its own. One that holds no
    /// title at all, or an extra on its own, is neither listed nor taken; only the nightly purge clears it away.
    fn missing_titles(&self, library: Id, offset: u32, limit: u32) -> Result<MissingTitles>;
    /// Removes exactly the list with this `stamp` like [`ItemRepo::purge_missing_in_library`] and
    /// returns its length. In one step with the check: `Conflict` and nothing changes when the
    /// list is another one by now or the library is being read.
    fn remove_missing(&self, library: Id, stamp: &str) -> Result<u32>;
    /// True while at least 20 titles and more than a quarter of the library are missing since one
    /// and the same scan: more likely a disk that is away than somebody who deleted them.
    fn vanished_at_once(&self, _library: Id) -> Result<bool> {
        Ok(false)
    }
    fn add_redirect(&self, old_id: Id, new_id: Id, reason: &str, at: i64) -> Result<()>;
    /// For an episode scanned with an absolute number only: `Some(false)` while its season and
    /// episode are still the stand-in, `Some(true)` once mapped, `None` for any other item.
    fn abs_state(&self, _episode: Id) -> Result<Option<bool>> {
        Ok(None)
    }
    /// Gives a stand-in episode its real season and episode: it moves under that season of its
    /// series (made when missing) and keeps its id, content key and user data. `false` when the
    /// episode is not a stand-in (a number that came from the file name is never replaced).
    fn map_abs_episode(&self, _episode: Id, _season: u32, _number: u32) -> Result<bool> {
        Ok(false)
    }
}

pub trait UserRepo: Send + Sync {
    fn create(&self, new: NewUser) -> Result<User>;
    fn get(&self, id: Id) -> Result<Option<User>>;
    fn by_name(&self, name: &str) -> Result<Option<User>>;
    fn list(&self) -> Result<Vec<User>>;
    fn set_policy(&self, id: Id, policy: Policy) -> Result<()>;
    fn set_password_hash(&self, id: Id, hash: Option<String>) -> Result<()>;
    /// Where the account comes from (`model::MOVED`, `model::INVITED`): see `User::password_missing`.
    fn set_auth_provider(&self, id: Id, provider: &str) -> Result<()>;
    /// Success resets `failed_logins` and sets `last_login_at`; failure counts up.
    fn record_login(&self, id: Id, success: bool, at: i64) -> Result<()>;
    fn set_locked_until(&self, id: Id, until: Option<i64>) -> Result<()>;
    /// Sets or clears the PIN (easy password) hash.
    fn set_pin_hash(&self, id: Id, hash: Option<String>) -> Result<()>;
    /// Replaces the stored client configuration (display preferences).
    fn set_config(&self, id: Id, config: serde_json::Value) -> Result<()>;
    /// Removes the user with devices and watched data. `NotFound` if unknown.
    fn delete(&self, id: Id) -> Result<()>;
    /// The user an old id (from an import) stands for; `None` if the id is no alias.
    fn by_alias(&self, alias: Id) -> Result<Option<Id>>;
    /// Old ids of a user, oldest first.
    fn aliases(&self, user: Id) -> Result<Vec<Id>>;
    /// Records `alias` for `user`. Returns false (nothing written) when the id is already a user id or
    /// the alias of another user; the same pair twice is true and a no-op.
    fn add_alias(&self, user: Id, alias: Id, source: &str, now: i64) -> Result<bool>;
}

/// Start and stop events of play sessions, for statistics and the yearly Replay.
pub trait PlayEventRepo: Send + Sync {
    fn insert(&self, event: PlayEvent) -> Result<()>;
    /// Newest first.
    fn recent(&self, limit: u32) -> Result<Vec<PlayEvent>>;
    /// Deletes events older than `before` (Unix ms); returns the number removed.
    fn prune_before(&self, before: i64) -> Result<u32>;
    /// Deletes every event; returns the number removed.
    fn clear(&self) -> Result<u32>;
}

/// Whether a person signed in before with this device, or from this address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Known {
    pub device: bool,
    pub address: bool,
}

pub trait DeviceRepo: Send + Sync {
    /// Whether `user` signed in with the right password on this device or from this address since `since` (Unix ms).
    fn known(&self, user: Id, device_id: &str, address: &str, since: i64) -> Result<Known> {
        let _ = (user, device_id, address, since);
        Ok(Known::default())
    }
    /// Remembers a right password; an empty value is none. Written at most once a day for the same one.
    fn note_known(&self, user: Id, device_id: &str, address: &str, now: i64) -> Result<()> {
        let _ = (user, device_id, address, now);
        Ok(())
    }
    /// A new login of the same `(user, device_id)` REPLACES the row (token rotation).
    fn replace_on_login(&self, device: Device) -> Result<Device>;
    fn by_token_hash(&self, token_hash: &str) -> Result<Option<Device>>;
    fn touch(&self, id: Id, at: i64, ip: Option<&str>) -> Result<()>;
    /// Devices seen at or after `since` (`/Sessions` shows the last hour).
    fn list_seen_since(&self, since: i64) -> Result<Vec<Device>>;
    fn delete(&self, id: Id) -> Result<()>;
    /// Signs a user out everywhere: deletes all devices of `user` except `except` (the current
    /// one). Returns the number removed.
    fn delete_for_user(&self, user: Id, except: Option<Id>) -> Result<u32>;
    /// Deletes every device last seen before `before` (Unix ms): the rows whose token stopped
    /// working anyway. Returns the number removed.
    fn prune_idle_before(&self, before: i64) -> Result<u32>;
}

/// API keys. Only hashes are stored; a lookup is by hash.
pub trait ApiKeyRepo: Send + Sync {
    /// `Invalid` when the hash exists already.
    fn create(&self, key: ApiKey) -> Result<ApiKey>;
    fn by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>>;
    fn list(&self) -> Result<Vec<ApiKey>>;
    fn delete(&self, id: Id) -> Result<()>;
    /// Sets `last_used_at` when it is empty or older than a minute before `at`.
    fn mark_used(&self, id: Id, at: i64) -> Result<()>;
}

pub trait UserItemDataRepo: Send + Sync {
    fn get(&self, user: Id, content_key: &str) -> Result<Option<UserItemData>>;
    fn set(&self, data: UserItemData) -> Result<()>;
    /// Writes many rows in one transaction where the store can (default: one by one).
    fn set_many(&self, data: Vec<UserItemData>) -> Result<()> {
        data.into_iter().try_for_each(|d| self.set(d))
    }
    fn get_many(&self, user: Id, content_keys: &[String]) -> Result<Vec<UserItemData>>;
    fn list_for_user(&self, user: Id) -> Result<Vec<UserItemData>>;
    /// Notes that `user` heard this song at `at` (Unix ms). `false`: that play is known already.
    fn note_heard(&self, _user: Id, _content_key: &str, _at: i64) -> Result<bool> {
        Ok(true)
    }
    /// `user` does not want this series as their next episode until they watch more of it.
    fn dismiss_next(&self, _user: Id, _series_key: &str, _at: i64) -> Result<()> {
        Ok(())
    }
    /// The series taken out that way and when, by content key.
    fn dismissed_next(&self, _user: Id) -> Result<HashMap<String, i64>> {
        Ok(HashMap::new())
    }
}

pub trait JobRepo: Send + Sync {
    /// Idempotent over `(kind, key)`: a `done`/`failed` row is queued again, a `queued`/`running`
    /// row only gets the higher priority.
    fn enqueue(&self, spec: JobSpec, now: i64) -> Result<Id>;
    /// Takes the next due job of the kind and leases it until `now + lease_ms`.
    fn claim(&self, kind: JobKind, now: i64, lease_ms: i64) -> Result<Option<JobRow>>;
    fn heartbeat(&self, id: Id, now: i64, lease_ms: i64) -> Result<()>;
    fn complete(&self, id: Id, now: i64) -> Result<()>;
    /// `attempts >= 5` ends as `failed`, otherwise the job is queued again.
    fn fail(&self, id: Id, error: &str, now: i64) -> Result<()>;
    /// The job could not even begin (its drive is away): it is queued again from `not_before` on,
    /// and this attempt does not count.
    fn put_back(&self, id: Id, error: &str, not_before: i64) -> Result<()>;
    fn get(&self, id: Id) -> Result<Option<JobRow>>;
    /// Expired leases go back to `queued` (done at start).
    fn requeue_expired(&self, now: i64) -> Result<u32>;
}

pub trait SettingRepo: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<serde_json::Value>>;
    fn set(&self, key: &str, value: serde_json::Value, now: i64) -> Result<()>;
    fn list(&self) -> Result<Vec<(String, serde_json::Value)>>;
    /// Deletes the key (no error when it is absent).
    fn remove(&self, key: &str) -> Result<()>;
}

pub trait ImageRepo: Send + Sync {
    fn set(&self, image: ImageRow) -> Result<()>;
    fn list(&self, owner: ImageOwner, owner_id: Id) -> Result<Vec<ImageRow>>;
    /// The pictures of many owners at once (one read), each owner's in stored order; owners
    /// without pictures are left out.
    fn list_many(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<HashMap<Id, Vec<ImageRow>>> {
        let mut out = HashMap::new();
        for id in owner_ids {
            let v = self.list(owner, *id)?;
            if !v.is_empty() {
                out.insert(*id, v);
            }
        }
        Ok(out)
    }
    /// The cover candidates a series, season or album can borrow, for many roots in one read:
    /// per root the first-primary pictures of its episodes (series, season: descendants) or
    /// tracks (album: children) in play order, at most 200 (300) items looked at. The caller takes
    /// the first whose file is there. `None` = this store cannot answer in one read; the caller
    /// asks per root.
    fn borrowed_covers(
        &self,
        _roots: &[(Id, crate::enums::ItemKind)],
    ) -> Result<Option<HashMap<Id, Vec<ImageRow>>>> {
        Ok(None)
    }
    /// The first primary or poster picture (index 0) among `owner_ids`, in that order. One
    /// store call instead of one per owner.
    fn first_primary(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<Option<ImageRow>> {
        for id in owner_ids {
            let found = self
                .list(owner, *id)?
                .into_iter()
                .find(|i| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster"));
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }
    fn delete_for_owner(&self, owner: ImageOwner, owner_id: Id) -> Result<()>;
    /// Removes the one picture of `kind` at `idx` (no error when there is none). Default: no-op.
    fn delete_one(&self, _owner: ImageOwner, _owner_id: Id, _kind: &str, _idx: u32) -> Result<()> {
        Ok(())
    }
    /// Every first picture (index 0) of kind primary/poster/backdrop/thumb of this owner kind,
    /// newest first (the image warm-up reads it). Default: none.
    fn list_warmable(&self, _owner: ImageOwner) -> Result<Vec<ImageRow>> {
        Ok(Vec::new())
    }
    /// Pictures whose file lies below `folder` (any owner), at most `limit` in the order of their
    /// row number, each with that number; `after` is the last one seen (0 at first). Default: none.
    fn list_below(&self, _folder: &str, _after: i64, _limit: u32) -> Result<Vec<(i64, ImageRow)>> {
        Ok(Vec::new())
    }
    /// The first cover (index 0, primary or poster) of each owner that has one, in the order of
    /// `owner_ids`. One read for all of them.
    fn primaries(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<Vec<ImageRow>> {
        let mut out = Vec::new();
        for id in owner_ids {
            out.extend(self.first_primary(owner, &[*id])?);
        }
        Ok(out)
    }
}

pub trait ProviderRefRepo: Send + Sync {
    fn set(&self, reference: ProviderRef) -> Result<()>;
    fn list(&self, item: Id) -> Result<Vec<ProviderRef>>;
    fn find(&self, provider: Provider, external_id: &str) -> Result<Vec<Id>>;
    /// Writes `reference` only when there is no row for that provider yet or the row is an unsure
    /// one (confidence below 1). A row from a file tag (no confidence) or a manual match (1.0) is
    /// never replaced. Returns whether it wrote. The database does the check and the write in one
    /// statement, so a scan that stores a tag id meanwhile can not be overwritten.
    fn set_if_unsure(&self, reference: ProviderRef) -> Result<bool> {
        let sure = self
            .list(reference.item_id)?
            .into_iter()
            .any(|r| r.provider == reference.provider && r.confidence.is_none_or(|c| c >= 1.0));
        if sure {
            return Ok(false);
        }
        self.set(reference)?;
        Ok(true)
    }
}
