//! `Store`: the `engine-domain` repository traits over a `Db`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use engine_domain::playlist_import::{
    AskedSong, GroupState, Held, ImportSlot, LibrarySong, MissingSong, OpenSong, PlaylistImport,
    PlaylistImportRepo, SongState,
};
use engine_domain::{
    ActivityEntry, ActivityQuery, ActivityRepo, ApiKey, ApiKeyRepo, Candidate, ChildCounts, Device,
    DeviceRepo, DirRef, DirRepo, DirRow, FileRepo, FileRow, Id, ImageOwner, ImageRepo, ImageRow,
    Invite, InviteRepo, ItemQuery, ItemRepo, ItemRow, ItemUpsert, JobKind, JobRepo, JobRow,
    JobSpec, Known, Library, LibraryRepo, MediaSegment, MissingTitles, NewEntry, NewLibrary,
    NewUser, NotifyRepo, NotifyTarget, OptimizedRepo, OptimizedVersion, Page, PlayEvent,
    PlayEventRepo, Playlist, PlaylistEntry, PlaylistRepo, Policy, Provider, ProviderRef,
    ProviderRefRepo, Result, RootChange, SameCut, ScanState, ScrobbleAccount, ScrobbleJob,
    ScrobbleRepo, ScrobbleService, SegmentRepo, SegmentSource, SettingRepo, Tier1Info, User,
    UserItemData, UserItemDataRepo, UserRepo,
};

use crate::db::{Db, DbOptions};
use crate::query;
use crate::repo::requests::Picture;
use crate::repo::{
    acoustid, activity, apikey, belongings, delete_asks, device, dir, file, heal, image, invite,
    issues, item, job, library, livetv, meta, misc, missing, namesakes, notice, notify, optimized,
    playevent, playlist, playlist_import, scrobble, segment, user, userdata, versions, watch_sync,
};

/// All repositories over one database. Cloning shares the database.
#[derive(Clone)]
pub struct Store {
    pub(crate) db: Db,
    #[cfg(feature = "testing")]
    _tmp: Option<std::sync::Arc<tempfile::TempDir>>,
}

impl Store {
    pub fn new_with(db: Db) -> Store {
        Store {
            db,
            #[cfg(feature = "testing")]
            _tmp: None,
        }
    }

    /// Opens (or creates) the database file.
    pub fn open(path: &Path, opts: DbOptions) -> Result<Store> {
        Ok(Store::new_with(Db::open(path, opts)?))
    }

    pub fn db(&self) -> &Db {
        &self.db
    }
}

#[cfg(feature = "testing")]
mod testing {
    use super::*;

    impl Default for Store {
        fn default() -> Self {
            Self::new()
        }
    }

    /// Helpers for the contract tests (engine-testkit's tests run against this type).
    impl Store {
        /// A store over a fresh temporary database.
        #[allow(clippy::expect_used)]
        pub fn new() -> Store {
            let dir = tempfile::tempdir().expect("temp dir");
            let db =
                Db::open(&dir.path().join("engine.db"), DbOptions::default()).expect("open db");
            db.set_clock(1_000_000);
            let store = Store {
                db,
                _tmp: Some(std::sync::Arc::new(dir)),
            };
            store.nothing_unread();
            store
        }
        /// Titles are put in by hand, there are no NFO files to read: all count as read, also those
        /// that come later.
        #[allow(clippy::expect_used)]
        pub fn nothing_unread(&self) {
            self.db
                .write_blocking(|tx| {
                    tx.conn()
                        .execute_batch(
                            "DROP TRIGGER IF EXISTS item_unread_new; DELETE FROM item_unread;",
                        )
                        .map_err(crate::sql::map_sql)
                })
                .expect("nothing unread");
        }
        pub fn set_now(&self, now: i64) {
            self.db.set_clock(now);
        }
        #[allow(clippy::expect_used)]
        pub fn all_items(&self) -> Vec<ItemRow> {
            self.db
                .read_blocking(|c| item::load_items(c, &item::all_ids(c)?))
                .expect("all_items")
        }
        pub fn current_rev(&self) -> u64 {
            self.db.committed_seq()
        }
        pub fn set_official_rating(&self, id: Id, rating: Option<&str>) -> Result<()> {
            let rating = rating.map(str::to_owned);
            self.db
                .write_blocking(move |tx| item::set_official_rating(tx, id, rating.as_deref()))
        }
        #[allow(clippy::expect_used)]
        pub fn new_generation(&self) {
            self.db.new_generation().expect("new generation");
        }
        /// The tombstone cleanup job: cursors below the current head expire.
        #[allow(clippy::expect_used)]
        pub fn expire_tombstones(&self) {
            self.db
                .write_blocking(|tx| {
                    use crate::sql::DbResult;
                    tx.conn()
                        .execute("UPDATE sync_state SET horizon = seq", [])
                        .db()?;
                    tx.conn().execute("DELETE FROM sync_tombstone", []).db()?;
                    Ok(())
                })
                .expect("expire tombstones");
        }
        #[allow(clippy::expect_used)]
        pub fn all_dirs(&self) -> Vec<DirRow> {
            self.db.read_blocking(dir::list_all).expect("all_dirs")
        }
        #[allow(clippy::expect_used)]
        pub fn all_files(&self) -> Vec<FileRow> {
            self.db.read_blocking(file::list_all).expect("all_files")
        }
    }
}

impl LibraryRepo for Store {
    fn create(&self, new: NewLibrary) -> Result<Library> {
        let id = self.db.write_blocking(move |tx| library::create(tx, new))?;
        LibraryRepo::get(self, id)
    }
    fn update_roots(&self, id: Id, roots: Vec<PathBuf>) -> Result<Library> {
        self.db
            .write_blocking(move |tx| library::update_roots(tx, id, roots))?;
        LibraryRepo::get(self, id)
    }
    fn change_roots(&self, id: Id, changes: Vec<RootChange>, now: i64) -> Result<Library> {
        self.db
            .write_blocking(move |tx| library::change_roots(tx, id, &changes, now))?;
        LibraryRepo::get(self, id)
    }
    fn get(&self, id: Id) -> Result<Library> {
        self.db.read_blocking(|c| library::library_by_id(c, id))
    }
    fn list(&self) -> Result<Vec<Library>> {
        self.db.read_blocking(library::list)
    }
    fn closed_folders(&self) -> Result<Vec<PathBuf>> {
        self.db.read_blocking(library::closed_folders)
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| library::delete(tx, id))
    }
    fn remove(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| library::remove(tx, id))
    }
    fn leave_out(&self, folders: Vec<PathBuf>) -> Result<()> {
        self.db
            .write_blocking(move |tx| library::leave_out(tx, &folders))
    }
    fn left_out(&self) -> Result<Vec<PathBuf>> {
        self.db.read_blocking(library::left_out)
    }
    fn set_state(&self, id: Id, state: &ScanState) -> Result<()> {
        let state = state.clone();
        self.db
            .write_blocking(move |tx| library::set_state(tx, id, &state))
    }
    fn set_last_scan(&self, id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| library::set_last_scan(tx, id, at))
    }
    fn set_scan_rules(&self, id: Id, version: u32) -> Result<()> {
        self.db
            .write_blocking(move |tx| library::set_scan_rules(tx, id, version))
    }
    fn set_kind(&self, id: Id, kind: engine_domain::LibraryKind) -> Result<()> {
        self.db
            .write_blocking(move |tx| library::set_kind(tx, id, kind))
    }
    fn rename(&self, id: Id, name: &str) -> Result<Library> {
        let name = name.to_owned();
        self.db
            .write_blocking(move |tx| library::rename_checked(tx, id, &name))?;
        LibraryRepo::get(self, id)
    }
    fn save_choices(
        &self,
        new: Vec<NewLibrary>,
        retype: Vec<(Id, engine_domain::LibraryKind)>,
    ) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| library::save_choices(tx, new, retype))
    }
    fn set_options(
        &self,
        id: Id,
        language: Option<String>,
        country: Option<String>,
        options: engine_domain::LibraryOptions,
    ) -> Result<Library> {
        self.db
            .write_blocking(move |tx| library::set_options(tx, id, language, country, options))?;
        LibraryRepo::get(self, id)
    }
}

impl DirRepo for Store {
    fn get_many(&self, ids: &[Id]) -> Result<HashMap<Id, DirRow>> {
        self.db.read_blocking(|c| dir::get_many(c, ids))
    }
    fn upsert(
        &self,
        d: &DirRef,
        parent_id: Option<Id>,
        fingerprint: i64,
        mtime_ns: i64,
        num_subdirs: u32,
        seen_at: i64,
    ) -> Result<DirRow> {
        let d = d.clone();
        let d2 = d.clone();
        self.db.write_blocking(move |tx| {
            dir::upsert(
                tx,
                &d,
                parent_id,
                fingerprint,
                mtime_ns,
                num_subdirs,
                seen_at,
            )
            .map(|_| ())
        })?;
        self.db
            .read_blocking(|c| dir::find(c, &d2))?
            .ok_or(engine_domain::EngineError::NotFound)
    }
    fn find(&self, d: &DirRef) -> Result<Option<DirRow>> {
        self.db.read_blocking(|c| dir::find(c, d))
    }
    fn get(&self, id: Id) -> Result<Option<DirRow>> {
        self.db.read_blocking(|c| dir::get(c, id))
    }
    fn list(&self, library: Id) -> Result<Vec<DirRow>> {
        self.db.read_blocking(|c| dir::list(c, library))
    }
    fn mark_missing(&self, id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| dir::mark_missing(tx, id, at))
    }
    fn mark_unreadable(&self, id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| dir::mark_unreadable(tx, id, at))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| dir::delete(tx, id))
    }
}

impl FileRepo for Store {
    fn find_by_dir_name(&self, dir_id: Id, name: &str) -> Result<Option<FileRow>> {
        self.db
            .read_blocking(|c| file::find_by_dir_name(c, dir_id, name))
    }
    fn find_by_inode(
        &self,
        library: Id,
        size: u64,
        mtime_ns: i64,
        inode: u64,
    ) -> Result<Vec<FileRow>> {
        self.db
            .read_blocking(|c| file::find_by_inode(c, library, size, mtime_ns, inode))
    }
    fn get(&self, id: Id) -> Result<Option<FileRow>> {
        self.db.read_blocking(|c| file::get(c, id))
    }
    fn list_dir(&self, dir_id: Id) -> Result<Vec<FileRow>> {
        self.db.read_blocking(|c| file::list_dir(c, dir_id))
    }
    fn set_probe(&self, file_id: Id, info: Tier1Info) -> Result<()> {
        self.db
            .write_blocking(move |tx| file::set_probe(tx, file_id, &info))
    }
    fn durations(&self, file_ids: &[Id]) -> Result<HashMap<Id, i64>> {
        self.db.read_blocking(|c| file::durations(c, file_ids))
    }
    fn preview_worth(&self) -> Result<HashMap<Id, i64>> {
        self.db.read_blocking(file::preview_worth)
    }
    fn media_infos(&self, file_ids: &[Id]) -> Result<HashMap<Id, Tier1Info>> {
        self.db.read_blocking(|c| file::media_infos(c, file_ids))
    }
    fn media_info(&self, file_id: Id) -> Result<Option<Tier1Info>> {
        self.db.read_blocking(|c| file::media_info(c, file_id))
    }
    fn chapters(&self, file_id: Id) -> Result<Vec<(i64, Option<String>)>> {
        self.db.read_blocking(|c| file::chapters(c, file_id))
    }
    fn set_chapters(&self, file_id: Id, chapters: &[(i64, Option<String>)]) -> Result<()> {
        let v = chapters.to_vec();
        self.db
            .write_blocking(move |tx| file::set_chapters(tx, file_id, &v))
    }
    fn needing_probe(
        &self,
        library: Id,
        frame_grabs: bool,
        limit: u32,
    ) -> Result<Vec<(std::path::PathBuf, String)>> {
        self.db
            .read_blocking(|c| file::needing_probe(c, library, frame_grabs, limit))
    }
    fn needing_cover(&self, library: Id, limit: u32) -> Result<Vec<(std::path::PathBuf, String)>> {
        self.db
            .read_blocking(move |c| file::needing_cover(c, library, limit))
    }
    fn needing_tags(&self, library: Id, limit: u32) -> Result<Vec<(std::path::PathBuf, String)>> {
        self.db
            .read_blocking(move |c| file::needing_tags(c, library, limit))
    }
    fn mark_missing(&self, file_id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| file::mark_missing(tx, file_id, at))
    }
    fn mark_unreadable(&self, file_id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| file::mark_unreadable(tx, file_id, at))
    }
    fn retry_unreadable(&self, file_ids: &[Id]) -> Result<()> {
        let ids = file_ids.to_vec();
        self.db
            .write_blocking(move |tx| file::retry_unreadable(tx, &ids))
    }
    fn delete(&self, file_id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| file::delete(tx, file_id))
    }
}

impl ItemRepo for Store {
    fn upsert_batch(&self, batch: Vec<ItemUpsert>) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| item::upsert_batch(tx, &batch))
    }
    fn size_counts(&self) -> Result<[engine_domain::SizeCounts; 2]> {
        self.db.read_blocking(item::size_counts)
    }
    fn by_id(&self, id: Id) -> Result<Option<ItemRow>> {
        self.db.read_blocking(|c| item::by_id(c, id))
    }
    fn read_scope(&self, f: &mut dyn FnMut() -> Result<()>) -> Result<()> {
        self.db.read_scope(f)
    }
    fn by_ids(&self, ids: &[Id]) -> Result<HashMap<Id, ItemRow>> {
        self.db.read_blocking(|c| item::by_ids(c, ids))
    }
    fn unplayed_counts(
        &self,
        user: Id,
        visibility: &engine_domain::Visibility,
        roots: &[(Id, engine_domain::ItemKind)],
    ) -> Result<HashMap<Id, u32>> {
        self.db.read_blocking(|c| {
            let mut out = HashMap::new();
            for kind in [
                engine_domain::ItemKind::Episode,
                engine_domain::ItemKind::Track,
            ] {
                let ids: Vec<Id> = roots.iter().filter(|r| r.1 == kind).map(|r| r.0).collect();
                if !ids.is_empty() {
                    out.extend(query::unplayed_counts(c, user, visibility, kind, &ids)?);
                }
            }
            Ok(out)
        })
    }
    fn query(&self, q: &ItemQuery) -> Result<Page<ItemRow>> {
        self.db.read_blocking(|c| {
            let (ids, total) = query::run(c, q)?;
            Ok(Page {
                items: if q.no_files {
                    item::load_bare(c, &ids)?
                } else {
                    item::load_items(c, &ids)?
                },
                total: Some(total),
                start: q.start,
            })
        })
    }
    fn titles_like(
        &self,
        kinds: &[engine_domain::ItemKind],
        scope: &engine_domain::search_text::TitleScope,
    ) -> Result<Vec<engine_domain::search_text::TitleRow>> {
        self.db
            .read_blocking(|c| query::titles_like(c, kinds, scope))
    }
    fn track_artist_tags(&self, q: &ItemQuery) -> Result<Vec<String>> {
        self.db.read_blocking(|c| query::track_artist_tags(c, q))
    }
    fn track_artist_albums(&self, q: &ItemQuery) -> Result<Vec<(String, Id)>> {
        self.db.read_blocking(|c| query::track_artist_albums(c, q))
    }
    fn track_genres(&self, q: &ItemQuery) -> Result<Option<Vec<(String, u64, u64)>>> {
        self.db
            .read_blocking(|c| query::track_genres(c, q))
            .map(Some)
    }
    fn distinct(&self, q: &ItemQuery, what: engine_domain::Distinct) -> Result<Vec<String>> {
        self.db.read_blocking(|c| query::distinct(c, q, what))
    }
    fn find_by_logical_key(&self, library: Id, key: &str) -> Result<Vec<Candidate>> {
        self.db
            .read_blocking(|c| item::find_by_logical_key(c, library, key))
    }
    fn book_meta(&self, item_id: Id) -> Result<Option<engine_domain::BookMeta>> {
        self.db.read_blocking(|c| item::book_meta(c, item_id))
    }
    fn set_book_meta(&self, item_id: Id, meta: &engine_domain::BookMeta) -> Result<()> {
        let m = meta.clone();
        self.db
            .write_blocking(move |tx| item::set_book_meta(tx, item_id, &m))
    }
    fn set_has_lyrics(&self, item_id: Id, has: bool) -> Result<()> {
        self.db
            .write_blocking(move |tx| item::set_has_lyrics(tx, item_id, has))
    }
    fn set_cue_track(&self, item_id: Id, cue: Option<engine_domain::CueSlice>) -> Result<()> {
        self.db
            .write_blocking(move |tx| item::set_cue_track(tx, item_id, cue))
    }
    fn cue_tracks(
        &self,
        ids: &[Id],
    ) -> Result<std::collections::HashMap<Id, engine_domain::CueTrack>> {
        self.db.read_blocking(|c| item::cue_tracks(c, ids))
    }
    fn set_tree_playlists(
        &self,
        library: Id,
        lists: Vec<engine_domain::TreePlaylist>,
        replace_all: bool,
        now: i64,
    ) -> Result<()> {
        self.db.write_blocking(move |tx| {
            item::set_tree_playlists(tx, library, &lists, replace_all, now)
        })
    }
    fn tree_playlists(&self, library: Id) -> Result<Vec<engine_domain::TreePlaylistRow>> {
        self.db.read_blocking(|c| item::tree_playlists(c, library))
    }
    fn cue_items_of_file(&self, file: Id) -> Result<Vec<Id>> {
        self.db.read_blocking(|c| item::cue_items_of_file(c, file))
    }
    fn gains_of(&self, ids: &[Id]) -> Result<std::collections::HashMap<Id, engine_domain::Gain>> {
        self.db.read_blocking(|c| item::gains_of(c, ids))
    }
    fn tracks_with_lyrics(&self, ids: &[Id]) -> Result<std::collections::HashSet<Id>> {
        self.db.read_blocking(|c| item::tracks_with_lyrics(c, ids))
    }
    fn similar(
        &self,
        item: Id,
        visibility: &engine_domain::Visibility,
        limit: u32,
    ) -> Result<Vec<Id>> {
        self.db
            .read_blocking(|c| query::similar(c, item, visibility, limit))
    }
    fn inherited_tags(&self, id: Id) -> Result<Vec<String>> {
        self.db.read_blocking(|c| item::inherited_tags(c, id))
    }
    fn inherited_tags_many(&self, ids: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
        self.db.read_blocking(|c| item::inherited_tags_many(c, ids))
    }
    fn unread_marks_many(&self, ids: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
        self.db.read_blocking(|c| item::unread_marks_many(c, ids))
    }
    fn ratings_above(&self, ids: &[Id]) -> Result<HashMap<Id, String>> {
        self.db.read_blocking(|c| item::ratings_above(c, ids))
    }
    fn fill_files(&self, rows: &mut [ItemRow]) -> Result<()> {
        let ids: Vec<Id> = rows.iter().map(|r| r.id).collect();
        let mut files = self.db.read_blocking(|c| file::of_items(c, &ids))?;
        for row in rows {
            row.files = files.remove(&row.id).unwrap_or_default();
        }
        Ok(())
    }
    fn all_tags(&self) -> Result<Vec<String>> {
        self.db.read_blocking(item::all_tags)
    }
    fn find_by_content_key(&self, key: &str) -> Result<Vec<Id>> {
        self.db.read_blocking(|c| item::item_ids_with_key(c, key))
    }
    fn versions_of(&self, ids: &[Id]) -> Result<HashMap<Id, Vec<Id>>> {
        self.db.read_blocking(|c| versions::others_many(c, ids))
    }
    fn set_content_key(&self, id: Id, new_key: &str) -> Result<()> {
        let key = new_key.to_owned();
        self.db
            .write_blocking(move |tx| item::set_content_key(tx, id, &key))
    }
    fn abs_state(&self, episode: Id) -> Result<Option<bool>> {
        self.db.read_blocking(|c| item::abs_state(c, episode))
    }
    fn map_abs_episode(&self, episode: Id, season: u32, number: u32) -> Result<bool> {
        self.db
            .write_blocking(move |tx| item::map_abs_episode(tx, episode, season, number))
    }
    fn children_counts(&self, parents: &[Id]) -> Result<HashMap<Id, ChildCounts>> {
        self.db.read_blocking(|c| item::children_counts(c, parents))
    }
    fn album_runtimes(&self, albums: &[Id]) -> Result<HashMap<Id, i64>> {
        self.db.read_blocking(|c| item::album_runtimes(c, albums))
    }
    fn mark_missing(&self, ids: &[Id], at: i64) -> Result<()> {
        let ids = ids.to_vec();
        self.db
            .write_blocking(move |tx| item::mark_missing(tx, &ids, at))
    }
    fn hide_empty(&self, library: Id, at: i64) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| heal::hide_empty(tx, library, at))
    }
    fn namesakes(&self, library: Id, key: &str) -> Result<engine_domain::namesakes::Namesakes> {
        self.db
            .read_blocking(|c| namesakes::of_name(c, library, key))
    }
    fn artist_becomes(&self, artist: Id, logical: &str, content: &str) -> Result<()> {
        let (logical, content) = (logical.to_owned(), content.to_owned());
        self.db
            .write_blocking(move |tx| namesakes::becomes(tx, artist, &logical, &content))
    }
    fn artist_parts(&self, library: Id) -> Result<Vec<String>> {
        self.db
            .read_blocking(move |c| namesakes::artist_parts(c, library))
    }
    fn songs_start_moving(&self, library: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| belongings::start(tx, library))
    }
    fn songs_have_moved(&self, library: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| belongings::settle(tx, library))
    }
    fn song_lives_on(&self, gone: Id) -> Result<Option<Id>> {
        // Most songs that go have no twin: that is found out without a place in the queue to write.
        let Some(twin) = self.db.read_blocking(move |c| belongings::twin(c, gone))? else {
            return Ok(None);
        };
        self.db
            .write_blocking(move |tx| belongings::song_lives_on(tx, gone, twin))
    }
    fn albums_are_by(&self, albums: Vec<(Id, String)>) -> Result<()> {
        use engine_domain::namesakes::ARTIST_LOOKUP_CONFIDENCE as SURE;
        self.db.write_blocking(move |tx| {
            (albums.iter()).try_for_each(|(al, by)| namesakes::album_is_by(tx, *al, by, SURE))
        })
    }
    fn settle_artist(&self, artist: Id, who: &engine_domain::namesakes::ArtistFix) -> Result<bool> {
        let who = who.clone();
        self.db
            .write_blocking(move |tx| namesakes::settle(tx, artist, &who))
    }
    fn take_over(&self, keep: Id, from: Id) -> Result<bool> {
        self.db
            .write_blocking(move |tx| heal::take_over(tx, keep, from))
    }
    fn vanished_at_once(&self, library: Id) -> Result<bool> {
        self.db
            .read_blocking(move |c| item::vanished_at_once(c, library))
    }
    fn purge_missing_before(&self, at: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| item::purge_missing_before(tx, at))
    }
    fn purge_missing_in_library(&self, library: Id, at: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| item::purge_missing_in_library(tx, library, at))
    }
    fn missing_titles(&self, library: Id, offset: u32, limit: u32) -> Result<MissingTitles> {
        self.db
            .read_blocking(|c| missing::list(c, library, offset, limit))
    }
    fn remove_missing(&self, library: Id, stamp: &str) -> Result<u32> {
        let stamp = stamp.to_owned();
        self.db
            .write_blocking(move |tx| missing::remove(tx, library, &stamp))
    }
    fn add_redirect(&self, old_id: Id, new_id: Id, reason: &str, at: i64) -> Result<()> {
        let reason = reason.to_owned();
        self.db
            .write_blocking(move |tx| item::add_redirect(tx, old_id, new_id, &reason, at))
    }
}

impl UserRepo for Store {
    fn by_alias(&self, alias: Id) -> Result<Option<Id>> {
        self.db.read_blocking(|c| user::by_alias(c, alias))
    }
    fn aliases(&self, user: Id) -> Result<Vec<Id>> {
        self.db.read_blocking(|c| user::aliases(c, user))
    }
    fn add_alias(&self, user: Id, alias: Id, source: &str, now: i64) -> Result<bool> {
        let source = source.to_owned();
        self.db
            .write_blocking(move |tx| user::add_alias(tx, user, alias, &source, now))
    }
    fn create(&self, new: NewUser) -> Result<User> {
        let id = self.db.write_blocking(move |tx| user::create(tx, new))?;
        UserRepo::get(self, id)?.ok_or(engine_domain::EngineError::NotFound)
    }
    fn get(&self, id: Id) -> Result<Option<User>> {
        self.db.read_blocking(|c| user::get(c, id))
    }
    fn by_name(&self, name: &str) -> Result<Option<User>> {
        self.db.read_blocking(|c| user::by_name(c, name))
    }
    fn list(&self) -> Result<Vec<User>> {
        self.db.read_blocking(user::list)
    }
    fn set_policy(&self, id: Id, policy: Policy) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::set_policy(tx, id, &policy))
    }
    fn set_password_hash(&self, id: Id, hash: Option<String>) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::set_password_hash(tx, id, hash.as_deref()))
    }
    fn set_auth_provider(&self, id: Id, provider: &str) -> Result<()> {
        let provider = provider.to_owned();
        self.db
            .write_blocking(move |tx| user::set_auth_provider(tx, id, &provider))
    }
    fn record_login(&self, id: Id, success: bool, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::record_login(tx, id, success, at))
    }
    fn set_locked_until(&self, id: Id, until: Option<i64>) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::set_locked_until(tx, id, until))
    }
    fn set_pin_hash(&self, id: Id, hash: Option<String>) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::set_pin_hash(tx, id, hash.as_deref()))
    }
    fn set_config(&self, id: Id, config: serde_json::Value) -> Result<()> {
        self.db
            .write_blocking(move |tx| user::set_config(tx, id, &config))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| user::delete(tx, id))
    }
}

impl ActivityRepo for Store {
    fn add_activity(&self, entry: ActivityEntry) -> Result<()> {
        self.db
            .write_blocking(move |tx| activity::insert(tx, &entry))
    }
    fn activity(&self, q: &ActivityQuery) -> Result<(Vec<ActivityEntry>, u64)> {
        let q = q.clone();
        self.db.read_blocking(move |c| activity::list(c, &q))
    }
    fn prune_activity_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| activity::prune_before(tx, before))
    }
}

impl engine_domain::delete_asks::DeleteAskRepo for Store {
    fn ask(
        &self,
        new: &engine_domain::delete_asks::DeleteAsk,
        same: &[Id],
    ) -> Result<(engine_domain::delete_asks::DeleteAsk, bool)> {
        let (new, same) = (new.clone(), same.to_vec());
        self.db
            .write_blocking(move |tx| delete_asks::ask(tx, &new, &same))
    }
    fn get(&self, id: Id) -> Result<engine_domain::delete_asks::DeleteAsk> {
        self.db.read_blocking(move |c| delete_asks::get(c, id))
    }
    fn list(
        &self,
        state: Option<engine_domain::delete_asks::DeleteAskState>,
        user: Option<Id>,
    ) -> Result<Vec<engine_domain::delete_asks::DeleteAsk>> {
        self.db
            .read_blocking(move |c| delete_asks::list(c, state, user))
    }
    fn of_title(
        &self,
        items: &[Id],
        user: Id,
    ) -> Result<Option<engine_domain::delete_asks::DeleteAsk>> {
        self.db
            .read_blocking(|c| delete_asks::of_title(c, items, user))
    }
    fn open_of(&self, items: &[Id]) -> Result<Option<engine_domain::delete_asks::DeleteAsk>> {
        self.db.read_blocking(|c| delete_asks::open_of(c, items))
    }
    fn decide(&self, id: Id, d: &engine_domain::delete_asks::DeleteDecision) -> Result<bool> {
        let d = d.clone();
        self.db
            .write_blocking(move |tx| delete_asks::decide(tx, id, &d))
    }
    fn withdraw(&self, id: Id, user: Id, at: i64) -> Result<bool> {
        self.db
            .write_blocking(move |tx| delete_asks::withdraw(tx, id, user, at))
    }
}

impl engine_domain::issues::IssueRepo for Store {
    fn insert(
        &self,
        i: &engine_domain::issues::Issue,
        first: &engine_domain::issues::IssueComment,
    ) -> Result<()> {
        let (i, c) = (i.clone(), first.clone());
        self.db.write_blocking(move |tx| issues::insert(tx, &i, &c))
    }
    fn get(&self, id: Id) -> Result<engine_domain::issues::Issue> {
        self.db.read_blocking(move |c| issues::get(c, id))
    }
    fn list(
        &self,
        f: &engine_domain::issues::IssueFilter,
    ) -> Result<Vec<engine_domain::issues::Issue>> {
        let f = f.clone();
        self.db.read_blocking(move |c| issues::list(c, &f))
    }
    fn counts(&self, user: Option<Id>) -> Result<engine_domain::issues::IssueCounts> {
        self.db.read_blocking(move |c| issues::counts(c, user))
    }
    fn set_status(
        &self,
        id: Id,
        s: engine_domain::issues::IssueStatus,
        by: Id,
        at: i64,
    ) -> Result<bool> {
        self.db
            .write_blocking(move |tx| issues::set_status(tx, id, s, by, at))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| issues::delete(tx, id))
    }
    fn comments(&self, issue: Id) -> Result<Vec<engine_domain::issues::IssueComment>> {
        self.db.read_blocking(move |c| issues::comments(c, issue))
    }
    fn add_comment(&self, c: &engine_domain::issues::IssueComment) -> Result<()> {
        let c = c.clone();
        self.db
            .write_blocking(move |tx| issues::add_comment(tx, &c))
    }
    fn comment(&self, id: Id) -> Result<engine_domain::issues::IssueComment> {
        self.db.read_blocking(move |c| issues::comment(c, id))
    }
    fn edit_comment(&self, id: Id, message: &str, at: i64) -> Result<()> {
        let m = message.to_owned();
        self.db
            .write_blocking(move |tx| issues::edit_comment(tx, id, &m, at))
    }
    fn delete_comment(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| issues::delete_comment(tx, id))
    }
}

impl Store {
    /// Users who follow a series (favourite, or played an episode since `since`), for the
    /// new-episode notices.
    pub fn series_followers(&self, series: Id, since: i64) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| notice::series_followers(c, series, since))
    }

    /// Owner and library items of what these notices speak of, by notice id. A notice whose request
    /// or issue is gone is left out.
    pub fn notice_subjects(
        &self,
        notices: &[i64],
    ) -> Result<HashMap<i64, engine_domain::notice::NoticeSubject>> {
        self.db
            .read_blocking(|c| notice::notice_subjects(c, notices))
    }
}

impl engine_domain::notice::NoticeRepo for Store {
    fn insert(
        &self,
        n: &engine_domain::notice::NewNotice,
    ) -> Result<Option<engine_domain::notice::Notice>> {
        let n = n.clone();
        self.db.write_blocking(move |tx| notice::insert(tx, &n))
    }
    fn list_before(
        &self,
        user: Id,
        before: i64,
        limit: u32,
    ) -> Result<Vec<engine_domain::notice::Notice>> {
        self.db
            .read_blocking(move |c| notice::list_before(c, user, before, limit))
    }
    fn list_after(
        &self,
        user: Id,
        after: i64,
        limit: u32,
    ) -> Result<Vec<engine_domain::notice::Notice>> {
        self.db
            .read_blocking(move |c| notice::list_after(c, user, after, limit))
    }
    fn unread_count(&self, user: Id) -> Result<u32> {
        self.db
            .read_blocking(move |c| notice::unread_count(c, user))
    }
    fn unread(&self, user: Id) -> Result<Vec<engine_domain::notice::Notice>> {
        self.db.read_blocking(move |c| notice::unread(c, user))
    }
    fn mark_read(&self, user: Id, ids: &[i64], at: i64) -> Result<()> {
        let ids = ids.to_vec();
        self.db
            .write_blocking(move |tx| notice::mark_read(tx, user, &ids, at))
    }
    fn remove(&self, user: Id, ids: &[i64], at: i64) -> Result<()> {
        let ids = ids.to_vec();
        self.db
            .write_blocking(move |tx| notice::remove(tx, user, &ids, at))
    }
    fn mark_all_read(&self, user: Id, at: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| notice::mark_all_read(tx, user, at))
    }
    fn prune_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| notice::prune_before(tx, before))
    }
    fn prefs(&self, user: Id) -> Result<Vec<engine_domain::notice::NoticePref>> {
        self.db.read_blocking(move |c| notice::prefs(c, user))
    }
    fn set_prefs(&self, user: Id, prefs: &[engine_domain::notice::NoticePref]) -> Result<()> {
        let p = prefs.to_vec();
        self.db
            .write_blocking(move |tx| notice::set_prefs(tx, user, &p))
    }
    fn add_device(&self, d: &engine_domain::notice::NoticeDevice) -> Result<()> {
        let d = d.clone();
        self.db.write_blocking(move |tx| notice::add_device(tx, &d))
    }
    fn devices(&self, user: Id) -> Result<Vec<engine_domain::notice::NoticeDevice>> {
        self.db.read_blocking(move |c| notice::devices(c, user))
    }
    fn delete_device(&self, user: Id, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::delete_device(tx, user, id))
    }
    fn device_by_token(
        &self,
        token_hash: &str,
    ) -> Result<Option<engine_domain::notice::NoticeDevice>> {
        let h = token_hash.to_owned();
        self.db
            .read_blocking(move |c| notice::device_by_token(c, &h))
    }
    fn touch_device(&self, id: Id, at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::touch_device(tx, id, at))
    }
    fn device_by_session(
        &self,
        session: Id,
    ) -> Result<Option<engine_domain::notice::NoticeDevice>> {
        self.db
            .read_blocking(move |c| notice::device_by_session(c, session))
    }
    fn prune_devices_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| notice::prune_devices_before(tx, before))
    }
    fn set_device_lang(&self, user: Id, id: Id, lang: Option<&str>) -> Result<()> {
        let lang = lang.map(str::to_owned);
        self.db
            .write_blocking(move |tx| notice::set_device_lang(tx, user, id, lang.as_deref()))
    }
    fn set_device_push(
        &self,
        user: Id,
        id: Id,
        push: Option<&engine_domain::notice::DevicePush>,
    ) -> Result<()> {
        let push = push.cloned();
        self.db
            .write_blocking(move |tx| notice::set_device_push(tx, user, id, push.as_ref()))
    }
    fn forget_device_push(&self, id: Id, handle: &str) -> Result<()> {
        let h = handle.to_owned();
        self.db
            .write_blocking(move |tx| notice::forget_device_push(tx, id, &h))
    }
    fn ack_device(&self, device: Id, id: i64, at: i64) -> Result<bool> {
        self.db
            .write_blocking(move |tx| notice::ack_device(tx, device, id, at))
    }
    fn ack_read(&self, device: Id, ids: &[i64], at: i64) -> Result<()> {
        let ids = ids.to_vec();
        self.db
            .write_blocking(move |tx| notice::ack_read(tx, device, &ids, at))
    }
    fn forget_holds(&self, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::forget_holds(tx, now))
    }
    fn withhold(&self, device: Id, ids: &[i64]) -> Result<()> {
        let ids = ids.to_vec();
        self.db
            .write_blocking(move |tx| notice::withhold(tx, device, &ids))
    }
    fn withheld(&self, device: Id) -> Result<Vec<engine_domain::notice::Notice>> {
        self.db.read_blocking(move |c| notice::withheld(c, device))
    }
    fn times(
        &self,
        user: Id,
        event: engine_domain::NotifyEvent,
        since: i64,
        now: i64,
    ) -> Result<Vec<i64>> {
        self.db
            .read_blocking(move |c| notice::times(c, user, event, since, now))
    }
    fn queue_push(&self, user: Id, notice: i64, now: i64, next_at: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| notice::queue_push(tx, user, notice, now, next_at))
    }
    fn due_pushes(&self, now: i64, after: Option<(i64, Id)>, limit: u32) -> Result<Vec<(i64, Id)>> {
        self.db
            .read_blocking(move |c| notice::due_pushes(c, now, after, limit))
    }
    fn push_job(&self, notice: i64, device: Id) -> Result<Option<engine_domain::notice::PushJob>> {
        self.db
            .read_blocking(move |c| notice::push_job(c, notice, device))
    }
    fn next_push_after(&self, now: i64) -> Result<Option<i64>> {
        self.db
            .read_blocking(move |c| notice::next_push_after(c, now))
    }
    fn save_push_envelope(
        &self,
        notice: i64,
        to: &engine_domain::notice::NoticeDevice,
        envelope: &str,
    ) -> Result<bool> {
        let (to, e) = (to.clone(), envelope.to_owned());
        self.db
            .write_blocking(move |tx| notice::save_push_envelope(tx, notice, &to, &e))
    }
    fn retry_push(&self, notice: i64, device: Id, attempt: u32, next_at: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::retry_push(tx, notice, device, attempt, next_at))
    }
    fn hold_pushes(&self, device: Id, until: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::hold_pushes(tx, device, until))
    }
    fn drop_push(&self, notice: i64, device: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| notice::drop_push(tx, notice, device))
    }
    fn drop_pushes_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| notice::drop_pushes_before(tx, before))
    }
}

impl NotifyRepo for Store {
    fn list(&self) -> Result<Vec<NotifyTarget>> {
        self.db.read_blocking(notify::list)
    }
    fn get(&self, id: Id) -> Result<Option<NotifyTarget>> {
        self.db.read_blocking(move |c| notify::get(c, id))
    }
    fn insert(&self, t: &NotifyTarget) -> Result<()> {
        let t = t.clone();
        self.db.write_blocking(move |tx| notify::insert(tx, &t))
    }
    fn update(&self, t: &NotifyTarget) -> Result<()> {
        let t = t.clone();
        self.db.write_blocking(move |tx| notify::update(tx, &t))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| notify::delete(tx, id))
    }
    fn record_result(&self, id: Id, at: i64, ok: bool, message: &str) -> Result<()> {
        let m = message.to_owned();
        self.db
            .write_blocking(move |tx| notify::record_result(tx, id, at, ok, &m))
    }
}

impl engine_domain::WatchSyncRepo for Store {
    fn watch_link(&self, user: Id, service: &str) -> Result<Option<engine_domain::WatchLink>> {
        self.db
            .read_blocking(|c| watch_sync::link(c, user, service))
    }
    fn watch_links(&self, service: &str) -> Result<Vec<engine_domain::WatchLink>> {
        self.db.read_blocking(|c| watch_sync::links(c, service))
    }
    fn put_watch_link(&self, link: &engine_domain::WatchLink) -> Result<()> {
        let l = link.clone();
        self.db
            .write_blocking(move |tx| watch_sync::put_link(tx, &l))
    }
    fn delete_watch_link(&self, user: Id, service: &str) -> Result<()> {
        let s = service.to_owned();
        self.db
            .write_blocking(move |tx| watch_sync::delete_link(tx, user, &s))
    }
    fn watch_refs(&self, user: Id, service: &str) -> Result<Vec<engine_domain::WatchRef>> {
        self.db
            .read_blocking(|c| watch_sync::refs(c, user, service))
    }
    fn put_watch_refs(
        &self,
        user: Id,
        service: &str,
        refs: Vec<engine_domain::WatchRef>,
    ) -> Result<()> {
        let s = service.to_owned();
        self.db
            .write_blocking(move |tx| watch_sync::put_refs(tx, user, &s, &refs))
    }
}

impl ScrobbleRepo for Store {
    fn scrobble_accounts(&self, user: Id) -> Result<Vec<ScrobbleAccount>> {
        self.db.read_blocking(move |c| scrobble::accounts(c, user))
    }
    fn scrobble_account(
        &self,
        user: Id,
        service: ScrobbleService,
    ) -> Result<Option<ScrobbleAccount>> {
        self.db
            .read_blocking(move |c| scrobble::account(c, user, service))
    }
    fn scrobble_put_account(&self, a: &ScrobbleAccount) -> Result<()> {
        let a = a.clone();
        self.db
            .write_blocking(move |tx| scrobble::put_account(tx, &a))
    }
    fn scrobble_set_state(
        &self,
        user: Id,
        service: ScrobbleService,
        enabled: bool,
        ok_at: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        let e = error.map(str::to_owned);
        self.db.write_blocking(move |tx| {
            scrobble::set_account_state(tx, user, service, enabled, ok_at, e.as_deref())
        })
    }
    fn scrobble_delete_account(&self, user: Id, service: ScrobbleService) -> Result<()> {
        self.db
            .write_blocking(move |tx| scrobble::delete_account(tx, user, service))
    }
    fn queue_push(&self, job: &ScrobbleJob) -> Result<()> {
        let j = job.clone();
        self.db.write_blocking(move |tx| scrobble::enqueue(tx, &j))
    }
    fn queue_due(&self, now: i64, limit: u32) -> Result<Vec<ScrobbleJob>> {
        self.db.read_blocking(move |c| scrobble::due(c, now, limit))
    }
    fn queue_next_at(&self) -> Result<Option<i64>> {
        self.db.read_blocking(scrobble::next_due_at)
    }
    fn queue_retry(&self, id: Id, attempts: u32, next_at: i64, error: &str) -> Result<()> {
        let e = error.to_owned();
        self.db
            .write_blocking(move |tx| scrobble::retry_later(tx, id, attempts, next_at, &e))
    }
    fn queue_done(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| scrobble::finish(tx, id))
    }
    fn queue_pending(&self, user: Id, service: ScrobbleService) -> Result<u32> {
        self.db
            .read_blocking(move |c| scrobble::pending(c, user, service))
    }
}

impl PlayEventRepo for Store {
    fn insert(&self, event: PlayEvent) -> Result<()> {
        self.db
            .write_blocking(move |tx| playevent::insert(tx, &event))
    }
    fn recent(&self, limit: u32) -> Result<Vec<PlayEvent>> {
        self.db.read_blocking(|c| playevent::recent(c, limit))
    }
    fn prune_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| playevent::prune_before(tx, before))
    }
    fn clear(&self) -> Result<u32> {
        self.db.write_blocking(playevent::clear)
    }
}

impl DeviceRepo for Store {
    fn replace_on_login(&self, d: Device) -> Result<Device> {
        let copy = d.clone();
        self.db
            .write_blocking(move |tx| device::replace_on_login(tx, &d))?;
        Ok(copy)
    }
    fn by_token_hash(&self, token_hash: &str) -> Result<Option<Device>> {
        {
            let now = self.db.now();
            self.db
                .read_blocking(|c| device::by_token_hash(c, token_hash, now))
        }
    }
    fn known(&self, user: Id, device_id: &str, address: &str, since: i64) -> Result<Known> {
        let (device_id, address) = (device_id.to_owned(), address.to_owned());
        self.db
            .read_blocking(move |c| device::known(c, user, &device_id, &address, since))
    }
    fn note_known(&self, user: Id, device_id: &str, address: &str, now: i64) -> Result<()> {
        let (device_id, address) = (device_id.to_owned(), address.to_owned());
        let (d, a) = (device_id.clone(), address.clone());
        let fresh = self
            .db
            .read_blocking(move |c| device::noted(c, user, &d, &a, now))?;
        if fresh {
            return Ok(());
        }
        self.db
            .write_blocking(move |tx| device::note_known(tx, user, &device_id, &address, now))
    }
    fn touch(&self, id: Id, at: i64, ip: Option<&str>) -> Result<()> {
        let ip = ip.map(str::to_owned);
        self.db
            .write_blocking(move |tx| device::touch(tx, id, at, ip.as_deref()))
    }
    fn list_seen_since(&self, since: i64) -> Result<Vec<Device>> {
        self.db.read_blocking(|c| device::list_seen_since(c, since))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| device::delete(tx, id))
    }
    fn delete_for_user(&self, user: Id, except: Option<Id>) -> Result<u32> {
        self.db
            .write_blocking(move |tx| device::delete_for_user(tx, user, except))
    }
    fn prune_idle_before(&self, before: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| device::prune_idle_before(tx, before))
    }
}

impl ApiKeyRepo for Store {
    fn create(&self, key: ApiKey) -> Result<ApiKey> {
        let copy = key.clone();
        self.db.write_blocking(move |tx| apikey::create(tx, &key))?;
        Ok(copy)
    }
    fn by_hash(&self, key_hash: &str) -> Result<Option<ApiKey>> {
        self.db.read_blocking(|c| apikey::by_hash(c, key_hash))
    }
    fn list(&self) -> Result<Vec<ApiKey>> {
        self.db.read_blocking(apikey::list)
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db.write_blocking(move |tx| apikey::delete(tx, id))
    }
    fn mark_used(&self, id: Id, at: i64) -> Result<()> {
        self.db.write_blocking(move |tx| apikey::touch(tx, id, at))
    }
}

impl UserItemDataRepo for Store {
    fn get(&self, user_id: Id, content_key: &str) -> Result<Option<UserItemData>> {
        self.db
            .read_blocking(|c| userdata::get(c, user_id, content_key))
    }
    fn set(&self, data: UserItemData) -> Result<()> {
        self.db.write_blocking(move |tx| userdata::set(tx, &data))
    }
    fn set_many(&self, data: Vec<UserItemData>) -> Result<()> {
        self.db
            .write_blocking(move |tx| data.iter().try_for_each(|d| userdata::set(tx, d)))
    }
    fn get_many(&self, user_id: Id, content_keys: &[String]) -> Result<Vec<UserItemData>> {
        self.db
            .read_blocking(|c| userdata::get_many(c, user_id, content_keys))
    }
    fn list_for_user(&self, user_id: Id) -> Result<Vec<UserItemData>> {
        self.db
            .read_blocking(|c| userdata::list_for_user(c, user_id))
    }
    fn note_heard(&self, user_id: Id, content_key: &str, at: i64) -> Result<bool> {
        let key = content_key.to_owned();
        self.db
            .write_blocking(move |tx| userdata::note_heard(tx, user_id, &key, at))
    }
    fn dismiss_next(&self, user_id: Id, series_key: &str, at: i64) -> Result<()> {
        let key = series_key.to_owned();
        self.db
            .write_blocking(move |tx| userdata::dismiss_next(tx, user_id, &key, at))
    }
    fn dismissed_next(&self, user_id: Id) -> Result<HashMap<String, i64>> {
        self.db
            .read_blocking(|c| userdata::dismissed_next(c, user_id))
    }
}

impl JobRepo for Store {
    fn enqueue(&self, spec: JobSpec, now: i64) -> Result<Id> {
        self.db
            .write_blocking(move |tx| job::enqueue(tx, &spec, now))
    }
    fn claim(&self, kind: JobKind, now: i64, lease_ms: i64) -> Result<Option<JobRow>> {
        self.db
            .write_blocking(move |tx| job::claim(tx, kind, now, lease_ms))
    }
    fn heartbeat(&self, id: Id, now: i64, lease_ms: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| job::heartbeat(tx, id, now, lease_ms))
    }
    fn complete(&self, id: Id, now: i64) -> Result<()> {
        self.db.write_blocking(move |tx| job::complete(tx, id, now))
    }
    fn fail(&self, id: Id, error: &str, now: i64) -> Result<()> {
        let error = error.to_owned();
        self.db
            .write_blocking(move |tx| job::fail(tx, id, &error, now))
    }
    fn put_back(&self, id: Id, error: &str, not_before: i64) -> Result<()> {
        let error = error.to_owned();
        self.db
            .write_blocking(move |tx| job::put_back(tx, id, &error, not_before))
    }
    fn get(&self, id: Id) -> Result<Option<JobRow>> {
        self.db.read_blocking(|c| job::get(c, id))
    }
    fn requeue_expired(&self, now: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| job::requeue_expired(tx, now))
    }
}

impl SettingRepo for Store {
    fn get(&self, key: &str) -> Result<Option<serde_json::Value>> {
        self.db.read_blocking(|c| misc::setting_get(c, key))
    }
    fn set(&self, key: &str, value: serde_json::Value, now: i64) -> Result<()> {
        let key = key.to_owned();
        self.db
            .write_blocking(move |tx| misc::setting_set(tx, &key, &value, now))
    }
    fn list(&self) -> Result<Vec<(String, serde_json::Value)>> {
        self.db.read_blocking(misc::setting_list)
    }
    fn remove(&self, key: &str) -> Result<()> {
        let key = key.to_owned();
        self.db
            .write_blocking(move |tx| misc::setting_remove(tx, &key))
    }
}

impl ImageRepo for Store {
    fn set(&self, img: ImageRow) -> Result<()> {
        self.db.write_blocking(move |tx| image::set(tx, &img))
    }
    fn list_many(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<HashMap<Id, Vec<ImageRow>>> {
        self.db
            .read_blocking(|c| image::list_many(c, owner, owner_ids))
    }
    fn list(&self, owner: ImageOwner, owner_id: Id) -> Result<Vec<ImageRow>> {
        self.db.read_blocking(|c| image::list(c, owner, owner_id))
    }
    fn first_primary(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<Option<ImageRow>> {
        self.db.read_blocking(|c| {
            for id in owner_ids {
                let found = image::list(c, owner, *id)?
                    .into_iter()
                    .find(|i| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster"));
                if found.is_some() {
                    return Ok(found);
                }
            }
            Ok(None)
        })
    }
    fn primaries(&self, owner: ImageOwner, owner_ids: &[Id]) -> Result<Vec<ImageRow>> {
        self.db.read_blocking(|c| {
            let mut out = Vec::new();
            for id in owner_ids {
                out.extend(
                    image::list(c, owner, *id)?
                        .into_iter()
                        .find(|i| i.idx == 0 && matches!(i.kind.as_str(), "primary" | "poster")),
                );
            }
            Ok(out)
        })
    }
    fn borrowed_covers(
        &self,
        roots: &[(Id, engine_domain::ItemKind)],
    ) -> Result<Option<HashMap<Id, Vec<ImageRow>>>> {
        self.db
            .read_blocking(|c| image::borrowed_covers(c, roots).map(Some))
    }
    fn list_warmable(&self, owner: ImageOwner) -> Result<Vec<ImageRow>> {
        self.db.read_blocking(|c| image::list_warmable(c, owner))
    }
    fn list_below(&self, folder: &str, after: i64, limit: u32) -> Result<Vec<(i64, ImageRow)>> {
        self.db
            .read_blocking(|c| image::list_below(c, folder, after, limit))
    }
    fn delete_for_owner(&self, owner: ImageOwner, owner_id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| image::delete_for_owner(tx, owner, owner_id))
    }
    fn delete_one(&self, owner: ImageOwner, owner_id: Id, kind: &str, idx: u32) -> Result<()> {
        let kind = kind.to_owned();
        self.db
            .write_blocking(move |tx| image::delete_one(tx, owner, owner_id, &kind, idx))
    }
}

impl ProviderRefRepo for Store {
    fn set(&self, reference: ProviderRef) -> Result<()> {
        self.db
            .write_blocking(move |tx| misc::provider_set(tx, &reference))
    }
    fn set_if_unsure(&self, reference: ProviderRef) -> Result<bool> {
        self.db
            .write_blocking(move |tx| misc::provider_set_if_unsure(tx, &reference))
    }
    fn list(&self, item_id: Id) -> Result<Vec<ProviderRef>> {
        self.db.read_blocking(|c| misc::provider_list(c, item_id))
    }
    fn find(&self, provider: Provider, external_id: &str) -> Result<Vec<Id>> {
        self.db
            .read_blocking(|c| misc::provider_find(c, provider, external_id))
    }
}

impl engine_domain::MetaRepo for Store {
    fn apply_meta(
        &self,
        item: Id,
        patch: engine_domain::MetaPatch,
        now: i64,
    ) -> Result<Vec<String>> {
        self.db
            .write_blocking(move |tx| meta::apply(tx, item, &patch, now))
    }
    fn edit_music(&self, item: Id, edit: engine_domain::MusicFieldEdit) -> Result<Vec<String>> {
        self.db
            .write_blocking(move |tx| meta::edit_music(tx, item, &edit))
    }
    fn edit_music_batch(
        &self,
        steps: Vec<engine_domain::MusicEditStep>,
        now: i64,
    ) -> Result<Vec<Vec<String>>> {
        self.db
            .write_blocking(move |tx| meta::edit_music_batch(tx, &steps, now))
    }
    fn track_artist_override(&self, item: Id) -> Result<Option<String>> {
        self.db
            .read_blocking(|c| meta::track_artist_override(c, item))
    }
    fn edit_meta(
        &self,
        item: Id,
        patch: engine_domain::MetaPatch,
        _locked_now: Vec<String>,
        now: i64,
    ) -> Result<Vec<String>> {
        self.db
            .write_blocking(move |tx| meta::edit(tx, item, &patch, now))
    }
    fn values_many(&self, items: &[Id], kind: &str) -> Result<HashMap<Id, Vec<String>>> {
        self.db.read_blocking(|c| meta::values_many(c, items, kind))
    }
    fn album_track_genres(&self, albums: &[Id]) -> Result<HashMap<Id, Vec<String>>> {
        self.db
            .read_blocking(|c| meta::album_track_genres(c, albums))
    }
    fn values(&self, item: Id, kind: &str) -> Result<Vec<String>> {
        self.db.read_blocking(|c| meta::values(c, item, kind))
    }
    fn file_tags(&self, item: Id, tags: &[String]) -> Result<bool> {
        let tags = tags.to_vec();
        self.db
            .write_blocking(move |tx| meta::file_tags(tx, item, &tags))
    }
    fn unread(&self, failed: bool, limit: u32) -> Result<Vec<Id>> {
        self.db.read_blocking(|c| meta::unread(c, failed, limit))
    }
    fn any_unread(&self, items: &[Id]) -> Result<bool> {
        self.db.read_blocking(|c| meta::any_unread(c, items))
    }
    fn first_read(&self, reads: Vec<(Id, engine_domain::FirstRead)>) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| meta::first_read(tx, &reads))
    }
    fn rating_read(&self, item: Id, failed: Option<&str>) -> Result<()> {
        let failed = failed.map(str::to_owned);
        self.db
            .write_blocking(move |tx| meta::rating_read(tx, item, failed.as_deref()))
    }
    fn unread_problems(&self, limit: u32) -> Result<(u64, Vec<engine_domain::Unread>)> {
        self.db.read_blocking(|c| meta::unread_problems(c, limit))
    }
    fn claim_tags(&self, item: Id, tags: &[String]) -> Result<bool> {
        let tags = tags.to_vec();
        self.db
            .write_blocking(move |tx| meta::claim_tags(tx, item, &tags))
    }
    fn plugin_tag(&self, item: Id, tag: &str, on: bool) -> Result<bool> {
        let tag = tag.to_owned();
        self.db
            .write_blocking(move |tx| meta::plugin_tag(tx, item, &tag, on))
    }
    fn people(&self, item: Id) -> Result<Vec<engine_domain::PersonView>> {
        self.db.read_blocking(|c| meta::people_of(c, item))
    }
    fn person(&self, id: Id) -> Result<Option<engine_domain::PersonRow>> {
        self.db.read_blocking(|c| meta::person_get(c, id))
    }
    fn persons(&self, term: &str, start: u32, limit: u32) -> Result<Vec<engine_domain::PersonRow>> {
        self.db
            .read_blocking(|c| meta::persons(c, term, start, limit))
    }
    fn names_like(
        &self,
        scope: &engine_domain::search_text::TitleScope,
    ) -> Result<Vec<engine_domain::search_text::PersonName>> {
        self.db.read_blocking(|c| query::names_like(c, scope))
    }
    fn person_by_name(&self, name: &str) -> Result<Option<engine_domain::PersonRow>> {
        self.db.read_blocking(|c| meta::person_by_name(c, name))
    }
    fn person_items(&self, person: Id) -> Result<Vec<Id>> {
        self.db.read_blocking(|c| meta::person_items(c, person))
    }
    fn collection_members(&self, collection: Id) -> Result<Vec<Id>> {
        self.db
            .read_blocking(|c| meta::collection_members(c, collection))
    }
    fn collections_of(&self, item: Id) -> Result<Vec<(Id, String)>> {
        self.db.read_blocking(|c| meta::collections_of(c, item))
    }
    fn create_collection(
        &self,
        library: Id,
        name: &str,
        owner: Option<Id>,
        now: i64,
    ) -> Result<Id> {
        let name = name.to_owned();
        self.db
            .write_blocking(move |tx| meta::create_collection(tx, library, &name, owner, now))
    }
    fn rename_collection(&self, id: Id, name: &str, now: i64) -> Result<()> {
        let name = name.to_owned();
        self.db
            .write_blocking(move |tx| meta::rename_collection(tx, id, &name, now))
    }
    fn add_collection_items(&self, id: Id, items: &[Id], now: i64) -> Result<u32> {
        let items = items.to_vec();
        self.db
            .write_blocking(move |tx| meta::add_collection_items(tx, id, &items, now))
    }
    fn remove_collection_items(&self, id: Id, items: &[Id], now: i64) -> Result<u32> {
        let items = items.to_vec();
        self.db
            .write_blocking(move |tx| meta::remove_collection_items(tx, id, &items, now))
    }
    fn delete_collection(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| meta::delete_collection(tx, id))
    }
    fn without_poster(&self, before: i64, limit: u32) -> Result<Vec<Id>> {
        self.db
            .read_blocking(|c| meta::without_poster(c, before, limit))
    }
    fn pending_meta(&self, kinds: &[&str], before: i64, limit: u32) -> Result<Vec<Id>> {
        self.db
            .read_blocking(|c| meta::pending(c, kinds, before, limit))
    }
    fn set_locked_fields(&self, item: Id, fields: Vec<String>) -> Result<()> {
        self.db
            .write_blocking(move |tx| meta::set_locked(tx, item, &fields))
    }
    fn mark_meta_stale(&self, items: &[Id]) -> Result<()> {
        let items = items.to_vec();
        self.db
            .write_blocking(move |tx| meta::mark_stale(tx, &items))
    }
}

impl engine_domain::requests::RequestRepo for Store {
    fn insert(&self, r: &engine_domain::requests::Request) -> Result<()> {
        let r = r.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::request_insert(tx, &r))
    }
    fn update(&self, r: &engine_domain::requests::Request) -> Result<()> {
        let r = r.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::request_update(tx, &r))
    }
    fn update_if_state(
        &self,
        r: &engine_domain::requests::Request,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        let r = r.clone();
        self.db.write_blocking(move |tx| {
            crate::repo::requests::request_update_if_state(tx, &r, expected)
        })
    }
    fn set_progress(&self, id: Id, progress: Option<u8>, updated_at: i64) -> Result<bool> {
        self.db.write_blocking(move |tx| {
            crate::repo::requests::request_set_progress(tx, id, progress, updated_at)
        })
    }
    fn insert_unique(
        &self,
        r: &engine_domain::requests::Request,
    ) -> Result<Option<engine_domain::requests::Request>> {
        let r = r.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::request_insert_unique(tx, &r))
    }
    fn get(&self, id: Id) -> Result<engine_domain::requests::Request> {
        self.db
            .read_blocking(|c| crate::repo::requests::request_get(c, id))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::requests::request_delete(tx, id))
    }
    fn delete_if_state(
        &self,
        id: Id,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        self.db.write_blocking(move |tx| {
            crate::repo::requests::request_delete_if_state(tx, id, expected)
        })
    }
    fn hand_over(
        &self,
        id: Id,
        user: Id,
        seasons: &[u32],
        expected: engine_domain::requests::RequestState,
        now: i64,
    ) -> Result<bool> {
        let seasons = seasons.to_vec();
        self.db.write_blocking(move |tx| {
            crate::repo::requests::request_hand_over(tx, id, user, &seasons, expected, now)
        })
    }
    fn list(
        &self,
        f: &engine_domain::requests::RequestFilter,
    ) -> Result<Vec<engine_domain::requests::Request>> {
        self.db
            .read_blocking(|c| crate::repo::requests::request_list(c, f))
    }
    fn open(&self) -> Result<Vec<engine_domain::requests::Request>> {
        use engine_domain::requests::RequestState as S;
        self.db.read_blocking(|c| {
            crate::repo::requests::request_with_states(
                c,
                &[S::Approved, S::Processing, S::PartiallyAvailable, S::Failed],
            )
        })
    }
    fn approved(&self) -> Result<Vec<engine_domain::requests::Request>> {
        use engine_domain::requests::RequestState as S;
        self.db
            .read_blocking(|c| crate::repo::requests::request_with_states(c, &[S::Approved]))
    }
    fn find_active(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        is_4k: bool,
    ) -> Result<Option<engine_domain::requests::Request>> {
        self.db
            .read_blocking(|c| crate::repo::requests::request_find_active(c, kind, tmdb_id, is_4k))
    }
    fn find_active_all(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        is_4k: bool,
    ) -> Result<Vec<engine_domain::requests::Request>> {
        self.db.read_blocking(|c| {
            crate::repo::requests::request_find_active_all(c, kind, tmdb_id, is_4k)
        })
    }
    fn count_since(
        &self,
        user: Id,
        kind: engine_domain::requests::RequestKind,
        since: i64,
    ) -> Result<u32> {
        self.db
            .read_blocking(|c| crate::repo::requests::request_count_since(c, user, kind, since))
    }
    fn count_seasons_since(&self, user: Id, since: i64) -> Result<u32> {
        self.db.read_blocking(move |c| {
            crate::repo::requests::request_count_seasons_since(c, user, since)
        })
    }
}

impl engine_domain::music_requests::MusicAvailabilityRepo for Store {
    fn album_in_library(&self, release_group: &str) -> Result<bool> {
        let id = release_group.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::album_in_library(c, &id))
    }
    fn album_held(&self, release_group: &str) -> Result<engine_domain::music_requests::AlbumHeld> {
        let id = release_group.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::album_held(c, &id))
    }
    fn link_imported(
        &self,
        files: &[std::path::PathBuf],
        kind: engine_domain::music_requests::MusicRequestKind,
        mbid: &str,
        now: i64,
    ) -> Result<bool> {
        let (files, id) = (files.to_vec(), mbid.to_owned());
        self.db.write_blocking(move |tx| {
            crate::repo::music_requests::link_imported(tx, &files, kind, &id, now)
        })
    }
    fn link_song(
        &self,
        file: &std::path::Path,
        single: &str,
        title: &str,
        recording: &str,
        now: i64,
    ) -> Result<Option<Vec<String>>> {
        let (file, title) = (file.to_owned(), title.to_owned());
        let (single, recording) = (single.to_owned(), recording.to_owned());
        self.db.write_blocking(move |tx| {
            crate::repo::music_requests::link_song(tx, &file, &single, &title, &recording, now)
        })
    }
    fn songs_from(&self, word: &str) -> Result<Vec<engine_domain::music_requests::SongThere>> {
        let word = word.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::songs_from(c, &word))
    }
    fn file_used(&self, tail: &std::path::Path) -> Result<bool> {
        let tail = tail.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::file_used(c, &tail))
    }
    fn song_used(&self, recording: &str, title: &str, artist: &str) -> Result<bool> {
        let (recording, title, artist) =
            (recording.to_owned(), title.to_owned(), artist.to_owned());
        self.db.read_blocking(move |c| {
            crate::repo::music_requests::song_used(c, &recording, &title, &artist)
        })
    }
    fn songs_missed(&self) -> Result<Vec<(String, Option<String>)>> {
        self.db
            .read_blocking(crate::repo::music_requests::songs_missed)
    }
    fn songs_awaited(&self) -> Result<Vec<(String, String, String)>> {
        self.db
            .read_blocking(crate::repo::music_requests::songs_awaited)
    }
    fn song_album(&self, recordings: &[String]) -> Result<Option<Id>> {
        let l = recordings.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::song_album(c, &l))
    }
    fn files_ending(
        &self,
        tails: &[std::path::PathBuf],
    ) -> Result<Option<Vec<std::path::PathBuf>>> {
        let tails = tails.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::files_ending(c, &tails))
    }
    fn artist_in_library(&self, artist: &str) -> Result<bool> {
        let id = artist.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::artist_in_library(c, &id))
    }
    fn album_files(&self, release_group: &str) -> Result<Vec<std::path::PathBuf>> {
        let id = release_group.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::album_files(c, &id))
    }
    fn track_in_library(&self, recording: &str) -> Result<bool> {
        let id = recording.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::track_in_library(c, &id))
    }
    fn album_item(&self, release_group: &str) -> Result<Option<Id>> {
        let id = release_group.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::album_item(c, &id))
    }
    fn artist_item(&self, artist: &str) -> Result<Option<Id>> {
        let id = artist.to_owned();
        self.db
            .read_blocking(move |c| crate::repo::music_requests::artist_item(c, &id))
    }
}

impl engine_domain::music_requests::MusicRequestRepo for Store {
    fn insert_unique(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
    ) -> Result<Option<engine_domain::music_requests::MusicRequest>> {
        let r = r.clone();
        self.db
            .write_blocking(move |tx| crate::repo::music_requests::insert_unique(tx, &r, false))
    }
    fn insert_again(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
    ) -> Result<Option<engine_domain::music_requests::MusicRequest>> {
        let r = r.clone();
        self.db
            .write_blocking(move |tx| crate::repo::music_requests::insert_unique(tx, &r, true))
    }
    fn get(&self, id: Id) -> Result<engine_domain::music_requests::MusicRequest> {
        self.db
            .read_blocking(|c| crate::repo::music_requests::get(c, id))
    }
    fn update_if_state(
        &self,
        r: &engine_domain::music_requests::MusicRequest,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        let r = r.clone();
        self.db.write_blocking(move |tx| {
            crate::repo::music_requests::update_if_state(tx, &r, expected)
        })
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::music_requests::delete(tx, id))
    }
    fn delete_if_state(
        &self,
        id: Id,
        expected: engine_domain::requests::RequestState,
    ) -> Result<bool> {
        self.db.write_blocking(move |tx| {
            crate::repo::music_requests::delete_if_state(tx, id, expected)
        })
    }
    fn list(
        &self,
        f: &engine_domain::music_requests::MusicRequestFilter,
    ) -> Result<Vec<engine_domain::music_requests::MusicRequest>> {
        self.db
            .read_blocking(|c| crate::repo::music_requests::list(c, f))
    }
    fn count_since(&self, user: Id, since: i64) -> Result<u32> {
        self.db
            .read_blocking(|c| crate::repo::music_requests::count_since(c, user, since))
    }
}

impl engine_domain::requests::BlocklistRepo for Store {
    fn list(&self) -> Result<Vec<engine_domain::requests::BlockEntry>> {
        self.db.read_blocking(crate::repo::requests::block_list)
    }
    fn insert(
        &self,
        e: &engine_domain::requests::BlockEntry,
    ) -> Result<Option<engine_domain::requests::BlockEntry>> {
        let e = e.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::block_insert(tx, &e))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::requests::block_delete(tx, id))
    }
    fn find(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<engine_domain::requests::BlockEntry>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::block_find(c, kind, tmdb_id, tvdb_id))
    }
}

impl engine_domain::requests::WatchlistRepo for Store {
    fn add(&self, w: &engine_domain::requests::WatchTitle) -> Result<bool> {
        let w = w.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::watch_add(tx, &w))
    }
    fn remove(
        &self,
        user: Id,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
    ) -> Result<bool> {
        self.db
            .write_blocking(move |tx| crate::repo::requests::watch_remove(tx, user, kind, tmdb_id))
    }
    fn list(&self, user: Id) -> Result<Vec<engine_domain::requests::WatchTitle>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::watch_list(c, user))
    }
    fn get(
        &self,
        user: Id,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
    ) -> Result<Option<engine_domain::requests::WatchTitle>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::watch_get(c, user, kind, tmdb_id))
    }
    fn set_request(
        &self,
        user: Id,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        request: Id,
    ) -> Result<()> {
        self.db.write_blocking(move |tx| {
            crate::repo::requests::watch_set_request(tx, user, kind, tmdb_id, request)
        })
    }
    fn made_request(&self, request: Id) -> Result<bool> {
        self.db
            .read_blocking(move |c| crate::repo::requests::watch_made_request(c, request))
    }
}

impl engine_domain::requests::TitleRatingRepo for Store {
    fn rating(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
    ) -> Result<Option<String>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::title_rating(c, kind, tmdb_id))
    }
    fn set_rating(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        rating: &str,
    ) -> Result<()> {
        let rating = rating.to_owned();
        self.db.write_blocking(move |tx| {
            crate::repo::requests::set_title_rating(tx, kind, tmdb_id, &rating)
        })
    }
}

impl engine_domain::requests::ArrRepo for Store {
    fn list(&self) -> Result<Vec<engine_domain::requests::ArrService>> {
        self.db.read_blocking(crate::repo::requests::arr_list)
    }
    fn get(&self, id: Id) -> Result<engine_domain::requests::ArrService> {
        self.db
            .read_blocking(|c| crate::repo::requests::arr_get(c, id))
    }
    fn insert(&self, s: &engine_domain::requests::ArrService) -> Result<()> {
        let s = s.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::arr_insert(tx, &s))
    }
    fn update(&self, s: &engine_domain::requests::ArrService) -> Result<()> {
        let s = s.clone();
        self.db
            .write_blocking(move |tx| crate::repo::requests::arr_update(tx, &s))
    }
    fn delete(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::requests::arr_delete(tx, id))
    }
}

impl engine_domain::requests::AvailabilityRepo for Store {
    fn movie_in_library(&self, tmdb_id: i64) -> Result<bool> {
        self.db
            .read_blocking(|c| crate::repo::requests::movie_in_library(c, tmdb_id, Picture::Any))
    }
    fn movie_in_4k(&self, tmdb_id: i64) -> Result<bool> {
        self.db
            .read_blocking(|c| crate::repo::requests::movie_in_library(c, tmdb_id, Picture::Uhd))
    }
    fn series_seasons_4k(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        self.db.read_blocking(|c| {
            crate::repo::requests::series_seasons(c, tmdb_id, tvdb_id, Picture::Uhd)
        })
    }
    fn series_seasons(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
    ) -> Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        self.db.read_blocking(|c| {
            crate::repo::requests::series_seasons(c, tmdb_id, tvdb_id, Picture::Any)
        })
    }
    fn movie_in_hd(&self, tmdb_id: i64, read: bool) -> Result<bool> {
        let picture = if read { Picture::HdRead } else { Picture::Hd };
        self.db
            .read_blocking(|c| crate::repo::requests::movie_in_library(c, tmdb_id, picture))
    }
    fn series_seasons_hd(
        &self,
        tmdb_id: Option<i64>,
        tvdb_id: Option<i64>,
        read: bool,
    ) -> Result<Option<Vec<engine_domain::requests::SeasonHave>>> {
        let picture = if read { Picture::HdRead } else { Picture::Hd };
        self.db
            .read_blocking(|c| crate::repo::requests::series_seasons(c, tmdb_id, tvdb_id, picture))
    }
    fn library_item(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
    ) -> Result<Option<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::library_item(c, kind, tmdb_id))
    }
    fn library_items(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
    ) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::requests::library_items(c, kind, tmdb_id))
    }
}

impl SegmentRepo for Store {
    fn list(&self, item: Id) -> Result<Vec<MediaSegment>> {
        self.db.read_blocking(move |c| segment::list(c, item))
    }
    fn replace(
        &self,
        item: Id,
        source: SegmentSource,
        rule_version: u32,
        segs: Vec<MediaSegment>,
    ) -> Result<()> {
        let now = self.db.now();
        self.db
            .write_blocking(move |tx| segment::replace(tx, item, source, rule_version, &segs, now))
    }
    fn rule_version(&self, item: Id, source: SegmentSource) -> Result<u32> {
        self.db
            .read_blocking(move |c| segment::rule_version(c, item, source))
    }
}

impl engine_domain::requests::SeerrUserRepo for Store {
    fn get(&self, user: Id, hash: &str) -> Result<Option<i64>> {
        self.db
            .read_blocking(|c| misc::seerr_user_get(c, user, hash))
    }
    fn set(&self, user: Id, hash: &str, seerr: i64, now: i64) -> Result<()> {
        let hash = hash.to_owned();
        self.db
            .write_blocking(move |tx| misc::seerr_user_set(tx, user, &hash, seerr, now))
    }
    fn delete(&self, user: Id, hash: &str) -> Result<()> {
        let hash = hash.to_owned();
        self.db
            .write_blocking(move |tx| misc::seerr_user_delete(tx, user, &hash))
    }
}

impl InviteRepo for Store {
    fn create_invite(&self, v: Invite) -> Result<()> {
        self.db.write_blocking(move |tx| invite::create(tx, &v))
    }
    fn invite_by_hash(&self, token_hash: &str) -> Result<Option<Invite>> {
        let h = token_hash.to_owned();
        self.db.read_blocking(move |c| invite::by_hash(c, &h))
    }
    fn claim_invite(&self, id: Id, now: i64) -> Result<bool> {
        self.db.write_blocking(move |tx| invite::claim(tx, id, now))
    }
    fn close_invites(&self, user: Id, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| invite::close(tx, user, now))
    }
    fn has_open_invite(&self, user: Id, now: i64) -> Result<bool> {
        self.db.read_blocking(|c| invite::has_open(c, user, now))
    }
    fn unclaimed_users(&self) -> Result<Vec<Id>> {
        self.db.read_blocking(invite::unclaimed_users)
    }
}

impl PlaylistImportRepo for Store {
    fn library_songs(&self) -> Result<Vec<LibrarySong>> {
        self.db.read_blocking(playlist_import::library_songs)
    }
    fn create_import(
        &self,
        list: Playlist,
        import: Id,
        source: &str,
        slots: Vec<ImportSlot>,
    ) -> Result<()> {
        let source = source.to_owned();
        self.db
            .write_blocking(move |tx| playlist_import::create(tx, &list, import, &source, slots))
    }
    fn extend_import(&self, import: Id, slots: Vec<ImportSlot>, now: i64) -> Result<(u32, u32)> {
        self.db
            .write_blocking(move |tx| playlist_import::extend(tx, import, slots, now))
    }
    fn import(&self, id: Id) -> Result<Option<PlaylistImport>> {
        self.db
            .read_blocking(move |c| playlist_import::find(c, "p.id = ?1", id))
    }
    fn import_of(&self, playlist: Id) -> Result<Option<PlaylistImport>> {
        self.db
            .read_blocking(move |c| playlist_import::find(c, "p.playlist_id = ?1", playlist))
    }
    fn imports(&self, owner: Option<Id>) -> Result<Vec<PlaylistImport>> {
        self.db
            .read_blocking(move |c| playlist_import::list(c, owner))
    }
    fn import_keys(&self, import: Id) -> Result<Vec<String>> {
        self.db
            .read_blocking(move |c| playlist_import::keys(c, import))
    }
    fn missing_songs(&self, import: Id) -> Result<Vec<MissingSong>> {
        self.db
            .read_blocking(move |c| playlist_import::missing(c, import))
    }
    fn open_songs(&self) -> Result<Vec<OpenSong>> {
        self.db.read_blocking(playlist_import::open)
    }
    fn songs_arrived(&self, songs: Vec<(Id, NewEntry)>, now: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| playlist_import::arrived(tx, songs, now))
    }
    fn drop_missing(&self, playlist: Id, songs: &[Id]) -> Result<u32> {
        let songs = songs.to_vec();
        self.db
            .write_blocking(move |tx| playlist_import::drop_missing(tx, playlist, &songs))
    }
    fn ask_missing(&self, import: Id, by: Option<Id>, now: i64) -> Result<u32> {
        self.db
            .write_blocking(move |tx| playlist_import::ask(tx, import, by, now))
    }
    fn approve_group(&self, import: Id, by: Id, seen: Option<i64>) -> Result<()> {
        self.db
            .write_blocking(move |tx| playlist_import::approve(tx, import, by, seen))
    }
    fn set_held(&self, import: Id, held: Option<Held>) -> Result<()> {
        self.db
            .write_blocking(move |tx| playlist_import::set_held(tx, import, held))
    }
    fn stop_group(&self, import: Id, state: GroupState) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| playlist_import::stop(tx, import, state))
    }
    fn next_songs(&self) -> Result<Vec<OpenSong>> {
        self.db.read_blocking(playlist_import::next)
    }
    fn song_asked(&self, song: Id, state: SongState, asked: AskedSong) -> Result<()> {
        self.db
            .write_blocking(move |tx| playlist_import::song_asked(tx, song, state, &asked))
    }
    fn young_requests(&self, since: i64) -> Result<u32> {
        self.db
            .read_blocking(move |c| playlist_import::young_requests(c, since))
    }
    fn needless_requests(&self) -> Result<Vec<(Id, Id)>> {
        self.db.read_blocking(playlist_import::needless_requests)
    }
    fn in_group(&self, request: Id) -> Result<bool> {
        self.db
            .read_blocking(move |c| playlist_import::in_group(c, request))
    }
    fn tidy_imports(&self) -> Result<()> {
        self.db.write_blocking(playlist_import::tidy)
    }
}

impl PlaylistRepo for Store {
    fn create_playlist(&self, p: Playlist, entries: Vec<NewEntry>) -> Result<()> {
        self.db
            .write_blocking(move |tx| playlist::create(tx, &p, &entries))
    }
    fn playlist(&self, id: Id) -> Result<Option<Playlist>> {
        self.db.read_blocking(move |c| playlist::get(c, id))
    }
    fn playlists_of(&self, owner: Id) -> Result<Vec<Playlist>> {
        self.db.read_blocking(move |c| playlist::of_user(c, owner))
    }
    fn rename_playlist(&self, id: Id, name: &str, now: i64) -> Result<()> {
        let n = name.to_owned();
        self.db
            .write_blocking(move |tx| playlist::rename(tx, id, &n, now))
    }
    fn delete_playlist(&self, id: Id) -> Result<bool> {
        self.db.write_blocking(move |tx| playlist::delete(tx, id))
    }
    fn add_entries(
        &self,
        id: Id,
        entries: Vec<NewEntry>,
        position: Option<i64>,
        now: i64,
    ) -> Result<Vec<Id>> {
        self.db
            .write_blocking(move |tx| playlist::add(tx, id, &entries, position, now))
    }
    fn entries(&self, id: Id) -> Result<Vec<PlaylistEntry>> {
        self.db.read_blocking(move |c| playlist::entries(c, id))
    }
    fn move_entry(&self, id: Id, entry: Id, new_pos: i64, now: i64) -> Result<bool> {
        self.db
            .write_blocking(move |tx| playlist::move_entry(tx, id, entry, new_pos, now))
    }
    fn remove_entries(&self, id: Id, entries: &[Id], now: i64) -> Result<u32> {
        let e = entries.to_vec();
        self.db
            .write_blocking(move |tx| playlist::remove(tx, id, &e, now))
    }
}

impl OptimizedRepo for Store {
    fn get(&self, file: Id) -> Result<Option<OptimizedVersion>> {
        self.db.read_blocking(move |c| optimized::get(c, file))
    }
    fn list(&self) -> Result<Vec<OptimizedVersion>> {
        self.db.read_blocking(optimized::list)
    }
    fn put(&self, v: OptimizedVersion) -> Result<()> {
        self.db.write_blocking(move |tx| optimized::put(tx, &v))
    }
    fn delete(&self, file: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| optimized::delete(tx, file))
    }
    fn mark_used(&self, file: Id, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| optimized::touch(tx, file, now))
    }
    fn same_cut(&self, a: Id, b: Id) -> Result<Option<SameCut>> {
        self.db.read_blocking(move |c| optimized::same_cut(c, a, b))
    }
    fn set_same_cut(&self, a: Id, b: Id, cut: SameCut) -> Result<()> {
        self.db
            .write_blocking(move |tx| optimized::set_same_cut(tx, a, b, &cut))
    }
    fn line_speed(&self, user: Id, network: &str) -> Result<Option<(i64, u32)>> {
        let network = network.to_owned();
        self.db
            .read_blocking(move |c| optimized::line_speed(c, user, &network))
    }
    fn set_line_speed(&self, user: Id, network: &str, kbps: u32, now: i64) -> Result<()> {
        let network = network.to_owned();
        self.db
            .write_blocking(move |tx| optimized::set_line_speed(tx, user, &network, kbps, now))
    }
}

impl engine_livetv::LiveTvStore for Store {
    fn tuners(&self) -> Result<Vec<engine_livetv::Tuner>> {
        self.db.read_blocking(livetv::tuners)
    }
    fn tuner(&self, id: Id) -> Result<Option<engine_livetv::Tuner>> {
        Ok(self
            .db
            .read_blocking(livetv::tuners)?
            .into_iter()
            .find(|t| t.id == id))
    }
    fn add_tuner(&self, t: engine_livetv::Tuner) -> Result<()> {
        self.db.write_blocking(move |tx| livetv::add_tuner(tx, &t))
    }
    fn change_tuner(&self, t: engine_livetv::Tuner) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::change_tuner(tx, &t))
    }
    fn remove_tuner(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::remove_tuner(tx, id))
    }
    fn set_tuner_status(&self, id: Id, now: i64, error: Option<String>) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::set_status(tx, "tuner", id, now, error))
    }
    fn guides(&self) -> Result<Vec<engine_livetv::GuideSource>> {
        self.db.read_blocking(livetv::guides)
    }
    fn guide(&self, id: Id) -> Result<Option<engine_livetv::GuideSource>> {
        Ok(self
            .db
            .read_blocking(livetv::guides)?
            .into_iter()
            .find(|g| g.id == id))
    }
    fn add_guide(&self, g: engine_livetv::GuideSource) -> Result<()> {
        self.db.write_blocking(move |tx| livetv::add_guide(tx, &g))
    }
    fn change_guide(&self, g: engine_livetv::GuideSource) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::change_guide(tx, &g))
    }
    fn remove_guide(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::remove_guide(tx, id))
    }
    fn set_guide_status(&self, id: Id, now: i64, error: Option<String>) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::set_status(tx, "guide", id, now, error))
    }
    fn channel_hashes(&self, tuner: Id) -> Result<HashMap<String, String>> {
        self.db
            .read_blocking(move |c| livetv::channel_hashes(c, tuner))
    }
    fn apply_channels(
        &self,
        tuner: Id,
        upsert: Vec<engine_livetv::ChannelRow>,
        remove: Vec<String>,
    ) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::apply_channels(tx, tuner, &upsert, &remove))
    }
    fn rename_channels(&self, tuner: Id, keys: Vec<(String, String)>) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::rename_channels(tx, tuner, &keys))
    }
    fn sweep_channels(&self, tuner: Id, now: i64) -> Result<()> {
        if !self.db.read_blocking(move |c| livetv::any_gone(c, tuner))? {
            return Ok(());
        }
        self.db
            .write_blocking(move |tx| livetv::sweep_channels(tx, tuner, now))
    }
    fn channels(&self) -> Result<Vec<engine_livetv::Channel>> {
        self.db.read_blocking(livetv::channels)
    }
    fn gone_channels(&self, tuner: Id) -> Result<Vec<engine_livetv::Channel>> {
        self.db
            .read_blocking(move |c| livetv::gone_channels(c, tuner))
    }
    fn channel(&self, id: Id) -> Result<Option<engine_livetv::Channel>> {
        self.db.read_blocking(move |c| livetv::channel(c, id))
    }
    fn set_channel_flags(&self, tuner: Id, geo_by_url: Vec<(String, bool)>) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::set_channel_flags(tx, tuner, &geo_by_url))
    }
    fn set_channels_checked(&self, ids: Vec<Id>, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::set_channels_checked(tx, &ids, now))
    }
    fn clear_guide(&self, id: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::clear_guide(tx, id))
    }
    fn set_guide_links(&self, links: Vec<(Id, String)>) -> Result<()> {
        self.db
            .write_blocking(move |tx| livetv::set_guide_links(tx, &links))
    }
    fn program_hashes(&self, source: Id) -> Result<HashMap<Id, String>> {
        self.db
            .read_blocking(move |c| livetv::program_hashes(c, source))
    }
    fn apply_programs(
        &self,
        source: Id,
        upsert: Vec<engine_livetv::ProgramRow>,
        remove: Vec<Id>,
        guide_channels: Vec<engine_livetv::xmltv::XmlChannel>,
    ) -> Result<()> {
        self.db.write_blocking(move |tx| {
            livetv::apply_programs(tx, source, &upsert, &remove, &guide_channels)
        })
    }
    fn guide_channels(&self) -> Result<Vec<engine_livetv::xmltv::XmlChannel>> {
        self.db.read_blocking(livetv::guide_channels)
    }
    fn programs(
        &self,
        guide_ids: &[String],
        min_end: i64,
        max_start: i64,
        limit: u32,
    ) -> Result<Vec<engine_livetv::ProgramRow>> {
        let ids = guide_ids.to_vec();
        self.db
            .read_blocking(move |c| livetv::programs(c, &ids, min_end, max_start, limit))
    }
    fn program_times(
        &self,
        guide_ids: &[String],
        min_end: i64,
        max_start: i64,
        keep: u32,
    ) -> Result<(Vec<usize>, Vec<engine_livetv::ProgramTime>)> {
        let ids = guide_ids.to_vec();
        self.db
            .read_blocking(move |c| livetv::program_times(c, &ids, min_end, max_start, keep))
    }
    fn programs_by_id(&self, ids: Vec<Id>) -> Result<Vec<engine_livetv::ProgramRow>> {
        self.db
            .read_blocking(move |c| livetv::programs_by_id(c, &ids))
    }
    fn program(&self, id: Id) -> Result<Option<engine_livetv::ProgramRow>> {
        self.db.read_blocking(move |c| livetv::program(c, id))
    }
    fn guide_range(&self) -> Result<Option<(i64, i64)>> {
        self.db.read_blocking(livetv::guide_range)
    }
    fn channel_health(&self) -> Result<HashMap<Id, (String, i64)>> {
        self.db.read_blocking(livetv::channel_health)
    }
    fn set_channel_health(&self, id: Id, state: Option<&str>, now: i64) -> Result<()> {
        let state = state.map(str::to_owned);
        self.db
            .write_blocking(move |tx| livetv::set_channel_health(tx, id, state.as_deref(), now))
    }
}

impl engine_domain::requests::CleanupRepo for Store {
    fn music_title(&self, item: Id) -> Result<Option<engine_domain::delete_asks::MusicTitle>> {
        self.db
            .read_blocking(|c| crate::repo::cleanup::music_title(c, item))
    }
    fn facts(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        tvdb_id: Option<i64>,
        seasons: &[u32],
        since: i64,
    ) -> Result<Option<engine_domain::requests::CleanupFacts>> {
        let seasons = seasons.to_vec();
        self.db.read_blocking(move |c| {
            crate::repo::cleanup::facts(c, kind, tmdb_id, tvdb_id, &seasons, since)
        })
    }
    fn library_files(
        &self,
        kind: engine_domain::requests::RequestKind,
        tmdb_id: i64,
        tvdb_id: Option<i64>,
    ) -> Result<Vec<engine_domain::requests::LibraryFile>> {
        self.db
            .read_blocking(move |c| crate::repo::cleanup::library_files(c, kind, tmdb_id, tvdb_id))
    }
    fn namesakes(&self, files: &[(String, u64)]) -> Result<Vec<Id>> {
        let files = files.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::cleanup::namesakes(c, &files))
    }
    fn watched(&self, files: &[Id], user: Id, since: i64) -> Result<Vec<Id>> {
        let files = files.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::cleanup::watched(c, &files, user, since))
    }
    fn mark_gone(&self, files: &[Id], at: i64) -> Result<()> {
        let files = files.to_vec();
        self.db
            .write_blocking(move |tx| crate::repo::cleanup::mark_gone(tx, &files, at))
    }
    fn title(&self, item: Id) -> Result<Vec<engine_domain::requests::LibraryTitle>> {
        self.db
            .read_blocking(move |c| crate::repo::title_delete::title(c, item))
    }
    fn title_files(&self, items: &[Id]) -> Result<Vec<engine_domain::requests::TitleFile>> {
        let items = items.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::title_delete::files(c, &items))
    }
    fn files_below(&self, folders: &[std::path::PathBuf]) -> Result<Vec<(std::path::PathBuf, Id)>> {
        let folders = folders.to_vec();
        self.db
            .read_blocking(move |c| crate::repo::title_delete::below(c, &folders))
    }
    fn forget_files(&self, files: &[Id], at: i64) -> Result<Vec<Id>> {
        let files = files.to_vec();
        self.db
            .write_blocking(move |tx| crate::repo::title_delete::forget(tx, &files, at))
    }
}

impl engine_domain::loudness::LoudnessRepo for Store {
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::loudness::todo(c, now, limit))
    }
    fn save(&self, file_id: Id, lufs: Option<f64>, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::loudness::save(tx, file_id, lufs, now))
    }
    fn counts(&self, now: i64) -> Result<(u32, u32)> {
        self.db
            .read_blocking(move |c| crate::repo::loudness::counts(c, now))
    }
}

impl engine_domain::soundprint::SoundRepo for Store {
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<engine_domain::soundprint::SoundTodo>> {
        self.db
            .read_blocking(move |c| crate::repo::soundprint::todo(c, now, limit))
    }
    fn save(
        &self,
        file: Id,
        sound: Option<&engine_domain::soundprint::Sound>,
        now: i64,
    ) -> Result<()> {
        let sound = sound.copied();
        self.db
            .write_blocking(move |tx| crate::repo::soundprint::save(tx, file, sound.as_ref(), now))
    }
    fn counts(&self, now: i64) -> Result<engine_domain::soundprint::SoundCounts> {
        self.db
            .read_blocking(move |c| crate::repo::soundprint::counts(c, now))
    }
    fn songs(&self) -> Result<Vec<engine_domain::soundprint::SoundRow>> {
        self.db.read_blocking(crate::repo::soundprint::songs)
    }
    fn stamp(&self) -> Result<(i64, i64, i64)> {
        self.db.read_blocking(crate::repo::soundprint::stamp)
    }
}

impl engine_domain::follow::ArtistFollowRepo for Store {
    fn follow(&self, user: Id, artist: Id, now: i64) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::follow::follow(tx, user, artist, now))
    }
    fn unfollow(&self, user: Id, artist: Id) -> Result<()> {
        self.db
            .write_blocking(move |tx| crate::repo::follow::unfollow(tx, user, artist))
    }
    fn followed(&self, user: Id) -> Result<Vec<(Id, i64)>> {
        self.db
            .read_blocking(move |c| crate::repo::follow::followed(c, user))
    }
    fn followers(&self, artist: Id) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::follow::followers(c, artist))
    }
}

impl engine_domain::music_affinity::MusicAffinityRepo for Store {
    fn rebuild(&self, now: i64) -> Result<engine_domain::music_affinity::AffinityCounts> {
        let built = self
            .db
            .read_blocking(move |c| crate::repo::music_affinity::compute(c, now))?;
        self.db
            .write_blocking(move |tx| crate::repo::music_affinity::replace(tx, &built))
    }
    fn related_artists(&self, artist: Id) -> Result<Vec<(Id, f32)>> {
        self.db
            .read_blocking(move |c| crate::repo::music_affinity::related_artists(c, artist))
    }
    fn colisten(&self, track: Id) -> Result<Vec<(Id, f32)>> {
        self.db
            .read_blocking(move |c| crate::repo::music_affinity::colisten(c, track))
    }
    fn recent_tracks(&self, user: Id, limit: u32) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::music_affinity::recent_tracks(c, user, limit))
    }
    fn early_skips(&self, user: Id, now: i64) -> Result<Vec<Id>> {
        self.db
            .read_blocking(move |c| crate::repo::music_affinity::early_skips(c, user, now))
    }
    fn pool_stamp(&self, user: Id) -> Result<(i64, i64, i64)> {
        self.db
            .read_blocking(move |c| crate::repo::music_affinity::pool_stamp(c, user))
    }
}

impl engine_domain::acoustid::AcoustRepo for Store {
    fn todo(&self, now: i64, limit: u32) -> Result<Vec<engine_domain::acoustid::AcoustTodo>> {
        self.db
            .read_blocking(move |c| acoustid::todo(c, now, limit))
    }
    fn save(&self, row: &engine_domain::acoustid::AcoustRow) -> Result<()> {
        let row = row.clone();
        self.db.write_blocking(move |tx| acoustid::save(tx, &row))
    }
    fn counts(&self) -> Result<engine_domain::acoustid::AcoustCounts> {
        self.db.read_blocking(acoustid::counts)
    }
    fn unsure(&self, limit: u32) -> Result<Vec<engine_domain::acoustid::AcoustRow>> {
        self.db.read_blocking(move |c| acoustid::unsure(c, limit))
    }
    fn accept(&self, file_id: Id, now: i64) -> Result<bool> {
        self.db
            .write_blocking(move |tx| acoustid::accept(tx, file_id, now))
    }
}
