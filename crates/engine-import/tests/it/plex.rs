#![allow(clippy::unwrap_used, clippy::expect_used)]
//! IMP-3: the Plex readers. The database reader on a fixture built from the PMS 1.43 table layout, the API reader
//! against a fake PMS rendered from the same fixture (so both must give the same report), and the guards.
use crate::common;

use common::fake_plex::{Mode, OWNER, Running, from_db, start};
use common::plex_fixture::{Px, SCHEMA, plex};
use common::*;
use engine_domain::UserRepo;
use engine_import::{
    Options, PlexDbReader, PlexReader, PlexTv, Report, SourceReader, SrcDb, probe_plex_db,
    run_source,
};

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

fn strip(mut r: Report) -> Report {
    r.skipped_types.clear();
    r.notes.clear();
    r
}

fn tokens() -> [(i64, &'static str); 3] {
    [(1, OWNER), (2, "tok-anna"), (3, "tok-ben")]
}

fn server(px: &Px, cap: usize) -> Running {
    let mut f = from_db(&px.c, cap, &tokens());
    f.home = vec![
        ("u-anna".into(), "Anna".into(), None, "tok-anna".into()),
        (
            "u-ben".into(),
            "Ben".into(),
            Some("1234".into()),
            "tok-ben".into(),
        ),
    ];
    start(f)
}

fn home(tv: &Running) -> PlexTv {
    PlexTv::new().at(&tv.url).pin("Ben", "1234")
}

fn item_named<'a>(db: &'a SrcDb, name: &str) -> Vec<&'a engine_import::SrcItem> {
    db.items.iter().filter(|i| i.name == name).collect()
}

#[test]
fn db_reader_reads_users_items_state_collections_playlists() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let db = PlexDbReader::new(&px.path).read().unwrap();
    assert_eq!(
        db.users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(),
        ["Owner", "Anna", "Ben"]
    );
    assert!(db.users.iter().all(|u| u.password.is_none()));
    assert_eq!(db.users[0].perms.get(&0), Some(&true));
    assert_eq!(db.users[1].perms.get(&0), Some(&false));
    // 6 movies, 1 series, 1 season, 1 episode; the artist is left out and counted.
    assert_eq!(db.items.len(), 9);
    assert_eq!(db.skipped_types.get("artist"), Some(&1));
    assert!(db.path_first);
    let heat = item_named(&db, "Heat")[0];
    assert_eq!(
        heat.path.as_deref(),
        Some("/media/Filme/Heat (1995)/Heat.mkv")
    );
    assert_eq!(heat.created_ms, Some(1_700_000_000_000));
    assert_eq!(heat.providers.len(), 2);
    // Two files: the first version decides, nothing breaks.
    assert_eq!(
        item_named(&db, "Double")[0].path.as_deref(),
        Some("/media/Filme/Double/Double 1080p.mkv")
    );
    // Episode: season number from the season row, series from the grandparent.
    let ep = item_named(&db, "Folge 1")[0];
    assert_eq!((ep.index, ep.parent_index), (Some(1), Some(1)));
    assert_eq!(
        ep.series_id,
        Some(item_named(&db, "The Battle for the Money")[0].id)
    );
    assert!(ep.providers.is_empty());
    assert!(db.folders.len() == 2, "only movie and show libraries");
    // 4 owner + 3 anna + 1 ben rows; the unknown account 99 is counted.
    assert_eq!(db.data.len(), 8);
    assert_eq!(db.skipped_data_rows, 1);
    let owner = db.users[0].id;
    let alien = item_named(&db, "Alien")[0].id;
    let a = db
        .data
        .iter()
        .find(|d| d.user == owner && d.item == alien)
        .unwrap();
    // check 6: the offset is the resume position in ms, no count means not played.
    assert_eq!((a.position_ms, a.played, a.play_count), (120_000, false, 0));
    let h = db
        .data
        .iter()
        .find(|d| d.user == owner && d.item == heat.id)
        .unwrap();
    assert!((h.played, h.play_count, h.last_played_ms) == (true, 2, Some(1_700_100_000_000)));
    let dune = item_named(&db, "Dune")[0].id;
    let d = db
        .data
        .iter()
        .find(|d| d.user == owner && d.item == dune)
        .unwrap();
    assert_eq!(
        (d.rating, d.favourite),
        (Some(10.0), false),
        "no favourite unless asked"
    );
    // check 5: two rows share a guid: both get Anna's state, nobody else's.
    let twins = item_named(&db, "Twin");
    assert_eq!(twins.len(), 2);
    for t in &twins {
        let rows: Vec<_> = db.data.iter().filter(|d| d.item == t.id).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].user, db.users[1].id);
    }
    assert_eq!(db.collections.len(), 1);
    assert_eq!(db.collections[0].name, "Pair");
    assert_eq!(
        db.collections[0].members,
        [heat.id, item_named(&db, "Alien")[0].id],
        "unknown member dropped, order kept"
    );
    assert_eq!(db.playlists.len(), 1);
    assert_eq!(
        db.playlists[0].members,
        [item_named(&db, "Dune")[0].id, heat.id]
    );
}

#[test]
fn favourites_from_ratings_is_an_explicit_switch() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let db = PlexDbReader::new(&px.path)
        .favourites_from_ratings(true)
        .read()
        .unwrap();
    assert_eq!(db.data.iter().filter(|d| d.favourite).count(), 1);
    let srv = server(&px, 100);
    let api = PlexReader::new(&srv.url, OWNER)
        .favourites_from_ratings(true)
        .read()
        .unwrap();
    assert_eq!(api.data.iter().filter(|d| d.favourite).count(), 1);
    let off = PlexReader::new(&srv.url, OWNER).read().unwrap();
    assert_eq!(off.data.iter().filter(|d| d.favourite).count(), 0);
}

#[test]
fn schema_guard_gives_readable_errors() {
    let dir = tempfile::tempdir().unwrap();
    // A column renamed by a future Plex.
    let renamed = SCHEMA.replace("\"view_offset\"", "\"resume_ms\"");
    let px = Px::create_with(dir.path(), &renamed);
    let e = PlexDbReader::new(&px.path).read().unwrap_err().to_string();
    assert!(
        e.contains("view_offset") && e.contains("metadata_item_settings"),
        "{e}"
    );
    // Not a Plex file at all: a Jellyfin database.
    let jdir = tempfile::tempdir().unwrap();
    let jf = Jf::create(jdir.path());
    let e = PlexDbReader::new(&jf.path).read().unwrap_err().to_string();
    assert!(e.contains("not a Plex library database"), "{e}");
    let e = PlexDbReader::new(dir.path().join("none.db"))
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("does not exist"), "{e}");
    let junk = dir.path().join("junk.db");
    std::fs::write(
        &junk,
        b"this is not sqlite at all, not even a little bit.....",
    )
    .unwrap();
    assert!(PlexDbReader::new(&junk).read().is_err());
    assert!(probe_plex_db(&junk).is_err());
}

#[test]
fn older_layout_without_soft_delete_columns_and_with_text_dates() {
    let dir = tempfile::tempdir().unwrap();
    let old: String = SCHEMA
        .lines()
        .map(|l| l.replace(", \"deleted_at\" dt_integer(8)", ""))
        .collect::<Vec<_>>()
        .join("\n");
    assert_ne!(old, SCHEMA, "the schema must have had deleted_at columns");
    let px = Px::create_with(dir.path(), &old);
    px.account(1, "Owner");
    px.section(1, "Movies", 1);
    px.c.execute(
        "INSERT INTO metadata_items(id, library_section_id, metadata_type, guid, title, year, added_at) VALUES (1,1,1,'com.plexapp.agents.themoviedb://949?lang=en','Heat',1995,'2021-03-04 12:00:00')",
        [],
    )
    .unwrap();
    px.file(1, 1, "/m/Heat.mkv");
    px.setting(
        1,
        "com.plexapp.agents.themoviedb://949?lang=en",
        None,
        None,
        Some(1),
        None,
    );
    px.c.execute(
        "UPDATE metadata_item_settings SET last_viewed_at = '2022-01-02 03:04:05'",
        [],
    )
    .unwrap();
    let db = PlexDbReader::new(&px.path).read().unwrap();
    assert_eq!(db.items.len(), 1);
    assert_eq!(
        db.items[0].providers.len(),
        1,
        "legacy guid gives the TMDB id"
    );
    assert_eq!(db.items[0].created_ms, Some(1_614_859_200_000));
    assert_eq!(db.data[0].last_played_ms, Some(1_641_092_645_000));
}

#[test]
fn import_matches_path_first_and_a_second_run_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let w = world();
    let reader = PlexDbReader::new(&px.path);
    let dry = run_source(&w.store, &reader, &opts(true), None).unwrap();
    let first = run_source(&w.store, &reader, &opts(false), None).unwrap();
    let second = run_source(&w.store, &reader, &opts(false), None).unwrap();
    // The dry run says what the real run then does.
    assert_eq!(strip(dry.clone()).users, strip(first.clone()).users);
    assert_eq!(dry.data.created, first.data.created);
    assert!(!first.is_noop());
    assert!(second.is_noop(), "{second:?}");
    assert_eq!(second.users.created, 0);
    // Path first: Heat has a TMDB id too, but the file decides.
    let m = &first.items["movie"];
    assert_eq!(
        (m.total, m.by_path, m.by_provider, m.by_name, m.unmatched),
        (6, 2, 0, 1, 3)
    );
    assert_eq!(first.items["series"].by_provider, 1);
    assert_eq!(first.items["episode"].by_path, 1);
    assert_eq!(first.users.created, 3);
    // Plex keeps the passwords at plex.tv: everybody waits for a first one, the owner too.
    assert_eq!(first.users.reset_required, 3);
    assert!(
        engine_domain::UserRepo::list(&w.store)
            .unwrap()
            .iter()
            .all(|u| u.password_missing())
    );
    assert_eq!(first.collections.created, 1);
    // The Plex list "Evening" lands as a playlist (owner unknown in a DB copy: the first admin or first person)
    // with the members that matched; the second run leaves it alone.
    assert_eq!(first.playlists.in_source, 1);
    assert_eq!(first.playlists.created, 1, "{:?}", first.playlists);
    assert!(first.playlists.members_added >= 1);
    assert_eq!(
        (second.playlists.created, second.playlists.existing),
        (0, 1)
    );
    let (lists, entries): (i64, i64) = w
        .store
        .db()
        .read_blocking(|c| {
            Ok((
                c.query_row("SELECT COUNT(*) FROM playlist", [], |r| r.get(0))
                    .unwrap(),
                c.query_row("SELECT COUNT(*) FROM playlist_entry", [], |r| r.get(0))
                    .unwrap(),
            ))
        })
        .unwrap();
    assert_eq!(
        (lists, entries),
        (1, i64::from(first.playlists.members_added))
    );
    // Unmatched titles with watch state are listed first.
    assert!(
        first
            .unmatched
            .iter()
            .any(|u| u.name == "Twin" && u.has_watch_data)
    );
}

#[test]
fn a_hundred_titles_on_another_mount_match_by_path_with_one_map() {
    use engine_domain::ItemKind;
    let store = engine_db::Store::new();
    let lib = engine_domain::LibraryRepo::create(
        &store,
        engine_domain::NewLibrary {
            name: "Filme".into(),
            kind: engine_domain::LibraryKind::Movies,
            roots: vec!["/data/Filme".into()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let batch: Vec<_> = (0..100)
        .map(|n| {
            let mut m = up(
                &lib,
                ItemKind::Movie,
                &format!("Film {n}"),
                Some(1900 + n),
                &format!("fp:{n}"),
                None,
            );
            m.files = vec![file(
                &lib,
                &format!("Film {n} ({})", 1900 + n),
                &format!("Film {n}.mkv"),
                1,
            )];
            m
        })
        .collect();
    engine_domain::ItemRepo::upsert_batch(&store, batch).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let px = Px::create(dir.path());
    px.account(1, "Owner");
    px.section(1, "Movies", 1);
    for n in 0..101i64 {
        // Film 100 is not in the engine; titles are distinct enough that names cannot rescue it.
        px.item(
            n + 1,
            Some(1),
            None,
            1,
            &format!("plex://movie/{n}"),
            &format!("Zzz{n}x"),
            Some(1900 + n),
            None,
            1,
        );
        px.file(
            n + 1,
            n + 1,
            &format!("/plexmount/Filme/Film {n} ({})/Film {n}.mkv", 1900 + n),
        );
    }
    let r = run_source(
        &store,
        &PlexDbReader::new(&px.path),
        &Options {
            path_maps: vec![("/plexmount".into(), "/data".into())],
            dry_run: true,
        },
        None,
    )
    .unwrap();
    let m = &r.items["movie"];
    assert_eq!((m.total, m.by_path, m.unmatched), (101, 100, 1));
    assert!(m.matched() as f64 * 100.0 / f64::from(m.total) >= 98.0);
    assert_eq!(r.unmatched.len(), 1);
}

/// Plex counts a view on the show as soon as one episode was seen: Ben is half way through the only one.
#[test]
fn a_show_brings_no_played_mark_from_the_file_nor_over_the_api() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    px.setting(
        3,
        "plex://show/battle",
        None,
        None,
        Some(1),
        Some(1_700_400_000),
    );
    px.setting(
        3,
        "plex://season/s1",
        None,
        None,
        Some(1),
        Some(1_700_400_000),
    );
    let srv = server(&px, 500);
    let api = PlexReader::new(&srv.url, OWNER).with_plex_tv(home(&srv));
    let file = PlexDbReader::new(&px.path);
    for reader in [&file as &dyn SourceReader, &api] {
        let w = world();
        run_source(&w.store, reader, &opts(false), None).unwrap();
        let ben = UserRepo::by_name(&w.store, "Ben").unwrap().unwrap().id;
        let rows = w
            .store
            .db()
            .read_blocking(|c| engine_db::repo::userdata::list_for_user(c, ben))
            .unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].played, rows[0].position_ms), (false, 30_000));
    }
}

#[test]
fn api_reader_gives_the_same_report_as_the_db_reader() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let w1 = world();
    let w2 = world();
    // Cap 2 forces many pages; the home users' tokens come through the fake plex.tv.
    let srv = server(&px, 2);
    let api = PlexReader::new(&srv.url, OWNER).with_plex_tv(home(&srv));
    for dry in [true, false] {
        let a = run_source(&w1.store, &PlexDbReader::new(&px.path), &opts(dry), None).unwrap();
        let b = run_source(&w2.store, &api, &opts(dry), None).unwrap();
        // The unknown account 99 exists only in the file.
        let (mut a, mut b) = (strip(a), strip(b));
        // The file does not say what anybody was kept from; plex.tv does.
        let unknown = |r: &Report| {
            r.users
                .library_access
                .iter()
                .all(|n| n.reason == "rights_unknown")
        };
        assert!(!a.users.library_access.is_empty() && unknown(&a));
        assert!(b.users.library_access.is_empty());
        for r in [&mut a, &mut b] {
            r.users.library_access.clear();
            (r.users.folder_limited, r.users.folder_limited_unresolved) = (0, 0);
        }
        a.data.dropped = 0;
        b.data.dropped = 0;
        a.data.skipped = 0;
        b.data.skipped = 0;
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::to_value(&b).unwrap(),
            "dry={dry}"
        );
    }
}

#[test]
fn api_paging_loses_and_doubles_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 2);
    let db = PlexReader::new(&srv.url, OWNER).read().unwrap();
    assert_eq!(db.items.len(), 9);
    let mut ids: Vec<_> = db.items.iter().map(|i| i.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 9);
    let pages = srv
        .fake
        .hits
        .lock()
        .unwrap()
        .iter()
        .filter(|h| h.contains("/all?") && h.contains("type=1"))
        .count();
    assert!(pages >= 3, "6 movies at 2 per page: {pages}");
    // Same ids as the file reader: one engine id per Plex id on both paths.
    let file = PlexDbReader::new(&px.path).read().unwrap();
    let mut a: Vec<_> = file
        .items
        .iter()
        .map(|i| (i.id, i.name.clone(), i.path.clone()))
        .collect();
    let mut b: Vec<_> = db
        .items
        .iter()
        .map(|i| (i.id, i.name.clone(), i.path.clone()))
        .collect();
    a.sort();
    b.sort();
    assert_eq!(a, b);
    assert_eq!(db.collections.len(), 1);
    assert_eq!(db.playlists.len(), 1, "no audio playlist on this server");
    assert_eq!(db.skipped_types.get("artist library"), Some(&1));
}

#[test]
fn without_plex_tv_only_the_owner_has_state_and_the_report_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 50);
    let db = PlexReader::new(&srv.url, OWNER).read().unwrap();
    assert_eq!(db.users.len(), 3);
    let owner = db.users[0].id;
    assert!(db.data.iter().all(|d| d.user == owner));
    assert!(
        db.notes
            .iter()
            .any(|n| n.contains("Anna") && n.contains("Ben")),
        "{:?}",
        db.notes
    );
    assert!(
        srv.fake
            .hits
            .lock()
            .unwrap()
            .iter()
            .all(|h| !h.contains("/api/v2/")),
        "plex.tv is never called unless asked"
    );
}

#[test]
fn a_pin_protected_home_user_needs_the_pin_and_friends_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    px.account(4, "Friend");
    let srv = server(&px, 50);
    let db = PlexReader::new(&srv.url, OWNER)
        .with_plex_tv(PlexTv::new().at(&srv.url))
        .read()
        .unwrap();
    let users: std::collections::HashMap<_, _> =
        db.users.iter().map(|u| (u.name.clone(), u.id)).collect();
    assert!(db.data.iter().any(|d| d.user == users["Anna"]));
    assert!(db.data.iter().all(|d| d.user != users["Ben"]));
    let notes = db.notes.join("\n");
    assert!(notes.contains("Ben is protected by a PIN"), "{notes}");
    assert!(notes.contains("Friend is not a home user"), "{notes}");
    assert!(!notes.contains("tok-") && !notes.contains(OWNER));
}

#[test]
fn tokens_are_never_echoed_or_put_in_a_url() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 50);
    let e = PlexReader::new(&srv.url, "wrong-token-123")
        .read()
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("refused the token") && !e.contains("wrong-token-123"),
        "{e}"
    );
    let r = PlexReader::new(&srv.url, OWNER).with_plex_tv(home(&srv));
    let dbg = format!("{r:?} {:?}", home(&srv));
    assert!(!dbg.contains(OWNER) && !dbg.contains("1234"), "{dbg}");
    r.read().unwrap();
    let hits = srv.fake.hits.lock().unwrap();
    assert!(
        hits.iter()
            .all(|h| !h.contains(OWNER) && !h.contains("tok-")),
        "tokens travel in the header only"
    );
}

#[test]
fn redirects_and_unsafe_addresses_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let mut f = from_db(&px.c, 10, &tokens());
    f.mode = Mode::Redirect;
    let srv = start(f);
    let e = PlexReader::new(&srv.url, OWNER)
        .read()
        .unwrap_err()
        .to_string();
    assert!(e.contains("redirect"), "{e}");
    for bad in [
        "http://169.254.169.254/",
        "http://[fd00:ec2::254]/",
        "ftp://host/",
        "http://u:p@127.0.0.1:1/",
        "http://0.0.0.0:32400",
    ] {
        let e = PlexReader::new(bad, OWNER).read().unwrap_err().to_string();
        assert!(e.contains("server address"), "{bad}: {e}");
    }
    // The plex.tv address follows the same rules.
    let srv = server(&px, 10);
    let r =
        PlexReader::new(&srv.url, OWNER).with_plex_tv(PlexTv::new().at("http://169.254.169.254"));
    let db = r.read().unwrap();
    assert!(
        db.notes.iter().any(|n| n.starts_with("plex.tv:")),
        "{:?}",
        db.notes
    );
}

#[test]
fn not_a_plex_server_and_probe() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 10);
    let p = engine_import::probe_plex_server(&srv.url).unwrap();
    assert!(p.claimed && p.version == "1.43.5");
    let e = engine_import::probe_plex_server("http://127.0.0.1:1")
        .unwrap_err()
        .to_string();
    assert!(e.contains("did not answer"), "{e}");
}

/// IMP-4: the unified request reaches Plex through a database copy and through the API.
#[test]
fn unified_request_runs_plex_file_and_api() {
    use engine_import::{Mode as ImportMode, Request, Source, run_request};
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 3);
    let req = |mode, location: String, token: Option<String>| Request {
        source: Source::Plex,
        mode,
        location,
        token,
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: true,
        images_dir: None,
        favourites_from_ratings: false,
    };
    let w = world();
    let file = run_request(
        &w.store,
        &req(ImportMode::File, px.path.display().to_string(), None),
        None,
    )
    .unwrap();
    assert_eq!(file.users.in_jellyfin, 3);
    let api = run_request(
        &w.store,
        &req(ImportMode::Api, srv.url.clone(), Some(OWNER.into())),
        None,
    )
    .unwrap();
    assert_eq!(api.users.in_jellyfin, 3);
    // Real run then a second run: nothing new.
    let mut real = req(ImportMode::File, px.path.display().to_string(), None);
    real.dry_run = false;
    let first = run_request(&w.store, &real, None).unwrap();
    assert!(first.users.created > 0);
    assert_eq!(run_request(&w.store, &real, None).unwrap().users.created, 0);
    // Plex without a token over the API is refused before any request.
    assert!(run_request(&w.store, &req(ImportMode::Api, srv.url.clone(), None), None).is_err());
}

/// Only plex.tv knows what the others are kept from, and the app does not ask it: they start without
/// a library, and the admin reads it for each of them.
#[test]
fn without_plex_tv_only_the_owner_gets_libraries() {
    use engine_domain::UserRepo;
    use engine_import::{Mode as ImportMode, Request, Source, run_request};
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    let srv = server(&px, 50);
    let mode = |api: bool| Request {
        source: Source::Plex,
        mode: if api {
            ImportMode::Api
        } else {
            ImportMode::File
        },
        location: if api {
            srv.url.clone()
        } else {
            px.path.display().to_string()
        },
        token: api.then(|| OWNER.into()),
        path_maps: vec![],
        dry_run: false,
        images_dir: None,
        favourites_from_ratings: false,
    };
    for api in [true, false] {
        let w = world();
        read_through(&w.store);
        let r = run_request(&w.store, &mode(api), None).unwrap();
        let of = |n: &str| UserRepo::by_name(&w.store, n).unwrap().unwrap().policy;
        assert!(of("Owner").enable_all_folders);
        for who in ["Anna", "Ben"] {
            let p = of(who);
            assert!(
                !p.enable_all_folders && p.enabled_folders.is_empty(),
                "{api}"
            );
            let notes: Vec<_> = r
                .users
                .library_access
                .iter()
                .filter(|n| n.user == who)
                .collect();
            assert_eq!(notes.len(), 1, "{api}");
            assert_eq!(notes[0].reason, "rights_unknown");
        }
    }
}

/// With plex.tv: whatever part of the answer is missing or not understood closes that person's
/// libraries, and what the listing says about their limits is not thrown away.
#[test]
fn a_plex_answer_with_a_gap_opens_nothing() {
    use serde_json::json;
    let ben = |extra: serde_json::Value, pin: bool, refused: bool| {
        let dir = tempfile::tempdir().unwrap();
        let px = plex(dir.path());
        let mut f = from_db(&px.c, 50, &tokens());
        let pin = pin.then(|| "1234".to_owned());
        f.home = vec![("u-ben".into(), "Ben".into(), pin, "tok-ben".into())];
        f.home_extra.insert("u-ben".into(), extra);
        if refused {
            f.refuses.push("tok-ben".into());
        }
        let srv = start(f);
        let r = PlexReader::new(&srv.url, OWNER).with_plex_tv(PlexTv::new().at(&srv.url));
        let db = r.read().unwrap();
        db.users.iter().find(|u| u.name == "Ben").unwrap().clone()
    };
    let twelve = json!({"filterMovies": "contentRating=de%2F0%2Cde%2F12"});
    let ok = ben(twelve.clone(), false, false);
    assert!(!ok.rights.unknown);
    assert_eq!(ok.rating_label.as_deref(), Some("de/12"));
    // A PIN nobody gave: the limit from the listing stays.
    let pin = ben(twelve.clone(), true, false);
    assert!(pin.rights.unknown);
    assert_eq!(pin.rating_label.as_deref(), Some("de/12"));
    // The list of their libraries was refused.
    assert!(ben(twelve, false, true).rights.unknown);
    for odd in [
        json!({"filterMovies": "contentRating=br%2FL"}),
        json!({"filterMovies": "label=Kinder"}),
        json!({"filterTelevision": "contentRating!=R"}),
        json!({"restricted": true, "restrictionProfile": "someday"}),
    ] {
        assert!(ben(odd.clone(), false, false).rights.unknown, "{odd}");
    }
}

/// Plex lets two people have the same name. Each gets an account, on the first import already.
#[test]
fn two_plex_people_of_one_name_get_two_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let px = plex(dir.path());
    px.c.execute("INSERT INTO accounts(id, name) VALUES (7, 'Ben')", [])
        .unwrap();
    let w = world();
    let renamed = serde_json::json!([{ "from": "Ben", "to": "Ben (2)" }]);
    let people = PlexDbReader::new(&px.path).read().unwrap().users.len();
    for dry in [true, false, false] {
        let r = run_source(&w.store, &PlexDbReader::new(&px.path), &opts(dry), None).unwrap();
        let r = serde_json::to_value(r).unwrap();
        assert_eq!(r["users"]["renamed"], renamed, "dry={dry}");
    }
    let ids: Vec<_> = ["Ben", "Ben (2)"]
        .map(|n| UserRepo::by_name(&w.store, n).unwrap().unwrap().id)
        .into();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(UserRepo::list(&w.store).unwrap().len(), people);
}
