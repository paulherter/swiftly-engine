//! What people did with a title stays with it when its files are renamed, retagged, moved by copy
//! and delete, or cannot be read for a while (real database, real scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use engine_db::Store;
use engine_domain::{
    Event, EventSink, HeaderProbe, Id, ItemKind, ItemQuery, ItemRepo, ItemRow, Library,
    LibraryKind, LibraryRepo, MetaPatch, MetaRepo, MusicTags, NewLibrary, NewUser, Policy,
    ProbeBudget, ProbeError, Provider, ProviderRef, ProviderRefRepo, ScanState, SettingRepo,
    Tier1Info, UserItemData, UserItemDataRepo, UserRepo,
};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::{StubProbe, Tmp};

pub struct World {
    pub store: Store,
    pub probe: Arc<StubProbe>,
    scanner: Scanner,
    pub lib: Library,
    pub roots: Vec<Tmp>,
    pub cache: Tmp,
}

fn scanner(store: &Store, probe: Arc<dyn HeaderProbe>, cache: &Tmp) -> Scanner {
    let mut cfg = ScanConfig::new(cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    Scanner::new(Repos::from_one(Arc::new(store.clone())), probe, cfg)
}

impl World {
    pub fn new(kind: LibraryKind, roots: usize) -> World {
        let store = Store::new();
        let cache = Tmp::new("keep-cache");
        let roots: Vec<Tmp> = (0..roots).map(|_| Tmp::new("keep")).collect();
        let probe = Arc::new(StubProbe::default());
        let scanner = scanner(&store, Arc::<StubProbe>::clone(&probe) as _, &cache);
        let lib = LibraryRepo::create(
            &store,
            NewLibrary {
                name: "L".into(),
                kind,
                roots: roots.iter().map(|r| r.0.clone()).collect(),
                language: None,
                country: None,
                music_enabled: kind == LibraryKind::Music,
                now: 1,
            },
        )
        .unwrap();
        World {
            store,
            probe,
            scanner,
            lib,
            roots,
            cache,
        }
    }

    /// The library of a database another engine made, over `root`.
    pub fn of(store: Store, root: Tmp) -> World {
        let cache = Tmp::new("keep-cache");
        let probe = Arc::new(StubProbe::default());
        let scanner = scanner(&store, Arc::<StubProbe>::clone(&probe) as _, &cache);
        let lib = LibraryRepo::list(&store).unwrap().remove(0);
        World {
            store,
            probe,
            scanner,
            lib,
            roots: vec![root],
            cache,
        }
    }

    pub fn scan(&self) {
        self.scanner.scan_library(self.lib.id).unwrap();
    }

    pub fn live(&self, kind: ItemKind) -> Vec<ItemRow> {
        ItemRepo::query(
            &self.store,
            &ItemQuery {
                kinds: vec![kind],
                hide_missing: true,
                limit: 100,
                ..ItemQuery::default()
            },
        )
        .unwrap()
        .items
    }

    #[track_caller]
    pub fn only(&self, kind: ItemKind) -> ItemRow {
        let mut v = self.live(kind);
        assert_eq!(
            v.len(),
            1,
            "{:?}",
            v.iter().map(|i| &i.title).collect::<Vec<_>>()
        );
        v.remove(0)
    }

    pub fn user(&self) -> Id {
        UserRepo::create(
            &self.store,
            NewUser {
                name: "measure".into(),
                password_hash: None,
                policy: Policy::default(),
                now: 1,
            },
        )
        .unwrap()
        .id
    }

    fn like(&self, user: Id, item: &ItemRow) {
        let mut d = UserItemData::new(user, item.content_key.clone(), 5);
        d.is_favorite = true;
        UserItemDataRepo::set(&self.store, d).unwrap();
    }

    fn liked(&self, user: Id, item: &ItemRow) -> bool {
        UserItemDataRepo::get(&self.store, user, &item.content_key)
            .unwrap()
            .is_some_and(|d| d.is_favorite)
    }

    fn collect(&self, item: Id) -> Id {
        let c = MetaRepo::create_collection(&self.store, self.lib.id, "Best", None, 1).unwrap();
        MetaRepo::add_collection_items(&self.store, c, &[item], 1).unwrap();
        c
    }
}

fn move_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
    std::fs::rename(from, to).unwrap();
}

#[test]
fn a_renamed_series_folder_keeps_favorite_collection_and_hand_edits() {
    let w = World::new(LibraryKind::Shows, 1);
    let t = &w.roots[0];
    t.file("Show/Season 1/Show - S01E01.mkv", b"a");
    t.file("Show/Season 2/Show - S02E01.mkv", b"bb");
    w.scan();
    let (user, before) = (w.user(), w.only(ItemKind::Series));
    w.like(user, &before);
    let c = w.collect(before.id);
    MetaRepo::edit_meta(
        &w.store,
        before.id,
        MetaPatch {
            overview: Some("mine".into()),
            ..MetaPatch::default()
        },
        Vec::new(),
        2,
    )
    .unwrap();
    let seasons = |w: &World| {
        let mut v: Vec<Id> = w.live(ItemKind::Season).iter().map(|s| s.id).collect();
        v.sort();
        v
    };
    let old_seasons = seasons(&w);
    move_dir(&t.0.join("Show"), &t.0.join("Show (2019)"));
    w.scan();
    let after = w.only(ItemKind::Series);
    assert_eq!(after.id, before.id, "the series is a new entry");
    assert_eq!(after.year, Some(2019));
    assert_eq!(after.overview.as_deref(), Some("mine"));
    assert!(w.liked(user, &after), "favorite lost");
    assert_eq!(
        MetaRepo::collection_members(&w.store, c).unwrap(),
        [after.id]
    );
    assert_eq!(seasons(&w), old_seasons);
}

#[test]
fn a_series_that_only_loses_one_season_to_another_name_stays_itself() {
    let w = World::new(LibraryKind::Shows, 1);
    let t = &w.roots[0];
    t.file("Show/Season 1/Show - S01E01.mkv", b"a");
    t.file("Show/Season 2/Show - S02E01.mkv", b"bb");
    w.scan();
    let before = w.only(ItemKind::Series);
    // Not "Other": a folder of that name holds extras.
    std::fs::create_dir_all(t.0.join("Another")).unwrap();
    std::fs::rename(
        t.0.join("Show/Season 2/Show - S02E01.mkv"),
        t.0.join("Another/Another - S02E01.mkv"),
    )
    .unwrap();
    w.scan();
    let mut titles: Vec<(String, bool)> = w
        .live(ItemKind::Series)
        .into_iter()
        .map(|s| (s.title, s.id == before.id))
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        [("Another".to_owned(), false), ("Show".to_owned(), true)]
    );
}

fn tag(artist: &str, album: &str, track: u32) -> MusicTags {
    MusicTags {
        title: Some(format!("Song {track}")),
        album_artist: Some(artist.into()),
        album: Some(album.into()),
        track: Some(track),
        ..MusicTags::default()
    }
}

#[test]
fn a_retagged_album_keeps_its_favorite_and_leaves_no_empty_one_behind() {
    let w = World::new(LibraryKind::Music, 1);
    let t = &w.roots[0];
    let set = |artist: &str, album: &str| {
        let mut m = w.probe.tags.lock().unwrap();
        m.insert("1.flac".into(), tag(artist, album, 1));
        m.insert("2.flac".into(), tag(artist, album, 2));
    };
    set("Band", "Recrod");
    t.file("A/1.flac", b"1");
    t.file("A/2.flac", b"2");
    w.scan();
    let (user, before) = (w.user(), w.only(ItemKind::Album));
    let artist = w.only(ItemKind::Artist);
    w.like(user, &before);
    // A tagger writes into the same files.
    set("The Band", "Record");
    t.file("A/1.flac", b"1 with new tags");
    t.file("A/2.flac", b"2 with new tags");
    w.scan();
    let after = w.only(ItemKind::Album);
    assert_eq!((after.id, after.title.as_str()), (before.id, "Record"));
    assert!(w.liked(user, &after), "favorite lost");
    let now = w.only(ItemKind::Artist);
    assert_eq!((now.id, now.title.as_str()), (artist.id, "The Band"));
    // Filed under somebody else, the songs are that artist's; the old one goes from the lists.
    set("Somebody", "Record");
    t.file("A/1.flac", b"1 with other tags again");
    t.file("A/2.flac", b"2 with other tags again");
    w.scan();
    let now = w.only(ItemKind::Artist);
    assert_ne!(now.id, artist.id);
    assert_eq!(w.only(ItemKind::Album).id, before.id);
}

#[test]
fn a_film_left_in_the_lists_without_its_file_goes_with_the_next_full_scan() {
    let w = World::new(LibraryKind::Movies, 1);
    let f = w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.roots[0].file("Alien (1979)/Alien (1979).mkv", b"y");
    w.scan();
    // As after a stop between "the file is gone" and "the title is gone".
    let heat = w
        .live(ItemKind::Movie)
        .into_iter()
        .find(|m| m.title == "Heat")
        .unwrap();
    std::fs::remove_file(f).unwrap();
    engine_domain::FileRepo::mark_missing(&w.store, heat.files[0].id, 5).unwrap();
    w.scan();
    assert_eq!(w.only(ItemKind::Movie).title, "Alien");
}

/// Looks at the lists the moment the probe pass starts.
struct AtProbing(Store, Arc<AtomicBool>);
impl EventSink for AtProbing {
    fn emit(&self, e: Event) {
        if let Event::ScanProgress {
            state: ScanState::Probing { done: 0, .. },
            ..
        } = e
        {
            let q = ItemQuery {
                kinds: vec![ItemKind::Movie],
                hide_missing: true,
                limit: 10,
                ..ItemQuery::default()
            };
            let n = ItemRepo::query(&self.0, &q).unwrap().items.len();
            self.1.store(n == 1, Ordering::SeqCst);
        }
    }
}

#[test]
fn a_deleted_film_is_gone_before_the_long_probe_pass() {
    let w = World::new(LibraryKind::Movies, 1);
    let f = w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.roots[0].file("Alien (1979)/Alien (1979).mkv", b"y");
    w.scan();
    std::fs::remove_file(f).unwrap();
    let one_left = Arc::new(AtomicBool::new(false));
    let s = scanner(&w.store, Arc::<StubProbe>::clone(&w.probe) as _, &w.cache)
        .with_events(Arc::new(AtProbing(w.store.clone(), Arc::clone(&one_left))));
    s.scan_library(w.lib.id).unwrap();
    assert!(one_left.load(Ordering::SeqCst));
}

#[test]
fn a_film_copied_to_another_disk_and_deleted_after_stays_the_same_entry() {
    let w = World::new(LibraryKind::Movies, 2);
    let old = w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.roots[0].file("Alien (1979)/Alien (1979).mkv", b"y");
    w.scan();
    let heat = |w: &World| -> Vec<ItemRow> {
        w.live(ItemKind::Movie)
            .into_iter()
            .filter(|m| m.title == "Heat")
            .collect()
    };
    let before = heat(&w).remove(0);
    let c = w.collect(before.id);
    // The copy is there while the old file still is.
    let new = w.roots[1].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let both = heat(&w);
    assert_eq!(both.len(), 2);
    let copy = both.iter().find(|m| m.id != before.id).unwrap().id;
    std::fs::remove_file(old).unwrap();
    w.scan();
    let after = heat(&w);
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].id, before.id,
        "collections and edits hang on the id"
    );
    let live: Vec<_> = after[0]
        .files
        .iter()
        .filter(|f| f.missing_since.is_none())
        .collect();
    assert_eq!(live.len(), 1);
    assert!(new.ends_with(&live[0].name));
    assert_eq!(
        MetaRepo::collection_members(&w.store, c).unwrap(),
        [before.id]
    );
    // A list or an app that knows the copy's id finds the film.
    assert_eq!(
        ItemRepo::by_id(&w.store, copy).unwrap().map(|i| i.id),
        Some(before.id)
    );
}

// Heat (1972) and Heat (1995), both only called "Heat": one that goes does not swallow the other.
#[test]
fn a_deleted_film_does_not_take_over_another_film_of_the_same_name() {
    let w = World::new(LibraryKind::Movies, 2);
    let old = w.roots[0].file("Heat/Heat.mkv", b"x");
    w.roots[1].file("Heat/Heat.mkv", b"yy");
    w.scan();
    let both = w.live(ItemKind::Movie);
    assert_eq!(both.len(), 2);
    let of = |root: usize| {
        let size = root as u64 + 1;
        both.iter().find(|m| m.files[0].size == size).unwrap().id
    };
    for (id, external, confidence) in [(of(0), "11", 1.0), (of(1), "949", 0.9)] {
        ProviderRefRepo::set(
            &w.store,
            ProviderRef {
                item_id: id,
                provider: Provider::Tmdb,
                external_id: external.into(),
                confidence: Some(confidence),
                fetched_at: 2,
            },
        )
        .unwrap();
    }
    std::fs::remove_file(old).unwrap();
    w.scan();
    assert_eq!(w.only(ItemKind::Movie).id, of(1));
    let refs = ProviderRefRepo::list(&w.store, of(1)).unwrap();
    assert_eq!(refs[0].external_id, "949");
}

#[test]
fn a_better_copy_of_an_episode_that_arrives_later_is_a_second_file_of_it() {
    let w = World::new(LibraryKind::Shows, 2);
    w.roots[0].file("Show (2001)/Season 1/Show - S01E01.mkv", b"a");
    w.roots[1].file("Else (2002)/Season 1/Else - S01E01.mkv", b"e");
    w.scan();
    w.roots[1].file("Show (2001)/Season 1/Show - S01E01 2160p.mkv", b"bb");
    w.scan();
    let eps = w.live(ItemKind::Episode);
    assert_eq!(eps.len(), 2, "one per show");
    let files = |t: &str| {
        let s = w
            .live(ItemKind::Series)
            .into_iter()
            .find(|s| s.title == t)
            .unwrap();
        let season = w
            .live(ItemKind::Season)
            .into_iter()
            .find(|x| x.parent_id == Some(s.id))
            .unwrap();
        eps.iter()
            .find(|e| e.parent_id == Some(season.id))
            .unwrap()
            .files
            .len()
    };
    assert_eq!((files("Show"), files("Else")), (2, 1));
}

#[test]
fn a_new_file_in_the_folder_keeps_what_a_provider_filled_in() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat.mkv", b"x");
    w.scan();
    let m = w.only(ItemKind::Movie);
    MetaRepo::apply_meta(
        &w.store,
        m.id,
        MetaPatch {
            original_title: Some("Heat (orig.)".into()),
            year: Some(1995),
            premiere_at: Some(800_000_000_000),
            ..MetaPatch::default()
        },
        2,
    )
    .unwrap();
    t.file("Alien.mkv", b"yy");
    w.scan();
    let now = ItemRepo::by_id(&w.store, m.id).unwrap().unwrap();
    assert_eq!(
        (now.original_title.as_deref(), now.year, now.premiere_at),
        (Some("Heat (orig.)"), Some(1995), Some(800_000_000_000))
    );
}

#[test]
fn a_corrected_file_name_is_looked_up_again_and_a_match_fixed_by_hand_stays() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    let rename = |a: &str, b: &str| {
        std::fs::rename(t.0.join(a), t.0.join(b)).unwrap();
        w.scan();
    };
    t.file("Haet.mkv", b"x");
    w.scan();
    let id = w.only(ItemKind::Movie).id;
    let matched = |external: &str, confidence: f64| {
        MetaRepo::apply_meta(
            &w.store,
            id,
            MetaPatch {
                overview: Some("wrong".into()),
                ..MetaPatch::default()
            },
            2,
        )
        .unwrap();
        ProviderRefRepo::set(
            &w.store,
            ProviderRef {
                item_id: id,
                provider: Provider::Tmdb,
                external_id: external.into(),
                confidence: Some(confidence),
                fetched_at: 2,
            },
        )
        .unwrap();
    };
    matched("1", 0.8);
    let memory = engine_domain::meta_state_key(&id);
    SettingRepo::set(&w.store, &memory, serde_json::json!({"n": 1}), 2).unwrap();
    rename("Haet.mkv", "Heat (1995).mkv");
    let now = w.only(ItemKind::Movie);
    assert_eq!(
        (now.id, now.metadata_at),
        (id, None),
        "waits for a new look"
    );
    assert!(ProviderRefRepo::list(&w.store, id).unwrap().is_empty());
    assert_eq!(SettingRepo::get(&w.store, &memory).unwrap(), None);
    // Fixed by hand: another name changes nothing about it.
    matched("949", 1.0);
    rename("Heat (1995).mkv", "Heat Two (1995).mkv");
    let refs = ProviderRefRepo::list(&w.store, id).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].external_id, "949");
}

/// Fails with `first` on the first read, then answers.
struct Flaky(ProbeError, AtomicUsize, bool);
impl HeaderProbe for Flaky {
    fn probe(&self, _p: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        let n = self.1.fetch_add(1, Ordering::SeqCst);
        if n == 0 || self.2 {
            return Err(self.0);
        }
        Ok(Tier1Info {
            container: "mkv".into(),
            duration_ms: Some(60_000),
            bitrate: None,
            streams: Vec::new(),
            tags: None,
        })
    }
    fn probe_with_chapters(
        &self,
        p: &Path,
        b: ProbeBudget,
    ) -> Result<(Tier1Info, engine_domain::ports::ChapterMarks), ProbeError> {
        Ok((self.probe(p, b)?, Vec::new()))
    }
}

#[test]
fn a_file_that_could_not_be_read_for_a_moment_is_read_again() {
    let first_and_second = |e: ProbeError, always: bool| {
        let w = World::new(LibraryKind::Movies, 1);
        w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
        let s = scanner(
            &w.store,
            Arc::new(Flaky(e, AtomicUsize::new(0), always)),
            &w.cache,
        );
        let mut out = Vec::new();
        for _ in 0..2 {
            s.scan_library(w.lib.id).unwrap();
            let f = w.only(ItemKind::Movie).files.remove(0);
            out.push((f.unreadable_since.is_some(), f.probe_tier > 0));
        }
        out
    };
    // ffprobe could not run: no mark, the next scan reads the file.
    assert_eq!(
        first_and_second(ProbeError::Io, false),
        [(false, false), (false, true)]
    );
    // A slow disk gets a second go at once.
    assert_eq!(
        first_and_second(ProbeError::OverBudget, false),
        [(false, true), (false, true)]
    );
    // A file that is always too slow is marked and not read again and again.
    assert!(
        first_and_second(ProbeError::OverBudget, true)
            .iter()
            .all(|x| x.0)
    );
}

#[test]
fn a_file_marked_unreadable_gets_another_go_when_asked_for() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995) broken.mkv", b"x");
    w.scan();
    w.scan();
    assert_eq!(w.probe.count(), 1);
    let f = w.only(ItemKind::Movie).files.remove(0);
    assert!(f.unreadable_since.is_some());
    engine_domain::FileRepo::retry_unreadable(&w.store, &[f.id]).unwrap();
    w.scan();
    assert_eq!(w.probe.count(), 2);
}

/// The film's file after one scan with a probe that fails with `e` on the first read.
fn after_one_failure(w: &World, e: ProbeError) -> (bool, bool) {
    let probe = Arc::new(Flaky(e, AtomicUsize::new(0), false));
    scanner(&w.store, probe, &w.cache)
        .scan_library(w.lib.id)
        .unwrap();
    read_state(w)
}

/// (marked unreadable, read)
fn read_state(w: &World) -> (bool, bool) {
    let f = w.only(ItemKind::Movie).files.remove(0);
    (f.unreadable_since.is_some(), f.probe_tier > 0)
}

#[test]
fn a_disk_that_wakes_up_slowly_is_read_in_the_same_scan() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    assert_eq!(after_one_failure(&w, ProbeError::OverBudget), (false, true));
}

/// Pulls the film's folder away the moment the probe pass starts, like a drive that drops out.
struct Unplug(std::path::PathBuf, std::path::PathBuf);
impl EventSink for Unplug {
    fn emit(&self, e: Event) {
        if let Event::ScanProgress {
            state: ScanState::Probing { done: 0, .. },
            ..
        } = e
        {
            let _ = std::fs::rename(&self.0, &self.1);
        }
    }
}

#[test]
fn a_file_on_a_drive_that_drops_out_is_read_when_it_is_back() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    let away = Tmp::new("keep-away");
    let (here, gone) = (w.roots[0].0.join("Heat (1995)"), away.0.join("Heat"));
    scanner(&w.store, Arc::<StubProbe>::clone(&w.probe) as _, &w.cache)
        .with_events(Arc::new(Unplug(here.clone(), gone.clone())))
        .scan_library(w.lib.id)
        .unwrap();
    assert_eq!(w.probe.count(), 0, "the drive was gone before the read");
    std::fs::rename(&gone, &here).unwrap();
    w.scan();
    assert_eq!(read_state(&w), (false, true));
}

#[cfg(unix)]
#[test]
fn a_file_without_read_permission_is_read_once_it_has_it() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new(LibraryKind::Movies, 1);
    let f = w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    let mode = |m| std::fs::set_permissions(&f, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::File::open(&f).is_ok() {
        eprintln!("SKIPPED: this user (root) reads files without permission");
        return;
    }
    assert_eq!(after_one_failure(&w, ProbeError::Corrupt), (false, false));
    mode(0o644);
    w.scan();
    assert_eq!(read_state(&w), (false, true));
}

/// The import reads from the folders whether a first scan stored everything: each one names how many
/// folders are in it, and those are noted below it, all with a fingerprint.
#[test]
fn a_scan_notes_as_many_folders_as_there_are() {
    for music in [true, false] {
        let kind = if music {
            LibraryKind::Music
        } else {
            LibraryKind::Movies
        };
        let w = World::new(kind, 1);
        w.roots[0].file("Band/Record/01 One.mp3", b"1");
        w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
        w.roots[0].file("Heat (1995)/extras/Making of.mkv", b"y");
        std::fs::create_dir_all(w.roots[0].0.join("Empty/Still empty")).unwrap();
        w.scan();
        let dirs = engine_domain::DirRepo::list(&w.store, w.lib.id).unwrap();
        assert_eq!(dirs.len(), 7);
        for d in &dirs {
            let below = dirs.iter().filter(|c| c.parent_id == Some(d.id)).count();
            assert_eq!(d.num_subdirs as usize, below, "{:?}", d.path);
            assert_ne!(d.fingerprint, 0, "{:?}", d.path);
        }
    }
}

/// "Film (2009)" and "Film (2009) 4K" beside each other: one title with two versions once both have
/// the number, also after the one folder moved, and one again when it is deleted.
#[test]
fn a_film_in_two_folders_is_two_versions_of_one_title() {
    let w = World::new(LibraryKind::Movies, 1);
    let root = &w.roots[0];
    root.file("Film (2009)/Film (2009).mkv", b"hd");
    root.file("The Film (2009) 4K/The Film (2009) 4K.mkv", b"uhd-uhd");
    w.scan();
    let user = w.user();
    let find = |name: &str| {
        let all = w.live(ItemKind::Movie);
        let has = |m: &&ItemRow| m.files.iter().any(|f| f.name.starts_with(name));
        all.iter().find(has).unwrap().clone()
    };
    let (hd, uhd) = (find("Film"), find("The Film"));
    w.like(user, &uhd);
    let versions = |id: Id| ItemRepo::versions_of(&w.store, &[id]).unwrap().remove(&id);
    assert_eq!(versions(hd.id), None, "a name alone joins nothing");
    for m in [&hd, &uhd] {
        let patch = MetaPatch {
            provider_ids: vec![(Provider::Tmdb, "77".into())],
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&w.store, m.id, patch, 5).unwrap();
    }
    assert_eq!(versions(hd.id), Some(vec![uhd.id]));
    assert!(w.liked(user, &find("Film")));
    // A scan reads both again, one of them from another place.
    move_dir(
        &root.0.join("The Film (2009) 4K"),
        &root.0.join("More/The Film (2009) 4K"),
    );
    w.scan();
    assert_eq!(versions(hd.id), Some(vec![uhd.id]));
    assert!(w.liked(user, &find("Film")) && w.liked(user, &find("The Film")));
    // One is deleted from the disk.
    std::fs::remove_dir_all(root.0.join("More")).unwrap();
    w.scan();
    let left = w.only(ItemKind::Movie);
    assert_eq!(left.id, hd.id);
    ItemRepo::purge_missing_before(&w.store, i64::MAX).unwrap();
    assert!(w.liked(user, &w.only(ItemKind::Movie)));
}

/// Newer rules read a library once more: nothing gets a new date, loses its picture or its match,
/// is probed again or is announced, also when the first try was stopped.
#[test]
fn newer_rules_change_nothing_that_was_there() {
    struct Told(std::sync::Mutex<Vec<Id>>);
    impl EventSink for Told {
        fn emit(&self, e: Event) {
            if let Event::LibraryChanged { added, .. } = e {
                self.0.lock().unwrap().extend(added);
            }
        }
    }
    let w = World::new(LibraryKind::Shows, 1);
    let root = &w.roots[0];
    for s in 1..4 {
        for e in 1..6 {
            root.file(&format!("Show/Season {s}/Show - S0{s}E0{e}.mkv"), b"x");
        }
    }
    let recap = root.0.join("Show/Season 1/Recap.mkv");
    w.scan();
    let ep = w.live(ItemKind::Episode).remove(0);
    let patch = MetaPatch {
        title: Some("Found".into()),
        overview: Some("About it".into()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&w.store, ep.id, patch, 77).unwrap();
    let state = || {
        let mut all = w.live(ItemKind::Episode);
        all.extend(w.live(ItemKind::Series));
        all.extend(w.live(ItemKind::Season));
        all.retain(|i| i.title != "Recap");
        all.sort_by_key(|i| i.id);
        (all.into_iter())
            .map(|i| (i.id, i.title, i.overview, i.added_at, i.content_key))
            .collect::<Vec<_>>()
    };
    let (before, probed) = (state(), w.probe.count());
    // As the older rules left it: the file lay there and was not listed.
    root.file("Show/Season 1/Recap.mkv", b"r");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(&recap)
        .unwrap()
        .set_modified(old)
        .unwrap();
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 1).unwrap();
    let told = Arc::new(Told(std::sync::Mutex::default()));
    let again = || scanner(&w.store, Arc::<StubProbe>::clone(&w.probe) as _, &w.cache);
    // Stopped before it began, then a restart.
    let stop = Arc::new(StopAtParsing(std::sync::OnceLock::new()));
    let first = Arc::new(again().with_events(Arc::clone(&stop) as _));
    stop.0.set(Arc::downgrade(&first)).unwrap();
    assert!(first.scan_library(w.lib.id).unwrap().cancelled);
    again()
        .with_events(Arc::clone(&told) as _)
        .scan_library(w.lib.id)
        .unwrap();
    assert!(w.live(ItemKind::Episode).iter().any(|e| e.title == "Recap"));
    assert_eq!(state(), before);
    assert_eq!(
        w.probe.count(),
        probed + 1,
        "only the file that is listed now"
    );
    assert_eq!(*told.0.lock().unwrap(), [], "nothing is new");
    // A file that really comes in is.
    root.file("Show/Season 1/Show - S01E09.mkv", b"new");
    again()
        .with_events(Arc::clone(&told) as _)
        .scan_library(w.lib.id)
        .unwrap();
    assert_eq!(told.0.lock().unwrap().len(), 1);
}

/// A new episode with an old date whose first reading was cut off is news in the next one.
#[test]
fn a_new_episode_after_a_stopped_scan_is_told() {
    struct Told(AtomicUsize);
    impl EventSink for Told {
        fn emit(&self, e: Event) {
            if let Event::LibraryChanged { added, .. } = e {
                self.0.fetch_add(added.len(), Ordering::SeqCst);
            }
        }
    }
    let w = World::new(LibraryKind::Shows, 1);
    w.roots[0].file("Show/Season 1/Show - S01E01.mkv", b"x");
    w.scan();
    w.roots[0].file("Show/Season 2/Show - S02E01.mkv", b"y");
    let new = w.roots[0].0.join("Show/Season 2/Show - S02E01.mkv");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let f = std::fs::File::options().write(true).open(&new).unwrap();
    f.set_modified(old).unwrap();
    let again = || scanner(&w.store, Arc::<StubProbe>::clone(&w.probe) as _, &w.cache);
    let stop = Arc::new(StopAtParsing(std::sync::OnceLock::new()));
    let first = Arc::new(again().with_events(Arc::clone(&stop) as _));
    stop.0.set(Arc::downgrade(&first)).unwrap();
    assert!(first.scan_library(w.lib.id).unwrap().cancelled);
    let told = Arc::new(Told(AtomicUsize::new(0)));
    let s = again().with_events(Arc::clone(&told) as _);
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(w.live(ItemKind::Episode).len(), 2);
    assert!(told.0.load(Ordering::SeqCst) > 0);
}

/// Ends the scan as soon as it has read the names.
struct StopAtParsing(std::sync::OnceLock<std::sync::Weak<Scanner>>);
impl EventSink for StopAtParsing {
    fn emit(&self, e: Event) {
        if let Event::ScanProgress {
            state: ScanState::Parsing { done: 0, .. },
            ..
        } = e
            && let Some(s) = self.0.get().and_then(std::sync::Weak::upgrade)
        {
            s.cancel();
        }
    }
}
