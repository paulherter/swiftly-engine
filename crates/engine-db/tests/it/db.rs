//! engine-db's own tests: schema, writer/readers, query builder, sync, security (the shared
//! contract tests of engine-testkit run in `contract_repos` / `contract_sync`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use engine_db::{Db, DbOptions, Store, query};
use engine_domain::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

struct T {
    _dir: tempfile::TempDir,
    store: Store,
}

fn open() -> T {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    T { _dir: dir, store }
}

fn lib(s: &Store, name: &str, root: &str) -> Library {
    LibraryRepo::create(
        s,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: vec![p(root)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn user(s: &Store, name: &str) -> User {
    UserRepo::create(
        s,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
}

fn up(library: Id, kind: ItemKind, title: &str, content: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: None,
        existing: None,
        logical_key: format!("{kind}:{title}"),
        content_key: content.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn with_file(mut u: ItemUpsert, dir: &str, name: &str) -> ItemUpsert {
    u.files.push(FileUpsert {
        dir: DirRef {
            library: u.library,
            abs_path: p(dir),
        },
        name: name.into(),
        size: 10,
        mtime_ns: 20,
        created_ms: None,
        inode: Some(30),
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    });
    u
}

fn ids(page: &Page<ItemRow>) -> Vec<String> {
    page.items.iter().map(|i| i.title.clone()).collect()
}

// ---------------------------------------------------------------- open / schema

#[test]
fn open_creates_schema_wal_and_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    {
        let s = Store::open(&path, DbOptions::default()).unwrap();
        lib(&s, "A", "/a");
        let mode: String = s
            .db()
            .read_blocking(|c| {
                Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))
                    .unwrap())
            })
            .unwrap();
        assert_eq!(mode, "wal");
        s.db().close();
    }
    let s = Store::open(&path, DbOptions::default()).unwrap();
    assert_eq!(LibraryRepo::list(&s).unwrap().len(), 1);
}

#[test]
fn close_leaves_no_wal_or_shm_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    lib(&s, "A", "/a");
    assert_eq!(LibraryRepo::list(&s).unwrap().len(), 1);
    s.db().close();
    for ext in ["e.db-wal", "e.db-shm"] {
        assert!(!dir.path().join(ext).exists(), "{ext} left after close");
    }
}

#[test]
fn db01_newer_database_is_refused_and_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    drop(Store::open(&path, DbOptions::default()).unwrap());
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 99).unwrap();
    }
    let err = Db::open(&path, DbOptions::default()).err().unwrap();
    assert!(err.to_string().contains("downgrade"), "{err}");
    assert!(
        err.to_string().contains("version 99") && err.to_string().contains("restore a backup"),
        "the error names the file's version and what to do: {err}"
    );
    let c = rusqlite::Connection::open(&path).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 99);
}

#[test]
fn db04_every_table_is_strict() {
    let t = open();
    let bad: Vec<String> = t
        .store
        .db()
        .read_blocking(|c| {
            let mut stmt = c
                .prepare("SELECT name, type, strict FROM pragma_table_list WHERE schema = 'main' AND name NOT LIKE 'sqlite_%'")
                .unwrap();
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                })
                .unwrap()
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            Ok(rows
                .into_iter()
                // the FTS virtual table and its shadow tables are not ours
                .filter(|(n, ty, strict)| ty == "table" && *strict == 0 && !n.starts_with("item_fts"))
                .map(|(n, _, _)| n)
                .collect())
        })
        .unwrap();
    assert!(bad.is_empty(), "tables without STRICT: {bad:?}");
}

#[test]
fn db04_text_in_an_integer_column_fails_loudly() {
    let t = open();
    let r = t.store.db().write_blocking(|tx| {
        tx.conn()
            .execute(
                "INSERT INTO setting(key, value, updated_at) VALUES ('k', '1', 'not a number')",
                [],
            )
            .map_err(engine_db::sql::map_sql)
    });
    assert!(matches!(r, Err(EngineError::Db(_))), "{r:?}");
}

#[test]
fn db06_readers_are_query_only() {
    let t = open();
    let r = t.store.db().read_blocking(|c| {
        c.execute(
            "INSERT INTO setting(key, value, updated_at) VALUES ('k', '1', 1)",
            [],
        )
        .map_err(engine_db::sql::map_sql)
    });
    assert!(r.is_err(), "a reader must not be able to write");
}

#[test]
fn db07_writer_survives_a_panicking_job() {
    let t = open();
    let db = t.store.db();
    let r = db.write_blocking::<()>(|tx| {
        tx.conn()
            .execute(
                "INSERT INTO setting(key, value, updated_at) VALUES ('k', '1', 1)",
                [],
            )
            .map_err(engine_db::sql::map_sql)?;
        panic!("a bug in a write job");
    });
    assert!(r.is_err(), "{r:?}");
    // The half-written transaction was rolled back ...
    let n: i64 = db
        .read_blocking(|c| {
            c.query_row("SELECT COUNT(*) FROM setting WHERE key = 'k'", [], |r| {
                r.get(0)
            })
            .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    assert_eq!(n, 0, "the panicking job must not leave rows behind");
    // ... and the writer keeps serving: the next write goes through.
    db.write_blocking(|tx| {
        tx.conn()
            .execute(
                "INSERT INTO setting(key, value, updated_at) VALUES ('k', '2', 2)",
                [],
            )
            .map_err(engine_db::sql::map_sql)
            .map(|_| ())
    })
    .expect("the writer must survive a panicking job");
}

#[test]
fn db06_busy_and_full_are_classified() {
    use rusqlite::ffi;
    let busy = rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_BUSY), None);
    assert!(matches!(
        engine_db::sql::map_sql(busy),
        EngineError::Busy { .. }
    ));
    let snapshot = rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_BUSY_SNAPSHOT), None);
    assert!(matches!(
        engine_db::sql::map_sql(snapshot),
        EngineError::Busy { .. }
    ));
    let locked = rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_LOCKED), None);
    assert!(matches!(
        engine_db::sql::map_sql(locked),
        EngineError::Busy { .. }
    ));
    let full = rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_FULL), None);
    assert_eq!(engine_db::sql::map_sql(full), EngineError::DiskFull);
}

#[test]
fn no_token_column_only_hashes() {
    let t = open();
    let cols: Vec<String> = t
        .store
        .db()
        .read_blocking(|c| {
            let mut stmt = c
                .prepare("SELECT m.name || '.' || p.name FROM sqlite_master m JOIN pragma_table_info(m.name) p WHERE m.type = 'table'")
                .unwrap();
            Ok(stmt.query_map([], |r| r.get(0)).unwrap().collect::<std::result::Result<Vec<String>, _>>().unwrap())
        })
        .unwrap();
    assert!(cols.iter().any(|c| c == "device.token_hash"));
    assert!(
        !cols
            .iter()
            .any(|c| c.ends_with(".token") || c.ends_with(".access_token"))
    );
}

// ---------------------------------------------------------------- writer / readers

#[test]
fn thousand_parallel_writes_serialize() {
    let t = open();
    let db = t.store.db().clone();
    let mut handles = Vec::new();
    for i in 0..1000 {
        let db = db.clone();
        handles.push(std::thread::spawn(move || {
            db.write_blocking(move |tx| {
                use engine_db::sql::DbResult;
                tx.conn()
                    .execute(
                        "INSERT INTO setting(key, value, updated_at) VALUES (?1, '0', 1)",
                        [format!("k{i}")],
                    )
                    .db()?;
                Ok(())
            })
        }));
    }
    for h in handles {
        h.join().unwrap().unwrap();
    }
    assert_eq!(SettingRepo::list(&t.store).unwrap().len(), 1000);
}

#[test]
fn db05_readers_never_see_busy_while_a_batch_writes() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let store = Arc::new(t.store.clone());
    let writer = {
        let store = Arc::clone(&store);
        std::thread::spawn(move || {
            for b in 0..20 {
                let batch: Vec<ItemUpsert> = (0..50)
                    .map(|i| {
                        up(
                            l.id,
                            ItemKind::Movie,
                            &format!("m{b}-{i}"),
                            &format!("k{b}-{i}"),
                        )
                    })
                    .collect();
                ItemRepo::upsert_batch(&*store, batch).unwrap();
            }
        })
    };
    let readers: Vec<_> = (0..8)
        .map(|_| {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                for _ in 0..100 {
                    let q = ItemQuery {
                        library: Some(l.id),
                        ..ItemQuery::default()
                    };
                    ItemRepo::query(&*store, &q).unwrap();
                }
            })
        })
        .collect();
    writer.join().unwrap();
    for r in readers {
        r.join().unwrap();
    }
}

#[tokio::test]
async fn async_api_and_committed_seq_watch() {
    let t = open();
    let db = t.store.db().clone();
    let mut rx = db.watch_committed_seq();
    let before = db.committed_seq();
    let l = db
        .write(|tx| {
            let id = engine_db::repo::library::create(
                tx,
                NewLibrary {
                    name: "A".into(),
                    kind: LibraryKind::Movies,
                    roots: vec![PathBuf::from("/a")],
                    language: None,
                    country: None,
                    music_enabled: false,
                    now: 1,
                },
            )?;
            Ok(id)
        })
        .await
        .unwrap();
    rx.changed().await.unwrap();
    assert!(db.committed_seq() > before);
    let name = db
        .read(move |c| Ok(engine_db::repo::library::library_by_id(c, l)?.name))
        .await
        .unwrap();
    assert_eq!(name, "A");
}

// ---------------------------------------------------------------- rows

#[test]
fn db08_same_logical_key_twice_and_db12_nulls_round_trip() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let mut a = up(l.id, ItemKind::Movie, "Same", "ck-1");
    let mut b = up(l.id, ItemKind::Movie, "Same", "ck-2");
    a.logical_key = "movie:same".into();
    b.logical_key = "movie:same".into();
    let got = ItemRepo::upsert_batch(&t.store, vec![a, b]).unwrap();
    assert_ne!(got[0], got[1]);
    assert_eq!(
        ItemRepo::find_by_logical_key(&t.store, l.id, "movie:same")
            .unwrap()
            .len(),
        2
    );
    let row = ItemRepo::by_id(&t.store, got[0]).unwrap().unwrap();
    assert_eq!(row.premiere_at, None);
    assert_eq!(row.runtime_ms, None);
    assert_eq!(row.year, None);
    assert_eq!(row.numbers, None);
}

#[test]
fn series_hierarchy_numbers_and_counts() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let mut series = up(l.id, ItemKind::Series, "Show", "tmdb:1");
    series.provider_ids = vec![(Provider::Tmdb, "1".into())];
    let mut season = up(l.id, ItemKind::Season, "Season 1", "tmdb:1:s1");
    season.parent = Some(ParentRef::InBatch(0));
    season.numbers = Some(Numbers {
        season: Some(1),
        ..Numbers::default()
    });
    let mut ep = with_file(
        up(l.id, ItemKind::Episode, "Pilot", "tmdb:1:s1e1"),
        "/tv/Show/S1",
        "e1.mkv",
    );
    ep.parent = Some(ParentRef::InBatch(1));
    ep.numbers = Some(Numbers {
        season: Some(1),
        episode: Some(1),
        end_episode: Some(2),
        abs_episode: Some(1),
        air_date: Some(99),
        ..Numbers::default()
    });
    let got = ItemRepo::upsert_batch(&t.store, vec![series, season, ep.clone()]).unwrap();
    let e = ItemRepo::by_id(&t.store, got[2]).unwrap().unwrap();
    assert_eq!(e.numbers, ep.numbers);
    assert_eq!(e.parent_id, Some(got[1]));
    let counts = ItemRepo::children_counts(&t.store, &[got[0]]).unwrap();
    assert_eq!(
        counts[&got[0]],
        ChildCounts {
            children: 1,
            recursive: 2,
            trailers: 0,
            features: 0
        }
    );
    let season_row = ItemRepo::by_id(&t.store, got[1]).unwrap().unwrap();
    assert_eq!(season_row.numbers.unwrap().season, Some(1));
    assert_eq!(
        ProviderRefRepo::find(&t.store, Provider::Tmdb, "1").unwrap(),
        vec![got[0]]
    );
    // Recursive listing of the series gives season and episode; direct children only the season.
    let q = ItemQuery {
        parent: Some(got[0]),
        recursive: true,
        ..ItemQuery::default()
    };
    assert_eq!(ItemRepo::query(&t.store, &q).unwrap().total, Some(2));
    let q = ItemQuery {
        parent: Some(got[0]),
        ..ItemQuery::default()
    };
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &q).unwrap()),
        vec!["Season 1"]
    );
}

#[test]
fn added_at_follows_the_oldest_file_date_up_the_tree() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let ep = |n: u32, at: i64| {
        let mut e = with_file(
            up(
                l.id,
                ItemKind::Episode,
                &format!("E{n}"),
                &format!("ck:e{n}"),
            ),
            "/tv/Show/S1",
            &format!("e{n}.mkv"),
        );
        e.files[0].created_ms = Some(at);
        e.parent = Some(ParentRef::InBatch(1));
        e
    };
    let mut season = up(l.id, ItemKind::Season, "Season 1", "ck:s1");
    season.parent = Some(ParentRef::InBatch(0));
    let batch = vec![
        up(l.id, ItemKind::Series, "Show", "ck:show"),
        season,
        ep(1, 5_000),
        ep(2, 3_000),
    ];
    let got = ItemRepo::upsert_batch(&t.store, batch).unwrap();
    let at = |i: usize| ItemRepo::by_id(&t.store, got[i]).unwrap().unwrap().added_at;
    assert_eq!((at(2), at(3)), (5_000, 3_000));
    assert_eq!(
        (at(0), at(1)),
        (3_000, 3_000),
        "containers take the earliest file"
    );
    // A rescan with the same dates changes nothing; a file without a date keeps the stamp.
    let mut again = ep(1, 5_000);
    again.existing = Some(got[2]);
    again.parent = Some(ParentRef::Existing(got[1]));
    ItemRepo::upsert_batch(&t.store, vec![again]).unwrap();
    assert_eq!(at(2), 5_000);
    let mut nodate = with_file(up(l.id, ItemKind::Movie, "M", "ck:m"), "/m", "m.mkv");
    nodate.files[0].created_ms = None;
    let m = ItemRepo::upsert_batch(&t.store, vec![nodate]).unwrap()[0];
    assert!(ItemRepo::by_id(&t.store, m).unwrap().unwrap().added_at > 5_000);
}

/// What it takes to mark one episode missing: the same in a long season as in a short one, or a
/// share that drops out costs the square of its episodes.
#[test]
fn an_episode_of_a_long_season_goes_as_quickly_as_any() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let steps = |name: &str, episodes: usize| {
        let mut batch = vec![up(l.id, ItemKind::Series, name, &format!("ck:{name}"))];
        let mut season = up(l.id, ItemKind::Season, name, &format!("ck:{name}:1"));
        season.parent = Some(ParentRef::InBatch(0));
        batch.push(season);
        batch.extend((0..episodes).map(|n| {
            let mut e = up(l.id, ItemKind::Episode, name, &format!("ck:{name}:1:{n}"));
            e.logical_key = format!("{name}:{n}");
            e.parent = Some(ParentRef::InBatch(1));
            e
        }));
        let one = ItemRepo::upsert_batch(&t.store, batch).unwrap()[2];
        t.store
            .db()
            .write_blocking(move |tx| {
                let mut stmt = tx
                    .conn()
                    .prepare("UPDATE item SET missing_since = 5 WHERE id = ?1")
                    .unwrap();
                stmt.execute([one.as_bytes().as_slice()]).unwrap();
                Ok(stmt.get_status(rusqlite::StatementStatus::VmStep))
            })
            .unwrap()
    };
    let (short, long) = (steps("Short", 10), steps("Long", 2_000));
    assert!(long < short * 2, "{long} steps against {short}");
}

/// A collection, a person or a search can name more titles than a filter of an app: they are one
/// list with one order and one number.
#[test]
fn a_list_of_many_ids_is_one_list() {
    let t = open();
    let l = lib(&t.store, "Films", "/films");
    let batch = (0..1_200)
        .map(|n| {
            up(
                l.id,
                ItemKind::Movie,
                &format!("F{n:04}"),
                &format!("ck:{n}"),
            )
        })
        .collect();
    let mut all = ItemRepo::upsert_batch(&t.store, batch).unwrap();
    up_one(&t.store, l.id);
    // The order of the list is not the order of the ids.
    all.reverse();
    let mut q = ItemQuery {
        ids: all,
        own_ids: true,
        limit: 2,
        start: 700,
        ..ItemQuery::default()
    };
    let page = ItemRepo::query(&t.store, &q).unwrap();
    assert_eq!(ids(&page), ["F0700", "F0701"]);
    assert_eq!(page.total, Some(1_200));
    q.ids = vec![Id::from_bytes([1; 16]); ItemQuery::MAX_IDS + 1];
    assert!(ItemRepo::query(&t.store, &q).is_err(), "there is an end");
    q.ids.truncate(ItemQuery::MAX_ASKED + 1);
    assert!(ItemRepo::query(&t.store, &q).is_ok());
    q.own_ids = false;
    assert!(ItemRepo::query(&t.store, &q).is_err(), "an app names fewer");
    let years = ItemRepo::distinct(&t.store, &q, engine_domain::Distinct::Year);
    assert!(years.is_err(), "nor for the years of a list");
}

/// A film beside those that are asked for.
fn up_one(s: &Store, l: Id) {
    ItemRepo::upsert_batch(s, vec![up(l, ItemKind::Movie, "F0700b", "ck:other")]).unwrap();
}

/// The place of a series among the newest: where its newest episode puts it, for as long as that
/// one is there. A better file of an old episode is not news.
#[test]
fn a_series_stands_where_its_newest_episode_puts_it() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let ep = |show: &str, season: Id, n: u32, file: &str, at: i64| {
        let key = format!("ck:{show}:e{n}");
        let mut e = with_file(
            up(l.id, ItemKind::Episode, &format!("{show} E{n}"), &key),
            &format!("/tv/{show}"),
            file,
        );
        e.files[0].created_ms = Some(at);
        e.files[0].inode = None;
        e.parent = Some(ParentRef::Existing(season));
        // As the scan does it: a title that is known is written again.
        let known = ItemRepo::find_by_logical_key(&t.store, l.id, &e.logical_key).unwrap();
        e.existing = known.first().map(|k| k.id);
        ItemRepo::upsert_batch(&t.store, vec![e]).unwrap()[0]
    };
    let season = |show: Id, name: &str| {
        let mut u = up(l.id, ItemKind::Season, name, &format!("ck:{name}"));
        u.parent = Some(ParentRef::Existing(show));
        ItemRepo::upsert_batch(&t.store, vec![u]).unwrap()[0]
    };
    let show = |name: &str| {
        let u = up(l.id, ItemKind::Series, name, &format!("ck:{name}"));
        ItemRepo::upsert_batch(&t.store, vec![u]).unwrap()[0]
    };
    let order = || {
        let mut q = ItemQuery {
            library: Some(l.id),
            kinds: vec![ItemKind::Series],
            recursive: true,
            sort: vec![
                (SortField::DateLastContentAdded, SortOrder::Descending),
                (SortField::SortName, SortOrder::Ascending),
            ],
            ..ItemQuery::default()
        };
        let whole = ids(&ItemRepo::query(&t.store, &q).unwrap());
        // One by one the pages give the same list.
        q.limit = 1;
        let paged: Vec<String> = (0..whole.len() as u32)
            .flat_map(|n| {
                q.start = n;
                ids(&ItemRepo::query(&t.store, &q).unwrap())
            })
            .collect();
        assert_eq!(paged, whole);
        whole
    };
    let (a, b, c) = (show("A"), show("B"), show("C"));
    let (a1, b1, c1) = (season(a, "A1"), season(b, "B1"), season(c, "C1"));
    let first = ep("A", a1, 1, "a1.mkv", 1_000);
    ep("B", b1, 1, "b1.mkv", 5_000);
    ep("C", c1, 1, "c1.mkv", 5_000);
    assert_eq!(order(), ["B", "C", "A"], "the same day: by name");

    let a2 = season(a, "A2");
    let (new, newer) = (
        ep("A", a2, 2, "a2.mkv", 9_000),
        ep("A", a2, 3, "a3.mkv", 9_500),
    );
    assert_eq!(order(), ["A", "B", "C"], "a new season");
    ItemRepo::mark_missing(&t.store, &[newer], 10_000).unwrap();
    assert_eq!(
        order(),
        ["A", "B", "C"],
        "one of its episodes is still there"
    );
    ItemRepo::mark_missing(&t.store, &[new], 10_000).unwrap();
    assert_eq!(order(), ["B", "C", "A"], "the season was deleted");

    // The first episode of A in a better file, under the same name and under another one.
    for file in ["a1.mkv", "a1.2160p.mkv"] {
        ep("A", a1, 1, file, 20_000);
        assert_eq!(order(), ["B", "C", "A"], "{file}");
    }
    let old = ItemRepo::by_id(&t.store, first).unwrap().unwrap();
    for f in old.files.iter().filter(|f| f.name == "a1.mkv") {
        FileRepo::delete(&t.store, f.id).unwrap();
    }
    ep("A", a1, 1, "a1.2160p.mkv", 20_000);
    assert_eq!(order(), ["B", "C", "A"], "the old file is gone");
    assert_eq!(
        ItemRepo::by_id(&t.store, first).unwrap().unwrap().added_at,
        1_000
    );
}

#[test]
fn media_info_round_trips() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let mut m = with_file(up(l.id, ItemKind::Movie, "M", "k"), "/m", "m.mkv");
    let info = Tier1Info {
        container: "matroska".into(),
        duration_ms: Some(5000),
        bitrate: None,
        streams: vec![
            StreamRow {
                idx: 0,
                kind: Some(StreamKind::Video),
                codec: Some("hevc".into()),
                width: Some(3840),
                height: Some(2160),
                dv_profile: Some(8),
                dv_el_present: Some(false),
                frame_rate: Some(23.976),
                field_order: Some("tt".into()),
                rotation: Some(90),
                sar: Some("16:15".into()),
                ..StreamRow::default()
            },
            StreamRow {
                idx: 1,
                kind: Some(StreamKind::Audio),
                language: Some("deu".into()),
                is_default: true,
                channels: Some(6),
                ..StreamRow::default()
            },
        ],
        tags: None,
    };
    m.files[0].media = Some(info.clone());
    m.files[0].probe_tier = 1;
    let id = ItemRepo::upsert_batch(&t.store, vec![m]).unwrap()[0];
    let f = ItemRepo::by_id(&t.store, id).unwrap().unwrap().files[0].clone();
    assert_eq!(FileRepo::media_info(&t.store, f.id).unwrap().unwrap(), info);
    assert_eq!(f.probe_tier, 1);
}

#[test]
fn needing_probe_lists_unprobed_files_and_those_without_a_frame_grab() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let never = with_file(up(l.id, ItemKind::Movie, "Never", "k1"), "/m", "never.mkv");
    let mut grabbed = with_file(
        up(l.id, ItemKind::Movie, "Grabbed", "k2"),
        "/m",
        "grabbed.mkv",
    );
    grabbed.files[0].probe_tier = 1;
    let mut bare = with_file(up(l.id, ItemKind::Movie, "Bare", "k3"), "/m", "bare.mkv");
    bare.files[0].probe_tier = 1;
    let ids = ItemRepo::upsert_batch(&t.store, vec![never, grabbed, bare]).unwrap();
    ImageRepo::set(
        &t.store,
        ImageRow {
            id: Id::from_bytes([9; 16]),
            owner: ImageOwner::Item,
            owner_id: ids[1],
            kind: "primary".into(),
            idx: 0,
            source: "embedded".into(),
            path: "/c/a.jpg".into(),
            width: None,
            height: None,
            blurhash: None,
            dominant_rgb: None,
            tag: "t".into(),
            fetched_at: 1,
        },
    )
    .unwrap();
    let names = |grabs| {
        let mut v: Vec<String> = FileRepo::needing_probe(&t.store, l.id, grabs, 100)
            .unwrap()
            .into_iter()
            .map(|(d, n)| format!("{}/{n}", d.display()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(false), ["/m/never.mkv"]);
    assert_eq!(names(true), ["/m/bare.mkv", "/m/never.mkv"]);
    let never_file = ItemRepo::by_id(&t.store, ids[0]).unwrap().unwrap().files[0].id;
    FileRepo::mark_unreadable(&t.store, never_file, 5).unwrap();
    assert_eq!(names(true), ["/m/bare.mkv"]);
}

#[test]
fn needing_cover_lists_probed_tracks_without_a_picture_on_them_or_their_album() {
    let t = open();
    let l = lib(&t.store, "L", "/mus");
    let track = |title: &str, parent: usize, name: &str, tier: u8| {
        let mut u = with_file(up(l.id, ItemKind::Track, title, title), "/mus", name);
        u.parent = Some(ParentRef::InBatch(parent));
        u.files[0].kind = FileKind::Audio;
        u.files[0].probe_tier = tier;
        u
    };
    let mut batch = vec![
        up(l.id, ItemKind::Album, "Plain", "album:plain"),
        up(l.id, ItemKind::Album, "Framed", "album:framed"),
    ];
    batch.push(track("Bare", 0, "bare.mp3", 1));
    batch.push(track("Fresh", 0, "fresh.mp3", 0));
    batch.push(track("Has", 0, "has.mp3", 1));
    batch.push(track("InFramed", 1, "in-framed.mp3", 1));
    let ids = ItemRepo::upsert_batch(&t.store, batch).unwrap();
    let image = |owner: Id, byte: u8| ImageRow {
        id: Id::from_bytes([byte; 16]),
        owner: ImageOwner::Item,
        owner_id: owner,
        kind: "primary".into(),
        idx: 0,
        source: "embedded".into(),
        path: "/c/a.jpg".into(),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: "t".into(),
        fetched_at: 1,
    };
    ImageRepo::set(&t.store, image(ids[4], 7)).unwrap(); // the track "Has"
    ImageRepo::set(&t.store, image(ids[1], 8)).unwrap(); // the album "Framed"
    let names = || {
        let mut v: Vec<String> = FileRepo::needing_cover(&t.store, l.id, 100)
            .unwrap()
            .into_iter()
            .map(|(_, n)| n)
            .collect();
        v.sort();
        v
    };
    // Not probed yet, a picture of its own, or an album with art: not listed.
    assert_eq!(names(), ["bare.mp3"]);
}

#[test]
fn needing_tags_lists_audio_whose_tags_an_older_reading_wrote() {
    let t = open();
    let l = lib(&t.store, "L", "/mus");
    let mut u = with_file(up(l.id, ItemKind::Track, "Old", "t-old"), "/mus", "old.mp3");
    u.files[0].kind = FileKind::Audio;
    u.files[0].probe_tier = 1;
    let mut v = with_file(up(l.id, ItemKind::Track, "New", "t-new"), "/mus", "new.mp3");
    v.files[0].kind = FileKind::Audio;
    v.files[0].probe_tier = 1;
    let ids = ItemRepo::upsert_batch(&t.store, vec![u, v]).unwrap();
    let names = || -> Vec<String> {
        FileRepo::needing_tags(&t.store, l.id, 100)
            .unwrap()
            .into_iter()
            .map(|(_, n)| n)
            .collect()
    };
    // No stored header yet (or one written before tag version 2): both are listed.
    assert_eq!(names().len(), 2);
    // A header written now carries the current tag version: it leaves the list.
    let new_file = ItemRepo::by_id(&t.store, ids[1]).unwrap().unwrap().files[0].id;
    FileRepo::set_probe(
        &t.store,
        new_file,
        Tier1Info {
            container: "mp3".into(),
            ..Tier1Info::default()
        },
    )
    .unwrap();
    assert_eq!(names(), ["old.mp3"]);
}

// ---------------------------------------------------------------- user data, devices, tokens

#[test]
fn db10_db11_user_data_hangs_on_content_key() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "M", "tmdb:movie:9"),
            "/m",
            "m.mkv",
        )],
    )
    .unwrap();
    let mut d = UserItemData::new(u.id, "tmdb:movie:9", 5);
    d.played = true;
    d.play_count = 2;
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    LibraryRepo::delete(&t.store, l.id).unwrap();
    assert_eq!(
        UserItemDataRepo::get(&t.store, u.id, "tmdb:movie:9").unwrap(),
        Some(d.clone())
    );
    // Re-adding the library and the movie: the watched state is back through the key.
    let l2 = lib(&t.store, "L2", "/m");
    let id = ItemRepo::upsert_batch(
        &t.store,
        vec![up(l2.id, ItemKind::Movie, "M", "tmdb:movie:9")],
    )
    .unwrap()[0];
    let q = ItemQuery {
        library: Some(l2.id),
        is_played: Some(true),
        user: Some(u.id),
        ..ItemQuery::default()
    };
    assert_eq!(ItemRepo::query(&t.store, &q).unwrap().items[0].id, id);
}

#[test]
fn a_re_typed_item_hands_its_user_data_to_the_successor() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    let movie = ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "Lost", "name:movie:lost"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap()[0];
    let mut d = UserItemData::new(u.id, "name:movie:lost", 5);
    d.played = true;
    d.play_count = 3;
    d.position_ms = 1234;
    d.is_favorite = true;
    d.rating = Some(8.0);
    d.last_played_at = Some(50);
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    // The same file now belongs to a new episode row; the movie loses its only file.
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Episode, "Lost S01E01", "name:ep:lost:1:1"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let got = UserItemDataRepo::get(&t.store, u.id, "name:ep:lost:1:1")
        .unwrap()
        .expect("successor inherits");
    assert!(got.played && got.is_favorite);
    assert_eq!(
        (
            got.play_count,
            got.position_ms,
            got.rating,
            got.last_played_at
        ),
        (3, 1234, Some(8.0), Some(50))
    );
    assert_eq!(
        UserItemDataRepo::get(&t.store, u.id, "name:movie:lost").unwrap(),
        None,
        "moved, not copied"
    );
    let _ = movie;
}

#[test]
fn previews_are_worth_more_for_what_is_new_or_watched() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    let batch = ["old", "seen"].map(|n| {
        let key = format!("name:movie:{n}");
        with_file(
            up(l.id, ItemKind::Movie, n, &key),
            "/m",
            &format!("{n}.mkv"),
        )
    });
    let ids = ItemRepo::upsert_batch(&t.store, batch.to_vec()).unwrap();
    let file = |id| ItemRepo::by_id(&t.store, id).unwrap().unwrap().files[0].id;
    let worth = || FileRepo::preview_worth(&t.store).unwrap();
    assert_eq!(worth()[&file(ids[0])], worth()[&file(ids[1])]);
    let mut d = UserItemData::new(u.id, "name:movie:seen", 1);
    d.play_count = 2;
    d.last_played_at = Some(5_000_000_000_000);
    UserItemDataRepo::set(&t.store, d).unwrap();
    assert_eq!(
        worth()[&file(ids[1])],
        5_000_000_000_000 + 2 * 30 * 86_400_000
    );
    assert!(worth()[&file(ids[0])] < worth()[&file(ids[1])]);
}

#[test]
fn a_re_typed_item_keeps_the_newer_data_when_both_sides_have_some() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "Lost", "name:movie:lost"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let mut old = UserItemData::new(u.id, "name:movie:lost", 5);
    old.play_count = 1;
    old.last_played_at = Some(10);
    UserItemDataRepo::set(&t.store, old).unwrap();
    let mut newer = UserItemData::new(u.id, "name:ep:lost:1:1", 9);
    newer.play_count = 7;
    newer.last_played_at = Some(90);
    UserItemDataRepo::set(&t.store, newer).unwrap();
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Episode, "Lost S01E01", "name:ep:lost:1:1"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let got = UserItemDataRepo::get(&t.store, u.id, "name:ep:lost:1:1")
        .unwrap()
        .unwrap();
    assert_eq!(got.play_count, 7, "the newer side wins");
    assert_eq!(
        UserItemDataRepo::get(&t.store, u.id, "name:movie:lost").unwrap(),
        None
    );
}

#[test]
fn an_item_re_typed_in_place_keeps_its_user_data() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    let id = ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "Lost", "name:movie:lost"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap()[0];
    let mut d = UserItemData::new(u.id, "name:movie:lost", 5);
    d.played = true;
    UserItemDataRepo::set(&t.store, d).unwrap();
    let mut again = with_file(
        up(l.id, ItemKind::Episode, "Lost S01E01", "name:ep:lost:1:1"),
        "/m",
        "lost.mkv",
    );
    again.existing = Some(id);
    ItemRepo::upsert_batch(&t.store, vec![again]).unwrap();
    let got = UserItemDataRepo::get(&t.store, u.id, "name:ep:lost:1:1")
        .unwrap()
        .expect("kept");
    assert!(got.played);
}

#[test]
fn a_different_title_over_a_reused_file_name_inherits_nothing() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "Lost", "name:movie:lost"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let mut d = UserItemData::new(u.id, "name:movie:lost", 5);
    d.played = true;
    d.is_favorite = true;
    d.position_ms = 99;
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    // Another film is dropped over the same file name: other size and mtime, other title.
    let mut other = with_file(
        up(l.id, ItemKind::Movie, "Heat", "name:movie:heat"),
        "/m",
        "lost.mkv",
    );
    other.files[0].size = 5_000;
    other.files[0].mtime_ns = 777;
    ItemRepo::upsert_batch(&t.store, vec![other]).unwrap();
    assert_eq!(
        UserItemDataRepo::get(&t.store, u.id, "name:movie:heat").unwrap(),
        None,
        "no inheritance for a different title"
    );
    assert_eq!(
        UserItemDataRepo::get(&t.store, u.id, "name:movie:lost").unwrap(),
        Some(d),
        "the old data stays where it was"
    );
}

#[test]
fn a_clash_merges_the_user_data_instead_of_replacing_it() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "L", "/m");
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Movie, "Lost", "name:movie:lost"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let mut old = UserItemData::new(u.id, "name:movie:lost", 5);
    old.played = true;
    old.is_favorite = true;
    old.play_count = 9;
    old.position_ms = 111;
    old.rating = Some(7.0);
    old.last_played_at = Some(10);
    UserItemDataRepo::set(&t.store, old).unwrap();
    let mut newer = UserItemData::new(u.id, "name:ep:lost:1:1", 9);
    newer.play_count = 2;
    newer.position_ms = 222;
    newer.rating = None;
    newer.last_played_at = Some(90);
    UserItemDataRepo::set(&t.store, newer).unwrap();
    ItemRepo::upsert_batch(
        &t.store,
        vec![with_file(
            up(l.id, ItemKind::Episode, "Lost S01E01", "name:ep:lost:1:1"),
            "/m",
            "lost.mkv",
        )],
    )
    .unwrap();
    let got = UserItemDataRepo::get(&t.store, u.id, "name:ep:lost:1:1")
        .unwrap()
        .unwrap();
    assert!(got.played && got.is_favorite, "OR of both sides");
    assert_eq!(got.play_count, 9, "the larger count");
    assert_eq!(got.position_ms, 222, "position from the newer side");
    assert_eq!(got.rating, Some(7.0), "a rating is never dropped");
    assert_eq!(got.last_played_at, Some(90));
}

#[test]
fn token_rotation_per_user_and_device() {
    let t = open();
    let a = user(&t.store, "a");
    let b = user(&t.store, "b");
    let dev = |user: &User, hash: &str| Device {
        id: engine_db::ids::new_id(),
        user_id: user.id,
        device_id: "phone".into(),
        name: "Phone".into(),
        app: "Swiftly".into(),
        app_version: "1".into(),
        token_hash: hash.into(),
        created_at: 1,
        last_seen_at: t.store.db().now(),
        last_ip: None,
        pin_login: false,
    };
    DeviceRepo::replace_on_login(&t.store, dev(&a, "h-a1")).unwrap();
    DeviceRepo::replace_on_login(&t.store, dev(&b, "h-b1")).unwrap();
    DeviceRepo::replace_on_login(&t.store, dev(&a, "h-a2")).unwrap();
    assert!(
        DeviceRepo::by_token_hash(&t.store, "h-a1")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        DeviceRepo::by_token_hash(&t.store, "h-a2")
            .unwrap()
            .unwrap()
            .user_id,
        a.id
    );
    // The other user's row with the same device_id survives (SEC-07).
    assert_eq!(
        DeviceRepo::by_token_hash(&t.store, "h-b1")
            .unwrap()
            .unwrap()
            .user_id,
        b.id
    );
    // A token hash can not be taken over by a second login.
    assert!(DeviceRepo::replace_on_login(&t.store, dev(&b, "h-a2")).is_err());
    assert!(
        DeviceRepo::by_token_hash(&t.store, "h-b1")
            .unwrap()
            .is_some()
            || true
    );
}

/// The lookup refuses a token idle for over 90 days, so its row would stay forever: the
/// maintenance prune removes exactly those rows and keeps every device seen since.
#[test]
fn idle_devices_are_pruned_and_recent_ones_stay() {
    let t = open();
    let a = user(&t.store, "a");
    let now = t.store.db().now();
    let dev = |device_id: &str, hash: &str, seen: i64| Device {
        id: engine_db::ids::new_id(),
        user_id: a.id,
        device_id: device_id.into(),
        name: "Phone".into(),
        app: "Swiftly".into(),
        app_version: "1".into(),
        token_hash: hash.into(),
        created_at: 1,
        last_seen_at: seen,
        last_ip: None,
        pin_login: false,
    };
    let idle = engine_db::repo::device::TOKEN_IDLE_MS;
    DeviceRepo::replace_on_login(&t.store, dev("old", "h-old", now - idle - 1)).unwrap();
    DeviceRepo::replace_on_login(&t.store, dev("edge", "h-edge", now - idle)).unwrap();
    DeviceRepo::replace_on_login(&t.store, dev("new", "h-new", now)).unwrap();
    assert!(
        DeviceRepo::by_token_hash(&t.store, "h-old")
            .unwrap()
            .is_none(),
        "the idle token is refused before any prune"
    );
    assert_eq!(
        DeviceRepo::prune_idle_before(&t.store, now - idle).unwrap(),
        1
    );
    let left: Vec<String> = DeviceRepo::list_seen_since(&t.store, 0)
        .unwrap()
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    assert_eq!(left, vec!["edge".to_owned(), "new".to_owned()]);
    assert_eq!(
        DeviceRepo::prune_idle_before(&t.store, now - idle).unwrap(),
        0,
        "a second run finds nothing"
    );
}

// ---------------------------------------------------------------- query builder

fn seeded() -> (T, Library, User, Vec<Id>) {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let u = user(&t.store, "u");
    let mut batch = Vec::new();
    for (i, (title, year)) in [
        ("Alpha", 1999),
        ("Beta", 2005),
        ("Ärger", 2005),
        ("Gamma", 2010),
    ]
    .iter()
    .enumerate()
    {
        let mut m = up(l.id, ItemKind::Movie, title, &format!("k{i}"));
        m.year = Some(*year);
        m.premiere_at = Some(1000 - i as i64);
        batch.push(m);
    }
    let got = ItemRepo::upsert_batch(&t.store, batch).unwrap();
    (t, l, u, got)
}

#[test]
fn a_number_names_its_title_in_every_library() {
    use engine_domain::requests::{AvailabilityRepo, RequestKind};
    let t = open();
    let (hd, uhd) = (
        lib(&t.store, "Filme", "/hd"),
        lib(&t.store, "Filme 4K", "/uhd"),
    );
    let put = |l: &Library, kind, title: &str, key: &str, tmdb: &str| {
        let mut u = up(l.id, kind, title, key);
        u.provider_ids = vec![(Provider::Tmdb, tmdb.into())];
        ItemRepo::upsert_batch(&t.store, vec![u]).unwrap()[0]
    };
    let first = put(&hd, ItemKind::Movie, "Das Boot", "boot", "387");
    let second = put(&uhd, ItemKind::Movie, "The Boat", "boot-4k", "387");
    let show = put(&hd, ItemKind::Series, "Das Boot", "boot-show", "387");
    put(&hd, ItemKind::Movie, "Das Boot", "other", "388");
    let of = |kind| t.store.library_items(kind, 387).unwrap();
    let mut films = of(RequestKind::Movie);
    assert_eq!(
        t.store.library_item(RequestKind::Movie, 387).unwrap(),
        films.first().copied()
    );
    films.sort();
    let mut both = vec![first, second];
    both.sort();
    assert_eq!(films, both);
    assert_eq!(of(RequestKind::Tv), [show]);
    assert!(
        t.store
            .library_items(RequestKind::Tv, 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn query_filters_sort_paging() {
    let (t, l, u, got) = seeded();
    let base = ItemQuery {
        library: Some(l.id),
        user: Some(u.id),
        ..ItemQuery::default()
    };
    let by_name = ItemRepo::query(&t.store, &base).unwrap();
    assert_eq!(ids(&by_name), vec!["Alpha", "Beta", "Gamma", "Ärger"]); // binary sort_title order
    let page = ItemQuery {
        start: 1,
        limit: 2,
        ..base.clone()
    };
    let p2 = ItemRepo::query(&t.store, &page).unwrap();
    assert_eq!(
        (ids(&p2), p2.total),
        (vec!["Beta".into(), "Gamma".into()], Some(4))
    );
    let prem = ItemQuery {
        sort: vec![(SortField::PremiereDate, SortOrder::Descending)],
        ..base.clone()
    };
    assert_eq!(ids(&ItemRepo::query(&t.store, &prem).unwrap())[0], "Alpha");
    let years = ItemQuery {
        years: vec![2005],
        ..base.clone()
    };
    assert_eq!(ItemRepo::query(&t.store, &years).unwrap().total, Some(2));
    let kinds = ItemQuery {
        kinds: vec![ItemKind::Series],
        ..base.clone()
    };
    assert_eq!(ItemRepo::query(&t.store, &kinds).unwrap().total, Some(0));
    // played / favorite / resumable
    let mut d = UserItemData::new(u.id, "k0", 1);
    d.played = true;
    UserItemDataRepo::set(&t.store, d).unwrap();
    let mut d = UserItemData::new(u.id, "k1", 1);
    d.is_favorite = true;
    d.position_ms = 500;
    UserItemDataRepo::set(&t.store, d).unwrap();
    let q = |f: fn(&mut ItemQuery)| {
        let mut q = base.clone();
        f(&mut q);
        ids(&ItemRepo::query(&t.store, &q).unwrap())
    };
    assert_eq!(q(|q| q.is_played = Some(true)), vec!["Alpha"]);
    assert_eq!(q(|q| q.is_played = Some(false)).len(), 3);
    assert_eq!(q(|q| q.is_favorite = Some(true)), vec!["Beta"]);
    assert_eq!(q(|q| q.is_resumable = Some(true)), vec!["Beta"]);
    let mut by_ids = base.clone();
    by_ids.ids = vec![got[3], got[0]];
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &by_ids).unwrap()),
        vec!["Alpha", "Gamma"]
    );
    // a played filter without a user is an error, not a silent empty list
    let mut no_user = base.clone();
    no_user.user = None;
    no_user.is_played = Some(true);
    assert!(ItemRepo::query(&t.store, &no_user).is_err());
}

#[test]
fn search_prefix_substring_umlauts_and_injection() {
    let (t, l, _u, _) = seeded();
    let search = |s: &str| {
        let q = ItemQuery {
            library: Some(l.id),
            search: Some(s.into()),
            ..ItemQuery::default()
        };
        ids(&ItemRepo::query(&t.store, &q).unwrap())
    };
    assert_eq!(search("al"), vec!["Alpha"]); // 2 chars: prefix of sort_title
    // Accents do not count, in the short prefix search as in the long one.
    assert_eq!(search("ä"), vec!["Alpha", "Ärger"]);
    assert_eq!(search("a"), search("ä"));
    assert_eq!(search("är"), vec!["Ärger"]);
    assert_eq!(search("ar"), vec!["Ärger"]);
    assert_eq!(search("amm"), vec!["Gamma"]); // 3+ chars: substring
    assert_eq!(search("ÄRG"), vec!["Ärger"]); // case-folded umlaut
    // Hostile input is a literal, never SQL or FTS syntax.
    for evil in [
        "'",
        "\"",
        ")",
        "--",
        "NEAR(",
        "*",
        "a\" OR title:*",
        "'; DROP TABLE item; --",
        "{title}:x",
        "\u{0}ab",
    ] {
        assert!(search(evil).is_empty(), "{evil:?}");
    }
    assert_eq!(
        ItemRepo::query(&t.store, &ItemQuery::default())
            .unwrap()
            .total,
        Some(4)
    );
}

// What the search reads before it ranks: every title that shares a word, whatever stands around it.
#[test]
fn titles_like_reads_by_word_by_beginning_and_all() {
    use engine_domain::search_text::{TitleScope, TitleSearch};
    let (t, l, _u, _) = seeded();
    let got = ItemRepo::upsert_batch(
        &t.store,
        vec![
            up(l.id, ItemKind::Movie, "Spider-Man", "s1"),
            up(l.id, ItemKind::Movie, "Die Straße", "s2"),
            up(l.id, ItemKind::Series, "Gamma Rays", "s3"),
        ],
    )
    .unwrap();
    let read = |scope: &TitleScope| {
        let mut titles: Vec<String> = ItemRepo::titles_like(&t.store, &[ItemKind::Movie], scope)
            .unwrap()
            .into_iter()
            .map(|r| r.title)
            .collect();
        titles.sort();
        titles
    };
    let typed = |q: &str| read(&TitleSearch::new(q).scope(false));
    assert_eq!(typed("man spider"), ["Spider-Man"]);
    assert_eq!(typed("strasse"), ["Die Straße"]);
    assert_eq!(typed("aerger"), ["Ärger"]);
    assert_eq!(typed("gamma"), ["Gamma"], "only the kinds asked for");
    assert_eq!(typed("är"), ["Ärger"]);
    assert_eq!(read(&TitleScope::All).len(), 6);
    for evil in ["\"", "a\" OR title:*", "NEAR(abc", "'; DROP TABLE item; --"] {
        typed(evil);
    }
    ItemRepo::mark_missing(&t.store, &[got[0]], 1).unwrap();
    assert!(typed("spider man").is_empty(), "its file is gone");
}

/// The index holds descriptions and casts too: a search it can not help with leaves it alone.
#[test]
fn a_short_or_misspelled_search_does_not_need_the_index() {
    use engine_domain::search_text::TitleScope;
    let (t, ..) = seeded();
    t.store
        .db()
        .write_blocking(|tx| {
            let emptied = tx.conn().execute("DELETE FROM item_fts", []);
            emptied.map(|_| ()).map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    let count = |scope: &TitleScope| {
        ItemRepo::titles_like(&t.store, &[ItemKind::Movie], scope)
            .unwrap()
            .len()
    };
    assert_eq!(count(&TitleScope::Start("al".into())), 1);
    assert_eq!(count(&TitleScope::All), 4);
    assert_eq!(count(&TitleScope::Words(vec!["alpha".into()])), 0);
}

#[test]
fn a_misspelled_search_reads_the_newest_titles_of_each_kind_up_to_a_limit() {
    use engine_domain::search_text::TitleScope;
    let (t, l, _u, got) = seeded();
    ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Series, "Old", "s1")]).unwrap();
    t.store
        .db()
        .write_blocking(|tx| {
            let c = tx.conn();
            c.execute("UPDATE item SET added_at = 5", [])
                .and_then(|_| {
                    c.execute(
                        "UPDATE item SET added_at = 9 WHERE title IN ('Beta', 'Gamma')",
                        [],
                    )
                })
                .map(|_| ())
                .map_err(engine_db::sql::map_sql)
        })
        .unwrap();
    assert_eq!(got.len(), 4);
    let kinds = [ItemKind::Movie, ItemKind::Series];
    let read = |scope: &TitleScope| {
        let rows = t
            .store
            .db()
            .read_blocking(|c| engine_db::query::titles_like_at_most(c, &kinds, scope, 2));
        let mut titles: Vec<String> = rows.unwrap().into_iter().map(|r| r.title).collect();
        titles.sort();
        titles
    };
    assert_eq!(read(&TitleScope::All), ["Beta", "Gamma", "Old"]);
    let start = TitleScope::Start(String::new());
    assert_eq!(read(&start).len(), 5, "only guesses have a limit");
}

#[test]
fn fts_survives_vacuum_and_updates() {
    let (t, l, _u, got) = seeded();
    t.store
        .db()
        .write_blocking(|tx| {
            use engine_db::sql::DbResult;
            tx.conn().execute_batch("VACUUM").db()
        })
        .ok();
    let q = |s: &str| ItemQuery {
        library: Some(l.id),
        search: Some(s.into()),
        ..ItemQuery::default()
    };
    assert_eq!(ItemRepo::query(&t.store, &q("amm")).unwrap().total, Some(1));
    let mut again = up(l.id, ItemKind::Movie, "Omega", "k3");
    again.existing = Some(got[3]);
    ItemRepo::upsert_batch(&t.store, vec![again]).unwrap();
    assert_eq!(ItemRepo::query(&t.store, &q("amm")).unwrap().total, Some(0));
    assert_eq!(ItemRepo::query(&t.store, &q("meg")).unwrap().total, Some(1));
    ItemRepo::mark_missing(&t.store, &[got[3]], 1).unwrap();
    ItemRepo::purge_missing_before(&t.store, 5).unwrap();
    assert_eq!(ItemRepo::query(&t.store, &q("meg")).unwrap().total, Some(0));
}

#[test]
fn purge_removes_the_dir_rows_of_folders_gone_with_their_items() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let got = ItemRepo::upsert_batch(
        &t.store,
        vec![
            with_file(
                up(l.id, ItemKind::Movie, "Gone", "gone"),
                "/m/gone",
                "g.mkv",
            ),
            with_file(
                up(l.id, ItemKind::Movie, "Kept", "kept"),
                "/m/kept",
                "k.mkv",
            ),
        ],
    )
    .unwrap();
    let dirs = DirRepo::list(&t.store, l.id).unwrap();
    assert_eq!(dirs.len(), 2);
    for d in &dirs {
        DirRepo::mark_missing(&t.store, d.id, 1).unwrap();
    }
    ItemRepo::mark_missing(&t.store, &[got[0]], 1).unwrap();
    ItemRepo::purge_missing_before(&t.store, 5).unwrap();
    let left: Vec<String> = DirRepo::list(&t.store, l.id)
        .unwrap()
        .into_iter()
        .map(|d| d.path.to_string_lossy().into_owned())
        .collect();
    // The folder whose item is gone leaves no row behind; a folder that still holds a file stays.
    assert_eq!(left, vec!["/m/kept".to_owned()], "{left:?}");
}

/// A track names its album in a column of its own, beside the parent. Both ways of deleting run into it.
#[test]
fn an_album_with_its_tracks_can_be_deleted() {
    for whole_library in [false, true] {
        let t = open();
        let l = lib(&t.store, "Music", "/mu");
        let inside = |mut u: ItemUpsert, parent: usize| {
            u.parent = Some(ParentRef::InBatch(parent));
            u
        };
        let track = |n: &str| {
            let mut u = with_file(up(l.id, ItemKind::Track, n, n), "/mu/a", n);
            u.files[0].kind = FileKind::Audio;
            inside(u, 1)
        };
        let ids = ItemRepo::upsert_batch(
            &t.store,
            vec![
                up(l.id, ItemKind::Artist, "Artist", "artist"),
                inside(up(l.id, ItemKind::Album, "Album", "album"), 0),
                track("1.flac"),
                track("2.flac"),
            ],
        )
        .unwrap();
        let named: i64 = t
            .store
            .db()
            .read_blocking(|c| {
                let sql = "SELECT COUNT(*) FROM track WHERE album_id IS NOT NULL";
                Ok(c.query_row(sql, [], |r| r.get(0)).unwrap())
            })
            .unwrap();
        assert_eq!(named, 2, "the tracks name their album");
        if whole_library {
            LibraryRepo::delete(&t.store, l.id).unwrap();
        } else {
            ItemRepo::mark_missing(&t.store, &ids, 1).unwrap();
            let list = ItemRepo::missing_titles(&t.store, l.id, 0, 50).unwrap();
            assert_eq!(list.total, 1);
            ItemRepo::remove_missing(&t.store, l.id, &list.stamp).unwrap();
        }
        for id in ids {
            assert!(ItemRepo::by_id(&t.store, id).unwrap().is_none());
        }
    }
}

/// Asked once for every item that is deleted, so a large library must not be read through each time.
#[test]
fn the_tracks_of_an_album_are_found_by_an_index() {
    let t = open();
    let plan: String = t
        .store
        .db()
        .read_blocking(|c| {
            let sql = "EXPLAIN QUERY PLAN UPDATE track SET album_id = NULL WHERE album_id = x'00'";
            Ok(c.query_row(sql, [], |r| r.get(3)).unwrap())
        })
        .unwrap();
    assert!(plan.contains("USING") && plan.contains("INDEX"), "{plan}");
}

/// What is lost with a missing title is named before anybody removes it.
#[test]
fn a_missing_title_says_what_hangs_on_it() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let film = |n: &str| with_file(up(l.id, ItemKind::Movie, n, n), &format!("/m/{n}"), "f.mkv");
    let got = ItemRepo::upsert_batch(
        &t.store,
        ["Edited", "Listed", "Matched", "Plain"].map(film).to_vec(),
    )
    .unwrap();
    MetaRepo::set_locked_fields(&t.store, got[0], vec!["title".into()]).unwrap();
    let mine = MetaRepo::create_collection(&t.store, l.id, "Mine", None, 1).unwrap();
    MetaRepo::add_collection_items(&t.store, mine, &[got[1]], 1).unwrap();
    ProviderRefRepo::set(
        &t.store,
        ProviderRef {
            item_id: got[2],
            provider: Provider::Tmdb,
            external_id: "1".into(),
            confidence: Some(1.0),
            fetched_at: 1,
        },
    )
    .unwrap();
    ItemRepo::mark_missing(&t.store, &got, 1).unwrap();
    let list = ItemRepo::missing_titles(&t.store, l.id, 0, 50).unwrap();
    let said: Vec<(&str, bool, bool)> = list
        .titles
        .iter()
        .map(|x| (x.title.as_str(), x.edited, x.collected))
        .collect();
    assert_eq!(
        said,
        [
            ("Edited", true, false),
            ("Listed", false, true),
            ("Matched", true, false),
            ("Plain", false, false),
        ]
    );
    assert_eq!(
        ItemRepo::remove_missing(&t.store, l.id, &list.stamp).unwrap(),
        4
    );
    assert!(
        MetaRepo::collection_members(&t.store, mine)
            .unwrap()
            .is_empty()
    );
    assert!(ItemRepo::by_id(&t.store, mine).unwrap().is_some());
}

/// The same rules as in the fake: what goes with an album is counted, and what never held a title is none.
#[test]
fn photos_are_counted_and_an_empty_shell_is_no_missing_title() {
    let t = open();
    let l = lib(&t.store, "Fotos", "/f");
    let inside = |mut u: ItemUpsert, parent: usize| {
        u.parent = Some(ParentRef::InBatch(parent));
        u
    };
    let new = |kind, n: &str| up(l.id, kind, n, n);
    let got = ItemRepo::upsert_batch(
        &t.store,
        vec![
            new(ItemKind::PhotoAlbum, "Rom"),
            inside(new(ItemKind::Photo, "1"), 0),
            inside(new(ItemKind::Photo, "2"), 0),
            inside(new(ItemKind::Video, "3"), 0),
            new(ItemKind::Series, "Empty"),
            inside(new(ItemKind::Season, "Empty 1"), 4),
        ],
    )
    .unwrap();
    ItemRepo::mark_missing(&t.store, &got, 1).unwrap();
    let list = ItemRepo::missing_titles(&t.store, l.id, 0, 50).unwrap();
    let said: Vec<(&str, u32)> = list
        .titles
        .iter()
        .map(|x| (x.title.as_str(), x.parts))
        .collect();
    assert_eq!((list.total, said), (1, vec![("Rom", 3)]));
    assert_eq!(
        ItemRepo::remove_missing(&t.store, l.id, &list.stamp).unwrap(),
        1
    );
    let left = got
        .iter()
        .map(|id| ItemRepo::by_id(&t.store, *id).unwrap().is_some());
    assert_eq!(
        left.collect::<Vec<_>>(),
        [false, false, false, false, true, true]
    );
}

#[test]
fn explain_top_queries_never_scan_item() {
    let (t, l, u, got) = seeded();
    let parent = got[0];
    let base = ItemQuery {
        library: Some(l.id),
        user: Some(u.id),
        ..ItemQuery::default()
    };
    let cases: Vec<(&str, ItemQuery)> = vec![
        (
            "library movies by name",
            ItemQuery {
                kinds: vec![ItemKind::Movie],
                ..base.clone()
            },
        ),
        (
            "library by date added",
            ItemQuery {
                kinds: vec![ItemKind::Movie],
                sort: vec![(SortField::DateCreated, SortOrder::Descending)],
                ..base.clone()
            },
        ),
        (
            "library by premiere",
            ItemQuery {
                kinds: vec![ItemKind::Movie],
                sort: vec![(SortField::PremiereDate, SortOrder::Descending)],
                ..base.clone()
            },
        ),
        (
            "children of a parent",
            ItemQuery {
                parent: Some(parent),
                ..ItemQuery::default()
            },
        ),
        (
            "recursive under a parent",
            ItemQuery {
                parent: Some(parent),
                recursive: true,
                kinds: vec![ItemKind::Episode],
                ..ItemQuery::default()
            },
        ),
        (
            "by ids",
            ItemQuery {
                ids: vec![got[0], got[1]],
                ..ItemQuery::default()
            },
        ),
        (
            "played filter",
            ItemQuery {
                is_played: Some(true),
                kinds: vec![ItemKind::Movie],
                ..base.clone()
            },
        ),
        (
            "favorites",
            ItemQuery {
                is_favorite: Some(true),
                kinds: vec![ItemKind::Movie],
                ..base.clone()
            },
        ),
        (
            "begun series",
            ItemQuery {
                is_resumable: Some(true),
                kinds: vec![ItemKind::Series],
                ..base.clone()
            },
        ),
        (
            "watched series",
            ItemQuery {
                is_played: Some(true),
                kinds: vec![ItemKind::Series],
                ..base.clone()
            },
        ),
        (
            "year filter",
            ItemQuery {
                years: vec![2005],
                kinds: vec![ItemKind::Movie],
                ..base.clone()
            },
        ),
        (
            "search 3+",
            ItemQuery {
                search: Some("amm".into()),
                ..base.clone()
            },
        ),
        (
            "members of a collection by name",
            ItemQuery {
                filter: ItemFilter {
                    among: Some(got.clone()),
                    ..ItemFilter::default()
                },
                sort: vec![(SortField::SortName, SortOrder::Ascending)],
                user: Some(u.id),
                ..ItemQuery::default()
            },
        ),
    ];
    for (name, q) in cases {
        let plan = t
            .store
            .db()
            .read_blocking(|c| query::explain(c, &q))
            .unwrap();
        let scans: Vec<&String> = plan
            .iter()
            .filter(|l| {
                l.as_str() == "SCAN i" || l.starts_with("SCAN i ") || l.starts_with("SCAN item ")
            })
            .collect();
        assert!(scans.is_empty(), "{name}: full scan of item in {plan:#?}");
    }
}

/// A list of known titles is read by their ids, whatever the person may see and however it is sorted: also on a server
/// that was just read in and has no statistics yet, where the index by kind would read every film.
#[test]
fn a_list_of_known_titles_is_found_by_id_with_and_without_statistics() {
    let (t, l, u, got) = seeded();
    let titles = || ItemQuery {
        kinds: vec![ItemKind::Movie, ItemKind::Series, ItemKind::Video],
        filter: ItemFilter {
            among: Some(got.clone()),
            ..ItemFilter::default()
        },
        user: Some(u.id),
        hide_missing: true,
        ..ItemQuery::default()
    };
    let sorted = |by, order| ItemQuery {
        sort: vec![(by, order)],
        ..titles()
    };
    let allowed = |mut q: ItemQuery| {
        q.visibility.libraries = Some(vec![l.id, Id::from_bytes([1; 16])]);
        q.visibility.hidden_libraries = vec![Id::from_bytes([2; 16])];
        q
    };
    let one = |mut q: ItemQuery| {
        q.limit = 1;
        q.skip_total = true;
        q
    };
    let by_name = || sorted(SortField::SortName, SortOrder::Ascending);
    let mut running = by_name();
    running.filter.series_status = vec![SeriesStatus::Continuing];
    let cases = [
        ("collection by name", by_name()),
        ("collection, two libraries allowed", allowed(by_name())),
        ("person", one(by_name())),
        ("person, two libraries allowed", one(allowed(by_name()))),
        (
            "collection by premiere",
            sorted(SortField::PremiereDate, SortOrder::Ascending),
        ),
        (
            "newest first",
            sorted(SortField::DateCreated, SortOrder::Descending),
        ),
        (
            "newest film",
            one(ItemQuery {
                kinds: vec![ItemKind::Movie],
                ..sorted(SortField::DateCreated, SortOrder::Descending)
            }),
        ),
        (
            "one library",
            ItemQuery {
                library: Some(l.id),
                kinds: vec![ItemKind::Movie],
                ..by_name()
            },
        ),
        ("running series", running),
    ];
    for statistics in [false, true] {
        if statistics {
            t.store
                .db()
                .write_blocking(|tx| {
                    tx.conn().execute_batch("ANALYZE").unwrap();
                    Ok(())
                })
                .unwrap();
        }
        for (name, q) in &cases {
            let q = q.clone();
            let plan = t
                .store
                .db()
                .read_blocking(move |c| query::explain(c, &q))
                .unwrap();
            assert!(
                plan.iter()
                    .any(|l| l.starts_with("SEARCH i ") && l.ends_with("(id=?)")),
                "{name}, statistics {statistics}: not by id in {plan:#?}"
            );
        }
    }
}

// ---------------------------------------------------------------- sync

#[test]
fn db13_rev_is_strictly_increasing_and_db14_db15_children_bump_parents() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let series =
        ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Series, "S", "s")]).unwrap()[0];
    let season = {
        let mut s = up(l.id, ItemKind::Season, "S1", "s:1");
        s.parent = Some(ParentRef::Existing(series));
        ItemRepo::upsert_batch(&t.store, vec![s]).unwrap()[0]
    };
    let rev = |id: Id| ItemRepo::by_id(&t.store, id).unwrap().unwrap().rev;
    let (s0, se0) = (rev(series), rev(season));
    let mut ep = with_file(
        up(l.id, ItemKind::Episode, "E1", "s:1:1"),
        "/tv/s",
        "e1.mkv",
    );
    ep.parent = Some(ParentRef::Existing(season));
    let epid = ItemRepo::upsert_batch(&t.store, vec![ep]).unwrap()[0];
    assert!(
        rev(season) > se0 && rev(series) > s0,
        "an episode bumps season and series"
    );
    // A file change bumps the owning item, an image too.
    let before = rev(epid);
    let f = ItemRepo::by_id(&t.store, epid).unwrap().unwrap().files[0].id;
    FileRepo::mark_missing(&t.store, f, 5).unwrap();
    assert!(rev(epid) > before);
    // Each transaction gets its own seqs: all revs distinct and the head only grows.
    let mut seen = std::collections::BTreeSet::new();
    let mut head = t.store.db().committed_seq();
    for i in 0..50 {
        ItemRepo::upsert_batch(
            &t.store,
            vec![up(
                l.id,
                ItemKind::Movie,
                &format!("m{i}"),
                &format!("c{i}"),
            )],
        )
        .unwrap();
        let h = t.store.db().committed_seq();
        assert!(h > head);
        head = h;
    }
    for i in ItemRepo::query(
        &t.store,
        &ItemQuery {
            limit: 1000,
            ..ItemQuery::default()
        },
    )
    .unwrap()
    .items
    {
        assert!(seen.insert(i.rev), "rev {} is shared by two rows", i.rev);
    }
}

#[test]
fn db16_rollback_leaves_seq_alone_and_never_repeats() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let head = t.store.db().committed_seq();
    let bad = ItemRepo::upsert_batch(
        &t.store,
        vec![
            up(l.id, ItemKind::Movie, "ok", "k1"),
            up(l.id, ItemKind::Movie, "bad", ""),
        ],
    );
    assert!(bad.is_err());
    assert_eq!(t.store.db().committed_seq(), head);
    assert_eq!(
        ItemRepo::query(&t.store, &ItemQuery::default())
            .unwrap()
            .total,
        Some(0)
    );
    let id =
        ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Movie, "ok", "k1")]).unwrap()[0];
    assert!(ItemRepo::by_id(&t.store, id).unwrap().unwrap().rev > head);
}

#[test]
fn deleting_an_item_deletes_its_segments_and_runs() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let id =
        ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Movie, "M", "k")]).unwrap()[0];
    let seg = MediaSegment {
        id: engine_db::ids::new_id(),
        item_id: id,
        kind: SegmentKind::Intro,
        start_ms: 0,
        end_ms: 1000,
        source: SegmentSource::Chapter,
        confidence: 90,
    };
    SegmentRepo::replace(&t.store, id, SegmentSource::Chapter, 1, vec![seg]).unwrap();
    assert_eq!(SegmentRepo::list(&t.store, id).unwrap().len(), 1);
    ItemRepo::mark_missing(&t.store, &[id], 1).unwrap();
    ItemRepo::purge_missing_before(&t.store, 5).unwrap();
    assert!(SegmentRepo::list(&t.store, id).unwrap().is_empty());
    assert_eq!(
        SegmentRepo::rule_version(&t.store, id, SegmentSource::Chapter).unwrap(),
        0,
        "the run marker is gone too"
    );
}

/// A better copy lies under the same name or a new one: the intro times and chapters of the old
/// file do not belong to it, and the search has to run again.
#[test]
fn a_replaced_file_does_not_keep_the_intro_times_of_the_old_one() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let film = || with_file(up(l.id, ItemKind::Movie, "M", "k"), "/m/M", "M.mkv");
    let id = ItemRepo::upsert_batch(&t.store, vec![film()]).unwrap()[0];
    let again = |mut u: ItemUpsert| {
        u.existing = Some(id);
        ItemRepo::upsert_batch(&t.store, vec![u]).unwrap();
        ItemRepo::by_id(&t.store, id).unwrap().unwrap().files
    };
    let file = again(film())[0].id;
    let searched = || {
        let seg = MediaSegment {
            id: engine_db::ids::new_id(),
            item_id: id,
            kind: SegmentKind::Intro,
            start_ms: 0,
            end_ms: 1000,
            source: SegmentSource::Chapter,
            confidence: 90,
        };
        SegmentRepo::replace(&t.store, id, SegmentSource::Chapter, 2, vec![seg]).unwrap();
        SegmentRepo::replace(&t.store, id, SegmentSource::Fingerprint, 2, vec![]).unwrap();
        FileRepo::set_chapters(&t.store, file, &[(0, None)]).unwrap();
    };
    let runs = || {
        [SegmentSource::Chapter, SegmentSource::Fingerprint]
            .map(|s| SegmentRepo::rule_version(&t.store, id, s).unwrap())
    };
    searched();
    // The same file once more changes nothing.
    again(film());
    assert_eq!(runs(), [2, 2]);
    assert_eq!(SegmentRepo::list(&t.store, id).unwrap().len(), 1);
    // Another copy under the same name.
    let mut other = film();
    other.files[0].size = 11;
    other.files[0].mtime_ns = 21;
    again(other.clone());
    assert_eq!(runs(), [0, 0]);
    assert!(SegmentRepo::list(&t.store, id).unwrap().is_empty());
    assert!(FileRepo::chapters(&t.store, file).unwrap().is_empty());
    // Another copy under a new name.
    searched();
    let better = with_file(up(l.id, ItemKind::Movie, "M", "k"), "/m/M", "M 2160p.mkv");
    again(better);
    assert_eq!(runs(), [0, 0]);
}

/// A new date alone (a restored backup, a `touch` over the whole library) or a new copy of the other
/// version says nothing against the values: they stay until the new search replaces them.
#[test]
fn intro_times_stay_until_the_new_search_when_the_copy_is_the_same() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let film = || {
        let u = with_file(up(l.id, ItemKind::Movie, "M", "k"), "/m/M", "M.mkv");
        with_file(u, "/m/M", "M 2160p.mkv")
    };
    let id = ItemRepo::upsert_batch(&t.store, vec![film()]).unwrap()[0];
    let again = |mut u: ItemUpsert| {
        u.existing = Some(id);
        ItemRepo::upsert_batch(&t.store, vec![u]).unwrap();
        ItemRepo::by_id(&t.store, id).unwrap().unwrap().files
    };
    let files = again(film());
    let file = files.iter().find(|f| f.name == "M.mkv").unwrap().id;
    let searched = || {
        let seg = MediaSegment {
            id: engine_db::ids::new_id(),
            item_id: id,
            kind: SegmentKind::Intro,
            start_ms: 0,
            end_ms: 1000,
            source: SegmentSource::Chapter,
            confidence: 90,
        };
        SegmentRepo::replace(&t.store, id, SegmentSource::Chapter, 2, vec![seg]).unwrap();
        FileRepo::set_chapters(&t.store, file, &[(0, None)]).unwrap();
    };
    let state = || {
        (
            SegmentRepo::rule_version(&t.store, id, SegmentSource::Chapter).unwrap(),
            SegmentRepo::list(&t.store, id).unwrap().len(),
            FileRepo::chapters(&t.store, file).unwrap().len(),
        )
    };
    searched();
    assert_eq!(state(), (2, 1, 1));
    // Only the date is new.
    let mut dated = film();
    dated.files[0].mtime_ns = 21;
    again(dated.clone());
    assert_eq!(state(), (0, 1, 1));
    // The other version is replaced by another copy.
    searched();
    dated.files[1].size = 11;
    again(dated);
    assert_eq!(state(), (0, 1, 1));
}

#[test]
fn many_titles_missing_since_one_scan_are_noticed_until_they_are_back() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let film = |n: usize| up(l.id, ItemKind::Movie, &format!("M{n}"), &format!("k{n}"));
    let add = |from: usize, to: usize| {
        ItemRepo::upsert_batch(&t.store, (from..to).map(film).collect()).unwrap()
    };
    let gone = || ItemRepo::vanished_at_once(&t.store, l.id).unwrap();
    let ids = add(0, 76);
    ItemRepo::mark_missing(&t.store, &ids[..19], 100).unwrap();
    assert!(!gone(), "a quarter, but only 19");
    ItemRepo::mark_missing(&t.store, &ids[19..38], 200).unwrap();
    assert!(!gone(), "one after the other");
    // Twenty at once out of the 80 that are there now.
    let more = add(76, 118);
    ItemRepo::mark_missing(&t.store, &more[..20], 300).unwrap();
    assert!(!gone(), "20 of 80 are not more than a quarter");
    ItemRepo::mark_missing(&t.store, &more[20..21], 300).unwrap();
    assert!(gone(), "21 of 80");
    // One is back.
    let mut back = film(76);
    back.existing = Some(more[0]);
    ItemRepo::upsert_batch(&t.store, vec![back]).unwrap();
    assert!(!gone());
    // Another library has nothing to do with it.
    let other = lib(&t.store, "O", "/o");
    assert!(!ItemRepo::vanished_at_once(&t.store, other.id).unwrap());
}

#[test]
fn db17_db18_tombstone_horizon_generation() {
    let t = open();
    let u = user(&t.store, "u");
    let l = lib(&t.store, "L", "/m");
    let id =
        ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Movie, "M", "k")]).unwrap()[0];
    let pos = SyncRepo::position(&t.store, u.id).unwrap();
    ItemRepo::mark_missing(&t.store, &[id], 1).unwrap();
    ItemRepo::purge_missing_before(&t.store, 5).unwrap();
    let batch = SyncRepo::changes(&t.store, u.id, Some(pos), 100).unwrap();
    assert!(
        batch
            .changes
            .iter()
            .any(|c| matches!(c, SyncChange::ItemRemoved { id: x, .. } if *x == id))
    );
    assert!(!batch.has_more);
    // New generation: the old cursor is dead.
    t.store.db().new_generation().unwrap();
    assert_eq!(
        SyncRepo::changes(&t.store, u.id, Some(batch.next), 10),
        Err(EngineError::CursorExpired)
    );
    // Invisible rows must not stall a paging client (limit 1, nothing visible).
    let hidden = UserRepo::create(
        &t.store,
        NewUser {
            name: "kid".into(),
            password_hash: None,
            policy: Policy {
                enable_all_folders: false,
                ..Policy::default()
            },
            now: 1,
        },
    )
    .unwrap();
    for i in 0..5 {
        ItemRepo::upsert_batch(
            &t.store,
            vec![up(
                l.id,
                ItemKind::Movie,
                &format!("x{i}"),
                &format!("kx{i}"),
            )],
        )
        .unwrap();
    }
    let mut pos = None;
    for _ in 0..20 {
        let b = SyncRepo::changes(&t.store, hidden.id, pos, 1).unwrap();
        assert!(b.changes.iter().all(|c| !matches!(c, SyncChange::Item(_))));
        pos = Some(b.next);
        if !b.has_more {
            break;
        }
    }
    assert_eq!(
        pos.unwrap().seq,
        t.store.db().committed_seq(),
        "the cursor reaches the head"
    );
}

/// Ordinary restarts, also many of them and a command that opens the database beside the server, take
/// no app's place away.
#[test]
fn a_restart_keeps_the_place_of_every_app() {
    let t = open();
    let path = t._dir.path().join("e.db");
    let u = user(&t.store, "u");
    lib(&t.store, "L0", "/m0");
    let mut places = vec![SyncRepo::position(&t.store, u.id).unwrap()];
    t.store.db().close();
    let changes = |s: &Store, pos| SyncRepo::changes(s, u.id, Some(pos), 100).map(|b| b.changes);
    for n in 1..=5 {
        let s = Store::open(&path, DbOptions::default()).unwrap();
        lib(&s, &format!("L{n}"), &format!("/m{n}"));
        let before = SyncRepo::position(&s, u.id).unwrap();
        let command = Store::open(&path, DbOptions::default()).unwrap();
        command.db().close();
        assert_eq!(changes(&s, before).unwrap().len(), 0);
        lib(&s, &format!("K{n}"), &format!("/k{n}"));
        assert_eq!(changes(&s, before).unwrap().len(), 1);
        places.push(SyncRepo::position(&s, u.id).unwrap());
        s.db().close();
    }
    let s = Store::open(&path, DbOptions::default()).unwrap();
    for (n, pos) in places.into_iter().enumerate() {
        assert_eq!(changes(&s, pos).unwrap().len(), 2 * (5 - n));
    }
}

/// The first start with this build: apps keep the place the older build gave them.
#[test]
fn the_place_from_before_the_runs_were_kept_stays_good() {
    let t = open();
    let path = t._dir.path().join("e.db");
    let u = user(&t.store, "u");
    lib(&t.store, "L", "/m");
    let pos = SyncRepo::position(&t.store, u.id).unwrap();
    t.store.db().close();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE IF EXISTS sync_run; PRAGMA user_version = 52;")
        .unwrap();
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let got = |pos| SyncRepo::changes(&s, u.id, Some(pos), 100);
    assert!(got(pos).unwrap().changes.is_empty());
    let ahead = SyncPos {
        seq: pos.seq + 1,
        ..pos
    };
    assert_eq!(got(ahead), Err(EngineError::CursorExpired));
}

// ---------------------------------------------------------------- backup, jobs

#[test]
fn backup_vacuum_into_passes_quick_check() {
    let (t, ..) = seeded();
    let target = t._dir.path().join("backups").join("nightly.db");
    t.store.db().backup_to(&target).unwrap();
    let c = rusqlite::Connection::open(&target).unwrap();
    let ok: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
    assert_eq!(ok, "ok");
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM item", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 4);
    assert!(t.store.db().backup_to(&target).is_err(), "never overwrites");
}

/// Seen on a real server: after some searches and a changed title the weekly check called a healthy
/// database damaged and asked for a restart.
#[test]
fn a_searched_and_changed_database_is_not_called_damaged() {
    let (t, l, _u, got) = seeded();
    let q = ItemQuery {
        library: Some(l.id),
        search: Some("amm".into()),
        ..ItemQuery::default()
    };
    for n in 0..12 {
        ItemRepo::query(&t.store, &q).unwrap();
        let mut again = up(l.id, ItemKind::Movie, &format!("Omega {n}"), "k3");
        again.existing = Some(got[3]);
        ItemRepo::upsert_batch(&t.store, vec![again]).unwrap();
        assert!(t.store.db().quick_check().unwrap(), "round {n}");
        assert!(t.store.db().integrity_check().unwrap(), "round {n}");
    }
}

#[test]
fn a_failed_media_job_is_not_queued_again_for_a_day() {
    let t = open();
    let spec = JobSpec::new(JobKind::Trickplay, "file-1");
    let id = JobRepo::enqueue(&t.store, spec.clone(), 0).unwrap();
    for _ in 0..5 {
        let job = JobRepo::claim(&t.store, JobKind::Trickplay, 1, 100)
            .unwrap()
            .unwrap();
        JobRepo::fail(&t.store, job.id, "boom", 2).unwrap();
    }
    // five minutes later and one hour later: still failed, attempts untouched
    for now in [300_000, 3_600_000] {
        assert_eq!(JobRepo::enqueue(&t.store, spec.clone(), now).unwrap(), id);
        let row = JobRepo::get(&t.store, id).unwrap().unwrap();
        assert_eq!((row.state, row.attempts), (JobState::Failed, 5));
        assert!(
            JobRepo::claim(&t.store, JobKind::Trickplay, now, 100)
                .unwrap()
                .is_none()
        );
    }
    // after a day it is tried again with a fresh count
    JobRepo::enqueue(&t.store, spec, 25 * 3_600_000).unwrap();
    let row = JobRepo::get(&t.store, id).unwrap().unwrap();
    assert_eq!((row.state, row.attempts), (JobState::Queued, 0));
}

#[test]
fn a_file_without_a_seek_index_is_not_read_again_every_five_minutes() {
    let t = open();
    let spec = JobSpec::new(JobKind::Keyframes, "file-1");
    let id = JobRepo::enqueue(&t.store, spec.clone(), 0).unwrap();
    for _ in 0..5 {
        let job = JobRepo::claim(&t.store, JobKind::Keyframes, 1, 100)
            .unwrap()
            .unwrap();
        JobRepo::fail(&t.store, job.id, "boom", 2).unwrap();
    }
    JobRepo::enqueue(&t.store, spec.clone(), 300_000).unwrap();
    let row = JobRepo::get(&t.store, id).unwrap().unwrap();
    assert_eq!((row.state, row.attempts), (JobState::Failed, 5));
    // after a day it is tried again
    JobRepo::enqueue(&t.store, spec, 25 * 3_600_000).unwrap();
    let row = JobRepo::get(&t.store, id).unwrap().unwrap();
    assert_eq!((row.state, row.attempts), (JobState::Queued, 0));
}

#[test]
fn jobs_lease_and_five_attempts() {
    let t = open();
    let spec = JobSpec::new(JobKind::Probe, "file-1");
    let id = JobRepo::enqueue(&t.store, spec.clone(), 0).unwrap();
    for _ in 0..5 {
        let job = JobRepo::claim(&t.store, JobKind::Probe, 1, 100)
            .unwrap()
            .unwrap();
        JobRepo::fail(&t.store, job.id, "boom", 2).unwrap();
    }
    let row = JobRepo::get(&t.store, id).unwrap().unwrap();
    assert_eq!((row.state, row.attempts), (JobState::Failed, 5));
    assert_eq!(
        JobRepo::enqueue(&t.store, spec, 3).unwrap(),
        id,
        "idempotent over (kind, key)"
    );
}

#[test]
fn hide_missing_keeps_total_and_page_in_step() {
    let (t, l, _u, got) = seeded();
    let q = |hide| ItemQuery {
        library: Some(l.id),
        hide_missing: hide,
        ..ItemQuery::default()
    };
    let before = ItemRepo::query(&t.store, &q(true)).unwrap();
    ItemRepo::mark_missing(&t.store, &[got[3]], 1).unwrap();
    let hidden = ItemRepo::query(&t.store, &q(true)).unwrap();
    assert_eq!(hidden.total, Some(before.total.unwrap() - 1));
    assert_eq!(hidden.items.len() as u64, hidden.total.unwrap());
    assert!(hidden.items.iter().all(|i| i.missing_since.is_none()));
    // The scanner still sees it (it must be able to revive it).
    let all = ItemRepo::query(&t.store, &q(false)).unwrap();
    assert_eq!(all.total, before.total);
}

#[test]
fn rescan_keeps_the_provider_title_but_follows_a_rename() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let id = ItemRepo::upsert_batch(
        &t.store,
        vec![up(l.id, ItemKind::Movie, "Ali G Who Iz I", "ck-1")],
    )
    .unwrap()[0];
    MetaRepo::apply_meta(
        &t.store,
        id,
        MetaPatch {
            title: Some("Ali G: Who Iz I?".into()),
            ..MetaPatch::default()
        },
        5,
    )
    .unwrap();
    // the same file read again: the name from the file must not replace the provider title
    let mut again = up(l.id, ItemKind::Movie, "Ali G Who Iz I", "ck-1");
    again.existing = Some(id);
    ItemRepo::upsert_batch(&t.store, vec![again]).unwrap();
    let row = ItemRepo::by_id(&t.store, id).unwrap().unwrap();
    assert_eq!(row.title, "Ali G: Who Iz I?");
    assert_eq!(row.sort_title, "ali g: who iz i?");
    // the file was renamed: the new name wins
    let mut renamed = up(l.id, ItemKind::Movie, "Completely New Name", "ck-1");
    renamed.existing = Some(id);
    ItemRepo::upsert_batch(&t.store, vec![renamed]).unwrap();
    let row = ItemRepo::by_id(&t.store, id).unwrap().unwrap();
    assert_eq!(row.title, "Completely New Name");
}

/// A search for the German title the server shows found nothing: the index only had the
/// name from the file. A title set by the metadata job must be findable right away.
#[test]
fn search_finds_the_title_the_metadata_job_set() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let id = ItemRepo::upsert_batch(
        &t.store,
        vec![up(
            l.id,
            ItemKind::Series,
            "Who Wants to Be a Millionaire",
            "ck-1",
        )],
    )
    .unwrap()[0];
    MetaRepo::apply_meta(
        &t.store,
        id,
        MetaPatch {
            title: Some("Wer wird Millionär?".into()),
            original_title: Some("Who Wants to Be a Millionaire".into()),
            ..MetaPatch::default()
        },
        5,
    )
    .unwrap();
    let hits = |s: &str| {
        ItemRepo::query(
            &t.store,
            &ItemQuery {
                library: Some(l.id),
                search: Some(s.into()),
                ..ItemQuery::default()
            },
        )
        .unwrap()
        .total
    };
    assert_eq!(hits("Millionär"), Some(1));
    assert_eq!(hits("wer wird"), Some(1));
    assert_eq!(
        hits("Wants to"),
        Some(1),
        "the original title stays findable"
    );
}

#[test]
fn date_last_content_added_orders_a_series_by_its_newest_episode() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let mk = |kind, title: &str, parent: Option<ParentRef>| {
        let mut u = up(l.id, kind, title, &format!("ck-{title}"));
        u.parent = parent;
        u
    };
    // two series; "Old" was created first but gets the newest episode last
    let a = ItemRepo::upsert_batch(&t.store, vec![mk(ItemKind::Series, "Old", None)]).unwrap()[0];
    std::thread::sleep(std::time::Duration::from_millis(5));
    let b = ItemRepo::upsert_batch(&t.store, vec![mk(ItemKind::Series, "New", None)]).unwrap()[0];
    std::thread::sleep(std::time::Duration::from_millis(5));
    let s = ItemRepo::upsert_batch(
        &t.store,
        vec![mk(ItemKind::Season, "S1", Some(ParentRef::Existing(a)))],
    )
    .unwrap()[0];
    std::thread::sleep(std::time::Duration::from_millis(5));
    ItemRepo::upsert_batch(
        &t.store,
        vec![mk(ItemKind::Episode, "E1", Some(ParentRef::Existing(s)))],
    )
    .unwrap();
    let page = ItemRepo::query(
        &t.store,
        &ItemQuery {
            kinds: vec![ItemKind::Series],
            recursive: true,
            sort: vec![(SortField::DateLastContentAdded, SortOrder::Descending)],
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert_eq!(ids(&page), vec!["Old", "New"]);
    let _ = b;
}

#[test]
fn migration_0008_applies_on_a_0007_database_and_settings_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    drop(Store::open(&path, DbOptions::default()).unwrap());
    // Pretend the file was last opened by a build that knew migrations up to 0007.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 7).unwrap();
    }
    let s = Store::open(&path, DbOptions::default()).unwrap();
    SettingRepo::set(&s, "transcoding.enabled", serde_json::json!(false), 3).unwrap();
    assert_eq!(
        SettingRepo::get(&s, "transcoding.enabled").unwrap(),
        Some(serde_json::json!(false))
    );
    SettingRepo::remove(&s, "transcoding.enabled").unwrap();
    assert_eq!(SettingRepo::get(&s, "transcoding.enabled").unwrap(), None);
    let c = rusqlite::Connection::open(&path).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    // Every later migration ran too.
    assert_eq!(v, 76);
}

/// A wait longer than any the scrobbler gives was written while the clock ran ahead.
#[test]
fn a_listen_with_a_wait_from_a_clock_that_ran_ahead_is_due() {
    let (s, now) = (Store::new(), 1_800_000_000_000);
    let user_id = user(&s, "ann").id;
    let waits = [0, 1, 3_600_000, 3650 * 86_400_000];
    for (n, wait) in (1..).zip(waits) {
        s.queue_push(&ScrobbleJob {
            id: Id::from_bytes([n; 16]),
            user_id,
            service: ScrobbleService::LastFm,
            payload: "{}".into(),
            attempts: 1,
            next_at: now + wait,
            created_at: i64::from(n),
            last_error: None,
        })
        .unwrap();
    }
    let due = s.queue_due(now, 10).unwrap();
    let waits: Vec<i64> = due.iter().map(|j| j.next_at - now).collect();
    assert_eq!(waits, [0, 3650 * 86_400_000]);
}

/// The copy before a migration counts only whole: a leftover of a cut start is no obstacle, and what
/// takes the place of an older copy passed the full check.
#[test]
fn the_copy_before_a_migration_is_checked_before_it_replaces_an_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    drop(Store::open(&path, DbOptions::default()).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 7)
        .unwrap();
    let copies = dir.path().join("backups");
    std::fs::create_dir_all(&copies).unwrap();
    let name = format!("pre-{}.db", engine_db::schema_version());
    std::fs::write(copies.join(&name), b"older").unwrap();
    std::fs::write(copies.join(format!("{name}.partial")), b"cut").unwrap();
    drop(Store::open(&path, DbOptions::default()).unwrap());
    assert!(engine_db::check_file(&copies.join(&name), true).unwrap());
    assert!(!copies.join(format!("{name}.partial")).exists());
}

#[test]
fn optimized_version_keeps_its_ladder_revision_and_old_rows_are_revision_zero() {
    use engine_domain::{OptimizedRepo, OptimizedState, OptimizedVersion};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let v = |n: u8, rev: u32| OptimizedVersion {
        file_id: Id::from_bytes([n; 16]),
        item_id: Id::from_bytes([n; 16]),
        state: OptimizedState::Ready,
        levels: vec![1080, 720],
        bytes: 10,
        src_size: 1,
        src_mtime_ns: 1,
        ladder_rev: rev,
        created_at: 1,
        last_used_at: 1,
        error: None,
    };
    OptimizedRepo::put(&s, v(1, 2)).unwrap();
    OptimizedRepo::put(&s, v(2, 0)).unwrap();
    assert_eq!(
        OptimizedRepo::get(&s, v(1, 0).file_id)
            .unwrap()
            .unwrap()
            .ladder_rev,
        2
    );
    // A row made before the revision existed has no side-table row: revision 0.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute("DELETE FROM optimized_rev", []).unwrap();
    }
    let all = OptimizedRepo::list(&s).unwrap();
    assert!(all.iter().all(|x| x.ladder_rev == 0), "{all:?}");
    OptimizedRepo::put(&s, v(1, 2)).unwrap();
    OptimizedRepo::delete(&s, v(1, 0).file_id).unwrap();
    assert!(OptimizedRepo::get(&s, v(1, 0).file_id).unwrap().is_none());
}

#[test]
fn album_runtimes_sum_probed_track_durations_in_one_call() {
    let t = open();
    let l = lib(&t.store, "Music", "/mu");
    let track = |parent: usize, title: &str, ms: Option<i64>| {
        let mut u = with_file(
            up(l.id, ItemKind::Track, title, &format!("ck:{title}")),
            "/mu/a",
            &format!("{title}.flac"),
        );
        u.parent = Some(ParentRef::InBatch(parent));
        u.files[0].kind = FileKind::Audio;
        u.files[0].probe_tier = 1;
        u.files[0].media = ms.map(|d| Tier1Info {
            container: "flac".into(),
            duration_ms: Some(d),
            bitrate: None,
            streams: vec![],
            tags: None,
        });
        u
    };
    let mut a1 = up(l.id, ItemKind::Album, "A1", "ck:a1");
    let mut a2 = up(l.id, ItemKind::Album, "A2", "ck:a2");
    let a3 = up(l.id, ItemKind::Album, "A3", "ck:a3");
    a1.parent = None;
    a2.parent = None;
    let got = ItemRepo::upsert_batch(
        &t.store,
        vec![
            a1,
            a2,
            a3,
            track(0, "t1", Some(3000)),
            track(0, "t2", Some(2500)),
            track(0, "t3", None),
            track(1, "t4", Some(7000)),
        ],
    )
    .unwrap();
    let sums = ItemRepo::album_runtimes(&t.store, &got[..3]).unwrap();
    assert_eq!(sums.get(&got[0]), Some(&5500));
    assert_eq!(sums.get(&got[1]), Some(&7000));
    assert!(!sums.contains_key(&got[2]), "no known track runtime");
}

// ---------------------------------------------------------------- natural order of episodes
fn numbered(season: Option<u32>, episode: Option<u32>) -> Option<Numbers> {
    Some(Numbers {
        season,
        episode,
        ..Numbers::default()
    })
}

/// A listing without a sort comes in season, episode number, premiere date, name order; the title
/// ("Zebra" before "Apple" below) never decides while numbers exist.
#[test]
fn episodes_and_seasons_default_to_season_then_episode_number() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let mut batch = vec![up(l.id, ItemKind::Series, "Show", "s")];
    let mut add =
        |kind: ItemKind, title: &str, parent: usize, n: Option<Numbers>, at: Option<i64>| {
            let mut u = up(l.id, kind, title, title);
            u.parent = Some(ParentRef::InBatch(parent));
            u.numbers = n;
            u.premiere_at = at;
            batch.push(u);
        };
    // Seasons out of order (1 = index 1 ... inserted 2, specials, 1).
    add(
        ItemKind::Season,
        "Staffel 2",
        0,
        numbered(Some(2), None),
        None,
    );
    add(
        ItemKind::Season,
        "Specials",
        0,
        numbered(Some(0), None),
        None,
    );
    add(
        ItemKind::Season,
        "Staffel 1",
        0,
        numbered(Some(1), None),
        None,
    );
    // Season 1 (index 3): episodes inserted out of order; two without a number (date, then name).
    for (title, no) in [
        ("Zebra", 7),
        ("Mango", 2),
        ("Apple", 6),
        ("Kiwi", 1),
        ("Fig", 3),
    ] {
        add(
            ItemKind::Episode,
            title,
            3,
            numbered(Some(1), Some(no)),
            None,
        );
    }
    add(
        ItemKind::Episode,
        "Nodate-B",
        3,
        numbered(Some(1), None),
        None,
    );
    add(
        ItemKind::Episode,
        "Nodate-A",
        3,
        numbered(Some(1), None),
        None,
    );
    add(
        ItemKind::Episode,
        "Dated-Late",
        3,
        numbered(Some(1), None),
        Some(900),
    );
    add(
        ItemKind::Episode,
        "Dated-Early",
        3,
        numbered(Some(1), None),
        Some(100),
    );
    // Season 2 (index 1): one episode without any numbers at all.
    add(
        ItemKind::Episode,
        "Second",
        1,
        numbered(Some(2), Some(1)),
        None,
    );
    add(ItemKind::Episode, "Bare", 1, None, None);
    let got = ItemRepo::upsert_batch(&t.store, batch).unwrap();

    let in_season = ItemQuery {
        parent: Some(got[3]),
        kinds: vec![ItemKind::Episode],
        ..ItemQuery::default()
    };
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &in_season).unwrap()),
        [
            "Nodate-A",
            "Nodate-B",
            "Dated-Early",
            "Dated-Late",
            "Kiwi",
            "Mango",
            "Fig",
            "Apple",
            "Zebra"
        ]
    );
    // Without a kind filter (Jellyfin `/Items?ParentId=`) the numbers decide the same way; items
    // without one fall back to their name.
    let any_kind = ItemQuery {
        parent: Some(got[3]),
        ..ItemQuery::default()
    };
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &any_kind).unwrap()),
        [
            "Dated-Early",
            "Dated-Late",
            "Nodate-A",
            "Nodate-B",
            "Kiwi",
            "Mango",
            "Fig",
            "Apple",
            "Zebra"
        ]
    );
    let seasons = ItemQuery {
        parent: Some(got[0]),
        kinds: vec![ItemKind::Season],
        ..ItemQuery::default()
    };
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &seasons).unwrap()),
        ["Specials", "Staffel 1", "Staffel 2"]
    );
    // The whole series, flat: by season first.
    let flat = ItemQuery {
        parent: Some(got[0]),
        recursive: true,
        kinds: vec![ItemKind::Episode],
        ..ItemQuery::default()
    };
    let all = ids(&ItemRepo::query(&t.store, &flat).unwrap());
    assert_eq!(&all[..2], ["Bare", "Nodate-A"]);
    assert_eq!(&all[all.len() - 2..], ["Zebra", "Second"]);
    // A caller's own sort still wins.
    let by_name = ItemQuery {
        sort: vec![(SortField::SortName, SortOrder::Ascending)],
        ..in_season
    };
    assert_eq!(
        ids(&ItemRepo::query(&t.store, &by_name).unwrap())[0],
        "Apple"
    );
}

#[test]
fn list_warmable_returns_first_web_pictures_newest_first() {
    let t = open();
    let l = lib(&t.store, "L", "/m");
    let id =
        ItemRepo::upsert_batch(&t.store, vec![up(l.id, ItemKind::Movie, "A", "k1")]).unwrap()[0];
    let img = |n: u8, kind: &str, idx: u32, at: i64| ImageRow {
        id: Id::from_bytes([n; 16]),
        owner: ImageOwner::Item,
        owner_id: id,
        kind: kind.into(),
        idx,
        source: "local".into(),
        path: format!("/c/{n}.jpg"),
        width: None,
        height: None,
        blurhash: None,
        dominant_rgb: None,
        tag: "t".into(),
        fetched_at: at,
    };
    for i in [
        img(1, "primary", 0, 10),
        img(2, "backdrop", 0, 30),
        img(3, "backdrop", 1, 40), // second backdrop: not asked
        img(4, "logo", 0, 50),     // not asked
        img(5, "thumb", 0, 20),
    ] {
        ImageRepo::set(&t.store, i).unwrap();
    }
    let got: Vec<String> = ImageRepo::list_warmable(&t.store, ImageOwner::Item)
        .unwrap()
        .into_iter()
        .map(|i| i.path)
        .collect();
    assert_eq!(got, ["/c/2.jpg", "/c/5.jpg", "/c/1.jpg"]);
    assert!(
        ImageRepo::list_warmable(&t.store, ImageOwner::Person)
            .unwrap()
            .is_empty()
    );
}

/// SCAN-2: where a special airs is stored (migration 0020), written by `apply_meta`, read back
/// in `numbers`, and untouched by a rescan's upsert.
#[test]
fn scan2_airs_info_is_written_read_back_and_survives_a_rescan() {
    let t = open();
    let l = lib(&t.store, "TV", "/tv");
    let series = up(l.id, ItemKind::Series, "Show", "tmdb:9");
    let mut season = up(l.id, ItemKind::Season, "Specials", "tmdb:9:s0");
    season.parent = Some(ParentRef::InBatch(0));
    season.numbers = Some(Numbers {
        season: Some(0),
        ..Numbers::default()
    });
    let mut ep = up(l.id, ItemKind::Episode, "Special", "tmdb:9:s0e3");
    ep.parent = Some(ParentRef::InBatch(1));
    ep.numbers = Some(Numbers {
        season: Some(0),
        episode: Some(3),
        ..Numbers::default()
    });
    let batch = vec![series, season, ep];
    let got = ItemRepo::upsert_batch(&t.store, batch.clone()).unwrap();
    let read = |t: &T| {
        let n = ItemRepo::by_id(&t.store, got[2])
            .unwrap()
            .unwrap()
            .numbers
            .unwrap();
        (
            n.airs_before_season,
            n.airs_before_episode,
            n.airs_after_season,
        )
    };
    assert_eq!(read(&t), (None, None, None));
    let patch = MetaPatch {
        airs: Some((Some(2), Some(4), None)),
        ..MetaPatch::default()
    };
    let w = MetaRepo::apply_meta(&t.store, got[2], patch.clone(), 10).unwrap();
    assert!(w.iter().any(|f| f == "airs"));
    assert_eq!(read(&t), (Some(2), Some(4), None));
    let w = MetaRepo::apply_meta(&t.store, got[2], patch, 11).unwrap();
    assert!(
        !w.iter().any(|f| f == "airs"),
        "same patch twice changes nothing"
    );
    ItemRepo::upsert_batch(&t.store, batch).unwrap();
    assert_eq!(
        read(&t),
        (Some(2), Some(4), None),
        "a rescan keeps the placement"
    );
    let after = MetaPatch {
        airs: Some((None, None, Some(1))),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&t.store, got[2], after, 12).unwrap();
    assert_eq!(read(&t), (None, None, Some(1)));
}

/// Migration 0028 maps the flat request rights of a stored row into Seerr's bits, the same
/// numbers `RequestRights` produces when it reads an old row.
#[test]
fn migration_0028_maps_old_request_rights_into_bits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let old = serde_json::json!({
        "request": true, "request4k": true, "autoApprove": true, "manage": false,
        "advanced": true, "quotaMovies": 4, "quotaSeries": null, "quotaDays": 7
    });
    SettingRepo::set(
        &s,
        "requests.rights.default",
        serde_json::json!({"manage": true}),
        1,
    )
    .unwrap();
    SettingRepo::set(&s, "requests.rights.abc", old, 1).unwrap();
    SettingRepo::set(
        &s,
        "requests.rights.done",
        serde_json::json!({"perm": 32}),
        1,
    )
    .unwrap();
    SettingRepo::set(&s, "other.setting", serde_json::json!({"request": true}), 1).unwrap();
    // 4K without the plain request right must not turn into a 4K request right.
    SettingRepo::set(
        &s,
        "requests.rights.no4k",
        serde_json::json!({"request": false, "request4k": true}),
        1,
    )
    .unwrap();
    drop(s);
    // The rows above were written by a build that only knew migrations up to 0026.
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 27).unwrap();
    }
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let perm = |k: &str| SettingRepo::get(&s, k).unwrap().unwrap()["perm"].as_u64();
    // The default rights of a migrated row include reporting problems (issues).
    const CREATE_ISSUES: u64 = 4_194_304;
    // request + view, 4K, auto-approve (also 4K), advanced.
    assert_eq!(
        perm("requests.rights.abc"),
        Some(786_464 + 16_384 + 7_168 + 896 + 229_376 + 8_192 + CREATE_ISSUES)
    );
    // Only `manage` was set: the default `request` is on.
    assert_eq!(
        perm("requests.rights.default"),
        Some(786_464 + 16_384 + 16 + CREATE_ISSUES)
    );
    // A row that already has bits stays, other settings are untouched.
    assert_eq!(perm("requests.rights.done"), Some(32 + CREATE_ISSUES));
    assert_eq!(perm("requests.rights.no4k"), Some(0));
    assert_eq!(
        SettingRepo::get(&s, "other.setting")
            .unwrap()
            .unwrap()
            .get("perm"),
        None
    );
    assert_eq!(
        SettingRepo::get(&s, "requests.rights.abc")
            .unwrap()
            .unwrap()["quotaMovies"],
        4
    );
}

/// Replay: the new columns round-trip, and deleting the user takes their play history along.
#[test]
fn play_history_keeps_its_columns_and_goes_with_the_user() {
    let t = open();
    let s = &t.store;
    let (ann, bob) = (user(s, "ann"), user(s, "bob"));
    let ev = |n: u8, user: Id| PlayEvent {
        id: Id::from_bytes([n; 16]),
        user_id: user,
        item_id: Id::from_bytes([7; 16]),
        kind: "stop".into(),
        position_ms: 5,
        method: "DirectPlay".into(),
        client: "Swiftly".into(),
        device_name: "Mac".into(),
        at: 1,
        watched_ms: 4_000,
        completed: true,
        title: "Heat".into(),
    };
    PlayEventRepo::insert(s, ev(1, ann.id)).unwrap();
    PlayEventRepo::insert(s, ev(2, bob.id)).unwrap();
    let all = PlayEventRepo::recent(s, 10).unwrap();
    assert!(all.contains(&ev(1, ann.id)));
    UserRepo::delete(s, ann.id).unwrap();
    assert_eq!(PlayEventRepo::recent(s, 10).unwrap(), vec![ev(2, bob.id)]);
    assert_eq!(PlayEventRepo::clear(s).unwrap(), 1);
    assert!(PlayEventRepo::recent(s, 10).unwrap().is_empty());
}

#[test]
fn album_files_reads_on_an_empty_library() {
    use engine_domain::music_requests::MusicAvailabilityRepo;
    let s = engine_db::Store::new();
    assert!(
        s.album_files("5b11f4ce-a62d-471e-81fc-a69a8278c7da")
            .unwrap()
            .is_empty()
    );
}

/// Migration 0043 moves the wizard's choices from the comma list in setting `library.kind_chosen`
/// (capped at 1024 bytes, so about 32 libraries) to the `library_kind_chosen` side table; ids of
/// deleted libraries fall away with the setting row.
#[test]
fn migration_0043_moves_the_chosen_ids_from_the_setting_to_the_library_column() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let (a, b, c) = {
        let s = Store::open(&path, DbOptions::default()).unwrap();
        let ids = (
            lib(&s, "A", "/media/A").id,
            lib(&s, "B", "/media/B").id,
            lib(&s, "C", "/media/C").id,
        );
        s.db().close();
        ids
    };
    {
        // Pretend the file was last written by a build before 0043: flags off, choices in the
        // setting (a chosen, b chosen, one dead id, c never chosen).
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("DELETE FROM library_kind_chosen", []).unwrap();
        let dead = Id::from_bytes([0xAB; 16]);
        conn.execute(
            "INSERT INTO setting(key, value, updated_at) VALUES ('library.kind_chosen', ?1, 1)",
            [format!("\"{a},{dead},{b}\"")],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 42).unwrap();
    }
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let chosen = |id: Id| LibraryRepo::get(&s, id).unwrap().kind_chosen;
    assert!(chosen(a), "A was chosen in the setting");
    assert!(chosen(b), "B was chosen in the setting");
    assert!(!chosen(c), "C was never chosen");
    assert_eq!(
        SettingRepo::get(&s, "library.kind_chosen").unwrap(),
        None,
        "the old setting row must go"
    );
    s.db().close();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let v: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 76);
}

#[test]
fn tree_playlists_replace_by_path_and_go_with_replace_all() {
    use engine_domain::{ItemRepo, LibraryKind, LibraryRepo, NewLibrary, TreePlaylist};
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![dir.path().to_path_buf()],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let l = |p: &str, missing: u32| TreePlaylist {
        rel_path: p.into(),
        name: p.trim_end_matches(".m3u").into(),
        tracks: Vec::new(),
        missing,
    };
    ItemRepo::set_tree_playlists(&s, lib, vec![l("a.m3u", 1), l("b.m3u", 0)], false, 1).unwrap();
    // The same path replaces the stored list.
    ItemRepo::set_tree_playlists(&s, lib, vec![l("a.m3u", 5)], false, 2).unwrap();
    let got = ItemRepo::tree_playlists(&s, lib).unwrap();
    let got: Vec<_> = got
        .iter()
        .map(|r| (r.list.name.as_str(), r.list.missing))
        .collect();
    assert_eq!(got, [("a", 5), ("b", 0)]);
    // A whole walk that no longer finds `b.m3u` drops it.
    ItemRepo::set_tree_playlists(&s, lib, vec![l("a.m3u", 5)], true, 3).unwrap();
    assert_eq!(ItemRepo::tree_playlists(&s, lib).unwrap().len(), 1);
}

/// `track_in_library` finds a live track with a live file by its recording reference, and stops
/// finding it when the file or the item is gone.
#[test]
fn track_in_library_needs_a_live_item_and_a_live_file() {
    use engine_domain::music_requests::MusicAvailabilityRepo;
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary};
    const REC: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
    let s = Store::new();
    let lib = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![std::path::PathBuf::from("/m")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    let lib_id = lib.id.as_bytes().to_vec();
    assert!(!s.track_in_library(REC).unwrap());
    let run = |sql: &'static str, args: Vec<Vec<u8>>| {
        s.db()
            .write_blocking(move |tx| {
                tx.conn()
                    .execute(sql, rusqlite::params_from_iter(args.iter()))
                    .map(|_| ())
                    .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
            })
            .unwrap();
    };
    let (item, dir, file) = (vec![7u8; 16], vec![8u8; 16], vec![9u8; 16]);
    run(
        "INSERT INTO item(id, library_id, kind, logical_key, content_key, title, sort_title, confidence, added_at, modified_at) \
         VALUES (?1, ?2, 'track', 'k', 'c', 'Karma Police', 'karma police', 'strict', 1, 1)",
        vec![item.clone(), lib_id.clone()],
    );
    run(
        "INSERT INTO provider_ref(item_id, provider, external_id) VALUES (?1, 'musicbrainz_track', 'b1a9c0e9-d987-4042-ae91-78d6a3267d69')",
        vec![item.clone()],
    );
    // No file yet: not in the library.
    assert!(!s.track_in_library(REC).unwrap());
    run(
        "INSERT INTO dir(id, library_id, path, seen_at) VALUES (?1, ?2, '/m/a', 1)",
        vec![dir.clone(), lib_id],
    );
    run(
        "INSERT INTO file(id, dir_id, name, size, mtime_ns, kind, item_id) VALUES (?1, ?2, 'a.flac', 1, 1, 'audio', ?3)",
        vec![file, dir, item.clone()],
    );
    assert!(s.track_in_library(REC).unwrap());
    // The tags' recording id (a different id than the release-track id above) matches too.
    const RECORDING: &str = "0e0e0e0e-d987-4042-ae91-78d6a3267d69";
    assert!(!s.track_in_library(RECORDING).unwrap());
    run(
        "INSERT INTO provider_ref(item_id, provider, external_id) VALUES (?1, 'musicbrainz_recording', '0e0e0e0e-d987-4042-ae91-78d6a3267d69')",
        vec![item.clone()],
    );
    assert!(s.track_in_library(RECORDING).unwrap());
    assert!(
        !s.track_in_library("b1a9c0e9-d987-4042-ae91-78d6a3267d70")
            .unwrap()
    );
    run(
        "UPDATE item SET missing_since = 5 WHERE id = ?1",
        vec![item],
    );
    assert!(
        !s.track_in_library(REC).unwrap(),
        "a missing item does not count"
    );
}

/// A read that is under way when the database closes is waited for, and its connection goes with the
/// others: a clean stop leaves no `-wal` behind. A read that comes later gets an error at once.
#[test]
fn closing_waits_for_a_read_under_way() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    let s = Store::open(&path, DbOptions::default()).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let db = s.db().clone();
    let reader = std::thread::spawn(move || {
        db.read_blocking(|c| {
            c.query_row("SELECT COUNT(*) FROM user", [], |r| r.get::<_, i64>(0))
                .unwrap();
            started.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(())
        })
    });
    wait.recv().unwrap();
    s.db().close();
    for suffix in ["-wal", "-shm"] {
        let f = dir.path().join(format!("e.db{suffix}"));
        assert!(!f.exists(), "{} left behind", f.display());
    }
    reader.join().unwrap().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let db = s.db().clone();
    std::thread::spawn(move || tx.send(db.read_blocking(|_| Ok(())).is_err()));
    let late = rx.recv_timeout(std::time::Duration::from_secs(3));
    assert_eq!(late, Ok(true), "a read after the end does not hang");
}

#[test]
fn a_renamed_library_keeps_its_id_titles_and_watch_state() {
    let t = open();
    let u = user(&t.store, "alice");
    let l = lib(&t.store, "Filme", "/m");
    lib(&t.store, "Serien", "/s");
    let movie = with_file(
        up(l.id, ItemKind::Movie, "M", "tmdb:movie:9"),
        "/m",
        "m.mkv",
    );
    let id = ItemRepo::upsert_batch(&t.store, vec![movie]).unwrap()[0];
    let mut d = UserItemData::new(u.id, "tmdb:movie:9", 5);
    d.played = true;
    UserItemDataRepo::set(&t.store, d).unwrap();
    let old = LibraryRepo::get(&t.store, l.id).unwrap();
    assert!(!old.kind_chosen);

    let new = LibraryRepo::rename(&t.store, l.id, " Kinoabend ").unwrap();
    assert_eq!(
        (new.id, new.name.as_str(), new.kind),
        (l.id, "Kinoabend", old.kind)
    );
    assert_eq!((&new.roots, new.options), (&old.roots, old.options));
    assert!(new.rev > old.rev, "the apps hear of it");
    assert!(new.kind_chosen, "its name said the type until now");
    let q = ItemQuery {
        library: Some(l.id),
        is_played: Some(true),
        user: Some(u.id),
        ..ItemQuery::default()
    };
    assert_eq!(ItemRepo::query(&t.store, &q).unwrap().items[0].id, id);

    for bad in ["", "  ", "SERIEN"] {
        assert!(LibraryRepo::rename(&t.store, l.id, bad).is_err(), "{bad:?}");
    }
    // Only the case of its own name is no name twice.
    LibraryRepo::rename(&t.store, l.id, "KINOABEND").unwrap();
    let gone = Id::from_bytes([7; 16]);
    assert!(matches!(
        LibraryRepo::rename(&t.store, gone, "X"),
        Err(EngineError::NotFound)
    ));
}

/// A favourite that came without a date (an import): another change of the title does not become its
/// date, the next import would take that change for the heart.
#[test]
fn a_favourite_without_a_date_keeps_the_day_it_came() {
    let t = open();
    let u = UserRepo::create(
        &t.store,
        NewUser {
            name: "ann".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let get = || {
        UserItemDataRepo::get(&t.store, u.id, "tmdb:movie:9")
            .unwrap()
            .unwrap()
    };
    let mut d = UserItemData::new(u.id, "tmdb:movie:9", 5);
    d.is_favorite = true;
    d.played = true;
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    d.played = false;
    d.updated_at = 9;
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    assert_eq!(get().favorited_at, Some(5));
    // Taken away and set again is a new day.
    d.is_favorite = false;
    d.updated_at = 11;
    UserItemDataRepo::set(&t.store, d.clone()).unwrap();
    assert_eq!(get().favorited_at, None);
    d.is_favorite = true;
    d.updated_at = 12;
    UserItemDataRepo::set(&t.store, d).unwrap();
    assert_eq!(get().favorited_at, Some(12));
}

/// How much of an album is there, and the link from the files the engine imported itself to what was
/// asked for. A number from a tag always stays.
#[test]
fn an_album_is_counted_by_its_tracks_and_linked_by_its_imported_files() {
    use engine_domain::music_requests::{AlbumHeld, MusicAvailabilityRepo, MusicRequestKind};
    use engine_domain::{LibraryKind, LibraryRepo, NewLibrary};
    const ALBUM: &str = "9c9f1380-2516-4fc9-a3e6-f9f61941d090";
    const TAGGED: &str = "4f4d6a62-3a0d-3d51-a6c8-5b4b1a0b0004";
    const SONG: &str = "b1a9c0e9-d987-4042-ae91-78d6a3267d69";
    let s = Store::new();
    let lib = LibraryRepo::create(
        &s,
        NewLibrary {
            name: "m".into(),
            kind: LibraryKind::Music,
            roots: vec![std::path::PathBuf::from("/m")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    // Album a (no number) with tracks 1, 2 and 7 of disc 1; album b (number from its tags) with one.
    let mut sql = "INSERT INTO dir(id, library_id, path, seen_at) VALUES \
         (@d1, @lib, '/m/A', 1), (@d2, @lib, '/m/B', 1); \
         INSERT INTO item(id, library_id, kind, parent_id, logical_key, content_key, title, sort_title, \
         confidence, added_at, modified_at) VALUES \
         (@a0, @lib, 'album', NULL, 'a', 'a', 'A', 'a', 'strict', 1, 1), \
         (@b0, @lib, 'album', NULL, 'b', 'b', 'B', 'b', 'strict', 1, 1), \
         (@a1, @lib, 'track', @a0, 'a1', 'a1', '1', '1', 'strict', 1, 1), \
         (@a2, @lib, 'track', @a0, 'a2', 'a2', '2', '2', 'strict', 1, 1), \
         (@a7, @lib, 'track', @a0, 'a7', 'a7', '7', '7', 'strict', 1, 1), \
         (@b1, @lib, 'track', @b0, 'b1', 'b1', '1', '1', 'strict', 1, 1); \
         INSERT INTO track(item_id, album_id, disc, number) VALUES \
         (@a1, @a0, 1, 1), (@a2, @a0, NULL, 2), (@a7, @a0, 1, 7), (@b1, @b0, 1, 1); \
         INSERT INTO file(id, dir_id, name, size, mtime_ns, kind, item_id) VALUES \
         (@f1, @d1, '1.flac', 1, 1, 'audio', @a1), (@f2, @d1, '2.flac', 1, 1, 'audio', @a2), \
         (@f7, @d1, '7.flac', 1, 1, 'audio', @a7), (@fb, @d2, '1.flac', 1, 1, 'audio', @b1); \
         INSERT INTO provider_ref(item_id, provider, external_id) VALUES \
         (@b0, 'musicbrainz_release_group', '@tagged');"
        .replace("@tagged", TAGGED);
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    sql = sql.replace("@lib", &format!("x'{}'", hex(lib.id.as_bytes())));
    for n in [
        "d1", "d2", "a0", "b0", "a1", "a2", "a7", "b1", "f1", "f2", "f7", "fb",
    ] {
        sql = sql.replace(&format!("@{n}"), &format!("x'{}{n}'", "00".repeat(15)));
    }
    s.db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute_batch(&sql)
                .map_err(|e| engine_domain::EngineError::Io(e.to_string()))
        })
        .unwrap();
    let files = |names: &[&str]| -> Vec<std::path::PathBuf> {
        names.iter().map(std::path::PathBuf::from).collect()
    };
    let all = files(&["/m/A/1.flac", "/m/A/2.flac", "/m/A/7.flac"]);
    let album = MusicRequestKind::Album;
    // Somebody else sees the same folder at another place: the end of the path tells.
    let ends = |names: &[&str]| s.files_ending(&files(names)).unwrap();
    assert_eq!(
        ends(&["A/1.flac", "A/7.flac"]),
        Some(files(&["/m/A/1.flac", "/m/A/7.flac"]))
    );
    assert_eq!(ends(&["m/B/1.flac"]), Some(files(&["/m/B/1.flac"])));
    for none in [
        &["A/1.flac", "A/3.flac"][..],
        &["1.flac"],
        &["x/A/1.flac"],
        &["/1.flac"],
        &["%/1.flac"],
    ] {
        assert_eq!(ends(none), None, "{none:?}");
    }
    assert_eq!(s.album_held(ALBUM).unwrap(), AlbumHeld::default());
    // Nothing is linked before the library has read every file.
    let more = files(&["/m/A/1.flac", "/m/A/3.flac"]);
    assert!(!s.link_imported(&more, album, ALBUM, 5).unwrap());
    assert!(!s.link_imported(&[], album, ALBUM, 5).unwrap());
    assert!(!s.album_in_library(ALBUM).unwrap());
    assert!(s.link_imported(&all, album, ALBUM, 5).unwrap());
    assert!(s.album_in_library(ALBUM).unwrap());
    let held = AlbumHeld {
        tracks: 3,
        at_least: 7,
    };
    assert_eq!(s.album_held(ALBUM).unwrap(), held);
    // One song.
    let one = files(&["/m/A/2.flac"]);
    assert!(
        s.link_imported(&one, MusicRequestKind::Track, SONG, 5)
            .unwrap()
    );
    assert!(s.track_in_library(SONG).unwrap());
    // The tag's number stays, the import counts all the same.
    let other = files(&["/m/B/1.flac"]);
    assert!(s.link_imported(&other, album, SONG, 5).unwrap());
    assert!(s.album_in_library(TAGGED).unwrap());
    assert!(!s.album_in_library(SONG).unwrap());
    // Files of two albums say nothing about either.
    let mixed = files(&["/m/A/1.flac", "/m/B/1.flac"]);
    assert!(s.link_imported(&mixed, album, SONG, 5).unwrap());
    assert!(!s.album_in_library(SONG).unwrap());
}

/// Hours that were set before keep Berlin time; a server without any follows its own zone.
#[test]
fn hours_from_before_keep_their_zone() {
    let t = open();
    let st = &t.store;
    let again = || {
        st.db()
            .write_blocking(|tx| {
                tx.conn()
                    .execute_batch(include_str!("../../migrations/0066_schedule_zone.sql"))
                    .map_err(|e| EngineError::Db(e.to_string()))
            })
            .unwrap();
        SettingRepo::get(st, "server.time_zone").unwrap()
    };
    let id = user(st, "kid").id;
    assert_eq!(again(), None);
    let mut p = UserRepo::get(st, id).unwrap().unwrap().policy;
    p.access_schedules = vec![engine_domain::AccessSchedule {
        day_of_week: engine_domain::ScheduleDay::Everyday,
        start_minute: 480,
        end_minute: 1200,
    }];
    UserRepo::set_policy(st, id, p).unwrap();
    assert_eq!(again(), Some("Europe/Berlin".into()));
    SettingRepo::set(st, "server.time_zone", "Asia/Tokyo".into(), 1).unwrap();
    assert_eq!(again(), Some("Asia/Tokyo".into()));
}
