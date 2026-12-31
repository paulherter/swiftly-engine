//! A file without a number (a bonus) is listed, and keeps no season open.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn add(
    st: &Store,
    lib: Id,
    kind: ItemKind,
    parent: Option<Id>,
    name: &str,
    n: Option<Numbers>,
) -> Id {
    let up = ItemUpsert {
        library: lib,
        kind,
        parent: parent.map(ParentRef::Existing),
        existing: None,
        logical_key: name.into(),
        content_key: name.into(),
        title: name.into(),
        original_title: None,
        sort_title: name.into(),
        year: None,
        premiere_at: None,
        numbers: n,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    };
    ItemRepo::upsert_batch(st, vec![up]).unwrap()[0]
}

#[test]
fn a_bonus_does_not_keep_a_season_open() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    let new = NewLibrary {
        name: "Shows".into(),
        kind: LibraryKind::Shows,
        roots: vec!["/s".into()],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    };
    let lib = LibraryRepo::create(&st, new).unwrap().id;
    let new = NewUser {
        name: "ann".into(),
        password_hash: None,
        policy: Policy::default(),
        now: 1,
    };
    let user = UserRepo::create(&st, new).unwrap().id;
    let at = |season, episode| {
        Some(Numbers {
            season: Some(season),
            episode,
            ..Numbers::default()
        })
    };
    let mut seasons = Vec::new();
    for (show, first) in [("mixed", Some(1)), ("names only", None)] {
        let series = add(&st, lib, ItemKind::Series, None, show, None);
        let season = add(
            &st,
            lib,
            ItemKind::Season,
            Some(series),
            &format!("{show} 1"),
            at(1, None),
        );
        add(
            &st,
            lib,
            ItemKind::Episode,
            Some(season),
            &format!("{show} a"),
            at(1, first),
        );
        add(
            &st,
            lib,
            ItemKind::Episode,
            Some(season),
            &format!("{show} b"),
            at(1, None),
        );
        seasons.push((series, season));
    }
    let open = |id: Id| {
        let roots = [(id, ItemKind::Episode)];
        ItemRepo::unplayed_counts(&st, user, &Visibility::default(), &roots).unwrap()[&id]
    };
    let watched = |played| {
        let q = ItemQuery {
            kinds: vec![ItemKind::Series],
            user: Some(user),
            is_played: Some(played),
            limit: 10,
            ..ItemQuery::default()
        };
        let rows = ItemRepo::query(&st, &q).unwrap().items;
        rows.into_iter().map(|r| r.title).collect::<Vec<_>>()
    };
    let see = |key: &str| {
        let mut d = UserItemData::new(user, key.to_owned(), 5);
        d.played = true;
        UserItemDataRepo::set(&st, d).unwrap();
    };
    let ((mixed, season), (names, _)) = (seasons[0], seasons[1]);
    assert_eq!((open(mixed), open(season), open(names)), (1, 1, 2));
    see("mixed a");
    assert_eq!((open(mixed), open(season), open(names)), (0, 0, 2));
    assert_eq!(watched(true), ["mixed"]);
    assert_eq!(watched(false), ["names only"]);
    // With nothing but names, each of them counts.
    see("names only a");
    assert_eq!(open(names), 1);
    see("names only b");
    assert_eq!(open(names), 0);
}
