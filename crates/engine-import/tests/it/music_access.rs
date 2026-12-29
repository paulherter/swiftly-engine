#![allow(clippy::unwrap_used, clippy::expect_used)]
//! MIGRATE-2: what a Plex or Emby user expects on the move: music playlists, pictures, age limits and library access.
use std::collections::HashMap;
use std::path::PathBuf;

use crate::common;
use common::fake_plex::{OWNER, from_db, start};
use common::plex_fixture::{Px, plex};
use common::{file, read_through, up};
use engine_db::Store;
use engine_domain::{
    FileKind, ItemKind, ItemRepo, LibraryKind, LibraryRepo, NewLibrary, ParentRef, PlaylistMedia,
    UserRepo,
};
use engine_import::{
    Options, PlexDbReader, PlexReader, PlexTv, SourceReader, SrcDb, SrcPlaylist, SrcTrack, SrcUser,
    run_source,
};
use serde_json::json;
use swiftly_proto::Id;

fn opts() -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: false,
    }
}

/// An engine with a movie library (`Filme`) and a music library with one album of two tracks.
fn music_world() -> Store {
    let store = Store::new();
    let mk = |name: &str, kind, root: &str| {
        LibraryRepo::create(
            &store,
            NewLibrary {
                name: name.into(),
                kind,
                roots: vec![PathBuf::from(root)],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap()
    };
    let _movies = mk("Filme", LibraryKind::Movies, "/data/Filme");
    let lib = mk("Musik", LibraryKind::Music, "/data/Musik");
    let track = |title: &str, name: &str| {
        let mut u = up(
            &lib,
            ItemKind::Track,
            title,
            None,
            &format!("track:{title}"),
            Some(ParentRef::InBatch(0)),
        );
        let mut f = file(&lib, "Band/Album", name, 9_000_000);
        f.kind = FileKind::Audio;
        u.files = vec![f];
        u
    };
    ItemRepo::upsert_batch(
        &store,
        vec![
            up(&lib, ItemKind::Album, "Album", None, "album:album", None),
            track("One", "01 One.mp3"),
            track("Two", "02 Two.mp3"),
        ],
    )
    .unwrap();
    store
}

fn user(name: &str, admin: bool) -> SrcUser {
    SrcUser {
        id: Id::from_bytes(
            blake3::hash(name.as_bytes()).as_bytes()[..16]
                .try_into()
                .unwrap(),
        ),
        name: name.into(),
        password: None,
        max_rating: None,
        rating_label: None,
        block_unrated: Vec::new(),
        unrated_by_list: false,
        remote_bitrate_limit: None,
        perms: HashMap::from([(0, admin), (16, true)]),
        folders: Vec::new(),
        blocked_folders: Vec::new(),
        has_avatar: false,
        avatar_path: None,
        rights: Default::default(),
    }
}

fn track(n: u8, title: &str, album: Option<&str>, path: Option<&str>) -> SrcTrack {
    SrcTrack {
        id: Id::from_bytes([n; 16]),
        title: title.into(),
        album: album.map(str::to_owned),
        path: path.map(str::to_owned),
    }
}

struct Fixed(SrcDb);
impl SourceReader for Fixed {
    fn name(&self) -> &'static str {
        "fixed"
    }
    fn read(&self) -> engine_domain::Result<SrcDb> {
        Ok(SrcDb {
            users: self.0.users.clone(),
            folders: self.0.folders.clone(),
            tracks: self.0.tracks.clone(),
            playlists: self.0.playlists.clone(),
            ..SrcDb::default()
        })
    }
}

fn playlists_of(store: &Store, name: &str) -> Vec<(String, PlaylistMedia, usize)> {
    let u = UserRepo::by_name(store, name).unwrap().unwrap();
    store
        .db()
        .read_blocking(|c| {
            Ok(engine_db::repo::playlist::of_user(c, u.id)?
                .into_iter()
                .map(|p| {
                    let n = engine_db::repo::playlist::entries(c, p.id).unwrap().len();
                    (p.name, p.media, n)
                })
                .collect())
        })
        .unwrap()
}

#[test]
fn an_audio_playlist_finds_its_tracks_by_path_then_by_title_and_album() {
    let store = music_world();
    let owner = user("Owner", true);
    let db = SrcDb {
        tracks: vec![
            track(1, "One", None, Some("/media/Musik/Band/Album/01 One.mp3")),
            track(2, "Two", Some("Album"), Some("/old/place/other.mp3")),
            track(
                3,
                "Lost",
                Some("Album"),
                Some("/media/Musik/Band/Album/99 Lost.mp3"),
            ),
        ],
        playlists: vec![SrcPlaylist {
            id: Id::from_bytes([50; 16]),
            name: "Road".into(),
            owner: Some(owner.id),
            members: vec![
                Id::from_bytes([2; 16]),
                Id::from_bytes([1; 16]),
                Id::from_bytes([3; 16]),
            ],
            audio: true,
        }],
        users: vec![owner],
        ..SrcDb::default()
    };
    let fixed = Fixed(db);
    let r = run_source(&store, &fixed, &opts(), None).unwrap();
    assert_eq!(r.playlists.created, 1);
    assert_eq!(r.playlists.members_added, 2);
    assert_eq!(r.playlists.members_unmatched, 1);
    assert_eq!(
        playlists_of(&store, "Owner"),
        [("Road".to_owned(), PlaylistMedia::Audio, 2)]
    );
    let again = run_source(&store, &fixed, &opts(), None).unwrap();
    assert_eq!(again.playlists.created, 0, "a second run changes nothing");
    assert_eq!(playlists_of(&store, "Owner").len(), 1);
}

#[test]
fn an_age_label_and_library_access_become_the_engine_policy() {
    let store = music_world();
    let film = Id::from_bytes([7; 16]);
    let other = Id::from_bytes([8; 16]);
    let mut kid = user("Kid", false);
    kid.rating_label = Some("PG".into());
    kid.perms.insert(16, false);
    kid.folders = vec![film];
    let mut lost = user("Lost", false);
    lost.perms.insert(16, false);
    lost.folders = vec![other];
    let db = SrcDb {
        users: vec![user("Owner", true), kid, lost],
        folders: HashMap::from([(film, "Filme".to_owned()), (other, "Gone".to_owned())]),
        ..SrcDb::default()
    };
    read_through(&store);
    let r = run_source(&store, &Fixed(db), &opts(), None).unwrap();
    assert_eq!(r.users.folder_limited, 2);
    assert_eq!(r.users.folder_limited_unresolved, 1);
    let p = UserRepo::by_name(&store, "Kid").unwrap().unwrap().policy;
    assert_eq!(p.parental_rating.as_deref(), Some("PG"));
    assert!(!p.enable_all_folders);
    assert_eq!(p.enabled_folders.len(), 1);
    let o = UserRepo::by_name(&store, "Owner").unwrap().unwrap().policy;
    assert!(o.enable_all_folders && o.parental_rating.is_none());
}

fn px_music(dir: &std::path::Path) -> Px {
    let px = plex(dir);
    px.item(
        21,
        Some(3),
        Some(20),
        9,
        "plex://album/a",
        "Album",
        None,
        None,
        0,
    );
    px.item(
        22,
        Some(3),
        Some(21),
        10,
        "plex://track/1",
        "One",
        None,
        Some(1),
        0,
    );
    px.file(22, 220, "/media/Musik/Band/Album/01 One.mp3");
    px.item(
        23,
        Some(3),
        Some(21),
        10,
        "plex://track/2",
        "Two",
        None,
        Some(2),
        0,
    );
    px.file(23, 221, "/media/Musik/Band/Album/02 Two.mp3");
    px.playlist(31, "Songs", &[23, 22]);
    px
}

#[test]
fn the_plex_database_copy_brings_audio_playlists_and_says_what_it_cannot() {
    let dir = tempfile::tempdir().unwrap();
    let px = px_music(dir.path());
    let db = PlexDbReader::new(&px.path).read().unwrap();
    let songs = db.playlists.iter().find(|p| p.name == "Songs").unwrap();
    assert!(songs.audio);
    assert_eq!(songs.members.len(), 2);
    assert_eq!(db.tracks.len(), 2);
    assert_eq!(db.tracks[0].album.as_deref(), Some("Album"));
    assert!(
        !db.playlists
            .iter()
            .find(|p| p.name == "Evening")
            .unwrap()
            .audio
    );
    assert!(
        db.notes.iter().any(|n| n.contains("plex.tv")),
        "{:?}",
        db.notes
    );

    let store = music_world();
    let r = run_source(&store, &PlexDbReader::new(&px.path), &opts(), None).unwrap();
    assert_eq!(
        r.playlists.members_unmatched, 2,
        "Evening is video: its titles are not in this world"
    );
    let lists = playlists_of(&store, "Owner");
    assert!(
        lists.contains(&("Songs".to_owned(), PlaylistMedia::Audio, 2)),
        "{lists:?}"
    );
}

fn track_row(key: &str, title: &str, file: &str) -> serde_json::Value {
    json!({"ratingKey": key, "type": "track", "title": title, "parentTitle": "Album",
        "Media": [{"Part": [{"file": file}]}]})
}

#[test]
fn the_plex_server_gives_avatars_age_limits_library_access_and_audio_playlists() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let tokens = [(1, OWNER), (2, "tok-anna"), (3, "tok-ben")];
    let mut f = from_db(&px.c, 50, &tokens);
    f.accounts = vec![
        json!({"id": 1, "name": "Owner", "thumb": "https://plex.tv/users/o/avatar"}),
        json!({"id": 2, "name": "Anna"}),
        json!({"id": 3, "name": "Ben"}),
    ];
    f.home = vec![
        ("u-anna".into(), "Anna".into(), None, "tok-anna".into()),
        ("u-ben".into(), "Ben".into(), None, "tok-ben".into()),
    ];
    f.home_extra.insert(
        "u-anna".into(),
        json!({"thumb": "https://plex.tv/users/a/avatar", "restricted": true, "restrictionProfile": "older_kid"}),
    );
    f.home_extra.insert(
        "u-ben".into(),
        json!({"filterMovies": "contentRating=G%2CPG%2CPG-13", "filterTelevision": "contentRating=TV-Y%2CTV-PG"}),
    );
    // Anna sees Movies and Shows only; Ben sees everything.
    f.visible
        .insert("tok-anna".into(), vec!["1".into(), "2".into()]);
    f.audio_playlists = vec![(
        "800".into(),
        "Songs".into(),
        vec![track_row("22", "One", "/media/Musik/Band/Album/01 One.mp3")],
    )];
    let srv = start(f);
    let r = PlexReader::new(&srv.url, OWNER).with_plex_tv(PlexTv::new().at(&srv.url));
    let db = r.read().unwrap();
    let by = |n: &str| db.users.iter().find(|u| u.name == n).unwrap();
    assert_eq!(
        by("Owner").avatar_path.as_deref(),
        Some("https://plex.tv/users/o/avatar")
    );
    assert_eq!(
        by("Anna").avatar_path.as_deref(),
        Some("https://plex.tv/users/a/avatar")
    );
    assert_eq!(by("Anna").rating_label.as_deref(), Some("PG"));
    assert_eq!(by("Anna").perms.get(&16), Some(&false));
    assert_eq!(by("Anna").folders.len(), 2);
    // The stricter list is TV (TV-PG, age 8) and wins over movies (PG-13, age 13).
    assert_eq!(by("Ben").rating_label.as_deref(), Some("TV-PG"));
    assert_eq!(by("Ben").perms.get(&16), Some(&true));
    assert!(by("Owner").rating_label.is_none());
    let songs = db.playlists.iter().find(|p| p.name == "Songs").unwrap();
    assert!(songs.audio && songs.owner == Some(by("Owner").id));
    assert_eq!(db.tracks.len(), 1);
}
