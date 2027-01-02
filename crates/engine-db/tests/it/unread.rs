//! A title whose NFO file and rating nobody looked up yet: people with limits do not see it, in lists,
//! by its tags or in the apps that keep a copy. Everybody else sees it at once.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn open(dir: &Path) -> Store {
    Store::open(&dir.join("e.db"), DbOptions::default()).unwrap()
}

fn up(library: Id, kind: ItemKind, title: &str, parent: Option<ParentRef>) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent,
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("ck-{title}"),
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

/// A film, and a series with one episode.
fn fill(s: &Store) -> Vec<Id> {
    let lib = NewLibrary {
        name: "All".into(),
        kind: LibraryKind::Mixed,
        roots: vec![PathBuf::from("/a")],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    };
    let lib = LibraryRepo::create(s, lib).unwrap().id;
    let batch = vec![
        up(lib, ItemKind::Movie, "Film", None),
        up(lib, ItemKind::Series, "Show", None),
        up(lib, ItemKind::Season, "Season", Some(ParentRef::InBatch(1))),
        up(lib, ItemKind::Episode, "Part", Some(ParentRef::InBatch(2))),
    ];
    ItemRepo::upsert_batch(s, batch).unwrap()
}

fn person(s: &Store, name: &str, policy: Policy) -> User {
    let new = NewUser {
        name: name.into(),
        password_hash: None,
        policy,
        now: 1,
    };
    UserRepo::create(s, new).unwrap()
}

/// Every kind of limit, none of them about what the titles turn out to be.
fn limits() -> Vec<(&'static str, Policy)> {
    let p = Policy::default;
    vec![
        (
            "blocked",
            Policy {
                blocked_tags: vec!["horror".into()],
                ..p()
            },
        ),
        (
            "allowed",
            Policy {
                allowed_tags: vec!["kids".into()],
                ..p()
            },
        ),
        (
            "age",
            Policy {
                parental_rating: Some("PG-13".into()),
                unrated_by_list: true,
                ..p()
            },
        ),
        (
            "unrated",
            Policy {
                block_unrated_items: vec![UnratedItem::Music],
                ..p()
            },
        ),
    ]
}

/// What a person sees: in the list, title by title, and in an app with a copy. All three agree.
fn sees(s: &Store, u: &User) -> Vec<String> {
    let p = UserRepo::get(s, u.id).unwrap().unwrap().policy;
    let q = ItemQuery {
        recursive: true,
        visibility: p.visibility(),
        ..ItemQuery::default()
    };
    let mut list: Vec<String> = ItemRepo::query(s, &q)
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.title)
        .collect();
    list.sort();
    let all = ItemRepo::query(
        s,
        &ItemQuery {
            recursive: true,
            ..ItemQuery::default()
        },
    );
    let all = all.unwrap().items;
    let ids: Vec<Id> = all.iter().map(|i| i.id).collect();
    let many = ItemRepo::inherited_tags_many(s, &ids).unwrap();
    let mut single: Vec<String> = Vec::new();
    for i in &all {
        let tags = ItemRepo::inherited_tags(s, i.id).unwrap();
        let mut other = many.get(&i.id).cloned().unwrap_or_default();
        let mut mine = tags.clone();
        other.sort();
        mine.sort();
        assert_eq!(mine, other, "{}", i.title);
        let above = |id| ItemRepo::by_id(s, id).ok().flatten();
        if p.tags_allow(&tags) && p.can_see_inherited(i, || inherited_rating(i, above)) {
            single.push(i.title.clone());
        }
    }
    single.sort();
    assert_eq!(single, list, "{}", u.name);
    let mut copy: Vec<String> = SyncRepo::changes(s, u.id, None, 500)
        .unwrap()
        .changes
        .into_iter()
        .filter_map(|c| match c {
            SyncChange::Item(i) => Some(i.title),
            _ => None,
        })
        .collect();
    copy.sort();
    assert_eq!(copy, list, "{}", u.name);
    list
}

const ALL: [&str; 4] = ["Film", "Part", "Season", "Show"];

fn read(tags: &[&str], rating: Option<&str>) -> FirstRead {
    FirstRead {
        tags: Some(tags.iter().map(|t| (*t).to_owned()).collect()),
        rating: rating.map(str::to_owned),
        ..FirstRead::default()
    }
}

#[test]
fn a_new_title_waits_for_its_nfo_file_only_for_people_with_limits() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let free = person(&s, "free", Policy::default());
    let limited: Vec<User> = limits()
        .into_iter()
        .map(|(n, p)| person(&s, n, p))
        .collect();
    let ids = fill(&s);
    assert_eq!(sees(&s, &free), ALL);
    for u in &limited {
        assert_eq!(sees(&s, u), [""; 0], "{}", u.name);
    }
    assert!(MetaRepo::any_unread(&s, &ids[3..]).unwrap());

    // Everything but the series: its episode goes on waiting with it. An app that was up to date
    // hears of the film.
    let since: Vec<SyncPos> = limited
        .iter()
        .map(|u| SyncRepo::position(&s, u.id).unwrap())
        .collect();
    let harmless = || read(&["Kids"], Some("PG"));
    let reads = [0, 2, 3].map(|n| (ids[n], harmless())).to_vec();
    MetaRepo::first_read(&s, reads).unwrap();
    for (u, pos) in limited.iter().zip(since) {
        assert_eq!(sees(&s, u), ["Film"], "{}", u.name);
        let new = SyncRepo::changes(&s, u.id, Some(pos), 500).unwrap().changes;
        let film = |c: &SyncChange| matches!(c, SyncChange::Item(i) if i.title == "Film");
        assert!(new.iter().any(film), "{}", u.name);
    }
    MetaRepo::first_read(&s, vec![(ids[1], harmless())]).unwrap();
    for u in &limited {
        assert_eq!(sees(&s, u), ALL, "{}", u.name);
    }
    assert!(!MetaRepo::any_unread(&s, &ids).unwrap());
}

#[test]
fn what_the_file_says_counts_from_the_moment_it_was_read() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let l: Vec<User> = limits()
        .into_iter()
        .map(|(n, p)| person(&s, n, p))
        .collect();
    let ids = fill(&s);
    let reads = ids.iter().map(|i| (*i, read(&["Horror"], Some("R"))));
    let rated = MetaRepo::first_read(&s, reads.collect()).unwrap();
    assert_eq!(rated, ids);
    for u in &l[..3] {
        assert_eq!(sees(&s, u), [""; 0], "{}", u.name);
    }
    assert_eq!(sees(&s, &l[3]), ALL);
}

#[test]
fn a_file_that_can_not_be_read_keeps_its_title_back_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let kid = person(&s, "kid", limits().remove(0).1);
    let ids = fill(&s);
    let failed = FirstRead {
        failed: Some("unreadable".into()),
        ..FirstRead::default()
    };
    MetaRepo::first_read(&s, vec![(ids[0], failed)]).unwrap();
    assert_eq!(sees(&s, &kid), [""; 0]);
    // Not tried again and again, and it holds no notice up.
    assert!(!MetaRepo::unread(&s, false, 99).unwrap().contains(&ids[0]));
    assert_eq!(MetaRepo::unread(&s, true, 99).unwrap(), [ids[0]]);
    assert!(!MetaRepo::any_unread(&s, &ids[..1]).unwrap());
    let why = Unread {
        title: "Film".into(),
        why: "unreadable".into(),
    };
    assert_eq!(MetaRepo::unread_problems(&s, 9).unwrap(), (1, vec![why]));
    MetaRepo::first_read(&s, vec![(ids[0], FirstRead::default())]).unwrap();
    assert_eq!(sees(&s, &kid), ["Film"]);
    assert_eq!(MetaRepo::unread_problems(&s, 9).unwrap(), (0, vec![]));
}

/// No file says how old one has to be: the answer from the net is awaited, by who has an age limit.
#[test]
fn an_age_limit_waits_for_the_rating_from_the_net() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    let l: Vec<User> = limits()
        .into_iter()
        .map(|(n, p)| person(&s, n, p))
        .collect();
    let ids = fill(&s);
    let to_come = |yes| FirstRead {
        rating_to_come: yes,
        ..FirstRead::default()
    };
    let reads = ids.iter().zip([true, true, false, false]);
    MetaRepo::first_read(&s, reads.map(|(i, y)| (*i, to_come(y))).collect()).unwrap();
    let (blocked, age) = (&l[0], &l[2]);
    assert_eq!(sees(&s, blocked), ALL);
    assert_eq!(sees(&s, age), [""; 0]);
    MetaRepo::rating_read(&s, ids[0], Some("rating")).unwrap();
    assert_eq!(sees(&s, age), [""; 0]);
    assert_eq!(MetaRepo::unread_problems(&s, 9).unwrap().0, 1);
    // Nobody knows a rating for the film, the series has one.
    MetaRepo::rating_read(&s, ids[0], None).unwrap();
    assert_eq!(sees(&s, age), ["Film"]);
    let rated = MetaPatch {
        official_rating: Some("PG".into()),
        ..MetaPatch::default()
    };
    MetaRepo::apply_meta(&s, ids[1], rated, 2).unwrap();
    assert_eq!(sees(&s, age), ALL);
    assert_eq!(MetaRepo::unread_problems(&s, 9).unwrap().0, 0);
}

/// Titles from before the update were never read for this either.
#[test]
fn after_an_update_every_title_is_read_once() {
    let dir = tempfile::tempdir().unwrap();
    let s = open(dir.path());
    s.nothing_unread();
    let free = person(&s, "free", Policy::default());
    let l: Vec<User> = limits()
        .into_iter()
        .map(|(n, p)| person(&s, n, p))
        .collect();
    let ids = fill(&s);
    MetaRepo::apply_meta(&s, ids[0], MetaPatch::default(), 2).unwrap();
    assert!(sees(&s, &l[0]).len() == 4);
    s.db().close();
    drop(s);
    let c = rusqlite::Connection::open(dir.path().join("e.db")).unwrap();
    c.execute_batch("DROP TABLE item_unread").unwrap();
    // The state before migration 0071, whatever came after it.
    c.pragma_update(None, "user_version", 67).unwrap();
    drop(c);
    let s = open(dir.path());
    assert_eq!(sees(&s, &free), ALL);
    for u in &l {
        assert_eq!(sees(&s, u), [""; 0], "{}", u.name);
    }
    // Films and series first. The film was looked up before: nothing more to wait for.
    assert_eq!(MetaRepo::unread(&s, false, 2).unwrap().len(), 2);
    assert!(
        MetaRepo::unread(&s, false, 2)
            .unwrap()
            .iter()
            .all(|i| ids[..2].contains(i))
    );
    let to_come = FirstRead {
        rating_to_come: true,
        ..FirstRead::default()
    };
    let reads = ids[..2].iter().map(|i| (*i, to_come.clone())).collect();
    MetaRepo::first_read(&s, reads).unwrap();
    assert_eq!(sees(&s, &l[2]), ["Film"]);
}
