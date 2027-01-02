//! SIM-1: `ItemRepo::similar` ranks by shared genres, studios, people and year, hides what the
//! user may not see, never lists the title itself or its other copy, and uses no table scan.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn movie(library: Id, title: &str, key: &str, year: i32) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
        content_key: key.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(year),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn new_lib(s: &Store, name: &str, root: &str) -> Library {
    LibraryRepo::create(
        s,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: vec![PathBuf::from(root)],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn tag(s: &Store, id: Id, genres: &[&str], cast: &[&str], rating: &str) {
    let patch = MetaPatch {
        genres: Some(genres.iter().map(|g| (*g).to_owned()).collect()),
        official_rating: Some(rating.into()),
        people: Some(
            cast.iter()
                .map(|n| PersonCredit {
                    name: (*n).into(),
                    kind: "Actor".into(),
                    role: None,
                    tmdb_id: None,
                    profile: None,
                })
                .collect(),
        ),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(s, id, patch, 5).unwrap();
}

fn titles(s: &Store, ids: &[Id]) -> Vec<String> {
    ids.iter()
        .map(|i| ItemRepo::by_id(s, *i).unwrap().unwrap().title)
        .collect()
}

#[test]
fn similar_ranks_by_shared_traits_and_respects_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    st.nothing_unread();
    let a = new_lib(&st, "A", "/a");
    let b = new_lib(&st, "B", "/b");
    let ids = ItemRepo::upsert_batch(
        &st,
        vec![
            movie(a.id, "Base", "k0", 2000),
            movie(a.id, "TwoGenres", "k1", 2001),
            movie(a.id, "OneGenre", "k2", 1960),
            movie(a.id, "SameCast", "k3", 1960),
            movie(a.id, "Unrelated", "k4", 2000),
            movie(b.id, "OtherLib", "k5", 2000),
            movie(b.id, "BaseCopy", "k0", 2000),
        ],
    )
    .unwrap();
    tag(&st, ids[0], &["Drama", "Crime"], &["Ann"], "FSK 12");
    tag(&st, ids[1], &["Drama", "Crime"], &[], "FSK 12");
    tag(&st, ids[2], &["Drama"], &[], "FSK 16");
    tag(&st, ids[3], &["Comedy"], &["Ann"], "FSK 16");
    tag(&st, ids[4], &["Comedy"], &[], "FSK 12");
    tag(&st, ids[5], &["Drama", "Crime"], &[], "FSK 12");
    tag(&st, ids[6], &["Drama", "Crime"], &["Ann"], "FSK 12");

    let all = Visibility::default();
    let got = ItemRepo::similar(&st, ids[0], &all, 10).unwrap();
    let names = titles(&st, &got);
    // Two genres + rating + year beat one genre; a shared actor alone ranks last but counts; no genre, no cast: absent.
    assert_eq!(names, ["TwoGenres", "OtherLib", "OneGenre", "SameCast"]);
    // The title itself and its other copy never show.
    assert!(!got.contains(&ids[0]) && !got.contains(&ids[6]));

    // Library rights: library B is hidden.
    let only_a = Visibility {
        libraries: Some(vec![a.id]),
        max_age: None,
        ..Visibility::default()
    };
    let names = titles(&st, &ItemRepo::similar(&st, ids[0], &only_a, 10).unwrap());
    assert_eq!(names, ["TwoGenres", "OneGenre", "SameCast"]);
    // A shelf shown to nobody is out, also when the person has a right to it.
    let without_b = Visibility {
        libraries: Some(vec![a.id, b.id]),
        hidden_libraries: vec![b.id],
        ..Visibility::default()
    };
    let names = titles(
        &st,
        &ItemRepo::similar(&st, ids[0], &without_b, 10).unwrap(),
    );
    assert_eq!(names, ["TwoGenres", "OneGenre", "SameCast"]);
    let q = engine_domain::ItemQuery {
        visibility: without_b,
        ..engine_domain::ItemQuery::default()
    };
    let page = ItemRepo::query(&st, &q).unwrap();
    assert_eq!(page.total, Some(5), "the total leaves the shelf out too");
    assert!(page.items.iter().all(|i| i.library_id == a.id));
    // Age limit: FSK 16 titles are hidden for a 12-year limit.
    let kid = Visibility {
        libraries: None,
        max_age: Some(12),
        ..Visibility::default()
    };
    let names = titles(&st, &ItemRepo::similar(&st, ids[0], &kid, 10).unwrap());
    assert_eq!(names, ["TwoGenres", "OtherLib"]);
    // The limit cuts the list.
    assert_eq!(ItemRepo::similar(&st, ids[0], &all, 1).unwrap().len(), 1);
    // An unknown id answers nothing.
    assert!(
        ItemRepo::similar(&st, engine_db::ids::new_id(), &all, 5)
            .unwrap()
            .is_empty()
    );
}

/// A person keeps TMDB's number, and every way to read one hands it out: with it the web finds what
/// else they made.
#[test]
fn a_person_keeps_the_number_of_tmdb() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    st.nothing_unread();
    let a = new_lib(&st, "A", "/a");
    let ids = ItemRepo::upsert_batch(&st, vec![movie(a.id, "Base", "k0", 2000)]).unwrap();
    let credit = |name: &str, tmdb_id| PersonCredit {
        name: name.into(),
        kind: "actor".into(),
        role: None,
        tmdb_id,
        profile: None,
    };
    let patch = MetaPatch {
        people: Some(vec![credit("Ann", Some(77)), credit("Bob", None)]),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&st, ids[0], patch, 5).unwrap();
    let found = MetaRepo::persons(&st, "", 0, 10).unwrap();
    let numbers: Vec<_> = found.iter().map(|p| (p.name.as_str(), p.tmdb_id)).collect();
    assert_eq!(numbers, [("Ann", Some(77)), ("Bob", None)]);
    let ann = MetaRepo::person(&st, found[0].id).unwrap().unwrap();
    assert_eq!(ann.tmdb_id, Some(77));
    let ann = MetaRepo::person_by_name(&st, "ann").unwrap().unwrap();
    assert_eq!(ann.tmdb_id, Some(77));
}
