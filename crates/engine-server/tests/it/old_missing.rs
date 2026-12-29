//! An update from the last version that deleted missing titles by itself: titles that are missing
//! for longer than its 30 days survive the first start, the migrations and the nightly care, and
//! are the same titles when their files are back (real database, real scanner).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use engine_api_swiftly::HealthBoard;
use engine_db::Store;
use engine_domain::{Id, ItemRepo, LibraryKind, LibraryRepo, MetaRepo, NewLibrary};
use engine_scan::{Repos, ScanConfig, Scanner};
use engine_server::clock::{Clock, FakeClock};
use engine_server::config::Config;
use engine_server::dbsafe;
use engine_server::ops::Maintenance;
use engine_server::watchdog::Watchdog;
use rusqlite::Connection;

use super::identity::Probe;

const DAY: u64 = 86_400;
/// The database of 0.1.0-rc.1.132.
const OLD: i64 = 49;

/// Puts what `new` holds into a database made by the first 49 migrations alone, in its place.
fn make_old(new: &Path) {
    let mut steps: Vec<_> = std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../engine-db/migrations"
    ))
    .unwrap()
    .map(|e| e.unwrap().path())
    .filter(|p| p.extension().is_some_and(|x| x == "sql"))
    .collect();
    steps.sort();
    let old = new.with_file_name("old.db");
    let c = Connection::open(&old).unwrap();
    c.pragma_update(None, "foreign_keys", false).unwrap();
    for s in steps.iter().take(49) {
        c.execute_batch(&std::fs::read_to_string(s).unwrap())
            .unwrap();
    }
    c.pragma_update(None, "user_version", OLD).unwrap();
    c.execute("ATTACH ?1 AS new", [new.to_str().unwrap()])
        .unwrap();
    let tables: Vec<(String, String)> = c
        .prepare(
            "SELECT o.name, group_concat('\"' || k.name || '\"') FROM main.sqlite_master o \
             JOIN pragma_table_info(o.name, 'main') k \
             JOIN pragma_table_info(o.name, 'new') n ON n.name = k.name \
             WHERE o.type = 'table' AND o.name NOT LIKE 'item_fts%' AND o.name NOT LIKE 'sqlite_%' \
             GROUP BY o.name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (t, cols) in tables {
        c.execute_batch(&format!(
            "INSERT OR REPLACE INTO main.\"{t}\"({cols}) SELECT {cols} FROM new.\"{t}\""
        ))
        .unwrap();
    }
    c.execute_batch("DETACH new").unwrap();
    drop(c);
    for end in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{end}", new.display()));
    }
    std::fs::rename(&old, new).unwrap();
}

fn scan(store: &Store, cache: &Path, lib: Id) {
    let mut cfg = ScanConfig::new(cache);
    cfg.stable_interval = Duration::ZERO;
    Scanner::new(
        Repos::from_one(Arc::new(store.clone())),
        Arc::new(Probe),
        cfg,
    )
    .scan_library(lib)
    .unwrap();
}

#[test]
fn an_update_keeps_titles_that_are_missing_for_long_and_they_come_back_as_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(tmp.path()).unwrap();
    let cfg = Config {
        config_dir: r.join("config"),
        cache_dir: r.join("cache"),
        ..Config::default()
    };
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    std::fs::create_dir_all(&cfg.cache_dir).unwrap();
    let film = r.join("media/Heat (1995)/Heat (1995).mkv");
    let other = r.join("media/Ronin (1998)/Ronin (1998).mkv");
    for p in [&film, &other] {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    }
    std::fs::write(&film, b"the film that goes").unwrap();
    std::fs::write(&other, b"the film that stays").unwrap();

    // The household: a film with a place in a collection and a title typed by hand, then gone.
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    let new = NewLibrary {
        name: "Movies".into(),
        kind: LibraryKind::Movies,
        roots: vec![r.join("media")],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    };
    let lib = LibraryRepo::create(&store, new).unwrap().id;
    scan(&store, &cfg.cache_dir, lib);
    let c = Connection::open(cfg.db_path()).unwrap();
    let id: Vec<u8> = c
        .query_row(
            "SELECT id FROM item WHERE kind = 'movie' AND title = 'Heat'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(c);
    let id = Id::from_bytes(id.try_into().unwrap());
    let mine = MetaRepo::create_collection(&store, lib, "Mine", None, 1).unwrap();
    MetaRepo::add_collection_items(&store, mine, &[id], 1).unwrap();
    MetaRepo::set_locked_fields(&store, id, vec!["title".into()]).unwrap();
    std::fs::rename(&film, r.join("away.mkv")).unwrap();
    std::fs::remove_dir(film.parent().unwrap()).unwrap();
    scan(&store, &cfg.cache_dir, lib);
    let row = ItemRepo::by_id(&store, id).unwrap().unwrap();
    assert!(row.missing_since.is_some(), "the film is missing");
    store.db().close();
    drop(store);

    make_old(&cfg.db_path());
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let since = i64::try_from((now - 40 * DAY) * 1000).unwrap();
    let c = Connection::open(cfg.db_path()).unwrap();
    for t in ["item", "file", "dir"] {
        c.execute(
            &format!("UPDATE {t} SET missing_since = ?1 WHERE missing_since IS NOT NULL"),
            [since],
        )
        .unwrap();
    }
    c.execute(
        "UPDATE item SET title = 'Typed by hand' WHERE id = ?1",
        [id.as_bytes().as_slice()],
    )
    .unwrap();
    let version = |c: &Connection| -> i64 {
        c.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(version(&c), OLD);
    drop(c);

    // The update: first start, migrations, a scan and the nightly care, twice.
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert!(version(&Connection::open(cfg.db_path()).unwrap()) > OLD);
    let clock = Arc::new(FakeClock::new(now));
    let care = Maintenance::new(
        store.clone(),
        cfg.clone(),
        Arc::clone(&clock) as Arc<dyn Clock>,
        HealthBoard::default(),
        Watchdog::new(Arc::clone(&clock) as Arc<dyn Clock>),
    );
    let kept = |what: &str| {
        let row = ItemRepo::by_id(&store, id).unwrap();
        let row = row.unwrap_or_else(|| panic!("{what}: the film is gone"));
        assert_eq!(row.title, "Typed by hand", "{what}");
        let members = MetaRepo::collection_members(&store, mine).unwrap();
        assert_eq!(members, [id], "{what}: the place in the collection");
        row.missing_since
    };
    care.run_due();
    assert_eq!(kept("first start"), Some(since));
    scan(&store, &cfg.cache_dir, lib);
    clock.advance(DAY);
    assert!(care.run_due().optimize, "the daily care ran");
    assert_eq!(kept("daily care"), Some(since));

    std::fs::create_dir_all(film.parent().unwrap()).unwrap();
    std::fs::rename(r.join("away.mkv"), &film).unwrap();
    scan(&store, &cfg.cache_dir, lib);
    assert_eq!(kept("files are back"), None, "it is shown again");
    let c = Connection::open(cfg.db_path()).unwrap();
    let films: i64 = c
        .query_row("SELECT count(*) FROM item WHERE kind = 'movie'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(films, 2, "no second entry");
}
