//! OPS-1 / F1 P1-9: renaming a movie folder or replacing a file keeps the item id, the watch
//! progress and the playlists (real database, real scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_db::{DbOptions, Store};
use engine_domain::{
    HeaderProbe, Id, ItemKind, ItemQuery, ItemRepo, LibraryRepo, NewEntry, NewLibrary, NewUser,
    PlaylistMedia, PlaylistRepo, Policy, ProbeBudget, ProbeError, Tier1Info, UserItemData,
    UserItemDataRepo, UserRepo,
};
use engine_scan::{Repos, ScanConfig, Scanner};

pub(super) struct Probe;
impl HeaderProbe for Probe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(&self, _p: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        Ok(Tier1Info {
            container: "mkv".into(),
            duration_ms: Some(60_000),
            bitrate: None,
            streams: Vec::new(),
            tags: None,
        })
    }
}

fn write(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p
}

fn movies(store: &Store, lib: Id) -> Vec<engine_domain::ItemRow> {
    let q = ItemQuery {
        library: Some(lib),
        kinds: vec![ItemKind::Movie],
        limit: 100,
        ..ItemQuery::default()
    };
    ItemRepo::query(store, &q).unwrap().items
}

#[test]
fn renaming_a_folder_or_replacing_a_file_keeps_id_progress_and_playlists() {
    let tmp = tempfile::tempdir().unwrap();
    let media = tmp.path().join("media");
    write(&media, "Heat (1995)/Heat (1995).mkv", b"old bytes");
    let store = Store::open(&tmp.path().join("engine.db"), DbOptions::default()).unwrap();
    let mut cfg = ScanConfig::new(tmp.path().join("cache"));
    cfg.stable_interval = std::time::Duration::ZERO;
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(store.clone())),
        Arc::new(Probe),
        cfg,
    );
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Movies".into(),
            kind: engine_domain::LibraryKind::Movies,
            roots: vec![media.clone()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    scanner.scan_library(lib.id).unwrap();
    let before = movies(&store, lib.id);
    assert_eq!(before.len(), 1);
    let item = before[0].clone();

    // Watch progress and a playlist entry, both keyed so they survive a rescan.
    let user = UserRepo::create(
        &store,
        NewUser {
            name: "measure".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let mut data = UserItemData::new(user.id, item.content_key.clone(), 5);
    data.position_ms = 42_000;
    data.is_favorite = true;
    UserItemDataRepo::set(&store, data).unwrap();
    let pl = Id::from_bytes([9; 16]);
    PlaylistRepo::create_playlist(
        &store,
        engine_domain::Playlist {
            id: pl,
            owner: user.id,
            name: "Abend".into(),
            media: PlaylistMedia::Video,
            created_at: 1,
            updated_at: 1,
            entry_count: 0,
            rule: None,
        },
        vec![NewEntry {
            item: item.id,
            content_key: item.content_key.clone(),
        }],
    )
    .unwrap();

    let check = |what: &str| {
        let now = movies(&store, lib.id);
        assert_eq!(now.len(), 1, "{what}: a duplicate appeared");
        assert_eq!(now[0].id, item.id, "{what}: the item id changed");
        assert_eq!(now[0].added_at, item.added_at, "{what}: date added changed");
        assert!(now[0].missing_since.is_none(), "{what}: marked missing");
        let d = UserItemDataRepo::get(&store, user.id, &now[0].content_key)
            .unwrap()
            .unwrap_or_else(|| panic!("{what}: watch state lost"));
        assert_eq!((d.position_ms, d.is_favorite), (42_000, true), "{what}");
        let e = PlaylistRepo::entries(&store, pl).unwrap();
        assert_eq!(e.len(), 1, "{what}: playlist entry lost");
        assert_eq!(
            e[0].item,
            Some(item.id),
            "{what}: playlist points elsewhere"
        );
    };

    // 1. The movie folder and its file are renamed.
    std::fs::rename(
        media.join("Heat (1995)"),
        media.join("Heat (1995) [Remux-2160p]"),
    )
    .unwrap();
    std::fs::rename(
        media.join("Heat (1995) [Remux-2160p]/Heat (1995).mkv"),
        media.join("Heat (1995) [Remux-2160p]/Heat (1995) [Remux-2160p].mkv"),
    )
    .unwrap();
    scanner.scan_library(lib.id).unwrap();
    check("rename");

    // 2. The file is replaced by a better copy (new size and time).
    write(
        &media,
        "Heat (1995) [Remux-2160p]/Heat (1995) [Remux-2160p].mkv",
        b"a much bigger replacement file",
    );
    scanner.scan_library(lib.id).unwrap();
    check("replace");

    // 3. A restart (the store closes and opens again) and one more scan change nothing.
    store.db().close();
    let store2 = Store::open(&tmp.path().join("engine.db"), DbOptions::default()).unwrap();
    let scanner2 = Scanner::new(
        Repos::from_one(Arc::new(store2.clone())),
        Arc::new(Probe),
        ScanConfig::new(tmp.path().join("cache")),
    );
    scanner2.scan_library(lib.id).unwrap();
    let now = movies(&store2, lib.id);
    assert_eq!((now.len(), now[0].id), (1, item.id));
    assert_eq!(
        PlaylistRepo::entries(&store2, pl).unwrap()[0].item,
        Some(item.id)
    );
    store2.db().close();
}

/// Tags by file name; the copy first carries the tags of the original, then its own.
struct TagProbe(std::sync::atomic::AtomicBool);
impl HeaderProbe for TagProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(&self, p: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let own = !name.starts_with("01") && self.0.load(std::sync::atomic::Ordering::SeqCst);
        let (title, track) = if own { ("One Again", 9) } else { ("One", 1) };
        Ok(Tier1Info {
            container: "flac".into(),
            duration_ms: Some(2_000),
            bitrate: None,
            streams: Vec::new(),
            tags: Some(engine_domain::MusicTags {
                title: Some(title.into()),
                album_artist: Some("Band".into()),
                album: Some("Record".into()),
                track: Some(track),
                ..engine_domain::MusicTags::default()
            }),
        })
    }
}

#[test]
fn a_copy_with_the_same_audio_stays_its_own_track_in_the_real_database() {
    let tmp = tempfile::tempdir().unwrap();
    let media = tmp.path().join("media");
    write(&media, "Band/Record/01 One.flac", b"same audio");
    write(&media, "Band/Record/09 Copy.flac", b"same audio");
    let store = Store::open(&tmp.path().join("engine.db"), DbOptions::default()).unwrap();
    let mut cfg = ScanConfig::new(tmp.path().join("cache"));
    cfg.stable_interval = std::time::Duration::ZERO;
    let probe = Arc::new(TagProbe(std::sync::atomic::AtomicBool::new(false)));
    let scanner = Scanner::new(
        Repos::from_one(Arc::new(store.clone())),
        Arc::clone(&probe) as _,
        cfg,
    );
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Music".into(),
            kind: engine_domain::LibraryKind::Music,
            roots: vec![media.clone()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let tracks = |store: &Store| {
        let q = ItemQuery {
            library: Some(lib.id),
            kinds: vec![ItemKind::Track],
            limit: 100,
            ..ItemQuery::default()
        };
        let mut v: Vec<(String, Vec<String>)> = ItemRepo::query(store, &q)
            .unwrap()
            .items
            .into_iter()
            .map(|x| (x.title, x.files.into_iter().map(|f| f.name).collect()))
            .collect();
        v.sort();
        v
    };
    scanner.scan_library(lib.id).unwrap();
    let one = |n: &str| ("One".to_owned(), vec![n.to_owned()]);
    assert_eq!(tracks(&store), [one("01 One.flac"), one("09 Copy.flac")]);
    // The copy is retagged: both stay, each with its own file.
    probe.0.store(true, std::sync::atomic::Ordering::SeqCst);
    write(&media, "Band/Record/09 Copy.flac", b"same audio, new tags");
    scanner.scan_library(lib.id).unwrap();
    assert_eq!(
        tracks(&store),
        [
            one("01 One.flac"),
            ("One Again".to_owned(), vec!["09 Copy.flac".to_owned()])
        ]
    );
}
