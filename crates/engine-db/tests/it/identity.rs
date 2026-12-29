//! IDENT-1: what an administrator fixed by hand (a match, edited fields) survives a rescan, and
//! one transaction writes an edit together with its lock.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn movie(library: Id, existing: Option<Id>, title: &str, year: i32, tmdb: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing,
        logical_key: "movie:file".into(),
        content_key: "k:file".into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(year),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![(Provider::Tmdb, tmdb.into())],
        files: vec![],
    }
}

fn store() -> (tempfile::TempDir, Store, Id) {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            roots: vec![PathBuf::from("/m")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    (dir, st, lib.id)
}

fn tmdb_ref(st: &Store, id: Id) -> (String, Option<f64>) {
    let r = ProviderRefRepo::list(st, id)
        .unwrap()
        .into_iter()
        .find(|r| r.provider == Provider::Tmdb)
        .unwrap();
    (r.external_id, r.confidence)
}

#[test]
fn a_rescan_keeps_the_fixed_match_and_the_hand_edited_fields() {
    let (_d, st, lib) = store();
    let id = ItemRepo::upsert_batch(&st, vec![movie(lib, None, "Wrong", 1999, "1")]).unwrap()[0];
    ProviderRefRepo::set(
        &st,
        ProviderRef {
            item_id: id,
            provider: Provider::Tmdb,
            external_id: "2".into(),
            confidence: Some(1.0),
            fetched_at: 5,
        },
    )
    .unwrap();
    let written = st
        .edit_meta(
            id,
            MetaPatch {
                title: Some("Right".into()),
                year: Some(2003),
                ..Default::default()
            },
            vec![],
            9,
        )
        .unwrap();
    assert_eq!(written, ["title", "year"]);
    let row = ItemRepo::by_id(&st, id).unwrap().unwrap();
    assert_eq!((row.title.as_str(), row.year), ("Right", Some(2003)));
    assert_eq!(row.sort_title, "right");
    assert_eq!(row.locked_fields, ["title", "year"]);
    ItemRepo::upsert_batch(&st, vec![movie(lib, Some(id), "Wrong", 1999, "1")]).unwrap();
    let row = ItemRepo::by_id(&st, id).unwrap().unwrap();
    assert_eq!((row.title.as_str(), row.year), ("Right", Some(2003)));
    assert_eq!(tmdb_ref(&st, id), ("2".into(), Some(1.0)));
    st.apply_meta(
        id,
        MetaPatch {
            title: Some("Provider".into()),
            provider_ids: vec![(Provider::Tmdb, "3".into())],
            ..Default::default()
        },
        10,
    )
    .unwrap();
    assert_eq!(ItemRepo::by_id(&st, id).unwrap().unwrap().title, "Right");
    assert_eq!(tmdb_ref(&st, id).0, "2");
}

#[test]
fn an_unfixed_match_still_follows_the_file() {
    let (_d, st, lib) = store();
    let id = ItemRepo::upsert_batch(&st, vec![movie(lib, None, "A", 1999, "1")]).unwrap()[0];
    ItemRepo::upsert_batch(&st, vec![movie(lib, Some(id), "A", 1999, "7")]).unwrap();
    assert_eq!(tmdb_ref(&st, id), ("7".into(), None));
}

#[test]
fn editing_a_locked_field_again_works_and_a_sort_title_edit_sticks() {
    let (_d, st, lib) = store();
    let id = ItemRepo::upsert_batch(&st, vec![movie(lib, None, "The A", 2000, "1")]).unwrap()[0];
    st.edit_meta(
        id,
        MetaPatch {
            sort_title: Some("a, the".into()),
            ..Default::default()
        },
        vec![],
        2,
    )
    .unwrap();
    st.edit_meta(
        id,
        MetaPatch {
            title: Some("The Aa".into()),
            ..Default::default()
        },
        vec!["sort_title".into()],
        3,
    )
    .unwrap();
    let row = ItemRepo::by_id(&st, id).unwrap().unwrap();
    assert_eq!(
        (row.title.as_str(), row.sort_title.as_str()),
        ("The Aa", "a, the")
    );
    st.edit_meta(
        id,
        MetaPatch {
            sort_title: Some("aa, the".into()),
            ..Default::default()
        },
        vec![],
        4,
    )
    .unwrap();
    assert_eq!(
        ItemRepo::by_id(&st, id).unwrap().unwrap().sort_title,
        "aa, the"
    );
}

fn music_node(
    library: Id,
    kind: ItemKind,
    existing: Option<Id>,
    parent: Option<ParentRef>,
    title: &str,
    numbers: Option<Numbers>,
) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent,
        existing,
        logical_key: format!("music:{kind:?}:{title}"),
        content_key: format!("music:{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2001),
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

#[test]
fn hand_set_music_fields_survive_a_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("m.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id;
    let numbers = Some(Numbers {
        season: Some(1),
        episode: Some(3),
        ..Numbers::default()
    });
    let scan = |ids: Option<&[Id]>| {
        let at = |i: usize| ids.map(|v| v[i]);
        ItemRepo::upsert_batch(
            &st,
            vec![
                music_node(lib, ItemKind::Artist, at(0), None, "Wrong Band", None),
                music_node(
                    lib,
                    ItemKind::Album,
                    at(1),
                    Some(ParentRef::InBatch(0)),
                    "Wrong Album",
                    None,
                ),
                music_node(
                    lib,
                    ItemKind::Track,
                    at(2),
                    Some(ParentRef::InBatch(1)),
                    "Wrong Song",
                    numbers,
                ),
            ],
        )
        .unwrap()
    };
    let ids = scan(None);
    let (artist, album, track) = (ids[0], ids[1], ids[2]);

    // The title, year and genres go through the normal edit; the music fields through `edit_music`.
    st.edit_meta(
        album,
        MetaPatch {
            title: Some("Right Album".into()),
            year: Some(1999),
            genres: Some(vec!["Jazz".into()]),
            ..Default::default()
        },
        vec![],
        9,
    )
    .unwrap();
    let written = MetaRepo::edit_music(
        &st,
        album,
        MusicFieldEdit {
            album_artist: Some("Right Band".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(written, ["album_artist"]);
    let written = MetaRepo::edit_music(
        &st,
        track,
        MusicFieldEdit {
            disc: Some(2),
            number: Some(7),
            track_artist: Some("Guest".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(written, ["disc", "track_number", "track_artist"]);
    // Only a track has a number; only an album has an album artist.
    assert!(
        MetaRepo::edit_music(
            &st,
            album,
            MusicFieldEdit {
                number: Some(1),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        MetaRepo::edit_music(
            &st,
            track,
            MusicFieldEdit {
                album_artist: Some("X".into()),
                ..Default::default()
            }
        )
        .is_err()
    );

    let after = ItemRepo::by_id(&st, album).unwrap().unwrap();
    assert_eq!(
        (after.title.as_str(), after.year),
        ("Right Album", Some(1999))
    );
    assert_eq!(
        after.locked_fields,
        ["title", "year", "genres", "album_artist"]
    );
    let new_artist = after.parent_id.unwrap();
    assert_ne!(new_artist, artist);
    assert_eq!(
        ItemRepo::by_id(&st, new_artist).unwrap().unwrap().title,
        "Right Band"
    );
    // The same name again finds that artist instead of making another one.
    MetaRepo::edit_music(
        &st,
        album,
        MusicFieldEdit {
            album_artist: Some("right  BAND".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        ItemRepo::by_id(&st, album).unwrap().unwrap().parent_id,
        Some(new_artist)
    );
    let t = ItemRepo::by_id(&st, track).unwrap().unwrap();
    let n = t.numbers.unwrap();
    assert_eq!((n.season, n.episode), (Some(2), Some(7)));
    assert_eq!(
        st.track_artist_override(track).unwrap().as_deref(),
        Some("Guest")
    );

    // A rescan reads the old values again: the hand-set ones stay.
    let again = scan(Some(&ids));
    assert_eq!(again, ids);
    let after = ItemRepo::by_id(&st, album).unwrap().unwrap();
    assert_eq!(
        (after.title.as_str(), after.year),
        ("Right Album", Some(1999))
    );
    assert_eq!(after.parent_id, Some(new_artist));
    assert_eq!(st.values(album, "genre").unwrap(), ["Jazz"]);
    let t = ItemRepo::by_id(&st, track).unwrap().unwrap();
    let n = t.numbers.unwrap();
    assert_eq!((n.season, n.episode), (Some(2), Some(7)));
    assert_eq!(t.parent_id, Some(album));
    assert_eq!(
        st.track_artist_override(track).unwrap().as_deref(),
        Some("Guest")
    );

    // An empty track artist gives the file's tag back and drops the lock.
    MetaRepo::edit_music(
        &st,
        track,
        MusicFieldEdit {
            track_artist: Some(String::new()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(st.track_artist_override(track).unwrap(), None);
    let t = ItemRepo::by_id(&st, track).unwrap().unwrap();
    assert_eq!(t.locked_fields, ["disc", "track_number"]);
}

/// What the scan does for one album of one tagged artist: the artist and the album by their
/// logical keys (`artist:<norm>`, `album:<norm>:<norm>`), the items found again, else made.
fn scan_like(st: &Store, lib: Id, artist: &str, album: &str) -> (Id, Id) {
    // The scan's form: lower case, every run of other characters one space.
    let key = |k: &str| {
        k.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let node = |kind, parent, title: &str, logical: String| {
        let existing = match ItemRepo::find_by_logical_key(st, lib, &logical)
            .unwrap()
            .as_slice()
        {
            [one] => Some(one.id),
            _ => None,
        };
        let mut up = music_node(lib, kind, existing, parent, title, None);
        up.content_key = format!("name:{logical}");
        up.logical_key = logical;
        up
    };
    let a = ItemRepo::upsert_batch(
        st,
        vec![node(
            ItemKind::Artist,
            None,
            artist,
            format!("artist:{}", key(artist)),
        )],
    )
    .unwrap()[0];
    let b = ItemRepo::upsert_batch(
        st,
        vec![node(
            ItemKind::Album,
            Some(ParentRef::Existing(a)),
            album,
            format!("album:{}:{}", key(artist), key(album)),
        )],
    )
    .unwrap()[0];
    (a, b)
}

fn music_store() -> (tempfile::TempDir, Store, Id) {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("m.db"), DbOptions::default()).unwrap();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "Music".into(),
            kind: LibraryKind::Music,
            roots: vec![PathBuf::from("/music")],
            language: None,
            country: None,
            music_enabled: true,
            now: 1,
        },
    )
    .unwrap()
    .id;
    (dir, st, lib)
}

fn artists_named(st: &Store, lib: Id, title: &str) -> Vec<Id> {
    let q = ItemQuery {
        library: Some(lib),
        kinds: vec![ItemKind::Artist],
        limit: 1000,
        ..Default::default()
    };
    ItemRepo::query(st, &q)
        .unwrap()
        .items
        .into_iter()
        .filter(|r| r.title == title)
        .map(|r| r.id)
        .collect()
}

#[test]
fn a_renamed_artist_stays_one_entry_after_a_rescan() {
    let (_d, st, lib) = music_store();
    let (artist, album) = scan_like(&st, lib, "Old Band", "First");
    st.edit_meta(
        artist,
        MetaPatch {
            title: Some("New Band".into()),
            ..Default::default()
        },
        vec![],
        9,
    )
    .unwrap();
    // The files still say `Old Band`: the scan finds the artist by its identity.
    let (again_artist, again_album) = scan_like(&st, lib, "Old Band", "First");
    assert_eq!((again_artist, again_album), (artist, album));
    assert_eq!(artists_named(&st, lib, "New Band"), [artist]);
    assert!(artists_named(&st, lib, "Old Band").is_empty());
    assert_eq!(
        ItemRepo::by_id(&st, album).unwrap().unwrap().parent_id,
        Some(artist)
    );
}

#[test]
fn an_album_artist_edit_never_makes_a_second_artist_for_the_scan() {
    let (_d, st, lib) = music_store();
    let (old, album) = scan_like(&st, lib, "Old Band", "First");
    // A name whose key differs from its spelling (punctuation, case).
    MetaRepo::edit_music(
        &st,
        album,
        MusicFieldEdit {
            album_artist: Some("NEW band!".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let new = ItemRepo::by_id(&st, album)
        .unwrap()
        .unwrap()
        .parent_id
        .unwrap();
    assert_ne!(new, old);
    // A file now tagged with that name finds the same artist.
    let (found, _) = scan_like(&st, lib, "NEW band!", "Second");
    assert_eq!(found, new);
    // The old files rescan: the album stays under the chosen artist, no artist is doubled.
    let (a, b) = scan_like(&st, lib, "Old Band", "First");
    assert_eq!((a, b), (old, album));
    assert_eq!(
        ItemRepo::by_id(&st, album).unwrap().unwrap().parent_id,
        Some(new)
    );
    assert_eq!(artists_named(&st, lib, "NEW band!").len(), 1);
    // Renaming the old artist to the new name, then choosing it by name: still the one found.
    st.edit_meta(
        old,
        MetaPatch {
            title: Some("Third Band".into()),
            ..Default::default()
        },
        vec![],
        9,
    )
    .unwrap();
    MetaRepo::edit_music(
        &st,
        album,
        MusicFieldEdit {
            album_artist: Some("old band".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        ItemRepo::by_id(&st, album).unwrap().unwrap().parent_id,
        Some(old)
    );
}

#[test]
fn an_artist_left_without_albums_by_an_edit_is_not_listed() {
    let (_d, st, lib) = music_store();
    let (old, album) = scan_like(&st, lib, "Old Band", "First");
    assert_eq!(artists_named(&st, lib, "Old Band"), [old]);
    MetaRepo::edit_music(
        &st,
        album,
        MusicFieldEdit {
            album_artist: Some("New Band".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(artists_named(&st, lib, "Old Band").is_empty());
    assert_eq!(artists_named(&st, lib, "New Band").len(), 1);
    // The row stays, so a rescan finds it and the album comes back under it only by a new edit.
    assert!(ItemRepo::by_id(&st, old).unwrap().is_some());
    let (again, _) = scan_like(&st, lib, "Old Band", "First");
    assert_eq!(again, old);
    assert!(artists_named(&st, lib, "Old Band").is_empty());
}

#[test]
fn an_album_save_with_tracks_is_one_transaction() {
    let (_d, st, lib) = music_store();
    let (_artist, album) = scan_like(&st, lib, "Old Band", "First");
    let numbers = |n| {
        Some(Numbers {
            season: Some(1),
            episode: Some(n),
            ..Numbers::default()
        })
    };
    let tracks = ItemRepo::upsert_batch(
        &st,
        vec![
            music_node(
                lib,
                ItemKind::Track,
                None,
                Some(ParentRef::Existing(album)),
                "One",
                numbers(1),
            ),
            music_node(
                lib,
                ItemKind::Track,
                None,
                Some(ParentRef::Existing(album)),
                "Two",
                numbers(2),
            ),
        ],
    )
    .unwrap();
    let step = |item, title: &str, music| MusicEditStep {
        item,
        patch: MetaPatch {
            title: Some(title.into()),
            ..Default::default()
        },
        named: vec!["title".into()],
        music,
        locked: None,
    };
    // The second step is wrong (an album has no disc): the album and the first track stay as they were.
    let bad = MetaRepo::edit_music_batch(
        &st,
        vec![
            step(album, "Right", MusicFieldEdit::default()),
            step(
                tracks[0],
                "First",
                MusicFieldEdit {
                    number: Some(5),
                    ..Default::default()
                },
            ),
            step(
                album,
                "Wrong",
                MusicFieldEdit {
                    disc: Some(2),
                    ..Default::default()
                },
            ),
        ],
        9,
    );
    assert!(bad.is_err());
    assert_eq!(ItemRepo::by_id(&st, album).unwrap().unwrap().title, "First");
    let t = ItemRepo::by_id(&st, tracks[0]).unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.numbers.unwrap().episode),
        ("One", Some(1))
    );

    let ok = MetaRepo::edit_music_batch(
        &st,
        vec![
            step(
                album,
                "Right",
                MusicFieldEdit {
                    album_artist: Some("New Band".into()),
                    ..Default::default()
                },
            ),
            step(
                tracks[0],
                "First",
                MusicFieldEdit {
                    number: Some(5),
                    ..Default::default()
                },
            ),
            step(
                tracks[1],
                "Second",
                MusicFieldEdit {
                    disc: Some(2),
                    track_artist: Some("Guest".into()),
                    ..Default::default()
                },
            ),
        ],
        9,
    )
    .unwrap();
    assert_eq!(ok.len(), 3);
    assert_eq!(ItemRepo::by_id(&st, album).unwrap().unwrap().title, "Right");
    let t = ItemRepo::by_id(&st, tracks[0]).unwrap().unwrap();
    assert_eq!(
        (t.title.as_str(), t.numbers.unwrap().episode),
        ("First", Some(5))
    );
    let t = ItemRepo::by_id(&st, tracks[1]).unwrap().unwrap();
    assert_eq!(t.numbers.unwrap().season, Some(2));
    assert_eq!(
        st.track_artist_override(tracks[1]).unwrap().as_deref(),
        Some("Guest")
    );
}
