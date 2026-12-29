//! A track without genres of its own is found by the genre of its album, else of its artist; its
//! own genre wins; an album without genres is found by its tracks' genres.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn node(library: Id, kind: ItemKind, title: &str, parent: Option<usize>) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: parent.map(ParentRef::InBatch),
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("ck:{title}"),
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

fn genre(s: &Store, id: Id, g: &str) {
    let patch = MetaPatch {
        genres: Some(vec![g.into()]),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(s, id, patch, 5).unwrap();
}

fn found(s: &Store, kind: ItemKind, g: &str) -> Vec<String> {
    let q = ItemQuery {
        kinds: vec![kind],
        recursive: true,
        genres: vec![g.into()],
        limit: 100,
        ..ItemQuery::default()
    };
    let mut t: Vec<String> = ItemRepo::query(s, &q)
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.title)
        .collect();
    t.sort();
    t
}

fn music() -> (tempfile::TempDir, Store, Id) {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/m")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap();
    (dir, st, lib.id)
}

#[test]
fn tracks_inherit_album_then_artist_genres_and_albums_take_their_tracks() {
    let (_dir, st, lib) = music();
    use ItemKind::{Album, Artist, Track};
    let ids = ItemRepo::upsert_batch(
        &st,
        vec![
            node(lib, Artist, "Band", None),             // 0
            node(lib, Album, "Pop Album", Some(0)),      // 1
            node(lib, Track, "Bare Track", Some(1)),     // 2
            node(lib, Track, "Rock Track", Some(1)),     // 3
            node(lib, Album, "Plain Album", Some(0)),    // 4
            node(lib, Track, "Artist Track", Some(4)),   // 5
            node(lib, Album, "Untagged Album", Some(0)), // 6
            node(lib, Track, "Jazz Track", Some(6)),     // 7
        ],
    )
    .unwrap();
    genre(&st, ids[1], "Pop");
    genre(&st, ids[3], "Rock");
    genre(&st, ids[7], "Jazz");
    // The own genre wins: "Rock Track" is not Pop, "Bare Track" is.
    assert_eq!(found(&st, Track, "pop"), ["Bare Track"]);
    assert_eq!(found(&st, Track, "Rock"), ["Rock Track"]);
    // An album without genres is found by its tracks; one with its own genre only by that.
    assert_eq!(found(&st, Album, "Jazz"), ["Untagged Album"]);
    assert_eq!(found(&st, Album, "Rock"), Vec::<String>::new());
    assert_eq!(found(&st, Album, "Pop"), ["Pop Album"]);
    // The artist's genre reaches tracks of albums that have none and no track tags.
    genre(&st, ids[0], "Soul");
    assert_eq!(found(&st, Track, "Soul"), ["Artist Track"]);
    // All of them in one read, each with its tracks and albums, by the same rule.
    let all = ItemQuery {
        kinds: vec![Track],
        recursive: true,
        ..ItemQuery::default()
    };
    let mut counts = ItemRepo::track_genres(&st, &all).unwrap().unwrap();
    counts.sort();
    let one = |g: &str| (g.to_owned(), 1u64, 1u64);
    assert_eq!(counts, [one("Jazz"), one("Pop"), one("Rock"), one("Soul")]);
    // What the tracks of an album carry themselves.
    let own = MetaRepo::album_track_genres(&st, &[ids[1], ids[4], ids[6]]).unwrap();
    assert_eq!(own.len(), 2);
    assert_eq!(
        (&own[&ids[1]][..], &own[&ids[6]][..]),
        (&["Rock".to_owned()][..], &["Jazz".to_owned()][..])
    );
}

/// Files name the year of their album: a track without one is of that year.
#[test]
fn tracks_are_of_the_year_of_their_album() {
    use ItemKind::{Album, Artist, Track};
    let (_dir, st, lib) = music();
    let of = |mut n: ItemUpsert, year: i32| {
        n.year = Some(year);
        n
    };
    ItemRepo::upsert_batch(
        &st,
        vec![
            node(lib, Artist, "Band", None),
            of(node(lib, Album, "Old", Some(0)), 1979),
            node(lib, Track, "Plain", Some(1)),
            of(node(lib, Track, "Later Bonus", Some(1)), 1999),
            node(lib, Album, "Undated", Some(0)),
            node(lib, Track, "Nobody Knows", Some(4)),
        ],
    )
    .unwrap();
    let titles = |kind: ItemKind, years: Vec<i32>| -> Vec<String> {
        let q = ItemQuery {
            kinds: vec![kind],
            recursive: true,
            years,
            limit: 100,
            ..ItemQuery::default()
        };
        let page = ItemRepo::query(&st, &q).unwrap();
        page.items.into_iter().map(|r| r.title).collect()
    };
    assert_eq!(titles(Track, vec![1979]), ["Plain"]);
    assert_eq!(titles(Track, vec![1999]), ["Later Bonus"]);
    assert_eq!(titles(Album, vec![1979]), ["Old"]);
}
