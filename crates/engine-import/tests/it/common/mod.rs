//! A small Jellyfin-schema database and an engine with a few items, for the import tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

pub mod fake_plex;
pub mod fake_server;
pub mod plex_fixture;

use std::path::{Path, PathBuf};

use engine_db::Store;
use engine_domain::{
    Confidence, DirRef, FileKind, Id, ItemKind, ItemRepo, ItemUpsert, Library, LibraryKind,
    LibraryRepo, NewLibrary, Numbers, ParentRef, Provider,
};
use rusqlite::{Connection, params};

pub const SCHEMA: &str = r#"
CREATE TABLE Users (Id TEXT NOT NULL PRIMARY KEY, Username TEXT NOT NULL, Password TEXT NULL, MaxParentalRatingScore INTEGER NULL, InternalId INTEGER NOT NULL, RemoteClientBitrateLimit INTEGER NULL);
CREATE TABLE Permissions (Id INTEGER PRIMARY KEY AUTOINCREMENT, Kind INTEGER NOT NULL, RowVersion INTEGER NOT NULL DEFAULT 0, UserId TEXT NOT NULL, Value INTEGER NOT NULL);
CREATE TABLE Preferences (Id INTEGER PRIMARY KEY AUTOINCREMENT, Kind INTEGER NOT NULL, RowVersion INTEGER NOT NULL DEFAULT 0, UserId TEXT NOT NULL, Value TEXT NOT NULL);
CREATE TABLE ImageInfos (Id INTEGER PRIMARY KEY AUTOINCREMENT, LastModified TEXT NOT NULL, Path TEXT NOT NULL, UserId TEXT NULL);
CREATE TABLE BaseItems (Id TEXT NOT NULL PRIMARY KEY, Type TEXT NOT NULL, Name TEXT NULL, ProductionYear INTEGER NULL, Path TEXT NULL,
  DateCreated TEXT NULL, IndexNumber INTEGER NULL, ParentIndexNumber INTEGER NULL, SeriesId TEXT NULL, ParentId TEXT NULL,
  IsVirtualItem INTEGER NOT NULL DEFAULT 0, ExtraType INTEGER NULL, OwnerId TEXT NULL, TopParentId TEXT NULL, Data TEXT NULL);
CREATE TABLE BaseItemProviders (ItemId TEXT NOT NULL, ProviderId TEXT NOT NULL, ProviderValue TEXT NOT NULL, PRIMARY KEY (ItemId, ProviderId));
CREATE TABLE UserData (ItemId TEXT NOT NULL, UserId TEXT NOT NULL, CustomDataKey TEXT NOT NULL, Played INTEGER NOT NULL, PlayCount INTEGER NOT NULL,
  PlaybackPositionTicks INTEGER NOT NULL, IsFavorite INTEGER NOT NULL, LastPlayedDate TEXT NULL, Rating REAL NULL, PRIMARY KEY (ItemId, UserId, CustomDataKey));
"#;

pub const MOVIE: &str = "MediaBrowser.Controller.Entities.Movies.Movie";
pub const SERIES: &str = "MediaBrowser.Controller.Entities.TV.Series";
pub const SEASON: &str = "MediaBrowser.Controller.Entities.TV.Season";
pub const EPISODE: &str = "MediaBrowser.Controller.Entities.TV.Episode";
pub const PLAYLIST: &str = "MediaBrowser.Controller.Playlists.Playlist";
pub const FOLDER: &str = "MediaBrowser.Controller.Entities.CollectionFolder";

/// PBKDF2-SHA512, 210000 iterations, password `Jellyfin-Pa55 wörd`; made with Python's hashlib, not with our code.
pub const HASH_VECTOR: &str = "$PBKDF2-SHA512$iterations=210000$A1B2C3D4E5F60718293A4B5C6D7E8F90$679ADD1F8480AD11DACE5FF35B558042AE6F8CE941AD373B6344C2A3E8A241175FB2588B795CE81E4E0EEA79091F3219B17170A4AAD68999778A6523FF934C78";
pub const HASH_PASSWORD: &str = "Jellyfin-Pa55 wörd";

pub fn guid(n: u32) -> String {
    format!("{n:08X}-0000-4000-8000-000000000000")
}

pub struct Jf {
    pub c: Connection,
    pub path: PathBuf,
}

impl Jf {
    pub fn create(dir: &Path) -> Jf {
        let path = dir.join("jellyfin.db");
        let c = Connection::open(&path).unwrap();
        c.execute_batch(SCHEMA).unwrap();
        Jf { c, path }
    }

    pub fn user(
        &self,
        n: u32,
        name: &str,
        password: Option<&str>,
        admin: bool,
        rating: Option<i64>,
    ) {
        self.c
            .execute(
                "INSERT INTO Users(Id, Username, Password, MaxParentalRatingScore, InternalId) VALUES (?1,?2,?3,?4,?5)",
                params![guid(n), name, password, rating, n],
            )
            .unwrap();
        self.c
            .execute(
                "INSERT INTO Permissions(Kind, UserId, Value) VALUES (0, ?1, ?2), (16, ?1, 1)",
                params![guid(n), i64::from(admin)],
            )
            .unwrap();
    }

    /// SEC-3: the user's `BlockUnratedItems` preference (kind 10) and `RemoteClientBitrateLimit`.
    pub fn limits(&self, n: u32, block: &str, remote_limit: i64) {
        self.c
            .execute(
                "INSERT INTO Preferences(Kind, UserId, Value) VALUES (10, ?1, ?2)",
                params![guid(n), block],
            )
            .unwrap();
        self.c
            .execute(
                "UPDATE Users SET RemoteClientBitrateLimit = ?2 WHERE Id = ?1",
                params![guid(n), remote_limit],
            )
            .unwrap();
    }

    pub fn item(
        &self,
        n: u32,
        ty: &str,
        name: &str,
        year: Option<i64>,
        path: Option<&str>,
        created: Option<&str>,
    ) {
        self.c
            .execute(
                "INSERT INTO BaseItems(Id, Type, Name, ProductionYear, Path, DateCreated) VALUES (?1,?2,?3,?4,?5,?6)",
                params![guid(n), ty, name, year, path, created],
            )
            .unwrap();
    }

    pub fn episode(
        &self,
        n: u32,
        series: u32,
        season: i64,
        number: i64,
        name: &str,
        path: Option<&str>,
    ) {
        self.item(n, EPISODE, name, None, path, Some("2025-01-01 00:00:00"));
        self.c
            .execute(
                "UPDATE BaseItems SET SeriesId = ?2, ParentId = ?2, ParentIndexNumber = ?3, IndexNumber = ?4 WHERE Id = ?1",
                params![guid(n), guid(series), season, number],
            )
            .unwrap();
    }

    /// Sets `TopParentId` (the collection folder) of an item.
    pub fn top_parent(&self, item: u32, folder: u32) {
        self.c
            .execute(
                "UPDATE BaseItems SET TopParentId = ?2 WHERE Id = ?1",
                params![guid(item), guid(folder)],
            )
            .unwrap();
    }

    /// Lists a media folder item as a physical folder of a collection folder, like Jellyfin's `Data` JSON.
    pub fn physical(&self, folder: u32, media_folder: u32) {
        let json = format!(
            r#"{{"PhysicalFolderIds":["{}"]}}"#,
            guid(media_folder).replace('-', "").to_lowercase()
        );
        self.c
            .execute(
                "UPDATE BaseItems SET Data = ?2 WHERE Id = ?1",
                params![guid(folder), json],
            )
            .unwrap();
    }

    pub fn limit_user(&self, user: u32, folders: &[u32]) {
        self.c
            .execute(
                "UPDATE Permissions SET Value = 0 WHERE Kind = 16 AND UserId = ?1",
                [guid(user)],
            )
            .unwrap();
        let v: Vec<String> = folders.iter().map(|f| guid(*f)).collect();
        self.c
            .execute(
                "INSERT INTO Preferences(Kind, UserId, Value) VALUES (5, ?1, ?2)",
                params![guid(user), v.join(",")],
            )
            .unwrap();
    }

    /// A playlist row like Jellyfin 10.11 writes it: owner and members (`ItemId`, or only `Path`) in `Data`.
    pub fn playlist(&self, n: u32, name: &str, owner: u32, by_id: &[u32], by_path: &[u32]) {
        let n_form = |g: u32| guid(g).replace('-', "").to_lowercase();
        let path = |g: u32| -> String {
            self.c
                .query_row("SELECT Path FROM BaseItems WHERE Id = ?1", [guid(g)], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        let mut links: Vec<String> = by_id
            .iter()
            .map(|g| format!(r#"{{"Type":"Manual","ItemId":"{}"}}"#, n_form(*g)))
            .collect();
        links.extend(
            by_path
                .iter()
                .map(|g| format!(r#"{{"Path":"{}","Type":"Manual"}}"#, path(*g))),
        );
        let json = format!(
            r#"{{"OwnerUserId":"{}","PlaylistMediaType":"Video","LinkedChildren":[{}]}}"#,
            n_form(owner),
            links.join(",")
        );
        self.item(n, PLAYLIST, name, None, None, None);
        self.c
            .execute(
                "UPDATE BaseItems SET Data = ?2 WHERE Id = ?1",
                params![guid(n), json],
            )
            .unwrap();
    }

    pub fn provider(&self, item: u32, name: &str, value: &str) {
        self.c
            .execute(
                "INSERT INTO BaseItemProviders VALUES (?1,?2,?3)",
                params![guid(item), name, value],
            )
            .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn data(
        &self,
        user: u32,
        item: u32,
        key: &str,
        played: bool,
        count: i64,
        ticks: i64,
        fav: bool,
        last: Option<&str>,
    ) {
        self.c
            .execute(
                "INSERT INTO UserData VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL)",
                params![
                    guid(item),
                    guid(user),
                    key,
                    i64::from(played),
                    count,
                    ticks,
                    i64::from(fav),
                    last
                ],
            )
            .unwrap();
    }
}

pub struct World {
    pub store: Store,
    pub lib: Library,
    pub ids: std::collections::HashMap<&'static str, Id>,
}

pub fn up(
    lib: &Library,
    kind: ItemKind,
    title: &str,
    year: Option<i32>,
    key: &str,
    parent: Option<ParentRef>,
) -> ItemUpsert {
    ItemUpsert {
        library: lib.id,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind}:{title}:{key}"),
        content_key: key.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

pub fn file(lib: &Library, dir: &str, name: &str, created: i64) -> engine_domain::FileUpsert {
    engine_domain::FileUpsert {
        dir: DirRef {
            library: lib.id,
            abs_path: lib.roots[0].join(dir),
        },
        name: name.into(),
        size: 10,
        mtime_ns: 5,
        created_ms: Some(created),
        inode: None,
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    }
}

/// A scan has read every library through to the end: the state is `Done`, and each folder of a
/// library is known and readable.
pub fn read_through(store: &Store) {
    for l in LibraryRepo::list(store).unwrap() {
        for r in &l.roots {
            let dir = DirRef {
                library: l.id,
                abs_path: r.clone(),
            };
            engine_domain::DirRepo::upsert(store, &dir, None, 1, 1, 0, 1).unwrap();
        }
        LibraryRepo::set_last_scan(store, l.id, 1).unwrap();
        let stats = Default::default();
        LibraryRepo::set_state(store, l.id, &engine_domain::ScanState::Done { stats }).unwrap();
    }
}

/// Heat (tmdb 949, file), Alien (file only), Dune (name only), a series with a wrong TMDB id and one episode.
pub fn world() -> World {
    let store = Store::new();
    let lib = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Filme".into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from("/data/Filme")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mut ids = std::collections::HashMap::new();
    let mut heat = up(
        &lib,
        ItemKind::Movie,
        "Heat",
        Some(1995),
        "tmdb:movie:949",
        None,
    );
    heat.provider_ids = vec![(Provider::Tmdb, "949".into())];
    heat.files = vec![file(&lib, "Heat (1995)", "Heat.mkv", 9_000_000)];
    let mut alien = up(&lib, ItemKind::Movie, "Alien", Some(1979), "fp:10:aa", None);
    alien.files = vec![file(&lib, "Alien (1979)", "Alien.mkv", 9_000_000)];
    let dune = up(&lib, ItemKind::Movie, "Dune", Some(2021), "fp:10:bb", None);
    let mut series = up(
        &lib,
        ItemKind::Series,
        "The Battle for the Money",
        Some(2020),
        "name:series:thebattleforthemoney:2020",
        None,
    );
    series.provider_ids = vec![(Provider::Tmdb, "111".into())];
    let mut season = up(
        &lib,
        ItemKind::Season,
        "Season 1",
        None,
        "name:series:thebattleforthemoney:2020:S1",
        Some(ParentRef::InBatch(3)),
    );
    season.numbers = Some(Numbers {
        season: Some(1),
        ..Numbers::default()
    });
    let mut ep = up(
        &lib,
        ItemKind::Episode,
        "Folge 1",
        None,
        "name:series:thebattleforthemoney:2020:S1E1",
        Some(ParentRef::InBatch(4)),
    );
    ep.numbers = Some(Numbers {
        season: Some(1),
        episode: Some(1),
        ..Numbers::default()
    });
    ep.files = vec![file(
        &lib,
        "Battle/Season 1",
        "Battle - S01E01.mkv",
        9_000_000,
    )];
    let out = ItemRepo::upsert_batch(&store, vec![heat, alien, dune, series, season, ep]).unwrap();
    for (k, i) in ["heat", "alien", "dune", "series", "season", "ep"]
        .into_iter()
        .zip(out)
    {
        ids.insert(k, i);
    }
    World { store, lib, ids }
}

/// The matching Jellyfin database: ids 1-3 movies, 10 series, 11 season, 12 episode, 20 unmatched movie.
pub fn jellyfin(dir: &Path) -> Jf {
    let jf = Jf::create(dir);
    jf.user(1, "alice", Some(HASH_VECTOR), true, None);
    jf.user(2, "kid", None, false, Some(6));
    jf.limits(2, "Movie|Series|2", 4_000_000);
    jf.user(3, "old", Some("$SHA1$ABCDEF"), false, None);
    jf.c.execute(
        "INSERT INTO ImageInfos(LastModified, Path, UserId) VALUES ('x','/config/a.png',?1)",
        [guid(2)],
    )
    .unwrap();
    // `kid` may see only the folder named like the engine library; `alice` all.
    jf.item(900, FOLDER, "Filme", None, None, None);
    jf.c.execute(
        "UPDATE Permissions SET Value = 0 WHERE Kind = 16 AND UserId = ?1",
        [guid(2)],
    )
    .unwrap();
    jf.c.execute(
        "INSERT INTO Preferences(Kind, UserId, Value) VALUES (5, ?1, ?2)",
        params![guid(2), guid(900)],
    )
    .unwrap();
    jf.item(
        1,
        MOVIE,
        "Heat",
        Some(1995),
        Some("/media/Filme/Heat (1995)/Heat.mkv"),
        Some("2024-03-05 10:00:00.1234567"),
    );
    jf.provider(1, "Tmdb", "949");
    jf.item(
        2,
        MOVIE,
        "Alien",
        Some(1979),
        Some("/media/Filme/Alien (1979)/Alien.mkv"),
        Some("2023-01-01 00:00:00"),
    );
    jf.item(
        3,
        MOVIE,
        "Dune",
        Some(2021),
        Some("/elsewhere/Dune.mkv"),
        Some("2022-02-02 02:02:02"),
    );
    jf.item(
        10,
        SERIES,
        "The Battle for the Money",
        Some(2020),
        Some("/media/Serien/Battle"),
        Some("2021-05-05 05:05:05"),
    );
    jf.provider(10, "Tvdb", "311581");
    jf.provider(10, "Tmdb", "70252");
    jf.item(11, SEASON, "Season 1", None, None, None);
    jf.c.execute(
        "UPDATE BaseItems SET SeriesId = ?2, ParentId = ?2, IndexNumber = 1 WHERE Id = ?1",
        params![guid(11), guid(10)],
    )
    .unwrap();
    jf.episode(12, 10, 1, 1, "Folge 1", Some("/other/mount/Nothing.mkv"));
    jf.item(
        20,
        MOVIE,
        "Not in the engine",
        Some(2000),
        Some("/media/Filme/Nope/Nope.mkv"),
        None,
    );
    jf.provider(20, "Tmdb", "424242");
    // Like Jellyfin: every title names the library it lies in.
    for n in [1, 2, 3, 10, 11, 12, 20] {
        jf.top_parent(n, 900);
    }
    jf.item(
        30,
        "MediaBrowser.Controller.Entities.Audio.Audio",
        "Song",
        None,
        None,
        None,
    );
    // alice: Heat watched twice, favourite; two legacy keys for the same pair; Alien half watched.
    // alice's playlist: Heat by id, Alien by file path, Dune by id.
    jf.playlist(777, "Friday", 1, &[1, 3], &[2]);
    jf.data(1, 1, "949", true, 2, 0, true, Some("2025-02-01 20:00:00"));
    jf.data(1, 1, "tt0113277", false, 0, 0, false, None);
    jf.data(
        1,
        2,
        "k2",
        false,
        1,
        36_000_000_000,
        false,
        Some("2025-03-01 21:00:00"),
    );
    jf.data(1, 12, "k12", true, 1, 0, false, Some("2025-03-02 21:00:00"));
    jf.data(
        1,
        20,
        "424242",
        true,
        1,
        0,
        false,
        Some("2025-03-03 21:00:00"),
    );
    jf.data(1, 30, "song", true, 1, 0, false, None);
    jf.data(2, 10, "ks", false, 0, 0, true, None);
    jf.data(3, 3, "k3", true, 1, 0, false, Some("2020-01-01 00:00:00"));
    jf
}
