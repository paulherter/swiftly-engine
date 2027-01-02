//! The disk with /config is gone: the backups in the second place bring everything back, the
//! recovery code also the stored service keys, and nobody else can read those out of a backup.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_api_swiftly::{BackupError, BackupHost, HealthBoard};
use engine_db::{DbOptions, Store};
use engine_domain::{NewUser, Policy, SettingRepo, UserRepo};
use engine_requests::crypto::Seal;
use engine_server::backups::Backups;
use engine_server::clock::{Clock, FakeClock};
use engine_server::config::Config;
use engine_server::ops::Maintenance;
use engine_server::requests::load_master_key;
use engine_server::tasks::TaskBoard;
use engine_server::watchdog::Watchdog;
use engine_server::{cli, dbsafe, recovery, second};
use swiftly_proto::v1::Severity;

const START: u64 = 1_800_000_000;
const DAY: u64 = 86_400;
const SECRET: &str = "made-up-tmdb-value";

pub(super) struct Server {
    pub(super) cfg: Config,
    pub(super) store: Store,
    clock: Arc<FakeClock>,
    health: HealthBoard,
    pub(super) m: Arc<Maintenance>,
    pub(super) pages: Backups,
}

/// A server on `<root>/<name>`, with `<root>/backups` as the second place.
pub(super) fn server(root: &Path, name: &str) -> Server {
    let cfg = config(root, name);
    std::fs::create_dir_all(&cfg.config_dir).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    load_master_key(&cfg.config_dir).unwrap();
    let clock = Arc::new(FakeClock::new(START));
    let c: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
    let health = HealthBoard::default();
    let tasks = TaskBoard::new(Arc::clone(&c), Some(store.clone()));
    let m = Arc::new(Maintenance::new(
        store.clone(),
        cfg.clone(),
        Arc::clone(&c),
        health.clone(),
        Watchdog::new(Arc::clone(&c)),
    ));
    let pages = Backups {
        store: store.clone(),
        cfg: cfg.clone(),
        clock: c,
        tasks,
        maintenance: Arc::clone(&m),
        restart: Arc::new(|| {}),
    };
    Server {
        cfg,
        store,
        clock,
        health,
        m,
        pages,
    }
}

pub(super) fn config(root: &Path, name: &str) -> Config {
    Config {
        config_dir: root.join(name),
        cache_dir: root.join("cache"),
        backup_second_dir: root.join("backups"),
        ..Config::default()
    }
}

pub(super) fn person(store: &Store, name: &str) {
    UserRepo::create(
        store,
        NewUser {
            name: name.into(),
            password_hash: Some("x".into()),
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap();
}

/// Stores a TMDB key like the settings page does.
fn save_tmdb(s: &Server) {
    let master = load_master_key(&s.cfg.config_dir).unwrap();
    let hex: String = Seal::new(&master)
        .seal(SECRET, b"setup:tmdb")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    SettingRepo::set(
        &s.store,
        "metadata.tmdb_key_sealed",
        serde_json::json!(hex),
        1,
    )
    .unwrap();
}

fn tmdb(cfg: &Config, store: &Store) -> Option<String> {
    engine_server::setup_backend::stored_tmdb(store, &load_master_key(&cfg.config_dir).unwrap())
}

pub(super) fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn problem(s: &Server, id: &str) -> Option<Severity> {
    s.health
        .problems()
        .into_iter()
        .find(|p| p.id == id)
        .map(|p| p.severity)
}

fn contains(file: &Path, what: &[u8]) -> bool {
    std::fs::read(file)
        .unwrap()
        .windows(what.len())
        .any(|w| w == what)
}

#[test]
fn a_new_machine_gets_everything_back_from_the_second_place() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("backups")).unwrap();
    let old = server(d.path(), "old");
    person(&old.store, "anna");
    save_tmdb(&old);
    old.m.run_due();
    let code = old.pages.recovery_code().unwrap();
    let key = load_master_key(&old.cfg.config_dir).unwrap();
    let copy = d
        .path()
        .join("backups")
        .join(&names(&d.path().join("backups"))[0]);
    // Whoever finds the backup finds neither the key nor what it opens.
    assert!(!contains(&copy, &key) && !contains(&copy, SECRET.as_bytes()));
    assert!(!contains(&copy, code.as_bytes()));
    old.store.db().close();
    std::fs::remove_dir_all(&old.cfg.config_dir).unwrap();

    let new = server(d.path(), "new");
    person(&new.store, "setup");
    // Its own first backup lands next to the old one and pushes nothing out.
    new.m.run_due();
    assert!(copy.is_file());
    let there = new.pages.second().unwrap().only_there;
    assert_eq!(there.len(), 1, "{there:?}");
    new.pages.restore(&there[0].id).unwrap();
    new.store.db().close();

    let new = server(d.path(), "new");
    assert!(UserRepo::by_name(&new.store, "anna").unwrap().is_some());
    assert!(UserRepo::by_name(&new.store, "setup").unwrap().is_none());
    // The keys are named until the code is there; no code of another server is taken.
    new.m.run_due();
    assert_eq!(new.pages.unreadable(), ["TMDB"]);
    assert_eq!(problem(&new, "keys_unreadable"), Some(Severity::Warning));
    let other = recovery::code_of(&[7; 32]);
    for wrong in [other.as_str(), "ABCD", &code[1..]] {
        assert!(matches!(
            new.pages.enter_code(wrong),
            Err(BackupError::Invalid(_))
        ));
    }
    assert_eq!(tmdb(&new.cfg, &new.store), None);
    assert!(new.pages.enter_code(&code.to_lowercase()).unwrap());
    assert!(!new.pages.enter_code(&code).unwrap(), "is in use already");
    assert_eq!(tmdb(&new.cfg, &new.store).as_deref(), Some(SECRET));
    new.m.run_due();
    assert_eq!(problem(&new, "keys_unreadable"), None);
    // The key of the fresh server is still there.
    assert!(
        names(&new.cfg.config_dir.join("keys"))
            .iter()
            .any(|n| n.starts_with("master.key.before-"))
    );
}

/// The guide tells everybody to enter the code. Without Radarr, Sonarr or an own TMDB key there is
/// nothing to open with it, and it is still the code of this server.
#[test]
fn the_code_is_taken_when_no_service_was_connected() {
    let d = tempfile::tempdir().unwrap();
    let old = server(d.path(), "old");
    person(&old.store, "anna");
    let file = d.path().join("copy.db");
    cli::backup(&old.cfg, &file).unwrap();
    let code = cli::recovery_code(&old.cfg).unwrap();
    old.store.db().close();

    let cfg = config(d.path(), "new");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    cli::restore(&cfg, &file).unwrap();
    assert!(cli::enter_recovery_code(&cfg, "not a code", START).is_err());
    cli::enter_recovery_code(&cfg, &code, START).unwrap();
    assert_eq!(cli::recovery_code(&cfg).unwrap(), code);
}

#[test]
fn the_command_line_restores_into_an_empty_folder() {
    let d = tempfile::tempdir().unwrap();
    let old = server(d.path(), "old");
    person(&old.store, "anna");
    save_tmdb(&old);
    let file = d.path().join("copy.db");
    cli::backup(&old.cfg, &file).unwrap();
    let code = cli::recovery_code(&old.cfg).unwrap();
    old.store.db().close();

    let cfg = config(d.path(), "new");
    std::fs::create_dir(&cfg.config_dir).unwrap();
    let said = cli::restore(&cfg, &file).unwrap();
    assert!(
        said.contains("TMDB") && said.contains("recovery-code"),
        "{said}"
    );
    assert!(cli::enter_recovery_code(&cfg, &recovery::code_of(&[7; 32]), START).is_err());
    cli::enter_recovery_code(&cfg, &code, START).unwrap();
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert!(UserRepo::by_name(&store, "anna").unwrap().is_some());
    assert_eq!(tmdb(&cfg, &store).as_deref(), Some(SECRET));
    store.db().close();

    // Again, over a server that is in use: its database stays.
    let store = Store::open(&cfg.db_path(), DbOptions::default()).unwrap();
    person(&store, "later");
    store.db().close();
    let said = cli::restore(&cfg, &file).unwrap();
    assert!(!said.contains("recovery-code"), "the key fits: {said}");
    let store = dbsafe::open_with_restore(&cfg, &mut Vec::new()).unwrap();
    assert!(UserRepo::by_name(&store, "later").unwrap().is_none());
    let kept = Store::open(
        &cfg.config_dir.join("engine.db.before-restore"),
        DbOptions::default(),
    )
    .unwrap();
    assert!(UserRepo::by_name(&kept, "later").unwrap().is_some());
}

#[test]
fn a_cut_a_foreign_and_a_newer_file_change_nothing() {
    let d = tempfile::tempdir().unwrap();
    let s = server(d.path(), "old");
    for i in 0..200 {
        SettingRepo::set(
            &s.store,
            &format!("fill.{i}"),
            serde_json::json!("x".repeat(500)),
            1,
        )
        .unwrap();
    }
    let good = d.path().join("good.db");
    cli::backup(&s.cfg, &good).unwrap();
    let bytes = std::fs::read(&good).unwrap();
    let cut = d.path().join("cut.db");
    std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
    let foreign = d.path().join("foreign.db");
    std::fs::write(&foreign, b"hello").unwrap();
    let newer = d.path().join("newer.db");
    let mut b = bytes;
    b[60..64].copy_from_slice(&9999u32.to_be_bytes());
    std::fs::write(&newer, b).unwrap();
    let before = names(&s.cfg.config_dir);
    for f in [&cut, &foreign, &newer, &PathBuf::from("/nope.db")] {
        let e = cli::restore(&s.cfg, f).unwrap_err();
        assert_eq!(f == &newer, e.contains("newer version"), "{e}");
        assert_eq!(names(&s.cfg.config_dir), before);
    }
}

#[test]
fn the_second_place_rotates_its_own_files_only() {
    let d = tempfile::tempdir().unwrap();
    let there = d.path().join("backups");
    std::fs::create_dir(&there).unwrap();
    let foreign = [
        "engine-20200101-000000.db",
        "engine-20200101-000000-0badcafe.db",
        "holiday.db",
        "notes.txt",
        "pre-1.db",
        "pre-2.db",
        "pre-3.db",
        "pre-4.db",
    ];
    for f in foreign {
        std::fs::write(there.join(f), b"foreign").unwrap();
    }
    let s = server(d.path(), "config");
    for _ in 0..100 {
        s.clock.advance(DAY);
        s.m.run_due();
    }
    let all = names(&there);
    for f in foreign {
        assert!(all.contains(&f.to_owned()), "{f} is gone");
    }
    let own: Vec<&String> = all
        .iter()
        .filter(|n| !foreign.contains(&n.as_str()))
        .collect();
    assert_eq!(own.len(), 11, "7 daily + 4 weekly: {own:?}");
    for n in own {
        let p = there.join(n);
        assert!(engine_db::check_file(&p, true).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{n}");
        }
    }
    // The list shows each backup once.
    assert_eq!(
        s.pages.second().unwrap().only_there.len(),
        foreign.len() - 1
    );
}

#[cfg(unix)]
#[test]
fn the_admin_hears_what_is_wrong_with_the_second_place_and_it_recovers() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let there = d.path().join("backups");
    let s = server(d.path(), "config");
    let state = || s.pages.second().unwrap().state;
    s.m.run_due();
    assert_eq!(state(), "missing");
    assert_eq!(problem(&s, "backup_second_place"), Some(Severity::Info));

    // Mounted later: the newest backup goes there without waiting for the night.
    std::fs::create_dir(&there).unwrap();
    let set = |m| std::fs::set_permissions(&there, std::fs::Permissions::from_mode(m)).unwrap();
    set(0o500);
    s.clock.advance(60);
    s.m.run_due();
    assert_eq!(state(), "not_writable");
    assert_eq!(problem(&s, "backup_second_place"), Some(Severity::Warning));
    assert_eq!(problem(&s, "backup_stale"), None, "the first place is fine");
    set(0o700);
    s.clock.advance(700);
    s.m.run_due();
    assert_eq!(names(&there).len(), 1);
    // A test has one disk only.
    assert_eq!(state(), second::State::SameDisk.as_str());
    assert_eq!(problem(&s, "backup_second_place"), Some(Severity::Info));
}

/// The entry about home and outside: only after a day in which addresses told nothing and somebody missed
/// a rule for home, only for a week, over a restart, and gone with the first visitor who is surely at home.
#[test]
fn the_admin_hears_when_home_and_outside_look_the_same() {
    use engine_auth::{NeighbourWatch, Neighbours, Way};
    let d = tempfile::tempdir().unwrap();
    let s = server(d.path(), "config");
    let person = |name: &str| NewUser {
        name: name.into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    let kid = UserRepo::create(&s.store, person("kid")).unwrap();
    let clock = Arc::clone(&s.clock) as Arc<dyn Clock>;
    // The server starts again: only what was stored is known.
    let start = || {
        let near = Arc::new(NeighbourWatch::fixed(Neighbours::default()));
        let m = Maintenance::new(
            s.store.clone(),
            s.cfg.clone(),
            Arc::clone(&clock),
            s.health.clone(),
            Watchdog::new(Arc::clone(&clock)),
        );
        (m.with_neighbours(Arc::clone(&near)), near)
    };
    let entry = |m: &Maintenance| {
        m.run_due();
        let light = s.health.lights().into_iter().find(|l| l.id == "home");
        let found = s.health.problems();
        let problem = found.into_iter().find(|p| p.id == "home_unsure");
        assert_eq!(light.is_some(), problem.is_some());
        problem
    };
    let now = || clock.now_ms();
    let (m, near) = start();
    assert!(entry(&m).is_none(), "nobody missed anything");
    near.doubt().missed(Way::Direct, now());
    assert!(entry(&m).is_none(), "not on the first day");
    s.clock.advance(DAY);
    let p = entry(&m).expect("an entry after a day");
    assert_eq!(p.severity, Severity::Info);
    assert!(p.fix.contains("Passwort") && p.fix.contains("echte Adresse"));

    let (m, near) = start();
    assert!(entry(&m).is_some(), "over a restart");
    near.doubt().surely_home(Way::Proxy);
    assert!(entry(&m).is_some(), "another way");
    near.doubt().surely_home(Way::Direct);
    assert!(entry(&m).is_none(), "somebody was recognised");
    s.clock.advance(3600);
    m.run_due();
    let (m, near) = start();
    assert!(entry(&m).is_none(), "that is stored too");

    near.doubt().missed(Way::Direct, now());
    s.clock.advance(6 * DAY);
    near.doubt().missed(Way::Direct, now());
    s.clock.advance(6 * DAY);
    assert!(entry(&m).is_some(), "six days ago");
    s.clock.advance(2 * DAY);
    assert!(entry(&m).is_none(), "nobody missed anything for a week");

    near.doubt().missed(Way::Direct, now());
    s.clock.advance(DAY);
    assert!(entry(&m).is_some());
    let hash = Some("a hash".to_owned());
    UserRepo::set_password_hash(&s.store, kid.id, hash).unwrap();
    assert!(entry(&m).is_none(), "every account has a password now");
}

/// A proxy whose visitors all count as outside is named with its address and the way out, until it works or
/// nobody has come through it for a day.
#[test]
fn the_admin_hears_of_a_proxy_that_is_not_listed_or_names_nobody() {
    use engine_auth::{Lost, LostProxy, NeighbourWatch, Neighbours};
    let d = tempfile::tempdir().unwrap();
    let s = server(d.path(), "config");
    let clock = Arc::clone(&s.clock) as Arc<dyn Clock>;
    let near = Arc::new(NeighbourWatch::fixed(Neighbours::default()));
    let m = Maintenance::new(
        s.store.clone(),
        s.cfg.clone(),
        Arc::clone(&clock),
        s.health.clone(),
        Watchdog::new(Arc::clone(&clock)),
    )
    .with_neighbours(Arc::clone(&near));
    let entries = || {
        m.run_due();
        let light = s.health.lights().into_iter().find(|l| l.id == "proxy");
        let mut found = s.health.problems();
        found.retain(|p| p.id.starts_with("proxy_"));
        assert_eq!(light.is_some(), found.len() == 1);
        if let Some(l) = light {
            assert_eq!(l.code.as_deref(), Some(found[0].id.as_str()));
            assert_eq!(
                l.args.get("address").map(String::as_str),
                Some("192.168.1.10")
            );
        }
        found
    };
    let addr = "192.168.1.10".parse().unwrap();
    let note = |why| {
        let proxy = LostProxy { addr, why };
        near.lost_proxies().note(proxy, clock.now_ms());
    };
    assert!(entries().is_empty());
    for (why, id, way) in [
        (
            Lost::Range,
            "proxy_range",
            "statt des Bereichs 192.168.1.10",
        ),
        (
            Lost::Unlisted,
            "proxy_unlisted",
            "Fernzugriff und vertrau 192.168.1.10",
        ),
        (Lost::Quiet, "proxy_quiet", "X-Forwarded-For"),
    ] {
        note(why);
        let p = entries().remove(0);
        assert_eq!((p.id.as_str(), p.severity), (id, Severity::Info));
        assert!(
            p.message.contains("192.168.1.10") && p.fix.contains(way),
            "{p:?}"
        );
    }
    near.lost_proxies().works("192.168.1.11".parse().unwrap());
    assert_eq!(entries().len(), 1, "another one works");
    near.lost_proxies().works(addr);
    assert!(entries().is_empty(), "it works");
    note(Lost::Range);
    near.lost_proxies().works(addr);
    assert_eq!(entries().len(), 1, "the range is still in the file");
    s.clock.advance(DAY + 60);
    assert!(entries().is_empty(), "nobody came through it for a day");
}

/// However many requests come, the database hears of it once an hour at most.
#[test]
fn a_missed_rule_is_written_once_an_hour_at_most() {
    use engine_auth::Way;
    let doubt = engine_auth::HomeDoubt::default();
    let hour = 3_600_000;
    let mut writes = 0;
    for minute in 0..180 {
        let now = minute * 60_000;
        doubt.missed(Way::Direct, now);
        if minute % 2 == 0 {
            doubt.surely_home(Way::Direct);
        }
        writes += usize::from(doubt.to_store(now).is_some());
    }
    assert!((1..=3).contains(&writes), "{writes}");
    assert_eq!(
        doubt.to_store(4 * hour),
        Some([Some((179 * 60_000, 179 * 60_000)), None])
    );
    assert_eq!(doubt.to_store(6 * hour), None, "nothing new");
}

/// A copy that failed while the clock ran ahead does not hold up the next ones for years.
#[cfg(unix)]
#[test]
fn a_copy_that_failed_while_the_clock_ran_ahead_is_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let there = d.path().join("backups");
    std::fs::create_dir(&there).unwrap();
    let set = |m| std::fs::set_permissions(&there, std::fs::Permissions::from_mode(m)).unwrap();
    let s = server(d.path(), "config");
    set(0o500);
    s.clock.set(START + 3650 * DAY);
    s.m.run_due();
    assert_eq!(s.pages.second().unwrap().state, "not_writable");
    set(0o700);
    s.clock.set(START);
    s.m.run_due();
    let today = format!("engine-{}-", dbsafe::stamp(START));
    let all = names(&there);
    assert!(all.iter().any(|n| n.starts_with(&today)), "{all:?}");
}

/// A copy cut off by a power cut goes with the next one; it is never listed.
#[test]
fn a_half_copy_is_never_offered() {
    let d = tempfile::tempdir().unwrap();
    let there = d.path().join("backups");
    std::fs::create_dir(&there).unwrap();
    let s = server(d.path(), "config");
    s.m.run_due();
    let whole = names(&there)[0].clone();
    let half = whole.replace("engine-2027", "engine-2026") + ".partial";
    std::fs::write(there.join(&half), b"half").unwrap();
    assert!(s.pages.second().unwrap().only_there.is_empty());
    s.clock.advance(DAY);
    s.m.run_due();
    let now = names(&there);
    assert_eq!(now.len(), 2);
    assert!(!now.contains(&half));
}

/// A backup from hours in which the clock ran ahead must not stand for all that come after it.
#[test]
fn a_backup_from_the_future_does_not_keep_the_new_ones_from_the_second_place() {
    let d = tempfile::tempdir().unwrap();
    let there = d.path().join("backups");
    std::fs::create_dir(&there).unwrap();
    let s = server(d.path(), "config");
    s.clock.set(START + 3650 * DAY);
    s.m.run_due();
    s.clock.set(START);
    s.m.run_due();
    let today = format!("engine-{}-", dbsafe::stamp(START));
    let all = names(&there);
    assert!(all.iter().any(|n| n.starts_with(&today)), "{all:?}");
}
