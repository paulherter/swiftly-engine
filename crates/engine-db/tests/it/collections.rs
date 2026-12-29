//! COLL-1: user collections (box sets): create, rename, add, remove, delete, and the box sets of a
//! title. Members never change kind; a delete leaves them in place.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn movie(library: Id, title: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
        content_key: format!("k:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2000),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

#[test]
fn a_user_collection_is_made_edited_and_deleted() {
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
    let ids = ItemRepo::upsert_batch(
        &st,
        vec![movie(lib.id, "A"), movie(lib.id, "B"), movie(lib.id, "C")],
    )
    .unwrap();

    let col = MetaRepo::create_collection(&st, lib.id, "Zeta Set", None, 10).unwrap();
    let row = ItemRepo::by_id(&st, col).unwrap().unwrap();
    assert_eq!(
        (row.kind, row.title.as_str()),
        (ItemKind::Collection, "Zeta Set")
    );

    // Duplicates and already-present members are skipped; order is the order of adding.
    assert_eq!(
        MetaRepo::add_collection_items(&st, col, &[ids[1], ids[0], ids[1]], 11).unwrap(),
        2
    );
    assert_eq!(
        MetaRepo::add_collection_items(&st, col, &[ids[0]], 12).unwrap(),
        0
    );
    assert_eq!(
        MetaRepo::collection_members(&st, col).unwrap(),
        [ids[1], ids[0]]
    );

    let second = MetaRepo::create_collection(&st, lib.id, "Alpha Set", None, 13).unwrap();
    MetaRepo::add_collection_items(&st, second, &[ids[0]], 13).unwrap();
    let of_a: Vec<String> = MetaRepo::collections_of(&st, ids[0])
        .unwrap()
        .into_iter()
        .map(|c| c.1)
        .collect();
    assert_eq!(of_a, ["Alpha Set", "Zeta Set"]);
    assert!(MetaRepo::collections_of(&st, ids[2]).unwrap().is_empty());

    MetaRepo::rename_collection(&st, col, "Beta Set", 14).unwrap();
    assert_eq!(
        ItemRepo::by_id(&st, col).unwrap().unwrap().title,
        "Beta Set"
    );

    assert_eq!(
        MetaRepo::remove_collection_items(&st, col, &[ids[1], ids[2]], 15).unwrap(),
        1
    );
    assert_eq!(MetaRepo::collection_members(&st, col).unwrap(), [ids[0]]);

    MetaRepo::delete_collection(&st, col).unwrap();
    assert!(ItemRepo::by_id(&st, col).unwrap().is_none());
    // The member stays; it only lost that box set.
    assert!(ItemRepo::by_id(&st, ids[0]).unwrap().is_some());
    let left: Vec<String> = MetaRepo::collections_of(&st, ids[0])
        .unwrap()
        .into_iter()
        .map(|c| c.1)
        .collect();
    assert_eq!(left, ["Alpha Set"]);

    // A movie is no collection.
    assert!(matches!(
        MetaRepo::rename_collection(&st, ids[0], "x", 1),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        MetaRepo::delete_collection(&st, ids[0]),
        Err(EngineError::NotFound)
    ));
    assert!(matches!(
        MetaRepo::add_collection_items(&st, ids[0], &[ids[1]], 1),
        Err(EngineError::NotFound)
    ));
}

/// A film inside a collection is listed as the collection, once, in the store and in the fake that
/// the API tests use.
#[test]
fn a_folded_list_shows_the_collection_instead_of_its_films() {
    fn names<R: ItemRepo>(r: &R, change: impl Fn(&mut ItemQuery)) -> (Vec<String>, Option<u64>) {
        let mut q = ItemQuery {
            hide_missing: true,
            ..ItemQuery::default()
        };
        q.filter.fold_collections = true;
        change(&mut q);
        let p = r.query(&q).unwrap();
        (p.items.into_iter().map(|i| i.title).collect(), p.total)
    }
    fn lib<R: LibraryRepo>(r: &R, name: &str) -> Id {
        LibraryRepo::create(
            r,
            NewLibrary {
                name: name.into(),
                kind: LibraryKind::Movies,
                roots: vec![PathBuf::from(format!("/{name}"))],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap()
        .id
    }
    let dir = tempfile::tempdir().unwrap();
    let real = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let fake = real_testkit::FakeRepos::new();
    let sets = real_testkit::FakeCollections::default();
    sets.attach(fake.clone());

    fn fill<R: LibraryRepo + ItemRepo>(
        r: &R,
        m: &dyn MetaRepo,
        lib: fn(&R, &str) -> Id,
    ) -> (Id, Id) {
        let (here, other) = (lib(r, "here"), lib(r, "other"));
        let ids = ItemRepo::upsert_batch(
            r,
            ["A", "B", "C", "D"]
                .iter()
                .map(|t| movie(here, t))
                .collect(),
        )
        .unwrap();
        let set = m.create_collection(here, "Bz", None, 10).unwrap();
        m.add_collection_items(set, &ids[..2], 10).unwrap();
        // D is in a collection of another library.
        let far = m.create_collection(other, "Far", None, 10).unwrap();
        m.add_collection_items(far, &[ids[3]], 10).unwrap();
        (here, other)
    }
    let (rl, ro) = fill(&real, &real, lib);
    let (fl, fo) = fill(&fake, &sets, lib);
    type Change = Box<dyn Fn(&mut ItemQuery, Id, Id)>;
    let cases: Vec<(&str, Change, &[&str], u64)> = vec![
        ("all", Box::new(|_, _, _| {}), &["Bz", "C", "Far"], 3),
        (
            "of the library, its collections not asked for",
            Box::new(|q, l, _| {
                q.library = Some(l);
                q.filter.exclude_kinds = vec![ItemKind::Collection];
            }),
            &["Bz", "C", "Far"],
            3,
        ),
        (
            "a page",
            Box::new(|q, _, _| (q.start, q.limit) = (1, 1)),
            &["C"],
            3,
        ),
        (
            "backwards",
            Box::new(|q, _, _| q.sort = vec![(SortField::SortName, SortOrder::Descending)]),
            &["Far", "C", "Bz"],
            3,
        ),
        (
            "a filter only one member meets",
            Box::new(|q, _, _| {
                q.kinds = vec![ItemKind::Movie];
                q.filter.name_starts_with = Some("b".into());
            }),
            &["Bz"],
            1,
        ),
        (
            "a collection the person does not see hides nothing",
            Box::new(|q, l, _| q.visibility.libraries = Some(vec![l])),
            &["Bz", "C", "D"],
            3,
        ),
    ];
    for (name, change, want, total) in &cases {
        let r = names(&real, |q| change(q, rl, ro));
        assert_eq!(
            (r.0.as_slice(), r.1),
            (
                want.iter()
                    .map(|w| (*w).to_owned())
                    .collect::<Vec<_>>()
                    .as_slice(),
                Some(*total)
            ),
            "{name}"
        );
        assert_eq!(names(&fake, |q| change(q, fl, fo)), r, "{name}: the fake");
    }
}

/// The collections the engine makes from TMDB on its own do not hide a film: in Jellyfin a box set
/// is there only when somebody made it.
#[test]
fn a_collection_from_tmdb_does_not_hide_its_films() {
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
    let ids = ItemRepo::upsert_batch(&st, vec![movie(lib.id, "A")]).unwrap();
    let patch = MetaPatch {
        collection: Some(CollectionRef {
            tmdb_id: "9".into(),
            name: "A Collection".into(),
        }),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&st, ids[0], patch, 5).unwrap();
    let mut q = ItemQuery {
        library: Some(lib.id),
        ..ItemQuery::default()
    };
    q.filter.fold_collections = true;
    q.filter.exclude_kinds = vec![ItemKind::Collection];
    let page = ItemRepo::query(&st, &q).unwrap();
    let names: Vec<String> = page.items.into_iter().map(|i| i.title).collect();
    assert_eq!(
        (names.as_slice(), page.total),
        (&["A".to_owned()][..], Some(1))
    );
}

/// The server's language changed and TMDB names a series of films anew: the name we gave follows, a
/// name or a selection somebody made stays.
#[test]
fn a_collection_follows_the_language_unless_somebody_named_it() {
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
    let ids = ItemRepo::upsert_batch(
        &st,
        vec![movie(lib.id, "A"), movie(lib.id, "B"), movie(lib.id, "C")],
    )
    .unwrap();
    // Film `n` belongs to the series `n`; returns the collection and its name.
    let read = |n: usize, name: &str, now: i64| {
        let patch = MetaPatch {
            collection: Some(CollectionRef {
                tmdb_id: n.to_string(),
                name: name.into(),
            }),
            ..MetaPatch::default()
        };
        MetaRepo::apply_meta(&st, ids[n], patch, now).unwrap();
        let (id, title) = MetaRepo::collections_of(&st, ids[n])
            .unwrap()
            .into_iter()
            .map(|c| (c.0, c.1))
            .next()
            .unwrap();
        (id, title)
    };
    let (ours, name) = read(0, "Alien Filmreihe", 10);
    assert_eq!(name, "Alien Filmreihe");
    assert_eq!(
        read(0, "Alien Collection", 20),
        (ours, "Alien Collection".into())
    );
    let row = ItemRepo::by_id(&st, ours).unwrap().unwrap();
    assert_eq!(row.sort_title, "alien collection");
    // Again, back and forth.
    assert_eq!(read(0, "Alien Filmreihe", 30).1, "Alien Filmreihe");

    let (named, _) = read(1, "Matrix Filmreihe", 10);
    MetaRepo::rename_collection(&st, named, "Friday nights", 15).unwrap();
    assert_eq!(
        read(1, "The Matrix Collection", 20),
        (named, "Friday nights".into())
    );

    let (chosen, _) = read(2, "Dune Filmreihe", 10);
    MetaRepo::add_collection_items(&st, chosen, &[ids[0]], 15).unwrap();
    assert_eq!(read(2, "Dune Collection", 20).1, "Dune Filmreihe");
}
