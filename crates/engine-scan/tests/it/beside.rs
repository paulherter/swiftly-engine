//! Pictures and NFO files beside the media: one that is new, gone or moved on with its folder has
//! its title filled again soon (real database, real scanner, stub probe).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_domain::{
    Id, ImageOwner, ImageRepo, ImageRow, ItemKind, LibraryKind, MetaPatch, MetaRepo,
};
use engine_scan::{Repos, ScanConfig, Scanner};

use crate::common::{StubProbe, Tmp};
use crate::keep::World;

/// When the titles were filled, and the time before which "a week ago" ends.
const FILLED: i64 = 1_000;

fn scanner(w: &World) -> Scanner {
    let mut cfg = ScanConfig::new(w.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    Scanner::new(
        Repos::from_one(Arc::new(w.store.clone())),
        Arc::<StubProbe>::clone(&w.probe) as _,
        cfg,
    )
    .with_meta(Arc::new(w.store.clone()))
}

/// Every title that is there counts as filled.
fn fill(w: &World) {
    for id in waiting(w) {
        MetaRepo::apply_meta(&w.store, id, MetaPatch::default(), FILLED).unwrap();
    }
    assert!(waiting(w).is_empty());
}

/// The titles the metadata job would take next.
fn waiting(w: &World) -> Vec<Id> {
    let kinds = ["movie", "series", "season", "episode", "album", "artist"];
    MetaRepo::pending_meta(&w.store, &kinds, FILLED - 1, 100).unwrap()
}

fn poster(w: &World, item: Id, path: &Path) {
    // As the metadata job names it.
    let tag = engine_meta::local::picture_tag(path, &std::fs::metadata(path).unwrap());
    ImageRepo::set(
        &w.store,
        ImageRow {
            id: item,
            owner: ImageOwner::Item,
            owner_id: item,
            kind: "primary".into(),
            idx: 0,
            source: "local".into(),
            path: path.to_string_lossy().into_owned(),
            width: None,
            height: None,
            blurhash: None,
            dominant_rgb: None,
            tag,
            fetched_at: 1,
        },
    )
    .unwrap();
}

/// A folder's time stands still for a moment on some file systems.
fn later(t: &Tmp, rel: &str, bytes: &[u8]) -> PathBuf {
    std::thread::sleep(std::time::Duration::from_millis(20));
    t.file(rel, bytes)
}

#[test]
fn a_poster_or_nfo_that_comes_later_is_read_soon() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    t.file("Alien (1979)/Alien (1979).mkv", b"yy");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let heat = |w: &World| {
        let films = w.live(ItemKind::Movie);
        films.iter().find(|m| m.title == "Heat").unwrap().id
    };
    fill(&w);
    for name in ["poster.jpg", "Heat (1995)-fanart.JPG", "movie.nfo"] {
        // Found by the event and, where none arrives, by the next full scan.
        for by_event in [true, false] {
            let f = later(t, &format!("Heat (1995)/{name}"), b"p");
            if by_event {
                s.scan_paths(std::slice::from_ref(&f)).unwrap();
            } else {
                s.scan_library(w.lib.id).unwrap();
            }
            assert_eq!(waiting(&w), [heat(&w)], "{name}, event: {by_event}");
            fill(&w);
            s.scan_library(w.lib.id).unwrap();
            assert!(waiting(&w).is_empty(), "{name} is taken once");
            std::fs::remove_file(&f).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            s.scan_library(w.lib.id).unwrap();
            fill(&w);
        }
    }
    // A subtitle says nothing about texts and pictures.
    let sub = later(t, "Heat (1995)/Heat (1995).de.srt", b"s");
    s.scan_paths(&[sub]).unwrap();
    s.scan_library(w.lib.id).unwrap();
    assert!(waiting(&w).is_empty());
}

#[test]
fn a_poster_written_over_in_place_is_read_again() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    let p = t.file("Heat (1995)/poster.jpg", b"old");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    fill(&w);
    std::fs::write(&p, b"new picture").unwrap();
    s.scan_paths(&[p]).unwrap();
    assert_eq!(waiting(&w), [w.only(ItemKind::Movie).id]);
}

/// Written over while nobody watched: neither an event nor the time of the folder tells of it.
#[test]
fn a_full_scan_finds_a_poster_that_was_written_over_in_place() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    let mut posters = Vec::new();
    for (n, name) in ["Heat (1995)", "Alien (1979)"].iter().enumerate() {
        t.file(&format!("{name}/{name}.mkv"), &vec![b'x'; n + 1]);
        posters.push(t.file(&format!("{name}/poster.jpg"), b"old"));
    }
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let film = |title: &str| {
        let films = w.live(ItemKind::Movie);
        films.into_iter().find(|m| m.title == title).unwrap()
    };
    for (title, p) in ["Heat", "Alien"].iter().zip(&posters) {
        poster(&w, film(title).id, p);
    }
    fill(&w);
    let before = (film("Heat"), film("Alien"));
    s.scan_library(w.lib.id).unwrap();
    assert!(waiting(&w).is_empty(), "nothing changed");
    assert_eq!(
        (film("Heat"), film("Alien")),
        before,
        "and nothing is written"
    );

    let folder = std::fs::metadata(posters[0].parent().unwrap()).unwrap();
    std::fs::write(&posters[0], b"new picture").unwrap();
    // Looking at size and time is enough: the picture need not even be readable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&posters[0], std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let now = std::fs::metadata(posters[0].parent().unwrap()).unwrap();
    assert_eq!(now.modified().unwrap(), folder.modified().unwrap());
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(waiting(&w), [before.0.id]);
    assert_eq!(film("Alien"), before.1);

    // The job was there and could not use it: not asked for at every scan.
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let later = later.duration_since(std::time::UNIX_EPOCH).unwrap();
    let later = i64::try_from(later.as_millis()).unwrap();
    MetaRepo::apply_meta(&w.store, before.0.id, MetaPatch::default(), later).unwrap();
    s.scan_library(w.lib.id).unwrap();
    assert!(waiting(&w).is_empty());
}

#[test]
fn a_picture_in_a_series_asks_only_for_whom_it_shows() {
    let w = World::new(LibraryKind::Shows, 1);
    let t = &w.roots[0];
    for e in 1..4 {
        t.file(&format!("Show (2001)/Season 1/Show - S01E0{e}.mkv"), b"x");
    }
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    fill(&w);
    let (series, season) = (w.only(ItemKind::Series).id, w.only(ItemKind::Season).id);
    let expect = |mut want: Vec<Id>| {
        let mut got = waiting(&w);
        got.sort();
        want.sort();
        assert_eq!(got, want);
        fill(&w);
    };
    later(t, "Show (2001)/poster.jpg", b"p");
    s.scan_library(w.lib.id).unwrap();
    expect(vec![series, season]);
    let second = w
        .live(ItemKind::Episode)
        .into_iter()
        .find(|e| e.numbers.and_then(|n| n.episode) == Some(2))
        .unwrap();
    later(t, "Show (2001)/Season 1/Show - S01E02-thumb.jpg", b"p");
    s.scan_library(w.lib.id).unwrap();
    expect(vec![second.id]);
}

#[test]
fn a_renamed_folder_does_not_keep_the_old_path_of_its_poster() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    let p = t.file("Heat (1995)/poster.jpg", b"p");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let id = w.only(ItemKind::Movie).id;
    poster(&w, id, &p);
    fill(&w);
    std::fs::rename(t.0.join("Heat (1995)"), t.0.join("Heat (1995) [4K]")).unwrap();
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(w.only(ItemKind::Movie).id, id);
    assert_eq!(waiting(&w), [id], "its picture is looked for again");
    let left = ImageRepo::list(&w.store, ImageOwner::Item, id).unwrap();
    assert!(left.is_empty(), "no picture that is not there: {left:?}");
}

#[test]
fn a_deleted_poster_makes_room_for_another_picture() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    let p = t.file("Heat (1995)/poster.jpg", b"p");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let id = w.only(ItemKind::Movie).id;
    poster(&w, id, &p);
    fill(&w);
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::remove_file(&p).unwrap();
    s.scan_library(w.lib.id).unwrap();
    assert_eq!(waiting(&w), [id]);
}

/// The folder of a second disk stays, empty, while the disk is away. Its pictures are not deleted.
#[test]
fn a_poster_on_a_drive_that_is_away_stays() {
    let w = World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("Second/Alien (1979)/Alien (1979).mkv", b"x");
    let alien = t.file("Second/Alien (1979)/poster.jpg", b"p");
    t.file("Second/Heat (1995).mkv", b"yy");
    let heat = t.file("Second/Heat (1995)-poster.jpg", b"p");
    t.file("Up (2009)/Up (2009).mkv", b"zzz");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let films = w.live(ItemKind::Movie);
    let id = |title: &str| films.iter().find(|m| m.title == title).unwrap().id;
    poster(&w, id("Alien"), &alien);
    poster(&w, id("Heat"), &heat);
    fill(&w);
    // What an earlier start learned: a test can not mount a disk.
    let disk = t.0.join("Second");
    let mounts = format!("{}\n", disk.display());
    std::fs::write(w.cache.0.join("mounts.txt"), mounts).unwrap();
    let kept = |when: &str| {
        for title in ["Alien", "Heat"] {
            let all = ImageRepo::list(&w.store, ImageOwner::Item, id(title)).unwrap();
            assert_eq!(all.len(), 1, "{title}, {when}");
        }
        assert!(waiting(&w).is_empty(), "{when}");
    };
    let away = Tmp::new("beside-away");
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::rename(&disk, away.0.join("disk")).unwrap();
    std::fs::create_dir(&disk).unwrap();
    for _ in 0..2 {
        s.scan_library(w.lib.id).unwrap();
        kept("the drive is away");
    }
    std::fs::remove_dir(&disk).unwrap();
    std::fs::rename(away.0.join("disk"), &disk).unwrap();
    s.scan_library(w.lib.id).unwrap();
    kept("and back");
}

/// A series lies on two drives, its poster on the one that is away as a whole.
#[test]
fn a_poster_in_a_library_folder_that_is_offline_stays() {
    let w = World::new(LibraryKind::Shows, 2);
    let (here, off) = (&w.roots[0], &w.roots[1]);
    here.file("Show (2001)/Season 1/Show - S01E01.mkv", b"x");
    off.file("Show (2001)/Season 2/Show - S02E01.mkv", b"yy");
    let p = off.file("Show (2001)/poster.jpg", b"p");
    let s = scanner(&w);
    s.scan_library(w.lib.id).unwrap();
    let series = w.only(ItemKind::Series).id;
    poster(&w, series, &p);
    fill(&w);
    let away = Tmp::new("beside-off");
    std::fs::rename(&off.0, away.0.join("disk")).unwrap();
    later(here, "Show (2001)/Season 1/Show - S01E02.mkv", b"zzz");
    s.scan_library(w.lib.id).unwrap();
    let left = ImageRepo::list(&w.store, ImageOwner::Item, series).unwrap();
    std::fs::rename(away.0.join("disk"), &off.0).unwrap();
    assert_eq!(left.len(), 1);
}
