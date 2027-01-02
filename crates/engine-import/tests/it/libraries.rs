//! The old server's libraries arrive as they were: names, kinds, folders, language, and with them
//! the folder rights of every person.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use engine_db::Store;
use engine_domain::{
    Id, ItemKind, ItemRepo, Library, LibraryKind, LibraryRepo, NewLibrary, SettingRepo,
    SyncPlayAccess, UserItemData, UserRepo,
};
use engine_import::{
    JellyfinReader, LibrariesReport, LibrarySetup, MediaFolders, Options, PlexDbReader,
    SourceReader, SrcDb, SrcItem, SrcKind, SrcLibrary, run, run_source, take_over, waits_for_scan,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::common::fake_server::{Data, Fake, Mode, start};
use crate::common::plex_fixture::Px;
use crate::common::*;

mod gate;

/// Media folders below one temp folder, with the rules of the real host in small.
struct Host {
    tmp: tempfile::TempDir,
}

impl Host {
    fn new(folders: &[&str]) -> Host {
        let tmp = tempfile::tempdir().unwrap();
        for f in folders {
            std::fs::create_dir_all(tmp.path().join("media").join(f)).unwrap();
        }
        Host { tmp }
    }

    fn at(&self, p: &str) -> PathBuf {
        std::fs::canonicalize(self.tmp.path().join("media"))
            .unwrap()
            .join(p)
    }

    fn text(&self, p: &str) -> String {
        self.at(p).display().to_string()
    }

    fn file(&self, p: &str) {
        let f = self.at(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b"x").unwrap();
    }
}

impl MediaFolders for Host {
    fn resolve(&self, p: &Path) -> Option<PathBuf> {
        let real = std::fs::canonicalize(p).ok()?;
        (real == p && real.is_dir() && real.starts_with(self.at(""))).then_some(real)
    }

    fn roots(&self) -> Vec<PathBuf> {
        vec![std::fs::canonicalize(self.tmp.path().join("media")).unwrap()]
    }
}

fn setup(host: &Host) -> LibrarySetup<'_> {
    LibrarySetup {
        folders: host,
        path_maps: vec![],
        dry_run: false,
        books: false,
        language: Some("en-US".into()),
        language_fixed: false,
        first_run: true,
        named: false,
        leave_out: vec![],
    }
}

fn old(n: u32, name: &str, kind: LibraryKind, roots: &[&str]) -> SrcLibrary {
    SrcLibrary {
        id: id(n),
        name: name.into(),
        kind,
        roots: roots.iter().map(|r| (*r).to_owned()).collect(),
        language: None,
        country: None,
        enabled: true,
        options: Default::default(),
        settings_known: true,
    }
}

fn id(n: u32) -> Id {
    Id::from_hex(&guid(n)).unwrap()
}

fn source(libraries: Vec<SrcLibrary>) -> SrcDb {
    SrcDb {
        folders: libraries.iter().map(|l| (l.id, l.name.clone())).collect(),
        libraries,
        complete: true,
        ..SrcDb::default()
    }
}

fn title(n: u32, path: &str) -> SrcItem {
    SrcItem {
        id: id(n),
        kind: SrcKind::Movie,
        name: format!("Film {n}"),
        year: None,
        path: Some(path.into()),
        created_ms: None,
        index: None,
        parent_index: None,
        series_id: None,
        parent_id: None,
        top_parent: None,
        providers: vec![],
    }
}

/// Like boot: one library per top folder, named after it.
fn auto(store: &Store, host: &Host, folder: &str, kind: LibraryKind) -> Library {
    LibraryRepo::create(
        store,
        NewLibrary {
            name: Path::new(folder)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            kind,
            roots: vec![host.at(folder)],
            language: None,
            country: None,
            music_enabled: kind == LibraryKind::Music,
            now: 1,
        },
    )
    .unwrap()
}

fn go(store: &Store, src: &SrcDb, host: &Host) -> (LibrariesReport, Vec<Id>) {
    take_over(store, src, &setup(host)).unwrap()
}

fn libs(store: &Store) -> Vec<Library> {
    LibraryRepo::list(store).unwrap()
}

fn setting(store: &Store, key: &str) -> Option<Value> {
    SettingRepo::get(store, key).unwrap()
}

fn fixture(dir: &Path, name: &str, sql: &str) -> PathBuf {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(sql),
    )
    .unwrap();
    let path = dir.join(name);
    let c = Connection::open(&path).unwrap();
    // The dump lists tables by name: rows may come before the table they point to.
    c.pragma_update(None, "foreign_keys", false).unwrap();
    c.execute_batch(&text).unwrap();
    path
}

// ---- Reading ----

/// Dumps of real 10.10, 10.11 and 12.4 servers: every library with its kind and its folder, never
/// the library's own folder in Jellyfin's config, and no collections folder.
#[test]
fn the_database_names_type_and_folders() {
    for (sql, music) in [
        ("jellyfin-10.10.jellyfin.sql", true),
        ("jellyfin-10.11.sql", false),
        ("jellyfin-12.4.sql", false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        if music {
            fixture(dir.path(), "library.db", "jellyfin-10.10.library.sql");
        }
        let db = JellyfinReader::new(fixture(dir.path(), "jellyfin.db", sql))
            .read()
            .unwrap();
        let mut got: Vec<(String, LibraryKind, Vec<String>)> = db
            .libraries
            .iter()
            .map(|l| (l.name.clone(), l.kind, l.roots.clone()))
            .collect();
        got.sort_by(|a, b| a.0.cmp(&b.0));
        let one = |n: &str, k| (n.to_owned(), k, vec![format!("/media/{n}")]);
        let mut want = vec![one("Movies", LibraryKind::Movies)];
        if music {
            want.push(one("Music", LibraryKind::Music));
        }
        want.push(one("Shows", LibraryKind::Shows));
        assert_eq!(got, want, "{sql}");
        assert!(db.library_note.is_some(), "language not known: {sql}");
    }
}

fn collection_folder(jf: &Jf, n: u32, name: &str, ty: &str, roots: &[&str]) {
    let own = format!("/srv/jf/root/default/{name}");
    let mut list = vec![own.clone()];
    list.extend(roots.iter().map(|r| (*r).to_owned()));
    jf.item(n, FOLDER, name, None, Some(&own), None);
    jf.c.execute(
        "UPDATE BaseItems SET Data = ?2 WHERE Id = ?1",
        params![
            guid(n),
            json!({"PhysicalLocationsList": list, "CollectionType": ty}).to_string()
        ],
    )
    .unwrap();
}

#[test]
fn the_own_config_folder_is_never_a_root() {
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &["/data/a", "/data/b"]);
    collection_folder(&jf, 901, "Leer", "tvshows", &[]);
    collection_folder(&jf, 902, "Listen", "playlists", &["/data/lists"]);
    collection_folder(&jf, 903, "TV", "livetv", &["/data/tv"]);
    let db = JellyfinReader::new(&jf.path).read().unwrap();
    let got: Vec<(&str, &[String])> = db
        .libraries
        .iter()
        .map(|l| (l.name.as_str(), l.roots.as_slice()))
        .collect();
    assert_eq!(
        got,
        [
            ("Filme", &["/data/a".to_owned(), "/data/b".to_owned()][..]),
            ("Leer", &[])
        ]
    );
}

/// Jellyfin keeps the language beside the database: `config/system.xml` for the server,
/// `root/default/<library>/options.xml` for one library.
#[test]
fn language_and_switches_come_from_the_files_beside_the_database() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let jf = Jf::create(&dir.path().join("data"));
    collection_folder(&jf, 900, "Filme", "movies", &["/data/a"]);
    collection_folder(&jf, 901, "Films", "movies", &["/data/b"]);
    let write = |p: &str, t: &str| {
        let f = dir.path().join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, t).unwrap();
    };
    write(
        "config/system.xml",
        "<S><PreferredMetadataLanguage>de</PreferredMetadataLanguage><MetadataCountryCode>DE</MetadataCountryCode></S>",
    );
    write(
        "root/default/Films/options.xml",
        "<L><Enabled>false</Enabled><EnableRealtimeMonitor>false</EnableRealtimeMonitor><EnableTrickplayImageExtraction>true</EnableTrickplayImageExtraction><PreferredMetadataLanguage>fr</PreferredMetadataLanguage><MetadataSavers><string>Nfo</string></MetadataSavers></L>",
    );
    let db = JellyfinReader::new(&jf.path).read().unwrap();
    assert_eq!(db.language.as_deref(), Some("de"));
    assert_eq!(db.country.as_deref(), Some("DE"));
    assert!(db.library_note.is_none());
    let films = db.libraries.iter().find(|l| l.name == "Films").unwrap();
    assert_eq!(films.language.as_deref(), Some("fr"));
    assert!(!films.enabled);
    assert_eq!(films.options.watch, Some(false));
    assert_eq!(films.options.trickplay, Some(true));
    assert_eq!(films.options.nfo_write, Some(true));
    assert_eq!(films.options.chapter_images, None);
    // A staged copy brings the same files along.
    let names: Vec<String> = engine_import::companions(&jf.path)
        .into_iter()
        .map(|(_, n)| n)
        .collect();
    assert_eq!(names, ["system.xml", "root/default/Films/options.xml"]);
}

#[test]
fn the_running_server_names_its_libraries_and_rights() {
    use engine_import::{Flavor, HttpReader};
    let lib = "f137a2dd21bbc1b99aa5c0f6bf02a805";
    let server = |virtual_folders| {
        start(Fake {
            data: Data {
                users: vec![
                    json!({"Id": "11111111111141118111111111111111", "Name": "Kid",
                    "Policy": {"EnableAllFolders": false, "EnabledFolders": [lib],
                        "EnableLiveTvAccess": false, "EnableLiveTvManagement": false}}),
                ],
                folders: vec![json!({"Id": lib, "Name": "Kino", "Type": "CollectionFolder"})],
                virtual_folders,
                configuration: Some(
                    json!({"PreferredMetadataLanguage": "de", "MetadataCountryCode": "DE"}),
                ),
                ..Data::default()
            },
            mode: Mode::Normal,
            product: "Jellyfin Server",
            token: "tok",
            cap: 100,
            hits: Default::default(),
        })
    };
    let s = server(Some(json!([
        {"Name": "Kino", "Locations": ["/data/k1", "/data/k2"], "CollectionType": "movies", "ItemId": lib,
         "LibraryOptions": {"PreferredMetadataLanguage": "fr", "MetadataCountryCode": "FR", "EnableRealtimeMonitor": false}},
        {"Name": "Sammlungen", "Locations": ["/config/data/collections"], "CollectionType": "boxsets", "ItemId": "00"}
    ])));
    let db = HttpReader::new(Flavor::Jellyfin, &s.url, "tok")
        .read()
        .unwrap();
    assert_eq!(db.language.as_deref(), Some("de"));
    let [kino] = db.libraries.as_slice() else {
        panic!("{:?}", db.libraries)
    };
    assert_eq!(kino.roots, ["/data/k1", "/data/k2"]);
    assert_eq!(kino.id, db.users[0].folders[0]);
    assert_eq!(kino.language.as_deref(), Some("fr"));
    assert_eq!(kino.options.watch, Some(false));
    assert_eq!(db.users[0].perms.get(&6), Some(&false));
    // A server that does not answer that route still moves its people and titles.
    let s = server(None);
    let db = HttpReader::new(Flavor::Emby, &s.url, "tok").read().unwrap();
    assert!(db.libraries.is_empty() && db.library_note.is_some());
    assert_eq!(db.users.len(), 1);
}

#[test]
fn a_plex_database_names_its_folders() {
    let dir = tempfile::tempdir().unwrap();
    let px = Px::create(dir.path());
    px.account(1, "owner");
    px.section(1, "Filme", 1);
    px.section(2, "Musik", 8);
    px.c.execute_batch(
        "CREATE TABLE section_locations (id INTEGER PRIMARY KEY, library_section_id INTEGER, root_path TEXT);
         INSERT INTO section_locations(library_section_id, root_path) VALUES (1, '/data/a'), (1, '/data/b'), (2, '/data/m');",
    )
    .unwrap();
    let db = PlexDbReader::new(&px.path).read().unwrap();
    let got: Vec<(&str, LibraryKind, usize)> = db
        .libraries
        .iter()
        .map(|l| (l.name.as_str(), l.kind, l.roots.len()))
        .collect();
    assert_eq!(
        got,
        [
            ("Filme", LibraryKind::Movies, 2),
            ("Musik", LibraryKind::Music, 1)
        ]
    );
}

// ---- Creating ----

#[test]
fn two_folders_become_one_library() {
    let host = Host::new(&["Films", "Films 4K"]);
    let store = Store::new();
    auto(&store, &host, "Films", LibraryKind::Movies);
    auto(&store, &host, "Films 4K", LibraryKind::Movies);
    let src = source(vec![old(
        900,
        "Kino",
        LibraryKind::Movies,
        &[&host.text("Films"), &host.text("Films 4K")],
    )]);
    // The preview says the same and writes nothing.
    let before = libs(&store);
    let dry = LibrarySetup {
        dry_run: true,
        ..setup(&host)
    };
    let (plan, scan) = take_over(&store, &src, &dry).unwrap();
    assert_eq!((plan.libraries[0].action, scan.len()), ("adopt", 0));
    assert_eq!(libs(&store), before);

    let (r, scan) = go(&store, &src, &host);
    let [kino] = &libs(&store)[..] else {
        panic!("{:?}", libs(&store))
    };
    assert_eq!(kino.name, "Kino");
    assert_eq!(kino.roots, [host.at("Films"), host.at("Films 4K")]);
    assert!(kino.kind_chosen);
    assert_eq!(kino.id, before[0].id, "the first one stays");
    assert_eq!(scan, [kino.id]);
    assert_eq!(r.libraries[0].id, Some(kino.id));
}

#[test]
fn an_automatic_library_is_adopted_and_keeps_its_id() {
    let host = Host::new(&["Movies", "Tunes"]);
    let store = Store::new();
    let movies = auto(&store, &host, "Movies", LibraryKind::Movies);
    let tunes = auto(&store, &host, "Tunes", LibraryKind::Movies);
    let mut m = old(901, "Musik", LibraryKind::Music, &[&host.text("Tunes")]);
    m.options.watch = Some(false);
    let src = source(vec![
        old(
            900,
            "Spielfilme",
            LibraryKind::Movies,
            &[&host.text("Movies")],
        ),
        m,
    ]);
    let (r, scan) = go(&store, &src, &host);
    let now = libs(&store);
    assert_eq!(now.len(), 2);
    assert_eq!((now[0].id, now[0].name.as_str()), (movies.id, "Spielfilme"));
    assert_eq!((now[1].id, now[1].kind), (tunes.id, LibraryKind::Music));
    assert!(now[1].music_enabled, "a music library plays music");
    assert!(!now[1].options.watch);
    assert!(r.libraries.iter().all(|l| l.action == "adopt"));
    // Only the one whose kind changed is read again.
    assert_eq!(scan, [tunes.id]);
}

#[test]
fn a_second_run_changes_nothing() {
    let host = Host::new(&["Movies", "a", "b"]);
    let store = Store::new();
    auto(&store, &host, "Movies", LibraryKind::Movies);
    let mut de = old(
        901,
        "Serien",
        LibraryKind::Shows,
        &[&host.text("a"), &host.text("b")],
    );
    de.language = Some("fr".into());
    de.options.trickplay = Some(false);
    let mut src = source(vec![
        old(900, "Kino", LibraryKind::Movies, &[&host.text("Movies")]),
        de,
    ]);
    src.language = Some("de".into());
    src.libraries[0].language = Some("de".into());
    go(&store, &src, &host);
    let (first, map) = (libs(&store), setting(&store, "import.libraries"));
    assert!(map.is_some());
    let (r, scan) = go(&store, &src, &host);
    assert!(r.libraries.iter().all(|l| l.action == "keep"), "{r:?}");
    assert_eq!(libs(&store), first);
    assert_eq!(setting(&store, "import.libraries"), map);
    assert!(scan.is_empty());

    // What the person changes here afterwards survives another run.
    LibraryRepo::set_options(&store, first[1].id, None, None, Default::default()).unwrap();
    LibraryRepo::set_kind(&store, first[1].id, LibraryKind::Mixed).unwrap();
    let mine = libs(&store);
    go(&store, &src, &host);
    assert_eq!(libs(&store), mine);
}

/// People's rights are written once: not before the new libraries have been read.
#[test]
fn the_import_waits_until_the_new_libraries_are_read() {
    use engine_domain::ScanState;
    let host = Host::new(&["a"]);
    let store = Store::new();
    let src = source(vec![old(900, "A", LibraryKind::Movies, &[&host.text("a")])]);
    assert!(!waits_for_scan(&store).unwrap(), "nothing was taken over");
    let (_, scan) = go(&store, &src, &host);
    let state = |s: ScanState| LibraryRepo::set_state(&store, scan[0], &s).unwrap();
    assert!(waits_for_scan(&store).unwrap());
    state(ScanState::Parsing { done: 1, total: 3 });
    assert!(waits_for_scan(&store).unwrap());
    // All titles are stored; reading the files themselves takes hours in a big library.
    state(ScanState::Parsing { done: 3, total: 3 });
    assert!(!waits_for_scan(&store).unwrap());
    state(ScanState::Offline);
    assert!(!waits_for_scan(&store).unwrap());
}

/// The old server had `/media/x/films` and `/media/x/tv`; boot made one library for `/media/x`.
#[test]
fn an_unused_library_around_the_folders_gives_way() {
    let host = Host::new(&["x/films", "x/tv"]);
    let store = Store::new();
    auto(&store, &host, "x", LibraryKind::Mixed);
    let src = source(vec![
        old(900, "Filme", LibraryKind::Movies, &[&host.text("x/films")]),
        old(901, "Serien", LibraryKind::Shows, &[&host.text("x/tv")]),
    ]);
    go(&store, &src, &host);
    let got: Vec<(String, LibraryKind)> =
        libs(&store).into_iter().map(|l| (l.name, l.kind)).collect();
    assert_eq!(
        got,
        [
            ("Filme".into(), LibraryKind::Movies),
            ("Serien".into(), LibraryKind::Shows)
        ]
    );
}

#[test]
fn a_library_somebody_uses_is_never_taken_apart() {
    let host = Host::new(&["a", "b", "x/films"]);
    let store = Store::new();
    let user = UserRepo::create(
        &store,
        engine_domain::NewUser {
            name: "anna".into(),
            password_hash: None,
            policy: Default::default(),
            now: 1,
        },
    )
    .unwrap();
    for f in ["a", "b", "x"] {
        let l = auto(&store, &host, f, LibraryKind::Movies);
        ItemRepo::upsert_batch(&store, vec![up(&l, ItemKind::Movie, f, None, f, None)]).unwrap();
        engine_domain::UserItemDataRepo::set(
            &store,
            UserItemData {
                played: true,
                ..UserItemData::new(user.id, f, 1)
            },
        )
        .unwrap();
    }
    let before = libs(&store);
    let src = source(vec![
        old(
            900,
            "Kino",
            LibraryKind::Movies,
            &[&host.text("a"), &host.text("b")],
        ),
        old(901, "Filme", LibraryKind::Movies, &[&host.text("x/films")]),
    ]);
    let (r, scan) = go(&store, &src, &host);
    assert_eq!(libs(&store), before);
    assert!(scan.is_empty());
    let why: Vec<_> = r.libraries.iter().map(|l| l.reason).collect();
    assert_eq!(why, [Some("in_use"), Some("overlaps")]);
}

#[test]
fn a_library_the_old_server_does_not_have_is_left_out() {
    let host = Host::new(&["Movies", "Books", "Anime", "Kurse"]);
    let store = Store::new();
    auto(&store, &host, "Movies", LibraryKind::Movies);
    auto(&store, &host, "Books", LibraryKind::Books);
    // Picked by a person in the wizard, and switched off on the old server.
    let anime = auto(&store, &host, "Anime", LibraryKind::Shows);
    LibraryRepo::save_choices(&store, vec![], vec![(anime.id, LibraryKind::Shows)]).unwrap();
    auto(&store, &host, "Kurse", LibraryKind::Movies);
    let mut off = old(901, "Kurse", LibraryKind::Movies, &[&host.text("Kurse")]);
    off.enabled = false;
    let movies = [host.text("Movies")];
    let src = source(vec![
        old(900, "Movies", LibraryKind::Movies, &[&movies[0]]),
        off,
    ]);
    let names = |r: &LibrariesReport| -> Vec<String> {
        r.left_out.iter().map(|l| l.name.clone()).collect()
    };
    let dry = LibrarySetup {
        dry_run: true,
        ..setup(&host)
    };
    assert_eq!(
        names(&take_over(&store, &src, &dry).unwrap().0),
        ["Books", "Kurse"]
    );
    assert_eq!(libs(&store).len(), 4, "a preview changes nothing");
    // Once the setup is done, nothing somebody has seen goes away by itself.
    let later = LibrarySetup {
        first_run: false,
        ..setup(&host)
    };
    assert!(names(&take_over(&store, &src, &later).unwrap().0).is_empty());
    assert_eq!(libs(&store).len(), 4);

    let (r, _) = go(&store, &src, &host);
    assert_eq!(names(&r), ["Books", "Kurse"]);
    let left: Vec<String> = libs(&store).into_iter().map(|l| l.name).collect();
    assert_eq!(left, ["Movies", "Anime"]);
    assert_eq!(
        engine_import::left_out_folders(&store).unwrap(),
        [host.at("Books"), host.at("Kurse")]
    );
    assert!(names(&go(&store, &src, &host).0).is_empty());
}

#[test]
fn a_folder_that_may_be_the_missing_one_stays() {
    let host = Host::new(&["Movies", "Songs", "Books"]);
    let store = Store::new();
    auto(&store, &host, "Movies", LibraryKind::Movies);
    auto(&store, &host, "Songs", LibraryKind::Music);
    auto(&store, &host, "Books", LibraryKind::Books);
    let src = source(vec![
        old(900, "Movies", LibraryKind::Movies, &[&host.text("Movies")]),
        old(901, "Musik", LibraryKind::Music, &["/volume1/Platten"]),
    ]);
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[1].reason, Some("folder_missing"));
    let left: Vec<String> = libs(&store).into_iter().map(|l| l.name).collect();
    assert_eq!(left, ["Movies", "Songs"]);
}

#[test]
fn what_cannot_be_taken_over_is_said() {
    let host = Host::new(&["a", "books", "c"]);
    let store = Store::new();
    let mut off = old(900, "Aus", LibraryKind::Movies, &[&host.text("a")]);
    off.enabled = false;
    let src = source(vec![
        off,
        old(901, "Bücher", LibraryKind::Books, &[&host.text("books")]),
        old(902, "Weg", LibraryKind::Movies, &["/nowhere/gone"]),
        old(903, "Filme", LibraryKind::Movies, &[&host.text("c")]),
        old(904, "Serien", LibraryKind::Shows, &[&host.text("c")]),
    ]);
    let (r, _) = go(&store, &src, &host);
    let why: Vec<_> = r.libraries.iter().map(|l| l.reason).collect();
    assert_eq!(
        why,
        [
            Some("disabled"),
            Some("feature_off"),
            Some("folder_missing"),
            None,
            Some("overlaps")
        ]
    );
    assert_eq!(r.libraries[2].roots[0].status, "missing");
    assert_eq!(libs(&store).len(), 1);
}

// ---- Finding folders ----

/// The old server's text is untrusted: nothing outside the media folders becomes a library.
#[test]
fn a_hostile_path_makes_no_library() {
    let host = Host::new(&["Movies"]);
    let secret = host.tmp.path().join("config");
    std::fs::create_dir_all(&secret).unwrap();
    std::os::unix::fs::symlink(&secret, host.at("Link")).unwrap();
    let dots = format!("{}/../../config", host.text("Movies"));
    let paths = [
        dots.as_str(),
        "/",
        "/etc",
        &secret.display().to_string(),
        &host.text("Link"),
        "\0",
        "",
        "relative/dir",
    ];
    let store = Store::new();
    for p in paths {
        let (r, _) = go(
            &store,
            &source(vec![old(900, "X", LibraryKind::Movies, &[p])]),
            &host,
        );
        assert_eq!(r.libraries[0].reason, Some("folder_missing"), "{p:?}");
        assert!(r.libraries[0].roots[0].to.is_none());
    }
    // A path map is typed by the admin, yet the same rules hold.
    let map = LibrarySetup {
        path_maps: vec![("/data".into(), secret.display().to_string())],
        ..setup(&host)
    };
    let src = source(vec![old(900, "X", LibraryKind::Movies, &["/data"])]);
    let (r, _) = take_over(&store, &src, &map).unwrap();
    assert_eq!(r.libraries[0].roots[0].status, "refused");
    assert!(libs(&store).is_empty());
}

#[test]
fn a_moved_folder_is_found_by_its_titles() {
    let host = Host::new(&["x/Filme", "y/filme", "Kino", "music/Musik"]);
    for n in 0..5 {
        host.file(&format!("y/filme/Film {n}/Film {n}.mkv"));
        host.file(&format!("Kino/Other {n}/Other {n}.mkv"));
    }
    // One title alone also lies in the wrong folder of the same name.
    host.file("x/Filme/Film 0/Film 0.mkv");
    let mut src = source(vec![
        old(900, "Filme", LibraryKind::Movies, &["D:\\Filme"]),
        old(901, "Alt", LibraryKind::Movies, &["/volume1/Spielfilme"]),
        old(902, "Musik", LibraryKind::Music, &["/volume1/Musik"]),
    ]);
    for n in 0..5 {
        src.items
            .push(title(n + 1, &format!("D:\\Filme\\Film {n}\\Film {n}.mkv")));
        src.items.push(title(
            n + 11,
            &format!("/volume1/Spielfilme/Other {n}/Other {n}.mkv"),
        ));
    }
    let store = Store::new();
    let (r, _) = go(&store, &src, &host);
    let to: Vec<Option<String>> = r.libraries.iter().map(|l| l.roots[0].to.clone()).collect();
    assert_eq!(
        to,
        [
            Some(host.text("y/filme")),
            Some(host.text("Kino")),
            Some(host.text("music/Musik"))
        ]
    );
    assert!(r.libraries.iter().all(|l| l.roots[0].status == "found"));
}

#[test]
fn two_equal_folders_are_a_question_and_a_path_map_answers_it() {
    let host = Host::new(&["a/Filme", "b/Filme"]);
    for d in ["a", "b"] {
        for n in 0..3 {
            host.file(&format!("{d}/Filme/F{n}.mkv"));
        }
    }
    let mut src = source(vec![old(
        900,
        "Filme",
        LibraryKind::Movies,
        &["/old/Filme"],
    )]);
    src.items = (0..3)
        .map(|n| title(n + 1, &format!("/old/Filme/F{n}.mkv")))
        .collect();
    let store = Store::new();
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[0].roots[0].status, "missing");
    let map = LibrarySetup {
        path_maps: vec![("/old".into(), host.text("b"))],
        ..setup(&host)
    };
    let (r, _) = take_over(&store, &src, &map).unwrap();
    assert_eq!(r.libraries[0].roots[0].status, "mapped");
    assert_eq!(libs(&store)[0].roots, [host.at("b/Filme")]);
}

// ---- Language ----

#[test]
fn the_wizard_language_wins() {
    let host = Host::new(&["a", "b"]);
    let mut src = source(vec![
        old(900, "A", LibraryKind::Movies, &[&host.text("a")]),
        old(901, "B", LibraryKind::Movies, &[&host.text("b")]),
    ]);
    src.language = Some("de".into());
    src.country = Some("DE".into());
    // The same language as the server is no language of its own; another one is.
    src.libraries[0].language = Some("de".into());
    src.libraries[1].language = Some("fr".into());
    src.libraries[1].country = Some("FR".into());

    let store = Store::new();
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.language.action, "take");
    assert_eq!(setting(&store, "metadata.language"), Some(json!("de")));
    assert_eq!(setting(&store, "metadata.country"), Some(json!("DE")));
    let l = libs(&store);
    assert_eq!(
        (l[0].language.as_deref(), l[1].language.as_deref()),
        (None, Some("fr"))
    );
    assert_eq!(l[1].country.as_deref(), Some("FR"));

    let store = Store::new();
    SettingRepo::set(&store, "metadata.language", json!("it"), 1).unwrap();
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.language.action, "keep");
    assert_eq!(setting(&store, "metadata.language"), Some(json!("it")));

    // Everybody's libraries say German, the server was left on its English default.
    src.language = Some("en".into());
    src.libraries[1].language = Some("de".into());
    src.libraries[1].country = Some("DE".into());
    let store = Store::new();
    go(&store, &src, &host);
    assert_eq!(setting(&store, "metadata.language"), Some(json!("de")));
    assert!(libs(&store).iter().all(|l| l.language.is_none()));

    // German everywhere, but one library asks for the French ratings: that is its own.
    src.libraries[1].country = Some("FR".into());
    let store = Store::new();
    go(&store, &src, &host);
    assert_eq!(setting(&store, "metadata.language"), Some(json!("de")));
    assert_eq!(setting(&store, "metadata.country"), Some(json!("DE")));
    let l = libs(&store);
    assert_eq!(l[0].country, None);
    assert_eq!(l[1].country.as_deref(), Some("FR"));
}

// ---- Rights ----

fn policy(store: &Store, name: &str) -> engine_domain::Policy {
    UserRepo::list(store)
        .unwrap()
        .into_iter()
        .find(|u| u.name == name)
        .unwrap()
        .policy
}

/// A renamed music library has no title the import reads, so only its folder says which it is.
#[test]
fn folder_rights_follow_the_library_even_without_titles() {
    let host = Host::new(&["Tunes", "Movies"]);
    let store = Store::new();
    let tunes = auto(&store, &host, "Tunes", LibraryKind::Music);
    auto(&store, &host, "Movies", LibraryKind::Movies);
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    // Renamed there, and the folder is only found by its name here.
    collection_folder(&jf, 900, "Vaters Platten", "music", &["/old/Tunes"]);
    jf.user(1, "boss", None, true, None);
    jf.user(2, "kid", None, false, None);
    jf.limit_user(2, &[900]);
    let src = JellyfinReader::new(&jf.path).read().unwrap();
    go(&store, &src, &host);
    // Renamed again here: neither name nor titles say which library it is.
    store
        .db()
        .write_blocking(move |tx| engine_db::repo::library::rename(tx, tunes.id, "Platten"))
        .unwrap();
    read_through(&store);
    let r = run(&store, &jf.path, &opts()).unwrap();
    assert_eq!(r.users.folder_limited_unresolved, 0);
    let p = policy(&store, "kid");
    assert!(!p.enable_all_folders);
    assert_eq!(p.enabled_folders, [tunes.id]);
}

fn opts() -> Options {
    Options {
        path_maps: vec![],
        dry_run: false,
    }
}

/// Without the take-over (libraries made by hand) equal folders are enough, but a library that is
/// wider than the old one never is.
#[test]
fn equal_folders_give_the_right_and_wider_ones_do_not() {
    for (root, sees) in [("/data/Tunes", true), ("/data", false)] {
        let store = Store::new();
        let l = LibraryRepo::create(
            &store,
            NewLibrary {
                name: "Other".into(),
                kind: LibraryKind::Music,
                roots: vec![root.into()],
                language: None,
                country: None,
                music_enabled: true,
                now: 1,
            },
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let jf = Jf::create(dir.path());
        collection_folder(&jf, 900, "Platten", "music", &["/data/Tunes"]);
        jf.user(2, "kid", None, false, None);
        jf.limit_user(2, &[900]);
        read_through(&store);
        run(&store, &jf.path, &opts()).unwrap();
        let want: &[Id] = if sees { &[l.id] } else { &[] };
        assert_eq!(policy(&store, "kid").enabled_folders, want, "{root}");
    }
}

#[test]
fn deletion_folders_get_the_new_ids() {
    let store = Store::new();
    let host = Host::new(&["Movies"]);
    let l = auto(&store, &host, "Movies", LibraryKind::Movies);
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    collection_folder(&jf, 900, "Kino", "movies", &[&host.text("Movies")]);
    jf.user(2, "ben", None, false, None);
    jf.c.execute(
        "INSERT INTO Preferences(Kind, UserId, Value) VALUES (6, ?1, ?2)",
        params![guid(2), guid(900).replace('-', "").to_lowercase()],
    )
    .unwrap();
    read_through(&store);
    run(&store, &jf.path, &opts()).unwrap();
    let p = policy(&store, "ben");
    assert_eq!(p.enable_content_deletion_from_folders, [l.id]);
    assert!(!p.enable_content_deletion);
}

/// The database holds more rights than the folders; all of them came only over the API so far.
#[test]
fn live_tv_right_is_taken_over() {
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    jf.user(1, "boss", None, true, None);
    jf.user(2, "kid", None, false, None);
    let pref = |kind: i64, v: &str| {
        jf.c.execute(
            "INSERT INTO Preferences(Kind, UserId, Value) VALUES (?1, ?2, ?3)",
            params![kind, guid(2), v],
        )
        .unwrap();
    };
    pref(0, "Horror");
    pref(12, "Familie,Kinder");
    pref(3, "tablet-1");
    jf.c.execute_batch(&format!(
        "INSERT INTO Permissions(Kind, UserId, Value) VALUES (6, '{0}', 0), (14, '{0}', 0);
         CREATE TABLE AccessSchedules (Id INTEGER PRIMARY KEY, UserId TEXT NOT NULL, DayOfWeek INTEGER NOT NULL, StartHour REAL NOT NULL, EndHour REAL NOT NULL);
         INSERT INTO AccessSchedules(UserId, DayOfWeek, StartHour, EndHour) VALUES ('{0}', 7, 8, 20.5);
         ALTER TABLE Users ADD COLUMN MaxActiveSessions INTEGER NOT NULL DEFAULT 0;
         ALTER TABLE Users ADD COLUMN LoginAttemptsBeforeLockout INTEGER NULL;
         ALTER TABLE Users ADD COLUMN SyncPlayAccess INTEGER NOT NULL DEFAULT 0;
         UPDATE Users SET MaxActiveSessions = 2, LoginAttemptsBeforeLockout = 5, SyncPlayAccess = 1 WHERE Id = '{0}';",
        guid(2)
    ))
    .unwrap();
    let store = Store::new();
    run(&store, &jf.path, &opts()).unwrap();
    assert!(policy(&store, "boss").enable_live_tv_access);
    let p = policy(&store, "kid");
    assert!(!p.enable_live_tv_access);
    assert_eq!(p.blocked_tags, ["horror"]);
    assert_eq!(p.allowed_tags, ["familie", "kinder"]);
    assert!(!p.enable_all_devices);
    assert_eq!(p.enabled_devices, ["tablet-1"]);
    assert_eq!(p.max_active_sessions, 2);
    assert_eq!(p.login_attempts_before_lockout, 5);
    assert_eq!(p.sync_play_access, SyncPlayAccess::JoinGroups);
    let boss = policy(&store, "boss").sync_play_access;
    assert_eq!(boss, SyncPlayAccess::CreateAndJoinGroups);
    assert_eq!(p.access_schedules.len(), 1);
    assert_eq!(p.access_schedules[0].end_minute, 1230);
}

/// Emby names a library in a person's rights by a second id; the name joins them.
#[test]
fn a_second_id_of_the_same_library_counts_too() {
    struct Ready(SrcDb);
    impl SourceReader for Ready {
        fn name(&self) -> &'static str {
            "ready"
        }
        fn read(&self) -> engine_import::Result<SrcDb> {
            Ok(SrcDb {
                libraries: self.0.libraries.clone(),
                folders: self.0.folders.clone(),
                users: self.0.users.clone(),
                ..SrcDb::default()
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    jf.user(2, "kid", None, false, None);
    jf.limit_user(2, &[999]);
    let mut src = JellyfinReader::new(&jf.path).read().unwrap();
    src.libraries = vec![old(900, "Platten", LibraryKind::Music, &["/data/Tunes"])];
    src.folders = HashMap::from([(id(900), "Platten".into()), (id(999), "Platten".into())]);
    let store = Store::new();
    let l = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Tunes".into(),
            kind: LibraryKind::Music,
            roots: vec!["/data/Tunes".into()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    read_through(&store);
    run_source(&store, &Ready(src), &opts(), None).unwrap();
    assert_eq!(policy(&store, "kid").enabled_folders, [l.id]);
}

// ---- In doubt nothing is lost, and nobody sees more ----

fn names(store: &Store) -> Vec<String> {
    libs(store).into_iter().map(|l| l.name).collect()
}

/// `/media` was only the films there and holds everything here: equal text is no proof.
#[test]
fn the_same_path_with_other_titles_is_another_folder() {
    let host = Host::new(&["Filme", "Serien", "Privat"]);
    let store = Store::new();
    for (f, k) in [
        ("Filme", LibraryKind::Movies),
        ("Serien", LibraryKind::Shows),
        ("Privat", LibraryKind::Movies),
    ] {
        auto(&store, &host, f, k);
    }
    let media = host.roots()[0].display().to_string();
    let mut src = source(vec![old(900, "Kino", LibraryKind::Movies, &[&media])]);
    for n in 0..5 {
        host.file(&format!("Filme/F{n}/F{n}.mkv"));
        src.items
            .push(title(n + 1, &format!("{media}/F{n}/F{n}.mkv")));
    }
    let (r, _) = go(&store, &src, &host);
    let root = &r.libraries[0].roots[0];
    assert_eq!(
        (root.to.clone(), root.status),
        (Some(host.text("Filme")), "found")
    );
    let kino = &libs(&store)[0];
    assert_eq!(
        (kino.name.as_str(), &kino.roots),
        ("Kino", &vec![host.at("Filme")])
    );
    let left: Vec<&str> = r.left_out.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(left, ["Serien", "Privat"]);

    // Titles that are nowhere here: the folder is missing, nothing changes.
    let store = Store::new();
    auto(&store, &host, "Filme", LibraryKind::Movies);
    for i in &mut src.items {
        i.path = i.path.take().map(|p| p.replace("/F", "/Other "));
    }
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[0].reason, Some("folder_missing"));
    assert_eq!(names(&store), ["Filme"]);
}

/// Music has no titles to compare: a whole media folder is never taken on its name alone.
#[test]
fn a_whole_media_folder_without_titles_is_not_taken() {
    let host = Host::new(&["Filme", "Alben"]);
    let store = Store::new();
    auto(&store, &host, "Filme", LibraryKind::Movies);
    auto(&store, &host, "Alben", LibraryKind::Music);
    let media = host.roots()[0].display().to_string();
    let src = source(vec![old(900, "Musik", LibraryKind::Music, &[&media])]);
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[0].reason, Some("folder_missing"));
    assert_eq!(names(&store), ["Filme", "Alben"]);
}

#[test]
fn the_preview_names_the_libraries_that_give_way() {
    let host = Host::new(&["Films", "Films 4K", "x/tv"]);
    let store = Store::new();
    auto(&store, &host, "Films", LibraryKind::Movies);
    auto(&store, &host, "Films 4K", LibraryKind::Movies);
    auto(&store, &host, "x", LibraryKind::Mixed);
    let src = source(vec![
        old(
            900,
            "Kino",
            LibraryKind::Movies,
            &[&host.text("Films"), &host.text("Films 4K")],
        ),
        old(901, "Serien", LibraryKind::Shows, &[&host.text("x/tv")]),
    ]);
    let dry = LibrarySetup {
        dry_run: true,
        ..setup(&host)
    };
    let (plan, _) = take_over(&store, &src, &dry).unwrap();
    let gone: Vec<&[String]> = plan.libraries.iter().map(|l| &l.replaces[..]).collect();
    assert_eq!(gone, [&["Films 4K".to_owned()][..], &["x".to_owned()]]);
}

/// Jellyfin allows a library inside another one. The big one wins, in whatever order they come.
#[test]
fn a_library_inside_another_never_costs_the_larger_one() {
    for big_first in [true, false] {
        let host = Host::new(&["Filme/Kinder", "Extra"]);
        let store = Store::new();
        auto(&store, &host, "Filme", LibraryKind::Movies);
        let big = old(
            900,
            "Alle Filme",
            LibraryKind::Movies,
            &[&host.text("Filme")],
        );
        let small = old(
            901,
            "Kinder",
            LibraryKind::Movies,
            &[&host.text("Filme/Kinder")],
        );
        // One of its two folders is its own: that one still comes over.
        let half = old(
            902,
            "Mehr",
            LibraryKind::Movies,
            &[&host.text("Filme/Kinder"), &host.text("Extra")],
        );
        let mut all = vec![big, small, half];
        if !big_first {
            all.reverse();
        }
        let (r, _) = go(&store, &source(all), &host);
        let row = |n: &str| r.libraries.iter().find(|l| l.name == n).unwrap();
        assert_eq!(row("Alle Filme").action, "adopt", "{big_first}");
        let kids = row("Kinder");
        assert_eq!((kids.action, kids.reason), ("skip", Some("inside")));
        assert_eq!(kids.with, ["Alle Filme"]);
        assert_eq!(row("Mehr").action, "create");
        assert_eq!(row("Mehr").roots[0].status, "inside");
        let mut got: Vec<(String, Vec<PathBuf>)> = libs(&store)
            .into_iter()
            .map(|l| (l.name, l.roots))
            .collect();
        got.sort();
        assert_eq!(
            got,
            [
                ("Alle Filme".to_owned(), vec![host.at("Filme")]),
                ("Mehr".to_owned(), vec![host.at("Extra")])
            ]
        );
    }
}

/// The larger library can not come over because somebody uses a part of it: the smaller one still
/// gets its own.
#[test]
fn a_skipped_larger_library_does_not_take_the_smaller_one_along() {
    let host = Host::new(&["Filme/Kinder"]);
    let store = Store::new();
    let kids = auto(&store, &host, "Filme/Kinder", LibraryKind::Movies);
    LibraryRepo::save_choices(&store, vec![], vec![(kids.id, LibraryKind::Movies)]).unwrap();
    let src = source(vec![
        old(
            900,
            "Alle Filme",
            LibraryKind::Movies,
            &[&host.text("Filme")],
        ),
        old(
            901,
            "Kinder",
            LibraryKind::Movies,
            &[&host.text("Filme/Kinder")],
        ),
    ]);
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[0].reason, Some("overlaps"));
    assert_eq!(r.libraries[0].with, ["Kinder"]);
    assert_eq!(
        (r.libraries[1].action, r.libraries[1].id),
        ("keep", Some(kids.id))
    );
}

/// `SWIFTLY_LIBRARIES` is the owner's word: those libraries keep name, kind and folders.
#[test]
fn libraries_named_from_outside_stay_as_they_are() {
    let host = Host::new(&["Films", "Films 4K", "Serien", "Neu"]);
    let store = Store::new();
    auto(&store, &host, "Films", LibraryKind::Movies);
    auto(&store, &host, "Films 4K", LibraryKind::Movies);
    auto(&store, &host, "Serien", LibraryKind::Mixed);
    let before: Vec<_> = libs(&store)
        .into_iter()
        .map(|l| (l.id, l.name, l.kind, l.roots))
        .collect();
    let src = source(vec![
        old(
            900,
            "Kino",
            LibraryKind::Movies,
            &[&host.text("Films"), &host.text("Films 4K")],
        ),
        old(901, "Shows", LibraryKind::Shows, &[&host.text("Serien")]),
        old(902, "Neu", LibraryKind::Movies, &[&host.text("Neu")]),
    ]);
    let named = LibrarySetup {
        named: true,
        first_run: false,
        ..setup(&host)
    };
    let (r, scan) = take_over(&store, &src, &named).unwrap();
    let after: Vec<_> = libs(&store)
        .into_iter()
        .map(|l| (l.id, l.name, l.kind, l.roots))
        .collect();
    assert_eq!(after, before);
    assert!(scan.is_empty());
    assert_eq!(
        (r.libraries[2].action, r.libraries[2].reason),
        ("skip", Some("named"))
    );
}

/// After the setup a library that holds more than the old one stays, however unused it is.
#[test]
fn after_the_setup_no_larger_library_gives_way() {
    let host = Host::new(&["x/films", "x/other"]);
    let store = Store::new();
    auto(&store, &host, "x", LibraryKind::Mixed);
    let src = source(vec![old(
        900,
        "Filme",
        LibraryKind::Movies,
        &[&host.text("x/films")],
    )]);
    let later = LibrarySetup {
        first_run: false,
        ..setup(&host)
    };
    let (r, _) = take_over(&store, &src, &later).unwrap();
    assert_eq!(r.libraries[0].reason, Some("overlaps"));
    assert_eq!(names(&store), ["x"]);
}

/// Only the database was copied: whether a library was switched off is not in there. The preview
/// says so, and the person can leave one out.
#[test]
fn a_library_can_be_left_out_when_the_source_does_not_know() {
    let host = Host::new(&["Filme", "Privat"]);
    let store = Store::new();
    auto(&store, &host, "Filme", LibraryKind::Movies);
    auto(&store, &host, "Privat", LibraryKind::Movies);
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    collection_folder(&jf, 901, "Privat", "movies", &[&host.text("Privat")]);
    let src = JellyfinReader::new(&jf.path).read().unwrap();
    let dry = LibrarySetup {
        dry_run: true,
        ..setup(&host)
    };
    let (plan, _) = take_over(&store, &src, &dry).unwrap();
    assert!(!plan.settings_known);
    let private = plan.libraries.iter().find(|l| l.name == "Privat").unwrap();
    let without = LibrarySetup {
        leave_out: vec![private.source],
        ..setup(&host)
    };
    let (r, _) = take_over(&store, &src, &without).unwrap();
    let row = r.libraries.iter().find(|l| l.name == "Privat").unwrap();
    assert_eq!((row.action, row.reason), ("skip", Some("deselected")));
    assert_eq!(names(&store), ["Filme"]);
    assert_eq!(r.left_out[0].name, "Privat");

    // One settings file of two is not enough either; both are.
    for (n, known) in [("Filme", false), ("Privat", true)] {
        let f = dir.path().join("root/default").join(n).join("options.xml");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "<L><Enabled>true</Enabled></L>").unwrap();
        let src = JellyfinReader::new(&jf.path).read().unwrap();
        let (plan, _) = take_over(&store, &src, &dry).unwrap();
        assert_eq!(plan.settings_known, known, "{n}");
    }
}

/// Home videos are films on disk: boot took their folder for a film library.
#[test]
fn missing_home_videos_keep_a_library_that_may_be_them() {
    let host = Host::new(&["Movies", "Clips"]);
    let store = Store::new();
    auto(&store, &host, "Movies", LibraryKind::Movies);
    auto(&store, &host, "Clips", LibraryKind::Movies);
    let src = source(vec![
        old(900, "Movies", LibraryKind::Movies, &[&host.text("Movies")]),
        old(
            901,
            "Familie",
            LibraryKind::Photos,
            &["/volume1/Heimvideos"],
        ),
    ]);
    let (r, _) = go(&store, &src, &host);
    assert!(r.left_out.is_empty(), "{:?}", r.left_out);
    assert_eq!(names(&store), ["Movies", "Clips"]);
}

struct Ready(SrcDb);
impl SourceReader for Ready {
    fn name(&self) -> &'static str {
        "ready"
    }
    fn read(&self) -> engine_domain::Result<SrcDb> {
        Ok(self.0.clone())
    }
}

/// Plex and Emby number their libraries: the second server's library 1 is not the first one's.
#[test]
fn a_second_server_with_the_same_ids_does_not_get_the_first_ones_libraries() {
    for known in [true, false] {
        let host = Host::new(&["Filme", "Privat"]);
        let store = Store::new();
        let film = auto(&store, &host, "Filme", LibraryKind::Movies);
        let private = auto(&store, &host, "Privat", LibraryKind::Movies);
        for (l, f) in [(&film, "A"), (&private, "B")] {
            let mut m = up(l, ItemKind::Movie, f, None, f, None);
            m.files = vec![file(l, f, &format!("{f}.mkv"), 1)];
            ItemRepo::upsert_batch(&store, vec![m]).unwrap();
        }
        let server = |sid: &str, folder: &str, film: &str| {
            let mut s = source(vec![old(
                1,
                "Movies",
                LibraryKind::Movies,
                &["/data/movies"],
            )]);
            s.server_id = known.then(|| sid.to_owned());
            let mut t = title(10, &format!("/data/movies/{film}/{film}.mkv"));
            t.name = film.into();
            t.top_parent = Some(id(1));
            s.items = vec![t];
            (s, vec![("/data/movies".to_owned(), host.text(folder))])
        };
        let (first, maps) = server("one", "Privat", "B");
        let with = LibrarySetup {
            path_maps: maps,
            first_run: false,
            ..setup(&host)
        };
        take_over(&store, &first, &with).unwrap();
        let (mut second, _) = server("two", "Filme", "A");
        second.users = vec![limited("kid", &[1])];
        read_through(&store);
        run_source(&store, &Ready(second), &opts(), None).unwrap();
        let p = policy(&store, "kid");
        assert!(
            !p.enabled_folders.contains(&private.id),
            "known: {known}, {p:?}"
        );
        assert_eq!(p.enabled_folders, [film.id], "known: {known}");
    }
}

fn limited(name: &str, folders: &[u32]) -> engine_import::SrcUser {
    engine_import::SrcUser {
        id: id(7000),
        name: name.into(),
        password: None,
        max_rating: None,
        rating_label: None,
        block_unrated: vec![],
        unrated_by_list: true,
        remote_bitrate_limit: None,
        perms: HashMap::from([(16, false)]),
        folders: folders.iter().map(|n| id(*n)).collect(),
        blocked_folders: vec![],
        has_avatar: false,
        avatar_path: None,
        rights: Default::default(),
    }
}

/// A child had only "Familie", which lies inside "Alle Filme" and did not come over by itself:
/// it must not get everything because one of its titles is in there. The admin is told.
#[test]
fn a_person_never_gets_a_library_with_titles_they_could_not_see() {
    let host = Host::new(&["Filme/Familie"]);
    let store = Store::new();
    auto(&store, &host, "Filme", LibraryKind::Movies);
    let mut src = source(vec![
        old(
            900,
            "Alle Filme",
            LibraryKind::Movies,
            &[&host.text("Filme")],
        ),
        old(
            901,
            "Familie",
            LibraryKind::Movies,
            &[&host.text("Filme/Familie")],
        ),
    ]);
    let mut films = title(1, &host.text("Filme/Krimi/Krimi.mkv"));
    films.name = "Krimi".into();
    films.top_parent = Some(id(900));
    let mut family = title(2, &host.text("Filme/Familie/Biene/Biene.mkv"));
    family.name = "Biene".into();
    family.top_parent = Some(id(901));
    host.file("Filme/Krimi/Krimi.mkv");
    host.file("Filme/Familie/Biene/Biene.mkv");
    src.items = vec![films, family];
    go(&store, &src, &host);
    let all = libs(&store).remove(0);
    let mut krimi = up(&all, ItemKind::Movie, "Krimi", None, "k", None);
    krimi.files = vec![file(&all, "Krimi", "Krimi.mkv", 1)];
    let mut biene = up(&all, ItemKind::Movie, "Biene", None, "b", None);
    biene.files = vec![file(&all, "Familie/Biene", "Biene.mkv", 1)];
    ItemRepo::upsert_batch(&store, vec![krimi, biene]).unwrap();

    let mut kid = limited("kid", &[901]);
    kid.rights.deletion_folders = vec![id(901)];
    let mut both = limited("both", &[901, 900]);
    both.id = id(7001);
    src.users = vec![kid, both];
    read_through(&store);
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    let p = policy(&store, "kid");
    assert!(p.enabled_folders.is_empty(), "{:?}", p.enabled_folders);
    assert!(p.enable_content_deletion_from_folders.is_empty());
    assert_eq!(policy(&store, "both").enabled_folders, [all.id]);
    let said: Vec<(&str, &str, &str, Option<&str>, &str)> = r
        .users
        .library_access
        .iter()
        .map(|n| {
            (
                n.user.as_str(),
                n.library.as_str(),
                n.reason,
                n.here.as_deref(),
                n.right,
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("kid", "Familie", "holds_more", Some("Alle Filme"), "watch"),
            ("kid", "Familie", "holds_more", Some("Alle Filme"), "delete"),
        ]
    );
}

/// Libraries made by hand: the same folder text, but more titles behind it than the old one had.
#[test]
fn an_equal_folder_text_alone_gives_no_right() {
    let store = Store::new();
    let l = LibraryRepo::create(
        &store,
        NewLibrary {
            name: "Alles".into(),
            kind: LibraryKind::Mixed,
            roots: vec!["/data".into()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let mut a = up(&l, ItemKind::Movie, "Biene", None, "a", None);
    a.files = vec![file(&l, "Filme/Biene", "Biene.mkv", 1)];
    let mut b = up(&l, ItemKind::Movie, "Geheim", None, "b", None);
    b.files = vec![file(&l, "Privat/Geheim", "Geheim.mkv", 1)];
    ItemRepo::upsert_batch(&store, vec![a, b]).unwrap();
    let mut src = source(vec![old(900, "Filme", LibraryKind::Movies, &["/data"])]);
    let mut t = title(1, "/data/Biene/Biene.mkv");
    t.name = "Biene".into();
    t.top_parent = Some(id(900));
    src.items = vec![t];
    src.users = vec![limited("kid", &[900])];
    read_through(&store);
    run_source(&store, &Ready(src), &opts(), None).unwrap();
    assert!(policy(&store, "kid").enabled_folders.is_empty());
}

/// Older Jellyfin servers forbid single libraries. That list decides alone, whatever the "all
/// libraries" switch says (`Folder.IsVisible`).
#[test]
fn a_blocked_library_stays_blocked() {
    let store = Store::new();
    let host = Host::new(&["Filme", "Serien"]);
    let film = auto(&store, &host, "Filme", LibraryKind::Movies);
    auto(&store, &host, "Serien", LibraryKind::Shows);
    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    collection_folder(&jf, 900, "Filme", "movies", &[&host.text("Filme")]);
    collection_folder(&jf, 901, "Serien", "tvshows", &[&host.text("Serien")]);
    jf.user(2, "kid", None, false, None);
    jf.c.execute(
        "INSERT INTO Preferences(Kind, UserId, Value) VALUES (2, ?1, ?2)",
        params![guid(2), guid(901).replace('-', "").to_lowercase()],
    )
    .unwrap();
    read_through(&store);
    run(&store, &jf.path, &opts()).unwrap();
    let p = policy(&store, "kid");
    assert!(!p.enable_all_folders);
    assert_eq!(p.enabled_folders, [film.id]);
}

/// Jellyfin's API says `null` for "no limit"; 0 is a limit, the strictest there is.
#[test]
fn the_api_gives_blocked_libraries_and_an_age_limit_of_zero() {
    use engine_import::{Flavor, HttpReader};
    let (a, b) = (
        "f137a2dd21bbc1b99aa5c0f6bf02a805",
        "a137a2dd21bbc1b99aa5c0f6bf02a805",
    );
    let s = start(Fake {
        data: Data {
            users: vec![
                json!({"Id": "11111111111141118111111111111111", "Name": "Kid",
                    "Policy": {"EnableAllFolders": true, "MaxParentalRating": 0,
                        "BlockedMediaFolders": [b]}}),
                json!({"Id": "21111111111141118111111111111111", "Name": "Big",
                    "Policy": {"EnableAllFolders": true, "MaxParentalRating": null,
                        "BlockedMediaFolders": ["Serien"]}}),
            ],
            folders: vec![
                json!({"Id": a, "Name": "Kino", "Type": "CollectionFolder"}),
                json!({"Id": b, "Name": "Serien", "Type": "CollectionFolder"}),
            ],
            ..Data::default()
        },
        mode: Mode::Normal,
        product: "Jellyfin Server",
        token: "tok",
        cap: 100,
        hits: Default::default(),
    });
    let db = HttpReader::new(Flavor::Jellyfin, &s.url, "tok")
        .read()
        .unwrap();
    let b = Id::from_hex(b).unwrap();
    assert_eq!(db.users[0].max_rating, Some(0));
    assert_eq!(db.users[0].blocked_folders, [b]);
    assert_eq!(db.users[1].max_rating, None);
    // Emby names them.
    assert!(db.users[1].blocked_folders.contains(&b));
}

// ---- Nobody sees more than before ----

/// The film `name` lies at `path` in the old library `lib`.
fn film_of(n: u32, lib: u32, path: &str, name: &str) -> SrcItem {
    let mut t = title(n, path);
    t.name = name.into();
    t.top_parent = Some(id(lib));
    t
}

/// The scan found these films (`folder/name.mkv` below the library's first folder).
fn scanned(store: &Store, l: &Library, films: &[(&str, &str)]) {
    let all = films
        .iter()
        .map(|(folder, name)| {
            let mut m = up(l, ItemKind::Movie, name, None, name, None);
            m.files = vec![file(l, folder, &format!("{name}.mkv"), 1)];
            m
        })
        .collect();
    ItemRepo::upsert_batch(store, all).unwrap();
}

fn person(n: u32, name: &str, folders: &[u32]) -> engine_import::SrcUser {
    let mut u = limited(name, folders);
    u.id = id(7000 + n);
    u.rights.deletion_folders = folders.iter().map(|f| id(*f)).collect();
    u
}

fn notes(r: &engine_import::Report) -> Vec<(String, &'static str, &'static str)> {
    let all = r.users.library_access.iter();
    all.map(|n| (n.user.clone(), n.reason, n.right)).collect()
}

/// "Kinder" and "Filme" were two folders and are one here: whoever had only one of them does not
/// get the other's films, whichever is listed first.
#[test]
fn two_old_libraries_in_one_folder_open_neither_to_the_wrong_person() {
    for kids_first in [true, false] {
        let host = Host::new(&["Filme"]);
        let store = Store::new();
        auto(&store, &host, "Filme", LibraryKind::Movies);
        let mut all = vec![
            old(901, "Kinder", LibraryKind::Movies, &["/old/kinder"]),
            old(900, "Alle", LibraryKind::Movies, &["/old/filme"]),
        ];
        if !kids_first {
            all.reverse();
        }
        let mut src = source(all);
        let mut here = Vec::new();
        for n in 0..8 {
            let (lib, dir) = if n < 3 {
                (901, "kinder")
            } else {
                (900, "filme")
            };
            let name = format!("F{n}");
            host.file(&format!("Filme/{name}/{name}.mkv"));
            let path = format!("/old/{dir}/{name}/{name}.mkv");
            src.items.push(film_of(n + 1, lib, &path, &name));
            here.push(name);
        }
        let (r, _) = go(&store, &src, &host);
        let row = |n: &str| r.libraries.iter().find(|l| l.name == n).unwrap();
        assert_eq!(
            row("Alle").action,
            "adopt",
            "the one with more titles there"
        );
        assert_eq!(row("Kinder").with, ["Alle"]);
        let l = libs(&store).remove(0);
        let films: Vec<(&str, &str)> = here.iter().map(|n| (n.as_str(), n.as_str())).collect();
        scanned(&store, &l, &films);
        src.users = vec![
            person(1, "kid", &[901]),
            person(2, "big", &[900]),
            person(3, "both", &[900, 901]),
        ];
        read_through(&store);
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        for who in ["kid", "big"] {
            let p = policy(&store, who);
            assert!(p.enabled_folders.is_empty(), "{who} {kids_first}");
            assert!(p.enable_content_deletion_from_folders.is_empty(), "{who}");
            for right in ["watch", "delete"] {
                assert!(notes(&r).contains(&(who.into(), "holds_more", right)));
            }
        }
        let p = policy(&store, "both");
        assert_eq!(p.enabled_folders, [l.id]);
        assert_eq!(p.enable_content_deletion_from_folders, [l.id]);
    }
}

/// The only old library is found in a folder with much more in it. The preview says so, and who had
/// that library does not get the rest. A few new titles are no reason: they would have come there too.
#[test]
fn a_folder_with_much_more_in_it_gives_no_right() {
    for (more, sees) in [(1, true), (12, false)] {
        let host = Host::new(&["Filme"]);
        let store = Store::new();
        auto(&store, &host, "Filme", LibraryKind::Movies);
        let mut src = source(vec![old(
            901,
            "Kinder",
            LibraryKind::Movies,
            &["/old/kinder"],
        )]);
        let mut here = Vec::new();
        for n in 0..4 + more {
            let name = format!("F{n}");
            host.file(&format!("Filme/{name}/{name}.mkv"));
            if n < 4 {
                let path = format!("/old/kinder/{name}/{name}.mkv");
                src.items.push(film_of(n + 1, 901, &path, &name));
            }
            here.push(name);
        }
        let (r, _) = go(&store, &src, &host);
        let row = serde_json::to_value(&r.libraries[0]).unwrap();
        assert_eq!(row["holdsMore"], json!(!sees), "{row}");
        let l = libs(&store).remove(0);
        let films: Vec<(&str, &str)> = here.iter().map(|n| (n.as_str(), n.as_str())).collect();
        scanned(&store, &l, &films);
        src.users = vec![person(1, "kid", &[901])];
        read_through(&store);
        let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
        assert_eq!(!policy(&store, "kid").enabled_folders.is_empty(), sees);
        assert_eq!(notes(&r).is_empty(), sees);
    }
}

/// Three films of twenty are also in another folder: that is not the moved library. The person is
/// asked for the folder instead.
#[test]
fn a_few_equal_titles_are_not_the_moved_folder() {
    let host = Host::new(&["Filme"]);
    let store = Store::new();
    let mut src = source(vec![old(
        901,
        "Kinder",
        LibraryKind::Movies,
        &["/old/kinder"],
    )]);
    for n in 0..20 {
        src.items
            .push(title(n + 1, &format!("/old/kinder/F{n}/F{n}.mkv")));
        if n % 7 == 0 {
            host.file(&format!("Filme/F{n}/F{n}.mkv"));
        }
    }
    let (r, _) = go(&store, &src, &host);
    assert_eq!(r.libraries[0].reason, Some("folder_missing"));
}

/// Jellyfin keeps a title in one library only, the one of its folder (`GetCollectionFolders`):
/// somebody with only the outer library never saw what lay in the inner one.
#[test]
fn the_outer_library_alone_does_not_open_the_inner_one() {
    let host = Host::new(&["Filme/Privat"]);
    let store = Store::new();
    auto(&store, &host, "Filme", LibraryKind::Movies);
    let mut src = source(vec![
        old(900, "Alle", LibraryKind::Movies, &[&host.text("Filme")]),
        old(
            901,
            "Privat",
            LibraryKind::Movies,
            &[&host.text("Filme/Privat")],
        ),
    ]);
    src.items = vec![
        film_of(1, 900, &host.text("Filme/A/A.mkv"), "A"),
        film_of(2, 901, &host.text("Filme/Privat/B/B.mkv"), "B"),
    ];
    host.file("Filme/A/A.mkv");
    host.file("Filme/Privat/B/B.mkv");
    go(&store, &src, &host);
    let l = libs(&store).remove(0);
    scanned(&store, &l, &[("A", "A"), ("Privat/B", "B")]);
    src.users = vec![person(1, "outer", &[900]), person(2, "both", &[900, 901])];
    read_through(&store);
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    assert!(policy(&store, "outer").enabled_folders.is_empty());
    assert!(notes(&r).contains(&("outer".into(), "holds_more", "watch")));
    assert_eq!(policy(&store, "both").enabled_folders, [l.id]);
}

/// A child here may see "kinder". The old "Filme" had that folder and another one: the child's
/// library stays what it is, the other folder gets its own.
#[test]
fn a_library_somebody_has_a_right_to_never_grows() {
    for (free_one, right) in [(true, "watch"), (false, "watch"), (true, "delete")] {
        let host = Host::new(&["kinder", "filme"]);
        let store = Store::new();
        let kids = auto(&store, &host, "kinder", LibraryKind::Movies);
        if free_one {
            auto(&store, &host, "filme", LibraryKind::Movies);
        }
        let mut p = engine_domain::Policy {
            enable_all_folders: false,
            ..Default::default()
        };
        if right == "watch" {
            p.enabled_folders = vec![kids.id];
        } else {
            p.enable_content_deletion_from_folders = vec![kids.id];
        }
        UserRepo::create(
            &store,
            engine_domain::NewUser {
                name: "child".into(),
                password_hash: None,
                policy: p,
                now: 1,
            },
        )
        .unwrap();
        let mut src = source(vec![old(
            900,
            "Alle Filme",
            LibraryKind::Movies,
            &[&host.text("kinder"), &host.text("filme")],
        )]);
        let (r, _) = go(&store, &src, &host);
        let got: Vec<(String, Vec<PathBuf>)> = libs(&store)
            .into_iter()
            .map(|l| (l.name, l.roots))
            .collect();
        assert_eq!(
            got,
            [
                ("kinder".to_owned(), vec![host.at("kinder")]),
                ("Alle Filme".to_owned(), vec![host.at("filme")]),
            ],
            "{free_one} {right}"
        );
        assert_eq!(libs(&store)[0].id, kids.id);
        let row = serde_json::to_value(&r.libraries[0]).unwrap();
        assert_eq!(row["beside"], json!(["kinder"]), "{row}");
        // Both stand for the old one, and a second run finds everything done.
        let (again, _) = go(&store, &src, &host);
        assert_eq!(again.libraries[0].action, "keep");
        src.users = vec![limited("anna", &[900])];
        read_through(&store);
        run_source(&store, &Ready(src), &opts(), None).unwrap();
        let mut want: Vec<Id> = libs(&store).iter().map(|l| l.id).collect();
        let mut p = policy(&store, "anna").enabled_folders;
        want.sort();
        p.sort();
        assert_eq!(p, want);
    }
}

/// Anna's and Papa's music were two folders of the same name, and only one is mounted: nobody knows
/// whose it is, so the person is asked.
#[test]
fn one_folder_for_two_old_ones_of_its_name_is_a_question() {
    for kind in [LibraryKind::Music, LibraryKind::Movies] {
        let host = Host::new(&["Musik"]);
        let store = Store::new();
        let mut src = source(vec![
            old(900, "Musik Anna", kind, &["/anna/Musik"]),
            old(901, "Musik Papa", kind, &["/papa/Musik"]),
        ]);
        let (r, _) = go(&store, &src, &host);
        let why: Vec<_> = r.libraries.iter().map(|l| l.reason).collect();
        assert_eq!(why, [Some("folder_missing"), Some("folder_missing")]);
        // With Papa's folder named the other one is still not guessed onto it.
        let map = LibrarySetup {
            path_maps: vec![("/papa/Musik".into(), host.text("Musik"))],
            ..setup(&host)
        };
        let (r, _) = take_over(&store, &src, &map).unwrap();
        assert_eq!(r.libraries[0].reason, Some("folder_missing"));
        assert_eq!(r.libraries[1].action, "create");
        // A single one is still found by its name.
        src.libraries.remove(0);
        let (r, _) = go(&Store::new(), &src, &host);
        assert_eq!(r.libraries[0].roots[0].status, "found");
    }
}

/// The admin took a folder out of a library that came over: a second run does not bring it back.
#[test]
fn a_folder_taken_out_here_stays_out() {
    let host = Host::new(&["a", "b", "c"]);
    let store = Store::new();
    let mut src = source(vec![old(
        900,
        "Kino",
        LibraryKind::Movies,
        &[&host.text("a"), &host.text("b")],
    )]);
    src.server_id = Some("one".into());
    go(&store, &src, &host);
    let (l, only) = (libs(&store).remove(0), vec![host.at("a")]);
    let keep = only.clone();
    store
        .db()
        .write_blocking(move |tx| engine_db::repo::library::update_roots(tx, l.id, keep))
        .unwrap();
    for _ in 0..2 {
        let (r, _) = go(&store, &src, &host);
        assert_eq!(libs(&store).len(), 1);
        assert_eq!(libs(&store)[0].roots, only);
        assert_eq!(r.libraries[0].action, "keep");
        assert_eq!(r.libraries[0].roots[1].status, "removed");
    }
    // A folder the old server got since is new, not taken out.
    src.libraries[0].roots.push(host.text("c"));
    go(&store, &src, &host);
    assert_eq!(libs(&store)[0].roots, [host.at("a"), host.at("c")]);
}

/// Emby names a library by two ids, and two libraries may have one name: which one is blocked is not
/// known, so both are, and the admin is told.
#[test]
fn a_block_that_fits_two_libraries_blocks_both() {
    let store = Store::new();
    let host = Host::new(&["a", "b", "c"]);
    for f in ["a", "b", "c"] {
        auto(&store, &host, f, LibraryKind::Movies);
    }
    let mut src = source(vec![
        old(900, "Filme", LibraryKind::Movies, &[&host.text("a")]),
        old(901, "Filme", LibraryKind::Movies, &[&host.text("b")]),
        old(902, "Serien", LibraryKind::Movies, &[&host.text("c")]),
    ]);
    // The second ids; nothing says which is whose.
    src.folders.insert(id(910), "Filme".into());
    src.folders.insert(id(911), "Filme".into());
    let mut kid = limited("kid", &[]);
    kid.perms = HashMap::from([(16, true)]);
    kid.blocked_folders = vec![id(911)];
    let mut anna = limited("anna", &[910, 902]);
    anna.id = id(7001);
    src.users = vec![kid, anna];
    read_through(&store);
    let r = run_source(&store, &Ready(src), &opts(), None).unwrap();
    let c = libs(&store)[2].id;
    for who in ["kid", "anna"] {
        let p = policy(&store, who);
        assert!(!p.enable_all_folders, "{who}");
        assert_eq!(p.enabled_folders, [c], "{who}");
        assert!(
            notes(&r).contains(&(who.into(), "same_name", "watch")),
            "{:?}",
            notes(&r)
        );
    }
}
