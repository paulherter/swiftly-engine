//! Large collections: something shows before everything is read, a scan that was cut short goes on
//! where it was, and a drive that hangs in the middle holds up nothing else (real database, real
//! scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use engine_domain::{
    DirRepo, Event, EventSink, HeaderProbe, Id, ItemKind, ItemQuery, ItemRepo, ItemRow,
    LibraryKind, LibraryRepo, MusicTags, ProbeBudget, ProbeError, ScanState, Tier1Info,
};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::StubProbe;
use crate::keep::World;

/// Calls `before` with the number of the read, then lets the stub answer.
struct Asked<F>(Arc<StubProbe>, AtomicUsize, F);

impl<F: Fn(usize, &Path) -> Result<(), ProbeError> + Send + Sync> HeaderProbe for Asked<F> {
    fn probe(&self, path: &Path, b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
        (self.2)(self.1.fetch_add(1, Ordering::SeqCst), path)?;
        self.0.probe(path, b)
    }
    fn probe_with_chapters(
        &self,
        path: &Path,
        b: ProbeBudget,
    ) -> Result<(Tier1Info, engine_domain::ports::ChapterMarks), ProbeError> {
        Ok((self.probe(path, b)?, Vec::new()))
    }
}

fn scanner(
    w: &World,
    within: Duration,
    before: impl Fn(usize, &Path) -> Result<(), ProbeError> + Send + Sync + 'static,
) -> Scanner {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.answer_within = within;
    cfg.batch_items = 10;
    let probe = Asked(Arc::clone(&w.probe), AtomicUsize::new(0), before);
    Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::new(probe),
        cfg,
    )
}

const LONG: Duration = Duration::from_secs(20);

fn all(w: &World, kind: ItemKind) -> Vec<ItemRow> {
    let mut q = ItemQuery {
        kinds: vec![kind],
        hide_missing: true,
        limit: 500,
        ..ItemQuery::default()
    };
    let mut out = Vec::new();
    loop {
        let page = ItemRepo::query(&w.store, &q).unwrap().items;
        let n = page.len();
        out.extend(page);
        if n < 500 {
            return out;
        }
        q.start += 500;
    }
}

fn song(w: &World, folder: &str, name: &str, t: MusicTags) -> PathBuf {
    w.probe.tags.lock().unwrap().insert(name.to_owned(), t);
    w.roots[0].file(&format!("{folder}/{name}"), name.as_bytes())
}

fn tag(artist: &str, album: &str, no: usize) -> MusicTags {
    MusicTags {
        artist: Some(artist.into()),
        album: Some(album.into()),
        title: Some(format!("Song {no}")),
        track: u32::try_from(no).ok(),
        ..MusicTags::default()
    }
}

/// 40 albums with 10 songs each by 20 artists. The folders say something else than the tags.
fn collection(w: &World) {
    for a in 0..40 {
        for n in 1..=10 {
            let t = tag(&format!("Artist {:02}", a / 2), &format!("Album {a:02}"), n);
            song(w, &format!("disk/{a:02}"), &format!("{a:02}-{n:02}.mp3"), t);
        }
    }
}

/// Waits until `true`; ends what waits for it either way.
fn until(what: &str, ok: impl Fn() -> bool) -> Result<(), String> {
    let end = Instant::now() + LONG;
    while !ok() {
        if Instant::now() > end {
            return Err(what.to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn albums_show_while_most_tags_are_still_unread() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let go = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&go);
    // The scan stands still after a hundred songs.
    let s = scanner(&w, LONG, move |n, _| {
        while n >= 100 && !gate.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    });
    let (mut shown, mut early) = (Vec::new(), Ok(()));
    std::thread::scope(|scope| {
        let scan = scope.spawn(|| s.scan_library(w.lib.id).unwrap());
        early = until("no album while the tags are read", || {
            all(&w, ItemKind::Album).len() >= 6
        });
        shown = [ItemKind::Artist, ItemKind::Album, ItemKind::Track]
            .iter()
            .flat_map(|k| all(&w, *k))
            .collect();
        go.store(true, Ordering::SeqCst);
        let rep = scan.join().unwrap();
        assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    });
    early.unwrap();
    assert_eq!(all(&w, ItemKind::Artist).len(), 20);
    assert_eq!(all(&w, ItemKind::Album).len(), 40);
    let tracks = all(&w, ItemKind::Track);
    assert_eq!(tracks.len(), 400);
    assert_eq!(w.probe.count(), 400, "every song is read once");
    // What showed first is what is there now.
    for i in shown {
        let now = ItemRepo::by_id(&w.store, i.id).unwrap().unwrap();
        assert_eq!((now.id, &now.title), (i.id, &i.title));
        assert_eq!(now.content_key, i.content_key);
        assert_eq!(now.parent_id, i.parent_id);
        assert!(!i.title.contains(".mp3") && i.title != "Unknown Artist");
    }
}

#[test]
fn albums_show_before_all_folders_are_listed() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let go = Arc::new(AtomicBool::new(false));
    let (gate, last) = (Arc::clone(&go), w.roots[0].0.join("disk/39"));
    let s = scanner(&w, LONG, |_, _| Ok(())).with_first_look(Arc::new(move |at| {
        while at == last && !gate.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }));
    let mut early = Ok(());
    std::thread::scope(|scope| {
        scope.spawn(|| s.scan_library(w.lib.id).unwrap());
        early = until("no album while the folders are listed", || {
            !all(&w, ItemKind::Album).is_empty()
        });
        go.store(true, Ordering::SeqCst);
    });
    early.unwrap();
    assert_eq!(all(&w, ItemKind::Track).len(), 400);
    assert_eq!(all(&w, ItemKind::Album).len(), 40);
    // What was stored first is as good as the rest: nothing is read again.
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(w.probe.count(), 400);
}

/// Stops the scan when `when` says so, once.
struct StopWhen<F>(OnceLock<Weak<Scanner>>, AtomicBool, F);
impl<F: Fn(&Event) -> bool + Send + Sync> EventSink for StopWhen<F> {
    fn emit(&self, e: Event) {
        if (self.2)(&e)
            && !self.1.swap(true, Ordering::SeqCst)
            && let Some(s) = self.0.get().and_then(Weak::upgrade)
        {
            s.cancel();
        }
    }
}

/// Everything a person sees of the library, by its names.
fn seen(w: &World) -> Vec<(ItemKind, String, String, Option<String>)> {
    let mut out = Vec::new();
    for kind in [ItemKind::Artist, ItemKind::Album, ItemKind::Track] {
        for i in all(w, kind) {
            let above = |id: Id| ItemRepo::by_id(&w.store, id).unwrap().unwrap().content_key;
            out.push((kind, i.title, i.content_key, i.parent_id.map(above)));
        }
    }
    out.sort_by(|a, b| (a.0.as_str(), &a.2).cmp(&(b.0.as_str(), &b.2)));
    out
}

/// A sampler, a box and a second copy of an album, on both sides of the place where it stops.
fn special(w: &World) {
    collection(w);
    for (n, artist) in ["Cher", "Sting", "Abba"].iter().enumerate() {
        song(
            w,
            "disk/20 Hits",
            &format!("hits-{n}.mp3"),
            tag(artist, "Hits", n + 1),
        );
    }
    for cd in 1..=3 {
        for n in 1..=5 {
            let t = MusicTags {
                album_artist: Some("Queen".into()),
                ..tag(if n == 3 { "Bowie" } else { "Queen" }, "Box", n)
            };
            song(
                w,
                &format!("disk/21 Box/CD{cd}"),
                &format!("box-{cd}-{n}.mp3"),
                t,
            );
        }
    }
    for n in 1..=10 {
        song(
            w,
            "disk/zz copy",
            &format!("copy-{n}.mp3"),
            tag("Artist 00", "Album 00", n),
        );
    }
}

#[test]
fn a_music_scan_cut_short_goes_on_and_ends_like_one_in_one_go() {
    let whole = World::new(LibraryKind::Music, 1);
    special(&whole);
    scanner(&whole, LONG, |_, _| Ok(()))
        .scan_library(whole.lib.id)
        .unwrap();
    let want = seen(&whole);
    assert_eq!(all(&whole, ItemKind::Track).len(), 428);
    assert_eq!(
        all(&whole, ItemKind::Artist).len(),
        22,
        "and one for all samplers"
    );

    for stop in [30, 130, 300, 420] {
        let w = World::new(LibraryKind::Music, 1);
        special(&w);
        let me: Arc<OnceLock<Weak<Scanner>>> = Arc::default();
        let at = Arc::clone(&me);
        let s = Arc::new(scanner(&w, LONG, move |n, _| {
            if n == stop {
                at.get().and_then(Weak::upgrade).unwrap().cancel();
            }
            Ok(())
        }));
        me.set(Arc::downgrade(&s)).unwrap();
        assert!(s.scan_library(w.lib.id).unwrap().cancelled);
        let half = all(&w, ItemKind::Track);
        assert!(half.len() < stop, "{stop}: {}", half.len());
        let read = w.probe.count();
        // After the restart.
        scanner(&w, LONG, |_, _| Ok(()))
            .scan_library(w.lib.id)
            .unwrap();
        assert_eq!(seen(&w), want, "stopped after {stop}");
        assert_eq!(
            w.probe.count() - read,
            428 - half.len(),
            "goes on where it was"
        );
        for i in half {
            let now = ItemRepo::by_id(&w.store, i.id).unwrap().unwrap();
            assert_eq!(now.content_key, i.content_key);
        }
    }
}

#[test]
fn films_of_a_scan_cut_short_while_it_stores_come_with_the_next() {
    let w = World::new(LibraryKind::Movies, 1);
    for n in 0..50 {
        w.roots[0].file(&format!("Film {n} (2001)/Film {n} (2001).mkv"), b"x");
    }
    let stop = Arc::new(StopWhen(
        OnceLock::new(),
        AtomicBool::new(false),
        |e: &Event| {
            let Event::ScanProgress { state, .. } = e else {
                return false;
            };
            matches!(state, ScanState::Parsing { done, .. } if *done >= 20)
        },
    ));
    let s = Arc::new(scanner(&w, LONG, |_, _| Ok(())).with_events(Arc::clone(&stop) as _));
    stop.0.set(Arc::downgrade(&s)).unwrap();
    assert!(s.scan_library(w.lib.id).unwrap().cancelled);
    assert_eq!(all(&w, ItemKind::Movie).len(), 20);
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(all(&w, ItemKind::Movie).len(), 50);
    assert_eq!(w.probe.count(), 50);
}

/// A second drive lies inside the library folder and hangs when its folders are listed.
#[test]
fn a_drive_that_hangs_while_folders_are_listed_holds_up_nothing_else() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    for n in 0..20 {
        t.file(&format!("Second/Old {n} (1990)/Old {n} (1990).mkv"), b"x");
    }
    t.file("Heat (1995)/Heat (1995).mkv", b"yy");
    w.scan();
    t.file("Alien (1979)/Alien (1979).mkv", b"zzz");
    t.file("Up (2009)/Up (2009).mkv", b"zzzz");
    let disk = t.0.join("Second");
    let hangs = Arc::new(AtomicBool::new(true));
    let (dead, hang) = (disk.clone(), Arc::clone(&hangs));
    // Its top still answers, from what the system remembers.
    let s = scanner(&w, Duration::from_millis(300), |_, _| Ok(()))
        .with_drives(vec![disk.clone()])
        .with_first_look(Arc::new(move |at| {
            while at.starts_with(&dead) && at != dead && hang.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }));
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let first = s.scan_library(w.lib.id).unwrap();
            let at = Instant::now();
            let second = s.scan_library(w.lib.id).unwrap();
            let _ = done.send((first, second, at.elapsed()));
        });
        let got = wait.recv_timeout(Duration::from_secs(10));
        let films = all(&w, ItemKind::Movie);
        hangs.store(false, Ordering::SeqCst); // ends the scan also when the test fails
        let (first, second, took) = got.expect("the scan waits for the dead drive");
        assert_eq!(first.stats.missing + second.stats.missing, 0);
        assert!(took < Duration::from_millis(250), "asked again: {took:?}");
        assert_eq!(films.len(), 23, "both new films, and all of the drive");
        assert!(films.iter().all(|f| f.files[0].missing_since.is_none()));
    });
    // It is back, with something new on it.
    t.file("Second/New (2020)/New (2020).mkv", b"zzzzz");
    until("the drive stays away", || {
        s.scan_library(w.lib.id).unwrap();
        all(&w, ItemKind::Movie).len() == 24
    })
    .unwrap();
    assert_eq!(w.probe.count(), 24, "nothing is read twice");
}

#[test]
fn songs_on_a_drive_that_hangs_while_tags_are_read_never_get_names_of_files() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let disk = w.roots[0].0.join("disk/30");
    let hangs = Arc::new(AtomicBool::new(false));
    let (dead, hang, set) = (disk.clone(), Arc::clone(&hangs), Arc::clone(&hangs));
    // It answers while the folders are listed and hangs from the hundredth song on.
    let s = scanner(&w, Duration::from_millis(300), move |n, _| {
        if n == 100 {
            set.store(true, Ordering::SeqCst);
        }
        Ok(())
    })
    .with_drives(vec![disk])
    .with_first_look(Arc::new(move |at| {
        while at == dead && hang.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }));
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(all(&w, ItemKind::Album).len(), 39);
    assert_eq!(all(&w, ItemKind::Track).len(), 390);
    hangs.store(false, Ordering::SeqCst);
    until("the drive stays away", || {
        s.scan_library(w.lib.id).unwrap();
        all(&w, ItemKind::Track).len() == 400
    })
    .unwrap();
    assert_eq!(all(&w, ItemKind::Album).len(), 40);
    assert_eq!(all(&w, ItemKind::Artist).len(), 20);
}

#[test]
fn a_song_that_could_not_be_read_once_gets_its_tags_with_the_next_scan() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    // One song takes too long, however often it is asked in this scan.
    let slow = Arc::new(AtomicBool::new(true));
    let now = Arc::clone(&slow);
    let s = scanner(&w, LONG, move |_, p| {
        if p.ends_with("07-03.mp3") && now.load(Ordering::SeqCst) {
            return Err(ProbeError::Io);
        }
        Ok(())
    });
    s.scan_library(w.lib.id).unwrap();
    slow.store(false, Ordering::SeqCst);
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(all(&w, ItemKind::Album).len(), 40);
    assert_eq!(all(&w, ItemKind::Artist).len(), 20);
    let titles = all(&w, ItemKind::Track);
    assert_eq!(titles.len(), 400);
    assert!(titles.iter().all(|t| t.title.starts_with("Song ")));
    let read = w.probe.count();
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(w.probe.count(), read, "read by now");
}

/// The whole collection gets a new album artist: that is one artist under another name, however
/// many steps its albums would make.
#[test]
fn an_artist_renamed_in_all_of_many_albums_stays_the_same_artist() {
    let w = World::new(LibraryKind::Music, 1);
    let write = |artist: &str, bytes: &[u8]| {
        for a in 0..40 {
            for n in 1..=5 {
                let name = format!("{a:02}-{n:02}.mp3");
                let t = tag(artist, &format!("Album {a:02}"), n);
                w.probe.tags.lock().unwrap().insert(name.clone(), t);
                w.roots[0].file(&format!("{a:02}/{name}"), bytes);
            }
        }
    };
    write("Beatles", b"x");
    let s = scanner(&w, LONG, |_, _| Ok(()));
    s.scan_library(w.lib.id).unwrap();
    let before = w.only(ItemKind::Artist);
    write("The Beatles", b"other");
    s.scan_library(w.lib.id).unwrap();
    let after = w.only(ItemKind::Artist);
    assert_eq!((after.id, after.title.as_str()), (before.id, "The Beatles"));
}

/// The lists that are kept for a while are told in between, but news come once.
#[test]
fn a_growing_library_is_announced_once() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let told: Arc<std::sync::Mutex<Vec<(usize, usize)>>> = Arc::default();
    struct Note(Arc<std::sync::Mutex<Vec<(usize, usize)>>>);
    impl EventSink for Note {
        fn emit(&self, e: Event) {
            if let Event::LibraryChanged { added, updated, .. } = e {
                self.0.lock().unwrap().push((added.len(), updated.len()));
            }
        }
    }
    let s = scanner(&w, LONG, |_, _| Ok(())).with_events(Arc::new(Note(Arc::clone(&told))));
    s.scan_library(w.lib.id).unwrap();
    let told = told.lock().unwrap();
    assert_eq!(told.iter().filter(|t| t.0 > 0).count(), 1, "{told:?}");
    assert_eq!(told.last().unwrap().0, 460);
    assert!(told.len() > 1 && told[..told.len() - 1].iter().all(|t| t.1 > 0));
}

/// Every song is there with the title of its tags, and nothing of the names of its file is left.
fn all_by_their_tags(w: &World) {
    let songs = all(w, ItemKind::Track);
    assert_eq!(songs.len(), 400);
    let bad = songs.iter().find(|t| !t.title.starts_with("Song "));
    assert!(bad.is_none(), "{bad:?}");
    assert_eq!(all(w, ItemKind::Album).len(), 40);
    assert_eq!(all(w, ItemKind::Artist).len(), 20);
}

/// What ffprobe says about a file that is not there or gives nothing: it ends with an error.
fn like_ffprobe(p: &Path) -> Result<(), ProbeError> {
    std::fs::read(p)
        .map(|_| ())
        .map_err(|_| ProbeError::Corrupt)
}

#[test]
fn songs_of_a_drive_that_is_unmounted_while_tags_are_read_get_their_tags_later() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let (disk, kept) = (w.roots[0].0.join("disk/30"), w.cache.0.join("kept"));
    let (from, to) = (disk.clone(), kept.clone());
    let s = scanner(&w, LONG, move |n, p| {
        if n == 100 {
            // The folder it was mounted on stays, and is empty.
            std::fs::rename(&from, &to).unwrap();
            std::fs::create_dir(&from).unwrap();
        }
        like_ffprobe(p)
    });
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(all(&w, ItemKind::Track).len(), 390);
    std::fs::remove_dir(&disk).unwrap();
    std::fs::rename(&kept, &disk).unwrap();
    s.scan_library(w.lib.id).unwrap();
    all_by_their_tags(&w);
}

#[test]
fn a_song_that_gives_an_error_while_it_is_read_gets_its_tags_later() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let song = w.roots[0].0.join("disk/30/30-05.mp3");
    let kept = w.cache.0.join("kept.mp3");
    let bad = Arc::new(AtomicBool::new(true));
    let (from, to, is_bad) = (song.clone(), kept.clone(), Arc::clone(&bad));
    let s = scanner(&w, LONG, move |n, p| {
        if n >= 100
            && is_bad.load(Ordering::SeqCst)
            && from.is_file()
            && std::fs::rename(&from, &to).is_ok()
        {
            // Opening a folder works, reading from it is an error.
            std::fs::create_dir(&from).unwrap();
        }
        like_ffprobe(p)
    });
    // However many scans the disk stays like this. Nobody sees it from the list of the files.
    for _ in 0..3 {
        s.scan_library(w.lib.id).unwrap();
        std::fs::remove_dir(&song).unwrap();
        std::fs::rename(&kept, &song).unwrap();
    }
    bad.store(false, Ordering::SeqCst);
    s.scan_library(w.lib.id).unwrap();
    all_by_their_tags(&w);
}

/// The folders of a drive answer, what is in them does not.
#[cfg(unix)]
#[test]
fn a_drive_whose_files_hang_is_asked_by_one_tool_at_a_time_only() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let disk = w.roots[0].0.join("disk/30");
    let songs: Vec<PathBuf> = (1..=10)
        .map(|n| disk.join(format!("30-{n:02}.mp3")))
        .collect();
    let asked = Arc::new(AtomicUsize::new(0));
    let hangs = Arc::new(AtomicBool::new(true));
    let (dead, all_dead, count, hang) = (
        disk.clone(),
        songs.clone(),
        Arc::clone(&asked),
        Arc::clone(&hangs),
    );
    let s = scanner(&w, Duration::from_millis(300), move |n, p| {
        if n == 100 {
            // Nobody writes into a pipe: who opens it waits.
            for f in &all_dead {
                std::fs::remove_file(f).unwrap();
            }
            let made = std::process::Command::new("mkfifo")
                .args(&all_dead)
                .status();
            assert!(made.unwrap().success());
        }
        if p.starts_with(&dead) && hang.load(Ordering::SeqCst) {
            count.fetch_add(1, Ordering::SeqCst);
            return Err(ProbeError::OverBudget);
        }
        Ok(())
    })
    .with_drives(vec![disk.clone()]);
    s.scan_library(w.lib.id).unwrap();
    let (first, there) = (asked.load(Ordering::SeqCst), all(&w, ItemKind::Track).len());
    // It is back: whoever waits gets an answer.
    hangs.store(false, Ordering::SeqCst);
    for f in &songs {
        let there = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(f)
            .unwrap();
        std::fs::remove_file(f).unwrap();
        std::fs::write(f, f.file_name().unwrap().as_encoded_bytes()).unwrap();
        drop(there);
    }
    assert!(
        (1..=2).contains(&first),
        "one for each of two threads: {first}"
    );
    assert_eq!(there, 390);
    until("the drive stays away", || {
        s.scan_library(w.lib.id).unwrap();
        all(&w, ItemKind::Track).len() == 400
    })
    .unwrap();
    all_by_their_tags(&w);
}

/// The path is part of the key of a second copy, and two paths can have the same words.
#[test]
fn a_third_copy_of_a_song_is_a_song_of_its_own_in_a_later_step_too() {
    let w = World::new(LibraryKind::Music, 1);
    let copy = |folder: &str| {
        for n in 1..=10 {
            let name = format!("{n:02}.mp3");
            song(&w, folder, &name, tag("Artist", "Album", n));
        }
    };
    copy("a");
    copy("b copy");
    for a in 0..12 {
        for n in 1..=10 {
            let t = tag("Other", &format!("Album {a:02}"), n);
            song(
                &w,
                &format!("b copy between {a:02}"),
                &format!("o{a:02}-{n:02}.mp3"),
                t,
            );
        }
    }
    copy("b-copy");
    let rep = scanner(&w, LONG, |_, _| Ok(()))
        .scan_library(w.lib.id)
        .unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let songs = all(&w, ItemKind::Track);
    assert_eq!(songs.len(), 150);
    assert!(songs.iter().all(|t| t.files.len() == 1));
    let keys: std::collections::HashSet<_> = songs.iter().map(|t| &t.content_key).collect();
    assert_eq!(keys.len(), 150);
}

/// New rules read every folder again: also then a step at a time, and a stop loses nothing.
#[test]
fn songs_that_are_only_read_again_go_in_steps_too() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    scanner(&w, LONG, |_, _| Ok(()))
        .scan_library(w.lib.id)
        .unwrap();
    let before: Vec<Id> = all(&w, ItemKind::Track).iter().map(|t| t.id).collect();
    LibraryRepo::set_scan_rules(&w.store, w.lib.id, 0).unwrap();
    let stop = Arc::new(StopWhen(
        OnceLock::new(),
        AtomicBool::new(false),
        |e: &Event| {
            let Event::ScanProgress { state, .. } = e else {
                return false;
            };
            matches!(state, ScanState::Parsing { done, .. } if *done >= 100)
        },
    ));
    let s = Arc::new(scanner(&w, LONG, |_, _| Ok(())).with_events(Arc::clone(&stop) as _));
    stop.0.set(Arc::downgrade(&s)).unwrap();
    assert!(s.scan_library(w.lib.id).unwrap().cancelled);
    let read = || {
        let dirs = DirRepo::list(&w.store, w.lib.id).unwrap();
        dirs.iter().filter(|d| d.fingerprint != 0).count()
    };
    let half = read();
    assert!((10..40).contains(&half), "{half} folders were read again");
    s.scan_library(w.lib.id).unwrap();
    assert!(read() >= 41);
    all_by_their_tags(&w);
    assert_eq!(
        all(&w, ItemKind::Track)
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        before
    );
    assert_eq!(w.probe.count(), 400, "the tags are known");
}

/// The next song after the stop has no tags yet: its folder must not count as read.
#[test]
fn a_stop_while_tags_are_read_stores_nothing_of_that_step() {
    let w = World::new(LibraryKind::Music, 1);
    collection(&w);
    let me: Arc<OnceLock<Weak<Scanner>>> = Arc::default();
    let at = Arc::clone(&me);
    // The first song of the second step.
    let s = Arc::new(scanner(&w, LONG, move |n, _| {
        if n == 61 {
            at.get().and_then(Weak::upgrade).unwrap().cancel();
        }
        Ok(())
    }));
    me.set(Arc::downgrade(&s)).unwrap();
    assert!(s.scan_library(w.lib.id).unwrap().cancelled);
    let half = all(&w, ItemKind::Track);
    assert_eq!(half.len(), 60);
    assert!(half.iter().all(|t| t.title.starts_with("Song ")));
    // Nor artists and albums named after folders.
    assert_eq!(all(&w, ItemKind::Album).len(), 6);
    assert_eq!(all(&w, ItemKind::Artist).len(), 3);
    let dirs = DirRepo::list(&w.store, w.lib.id).unwrap();
    let songs_in = |d: &&engine_domain::DirRow| {
        d.fingerprint != 0 && d.path.parent().is_some_and(|p| p.ends_with("disk"))
    };
    assert_eq!(dirs.iter().filter(songs_in).count(), 6);
}
