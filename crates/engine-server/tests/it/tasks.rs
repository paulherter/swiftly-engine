//! The job board and the backup page's server side: run-now starts the real job once, a second
//! start while it runs does nothing, restore checks the file and keeps a copy of the live database.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use engine_api_jellyfin::tasks::{CancelOutcome, RunOutcome, TaskHost, TaskTrigger};
use engine_api_swiftly::{BackupError, BackupHost, HealthBoard};
use engine_db::Store;
use engine_domain::SettingRepo;
use engine_server::backups::Backups;
use engine_server::clock::{Clock, FakeClock};
use engine_server::config::Config;
use engine_server::dbsafe;
use engine_server::ops::Maintenance;
use engine_server::tasks::{Def, RunGuard, Runner, TaskBoard};
use engine_server::watchdog::Watchdog;

const START: u64 = 1_800_000_000;

struct W {
    _dir: tempfile::TempDir,
    cfg: Config,
    store: Store,
    clock: Arc<FakeClock>,
    board: TaskBoard,
    m: Arc<Maintenance>,
}

fn world() -> W {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        config_dir: dir.path().join("config"),
        cache_dir: dir.path().join("cache"),
        ..Config::default()
    };
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    std::fs::create_dir_all(&cfg.cache_dir).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    let clock = Arc::new(FakeClock::new(START));
    let c: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
    let board = TaskBoard::new(Arc::clone(&c), Some(store.clone()));
    let m = Arc::new(
        Maintenance::new(
            store.clone(),
            cfg.clone(),
            Arc::clone(&c),
            HealthBoard::default(),
            Watchdog::new(c),
        )
        .with_tasks(board.clone()),
    );
    W {
        _dir: dir,
        cfg,
        store,
        clock,
        board,
        m,
    }
}

fn def(key: &'static str) -> Def {
    Def::new(key, "Test", "Test", "Test", TaskTrigger::OnChange, "Test")
}

#[test]
fn run_now_starts_once_and_a_second_start_while_running_does_nothing() {
    let w = world();
    let starts = Arc::new(AtomicUsize::new(0));
    let held: Arc<Mutex<Option<RunGuard>>> = Arc::default();
    let (s, h) = (Arc::clone(&starts), Arc::clone(&held));
    w.board
        .register(def("job").runner(Runner::Job(Arc::new(move |g| {
            s.fetch_add(1, Ordering::SeqCst);
            *h.lock().unwrap() = Some(g);
        }))));
    assert_eq!(w.board.run("job"), RunOutcome::Started);
    assert_eq!(w.board.run("job"), RunOutcome::AlreadyRunning);
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(w.board.tasks()[0].state.as_str(), "running");
    w.clock.advance(5);
    held.lock().unwrap().take().unwrap().finish(Ok(()));
    let t = &w.board.tasks()[0];
    assert_eq!(t.state.as_str(), "idle");
    let last = t.last.as_ref().unwrap();
    assert!(last.ok);
    assert_eq!(last.duration_ms, 5000);
    assert_eq!(w.board.run("job"), RunOutcome::Started);
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert_eq!(w.board.run("nope"), RunOutcome::Unknown);
}

#[test]
fn the_real_backup_job_runs_once_and_a_hand_started_run_blocks_the_timer() {
    let w = world();
    w.board.register(def("backup"));
    // A run that is going: the timer's backup waits, nothing is written.
    let g = w.board.begin("backup").unwrap();
    assert!(!w.m.run_due().backup);
    assert!(dbsafe::list_backups(&w.cfg).is_empty());
    g.finish(Ok(()));
    // Now the real job, by hand.
    w.clock.advance(60);
    let g = w.board.begin("backup").unwrap();
    w.m.run_now("backup", g);
    let list = dbsafe::list_backups(&w.cfg);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].reason, "auto");
    let last = w.board.tasks()[0].last.clone().unwrap();
    assert!(last.ok, "{last:?}");
    // The record survives a restart.
    let again = TaskBoard::new(Arc::new(FakeClock::new(START)), Some(w.store.clone()));
    again.register(def("backup"));
    assert!(again.tasks()[0].last.as_ref().unwrap().ok);
}

#[test]
fn errors_are_german_and_cancel_reaches_the_work() {
    let w = world();
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let s = Arc::clone(&stopped);
    w.board
        .register(def("a").cancel(move || s.store(true, Ordering::SeqCst)));
    w.board.register(def("b"));
    let g = w.board.begin("b").unwrap();
    g.finish(Err("No space left on device".into()));
    let t = w.board.tasks();
    let last = t[1].last.as_ref().unwrap();
    assert!(!last.ok);
    assert!(last.error_text.as_deref().unwrap().contains("Platz"));
    assert_eq!(w.board.cancel("b"), CancelOutcome::Unsupported);
    assert_eq!(w.board.cancel("a"), CancelOutcome::NotRunning);
    let g = w.board.begin("a").unwrap();
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    g.link_cancel(Arc::clone(&flag));
    assert_eq!(w.board.cancel("a"), CancelOutcome::Cancelled);
    assert!(stopped.load(Ordering::SeqCst) && flag.load(Ordering::SeqCst));
    g.finish(Ok(()));
    let last = w.board.tasks()[0].last.clone().unwrap();
    assert!(!last.ok);
    assert!(last.error_text.unwrap().contains("abgebrochen"));
}

fn host(w: &W) -> (Backups, std::sync::mpsc::Receiver<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    w.board.register(def("backup"));
    (
        Backups {
            store: w.store.clone(),
            cfg: w.cfg.clone(),
            clock: Arc::clone(&w.clock) as Arc<dyn Clock>,
            tasks: w.board.clone(),
            maintenance: Arc::clone(&w.m),
            restart: Arc::new(move || {
                let _ = tx.lock().unwrap().send(());
            }),
        },
        rx,
    )
}

#[test]
fn restore_validates_keeps_a_copy_and_swaps_at_start() {
    let w = world();
    let (b, restarted) = host(&w);
    SettingRepo::set(&w.store, "marker", serde_json::json!(1), 1).unwrap();
    let first = b.create().unwrap();
    assert_eq!(first.reason, "manual");
    // A second one while a hand run is going is refused.
    let g = w.board.begin("backup").unwrap();
    assert_eq!(b.create().unwrap_err(), BackupError::Busy);
    g.finish(Ok(()));
    SettingRepo::set(&w.store, "marker", serde_json::json!(2), 2).unwrap();
    w.clock.advance(100);

    // A junk file in the folder is refused; nothing is staged or copied.
    std::fs::write(
        w.cfg.backup_dir().join("engine-20260101-000000.db"),
        b"junk, not a database at all",
    )
    .unwrap();
    let err = b.restore("engine-20260101-000000").unwrap_err();
    assert!(matches!(err, BackupError::Invalid(_)), "{err:?}");
    assert_eq!(b.restore("../engine").unwrap_err(), BackupError::NotFound);
    assert!(!w.cfg.config_dir.join("restore-pending.db").exists());
    assert!(b.list().iter().all(|x| x.reason != "restore"));

    let info = b.restore(&first.id).unwrap();
    assert_eq!(info.safety_copy.reason, "restore");
    restarted
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    // The live database is untouched until the restart.
    assert_eq!(SettingRepo::get(&w.store, "marker").unwrap().unwrap(), 2);
    w.store.db().close();
    let store = dbsafe::open_with_restore(&w.cfg, &mut Vec::new()).unwrap();
    assert_eq!(SettingRepo::get(&store, "marker").unwrap().unwrap(), 1);
    // The copy made first still holds what was live.
    let copy = dbsafe::backup_path(&w.cfg, &info.safety_copy.id).unwrap();
    let old = Store::open(&copy, engine_db::DbOptions::default()).unwrap();
    assert_eq!(SettingRepo::get(&old, "marker").unwrap().unwrap(), 2);
    assert!(w.cfg.config_dir.join("engine.db.before-restore").exists());
}

#[test]
fn counted_stats_stay_on_the_row_until_the_next_count() {
    use engine_api_jellyfin::tasks::TaskStats;
    let w = world();
    w.board.register(def("trickplay"));
    w.board.register(def("other"));
    let row = |k: &str| w.board.tasks().into_iter().find(|t| t.key == k).unwrap();
    assert!(row("trickplay").stats.is_none());
    w.board.set_stats(
        "trickplay",
        TaskStats {
            done: 3,
            todo: 4,
            failed: 0,
            failures: vec![],
            counted_ms: 5,
        },
    );
    assert_eq!(row("trickplay").stats.unwrap().todo, 4);
    assert!(row("other").stats.is_none());
}

#[test]
fn trickplay_reasons_are_german() {
    use engine_server::tasks::trickplay_reason_text;
    assert_eq!(
        trickplay_reason_text("no video size"),
        "Die Datei hat kein lesbares Videobild."
    );
    assert_eq!(
        trickplay_reason_text("no room in the cache"),
        "Im Zwischenspeicher ist kein Platz."
    );
    assert!(trickplay_reason_text("").contains("Protokoll"));
}

struct NoScan;

impl engine_server::scanner::LibraryScanner for NoScan {
    fn scan_all(&self) {}
    fn scan_library(&self, _: engine_domain::Id) {}
    fn watch(&self) -> Box<dyn std::any::Any + Send> {
        Box::new(())
    }
}

/// The board as the server fills it, at noon (the night window is closed).
fn real_board(w: &W) -> Arc<engine_server::gate::Gate> {
    let gate = engine_server::gate::Gate::new(
        engine_server::gate::Window::DEFAULT,
        Arc::clone(&w.clock) as Arc<dyn Clock>,
        Box::new(|secs| i32::try_from(12 * 3600 - secs.rem_euclid(86_400)).unwrap()),
        Arc::default(),
    );
    engine_server::taskdefs::register(engine_server::taskdefs::Parts {
        board: w.board.clone(),
        cfg: w.cfg.clone(),
        gate: Arc::clone(&gate),
        maintenance: Arc::clone(&w.m),
        scanner: Arc::new(NoScan),
        wake: Default::default(),
        events: tokio::sync::broadcast::channel(1).1,
    });
    gate
}

#[test]
fn a_media_task_that_rests_starts_while_another_one_runs() {
    let w = world();
    let _gate = real_board(&w);
    assert_eq!(w.board.run("trickplay"), RunOutcome::Started);
    let running = w.board.begin("trickplay").unwrap();
    assert_eq!(w.board.run("trickplay"), RunOutcome::AlreadyRunning);
    assert_eq!(w.board.run("segments"), RunOutcome::Started);
    assert_eq!(w.board.run("chapter-images"), RunOutcome::Started);
    running.finish(Ok(()));
    // Nothing of it runs any more: it can be asked for again in the same hour.
    assert_eq!(w.board.run("trickplay"), RunOutcome::Started);
}

/// Somebody whose power is cheap from 22 to 6 moves the nightly work there: every night task says
/// so at once, and a restart keeps it.
#[test]
fn the_night_window_is_a_setting() {
    use engine_api_swiftly::TaskTrigger;
    let w = world();
    let gate = real_board(&w);
    let night = |w: &W| w.board.night_window().unwrap();
    assert_eq!((night(&w).start_minute, night(&w).end_minute), (1380, 420));
    w.board.set_night_window(1320, 360).unwrap();
    assert_eq!(gate.window().text(), "22:00-06:00");
    for t in w.board.tasks() {
        if let TaskTrigger::Night { start_minute } = t.trigger {
            assert_eq!(start_minute, 1320, "{}", t.key);
            assert!(t.trigger_text.contains("22–06 Uhr"), "{}", t.trigger_text);
            assert_eq!(t.trigger_window.as_deref(), Some("22–06 Uhr"), "{}", t.key);
            // It is noon.
            if let Some(next) = t.next_ms {
                assert_eq!(next, w.clock.now_ms() + 10 * 3_600_000, "{}", t.key);
            }
        } else {
            assert_eq!(t.trigger_window, None, "{}", t.key);
        }
    }
    let saved = engine_domain::SettingRepo::get(&w.store, engine_server::gate::WINDOW_KEY)
        .unwrap()
        .unwrap();
    assert_eq!(saved, "22:00-06:00");
    assert!(w.board.set_night_window(600, 600).is_err());
    assert!(w.board.set_night_window(600, 1441).is_err());
    assert_eq!(gate.window().text(), "22:00-06:00");
}
