#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `.m3u` / `.m3u8` files in a music library become playlists of the library, matched by path.

use crate::common::*;
use engine_domain::{ItemKind, ItemRepo, LibraryKind};

#[test]
fn m3u_lists_tracks_by_path_and_counts_the_missing_line() {
    let r = rig();
    let t = Tmp::new("m3u");
    t.file("Band/Album/01 One.flac", b"1");
    t.file("Band/Album/02 Two.flac", b"2");
    t.file("Band/Album/03 Three.flac", b"3");
    // Relative to the list's folder, with `..` and a Windows separator; one line names a file
    // that does not exist; a comment line and an extended line are no entries.
    t.file(
        "Lists/Road.m3u",
        b"#EXTM3U\n#EXTINF:1,x\n../Band/Album/02 Two.flac\n..\\Band\\Album\\01 One.flac\n../Band/Album/99 Nope.flac\n",
    );
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(
        items(&r, ItemKind::Track).len(),
        3,
        "a list is never a track"
    );
    assert_eq!((rep.playlists, rep.playlist_lines_missing), (1, 1));

    let lists = ItemRepo::tree_playlists(&r.repos, lib.id).unwrap();
    assert_eq!(lists.len(), 1);
    let l = &lists[0].list;
    assert_eq!(
        (l.name.as_str(), l.rel_path.as_str()),
        ("Road", "Lists/Road.m3u")
    );
    assert_eq!(l.missing, 1);
    let titles: Vec<String> = l
        .tracks
        .iter()
        .map(|id| {
            r.repos
                .all_items()
                .into_iter()
                .find(|i| i.id == *id)
                .unwrap()
                .title
        })
        .collect();
    assert_eq!(
        titles,
        ["Two", "One"],
        "file order, two of three lines found"
    );

    // The list file goes: a full rescan removes the playlist.
    std::fs::remove_file(t.0.join("Lists/Road.m3u")).unwrap();
    r.scanner.scan_library(lib.id).unwrap();
    assert!(
        ItemRepo::tree_playlists(&r.repos, lib.id)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn m3u_outside_the_library_is_a_missing_line() {
    let r = rig();
    let t = Tmp::new("m3u-out");
    t.file("A/01 One.flac", b"1");
    t.file(
        "A/List.m3u8",
        b"01 One.flac\n../../../etc/passwd\n/etc/hostname\n",
    );
    let lib = library(&r, LibraryKind::Music, &[&t.0]);
    let rep = r.scanner.scan_library(lib.id).unwrap();
    assert_eq!((rep.playlists, rep.playlist_lines_missing), (1, 2));
    let l = &ItemRepo::tree_playlists(&r.repos, lib.id).unwrap()[0].list;
    assert_eq!(l.tracks.len(), 1);
}
