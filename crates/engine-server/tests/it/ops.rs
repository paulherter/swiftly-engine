//! M8 operations: the time-travel test (the clock jumps 180 days, backups rotate, caches expire,
//! nothing breaks), verified restore, and the health lights. No test sleeps: the clock is injected.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use engine_api_swiftly::HealthBoard;
use engine_db::Store;
use engine_domain::{
    Device, DeviceRepo, Id, ImageOwner, ImageRepo, ImageRow, NewUser, Policy, SettingRepo, UserRepo,
};
use engine_server::clock::{Clock, FakeClock};
use engine_server::config::Config;
use engine_server::ops::Maintenance;
use engine_server::watchdog::Watchdog;
use engine_server::{cachelimit, dbsafe};
use swiftly_proto::v1::HealthStatus;

const START: u64 = 1_800_000_000; // 2027-01-15
const DAY: u64 = 86_400;

struct World {
    _dir: tempfile::TempDir,
    cfg: Config,
    store: Store,
    clock: Arc<FakeClock>,
    health: HealthBoard,
    wd: Watchdog,
    m: Maintenance,
}

fn world() -> World {
    world_that(false)
}

/// `purges`: the nightly care deletes what is missing for long.
fn world_that(purges: bool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        config_dir: dir.path().join("config"),
        cache_dir: dir.path().join("cache"),
        cache_max_age_days: 30,
        purge_missing: purges,
        ..Config::default()
    };
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    std::fs::create_dir_all(&cfg.cache_dir).unwrap();
    let mut notes = Vec::new();
    let store = dbsafe::open_with_restore(&cfg, &mut notes).unwrap();
    let clock = Arc::new(FakeClock::new(START));
    let health = HealthBoard::default();
    let wd = Watchdog::new(Arc::clone(&clock) as Arc<dyn Clock>);
    let m = Maintenance::new(
        store.clone(),
        cfg.clone(),
        Arc::clone(&clock) as Arc<dyn Clock>,
        health.clone(),
        wd.clone(),
    );
    World {
        _dir: dir,
        cfg,
        store,
        clock,
        health,
        wd,
        m,
    }
}

fn aged_file(p: &Path, bytes: usize, at: u64) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![1u8; bytes]).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(at))
        .unwrap();
}

fn engine_backups(cfg: &Config) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(cfg.backup_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("engine-")
        })
        .collect();
    v.sort();
    v
}

#[test]
fn time_travel_180_days_keeps_seven_daily_plus_four_weekly_verified_backups() {
    let w = world();
    let start_size = std::fs::metadata(w.cfg.db_path()).unwrap().len();
    for day in 0..180u64 {
        w.clock.advance(DAY);
        let now = w.clock.now_secs();
        // Daily life: a play position, a new cached picture, a leftover temp file.
        SettingRepo::set(
            &w.store,
            "last_play",
            serde_json::json!({ "day": day }),
            w.clock.now_ms(),
        )
        .unwrap();
        aged_file(
            &w.cfg
                .cache_dir
                .join(format!("thumbs/{}/{day}.jpg", day % 7)),
            1000,
            now,
        );
        aged_file(&w.cfg.cache_dir.join(format!("tmdb/{day}.json")), 500, now);
        let ran = w.m.run_due();
        assert!(ran.backup, "day {day}: one backup per day");
        w.wd.check();
    }
    let files = engine_backups(&w.cfg);
    assert_eq!(files.len(), 11, "7 daily + 4 weekly: {files:?}");
    for f in &files {
        assert!(
            engine_db::check_file(f, true).unwrap(),
            "{} is verified",
            f.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
    assert!(
        !std::fs::read_dir(w.cfg.backup_dir())
            .unwrap()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "partial")),
        "no half-written backup is left"
    );
    // Caches: nothing older than 30 days survives, the newest files are there.
    let now = w.clock.now_secs();
    let mut left = 0;
    for rule in Maintenance::cache_rules(&w.cfg) {
        let rep = cachelimit::sweep(&rule, now);
        assert_eq!(rep.removed, 0, "already trimmed: {}", rule.dir.display());
        left += rep.kept_bytes;
    }
    assert!(left > 0 && left <= 2 * 31 * 1000, "{left}");
    assert!(w.cfg.cache_dir.join("tmdb/179.json").exists());
    assert!(!w.cfg.cache_dir.join("tmdb/100.json").exists());
    // The database did not grow beyond twice its start size; nothing is stuck.
    let size = std::fs::metadata(w.cfg.db_path()).unwrap().len();
    assert!(
        size <= 2 * start_size.max(1 << 20),
        "{size} vs {start_size}"
    );
    assert!(w.wd.stuck_now().is_empty());
    let lights = w.health.lights();
    for id in [
        "backup",
        "database",
        "disk",
        "watchdog",
        "cache",
        "connections",
    ] {
        let l = lights
            .iter()
            .find(|l| l.id == id)
            .unwrap_or_else(|| panic!("light {id}"));
        assert_eq!(l.status, HealthStatus::Ok, "{}: {}", l.id, l.line);
    }
}

/// A poster is fetched once and then shown for years: neither its age nor a large library may take
/// it out of the cache while the database points at it.
#[test]
fn the_cache_limits_never_take_a_picture_the_library_shows() {
    let w = world();
    let old = START - 400 * DAY;
    let shown = |folder: &str, n: u8| {
        let path = w.cfg.cache_dir.join(folder).join("shown.jpg");
        aged_file(&path, 1000, old);
        aged_file(&path.with_file_name("unused.jpg"), 1000, old);
        ImageRepo::set(
            &w.store,
            ImageRow {
                id: Id::from_bytes([n; 16]),
                owner: ImageOwner::Person,
                owner_id: Id::from_bytes([n; 16]),
                kind: "primary".into(),
                idx: 0,
                source: "tmdb".into(),
                path: path.to_string_lossy().into_owned(),
                width: None,
                height: None,
                blurhash: None,
                dominant_rgb: None,
                tag: "t".into(),
                fetched_at: 0,
            },
        )
        .unwrap();
        path
    };
    let files = [shown("tmdb/ab", 1), shown("thumbs/covers", 2)];
    assert!(w.m.run_due().cache);
    for f in &files {
        assert!(f.is_file(), "{} was removed", f.display());
        assert!(!f.with_file_name("unused.jpg").exists());
    }
    // Shown pictures above the size limit do not push out a file that was written just now.
    let rule = cachelimit::Rule {
        dir: w.cfg.cache_dir.join("tmdb"),
        max_bytes: 600,
        max_age_secs: DAY,
        unit: cachelimit::Unit::File,
    };
    let fresh = w.cfg.cache_dir.join("tmdb/ab/fresh.jpg");
    aged_file(&fresh, 500, START);
    let rep = cachelimit::sweep_unused(&rule, START, &files.iter().cloned().collect());
    assert_eq!((rep.removed, rep.kept_bytes), (0, 1500));
    assert!(fresh.is_file());
}

#[test]
fn a_damaged_database_is_restored_from_the_newest_good_backup_with_its_data() {
    let w = world();
    SettingRepo::set(&w.store, "marker", serde_json::json!("before"), 1).unwrap();
    w.m.run_due();
    w.clock.advance(DAY);
    SettingRepo::set(&w.store, "marker", serde_json::json!("newer"), 2).unwrap();
    w.m.run_due();
    assert_eq!(engine_backups(&w.cfg).len(), 2);
    w.store.db().close();
    // The newest backup rots too: the restore must skip it and use the older, good one.
    let files = engine_backups(&w.cfg);
    std::fs::write(
        files.last().unwrap(),
        b"rotten bytes, not a database at all",
    )
    .unwrap();
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", w.cfg.db_path().display()));
    }
    std::fs::write(w.cfg.db_path(), vec![0xABu8; 8192]).unwrap();
    let mut notes = Vec::new();
    let store = dbsafe::open_with_restore(&w.cfg, &mut notes).unwrap();
    assert!(
        notes.iter().any(|p| p.id == "database_restored"),
        "{notes:?}"
    );
    assert_eq!(
        SettingRepo::get(&store, "marker").unwrap(),
        Some(serde_json::json!("before"))
    );
    let broken: Vec<_> = std::fs::read_dir(&w.cfg.config_dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("engine.db.broken-")
        })
        .collect();
    assert_eq!(broken.len(), 1, "the damaged file is kept aside");
    assert!(
        !w.cfg.config_dir.join("engine.db.restoring").exists(),
        "no restore leftovers"
    );
}

#[test]
fn a_failed_backup_is_retried_later_and_shown_and_the_old_ones_stay() {
    let w = world();
    w.m.run_due();
    assert_eq!(engine_backups(&w.cfg).len(), 1);
    w.clock.advance(DAY);
    // The backup folder can not be written: the run fails clearly, nothing is deleted.
    let dir = w.cfg.backup_dir();
    std::fs::rename(&dir, dir.with_extension("away")).unwrap();
    std::fs::write(&dir, b"a file where the folder should be").unwrap();
    let ran = w.m.run_due();
    assert!(ran.backup);
    let light = w
        .health
        .lights()
        .into_iter()
        .find(|l| l.id == "backup")
        .unwrap();
    assert_eq!(light.status, HealthStatus::Degraded, "{}", light.line);
    assert!(light.line.contains("failed"), "{}", light.line);
    assert!(w.health.problems().iter().any(|p| p.id == "backup_stale"));
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(dir.with_extension("away"), &dir).unwrap();
    assert_eq!(
        engine_backups(&w.cfg).len(),
        1,
        "the old backup is untouched"
    );
    // Not again within 10 minutes, then it works and the warning is gone.
    assert!(!w.m.run_due().backup);
    w.clock.advance(700);
    assert!(w.m.run_due().backup);
    assert!(!w.health.problems().iter().any(|p| p.id == "backup_stale"));
}

fn broken_files(cfg: &Config) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(&cfg.config_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("engine.db.broken-"))
        .collect();
    v.sort();
    v
}

#[test]
fn a_database_from_a_newer_version_is_left_in_place_and_the_start_aborts() {
    let w = world();
    let path = w.cfg.db_path();
    w.m.run_due(); // one backup exists, which must NOT be started instead
    drop(w.m);
    drop(w.wd);
    w.store.db().close();
    drop(w.store);
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.pragma_update(None, "user_version", 9999).unwrap();
    }
    let mut notes = Vec::new();
    let err = dbsafe::open_with_restore(&w.cfg, &mut notes)
        .err()
        .expect("must abort");
    assert!(err.contains("left untouched"), "{err}");
    assert!(err.contains("9999"), "{err}");
    assert!(path.exists(), "the database stays in place");
    assert!(broken_files(&w.cfg).is_empty(), "nothing moved aside");
    assert!(notes.is_empty(), "{notes:?}");
    let c = rusqlite::Connection::open(&path).unwrap();
    let v: i64 = c
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        v, 9999,
        "the file is the same database, not a restored backup"
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_database_is_not_treated_as_damaged() {
    use std::os::unix::fs::PermissionsExt;
    let w = world();
    let path = w.cfg.db_path();
    drop(w.m);
    drop(w.wd);
    w.store.db().close();
    drop(w.store);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // root ignores file modes; then the open works and there is nothing to assert.
    let readable = std::fs::File::open(&path).is_ok();
    let mut notes = Vec::new();
    let r = dbsafe::open_with_restore(&w.cfg, &mut notes);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    if !readable {
        assert!(r.is_err());
        assert!(path.exists());
        assert!(broken_files(&w.cfg).is_empty());
    }
}

#[test]
fn only_the_two_newest_broken_files_are_kept_and_they_are_private() {
    let w = world();
    drop(w.m);
    drop(w.wd);
    w.store.db().close();
    drop(w.store);
    for stamp in ["20200101-000000", "20200102-000000", "20200103-000000"] {
        let f = w.cfg.config_dir.join(format!("engine.db.broken-{stamp}"));
        std::fs::write(&f, b"old").unwrap();
        std::fs::write(format!("{}-wal", f.display()), b"w").unwrap();
    }
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", w.cfg.db_path().display()));
    }
    std::fs::write(w.cfg.db_path(), vec![0xABu8; 8192]).unwrap();
    let mut notes = Vec::new();
    let _ = dbsafe::open_with_restore(&w.cfg, &mut notes).unwrap();
    let left = broken_files(&w.cfg);
    let main: Vec<_> = left.iter().filter(|n| !n.ends_with("-wal")).collect();
    assert_eq!(main.len(), 2, "{left:?}");
    // The new one (this clock) stays, plus the newest old one; the two older ones are gone.
    assert!(!left.iter().any(|n| n.contains("20200101")), "{left:?}");
    assert!(!left.iter().any(|n| n.contains("20200102")), "{left:?}");
    assert!(left.iter().any(|n| n.contains("20200103")), "{left:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for n in main.iter().filter(|n| !n.contains("20200")) {
            let m = std::fs::metadata(w.cfg.config_dir.join(n)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o600, "{n}");
        }
    }
}

/// The daily care run removes the device rows whose token is idle past 90 days (the lookup
/// refused them already; nothing else deleted them) and keeps the ones in use.
#[test]
fn daily_care_removes_devices_idle_past_ninety_days() {
    let w = world();
    let u = UserRepo::create(
        &w.store,
        NewUser {
            name: "alice".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let now_ms = w.clock.now_ms();
    let day_ms = i64::try_from(DAY).unwrap() * 1000;
    let dev = |device_id: &str, seen: i64| Device {
        id: engine_db::ids::new_id(),
        user_id: u.id,
        device_id: device_id.into(),
        name: device_id.into(),
        app: "Swiftly".into(),
        app_version: "1".into(),
        token_hash: format!("h-{device_id}"),
        created_at: seen,
        last_seen_at: seen,
        last_ip: None,
        pin_login: false,
    };
    let idle = engine_db::repo::device::TOKEN_IDLE_MS;
    DeviceRepo::replace_on_login(&w.store, dev("forgotten-tablet", now_ms - idle - 1)).unwrap();
    DeviceRepo::replace_on_login(&w.store, dev("phone", now_ms - day_ms)).unwrap();
    assert_eq!(DeviceRepo::list_seen_since(&w.store, 0).unwrap().len(), 2);
    w.clock.advance(DAY);
    let ran = w.m.run_due();
    assert!(ran.optimize, "the daily care ran");
    let left: Vec<String> = DeviceRepo::list_seen_since(&w.store, 0)
        .unwrap()
        .into_iter()
        .map(|d| d.device_id)
        .collect();
    assert_eq!(left, vec!["phone".to_owned()]);
}

/// One library with one movie that went missing `days` ago; `root_ready` makes the root a
/// non-empty folder (a mounted share) or leaves it absent (a share that is not mounted).
/// The nightly deleting is switched on and the library was read since the start: only what a test
/// is about keeps the movie.
fn world_with_missing_movie(days: u64, root_ready: bool) -> (World, engine_domain::Id) {
    let w = world_that(true);
    let id = missing_movie(&w, days, root_ready);
    whole_scan(&w, Some(w.clock.now_ms()));
    (w, id)
}

/// The state a finished scan leaves behind in every library.
fn whole_scan(w: &World, whole_at: Option<i64>) {
    use engine_domain::{LibraryRepo, ScanState, ScanStats};
    for l in LibraryRepo::list(&w.store).unwrap() {
        let stats = ScanStats {
            whole_at,
            ..ScanStats::default()
        };
        LibraryRepo::set_state(&w.store, l.id, &ScanState::Done { stats }).unwrap();
    }
}

fn missing_movie(w: &World, days: u64, root_ready: bool) -> engine_domain::Id {
    use engine_domain::{
        Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary,
    };
    let root = w._dir.path().join("media");
    if root_ready {
        std::fs::create_dir_all(root.join("Heat")).unwrap();
    }
    let lib = LibraryRepo::create(
        &w.store,
        NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            roots: vec![root],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &w.store,
        vec![ItemUpsert {
            library: lib.id,
            kind: ItemKind::Movie,
            parent: None,
            existing: None,
            logical_key: "movie:Heat".into(),
            content_key: "name:movie:Heat".into(),
            title: "Heat".into(),
            original_title: None,
            sort_title: "heat".into(),
            year: None,
            premiere_at: None,
            numbers: None,
            confidence: Confidence::Strict,
            provider_ids: vec![],
            files: vec![],
        }],
    )
    .unwrap();
    let missing_at = w.clock.now_ms() - i64::try_from(days * DAY).unwrap() * 1000;
    ItemRepo::mark_missing(&w.store, &ids, missing_at).unwrap();
    ids[0]
}

fn item_exists(w: &World, id: engine_domain::Id) -> bool {
    engine_domain::ItemRepo::by_id(&w.store, id)
        .unwrap()
        .is_some()
}

#[test]
fn nightly_care_purges_entries_missing_for_more_than_30_days() {
    let (w, id) = world_with_missing_movie(31, true);
    assert!(item_exists(&w, id));
    w.m.run_due();
    assert!(!item_exists(&w, id));
}

#[test]
fn nightly_care_keeps_entries_missing_for_29_days() {
    let (w, id) = world_with_missing_movie(29, true);
    w.m.run_due();
    assert!(item_exists(&w, id));
}

#[test]
fn nightly_care_keeps_everything_while_the_library_folder_is_unreachable() {
    let (w, id) = world_with_missing_movie(400, false);
    w.m.run_due();
    assert!(item_exists(&w, id));
}

/// An unmounted share whose mount point holds only what a file manager or a NAS left there.
#[test]
fn nightly_care_keeps_everything_while_the_library_folder_holds_only_hidden_files() {
    let (w, id) = world_with_missing_movie(400, true);
    let root = w._dir.path().join("media");
    std::fs::remove_dir(root.join("Heat")).unwrap();
    std::fs::write(root.join(".DS_Store"), b"1").unwrap();
    std::fs::create_dir(root.join("@eaDir")).unwrap();
    w.m.run_due();
    assert!(item_exists(&w, id));
}

/// A disk below the media folder or a stray file in its mount point can not be told from titles
/// that somebody deleted. So nothing goes for good unless the administrator wants it.
#[test]
fn nightly_care_deletes_no_titles_unless_it_is_switched_on() {
    let w = world();
    let id = missing_movie(&w, 400, true);
    whole_scan(&w, Some(w.clock.now_ms()));
    w.m.run_due();
    assert!(item_exists(&w, id));
}

#[test]
fn nightly_care_deletes_titles_only_after_a_whole_scan_since_the_start() {
    let w = world_that(true);
    let id = missing_movie(&w, 400, true);
    w.m.run_due();
    assert!(item_exists(&w, id), "not read yet");
    for whole_at in [None, Some(w.clock.now_ms() - 1)] {
        whole_scan(&w, whole_at);
        w.clock.advance(DAY);
        w.m.run_due();
        assert!(item_exists(&w, id), "{whole_at:?}");
    }
    whole_scan(&w, Some(w.clock.now_ms()));
    w.clock.advance(DAY);
    w.m.run_due();
    assert!(!item_exists(&w, id));
}

fn has_problem(w: &World, id: &str) -> bool {
    w.health.problems().iter().any(|p| p.id == id)
}

fn media_light(w: &World) -> Option<(HealthStatus, Option<String>)> {
    let l = w.health.lights().into_iter().find(|l| l.id == "media")?;
    Some((l.status, l.code))
}

/// One library with this many movies; returns their ids.
fn movies(w: &World, n: usize, existing: &[Id]) -> Vec<Id> {
    use engine_domain::{
        Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary,
    };
    let lib = match LibraryRepo::list(&w.store).unwrap().first() {
        Some(l) => l.id,
        None => {
            let new = NewLibrary {
                name: "Movies".into(),
                kind: LibraryKind::Movies,
                roots: vec![w._dir.path().join("a"), w._dir.path().join("b")],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            };
            LibraryRepo::create(&w.store, new).unwrap().id
        }
    };
    let up = |i: usize| ItemUpsert {
        library: lib,
        kind: ItemKind::Movie,
        parent: None,
        existing: existing.get(i).copied(),
        logical_key: format!("movie:{i}"),
        content_key: format!("name:movie:{i}"),
        title: format!("M{i}"),
        original_title: None,
        sort_title: format!("m{i}"),
        year: None,
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    ItemRepo::upsert_batch(&w.store, (0..n).map(up).collect()).unwrap()
}

#[test]
fn many_titles_gone_at_once_are_a_warning_until_they_are_back() {
    let w = world();
    let ids = movies(&w, 60, &[]);
    w.m.run_due();
    assert!(!has_problem(&w, "media_vanished"));
    engine_domain::ItemRepo::mark_missing(&w.store, &ids[..20], w.clock.now_ms()).unwrap();
    w.m.run_due();
    assert!(has_problem(&w, "media_vanished"));
    assert_eq!(
        media_light(&w),
        Some((HealthStatus::Degraded, Some("media_vanished".into())))
    );
    let light = w.health.lights().into_iter().find(|l| l.id == "media");
    let lib = engine_domain::LibraryRepo::list(&w.store).unwrap()[0].id;
    assert_eq!(
        light.unwrap().args.get("library"),
        Some(&lib.to_string()),
        "the warning names its library"
    );
    let p = w.health.problems();
    let p = p.iter().find(|p| p.id == "media_vanished").unwrap();
    assert!(
        format!("{} {}", p.message, p.fix)
            .contains("Viele Titel sind verschwunden. Ist das Laufwerk verbunden?")
    );
    movies(&w, 60, &ids);
    w.m.run_due();
    assert!(!has_problem(&w, "media_vanished"));
    assert_eq!(media_light(&w).unwrap().0, HealthStatus::Ok);
}

/// The way for somebody who deleted a lot on purpose.
#[test]
fn the_warning_goes_when_an_administrator_removes_the_missing_titles() {
    use engine_domain::{ItemRepo, LibraryRepo};
    let w = world();
    let ids = movies(&w, 60, &[]);
    ItemRepo::mark_missing(&w.store, &ids[..20], w.clock.now_ms()).unwrap();
    w.m.run_due();
    assert!(has_problem(&w, "media_vanished"));
    let lib = LibraryRepo::list(&w.store).unwrap()[0].id;
    let list = ItemRepo::missing_titles(&w.store, lib, 0, 1).unwrap();
    assert_eq!(list.total, 20);
    let removed = ItemRepo::remove_missing(&w.store, lib, &list.stamp).unwrap();
    assert_eq!(removed, 20);
    w.m.run_due();
    assert!(!has_problem(&w, "media_vanished"));
    assert_eq!(media_light(&w).unwrap().0, HealthStatus::Ok);
    assert!(item_exists(&w, ids[20]), "what is there stays");
}

#[test]
fn a_media_folder_that_is_away_is_a_warning_until_it_is_back() {
    use engine_domain::{LibraryRepo, ScanState, ScanStats};
    let w = world();
    movies(&w, 1, &[]);
    let lib = LibraryRepo::list(&w.store).unwrap()[0].id;
    let warned = |s: ScanState| {
        LibraryRepo::set_state(&w.store, lib, &s).unwrap();
        w.m.run_due();
        has_problem(&w, "media_offline")
    };
    let done = |offline_roots| ScanState::Done {
        stats: ScanStats {
            offline_roots,
            ..ScanStats::default()
        },
    };
    assert!(!warned(done(0)));
    assert!(warned(done(1)), "one of two");
    assert!(warned(ScanState::Walking { dirs_seen: 1 }), "not known yet");
    assert!(warned(ScanState::Offline));
    assert_eq!(
        media_light(&w),
        Some((HealthStatus::Degraded, Some("media_offline".into())))
    );
    assert!(!warned(done(0)));
    assert_eq!(media_light(&w).unwrap().0, HealthStatus::Ok);
}

/// A database whose next migration fails with SQLite's "malformed JSON".
fn world_with_a_failing_migration() -> Config {
    let w = world();
    w.m.run_due(); // a backup exists
    let cfg = w.cfg.clone();
    SettingRepo::set(&w.store, "marker", serde_json::json!("mine"), 1).unwrap();
    w.store.db().close();
    let c = rusqlite::Connection::open(cfg.db_path()).unwrap();
    c.execute_batch(
        "INSERT INTO setting(key, value, updated_at) VALUES ('requests.rights.x', '{\"request\":true}', 1);
         CREATE TRIGGER bad AFTER UPDATE ON setting BEGIN SELECT json('{'); END;
         PRAGMA user_version = 27;",
    )
    .unwrap();
    drop(c);
    std::mem::forget(w); // keeps the folder
    cfg
}

#[test]
fn a_failing_migration_is_not_a_damaged_file() {
    let cfg = world_with_a_failing_migration();
    for first_start in [false, true] {
        let cfg = Config {
            first_start,
            ..cfg.clone()
        };
        let mut notes = Vec::new();
        let err = dbsafe::open_with_restore(&cfg, &mut notes)
            .err()
            .expect("must abort");
        assert!(err.contains("malformed JSON"), "{err}");
        assert!(broken_files(&cfg).is_empty() && notes.is_empty());
        let c = rusqlite::Connection::open(cfg.db_path()).unwrap();
        let n: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM setting WHERE key = 'marker'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}

/// On the watched first start of an update nothing is repaired or made new.
#[test]
fn a_first_start_never_repairs_or_resets_the_database() {
    let w = world();
    w.m.run_due();
    w.store.db().close();
    let cfg = Config {
        first_start: true,
        ..w.cfg.clone()
    };
    for ext in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", cfg.db_path().display()));
    }
    std::fs::write(cfg.db_path(), vec![0xABu8; 8192]).unwrap();
    let mut notes = Vec::new();
    assert!(dbsafe::open_with_restore(&cfg, &mut notes).is_err());
    assert!(
        broken_files(&cfg).is_empty() && notes.is_empty(),
        "{notes:?}"
    );
    std::fs::remove_file(cfg.db_path()).unwrap();
    assert!(dbsafe::open_with_restore(&cfg, &mut notes).is_err());
    assert!(!cfg.db_path().exists());
}

/// The launcher staged the copy from before an update: when it can not be used, this version does
/// not touch the database of the failed one, and the staged file stays for the launcher.
#[test]
fn a_rollback_that_can_not_be_applied_stops_the_start() {
    let w = world();
    w.store.db().close();
    let cfg = Config {
        rolled_back: Some("0.2.0".into()),
        ..w.cfg.clone()
    };
    let pending = cfg.config_dir.join("restore-pending.db");
    std::fs::write(&pending, b"rotten").unwrap();
    let mut notes = Vec::new();
    assert!(dbsafe::open_with_restore(&cfg, &mut notes).is_err());
    assert!(pending.exists());
}

/// The words after a rollback are about the update, also when the copy was taken over before a
/// power cut.
#[test]
fn a_rollback_is_explained_as_one() {
    let w = world();
    w.store.db().close();
    let cfg = Config {
        rolled_back: Some("0.2.0".into()),
        ..w.cfg.clone()
    };
    for staged in [true, false] {
        if staged {
            std::fs::copy(cfg.db_path(), cfg.config_dir.join("restore-pending.db")).unwrap();
        }
        let mut notes = Vec::new();
        dbsafe::open_with_restore(&cfg, &mut notes)
            .unwrap()
            .db()
            .close();
        let ids: Vec<&str> = notes.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["update_rolled_back"], "staged: {staged}");
    }
}

/// The last copy before an update is checked like every other before it takes the place of a good one.
#[test]
fn the_last_copy_never_replaces_a_good_one_with_a_bad_one() {
    let w = world();
    let r = dbsafe::backup_pre_update(&w.store, &w.cfg, START, "0.2.0").unwrap();
    w.store.db().close();
    let name = r.file.file_name().unwrap().to_str().unwrap().to_owned();
    let mut b = std::fs::read(w.cfg.db_path()).unwrap();
    for x in &mut b[4096..12_288] {
        *x = 0xAB;
    }
    std::fs::write(w.cfg.db_path(), b).unwrap();
    assert!(dbsafe::refresh_pre_update(&w.cfg, &name).is_err());
    assert!(matches!(engine_db::check_file(&r.file, true), Ok(true)));
}

/// Checking a copy leaves nothing of SQLite's next to it.
#[test]
fn a_checked_copy_leaves_no_side_files() {
    let w = world();
    let r = dbsafe::backup_pre_update(&w.store, &w.cfg, START, "0.2.0").unwrap();
    w.store.db().close();
    let name = r.file.file_name().unwrap().to_str().unwrap().to_owned();
    dbsafe::refresh_pre_update(&w.cfg, &name).unwrap();
    let list = |d: &std::path::Path| {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };
    assert_eq!(list(&w.cfg.backup_dir()), vec![name.clone()]);
    std::fs::copy(&r.file, w.cfg.config_dir.join("restore-pending.db")).unwrap();
    let cfg = Config {
        rolled_back: Some("0.2.0".into()),
        ..w.cfg.clone()
    };
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    store.db().close();
    let left = list(&cfg.config_dir);
    assert!(
        left.iter().all(|n| !n.starts_with("restore-pending")),
        "{left:?}"
    );
}

/// Does any database in the settings folder hold this marker?
fn kept_marker(cfg: &Config, marker: &str) -> bool {
    std::fs::read_dir(&cfg.config_dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("engine.db") && !n.ends_with("-wal") && !n.ends_with("-shm")
        })
        .any(|e| {
            let Ok(c) = rusqlite::Connection::open(e.path()) else {
                return false;
            };
            c.query_row(
                "SELECT COUNT(*) FROM setting WHERE key = 'marker' AND value LIKE ?1",
                [format!("%{marker}%")],
                |r| r.get::<_, i64>(0),
            )
            .is_ok_and(|n| n > 0)
        })
}

/// Starts on a staged copy like after `go-back`, and somebody uses the server for a while.
fn back_to_a_copy(w: &World, copy: &std::path::Path, version: &str, marker: &str) {
    std::fs::copy(copy, w.cfg.config_dir.join("restore-pending.db")).unwrap();
    let cfg = Config {
        rolled_back: Some(version.into()),
        ..w.cfg.clone()
    };
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    SettingRepo::set(&store, "marker", serde_json::json!(marker), 1).unwrap();
    store.db().close();
}

/// The wrong copy was chosen and the owner goes back once more, or an update fails afterwards: the
/// database with everything people did last is still there.
#[test]
fn going_back_twice_keeps_the_newest_data() {
    for second in ["", "0.9.0"] {
        let w = world();
        let r = dbsafe::backup_pre_update(&w.store, &w.cfg, START, "0.2.0").unwrap();
        SettingRepo::set(&w.store, "marker", serde_json::json!("newest"), 1).unwrap();
        w.store.db().close();
        back_to_a_copy(&w, &r.file, "", "short");
        assert!(kept_marker(&w.cfg, "newest"));
        back_to_a_copy(&w, &r.file, second, "again");
        assert!(kept_marker(&w.cfg, "newest"), "second: {second:?}");
    }
}

/// A chosen way back is no failure, and the database of an update that never came up pushes
/// nothing out that people may want back.
#[test]
fn a_chosen_way_back_is_told_as_one() {
    let w = world();
    let r = dbsafe::backup_pre_update(&w.store, &w.cfg, START, "0.2.0").unwrap();
    w.store.db().close();
    let start = |gone_back, database_unused| {
        std::fs::copy(&r.file, w.cfg.config_dir.join("restore-pending.db")).unwrap();
        let cfg = Config {
            rolled_back: Some("0.2.0".into()),
            gone_back,
            database_unused,
            ..w.cfg.clone()
        };
        let mut notes = Vec::new();
        let store = dbsafe::open_with_restore(&cfg, &mut notes).unwrap();
        store.db().close();
        notes.iter().map(|p| p.id.clone()).collect::<Vec<_>>()
    };
    let there = |n: &str| w.cfg.config_dir.join(n).exists();
    assert_eq!(start(false, true), vec!["update_rolled_back"]);
    assert!(there("engine.db.failed-update") && !there("engine.db.before-restore"));
    assert_eq!(start(true, false), vec!["update_undone"]);
    assert!(there("engine.db.before-restore"));
}

/// The ways an older database comes back.
const WAYS: [&str; 5] = ["chosen", "update", "gone back", "damaged", "by hand"];

/// Closes the server's database and starts again on the copy `old` of it.
fn starts_on_an_older_copy(way: &str, w: &World, old: &Path) -> Store {
    w.store.db().close();
    let db = w.cfg.db_path();
    let mut cfg = w.cfg.clone();
    match way {
        "damaged" => std::fs::write(&db, vec![0xABu8; 8192]).unwrap(),
        // A snapshot of the folder, or a copy put there while the server was off.
        "by hand" => {
            std::fs::copy(old, &db).unwrap();
        }
        _ => {
            std::fs::copy(old, w.cfg.config_dir.join("restore-pending.db")).unwrap();
            cfg.rolled_back = (way != "chosen").then(|| "0.2.0".into());
            cfg.gone_back = way == "gone back";
        }
    }
    dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap()
}

fn ann(s: &Store) -> engine_domain::Id {
    let user = NewUser {
        name: "ann".into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    UserRepo::create(s, user).unwrap().id
}

/// Whatever way an older database comes back, a phone that is further along gets the next notice, once.
#[test]
fn notices_after_an_older_database_came_back_reach_a_phone_that_is_ahead() {
    use engine_domain::notice::{NewNotice, NoticeRepo};
    for way in WAYS {
        let w = world();
        let ann = ann(&w.store);
        let put = |s: &Store, at: u64| {
            let n = NewNotice {
                user_id: ann,
                event: engine_domain::NotifyEvent::NewEpisode,
                item_id: None,
                request_id: None,
                issue_id: None,
                args: serde_json::json!({}),
                created_at: i64::try_from(at * 1000).unwrap(),
            };
            NoticeRepo::insert(s, &n).unwrap().unwrap().id
        };
        put(&w.store, START);
        let old = dbsafe::backup_once(&w.store, &w.cfg, START).unwrap().file;
        // Five more, and the phone has them all.
        let ahead = (1..=5).map(|n| put(&w.store, START + n)).max().unwrap();
        let store = starts_on_an_older_copy(way, &w, &old);
        let ids = |after| -> Vec<i64> {
            let rows = NoticeRepo::list_after(&store, ann, after, 99).unwrap();
            rows.iter().map(|n| n.id).collect()
        };
        assert_eq!(ids(0).len(), 1, "{way}: the older database is back");
        let new = [put(&store, START + 60), put(&store, START + 60)];
        assert_eq!(ids(ahead), new, "{way}");
        store.db().close();
    }
}

/// Whatever way an older database comes back, an app that is further along loads everything again, also
/// when it only asks after the server has passed its place. One that was not ahead goes on.
#[test]
fn an_app_that_is_ahead_of_an_older_database_loads_everything_again() {
    use engine_domain::{EngineError, LibraryKind, LibraryRepo, NewLibrary, SyncRepo};
    let grow = |s: &Store, name: &str| {
        let new = NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: vec![format!("/m/{name}").into()],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        };
        LibraryRepo::create(s, new).unwrap();
    };
    for way in WAYS {
        let w = world();
        let ann = ann(&w.store);
        grow(&w.store, "first");
        let behind = SyncRepo::position(&w.store, ann).unwrap();
        let old = dbsafe::backup_once(&w.store, &w.cfg, START).unwrap().file;
        grow(&w.store, "second");
        let ahead = SyncRepo::position(&w.store, ann).unwrap();
        assert!(ahead.seq > behind.seq);
        let store = starts_on_an_older_copy(way, &w, &old);
        let ask = |pos| SyncRepo::changes(&store, ann, Some(pos), 99).map(|b| b.changes.len());
        assert_eq!(ask(ahead), Err(EngineError::CursorExpired), "{way}");
        assert_eq!(ask(behind), Ok(0), "{way}");
        for n in 0..5 {
            grow(&store, &format!("other {n}"));
        }
        assert!(SyncRepo::position(&store, ann).unwrap().seq > ahead.seq);
        assert_eq!(ask(ahead), Err(EngineError::CursorExpired), "{way}");
        assert_eq!(ask(behind), Ok(5), "{way}");
        store.db().close();
    }
}

/// A NAS without a clock battery runs years ahead for its first minutes, then the time server sets
/// it right. The backup and the other rounds of those minutes lie in the future.
#[test]
fn a_clock_that_ran_ahead_does_not_end_the_backups() {
    let w = world();
    w.clock.set(START + 3650 * DAY);
    assert!(w.m.run_due().backup);
    w.clock.set(START);
    let ran = w.m.run_due();
    assert!(ran.backup, "the first backup under the right clock");
    assert!(ran.optimize && ran.check && ran.cache, "{ran:?}");
    assert!(!w.m.run_due().backup, "only one");
    assert!(w.m.next_backup_secs() <= START + DAY);
    for day in 1..=10u64 {
        w.clock.set(START + day * DAY);
        assert!(w.m.run_due().backup, "day {day}");
    }
    let there = |day: u64| {
        let name = format!("engine-{}.db", dbsafe::stamp(START + day * DAY));
        w.cfg.backup_dir().join(name).exists()
    };
    assert!(
        (4..=10).all(there),
        "seven days: {:?}",
        engine_backups(&w.cfg)
    );
}

/// A full disk or a folder without rights at the start: the server says so, and starts by itself once that has passed.
#[test]
fn a_server_that_can_not_write_starts_by_itself_once_it_can() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("config");
    std::fs::create_dir(&dir).unwrap();
    let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o500);
    let cfg = engine_server::Config {
        config_dir: dir.clone(),
        cache_dir: tmp.path().join("cache"),
        media_dir: tmp.path().to_owned(),
        min_free_mb: 0,
        discovery: false,
        ..engine_server::Config::default()
    };
    let seen = std::sync::Mutex::new(Vec::new());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _in = rt.enter();
    let again = Some(std::time::Duration::from_millis(50));
    let app = engine_server::boot_until_it_works(&cfg, again, |app| {
        seen.lock().unwrap().push(app.works());
        mode(0o700);
    });
    assert!(app.works());
    assert_eq!(*seen.lock().unwrap(), [false, true]);
    app.close();
    // Without the wait, as in an update, it gives up at once.
    mode(0o500);
    let app = engine_server::boot_until_it_works(&cfg, None, |_| ());
    mode(0o700);
    assert!(!app.works() && app.trouble_passes());
}
