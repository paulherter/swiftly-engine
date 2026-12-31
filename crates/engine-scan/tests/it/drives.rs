//! Drives that hang, drop out or lie inside another library folder (real database, real scanner,
//! stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use engine_domain::{ItemKind, LibraryKind};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::StubProbe;
use crate::keep::World;

/// A scanner for which the first root of `w` does not answer while `hangs` is set.
fn hanging(w: &World, hangs: &Arc<AtomicBool>, within: Duration) -> Scanner {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.answer_within = within;
    let (dead, hangs) = (w.roots[0].0.clone(), Arc::clone(hangs));
    Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_first_look(Arc::new(move |root| {
        while root == dead && hangs.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }))
}

#[test]
fn a_drive_that_hangs_does_not_stop_the_others() {
    let w = World::new(LibraryKind::Movies, 2);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    w.roots[1].file("Alien (1979)/Alien (1979).mkv", b"yy");
    let hangs = Arc::new(AtomicBool::new(true));
    let s = hanging(&w, &hangs, Duration::from_millis(200));
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _ = done.send(s.scan_library(w.lib.id).unwrap());
        });
        let rep = wait.recv_timeout(Duration::from_secs(10));
        hangs.store(false, Ordering::SeqCst); // ends the scan also when the test fails
        let rep = rep.expect("the scan waits for the dead drive");
        assert_eq!(rep.stats.offline_roots, 1, "{rep:?}");
        assert_eq!(rep.stats.missing, 0, "{rep:?}");
    });
    assert_eq!(w.live(ItemKind::Movie).len(), 2);
    // It answers again: read like before.
    let end = Instant::now() + Duration::from_secs(5);
    while s.scan_library(w.lib.id).unwrap().stats.offline_roots > 0 {
        assert!(Instant::now() < end, "the drive stays away");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The drive answers while the folders are listed and hangs once the files are read: the first
/// file waits, the others do not, and none is marked as broken.
#[test]
fn files_on_a_drive_that_starts_to_hang_cost_one_wait_together() {
    let w = World::new(LibraryKind::Movies, 2);
    for n in 0..30 {
        w.roots[0].file(&format!("Film {n} (2001)/Film {n} (2001).mkv"), b"x");
    }
    w.roots[1].file("Alien (1979)/Alien (1979).mkv", b"yy");
    let hangs = Arc::new(AtomicBool::new(false));
    let s = hanging(&w, &hangs, Duration::from_millis(500))
        .with_events(Arc::new(HangWhenProbing(Arc::clone(&hangs))));
    let at = Instant::now();
    s.scan_library(w.lib.id).unwrap();
    let took = at.elapsed();
    hangs.store(false, Ordering::SeqCst);
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(w.probe.count(), 1, "the film on the other drive is read");
    let films = w.live(ItemKind::Movie);
    assert_eq!(films.len(), 31);
    assert!(films.iter().all(|f| f.files[0].unreadable_since.is_none()));
}

struct HangWhenProbing(Arc<AtomicBool>);
impl engine_domain::EventSink for HangWhenProbing {
    fn emit(&self, e: engine_domain::Event) {
        if let engine_domain::Event::ScanProgress {
            state: engine_domain::ScanState::Probing { done: 0, .. },
            ..
        } = e
        {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

/// A second disk mounted at `Second` inside the library folder is away: its folder is empty.
#[test]
fn a_drive_inside_the_library_folder_that_is_away_keeps_its_titles() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    t.file("Second/Alien (1979)/Alien (1979).mkv", b"yy");
    w.scan();
    // What an earlier start learned: a test can not mount a disk.
    let disk = t.0.join("Second");
    std::fs::write(
        w.cache.0.join("mounts.txt"),
        format!("{}\n", disk.display()),
    )
    .unwrap();
    let away = t.0.with_file_name(format!("away-{}", std::process::id()));
    std::fs::rename(&disk, &away).unwrap();
    std::fs::create_dir(&disk).unwrap();
    for _ in 0..2 {
        w.scan();
        assert_eq!(w.live(ItemKind::Movie).len(), 2, "the drive is away");
    }
    std::fs::remove_dir(&disk).unwrap();
    std::fs::rename(&away, &disk).unwrap();
    w.scan();
    assert_eq!(w.live(ItemKind::Movie).len(), 2, "and back");
    assert_eq!(w.probe.count(), 2, "nothing is read again");
    // Whoever deletes the folder means it.
    std::fs::remove_dir_all(&disk).unwrap();
    w.scan();
    assert_eq!(w.only(ItemKind::Movie).title, "Heat");
}

/// On a share no file events arrive: the dates of the folders say what is new.
#[test]
fn a_file_copied_to_a_share_is_found_without_reading_everything() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    for n in 0..5 {
        t.file(&format!("Films/Film {n} (2001)/Film {n} (2001).mkv"), b"x");
    }
    w.scan();
    let s = hanging(
        &w,
        &Arc::new(AtomicBool::new(false)),
        Duration::from_secs(5),
    );
    let mut look = engine_scan::FolderLook::default();
    let share = [t.0.clone()];
    assert!(look.changed(&s, &share).is_empty(), "nothing is new");

    std::thread::sleep(Duration::from_millis(20));
    let new = t.file("Films/Film 3 (2001)/Film 3 (2001) - 2160p.mkv", b"yy");
    let folder = new.parent().unwrap().to_path_buf();
    assert!(look.changed(&s, &[]).is_empty(), "only where asked");
    assert_eq!(look.changed(&s, &share), std::slice::from_ref(&folder));
    s.scan_folders(std::slice::from_ref(&folder)).unwrap();
    assert_eq!(w.live(ItemKind::Movie).len(), 5);
    assert_eq!(w.probe.count(), 6, "the new file alone is read");
    assert!(look.changed(&s, &share).is_empty(), "taken once");

    look.again([&folder].into_iter());
    assert_eq!(look.changed(&s, &share), [folder], "a file still grew");

    std::thread::sleep(Duration::from_millis(20));
    t.file("Films/Heat (1995)/Heat (1995).mkv", b"zzz");
    let changed = look.changed(&s, &share);
    assert_eq!(changed, [t.0.join("Films")]);
    s.scan_folders(&changed).unwrap();
    assert_eq!(w.live(ItemKind::Movie).len(), 6);
    assert!(look.changed(&s, &share).is_empty());
}

/// A new folder at the top of a library must not have the whole library read by day.
#[test]
fn a_changed_folder_is_read_by_itself_and_only_new_ones_below_it() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    for n in 0..5 {
        t.file(&format!("Film {n} (2001)/Film {n} (2001).mkv"), b"x");
    }
    w.scan();
    let s = hanging(
        &w,
        &Arc::new(AtomicBool::new(false)),
        Duration::from_secs(5),
    );
    let mut look = engine_scan::FolderLook::default();
    let share = [t.0.clone()];
    assert!(look.changed(&s, &share).is_empty(), "nothing is new");
    let id = |title: &str| {
        let films = w.live(ItemKind::Movie);
        films.iter().find(|m| m.title == title).map(|m| m.id)
    };
    let moved = id("Film 1");

    std::thread::sleep(Duration::from_millis(20));
    // New, deeper than one folder; gone; under another name; and one more file in an old folder.
    t.file("Set/Heat (1995)/Heat (1995).mkv", b"yy");
    std::fs::remove_dir_all(t.0.join("Film 0 (2001)")).unwrap();
    std::fs::rename(t.0.join("Film 1 (2001)"), t.0.join("Film 1 (2001) [4K]")).unwrap();
    t.file("Film 2 (2001)/Film 2 (2001) - 2160p.mkv", b"zzz");
    let changed = look.changed(&s, &share);
    assert_eq!(changed, [t.0.clone(), t.0.join("Film 2 (2001)")]);
    let reports = s.scan_folders(&changed).unwrap();
    let seen: u64 = reports.iter().map(|r| r.stats.files_seen).sum();
    assert_eq!(seen, 4, "Heat, Film 1 and the two files of Film 2");
    let mut titles: Vec<String> = w
        .live(ItemKind::Movie)
        .into_iter()
        .map(|m| m.title)
        .collect();
    titles.sort();
    assert_eq!(titles, ["Film 1", "Film 2", "Film 3", "Film 4", "Heat"]);
    assert_eq!(id("Film 1"), moved, "the same film under another name");

    // What was stored is what a full scan finds: it has nothing to read again.
    let prints = || {
        let mut all: Vec<_> = engine_domain::DirRepo::list(&w.store, w.lib.id)
            .unwrap()
            .into_iter()
            .filter(|d| d.missing_since.is_none())
            .map(|d| (d.path, d.fingerprint))
            .collect();
        all.sort();
        all
    };
    let before = prints();
    w.scan();
    assert_eq!(prints(), before);
}

/// By day, on a system that has no watcher left to give.
fn without_events(w: &World) -> Scanner {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.debounce = Duration::from_millis(50);
    cfg.look_interval = Duration::from_millis(300);
    Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_full_scan_gate(Arc::new(|| false))
    .without_file_events()
}

/// Waits until the library has `n` films, at most `most`; how many it has then.
fn films_within(w: &World, n: usize, most: Duration) -> usize {
    let end = Instant::now() + most;
    while w.live(ItemKind::Movie).len() < n && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    w.live(ItemKind::Movie).len()
}

#[test]
fn without_any_watcher_new_files_are_found_by_day() {
    let w = World::new(LibraryKind::Movies, 2);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.roots[1].file("Alien (1979)/Alien (1979).mkv", b"yy");
    w.scan();
    let handle = Arc::new(without_events(&w)).watch();
    std::thread::sleep(Duration::from_millis(100));
    w.roots[0].file("Up (2009)/Up (2009).mkv", b"zzz");
    w.roots[1].file("Dune (2021)/Dune (2021).mkv", b"zzzz");
    assert_eq!(films_within(&w, 4, Duration::from_secs(15)), 4);
    assert!(
        matches!(handle.health(), engine_scan::WatchHealth::Polling { .. }),
        "{:?}",
        handle.health()
    );
}

#[test]
fn a_share_is_left_alone_until_somebody_comes() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let here = Arc::new(AtomicBool::new(false));
    let used = Arc::clone(&here);
    let s = without_events(&w).with_used_since(Arc::new(move |_| used.load(Ordering::SeqCst)));
    let _handle = Arc::new(s).watch();
    std::thread::sleep(Duration::from_millis(100));
    w.roots[0].file("Up (2009)/Up (2009).mkv", b"zzz");
    assert_eq!(films_within(&w, 2, Duration::from_secs(2)), 1);
    here.store(true, Ordering::SeqCst);
    assert_eq!(films_within(&w, 2, Duration::from_secs(15)), 2);
}

/// The drive answers when it is asked for the dates and drops out before the folder is read.
#[test]
fn a_change_that_could_not_be_read_is_read_at_the_next_look() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let hangs = Arc::new(AtomicBool::new(false));
    let s = hanging(&w, &hangs, Duration::from_millis(200));
    let mut look = engine_scan::FolderLook::default();
    let share = [t.0.clone()];
    assert!(look.changed(&s, &share).is_empty(), "nothing is new");

    std::thread::sleep(Duration::from_millis(20));
    t.file("Alien (1979)/Alien (1979).mkv", b"yy");
    let changed = look.changed(&s, &share);
    assert_eq!(changed, share);
    hangs.store(true, Ordering::SeqCst);
    look.scan(&s, &changed);
    hangs.store(false, Ordering::SeqCst);
    assert_eq!(w.live(ItemKind::Movie).len(), 1, "the drive was away");

    // It takes a moment until the drive counts as one that answers.
    let end = Instant::now() + Duration::from_secs(5);
    let again = loop {
        let c = look.changed(&s, &share);
        if !c.is_empty() || Instant::now() > end {
            break c;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(again, share, "still to be read");
    look.scan(&s, &again);
    assert_eq!(w.live(ItemKind::Movie).len(), 2);
    assert!(look.changed(&s, &share).is_empty(), "read by now");
}

/// A scan that is stopped has read nothing either.
#[test]
fn a_change_is_kept_when_the_scan_is_stopped() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let hangs = Arc::new(AtomicBool::new(false));
    let s = hanging(&w, &hangs, Duration::from_secs(5));
    let stop = Arc::new(StopAtOnce::default());
    let stopped = Arc::new(
        hanging(&w, &hangs, Duration::from_secs(5))
            .with_events(Arc::<StopAtOnce>::clone(&stop) as _),
    );
    stop.0.set(Arc::downgrade(&stopped)).unwrap();
    let mut look = engine_scan::FolderLook::default();
    let share = [t.0.clone()];
    assert!(look.changed(&s, &share).is_empty(), "nothing is new");
    std::thread::sleep(Duration::from_millis(20));
    t.file("Alien (1979)/Alien (1979).mkv", b"yy");
    let changed = look.changed(&s, &share);
    look.scan(&stopped, &changed);
    assert_eq!(
        w.live(ItemKind::Movie).len(),
        1,
        "stopped before it was read"
    );
    assert_eq!(look.changed(&s, &share), share);
}

/// Ends every scan while it begins.
#[derive(Default)]
struct StopAtOnce(std::sync::OnceLock<std::sync::Weak<Scanner>>);
impl engine_domain::EventSink for StopAtOnce {
    fn emit(&self, _: engine_domain::Event) {
        if let Some(s) = self.0.get().and_then(std::sync::Weak::upgrade) {
            s.cancel();
        }
    }
}

#[test]
fn a_file_that_still_grows_is_named_in_the_report() {
    let w = World::new(LibraryKind::Movies, 1);
    let film = w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::from_millis(400);
    let s = Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    );
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut n = 1;
            while !done.load(Ordering::SeqCst) {
                n += 1;
                std::fs::write(&film, vec![b'x'; n]).unwrap();
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let rep = s.scan_library(w.lib.id);
        done.store(true, Ordering::SeqCst);
        assert_eq!(rep.unwrap().growing, [film.parent().unwrap()]);
    });
}

/// Files came to a drive that hangs, and to another one: the events of the first are kept for later
/// and hold up nothing.
#[test]
fn a_file_event_on_a_drive_that_hangs_holds_up_no_other_and_is_not_forgotten() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Second/Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let disk = t.0.join("Second");
    let new = [
        t.file("Second/Up (2009)/Up (2009).mkv", b"yy"),
        t.file("Alien (1979)/Alien (1979).mkv", b"yyy"),
    ];
    let hangs = Arc::new(AtomicBool::new(true));
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.answer_within = Duration::from_millis(200);
    let looks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (dead, hang, count) = (disk.clone(), Arc::clone(&hangs), Arc::clone(&looks));
    let s = Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_drives(vec![disk.clone()])
    .with_first_look(Arc::new(move |at| {
        if at.starts_with(&dead) {
            count.fetch_add(1, Ordering::SeqCst);
        }
        while at.starts_with(&dead) && hang.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }));
    let reports = s.scan_paths(&new).unwrap();
    let films = w.live(ItemKind::Movie).len();
    let asked = looks.load(Ordering::SeqCst);
    hangs.store(false, Ordering::SeqCst);
    assert_eq!(
        films, 2,
        "the new one on the other drive is there, the old one stays"
    );
    assert_eq!(asked, 1, "the drive is asked before anything on it is read");
    let missed: Vec<_> = reports.into_iter().flat_map(|r| r.missed).collect();
    assert_eq!(missed, [new[0].clone()], "whoever saw the event asks again");
    let end = Instant::now() + Duration::from_secs(5);
    while w.live(ItemKind::Movie).len() < 3 {
        assert!(Instant::now() < end, "it is back");
        s.scan_paths(&missed).unwrap();
    }
}

/// Pictures beside the films are looked at after everything else: a drive that hangs only then.
#[test]
fn pictures_on_a_drive_that_hangs_stay_and_cost_one_wait() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    for n in 0..20 {
        t.file(&format!("Film {n} (2001)/Film {n} (2001).mkv"), b"x");
    }
    w.scan();
    for n in 0..20 {
        t.file(&format!("Film {n} (2001)/poster.jpg"), b"p");
    }
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.answer_within = Duration::from_millis(300);
    let root = t.0.clone();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hangs = Arc::new(AtomicBool::new(true));
    let (count, hang) = (Arc::clone(&calls), Arc::clone(&hangs));
    let s = Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_meta(Arc::new(w.store.clone()))
    .with_first_look(Arc::new(move |at| {
        // The first look at the library folder is the one before the walk.
        if at == root && count.fetch_add(1, Ordering::SeqCst) >= 2 {
            while hang.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }));
    let at = Instant::now();
    s.scan_library(w.lib.id).unwrap();
    let (took, asked) = (at.elapsed(), calls.load(Ordering::SeqCst));
    hangs.store(false, Ordering::SeqCst);
    assert_eq!(asked, 3, "one look waits, the others know");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(w.live(ItemKind::Movie).len(), 20);
    // Looked at again: the folders do not count as seen with their new pictures.
    let end = Instant::now() + Duration::from_secs(5);
    let before = calls.load(Ordering::SeqCst);
    while calls.load(Ordering::SeqCst) < before + 20 {
        assert!(Instant::now() < end, "the pictures are never looked at");
        s.scan_library(w.lib.id).unwrap();
    }
}

/// A server in its night window, with a full rescan due all the time. How often the folder of the one
/// film was listed, and the switch that ends and opens the window. `fs`: what the folder lies on.
fn at_night(w: &World, fs: &str) -> (Arc<Scanner>, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.debounce = Duration::from_millis(50);
    cfg.poll_interval = Duration::from_millis(100);
    let mounts = w.cache.0.join("mountinfo");
    let root = w.roots[0].0.display();
    std::fs::write(&mounts, format!("1 0 0:1 / {root} rw - {fs} x rw\n")).unwrap();
    let (listed, open) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(true)),
    );
    let (n, gate) = (Arc::clone(&listed), Arc::clone(&open));
    let s = Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_mountinfo(mounts)
    .with_full_scan_gate(Arc::new(move || gate.load(Ordering::SeqCst)))
    .with_used_since(Arc::new(|_| false))
    .with_first_look(Arc::new(move |p: &Path| {
        if p.ends_with("Heat (1995)") {
            n.fetch_add(1, Ordering::SeqCst);
        }
    }));
    (Arc::new(s), listed, open)
}

/// How often the folder is listed from now on within `time`.
fn listed_in(listed: &AtomicUsize, time: Duration) -> usize {
    let before = listed.load(Ordering::SeqCst);
    std::thread::sleep(time);
    listed.load(Ordering::SeqCst) - before
}

#[test]
fn a_share_is_read_once_a_night() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let (s, listed, open) = at_night(&w, "nfs4");
    let _handle = s.watch();
    std::thread::sleep(Duration::from_secs(2));
    assert!(listed.load(Ordering::SeqCst) > 0, "once it is read");
    assert_eq!(listed_in(&listed, Duration::from_secs(2)), 0);

    // The next night reads it again.
    open.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    listed.store(0, Ordering::SeqCst);
    open.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_secs(2));
    assert!(listed.load(Ordering::SeqCst) > 0, "the next night");
}

/// A watch can end without a word, so a watched disk and a pool are read all night long.
#[test]
fn a_watched_disk_and_a_pool_are_read_again_and_again_at_night() {
    for fs in ["ext4", "fuse.mergerfs"] {
        let w = World::new(LibraryKind::Movies, 1);
        w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
        w.scan();
        let (s, listed, _open) = at_night(&w, fs);
        let _handle = s.watch();
        std::thread::sleep(Duration::from_secs(2));
        assert!(listed_in(&listed, Duration::from_secs(2)) > 1, "{fs}");
    }
}

#[test]
fn a_library_that_is_not_watched_is_read_once_a_night_and_whenever_somebody_says_so() {
    let w = World::new(LibraryKind::Movies, 1);
    w.roots[0].file("Heat (1995)/Heat (1995).mkv", b"x");
    w.scan();
    let off = engine_domain::LibraryOptions {
        watch: false,
        ..Default::default()
    };
    engine_domain::LibraryRepo::set_options(&w.store, w.lib.id, None, None, off).unwrap();
    let (s, listed, _open) = at_night(&w, "ext4");
    let _handle = Arc::clone(&s).watch();
    std::thread::sleep(Duration::from_secs(2));
    assert!(listed.load(Ordering::SeqCst) > 0, "once it is read");
    assert_eq!(listed_in(&listed, Duration::from_secs(2)), 0);

    // Radarr says a file is there.
    let up = w.roots[0].file("Up (2009)/Up (2009).mkv", b"zzz");
    s.scan_paths(&[up]).unwrap();
    assert_eq!(w.live(ItemKind::Movie).len(), 2);
    // Somebody presses "read again".
    w.roots[0].file("Dune (2021)/Dune (2021).mkv", b"zzzz");
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(w.live(ItemKind::Movie).len(), 3);
}
