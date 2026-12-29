#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Names that differ only in Unicode form (`é` as one letter or as `e` + combining accent, as
//! macOS writes file names) are one item, and a library scanned before keeps its item ids.

use crate::common::*;
use engine_domain::{ItemKind, LibraryKind};

const NFC: &str = "Caf\u{e9} Noir";
const NFD: &str = "Cafe\u{301} Noir";

#[test]
fn nfd_and_nfc_series_folder_in_two_roots_is_one_series() {
    let r = rig();
    let a = Tmp::new("nfc-a");
    let b = Tmp::new("nfc-b");
    a.file(&format!("{NFD} (2001)/Season 1/{NFD} S01E01.mkv"), b"x");
    b.file(&format!("{NFC} (2001)/Season 1/{NFC} S01E02.mkv"), b"yy");
    library(&r, LibraryKind::Shows, &[&a.0, &b.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(items(&r, ItemKind::Series).len(), 1);
    assert_eq!(items(&r, ItemKind::Season).len(), 1);
    assert_eq!(items(&r, ItemKind::Episode).len(), 2);
}

#[test]
fn rescan_keeps_ids_of_items_stored_under_old_keys() {
    let r = rig();
    let t = Tmp::new("nfc-old");
    t.file(&format!("{NFD} (2010)/Season 1/{NFD} S01E01.mkv"), b"x");
    t.file(&format!("{NFD} (2010)/Season 1/{NFD} S01E02.mkv"), b"y");
    library(&r, LibraryKind::Shows, &[&t.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let before: Vec<_> = r
        .repos
        .all_items()
        .into_iter()
        .map(|i| (i.id, i.kind))
        .collect();
    assert_eq!(items(&r, ItemKind::Series).len(), 1);

    // An older engine dropped the accent as a separator: `cafe noir`, not `café noir`.
    for i in r.repos.all_items() {
        if matches!(i.kind, ItemKind::Series | ItemKind::Season) {
            let old = i.logical_key.replace("caf\u{e9} noir", "cafe noir");
            assert_ne!(old, i.logical_key, "{}", i.logical_key);
            r.repos.set_logical_key(i.id, &old);
        }
    }
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let mut after: Vec<_> = r
        .repos
        .all_items()
        .into_iter()
        .map(|i| (i.id, i.kind))
        .collect();
    let mut before = before;
    before.sort_by_key(|x| x.0.to_string());
    after.sort_by_key(|x| x.0.to_string());
    assert_eq!(before, after, "same items, no duplicates");
}

/// An NFD parent folder over an NFC child folder: the old key dropped the accent of the parent
/// only (`/bjo rk/café`). The old key of every level is rebuilt name by name, so the rescan keeps
/// one album per folder with the same id, also for the photo below the child found by its old key.
#[test]
fn rescan_keeps_ids_when_an_nfd_parent_holds_an_nfc_child() {
    let r = rig();
    let t = Tmp::new("nfc-mixed");
    let parent = "Bjo\u{308}rk";
    let child = "Caf\u{e9}";
    t.file(
        &format!("{parent}/{child}/a.jpg"),
        &crate::photos::jpeg(10, 20, "2021:06:05 12:30:00"),
    );
    library(&r, LibraryKind::Photos, &[&t.0]);
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    let snapshot = |r: &Rig| {
        let mut v: Vec<_> = r
            .repos
            .all_items()
            .into_iter()
            .map(|i| (i.id.to_string(), i.kind))
            .collect();
        v.sort_by_key(|x| x.0.clone());
        v
    };
    let before = snapshot(&r);
    assert_eq!(items(&r, ItemKind::PhotoAlbum).len(), 2);
    assert_eq!(items(&r, ItemKind::Photo).len(), 1);

    // The old engine: the parent's accent was a separator, the NFC child kept `é`.
    for i in r.repos.all_items() {
        let old = i.logical_key.replace("/bj\u{f6}rk", "/bjo rk");
        if matches!(i.kind, ItemKind::PhotoAlbum | ItemKind::Photo) {
            assert_ne!(old, i.logical_key, "{}", i.logical_key);
            assert!(
                old.contains("caf\u{e9}") || i.kind == ItemKind::PhotoAlbum && !old.contains("caf"),
                "{old}"
            );
            r.repos.set_logical_key(i.id, &old);
        }
    }
    let rep = r.scanner.scan_all().remove(0).unwrap();
    assert!(rep.errors.is_empty(), "{:?}", rep.errors);
    assert_eq!(snapshot(&r), before, "same items, no duplicates");
}
