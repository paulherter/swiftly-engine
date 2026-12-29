//! Library access of limited users follows where a Jellyfin library's items live in the engine, not its name.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use std::path::PathBuf;

use common::*;
use engine_db::Store;
use engine_domain::{
    ItemKind, ItemRepo, Library, LibraryKind, LibraryRepo, NewLibrary, Provider, UserRepo,
};
use engine_import::{Options, run};

fn lib(store: &Store, name: &str) -> Library {
    LibraryRepo::create(
        store,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Mixed,
            roots: vec![PathBuf::from(format!("/data/{name}"))],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![],
        dry_run: dry,
    }
}

#[test]
fn folders_map_by_content_with_name_fallback_and_safe_default() {
    let store = Store::new();
    let movies = lib(&store, "Movies");
    let tv = lib(&store, "TV");
    let mut heat = up(
        &movies,
        ItemKind::Movie,
        "Heat",
        Some(1995),
        "tmdb:movie:949",
        None,
    );
    heat.provider_ids = vec![(Provider::Tmdb, "949".into())];
    let mut show = up(
        &tv,
        ItemKind::Series,
        "Show",
        Some(2020),
        "tmdb:tv:111",
        None,
    );
    show.provider_ids = vec![(Provider::Tmdb, "111".into())];
    ItemRepo::upsert_batch(&store, vec![heat, show]).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    for (n, name) in [(900, "Filme"), (901, "Serien"), (902, "Leer"), (903, "TV")] {
        jf.item(n, FOLDER, name, None, None, None);
    }
    jf.item(1, MOVIE, "Heat", Some(1995), None, None);
    jf.provider(1, "Tmdb", "949");
    // Like Jellyfin: the item points at its media folder, the collection folder lists that folder.
    jf.item(
        950,
        "MediaBrowser.Controller.Entities.Folder",
        "Movies",
        None,
        None,
        None,
    );
    jf.physical(900, 950);
    jf.top_parent(1, 950);
    jf.item(10, SERIES, "Show", Some(2020), None, None);
    jf.provider(10, "Tmdb", "111");
    jf.top_parent(10, 901);
    // Unmatched item: its library stays without engine content.
    jf.item(2, MOVIE, "Not here", Some(1999), None, None);
    jf.top_parent(2, 902);
    for (n, name) in [(2, "both"), (3, "empty"), (4, "byname"), (5, "wrongname")] {
        jf.user(n, name, None, false, None);
    }
    jf.limit_user(2, &[900, 901]);
    jf.limit_user(3, &[902]);
    jf.limit_user(4, &[903]);
    // A folder named like an engine library but holding items of the other one maps by content.
    jf.item(904, FOLDER, "Movies", None, None, None);
    jf.item(11, SERIES, "Show", Some(2020), None, None);
    jf.provider(11, "Tmdb", "111");
    jf.top_parent(11, 904);
    jf.limit_user(5, &[904]);

    read_through(&store);
    let r = run(&store, &jf.path, &opts(false)).unwrap();
    assert_eq!(r.users.folder_limited, 4);
    assert_eq!(r.users.folder_mapped_by_content, 2);
    assert_eq!(r.users.folder_limited_unresolved, 2);

    let ids = |name: &str| {
        let mut v = UserRepo::by_name(&store, name)
            .unwrap()
            .unwrap()
            .policy
            .enabled_folders;
        v.sort();
        v
    };
    let mut both = vec![movies.id, tv.id];
    both.sort();
    assert_eq!(ids("both"), both);
    assert!(ids("empty").is_empty());
    // Only the name is equal: the show in there lay in other libraries, which this person never saw.
    assert!(ids("byname").is_empty());
    let why: Vec<(&str, &str, Option<&str>)> = r
        .users
        .library_access
        .iter()
        .map(|n| (n.user.as_str(), n.reason, n.here.as_deref()))
        .collect();
    assert_eq!(
        why,
        [
            ("both", "hidden_missing", None),
            ("empty", "not_here", None),
            ("byname", "holds_more", Some("TV")),
            ("byname", "hidden_missing", None),
            ("wrongname", "hidden_missing", None)
        ]
    );
    assert_eq!(ids("wrongname"), vec![tv.id]);
}

#[test]
fn a_library_without_an_item_of_the_folder_is_never_granted() {
    let store = Store::new();
    let movies = lib(&store, "Movies");
    let tv = lib(&store, "TV");
    let _unused = lib(&store, "Musik");
    let mut items = Vec::new();
    // 20 movies in Movies, 1 in TV.
    for i in 0..20 {
        let mut m = up(
            &movies,
            ItemKind::Movie,
            &format!("M{i}"),
            Some(2000),
            &format!("tmdb:movie:{i}"),
            None,
        );
        m.provider_ids = vec![(Provider::Tmdb, i.to_string())];
        items.push(m);
    }
    let mut odd = up(
        &tv,
        ItemKind::Movie,
        "Odd",
        Some(2001),
        "tmdb:movie:99",
        None,
    );
    odd.provider_ids = vec![(Provider::Tmdb, "99".into())];
    items.push(odd);
    ItemRepo::upsert_batch(&store, items).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let jf = Jf::create(dir.path());
    jf.item(900, FOLDER, "Filme", None, None, None);
    for i in 0..20u32 {
        jf.item(100 + i, MOVIE, &format!("M{i}"), Some(2000), None, None);
        jf.provider(100 + i, "Tmdb", &i.to_string());
        jf.top_parent(100 + i, 900);
    }
    jf.item(200, MOVIE, "Odd", Some(2001), None, None);
    jf.provider(200, "Tmdb", "99");
    jf.top_parent(200, 900);
    jf.user(2, "u", None, false, None);
    jf.limit_user(2, &[900]);
    read_through(&store);
    run(&store, &jf.path, &opts(false)).unwrap();
    let got = UserRepo::by_name(&store, "u")
        .unwrap()
        .unwrap()
        .policy
        .enabled_folders;
    // 1 of 21 items (4.8 %) is below the 10 % share: only Movies, never Musik.
    assert_eq!(got, vec![movies.id]);
}
