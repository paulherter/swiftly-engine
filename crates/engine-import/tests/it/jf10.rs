#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Jellyfin 10.10.7 database pair (`jellyfin.db` + `library.db`), dumped from a real container
//! (`tests/fixtures/jellyfin-10.10.*.sql`, lab test users, scrubbed of tokens and real hashes): the reader
//! finds users, libraries, collections, playlists and watch state; a second run changes nothing; a pair
//! that is incomplete or was copied while Jellyfin ran gives a sentence a person can act on.
use std::path::{Path, PathBuf};

use crate::common::*;
use engine_db::Store;
use engine_domain::{ItemKind, ItemRepo, Library, LibraryKind, LibraryRepo, NewLibrary};
use engine_import::{
    DetectOptions, JellyfinReader, Options, SourceReader, SrcDb, SrcKind, detect, probe_jellyfin,
    run,
};
use rusqlite::Connection;

fn load(dir: &Path, name: &str, sql: &str) -> PathBuf {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(sql),
    )
    .unwrap();
    let path = dir.join(name);
    Connection::open(&path)
        .unwrap()
        .execute_batch(&text)
        .unwrap();
    path
}

/// The pair, side by side in `dir`; returns the path of `jellyfin.db`.
fn pair(dir: &Path) -> PathBuf {
    load(dir, "library.db", "jellyfin-10.10.library.sql");
    load(dir, "jellyfin.db", "jellyfin-10.10.jellyfin.sql")
}

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

fn read(path: &Path) -> SrcDb {
    JellyfinReader::new(path).read().unwrap()
}

fn user<'a>(db: &'a SrcDb, name: &str) -> &'a engine_import::SrcUser {
    db.users.iter().find(|u| u.name == name).unwrap()
}

#[test]
fn the_reader_finds_users_libraries_and_items_of_a_real_10_10_pair() {
    let dir = tempfile::tempdir().unwrap();
    let db = read(&pair(dir.path()));
    let names: Vec<&str> = db.users.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, ["lab-admin", "lab-anna", "lab-ben", "lab-kid"]);
    assert!(
        user(&db, "lab-admin").perms[&0],
        "lab-admin is an administrator"
    );
    assert!(!user(&db, "lab-anna").perms[&0]);
    assert!(user(&db, "lab-admin").password.is_some());
    assert!(user(&db, "lab-kid").password.is_none());
    // MaxParentalAgeRating is the age limit of 10.10 (MaxParentalRatingScore since 10.11).
    assert_eq!(user(&db, "lab-kid").max_rating, Some(6));
    assert_eq!(user(&db, "lab-anna").max_rating, None);
    // The kid may see one library only (Preferences kind 5, dashed lower-case ids in 10.10).
    let kid = user(&db, "lab-kid");
    assert_eq!(kid.folders.len(), 1);
    assert_eq!(db.folders[&kid.folders[0]], "Movies");
    assert!(db.folders.values().any(|n| n == "Shows"));
    assert_eq!(db.folders.len(), 4);
    assert!(
        db.physical_folders.values().any(|f| *f == kid.folders[0]),
        "the collection folder lists its media folder"
    );

    let count = |k: SrcKind| db.items.iter().filter(|i| i.kind == k).count();
    assert_eq!(count(SrcKind::Movie), 17);
    assert_eq!(count(SrcKind::Series), 2);
    assert_eq!(count(SrcKind::Season), 2);
    assert_eq!(count(SrcKind::Episode), 4);
    let bunny = db
        .items
        .iter()
        .find(|i| i.name == "Big Buck Bunny")
        .unwrap();
    assert_eq!(bunny.year, Some(2008));
    assert!(bunny.path.as_deref().unwrap().starts_with("/media/Movies/"));
    assert_eq!(
        bunny.providers.len(),
        2,
        "Tmdb and Imdb from `Tmdb=…|Imdb=…`"
    );
    assert!(bunny.created_ms.is_some());
    // The two ends of an episode chain: ids come from blobs (parent) and from text (series).
    let ep = db
        .items
        .iter()
        .find(|i| i.name == "Lab Show - S01E02")
        .unwrap();
    let series = db
        .items
        .iter()
        .find(|i| i.name == "Lab Show (2020)")
        .unwrap();
    assert_eq!(ep.series_id, Some(series.id));
    assert_eq!((ep.parent_index, ep.index), (Some(1), Some(2)));
    let season = db
        .items
        .iter()
        .find(|i| i.kind == SrcKind::Season && i.series_id == Some(series.id))
        .unwrap();
    assert_eq!(
        ep.parent_id,
        Some(season.id),
        "ParentId is a BLOB in .NET GUID order"
    );
    assert!(ep.top_parent.is_some());
    assert!(db.skipped_types.contains_key("Audio"));
}

#[test]
fn watch_state_is_found_under_every_key_and_folded() {
    let dir = tempfile::tempdir().unwrap();
    let db = read(&pair(dir.path()));
    let of = |who: &str| {
        let id = user(&db, who).id;
        db.data.iter().filter(|d| d.user == id).collect::<Vec<_>>()
    };
    let anna = of("lab-anna");
    assert_eq!(anna.len(), 3);
    assert!(anna.iter().all(|d| d.played && d.play_count >= 1));
    assert_eq!(anna.iter().filter(|d| d.favourite).count(), 2);
    let ben = of("lab-ben");
    assert_eq!(ben.len(), 3);
    assert_eq!(ben.iter().filter(|d| d.played).count(), 2);
    // lab-ben stopped one film at 10 s (100000000 ticks).
    let resume: Vec<_> = ben.iter().filter(|d| d.position_ms > 0).collect();
    assert_eq!(resume.len(), 1);
    assert_eq!(resume[0].position_ms, 10_000);
    assert!(of("lab-kid").is_empty());
    // Big Buck Bunny has three keys (10378, tt1254207, its GUID): one folded state, not three.
    let bunny = db
        .items
        .iter()
        .find(|i| i.name == "Big Buck Bunny")
        .unwrap();
    let id = user(&db, "lab-anna").id;
    assert_eq!(
        db.data
            .iter()
            .filter(|d| d.item == bunny.id && d.user == id)
            .count(),
        1
    );
}

#[test]
fn collections_and_playlists_come_out_of_the_data_json() {
    let dir = tempfile::tempdir().unwrap();
    let db = read(&pair(dir.path()));
    assert_eq!(db.collections.len(), 1);
    let col = &db.collections[0];
    assert_eq!(col.name, "Lab Collection");
    let names: Vec<&str> = col
        .members
        .iter()
        .map(|m| db.items.iter().find(|i| i.id == *m).unwrap().name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Lab Collection Film 1 (2021)",
            "Lab Collection Film 2 (2022)"
        ]
    );

    assert_eq!(db.playlists.len(), 3);
    let by = |n: &str| db.playlists.iter().find(|p| p.name == n).unwrap();
    let anna = user(&db, "lab-anna").id;
    let video = by("Lab Playlist");
    assert_eq!(video.owner, Some(anna));
    assert!(!video.audio);
    assert_eq!(video.members.len(), 3);
    assert_eq!(
        db.items
            .iter()
            .find(|i| i.id == video.members[0])
            .unwrap()
            .name,
        "Big Buck Bunny",
        "the members keep the playlist's order"
    );
    assert_eq!(by("Ben Films").owner, Some(user(&db, "lab-ben").id));
    assert_eq!(by("Ben Films").members.len(), 2);
    let mix = by("Lab Mix");
    assert!(mix.audio, "PlaylistMediaType Audio");
    assert_eq!(mix.members.len(), 3);
    assert_eq!(
        db.tracks.len(),
        3,
        "only the tracks an audio playlist names"
    );
    let first = db.tracks.iter().find(|t| t.id == mix.members[0]).unwrap();
    assert_eq!(first.title, "Lab Track 1");
    assert_eq!(first.album.as_deref(), Some("Lab Album One"));
    assert!(
        first
            .path
            .as_deref()
            .unwrap()
            .ends_with("01 - Lab Track 1.flac")
    );
}

/// An engine that holds every movie of the dump (by file path) and nothing else.
fn engine(db: &SrcDb) -> (Store, Library) {
    let store = Store::new();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Media".into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from("/data")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mut batch = Vec::new();
    for (n, m) in db
        .items
        .iter()
        .filter(|i| i.kind == SrcKind::Movie)
        .enumerate()
    {
        let path = m.path.as_deref().unwrap().strip_prefix("/media/").unwrap();
        let (dir, name) = path.rsplit_once('/').unwrap();
        let mut it = up(
            &lib,
            ItemKind::Movie,
            &m.name,
            m.year,
            &format!("fp:{n}"),
            None,
        );
        it.files = vec![file(&lib, dir, name, 9_000_000)];
        batch.push(it);
    }
    ItemRepo::upsert_batch(&store, batch).unwrap();
    (store, lib)
}

#[test]
fn the_import_brings_state_collections_and_video_playlists_and_a_second_run_is_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    let (store, _lib) = engine(&read(&path));
    let json = |r| serde_json::to_value(r).unwrap();
    let dry = json(run(&store, &path, &opts(true)).unwrap());
    let first = json(run(&store, &path, &opts(false)).unwrap());
    let second = run(&store, &path, &opts(false)).unwrap();
    assert!(
        second.is_noop(),
        "a second run changes something: {second:?}"
    );
    assert_eq!(dry["users"]["created"], 4);
    assert_eq!(first["users"]["created"], 4);
    assert_eq!(first["items"]["movie"]["unmatched"], 0);
    assert_eq!(first["data"]["created"], 6, "{first}");
    assert_eq!(first["collections"]["created"], 1);
    assert_eq!(first["collections"]["members_added"], 2);
    // Two video playlists arrive; the music one has no tracks in this engine and says so.
    assert_eq!(first["playlists"]["in_source"], 3);
    assert_eq!(first["playlists"]["created"], 2);
    assert_eq!(first["playlists"]["members_added"], 5);
    assert_eq!(first["playlists"]["skipped_empty"], 1);
    assert_eq!(first["playlists"]["members_unmatched"], 3);
    assert_eq!(second.playlists.created, 0);
    assert_eq!(second.data.created + second.data.updated, 0);
}

#[test]
fn the_wizard_counts_the_pair() {
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    assert_eq!(probe_jellyfin(&path).unwrap(), (4, 23));
}

#[test]
fn a_folder_with_the_pair_is_one_jellyfin_and_not_an_emby() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("jellyfin/data");
    std::fs::create_dir_all(&data).unwrap();
    pair(&data);
    let found = detect(&DetectOptions {
        folders: vec![dir.path().to_path_buf()],
        hosts: vec![],
        ports: vec![],
        ..Default::default()
    });
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].source, "jellyfin");
    assert_eq!(found[0].mode, "file");
    assert_eq!((found[0].users, found[0].titles), (Some(4), Some(23)));
    assert!(found[0].location.ends_with("jellyfin.db"));
}

fn failure(path: &Path) -> String {
    let e = JellyfinReader::new(path)
        .read()
        .expect_err("this copy must be refused");
    let text = e.to_string();
    assert!(!text.is_empty());
    text
}

#[test]
fn an_incomplete_or_live_copy_gives_an_actionable_error() {
    // jellyfin.db alone: the titles are in library.db.
    let dir = tempfile::tempdir().unwrap();
    let path = load(dir.path(), "jellyfin.db", "jellyfin-10.10.jellyfin.sql");
    let t = failure(&path);
    assert!(t.contains("library.db") && t.contains("10.10"), "{t}");
    assert!(probe_jellyfin(&path).is_err());
    // A copy taken while Jellyfin ran: the -wal file still holds data the copy would miss.
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    std::fs::write(dir.path().join("library.db-wal"), b"not empty").unwrap();
    let t = failure(&path);
    assert!(t.contains("-wal") && t.contains("library.db"), "{t}");
    // library.db of another layout (Emby's has no `UserDatas` with these columns).
    let dir = tempfile::tempdir().unwrap();
    let path = load(dir.path(), "jellyfin.db", "jellyfin-10.10.jellyfin.sql");
    Connection::open(dir.path().join("library.db"))
        .unwrap()
        .execute_batch("CREATE TABLE TypedBaseItems (guid BLOB, type TEXT);")
        .unwrap();
    let t = failure(&path);
    assert!(
        t.contains("TypedBaseItems") && t.contains("not known"),
        "{t}"
    );
}

#[test]
fn the_source_pair_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    let before = (
        std::fs::read(&path).unwrap(),
        std::fs::read(dir.path().join("library.db")).unwrap(),
    );
    let (store, _lib) = engine(&read(&path));
    let report = run(&store, &path, &opts(false)).unwrap();
    assert_eq!(before.0, std::fs::read(&path).unwrap());
    assert_eq!(
        before.1,
        std::fs::read(dir.path().join("library.db")).unwrap()
    );
    let text = serde_json::to_string(&report).unwrap();
    assert!(!text.contains("PBKDF2"), "a password hash is in the report");
    assert!(!dir.path().join("library.db-wal").exists());
}

#[test]
fn favourite_and_played_music_of_a_10_10_pair_is_read_by_its_user_data_key() {
    use engine_import::MusicKind;
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    // 10.10 keys music rows by `UserDataKey`: `Artist-<name>` for an artist, `<artist>-<album>-<disc+track><title>` for a track.
    let lib = rusqlite::Connection::open(dir.path().join("library.db")).unwrap();
    for (key, played, fav) in [
        ("Artist-Lab Artist B", 0, 1),
        ("Lab Artist B-Lab Album Two-0001Lab Track 4", 1, 0),
    ] {
        lib.execute(
            "INSERT INTO UserDatas(key, userId, rating, played, playCount, isFavorite, playbackPositionTicks, lastPlayedDate) VALUES (?1, 2, NULL, ?2, ?2, ?3, 0, NULL)",
            rusqlite::params![key, played, fav],
        )
        .unwrap();
    }
    drop(lib);
    let db = read(&path);
    let mut got: Vec<(MusicKind, String, Option<String>)> = db
        .music
        .iter()
        .map(|m| (m.kind, m.name.clone(), m.album.clone()))
        .collect();
    got.sort_by_key(|(_, n, _)| n.clone());
    assert_eq!(
        got,
        [
            (MusicKind::Artist, "Lab Artist B".to_owned(), None),
            (
                MusicKind::Track,
                "Lab Track 4".to_owned(),
                Some("Lab Album Two".to_owned())
            ),
        ]
    );
    assert_eq!(db.music_data.len(), 2);
    assert!(db.music_data.iter().any(|d| d.favourite));
    assert!(db.music_data.iter().any(|d| d.played));
}

/// Up to 10.10 a rating the server could not read is stored as 0, next to the 0 of "FSK 0" that 10.9
/// and later write. Only the text tells them apart.
#[test]
fn a_zero_beside_an_unreadable_rating_is_no_rating() {
    let dir = tempfile::tempdir().unwrap();
    let path = pair(dir.path());
    let c = Connection::open(dir.path().join("library.db")).unwrap();
    let set = "UPDATE TypedBaseItems SET OfficialRating = ?2, InheritedParentalRatingValue = ?3 WHERE Name = ?1";
    let titles = [
        ("Big Buck Bunny", "NR", 0),
        ("Lab Show (2020)", "FSK 0", 0),
        ("R9 11 MKV WMV2 DTS (2020)", "Quatsch", 0),
        ("R9 10 AVI MPEG4 MP3 (2020)", "FSK 16", 16),
    ];
    for (name, text, score) in titles {
        let n = c
            .execute(set, rusqlite::params![name, text, score])
            .unwrap();
        assert!(n > 0, "{name}");
    }
    drop(c);
    let db = read(&path);
    for (name, _, score) in titles {
        let item = db.items.iter().find(|i| i.name == name).unwrap();
        let want =
            (!["Big Buck Bunny", "R9 11 MKV WMV2 DTS (2020)"].contains(&name)).then_some(score);
        assert_eq!(db.marks[&item.id].score, want, "{name}");
    }
}
