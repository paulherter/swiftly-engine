#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Pipeline behaviour on small trees: ids, missing-marking, offline roots, broken files,
//! symlinks, junk, events, rescans (SCAN-xx of the lessons file).

use crate::common;

use std::collections::BTreeSet;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use common::*;
use engine_domain::{Event, Id, ItemKind, ItemRepo, LibraryKind, ScanState};

#[test]
fn movie_folder_becomes_one_movie_with_files() {
    let r = rig();
    let t = Tmp::new("movie");
    t.file(
        "Heat (1995)/Heat (1995) [Bluray-1080p][DTS 5.1][x264]-GRP.mkv",
        b"x",
    );
    t.file("Heat (1995)/Heat (1995).srt", b"1");
    t.file("Alien (1979)/Alien (1979).mkv", b"y");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let movies = items(&r, ItemKind::Movie);
    assert_eq!(movies.len(), 2);
    let heat = movies.iter().find(|m| m.title == "Heat").unwrap();
    assert_eq!(heat.year, Some(1995));
    assert_eq!(heat.files.len(), 1);
    assert_eq!(rep.stats.items_added, 2);
    assert_eq!(r.probe.count(), 2);
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
}

#[test]
fn series_season_episode_hierarchy() {
    let r = rig();
    let t = Tmp::new("series");
    t.file(
        "The Show (2010)/Season 1/The Show - S01E01 - Pilot.mkv",
        b"1",
    );
    t.file("The Show (2010)/Season 1/The Show - S01E02.mkv", b"2");
    t.file("The Show (2010)/Season 2/The Show - S02E01.avi", b"3");
    library(&r, LibraryKind::Shows, &[&t.0]);
    let lib = r.scanner.scan_all().remove(0).unwrap();
    assert!(lib.errors.is_empty(), "{:?}", lib.errors);
    assert_eq!(items(&r, ItemKind::Series).len(), 1);
    assert_eq!(items(&r, ItemKind::Season).len(), 2);
    let eps = items(&r, ItemKind::Episode);
    assert_eq!(eps.len(), 3);
    let series = items(&r, ItemKind::Series).remove(0);
    let seasons = items(&r, ItemKind::Season);
    assert!(seasons.iter().all(|s| s.parent_id == Some(series.id)));
    let pilot = eps.iter().find(|e| e.title == "Pilot").unwrap();
    assert_eq!(pilot.numbers.unwrap().episode, Some(1));
    assert!(
        eps.iter()
            .all(|e| seasons.iter().any(|s| Some(s.id) == e.parent_id))
    );
}

#[test]
fn music_hierarchy_is_built() {
    let r = rig();
    let t = Tmp::new("music");
    t.file("Artist A/Album One (2001)/01 - First.flac", b"1");
    t.file("Artist A/Album One (2001)/02 - Second.flac", b"2");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Artist).len(), 1);
    assert_eq!(items(&r, ItemKind::Album).len(), 1);
    assert_eq!(items(&r, ItemKind::Track).len(), 2);
}

#[test]
fn music_tags_beat_folder_names_and_survive_a_rescan() {
    use engine_domain::MusicTags;
    let r = rig();
    let t = Tmp::new("musictags");
    // Names say nothing useful: the tags carry artist, album, disc and track.
    let tag = |title: &str, disc: u32, track: u32| MusicTags {
        title: Some(title.into()),
        artist: Some("Guest".into()),
        album_artist: Some("The Band".into()),
        album: Some("Double".into()),
        disc: Some(disc),
        track: Some(track),
        year: Some(2004),
        genres: vec!["Rock".into()],
        ..MusicTags::default()
    };
    {
        let mut m = r.probe.tags.lock().unwrap();
        m.insert("a.flac".into(), tag("Second Disc Opener", 2, 1));
        m.insert("b.flac".into(), tag("First Disc Closer", 1, 9));
    }
    t.file("Misc/a.flac", b"1");
    t.file("Misc/b.flac", b"2");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let artists = items(&r, ItemKind::Artist);
    assert_eq!(artists.len(), 1);
    assert_eq!(artists[0].title, "The Band");
    let albums = items(&r, ItemKind::Album);
    assert_eq!((albums.len(), albums[0].title.as_str()), (1, "Double"));
    assert_eq!(albums[0].year, Some(2004));
    let check = |r: &Rig| {
        let tracks = items(r, ItemKind::Track);
        let by = |title: &str| {
            tracks
                .iter()
                .find(|x| x.title == title)
                .unwrap()
                .numbers
                .unwrap()
        };
        let (a, b) = (by("Second Disc Opener"), by("First Disc Closer"));
        assert_eq!((a.season, a.episode), (Some(2), Some(1)));
        assert_eq!((b.season, b.episode), (Some(1), Some(9)));
    };
    check(&r);
    // A new file in the folder: the old files are not read again, their stored tags still apply.
    let before = r.probe.count();
    r.probe
        .tags
        .lock()
        .unwrap()
        .insert("c.flac".into(), tag("Bonus", 2, 2));
    t.file("Misc/c.flac", b"3");
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), before + 1);
    assert_eq!(items(&r, ItemKind::Track).len(), 3);
    assert_eq!(items(&r, ItemKind::Album).len(), 1);
    check(&r);
}

#[test]
fn two_files_with_the_same_audio_are_two_tracks_before_and_after_a_retag() {
    use engine_domain::MusicTags;
    let r = rig();
    let t = Tmp::new("sameaudio");
    let tag = |title: &str, track: u32| MusicTags {
        title: Some(title.into()),
        album_artist: Some("The Band".into()),
        album: Some("Big Record".into()),
        track: Some(track),
        ..MusicTags::default()
    };
    let set = |copy: MusicTags| {
        let mut m = r.probe.tags.lock().unwrap();
        m.insert("01 One.flac".into(), tag("One", 1));
        m.insert("09 Copy.flac".into(), copy);
    };
    let tracks_now = || {
        let mut v: Vec<(String, Vec<String>)> = items(&r, ItemKind::Track)
            .into_iter()
            .map(|x| (x.title, x.files.into_iter().map(|f| f.name).collect()))
            .collect();
        v.sort();
        v
    };
    // The copy arrives with the very same tags: still its own track.
    set(tag("One", 1));
    t.file("Band/Big Record/01 One.flac", b"same audio");
    t.file("Band/Big Record/09 Copy.flac", b"same audio");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let one = |n: &str| (String::from("One"), vec![n.to_owned()]);
    assert_eq!(
        tracks_now(),
        [one("01 One.flac"), one("09 Copy.flac")],
        "two files, two tracks"
    );
    // Then the copy gets its own tags: both stay, each with its own file.
    set(tag("One Again", 9));
    t.file("Band/Big Record/09 Copy.flac", b"same audio, new tags");
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(
        tracks_now(),
        [
            one("01 One.flac"),
            ("One Again".to_owned(), vec!["09 Copy.flac".to_owned()])
        ]
    );
    // A third scan changes nothing.
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(tracks_now().len(), 2);
}

#[test]
fn musicbrainz_ids_from_file_tags_reach_artist_and_album() {
    use engine_domain::{MusicTags, Provider};
    let r = rig();
    let t = Tmp::new("mbtags");
    let tag = |title: &str, track: u32, ids: bool| MusicTags {
        title: Some(title.into()),
        album_artist: Some("The Band".into()),
        album: Some("Big Record".into()),
        track: Some(track),
        mb_album_artist_id: ids.then(|| "11111111-2222-3333-4444-555555555555".into()),
        mb_album_id: ids.then(|| "aaaaaaaa-2222-3333-4444-555555555555".into()),
        mb_release_group_id: ids.then(|| "bbbbbbbb-2222-3333-4444-555555555555".into()),
        ..MusicTags::default()
    };
    {
        let mut m = r.probe.tags.lock().unwrap();
        // The first file has no ids, the second has: the album still gets them.
        m.insert("a.flac".into(), tag("One", 1, false));
        m.insert("b.flac".into(), tag("Two", 2, true));
    }
    t.file("Misc/a.flac", b"1");
    t.file("Misc/b.flac", b"2");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let id_of_kind = |k: ItemKind| items(&r, k)[0].id;
    let ids = |k: ItemKind| r.items_by(id_of_kind(k)).provider_ids;
    assert!(ids(ItemKind::Artist).contains(&(
        Provider::MusicBrainzArtist,
        "11111111-2222-3333-4444-555555555555".into()
    )));
    let album = ids(ItemKind::Album);
    assert!(album.iter().any(|(p, _)| *p == Provider::MusicBrainzAlbum));
    assert!(
        album
            .iter()
            .any(|(p, _)| *p == Provider::MusicBrainzReleaseGroup)
    );
}

#[test]
fn compilation_without_album_artist_is_one_album_by_various_artists() {
    use engine_domain::MusicTags;
    let r = rig();
    let t = Tmp::new("va");
    for (i, who) in ["Ann", "Bob", "Cy"].iter().enumerate() {
        r.probe.tags.lock().unwrap().insert(
            format!("{i}.flac"),
            MusicTags {
                title: Some(format!("Song {i}")),
                artist: Some((*who).into()),
                album: Some("Hits".into()),
                track: Some(u32::try_from(i).unwrap() + 1),
                ..MusicTags::default()
            },
        );
        t.file(&format!("Hits/{i}.flac"), b"x");
    }
    // A solo album next door keeps its own artist; a flagged one-artist album is a compilation too.
    r.probe.tags.lock().unwrap().insert(
        "s.flac".into(),
        MusicTags {
            title: Some("Solo".into()),
            artist: Some("Dee".into()),
            album: Some("Own".into()),
            ..MusicTags::default()
        },
    );
    t.file("Own/s.flac", b"x");
    r.probe.tags.lock().unwrap().insert(
        "f.flac".into(),
        MusicTags {
            title: Some("Flagged".into()),
            artist: Some("Eve".into()),
            album: Some("Mixtape".into()),
            compilation: true,
            ..MusicTags::default()
        },
    );
    t.file("Mixtape/f.flac", b"x");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let albums = items(&r, ItemKind::Album);
    assert_eq!(albums.len(), 3);
    let artist_of = |album: &str| {
        let a = albums.iter().find(|a| a.title == album).unwrap();
        r.items_by(a.parent_id.unwrap()).title
    };
    assert_eq!(artist_of("Hits"), "Various Artists");
    assert_eq!(artist_of("Mixtape"), "Various Artists");
    assert_eq!(artist_of("Own"), "Dee");
    let hits = albums.iter().find(|a| a.title == "Hits").unwrap();
    let tracks: Vec<_> = items(&r, ItemKind::Track)
        .into_iter()
        .filter(|t| t.parent_id == Some(hits.id))
        .collect();
    assert_eq!(tracks.len(), 3);
}

#[test]
fn a_compilation_never_lends_its_track_artist_id_to_the_album_artist() {
    use engine_domain::{MusicTags, Provider};
    let r = rig();
    let t = Tmp::new("mbcompilation");
    let tag = MusicTags {
        title: Some("Song".into()),
        artist: Some("Guest Singer".into()),
        album_artist: Some("Various Artists".into()),
        album: Some("Hits".into()),
        track: Some(1),
        mb_artist_id: Some("11111111-2222-3333-4444-555555555555".into()),
        mb_album_artist_id: Some("89ad4ac3-39f7-470e-963a-56509c546377".into()),
        mb_track_id: Some("cccccccc-2222-3333-4444-555555555555".into()),
        ..MusicTags::default()
    };
    r.probe
        .tags
        .lock()
        .unwrap()
        .insert("a.flac".into(), tag.clone());
    // Same person as artist and album artist: the track artist id serves the artist item.
    let solo = MusicTags {
        title: Some("Solo".into()),
        artist: Some("Solo Act".into()),
        album_artist: Some("solo act".into()),
        album: Some("Own".into()),
        track: Some(1),
        mb_artist_id: Some("dddddddd-2222-3333-4444-555555555555".into()),
        ..MusicTags::default()
    };
    r.probe.tags.lock().unwrap().insert("b.flac".into(), solo);
    t.file("Misc/a.flac", b"1");
    t.file("Other/b.flac", b"2");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let ids_of = |kind: ItemKind, title: &str| {
        let row = items(&r, kind)
            .into_iter()
            .find(|x| x.title == title)
            .unwrap();
        r.items_by(row.id).provider_ids
    };
    let va = ids_of(ItemKind::Artist, "Various Artists");
    assert_eq!(
        va,
        [(
            Provider::MusicBrainzArtist,
            "89ad4ac3-39f7-470e-963a-56509c546377".into()
        )]
    );
    let solo_ids = ids_of(ItemKind::Artist, "solo act");
    assert!(
        solo_ids.contains(&(
            Provider::MusicBrainzArtist,
            "dddddddd-2222-3333-4444-555555555555".into()
        )),
        "{solo_ids:?}"
    );
    let album = ids_of(ItemKind::Album, "Hits");
    assert!(
        album.contains(&(
            Provider::MusicBrainzAlbumArtist,
            "89ad4ac3-39f7-470e-963a-56509c546377".into()
        )),
        "{album:?}"
    );
    let track = ids_of(ItemKind::Track, "Song");
    assert!(
        track.contains(&(
            Provider::MusicBrainzArtist,
            "11111111-2222-3333-4444-555555555555".into()
        )),
        "{track:?}"
    );
    assert!(
        track.contains(&(
            Provider::MusicBrainzTrack,
            "cccccccc-2222-3333-4444-555555555555".into()
        )),
        "{track:?}"
    );
}

#[test]
fn rename_keeps_the_ids_scan_04() {
    let r = rig();
    let t = Tmp::new("rename");
    let a = t.file("Heat (1995)/Heat (1995).mkv", b"movie bytes");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let id = id_of(&r, "Heat");
    let file_id = items(&r, ItemKind::Movie)[0].files[0].id;
    let b = t.0.join("Heat (1995)/Heat (1995) [Bluray-2160p].mkv");
    std::fs::rename(&a, &b).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let movies = items(&r, ItemKind::Movie);
    assert_eq!(movies.len(), 1, "no duplicate");
    assert_eq!(movies[0].id, id);
    assert_eq!(
        movies[0].files[0].id, file_id,
        "the file row moved, not copied"
    );
    assert!(movies[0].files[0].name.contains("2160p"));
    assert!(movies[0].missing_since.is_none());
    assert_eq!(rep.stats.items_added, 0);
    assert_eq!(r.probe.count(), 1, "a moved file is not probed again");
}

#[test]
fn folder_moved_between_series_folders_keeps_episode_ids_scan_05() {
    let r = rig();
    let t = Tmp::new("move");
    t.file("Serien/Show (2001)/Season 1/Show - S01E01.mkv", b"a");
    t.file("Serien/Show (2001)/Season 1/Show - S01E02.mkv", b"bb");
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let before: BTreeSet<_> = items(&r, ItemKind::Episode).iter().map(|e| e.id).collect();
    std::fs::create_dir_all(t.0.join("Serien2")).unwrap();
    std::fs::rename(
        t.0.join("Serien/Show (2001)"),
        t.0.join("Serien2/Show (2001)"),
    )
    .unwrap();
    r.scanner.scan_library(lib.id).unwrap();
    let eps = items(&r, ItemKind::Episode);
    let after: BTreeSet<_> = eps.iter().map(|e| e.id).collect();
    assert_eq!(before, after);
    assert!(eps.iter().all(|e| e.missing_since.is_none()));
    assert_eq!(items(&r, ItemKind::Series).len(), 1);
}

#[test]
fn deleted_file_is_marked_missing_never_deleted_and_comes_back() {
    let r = rig();
    let t = Tmp::new("missing");
    let f = t.file("Alien (1979)/Alien (1979).mkv", b"x");
    t.file("Heat (1995)/Heat (1995).mkv", b"y");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let id = id_of(&r, "Alien");
    std::fs::remove_file(&f).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.stats.missing, 1);
    let alien = r.items_by(id);
    assert!(alien.missing_since.is_some(), "marked missing");
    assert!(
        items(&r, ItemKind::Movie).iter().any(|m| m.id == id),
        "still in the repo"
    );
    assert!(
        r.repos
            .all_items()
            .iter()
            .find(|i| i.title == "Heat")
            .unwrap()
            .missing_since
            .is_none()
    );
    // comes back
    t.file("Alien (1979)/Alien (1979).mkv", b"x2");
    r.scanner.scan_library(lib.id).unwrap();
    let alien = r.items_by(id);
    assert!(alien.missing_since.is_none());
    assert_eq!(items(&r, ItemKind::Movie).len(), 2);
}

#[test]
fn emptied_series_marks_season_and_series_missing() {
    let r = rig();
    let t = Tmp::new("rollup");
    t.file("Show (2001)/Season 1/Show - S01E01.mkv", b"a");
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    std::fs::remove_dir_all(t.0.join("Show (2001)")).unwrap();
    std::fs::write(t.0.join("keep.txt"), b"k").unwrap();
    r.scanner.scan_library(lib.id).unwrap();
    for i in r.repos.all_items() {
        assert!(i.missing_since.is_some(), "{} should be missing", i.title);
    }
}

/// The roll-up must look at every descendant, not at the first page only: a series that loses
/// 1000 episodes but keeps one stays live.
#[test]
fn series_with_one_live_episode_behind_a_thousand_missing_stays_live() {
    let r = rig();
    let t = Tmp::new("rollup-page");
    for s in 1..=10u32 {
        for e in 1..=100u32 {
            t.file(
                &format!("Show (2001)/Season {s}/Show - S{s:02}E{e:03} - Aaa{s:02}{e:03}.mkv"),
                b"a",
            );
        }
    }
    t.file("Show (2001)/Season 11/Show - S11E01 - Zzz.mkv", b"z");
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Episode).len(), 1001);
    for s in 1..=10u32 {
        std::fs::remove_dir_all(t.0.join(format!("Show (2001)/Season {s}"))).unwrap();
    }
    r.scanner.scan_library(lib.id).unwrap();
    let series = items(&r, ItemKind::Series).remove(0);
    assert!(
        series.missing_since.is_none(),
        "the series still has a live episode"
    );
    let live = items(&r, ItemKind::Season)
        .into_iter()
        .filter(|s| s.missing_since.is_none())
        .count();
    assert_eq!(live, 1, "only Season 11 is live");
}

#[test]
fn two_scans_of_one_library_at_once_run_one_after_the_other_and_insert_nothing_twice() {
    let r = rig();
    let t = Tmp::new("twice");
    t.file("Alien (1979)/Alien (1979).mkv", b"x");
    t.file("Heat (1995)/Heat (1995).mkv", b"y");
    t.file("Show (2001)/Season 1/Show - S01E01.mkv", b"a");
    let lib = library(&r, LibraryKind::Mixed, &[&t.0]);
    // The watcher, an admin click and the boot scan can all ask for the same library at the
    // same moment; `Scanner::guard` serialises them. Both must finish (no deadlock).
    let reports: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..3)
            .map(|_| {
                let sc = Arc::clone(&r.scanner);
                s.spawn(move || sc.scan_library(lib.id).unwrap())
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(reports.len(), 3);
    assert_eq!(
        reports.iter().map(|r| r.stats.items_added).sum::<u64>(),
        reports.iter().map(|r| r.stats.items_added).max().unwrap(),
        "only the first scan adds items, the later ones find them unchanged: {reports:?}"
    );
    assert_eq!(items(&r, ItemKind::Movie).len(), 2, "no duplicate movie");
    assert_eq!(items(&r, ItemKind::Series).len(), 1, "no duplicate series");
    assert_eq!(
        items(&r, ItemKind::Episode).len(),
        1,
        "no duplicate episode"
    );
    for m in items(&r, ItemKind::Movie) {
        assert_eq!(m.files.len(), 1, "one file row per movie: {m:?}");
    }
    assert_eq!(r.probe.count(), 3, "every file probed once");
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
}

#[test]
fn a_subfolder_that_can_not_be_read_keeps_its_items_scan_01() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig();
    let t = Tmp::new("unreadable-dir");
    t.file("Alien (1979)/Alien (1979).mkv", b"x");
    t.file("Heat (1995)/Heat (1995).mkv", b"y");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let ids: BTreeSet<_> = r.repos.all_items().iter().map(|i| i.id).collect();
    // A share mounted below the root that went away mid-way looks like this: the root still
    // lists the folder, but the folder itself can not be read.
    let dir = t.0.join("Alien (1979)");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&dir).is_ok() {
        // root (or a filesystem without permissions): the case can not be made here
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let rep = r.scanner.scan_library(lib.id).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(rep.stats.missing, 0, "{rep:?}");
    let alien = r.items_by(id_of(&r, "Alien"));
    assert!(
        alien.missing_since.is_none(),
        "an unreadable folder is not a deleted one"
    );
    assert!(alien.files[0].missing_since.is_none());
    // readable again: same ids, nothing duplicated
    r.scanner.scan_library(lib.id).unwrap();
    let now: BTreeSet<_> = r.repos.all_items().iter().map(|i| i.id).collect();
    assert_eq!(ids, now);
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
}

#[test]
fn offline_root_deletes_and_marks_nothing_scan_01() {
    let r = rig();
    let t = Tmp::new("offline");
    t.file("Alien (1979)/Alien (1979).mkv", b"x");
    t.file("Heat (1995)/Heat (1995).mkv", b"y");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let ids: BTreeSet<_> = r.repos.all_items().iter().map(|i| i.id).collect();

    // 1: the mount is an empty folder (an unmounted share)
    let away = t.0.with_file_name(format!(
        "{}-away",
        t.0.file_name().unwrap().to_string_lossy()
    ));
    std::fs::rename(&t.0, &away).unwrap();
    std::fs::create_dir(&t.0).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.offline);
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
    assert_eq!(r.repos.all_items().len(), ids.len());

    // 2: the folder does not exist at all
    std::fs::remove_dir(&t.0).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.offline);
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
    let l = engine_domain::LibraryRepo::get(&r.repos, lib.id).unwrap();
    assert_eq!(l.state, ScanState::Offline);

    // back online: same ids, still alive, no duplicates
    std::fs::rename(&away, &t.0).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(!rep.offline);
    let now: BTreeSet<_> = r.repos.all_items().iter().map(|i| i.id).collect();
    assert_eq!(ids, now);
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
}

#[test]
fn a_broken_file_never_stops_the_scan_scan_24() {
    let r = rig();
    let t = Tmp::new("broken");
    t.file("A (2001)/A (2001).mkv", b"1");
    t.file("Broken (2002)/Broken (2002) broken.mkv", b"2");
    t.file("C (2003)/C (2003).mkv", b"3");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(
        items(&r, ItemKind::Movie).len(),
        3,
        "all titles exist by name"
    );
    assert_eq!(rep.stats.unreadable, 1);
    assert_eq!(rep.stats.tier1_ok, 2);
    let broken = items(&r, ItemKind::Movie)
        .into_iter()
        .find(|m| m.title.starts_with("Broken"))
        .unwrap();
    assert!(broken.files[0].unreadable_since.is_some());
    // MED-16: not retried until size/mtime change
    let calls = r.probe.count();
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), calls);
    r.scanner.scan_paths(&[t.0.join("Broken (2002)")]).unwrap();
    assert_eq!(r.probe.count(), calls);
    // a changed file is probed again
    t.file("Broken (2002)/Broken (2002) broken.mkv", b"22222");
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), calls + 1);
}

#[test]
fn symlinks_outside_the_root_are_skipped_scan_23() {
    let r = rig();
    let t = Tmp::new("links");
    let outside = Tmp::new("outside");
    outside.file("Secret (2000)/Secret (2000).mkv", b"s");
    outside.file("passwd.mkv", b"p");
    t.file("Real (2001)/Real (2001).mkv", b"r");
    symlink(outside.0.join("Secret (2000)"), t.0.join("Secret (2000)")).unwrap();
    symlink(
        outside.0.join("passwd.mkv"),
        t.0.join("Real (2001)/Escape (2002).mkv"),
    )
    .unwrap();
    // a link inside the root is fine, a loop must not hang
    symlink(t.0.join("Real (2001)"), t.0.join("Alias")).unwrap();
    symlink(&t.0, t.0.join("Real (2001)/loop")).unwrap();
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let titles: Vec<String> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert_eq!(titles, vec!["Real".to_owned()], "{titles:?}");
    assert!(rep.skipped_symlinks >= 2, "{}", rep.skipped_symlinks);
    for f in r.repos.all_files() {
        assert!(
            r.repos
                .all_dirs()
                .iter()
                .any(|d| d.id == f.dir_id && d.path.starts_with(&t.0))
        );
    }
}

#[test]
fn junk_is_skipped() {
    let r = rig();
    let t = Tmp::new("junk");
    t.file("Real (2001)/Real (2001).mkv", b"r");
    t.file(".recycle/Gone (2000)/Gone (2000).mkv", b"g");
    t.file(".downloads/Part (2000)/Part (2000).mkv", b"g");
    t.file("@eaDir/x/Syn (2000).mkv", b"g");
    t.file(".hidden/H (2000)/H (2000).mkv", b"g");
    t.file("Ign (2005)/.ignore", b"");
    t.file("Ign (2005)/Ign (2005).mkv", b"g");
    t.file("Part (2006)/.ignore", b"*.sample.mkv\nskip*\n");
    t.file("Part (2006)/Part (2006).mkv", b"p");
    t.file("Part (2006)/skip me.mkv", b"g");
    t.file("Link (2007)/Link (2007).strm", b"http://evil");
    t.file("Real (2001)/Real (2001).mkv.part", b"g");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let mut titles: Vec<String> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|m| m.title)
        .collect();
    titles.sort();
    assert_eq!(titles, vec!["Part", "Real"]);
}

#[test]
fn rescan_of_an_unchanged_library_probes_and_writes_nothing_scan_27() {
    let r = rig();
    let t = Tmp::new("rescan");
    for i in 0..30 {
        t.file(
            &format!("Film {i} (200{}) /Film {i} (200{}).mkv", i % 10, i % 10),
            b"x",
        );
    }
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let calls = r.probe.count();
    let revs = |r: &Rig| {
        r.repos
            .all_items()
            .iter()
            .map(|i| i.rev)
            .collect::<Vec<_>>()
    };
    let before = revs(&r);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), calls);
    assert_eq!(rep.stats.items_added + rep.stats.items_updated, 0);
    assert_eq!(revs(&r), before, "no item was touched");
    // one new file: only it is probed
    t.file("Film New (2020)/Film New (2020).mkv", b"n");
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), calls + 1);
}

#[test]
fn replaced_file_keeps_id_and_is_probed_again_scan_06() {
    let r = rig();
    let t = Tmp::new("replace");
    t.file("Heat (1995)/Heat (1995).mkv", b"old");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let id = id_of(&r, "Heat");
    t.file("Heat (1995)/Heat (1995).mkv", b"new and longer");
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(id_of(&r, "Heat"), id);
    assert_eq!(items(&r, ItemKind::Movie).len(), 1);
    assert_eq!(r.probe.count(), 2);
}

#[test]
fn same_episode_in_two_roots_is_one_episode_two_files_scan_10() {
    let r = rig();
    let a = Tmp::new("rootA");
    let b = Tmp::new("rootB");
    a.file("Show (2001)/Season 1/Show - S01E01.mkv", b"a");
    b.file("Show (2001)/Season 1/Show - S01E01.mkv", b"bb");
    let lib = library(&r, LibraryKind::Shows, &[&a.0, &b.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let eps = items(&r, ItemKind::Episode);
    assert_eq!(eps.len(), 1);
    assert_eq!(eps[0].files.len(), 2);
    assert_eq!(r.repos.all_dirs().len(), 6, "one dir row per folder");
}

#[test]
fn events_searchable_once_before_done() {
    let r = rig();
    let t = Tmp::new("events");
    for i in 0..5 {
        t.file(&format!("F{i} (2000)/F{i} (2000).mkv"), b"x");
    }
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let ev = r.events.events();
    let progress: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            Event::ScanProgress {
                state, searchable, ..
            } => Some((state.clone(), *searchable)),
            _ => None,
        })
        .collect();
    let first_searchable = progress.iter().position(|(_, s)| *s).unwrap();
    assert!(
        progress[..first_searchable]
            .iter()
            .all(|(s, _)| !matches!(s, ScanState::Probing { .. } | ScanState::Done { .. }))
    );
    assert!(matches!(progress.last().unwrap().0, ScanState::Done { .. }));
    assert!(progress[first_searchable..].iter().all(|(_, s)| *s));
    for w in progress.windows(2) {
        assert!(
            engine_scan::legal_transition(&w[0].0, &w[1].0),
            "{:?} -> {:?}",
            w[0].0,
            w[1].0
        );
    }
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::LibraryChanged { added, .. } if added.len() == 5))
    );
}

#[test]
fn scan_paths_only_touches_what_changed_and_handles_gone_paths() {
    let r = rig();
    let t = Tmp::new("paths");
    t.file("A (2001)/A (2001).mkv", b"a");
    t.file("B (2002)/B (2002).mkv", b"b");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let calls = r.probe.count();
    let new = t.file("C (2003)/C (2003).mkv", b"c");
    let reps = r.scanner.scan_paths(&[new]).unwrap();
    assert_eq!(reps.len(), 1);
    assert_eq!(items(&r, ItemKind::Movie).len(), 3);
    assert_eq!(r.probe.count(), calls + 1);
    // a path outside every root does nothing
    assert!(
        r.scanner
            .scan_paths(&[std::env::temp_dir().join("elsewhere")])
            .unwrap()
            .is_empty()
    );
    // SCAN-16: the folder is gone; the parent is scanned, its files go missing
    std::fs::remove_dir_all(t.0.join("B (2002)")).unwrap();
    r.scanner.scan_paths(&[t.0.join("B (2002)")]).unwrap();
    assert!(
        r.repos
            .all_items()
            .iter()
            .find(|i| i.title == "B")
            .unwrap()
            .missing_since
            .is_some()
    );
    assert!(
        r.repos
            .all_items()
            .iter()
            .find(|i| i.title == "A")
            .unwrap()
            .missing_since
            .is_none()
    );
    // SCAN-17: an event inside a junk folder starts nothing
    let junk = t.file(".recycle/x.mkv", b"j");
    assert!(r.scanner.scan_paths(&[junk]).unwrap().is_empty());
}

#[test]
fn deleted_library_is_skipped_by_scan_all_scan_03() {
    let r = rig();
    let t = Tmp::new("dellib");
    t.file("A (2001)/A (2001).mkv", b"a");
    let t2 = Tmp::new("dellib2");
    t2.file("B (2001)/B (2001).mkv", b"a");
    let l1 = library(&r, LibraryKind::Movies, &[&t.0]);
    library(&r, LibraryKind::Movies, &[&t2.0]);
    engine_domain::LibraryRepo::delete(&r.repos, l1.id).unwrap();
    let out = r.scanner.scan_all();
    assert_eq!(out.len(), 1);
    assert!(out[0].is_ok());
    assert!(r.scanner.scan_library(l1.id).is_err());
}

#[test]
fn watcher_finds_new_files_and_polling_is_the_fallback() {
    use std::time::{Duration, Instant};
    // events path
    {
        let r = rig();
        let t = Tmp::new("watch");
        t.file("A (2001)/A (2001).mkv", b"a");
        let lib = library(&r, LibraryKind::Movies, &[&t.0]);
        r.scanner.scan_library(lib.id).unwrap();
        let sc = std::sync::Arc::new(engine_scan::Scanner::new(
            engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
            std::sync::Arc::<StubProbe>::clone(&r.probe),
            {
                let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
                c.stable_interval = Duration::ZERO;
                c.debounce = Duration::from_millis(300);
                c.poll_interval = Duration::from_secs(3600);
                c
            },
        ));
        let h = sc.watch();
        std::thread::sleep(Duration::from_millis(500));
        t.file("B (2002)/B (2002).mkv", b"b");
        let end = Instant::now() + Duration::from_secs(15);
        while items(&r, ItemKind::Movie).len() < 2 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(
            items(&r, ItemKind::Movie).len(),
            2,
            "health: {:?}",
            h.health()
        );
        assert_eq!(h.health(), engine_scan::WatchHealth::Watching);
    }
    // polling only: events are debounced for an hour, the periodic rescan still finds it
    {
        let r = rig();
        let t = Tmp::new("poll");
        t.file("A (2001)/A (2001).mkv", b"a");
        let lib = library(&r, LibraryKind::Movies, &[&t.0]);
        let sc = std::sync::Arc::new(engine_scan::Scanner::new(
            engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
            std::sync::Arc::<StubProbe>::clone(&r.probe),
            {
                let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
                c.stable_interval = Duration::ZERO;
                c.debounce = Duration::from_secs(3600);
                c.poll_interval = Duration::from_millis(400);
                c
            },
        ));
        let _ = lib;
        let h = sc.watch();
        let end = Instant::now() + Duration::from_secs(15);
        while items(&r, ItemKind::Movie).is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(items(&r, ItemKind::Movie).len(), 1);
        drop(h);
    }
}

/// No event comes a second time: what came while the disk with the database was full is read once there is room.
#[test]
fn a_film_that_comes_while_the_disk_is_full_is_read_once_there_is_room() {
    use std::time::{Duration, Instant};
    let w = crate::keep::World::new(LibraryKind::Movies, 1);
    let t = &w.roots[0];
    t.file("A (2001)/A (2001).mkv", b"a");
    w.scan();
    let pages = |sql: &'static str| {
        let done = w.store.db().write_blocking(move |tx| {
            tx.conn()
                .query_row(sql, [], |r| r.get::<_, i64>(0))
                .map_err(engine_db::sql::map_sql)
        });
        done.unwrap();
    };
    let films = || {
        let n = w.store.db().read_blocking(|c| {
            c.query_row("SELECT count(*) FROM item WHERE kind = 'movie'", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_err(engine_db::sql::map_sql)
        });
        n.unwrap()
    };
    let mut c = engine_scan::ScanConfig::new(w.cache.0.clone());
    c.stable_interval = Duration::ZERO;
    c.debounce = Duration::from_millis(300);
    c.poll_interval = Duration::from_secs(3600);
    let sc = std::sync::Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(w.store.clone())),
        std::sync::Arc::<StubProbe>::clone(&w.probe),
        c,
    ));
    let _h = sc.watch();
    std::thread::sleep(Duration::from_millis(500));
    pages("PRAGMA max_page_count = 1"); // not one page more than there are
    for n in 0..300 {
        t.file(&format!("B{n} (2002)/B{n} (2002).mkv"), b"b");
    }
    std::thread::sleep(Duration::from_secs(4));
    assert!(films() < 301, "the disk was not full");
    pages("PRAGMA max_page_count = 1000000");
    let end = Instant::now() + Duration::from_secs(60);
    while films() < 301 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(films(), 301);
}

#[test]
fn a_library_with_watching_off_ignores_file_events_but_its_neighbour_does_not() {
    use std::time::{Duration, Instant};
    let r = rig();
    let off = Tmp::new("watch-off");
    let on = Tmp::new("watch-on");
    off.file("A (2001)/A (2001).mkv", b"a");
    on.file("C (2003)/C (2003).mkv", b"c");
    let lib_off = library(&r, LibraryKind::Movies, &[&off.0]);
    let lib_on = library(&r, LibraryKind::Movies, &[&on.0]);
    r.scanner.scan_library(lib_off.id).unwrap();
    r.scanner.scan_library(lib_on.id).unwrap();
    engine_domain::LibraryRepo::set_options(
        &r.repos,
        lib_off.id,
        None,
        None,
        engine_domain::LibraryOptions {
            watch: false,
            ..Default::default()
        },
    )
    .unwrap();
    let sc = std::sync::Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
        std::sync::Arc::<StubProbe>::clone(&r.probe),
        {
            let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
            c.stable_interval = Duration::ZERO;
            c.debounce = Duration::from_millis(300);
            c.poll_interval = Duration::from_secs(3600);
            c
        },
    ));
    let h = sc.watch();
    std::thread::sleep(Duration::from_millis(500));
    off.file("B (2002)/B (2002).mkv", b"b");
    on.file("D (2004)/D (2004).mkv", b"d");
    // The neighbour's new file shows up; by then the other library had its chance too.
    let end = Instant::now() + Duration::from_secs(15);
    while items(&r, ItemKind::Movie).len() < 3 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
    }
    let titles: Vec<String> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|i| i.title)
        .collect();
    assert!(titles.iter().any(|t| t.starts_with('D')), "{titles:?}");
    assert!(!titles.iter().any(|t| t.starts_with('B')), "{titles:?}");
    drop(h);
}

trait ItemById {
    fn items_by(&self, id: engine_domain::Id) -> engine_domain::ItemRow;
}
impl ItemById for Rig {
    fn items_by(&self, id: engine_domain::Id) -> engine_domain::ItemRow {
        ItemRepo::by_id(&self.repos, id).unwrap().unwrap()
    }
}

#[test]
fn unusable_ignore_file_keeps_the_items_and_reports() {
    let r = rig();
    let t = Tmp::new("badignore");
    t.file("A (2001)/A (2001).mkv", b"a");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    t.file("A (2001)/.ignore", &[0xFF, 0xFE, 0x00]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(
        rep.errors.iter().any(|e| e.contains("not valid UTF-8")),
        "{:?}",
        rep.errors
    );
    let a = r
        .repos
        .all_items()
        .into_iter()
        .find(|i| i.title == "A")
        .unwrap();
    assert!(a.missing_since.is_none());
}

/// SEC-23: a file swapped for a symlink out of the root between walk and probe is not probed.
#[test]
fn file_swapped_for_an_outside_symlink_is_not_probed() {
    use engine_domain::{EventSink, HeaderProbe};
    struct Swap(std::path::PathBuf, std::path::PathBuf);
    impl EventSink for Swap {
        fn emit(&self, e: Event) {
            if matches!(
                e,
                Event::ScanProgress {
                    state: ScanState::Probing { done: 0, .. },
                    ..
                }
            ) {
                std::fs::remove_file(&self.0).unwrap();
                std::os::unix::fs::symlink(&self.1, &self.0).unwrap();
            }
        }
    }
    let r = rig();
    let t = Tmp::new("swap");
    let outside = Tmp::new("swapout");
    let secret = outside.file("secret.mkv", b"s");
    let f = t.file("A (2001)/A (2001).mkv", b"a");
    let sc = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
        std::sync::Arc::<StubProbe>::clone(&r.probe) as std::sync::Arc<dyn HeaderProbe>,
        {
            let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
            c.stable_interval = std::time::Duration::ZERO;
            c
        },
    )
    .with_events(std::sync::Arc::new(Swap(f, secret)));
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = sc.scan_library(lib.id).unwrap();
    assert_eq!(r.probe.count(), 0);
    assert_eq!(rep.stats.unreadable, 1);
}

#[test]
fn a_still_growing_file_waits_until_stable_scan_15() {
    let r = rig();
    let t = Tmp::new("grow");
    t.file("Old (2000)/Old (2000).mkv", b"x");
    let grow = t.file("New (2001)/New (2001).mkv", b"1");
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.stable_window = std::time::Duration::from_secs(60);
    cfg.stable_interval = std::time::Duration::from_millis(400);
    let sc = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
        std::sync::Arc::<StubProbe>::clone(&r.probe)
            as std::sync::Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    );
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    // a writer keeps appending while the scan waits
    let g = grow.clone();
    let writer = std::thread::spawn(move || {
        for _ in 0..6 {
            std::thread::sleep(std::time::Duration::from_millis(80));
            let mut f = std::fs::OpenOptions::new().append(true).open(&g).unwrap();
            std::io::Write::write_all(&mut f, b"more").unwrap();
        }
    });
    sc.scan_library(lib.id).unwrap();
    writer.join().unwrap();
    let titles: Vec<String> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|m| m.title)
        .collect();
    assert_eq!(titles, vec!["Old"], "the growing file is deferred");
    // quiet now: the next scan takes it
    sc.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Movie).len(), 2);
    // and a growing KNOWN file is not marked missing meanwhile
    let writer = std::thread::spawn({
        let g = grow.clone();
        move || {
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(80));
                let mut f = std::fs::OpenOptions::new().append(true).open(&g).unwrap();
                std::io::Write::write_all(&mut f, b"more").unwrap();
            }
        }
    });
    sc.scan_library(lib.id).unwrap();
    writer.join().unwrap();
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
}

/// What somebody still decides on is not in the library, comes as soon as it is free, and a known file held for a while is
/// not missing.
#[test]
fn a_held_back_song_stays_out_until_it_is_free() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let r = rig();
    let t = Tmp::new("held");
    t.file("Radiohead/Album/01 Wanted.flac", b"x");
    t.file("Radiohead/Album/02 Extra.flac", b"x");
    let hold = std::sync::Arc::new(AtomicBool::new(true));
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    let flag = std::sync::Arc::clone(&hold);
    let sc = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
        std::sync::Arc::<StubProbe>::clone(&r.probe)
            as std::sync::Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    )
    .with_held_back(std::sync::Arc::new(move |p| {
        flag.load(Ordering::SeqCst) && p.ends_with("02 Extra.flac")
    }));
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    sc.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Track).len(), 1);
    sc.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Track).len(), 1);
    hold.store(false, Ordering::SeqCst);
    sc.scan_library(lib.id).unwrap();
    assert_eq!(
        items(&r, ItemKind::Track).len(),
        2,
        "the folder is read again"
    );
    hold.store(true, Ordering::SeqCst);
    sc.scan_library(lib.id).unwrap();
    let all = r.repos.all_items();
    assert!(all.iter().all(|i| i.missing_since.is_none()));
}

/// SEC-25: a root that is `/`, contains the cache dir or lies inside it is refused.
#[test]
fn dangerous_roots_are_refused_sec_25() {
    let r = rig();
    let inside_cache = r.cache.file("sub/A (2000)/A (2000).mkv", b"x");
    let l1 = library(
        &r,
        LibraryKind::Movies,
        &[inside_cache.parent().unwrap().parent().unwrap()],
    );
    let rep = r.scanner.scan_library(l1.id).unwrap();
    assert!(
        rep.offline && r.repos.all_items().is_empty(),
        "{:?}",
        rep.errors
    );
    let l2 = library(&r, LibraryKind::Movies, &[r.cache.0.parent().unwrap()]);
    assert!(r.scanner.scan_library(l2.id).unwrap().offline);
    let l3 = library(&r, LibraryKind::Movies, &[std::path::Path::new("/")]);
    assert!(r.scanner.scan_library(l3.id).unwrap().offline);
}

/// Mirrors the NAS "Test" folder: movies and shows side by side under different nesting.
fn mixed_tree(t: &Tmp) {
    t.file("Gemischt/Movies/Heat (1995)/Heat (1995).mkv", b"1");
    t.file("Gemischt/Movies/Heat (1995)/Heat (1995).srt", b"1");
    t.file("Gemischt/Shows/Dark/Season 1/Dark - S01E01.mkv", b"2");
    t.file("Gemischt/Shows/Dark/Season 1/Dark - S01E02.mkv", b"3");
    t.file("Videothek/Alien (1979)/Alien (1979).mkv", b"4");
    t.file("Videothek/Alien (1979)/Alien (1979)-trailer.mkv", b"5");
    t.file("Serienabend/Lost (2004)/Lost (2004) S01E01.mkv", b"6");
    t.file("Serienabend/Lost (2004)/Lost (2004) S01E02.mkv", b"7");
}

#[test]
fn mixed_library_keeps_movies_and_shows_scan_mixed() {
    let r = rig();
    let t = Tmp::new("mixed");
    mixed_tree(&t);
    let lib = library(&r, LibraryKind::Mixed, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let mut movies: Vec<_> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|m| m.title)
        .collect();
    movies.sort();
    assert_eq!(movies, ["Alien", "Heat"]);
    let mut series: Vec<_> = items(&r, ItemKind::Series)
        .into_iter()
        .map(|m| m.title)
        .collect();
    series.sort();
    assert_eq!(series, ["Dark", "Lost"]);
    assert_eq!(items(&r, ItemKind::Episode).len(), 4);
}

#[test]
fn changing_the_kind_reads_every_folder_again_scan_mixed() {
    let r = rig();
    let t = Tmp::new("mixed-kind");
    mixed_tree(&t);
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    assert!(items(&r, ItemKind::Movie).is_empty(), "shows drop movies");
    engine_domain::LibraryRepo::set_kind(&r.repos, lib.id, LibraryKind::Mixed).unwrap();
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(items(&r, ItemKind::Movie).len(), 2);
    assert_eq!(items(&r, ItemKind::Series).len(), 2);
}

#[test]
fn a_library_read_under_older_rules_is_read_again_by_its_next_scan() {
    let r = rig();
    let t = Tmp::new("rules");
    t.file(
        "The Show (2010)/Season 1/The Show - S01E01 - Pilot.mkv",
        b"1",
    );
    let lib = library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let rules = |r: &Rig| {
        engine_domain::LibraryRepo::get(&r.repos, lib.id)
            .unwrap()
            .scan_rule_version
    };
    assert_eq!(rules(&r), engine_scan::SCAN_RULES);
    // Unchanged library, same rules: nothing is touched.
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.stats.items_added + rep.stats.items_updated, 0);
    // The old state: a database from before the rules were counted.
    engine_domain::LibraryRepo::set_scan_rules(&r.repos, lib.id, 0).unwrap();
    let before = r.probe.count();
    r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(rules(&r), engine_scan::SCAN_RULES);
    assert!(
        r.probe.count() >= before,
        "every folder was parsed again, files are not probed twice"
    );
    assert_eq!(items(&r, ItemKind::Episode).len(), 1);
}

/// LAB-1: a slow probe pass of one library must not keep another library's items out of the
/// listing. At the very first probe call (whichever library goes first) both libraries are listed.
#[test]
fn scan_all_lists_every_library_before_any_probe_pass() {
    use engine_domain::{HeaderProbe, ProbeBudget, ProbeError, Tier1Info};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    struct Watching {
        repos: engine_testkit::FakeRepos,
        /// (movies, episodes) listed at the first probe call.
        first: Mutex<Option<(usize, usize)>>,
    }
    impl HeaderProbe for Watching {
        fn probe_with_chapters(
            &self,
            path: &std::path::Path,
            budget: engine_domain::ProbeBudget,
        ) -> Result<
            (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
            engine_domain::ProbeError,
        > {
            Ok((self.probe(path, budget)?, Vec::new()))
        }

        fn probe(&self, _p: &Path, _b: ProbeBudget) -> Result<Tier1Info, ProbeError> {
            let all = self.repos.all_items();
            let count = |k| all.iter().filter(|i| i.kind == k).count();
            self.first
                .lock()
                .unwrap()
                .get_or_insert((count(ItemKind::Movie), count(ItemKind::Episode)));
            Ok(Tier1Info {
                container: "mkv".into(),
                duration_ms: Some(1),
                bitrate: None,
                streams: Vec::new(),
                tags: None,
            })
        }
    }

    let r = rig();
    let probe = Arc::new(Watching {
        repos: r.repos.clone(),
        first: Mutex::new(None),
    });
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = std::time::Duration::ZERO;
    let scanner = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
        Arc::clone(&probe) as Arc<dyn HeaderProbe>,
        cfg,
    );
    let movies = Tmp::new("lab1-movies");
    movies.file("Heat (1995)/Heat (1995).mkv", b"x");
    movies.file("Alien (1979)/Alien (1979).mkv", b"y");
    let shows = Tmp::new("lab1-shows");
    shows.file("The Show (2010)/Season 1/The Show - S01E01.mkv", b"1");
    shows.file("The Show (2010)/Season 1/The Show - S01E02.mkv", b"2");
    library(&r, LibraryKind::Movies, &[&movies.0]);
    library(&r, LibraryKind::Shows, &[&shows.0]);
    let reports = scanner.scan_all();
    assert!(reports.iter().all(Result::is_ok));
    assert_eq!(items(&r, ItemKind::Episode).len(), 2);
    assert_eq!(
        *probe.first.lock().unwrap(),
        Some((2, 2)),
        "a library was still unlisted when the first file was probed"
    );
}

/// LAB-1: two series with the same title and different years stay two series.
#[test]
fn same_title_series_with_different_years_stay_apart() {
    let r = rig();
    let t = Tmp::new("lab1-twin");
    t.file(
        "The Blind Notebook (1982)/Season 01/The Blind Notebook (1982) S01E01 Pilot.mkv",
        b"1",
    );
    t.file(
        "The Blind Notebook (1982)/Season 01/The Blind Notebook (1982) S01E05 Cold Cabin.mkv",
        b"2",
    );
    t.file(
        "The Blind Notebook (2009)/Season 1/The Blind Notebook (2009) S01E01 Pilot.mkv",
        b"3",
    );
    t.file(
        "The Blind Notebook (2009)/Season 1/The Blind Notebook (2009) S01E02 Pale Compass.mkv",
        b"4",
    );
    library(&r, LibraryKind::Shows, &[&t.0]);
    r.scanner.scan_all();
    let series = items(&r, ItemKind::Series);
    let mut years: Vec<_> = series.iter().map(|s| s.year).collect();
    years.sort();
    assert_eq!(years, vec![Some(1982), Some(2009)], "{series:?}");
    assert_eq!(items(&r, ItemKind::Episode).len(), 4);
}

#[test]
fn alternate_versions_in_one_folder_are_one_movie_with_two_files_scan_2() {
    let r = rig();
    let t = Tmp::new("versions");
    t.file("Movie (2020)/Movie (2020) - 1080p.mkv", b"a");
    t.file("Movie (2020)/Movie (2020) - Director's Cut.mkv", b"bb");
    t.file("Flat (2019) - 720p.mkv", b"c");
    t.file("Flat (2019) - Extended Edition.mkv", b"dd");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let movies = items(&r, ItemKind::Movie);
    // `720p` is a quality tag, not a label; the grouping is what counts for the flat pair.
    for (title, labels) in [
        ("Movie", vec!["1080p", "Director's Cut"]),
        ("Flat", vec!["Extended"]),
    ] {
        let m: Vec<_> = movies.iter().filter(|m| m.title == title).collect();
        assert_eq!(m.len(), 1, "{title}: one item: {movies:?}");
        let mut got: Vec<String> = m[0]
            .files
            .iter()
            .filter_map(|f| f.version_label.clone())
            .collect();
        got.sort();
        let mut want: Vec<String> = labels.iter().map(|s| (*s).to_owned()).collect();
        want.sort();
        assert_eq!(m[0].files.len(), 2, "{title}: two files");
        assert_eq!(got, want, "{title}");
    }
    assert_eq!(movies.len(), 2);
}

/// `has_lyrics` of a track comes from the scan: a sidecar (`.lrc`, `.elrc`, `.txt` with the
/// file's stem) in the folder listing or lyrics in the tags. A sidecar added or removed later is
/// caught by the path scan the watcher runs (the walk lists sidecars, so the folder fingerprint
/// changes); no file is opened when a list is built.
#[test]
fn lyric_sidecars_and_embedded_lyrics_set_has_lyrics_also_when_added_later() {
    use engine_domain::MusicTags;
    let r = rig();
    let t = Tmp::new("lyrics");
    {
        let mut m = r.probe.tags.lock().unwrap();
        m.insert(
            "02 Two.flac".into(),
            MusicTags {
                lyrics: Some("[00:01.00]Embedded".into()),
                ..MusicTags::default()
            },
        );
        m.insert(
            "04 Four.flac".into(),
            MusicTags {
                lyrics: Some("   \n".into()),
                ..MusicTags::default()
            },
        );
    }
    t.file("Band/Album/01 One.flac", b"1");
    t.file("Band/Album/01 One.lrc", b"[00:01.00]Side");
    t.file("Band/Album/02 Two.flac", b"2");
    t.file("Band/Album/03 Three.flac", b"3");
    t.file("Band/Album/04 Four.flac", b"4");
    t.file("Band/Album/Other.txt", b"a readme, not lyrics of a track");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let tracks = items(&r, ItemKind::Track);
    assert_eq!(tracks.len(), 4, "a sidecar is never an item: {tracks:?}");
    let ids: Vec<Id> = tracks.iter().map(|x| x.id).collect();
    let flagged = |r: &Rig| -> Vec<String> {
        let set = ItemRepo::tracks_with_lyrics(&r.repos, &ids).unwrap();
        let mut v: Vec<String> = tracks
            .iter()
            .filter(|x| set.contains(&x.id))
            .map(|x| x.title.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(flagged(&r), ["One", "Two"]);
    // A sidecar written later (the watcher reports the `.txt` path) marks its track.
    let later = t.file("Band/Album/03 Three.txt", b"Plain words");
    r.scanner.scan_paths(std::slice::from_ref(&later)).unwrap();
    assert_eq!(flagged(&r), ["One", "Three", "Two"]);
    // Removed again: the flag goes.
    std::fs::remove_file(&later).unwrap();
    r.scanner.scan_paths(&[later]).unwrap();
    assert_eq!(flagged(&r), ["One", "Two"]);
}

#[test]
fn dvd_folder_is_one_movie_with_the_main_title_set() {
    let r = rig();
    let t = Tmp::new("dvd");
    let vts = "Heat (1995)/VIDEO_TS";
    t.file(&format!("{vts}/VIDEO_TS.IFO"), b"i");
    t.file(&format!("{vts}/VIDEO_TS.VOB"), &[0u8; 50]);
    t.file(&format!("{vts}/VTS_01_0.IFO"), b"i");
    t.file(&format!("{vts}/VTS_01_0.VOB"), &[0u8; 40]);
    t.file(&format!("{vts}/VTS_01_2.VOB"), &[0u8; 300]);
    t.file(&format!("{vts}/VTS_01_1.VOB"), &[0u8; 900]);
    // A smaller title set (the extras): not part of the movie.
    t.file(&format!("{vts}/VTS_02_1.VOB"), &[0u8; 200]);
    t.file(&format!("{vts}/VTS_01_0.BUP"), b"b");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let movies = items(&r, ItemKind::Movie);
    assert_eq!(movies.len(), 1, "{movies:?}");
    assert_eq!(movies[0].title, "Heat");
    assert_eq!(movies[0].year, Some(1995));
    let mut files: Vec<_> = movies[0]
        .files
        .iter()
        .map(|f| (f.part_no, f.name.clone()))
        .collect();
    files.sort();
    assert_eq!(
        files,
        vec![
            (Some(1), "VTS_01_1.VOB".to_owned()),
            (Some(2), "VTS_01_2.VOB".to_owned())
        ]
    );
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(rep.unmatched, 0);
}

#[test]
fn bdmv_folder_is_one_movie_not_forty() {
    let r = rig();
    let t = Tmp::new("bdmv");
    let st = "Heat (1995)/BDMV/STREAM";
    t.file("Heat (1995)/BDMV/index.bdmv", b"i");
    t.file("Heat (1995)/BDMV/PLAYLIST/00000.mpls", b"p");
    t.file(&format!("{st}/00000.m2ts"), &[0u8; 100]);
    t.file(&format!("{st}/00001.m2ts"), &[0u8; 900]);
    t.file(&format!("{st}/00002.m2ts"), &[0u8; 300]);
    t.file(&format!("{st}/00003.m2ts"), &[0u8; 20]);
    t.file(&format!("{st}/00004.m2ts"), &[0u8; 20]);
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let movies = items(&r, ItemKind::Movie);
    assert_eq!(movies.len(), 1, "{movies:?}");
    assert_eq!(movies[0].title, "Heat");
    assert_eq!(movies[0].year, Some(1995));
    let files: Vec<_> = movies[0].files.iter().map(|f| f.name.clone()).collect();
    assert_eq!(files, vec!["00001.m2ts".to_owned()]);
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(rep.unmatched, 0);
}

#[test]
fn unread_files_are_counted_per_class_with_a_sentence() {
    let r = rig();
    let t = Tmp::new("unread");
    t.file("Heat (1995)/Heat (1995).mkv", b"x");
    t.file("Disc (2001)/Disc (2001).iso", b"i");
    t.file("Other/Disc (2002).ISO", b"i");
    t.file("Strm (2003)/Strm (2003).strm", b"http://example.invalid/");
    t.file("Heat (1995)/notes.txt", b"t");
    t.file("Stray/VTS_01_1.vob", b"v");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    let get = |ext: &str| {
        rep.stats
            .unread
            .iter()
            .find(|c| c.ext == ext)
            .map(|c| c.count)
    };
    assert_eq!(get("iso"), Some(2));
    assert_eq!(get("strm"), Some(1));
    assert_eq!(get("vob"), Some(1));
    assert_eq!(get("txt"), None);
    let text = engine_domain::unread_summary(&rep.stats.unread).unwrap();
    assert_eq!(
        text,
        "4 Dateien nicht gelesen: 2 × .iso (Disc-Abbild, kommt später), \
         1 × .strm (aus Sicherheitsgründen aus), 1 × .vob (DVD-Teil ohne VIDEO_TS-Ordner)"
    );
    // It is stored with the state: the library row carries it after the scan.
    use engine_domain::LibraryRepo;
    let stored = r.repos.get(lib.id).unwrap();
    assert!(
        matches!(&stored.state, ScanState::Done { stats } if stats.unread == rep.stats.unread),
        "{:?}",
        stored.state
    );
}

/// A guest on one track ("A feat. B") does not turn an album by A into a compilation: only the
/// primary artists count. Three different primaries still do.
#[test]
fn a_feat_guest_does_not_make_an_album_various_artists() {
    use engine_domain::MusicTags;
    let r = rig();
    let t = Tmp::new("feat");
    let put = |dir: &str, i: usize, artist: &str| {
        r.probe.tags.lock().unwrap().insert(
            format!("{dir}{i}.flac"),
            MusicTags {
                title: Some(format!("Song {i}")),
                artist: Some(artist.into()),
                album: Some(dir.into()),
                track: Some(u32::try_from(i).unwrap() + 1),
                ..MusicTags::default()
            },
        );
        t.file(&format!("{dir}/{dir}{i}.flac"), b"x");
    };
    put("Solo", 0, "Aya");
    put("Solo", 1, "Aya feat. Bo");
    put("Solo", 2, "Aya (ft. Cy & Di)");
    put("Mix", 0, "Ann feat. Zed");
    put("Mix", 1, "Bob");
    put("Mix", 2, "Cy with Ann");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let albums = items(&r, ItemKind::Album);
    let artist_of = |album: &str| {
        let a = albums.iter().find(|a| a.title == album).unwrap();
        r.items_by(a.parent_id.unwrap()).title
    };
    assert_eq!(artist_of("Solo"), "Aya");
    assert_eq!(artist_of("Mix"), "Various Artists");
}

/// The wizard or an import changes the type of a library boot is reading right now: what this scan
/// stored was read as the old type, and its fingerprints must not keep the next one from looking.
#[test]
fn a_type_changed_while_the_scan_runs_still_counts() {
    use engine_domain::{EventSink, HeaderProbe, LibraryRepo};
    struct Change(engine_testkit::FakeRepos, std::sync::atomic::AtomicBool);
    impl EventSink for Change {
        fn emit(&self, e: Event) {
            if let Event::ScanProgress {
                state: ScanState::Walking { .. },
                ..
            } = e
                && !self.1.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                let lib = LibraryRepo::list(&self.0).unwrap().remove(0);
                self.0.set_kind(lib.id, LibraryKind::Shows).unwrap();
            }
        }
    }
    let r = rig();
    let t = Tmp::new("retype");
    t.file("The Show/The Show - S01E01.mkv", b"1");
    let sc = engine_scan::Scanner::new(
        engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
        Arc::<StubProbe>::clone(&r.probe) as Arc<dyn HeaderProbe>,
        {
            let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
            c.stable_interval = std::time::Duration::ZERO;
            c
        },
    )
    .with_events(Arc::new(Change(r.repos.clone(), false.into())));
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    sc.scan_library(lib.id).unwrap();
    let live = |k| {
        items(&r, k)
            .into_iter()
            .filter(|i| i.missing_since.is_none())
            .count()
    };
    assert_eq!((live(ItemKind::Episode), live(ItemKind::Movie)), (1, 0));
    assert!(matches!(
        LibraryRepo::get(&r.repos, lib.id).unwrap().state,
        ScanState::Done { .. }
    ));
}

/// Every file takes a while, like ffprobe on a big collection.
struct SlowProbe(StubProbe);

impl engine_domain::HeaderProbe for SlowProbe {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.0.probe(path, budget)
    }
}

const MANY: usize = 300;

/// A film library of [`MANY`] files that takes seconds to probe, and its scanner.
fn slow_rig(t: &Tmp) -> (Rig, Arc<SlowProbe>, engine_domain::Library) {
    let mut r = rig();
    let probe = Arc::new(SlowProbe(StubProbe::default()));
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.probe_threads = 2;
    cfg.stable_interval = std::time::Duration::ZERO;
    r.scanner = Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
        Arc::clone(&probe) as Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    ));
    for n in 0..MANY {
        t.file(&format!("Film {n} (2000)/Film {n} (2000).mkv"), b"x");
    }
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    (r, probe, lib)
}

fn until(what: &str, ok: impl Fn() -> bool) {
    for _ in 0..1000 {
        if ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("{what} never came");
}

/// Somebody took a library over while the first scan of a large one goes on: it does not have to
/// wait until every file of that one has been opened.
#[test]
fn a_library_somebody_asks_for_is_read_while_another_is_probed() {
    let (t, t2) = (Tmp::new("big"), Tmp::new("asked"));
    let (r, probe, _) = slow_rig(&t);
    t2.file("Heat (1995)/Heat (1995).mkv", b"x");
    let boot = Arc::clone(&r.scanner);
    let boot = std::thread::spawn(move || boot.scan_all());
    until("the probe pass", || probe.0.count() > 0);
    let asked = library(&r, LibraryKind::Movies, &[&t2.0]);
    let sc = Arc::clone(&r.scanner);
    let mine = std::thread::spawn(move || sc.scan_library(asked.id));
    until("the asked library", || {
        r.repos.all_items().iter().any(|i| i.title == "Heat")
    });
    assert!(
        probe.0.count() < MANY,
        "it waited for all {} files",
        probe.0.count()
    );
    let rep = mine.join().unwrap().unwrap();
    assert_eq!((rep.library, rep.stats.items_added), (Some(asked.id), 1));
    // The large one is finished all the same, each file once.
    let all = boot.join().unwrap();
    assert!(all.iter().all(Result::is_ok), "{all:?}");
    assert_eq!(probe.0.count(), MANY + 1);
}

/// The library went away (left out by the import) while it was read: no more files are opened.
#[test]
fn a_deleted_library_is_not_read_on() {
    let t = Tmp::new("deleted");
    let (r, probe, lib) = slow_rig(&t);
    let sc = Arc::clone(&r.scanner);
    let scan = std::thread::spawn(move || sc.scan_library(lib.id));
    until("the probe pass", || probe.0.count() > 0);
    engine_domain::LibraryRepo::delete(&r.repos, lib.id).unwrap();
    assert!(matches!(
        scan.join().unwrap(),
        Err(engine_domain::EngineError::NotFound)
    ));
    assert!(probe.0.count() < MANY / 2, "{} files", probe.0.count());
}

/// A library around the folder of another one reads the rest: no title is there twice. When the
/// inner library goes, its folder belongs to the outer one again.
#[test]
fn a_folder_belongs_to_the_innermost_library() {
    let t = Tmp::new("nested");
    let r = rig();
    t.file("films/Heat (1995)/Heat (1995).mkv", b"x");
    t.file("more/Alien (1979)/Alien (1979).mkv", b"x");
    let films = t.0.join("films");
    let inner = library(&r, LibraryKind::Movies, &[&films]);
    let outer = library(&r, LibraryKind::Movies, &[&t.0]);
    let of = |id: Id| {
        let mut n: Vec<String> = items(&r, ItemKind::Movie)
            .into_iter()
            .filter(|i| i.library_id == id && i.missing_since.is_none())
            .map(|i| i.title)
            .collect();
        n.sort();
        n
    };
    r.scanner.scan_all();
    assert_eq!(of(outer.id), ["Alien"]);
    assert_eq!(of(inner.id), ["Heat"]);
    // The watcher's way.
    t.file("films/Dune (2021)/Dune (2021).mkv", b"x");
    r.scanner.scan_paths(&[films.join("Dune (2021)")]).unwrap();
    assert_eq!(of(outer.id), ["Alien"]);
    assert_eq!(of(inner.id), ["Dune", "Heat"]);
    engine_domain::LibraryRepo::delete(&r.repos, inner.id).unwrap();
    r.scanner.scan_library(outer.id).unwrap();
    assert_eq!(of(outer.id), ["Alien", "Dune", "Heat"]);
}

/// A folder that was closed when its own library went away is read by nobody, neither in a whole
/// scan nor when the watcher sees something in it.
#[test]
fn a_closed_folder_stays_out_of_the_library_around_it() {
    let t = Tmp::new("closed");
    let r = rig();
    t.file("privat/Heat (1995)/Heat (1995).mkv", b"x");
    t.file("Alien (1979)/Alien (1979).mkv", b"x");
    let closed = t.0.join("privat");
    r.repos.close_folder(closed.clone());
    let l = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(l.id).unwrap();
    t.file("privat/Dune (2021)/Dune (2021).mkv", b"x");
    r.scanner.scan_paths(&[closed.join("Dune (2021)")]).unwrap();
    let got: Vec<String> = items(&r, ItemKind::Movie)
        .into_iter()
        .map(|i| i.title)
        .collect();
    assert_eq!(got, ["Alien"]);
}

/// The music requests gather a finished album in `.swiftly-…` and then rename the folder.
#[test]
fn an_album_in_a_hidden_folder_is_seen_only_after_it_got_its_name() {
    use std::time::{Duration, Instant};
    let r = rig();
    let t = Tmp::new("handover");
    t.file("Swiftly Import/Known/01 Known.flac", b"k");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let mut c = engine_scan::ScanConfig::new(r.cache.0.clone());
    c.stable_interval = Duration::ZERO;
    c.debounce = Duration::from_millis(300);
    c.poll_interval = Duration::from_secs(3600);
    let sc = std::sync::Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(std::sync::Arc::new(r.repos.clone())),
        std::sync::Arc::<StubProbe>::clone(&r.probe),
        c,
    ));
    let h = sc.watch();
    std::thread::sleep(Duration::from_millis(500));
    let wait = |n: usize| {
        let end = Instant::now() + Duration::from_secs(15);
        while items(&r, ItemKind::Track).len() < n && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
        items(&r, ItemKind::Track).len()
    };
    let hidden = "Swiftly Import/.swiftly-0123456789abcdef";
    t.file(&format!("{hidden}/01 One.flac"), b"1");
    t.file(&format!("{hidden}/02 Two.flac"), b"2");
    // The watcher has seen both by the time it finds this one.
    std::thread::sleep(Duration::from_millis(400));
    t.file("Swiftly Import/Other/01 Other.flac", b"o");
    assert_eq!(wait(2), 2);
    r.scanner.scan_library(lib.id).unwrap();
    r.scanner
        .scan_paths(&[t.0.join("Swiftly Import"), t.0.join(hidden)])
        .unwrap();
    assert_eq!(items(&r, ItemKind::Track).len(), 2, "no scan enters it");
    std::fs::rename(t.0.join(hidden), t.0.join("Swiftly Import/Album")).unwrap();
    assert_eq!(wait(4), 4, "the watcher finds the album: {:?}", h.health());
}

/// Panics on the first file named `boom`, like a parser that meets a file nobody thought of.
struct PanicsOnce(StubProbe, std::sync::atomic::AtomicBool);

impl engine_domain::HeaderProbe for PanicsOnce {
    fn probe_with_chapters(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<
        (engine_domain::Tier1Info, engine_domain::ports::ChapterMarks),
        engine_domain::ProbeError,
    > {
        Ok((self.probe(path, budget)?, Vec::new()))
    }

    fn probe(
        &self,
        path: &std::path::Path,
        budget: engine_domain::ProbeBudget,
    ) -> Result<engine_domain::Tier1Info, engine_domain::ProbeError> {
        use std::sync::atomic::Ordering;
        if path.to_string_lossy().contains("boom") && !self.1.swap(true, Ordering::SeqCst) {
            panic!("a file nobody thought of");
        }
        self.0.probe(path, budget)
    }
}

/// One panic in a scan must not end the watching of all folders until the next restart.
#[test]
fn new_files_are_still_found_after_a_scan_panicked() {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let r = rig();
    let t = Tmp::new("watch-panic");
    let _lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let probe = Arc::new(PanicsOnce(StubProbe::default(), false.into()));
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.debounce = Duration::from_millis(100);
    cfg.poll_interval = Duration::from_millis(400);
    let sc = Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
        Arc::clone(&probe) as Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    ));
    let h = sc.watch();
    t.file("boom (2001)/boom (2001).mkv", b"a");
    until("the panic", || probe.1.load(Ordering::SeqCst));
    std::thread::sleep(Duration::from_millis(500));
    t.file("Heat (1995)/Heat (1995).mkv", b"b");
    until("the film after the panic", || {
        items(&r, ItemKind::Movie).iter().any(|i| i.title == "Heat")
    });
    assert!(
        !matches!(h.health(), engine_scan::WatchHealth::Failed { .. }),
        "{:?}",
        h.health()
    );
}

/// What changed while the watcher was down sent its event to nobody. Without a look at the start
/// such a film would stay away until the next scheduled scan.
#[test]
fn a_file_that_came_while_the_watcher_was_down_is_found() {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let r = rig();
    let t = Tmp::new("watch-gap");
    let _lib = library(&r, LibraryKind::Movies, &[&t.0]);
    let probe = Arc::new(PanicsOnce(StubProbe::default(), false.into()));
    let mut cfg = engine_scan::ScanConfig::new(r.cache.0.clone());
    cfg.stable_interval = Duration::ZERO;
    cfg.debounce = Duration::from_millis(100);
    // Longer than the test: only events and the look at the start count.
    cfg.poll_interval = Duration::from_secs(3600);
    let sc = Arc::new(engine_scan::Scanner::new(
        engine_scan::Repos::from_one(Arc::new(r.repos.clone())),
        Arc::clone(&probe) as Arc<dyn engine_domain::HeaderProbe>,
        cfg,
    ));
    let _h = sc.watch();
    // The watcher needs a moment to register the folder: new files until one is noticed.
    let n = std::cell::Cell::new(0);
    until("the panic", || {
        if n.get() % 100 == 0 {
            t.file(
                &format!("boom {0} (2001)/boom {0} (2001).mkv", n.get()),
                b"a",
            );
        }
        n.set(n.get() + 1);
        probe.1.load(Ordering::SeqCst)
    });
    // The watcher waits a second before it starts again.
    t.file("Heat (1995)/Heat (1995).mkv", b"b");
    until("the film from the gap", || {
        items(&r, ItemKind::Movie).iter().any(|i| i.title == "Heat")
    });
}

/// The folder lists its files, but asking for one of them gives an error that is not "gone" (a
/// share that fails half way through a folder). A name too long for the file system stands in for
/// that error here: like EIO or ESTALE it says nothing about the film.
#[test]
fn a_file_the_disk_gives_no_answer_about_is_not_missing() {
    let r = rig();
    let t = Tmp::new("half-read");
    let film = t.file(".store/heat.mkv", b"x");
    t.file("Alien (1979)/Alien (1979).mkv", b"y");
    let dir = t.0.join("Heat (1995)");
    std::fs::create_dir(&dir).unwrap();
    let link = dir.join("Heat (1995).mkv");
    symlink(&film, &link).unwrap();
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    let heat = id_of(&r, "Heat");

    std::fs::remove_file(&link).unwrap();
    symlink(t.0.join("x".repeat(300)), &link).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.stats.missing, 0, "{rep:?}");
    assert!(r.items_by(heat).missing_since.is_none());

    // A link that points to nothing is a file that is gone, as before.
    std::fs::remove_file(&link).unwrap();
    symlink(t.0.join("nowhere.mkv"), &link).unwrap();
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!(rep.stats.missing, 1, "{rep:?}");
}

/// Windows leaves its files in every folder it shows, and an import that came while the disk was away
/// lies in the bare mount point.
#[test]
fn a_mount_point_with_only_windows_files_or_an_import_is_offline() {
    let r = rig();
    let t = Tmp::new("offline-import");
    let song = t.file("Artist/Album/01 One.flac", b"y");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    std::fs::remove_file(&song).unwrap();
    std::fs::remove_dir_all(t.0.join("Artist")).unwrap();
    t.file("Thumbs.db", b"1");
    t.file("DESKTOP.INI", b"1");
    assert!(r.scanner.scan_library(lib.id).unwrap().offline);
    t.file("Swiftly Import/Album/01 Two.flac", b"z");
    assert!(r.scanner.scan_library(lib.id).unwrap().offline);
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
    // The disk is back.
    t.file("Artist/Album/01 One.flac", b"y");
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(!rep.offline);
    assert_eq!(items(&r, ItemKind::Track).len(), 2);
}

/// Before an album is put into a library: a new library may be empty, a known one may not.
#[test]
fn a_known_library_with_an_empty_folder_is_not_ready_for_an_import() {
    let r = rig();
    let t = Tmp::new("ready");
    let _lib = library(&r, LibraryKind::Music, &[&t.0]);
    let import = t.0.join("Swiftly Import");
    assert!(r.scanner.reachable(&import), "a new library");
    let song = t.file("Artist/Album/01 One.flac", b"y");
    let _ = r.scanner.scan_all();
    assert!(r.scanner.reachable(&import));
    std::fs::remove_file(&song).unwrap();
    std::fs::remove_dir_all(t.0.join("Artist")).unwrap();
    assert!(!r.scanner.reachable(&import), "the disk is away");
    std::fs::remove_dir(&t.0).unwrap();
    assert!(!r.scanner.reachable(&import), "the folder too");
    assert!(r.scanner.reachable(std::path::Path::new("/elsewhere")));
}

/// Somebody starts with an empty folder: its own row in the database is no content that is away.
#[test]
fn a_scanned_library_that_never_held_anything_is_ready_for_the_first_import() {
    let r = rig();
    let t = Tmp::new("ready-first");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    let import = t.0.join("Swiftly Import");
    for _ in 0..2 {
        assert!(!r.scanner.scan_library(lib.id).unwrap().offline);
        assert!(r.scanner.reachable(&import), "empty, and it always was");
    }
    t.file("Swiftly Import/Album/01 One.flac", b"y");
    assert!(!r.scanner.scan_library(lib.id).unwrap().offline);
    assert_eq!(items(&r, ItemKind::Track).len(), 1);
}

/// Files that lay in the library folder itself, without any folder, are content too.
#[test]
fn a_library_of_loose_files_with_an_empty_folder_is_away() {
    let r = rig();
    let t = Tmp::new("ready-loose");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    let song = t.file("01 One.flac", b"y");
    assert!(!r.scanner.scan_library(lib.id).unwrap().offline);
    std::fs::remove_file(&song).unwrap();
    assert!(!r.scanner.reachable(&t.0.join("Swiftly Import")));
    assert!(r.scanner.scan_library(lib.id).unwrap().offline);
}

/// Somebody has no other music than what was imported here.
#[test]
fn a_music_library_of_imports_alone_is_not_offline() {
    let r = rig();
    let t = Tmp::new("only-import");
    t.file("Swiftly Import/Album/01 One.flac", b"y");
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    for n in 1..=2 {
        t.file(&format!("Swiftly Import/Album {n}/01 Two.flac"), b"z");
        assert!(!r.scanner.scan_library(lib.id).unwrap().offline);
        assert_eq!(items(&r, ItemKind::Track).len(), n + 1);
    }
}

/// What a scan could not see it says: the nightly deleting and the warning of the server need it.
#[test]
fn only_a_scan_that_saw_everything_counts_as_a_whole_one() {
    let r = rig();
    let (a, b) = (Tmp::new("whole-a"), Tmp::new("whole-b"));
    let film = a.file("Heat (1995)/Heat (1995).mkv", b"y");
    b.file("Alien (1979)/Alien (1979).mkv", b"z");
    let lib = library(&r, LibraryKind::Movies, &[&a.0, &b.0]);
    let stats = |rep: engine_scan::ScanReport| (rep.stats.offline_roots, rep.stats.whole_at);
    let (off, whole) = stats(r.scanner.scan_library(lib.id).unwrap());
    assert_eq!(off, 0);
    assert!(whole.is_some());
    // A few paths say nothing about the rest: the word of the whole scan stays.
    r.scanner.scan_paths(&[film]).unwrap();
    let ScanState::Done { stats: s } = engine_domain::LibraryRepo::get(&r.repos, lib.id)
        .unwrap()
        .state
    else {
        panic!("not done");
    };
    assert_eq!((s.offline_roots, s.whole_at), (0, whole));
    // One of the two folders is away.
    std::fs::remove_dir_all(&b.0).unwrap();
    assert_eq!(stats(r.scanner.scan_library(lib.id).unwrap()), (1, None));
}

/// The folder of an unmounted share is not always bare: a file manager or a NAS left its own
/// hidden files there.
#[test]
fn a_mount_point_with_only_hidden_files_is_offline() {
    let r = rig();
    let t = Tmp::new("offline-junk");
    let film = t.file("Heat (1995)/Heat (1995).mkv", b"y");
    let lib = library(&r, LibraryKind::Movies, &[&t.0]);
    r.scanner.scan_library(lib.id).unwrap();
    std::fs::remove_file(&film).unwrap();
    std::fs::remove_dir(film.parent().unwrap()).unwrap();
    t.file(".DS_Store", b"1");
    t.file("@eaDir/x", b"1");
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.offline, "{rep:?}");
    assert!(
        r.repos
            .all_items()
            .iter()
            .all(|i| i.missing_since.is_none())
    );
}
