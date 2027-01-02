#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Music state of a person (favourite artist, album and track, a played and half-played track) and music playlists come
//! over from a Jellyfin database copy and from a running Jellyfin (API), and a second run changes nothing.
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common::fake_server::{Data, Fake, Mode, start};
use crate::common::{Jf, file, guid, up};
use engine_db::Store;
use engine_domain::{
    FileKind, ItemKind, ItemRepo, LibraryKind, LibraryRepo, NewLibrary, ParentRef, PlaylistMedia,
    UserRepo,
};
use engine_import::{Flavor, HttpReader, Options, Report, run, run_source};
use serde_json::{Value, json};

const ARTIST: &str = "MediaBrowser.Controller.Entities.Audio.MusicArtist";
const ALBUM: &str = "MediaBrowser.Controller.Entities.Audio.MusicAlbum";
const AUDIO: &str = "MediaBrowser.Controller.Entities.Audio.Audio";

fn opts() -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: false,
    }
}

/// An engine with one music library: artist Band, its album Record (parent: the artist) and the tracks One and Two.
fn engine() -> Store {
    let store = Store::new();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Musik".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/data/Musik")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let track = |title: &str, key: &str, name: &str| {
        let mut u = up(
            &lib,
            ItemKind::Track,
            title,
            None,
            key,
            Some(ParentRef::InBatch(1)),
        );
        let mut f = file(&lib, "Band/Record", name, 9_000_000);
        f.kind = FileKind::Audio;
        u.files = vec![f];
        u
    };
    ItemRepo::upsert_batch(
        &store,
        vec![
            up(
                &lib,
                ItemKind::Artist,
                "Band",
                None,
                "name:artist:band",
                None,
            ),
            up(
                &lib,
                ItemKind::Album,
                "Record",
                None,
                "name:album:band:record",
                Some(ParentRef::InBatch(0)),
            ),
            track("One", "name:track:band:record:1", "01 One.mp3"),
            track("Two", "name:track:band:record:2", "02 Two.mp3"),
        ],
    )
    .unwrap();
    store
}

/// Jellyfin 10.11 rows: the same music, anna's state on it, and one track the engine does not have.
fn jellyfin(dir: &std::path::Path) -> Jf {
    let jf = Jf::create(dir);
    jf.c.execute_batch("ALTER TABLE BaseItems ADD COLUMN Album TEXT NULL; ALTER TABLE BaseItems ADD COLUMN AlbumArtists TEXT NULL;")
        .unwrap();
    jf.user(1, "anna", None, true, None);
    jf.item(10, ARTIST, "Band", None, Some("/media/Musik/Band"), None);
    jf.item(
        11,
        ALBUM,
        "Record",
        None,
        Some("/media/Musik/Band/Record"),
        None,
    );
    jf.item(
        12,
        AUDIO,
        "One",
        None,
        Some("/media/Musik/Band/Record/01 One.mp3"),
        None,
    );
    jf.item(
        13,
        AUDIO,
        "Two",
        None,
        Some("/media/Musik/Band/Record/02 Two.mp3"),
        None,
    );
    jf.item(
        14,
        AUDIO,
        "Ghost",
        None,
        Some("/media/Musik/Gone/Ghost.mp3"),
        None,
    );
    jf.c.execute_batch(
        "UPDATE BaseItems SET AlbumArtists = 'Band' WHERE Name = 'Record'; UPDATE BaseItems SET Album = 'Record' WHERE Type LIKE '%Audio.Audio';",
    )
    .unwrap();
    // The marks of the artist and the album only sum up the tracks: they stay behind.
    // anna: favourite artist, album and track One; Two played once and left at 30 s; the missing Ghost is a favourite too.
    jf.data(1, 10, "k10", true, 1, 0, true, None);
    jf.data(1, 11, "k11", true, 4, 0, true, None);
    jf.data(1, 12, "k12", false, 0, 0, true, None);
    jf.data(
        1,
        13,
        "k13",
        true,
        1,
        300_000_000,
        false,
        Some("2026-01-02 03:04:05"),
    );
    jf.data(1, 14, "k14", false, 0, 0, true, None);
    jf
}

/// anna's rows by the engine item's `content_key`: (played, play count, position ms, favourite).
fn state_of(store: &Store, user: &str) -> HashMap<String, (bool, u32, i64, bool)> {
    let u = UserRepo::by_name(store, user).unwrap().unwrap().id;
    store
        .db()
        .read_blocking(|c| {
            Ok(engine_db::repo::userdata::list_for_user(c, u)?
                .into_iter()
                .map(|d| {
                    (
                        d.content_key,
                        (d.played, d.play_count, d.position_ms, d.is_favorite),
                    )
                })
                .collect())
        })
        .unwrap()
}

fn expected() -> HashMap<String, (bool, u32, i64, bool)> {
    HashMap::from([
        ("name:artist:band".into(), (false, 0, 0, true)),
        ("name:album:band:record".into(), (false, 0, 0, true)),
        ("name:track:band:record:1".into(), (false, 0, 0, true)),
        ("name:track:band:record:2".into(), (true, 1, 30_000, false)),
    ])
}

#[test]
fn a_jellyfin_database_carries_favourite_music_and_played_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let store = engine();
    let first = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(state_of(&store, "anna"), expected());
    // The Ghost track has no engine item: counted as dropped, nothing invented for it.
    assert_eq!(first.data.dropped, 1);
    assert_eq!(first.data.created, 4);
    // A second run over the same file changes nothing.
    let second: Report = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!((second.data.created, second.data.updated), (0, 0));
    assert_eq!(state_of(&store, "anna"), expected());
}

#[test]
fn state_of_a_title_jellyfin_no_longer_has_is_counted_as_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Jellyfin keeps watch state of deleted titles on an item of a type the engine does not take.
    jf.item(
        15,
        "MediaBrowser.Controller.Entities.PlaceholderItem",
        "Gone",
        None,
        None,
        None,
    );
    jf.data(1, 15, "k15", true, 1, 0, false, None);
    let store = engine();
    let r = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(
        r.data.skipped, 1,
        "the placeholder row shows up in the report"
    );
    assert_eq!(
        r.data.dropped, 1,
        "the missing Ghost track is still the one drop"
    );
    assert_eq!(state_of(&store, "anna"), expected());
}

/// The favourite artists the report names as not found.
fn lost_artists(r: &Report) -> Vec<&str> {
    let of = r.unmatched.iter().filter(|u| u.kind == "artist");
    of.map(|u| u.name.as_str()).collect()
}

/// An artist who is only a guest on songs has no entry in the engine: the report names them once, whoever
/// had them as a favourite.
#[test]
fn favourite_artists_without_an_entry_are_named_once() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    jf.user(2, "ben", None, false, None);
    jf.item(16, ARTIST, "Guest", None, None, None);
    jf.item(17, ARTIST, "guest ", None, None, None);
    jf.item(18, ARTIST, "Only heard", None, None, None);
    jf.data(1, 16, "k16", false, 0, 0, true, None);
    jf.data(2, 16, "k16", false, 0, 0, true, None);
    jf.data(2, 17, "k17", false, 0, 0, true, None);
    jf.data(2, 18, "k18", false, 1, 0, false, None);
    let store = engine();
    let first = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(lost_artists(&first), ["Guest"]);
    assert_eq!(first.unmatched_total as usize, first.unmatched.len());
    assert_eq!(state_of(&store, "anna"), expected());
    let second = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(lost_artists(&second), ["Guest"]);
    assert!(second.is_noop());
}

#[test]
fn a_dry_run_of_the_music_state_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let store = engine();
    let mut o = opts();
    o.dry_run = true;
    let r = run(&store, &jf.path, &o).unwrap();
    assert_eq!(r.data.created, 4);
    assert!(UserRepo::by_name(&store, "anna").unwrap().is_none());
}

/// The same music as a running Jellyfin 10.11 shows it (camelCase keys, `Artists` as its own list).
fn fake_data() -> Data {
    let hex = |n: u32| guid(n).replace('-', "").to_lowercase();
    let ud = |fav: bool, played: bool, ticks: i64| json!({"PlaybackPositionTicks":ticks,"PlayCount":i64::from(played),"IsFavorite":fav,"Played":played});
    let anna = hex(1);
    let item = |n: u32, ty: &str, name: &str, path: Option<&str>, extra: Value, state: Value| {
        let mut v = json!({"Id": hex(n), "Type": ty, "Name": name, "_ud": {anna.clone(): state}});
        if let Some(p) = path {
            v["Path"] = json!(p);
        }
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    let mut d = Data::default();
    d.users.push(json!({"Id": anna, "Name": "anna", "HasPassword": false, "Policy": {"IsAdministrator": true, "EnableAllFolders": true}}));
    d.folders.push(json!({"Id": hex(99), "Name": "Musik"}));
    d.items = vec![
        item(
            10,
            "MusicArtist",
            "Band",
            None,
            json!({}),
            ud(true, false, 0),
        ),
        item(
            11,
            "MusicAlbum",
            "Record",
            None,
            json!({"AlbumArtist": "Band"}),
            ud(true, true, 0),
        ),
        item(
            12,
            "Audio",
            "One",
            Some("/media/Musik/Band/Record/01 One.mp3"),
            json!({"Album": "Record"}),
            ud(true, false, 0),
        ),
        item(
            13,
            "Audio",
            "Two",
            Some("/media/Musik/Band/Record/02 Two.mp3"),
            json!({"Album": "Record"}),
            ud(false, true, 300_000_000),
        ),
        item(
            14,
            "Audio",
            "Ghost",
            Some("/media/Musik/Gone/Ghost.mp3"),
            json!({"Album": "Record"}),
            ud(true, false, 0),
        ),
    ];
    d
}

#[test]
fn a_running_jellyfin_carries_favourite_music_and_played_tracks() {
    let srv = start(Fake {
        data: fake_data(),
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: "tok",
        cap: 500,
        hits: Default::default(),
    });
    let store = engine();
    let reader = HttpReader::new(Flavor::Jellyfin, srv.url.clone(), "tok");
    let first = run_source(&store, &reader, &opts(), None).unwrap();
    assert_eq!(state_of(&store, "anna"), expected());
    assert_eq!(first.data.dropped, 1);
    // The one thing to tell: the old server has to run until she has signed in.
    assert_eq!(first.notes.len(), 1, "{:?}", first.notes);
    assert!(first.notes[0].starts_with("anna: the old password works here once"));
    let second = run_source(&store, &reader, &opts(), None).unwrap();
    assert_eq!((second.data.created, second.data.updated), (0, 0));
}

#[test]
fn a_running_jellyfin_names_favourite_artists_without_an_entry() {
    let mut data = fake_data();
    let mut guest = data.items[0].clone();
    guest["Id"] = json!(guid(16).replace('-', "").to_lowercase());
    guest["Name"] = json!("Guest");
    data.items.push(guest);
    let srv = start(Fake {
        data,
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: "tok",
        cap: 500,
        hits: Default::default(),
    });
    let store = engine();
    let reader = HttpReader::new(Flavor::Jellyfin, srv.url.clone(), "tok");
    let r = run_source(&store, &reader, &opts(), None).unwrap();
    assert_eq!(lost_artists(&r), ["Guest"]);
    assert_eq!(state_of(&store, "anna"), expected());
}

#[test]
fn a_jellyfin_database_carries_a_music_playlist_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Jellyfin 10.11 writes a music playlist like a video one, with `PlaylistMediaType` Audio: Two first, then One.
    jf.playlist(20, "Evening mix", 1, &[], &[13, 12]);
    jf.c.execute(
        "UPDATE BaseItems SET Data = replace(Data, '\"Video\"', '\"Audio\"') WHERE Id = ?1",
        [guid(20)],
    )
    .unwrap();
    let store = engine();
    let r = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(
        (
            r.playlists.in_source,
            r.playlists.created,
            r.playlists.members_added
        ),
        (1, 1, 2)
    );
    let u = UserRepo::by_name(&store, "anna").unwrap().unwrap();
    let lists = store
        .db()
        .read_blocking(|c| {
            Ok(engine_db::repo::playlist::of_user(c, u.id)?
                .into_iter()
                .map(|p| {
                    let items: Vec<_> = engine_db::repo::playlist::entries(c, p.id)
                        .unwrap()
                        .into_iter()
                        .filter_map(|e| e.item)
                        .collect();
                    (p.name, p.media, items)
                })
                .collect::<Vec<_>>())
        })
        .unwrap();
    let got: Vec<(String, PlaylistMedia, Vec<String>)> = lists
        .into_iter()
        .map(|(n, m, items)| {
            let keys = items
                .into_iter()
                .map(|i| ItemRepo::by_id(&store, i).unwrap().unwrap().content_key)
                .collect();
            (n, m, keys)
        })
        .collect();
    assert_eq!(
        got,
        [(
            "Evening mix".to_owned(),
            PlaylistMedia::Audio,
            vec![
                "name:track:band:record:2".to_owned(),
                "name:track:band:record:1".to_owned()
            ]
        )]
    );
    // A second run adds nothing.
    let again = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!((again.playlists.created, again.playlists.existing), (0, 1));
}
