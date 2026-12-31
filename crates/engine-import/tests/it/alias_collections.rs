#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Old user ids kept as aliases, and collections (box sets) imported by content.
use crate::common;

use common::*;
use engine_domain::{Id, UserRepo};
use engine_import::{Options, run};

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

fn members(s: &engine_import::Store) -> Vec<(String, String)> {
    s.db()
        .read_blocking(|c| {
            let mut st = c
                .prepare(
                    "SELECT k.title, m.title FROM collection_item ci \
                     JOIN item k ON k.id = ci.collection_id JOIN item m ON m.id = ci.item_id ORDER BY 1, ci.ord",
                )
                .unwrap();
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .unwrap();
            Ok(rows.map(Result::unwrap).collect())
        })
        .unwrap()
}

fn box_set(jf: &Jf, collection: u32, name: &str, children: &[u32]) {
    jf.item(
        collection,
        "MediaBrowser.Controller.Entities.Movies.BoxSet",
        name,
        None,
        None,
        None,
    );
    jf.c.execute_batch(
        "CREATE TABLE IF NOT EXISTS LinkedChildren (ParentId TEXT NOT NULL, ChildId TEXT NOT NULL, ChildType INTEGER NOT NULL, SortOrder INTEGER NOT NULL)",
    )
    .unwrap();
    for (i, ch) in children.iter().enumerate() {
        jf.c.execute(
            "INSERT INTO LinkedChildren(ParentId, ChildId, ChildType, SortOrder) VALUES (?1, ?2, 0, ?3)",
            rusqlite::params![guid(collection), guid(*ch), i as i64],
        )
        .unwrap();
    }
}

#[test]
fn old_user_ids_are_kept_as_aliases_once() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let dry = run(&w.store, &jf.path, &opts(true)).unwrap();
    assert_eq!(dry.users.aliases_added, 3);
    assert!(
        UserRepo::by_alias(&w.store, Id::from_hex(&guid(1)).unwrap())
            .unwrap()
            .is_none()
    );

    let first = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(first.users.aliases_added, 3);
    let alice = UserRepo::by_name(&w.store, "alice").unwrap().unwrap().id;
    let old = Id::from_hex(&guid(1)).unwrap();
    assert_eq!(UserRepo::by_alias(&w.store, old).unwrap(), Some(alice));
    assert_eq!(UserRepo::aliases(&w.store, alice).unwrap(), vec![old]);

    let second = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(second.users.aliases_added, 0);
    assert!(second.is_noop());
    assert_eq!(UserRepo::aliases(&w.store, alice).unwrap().len(), 1);
}

#[test]
fn an_engine_user_with_the_same_name_gets_the_alias_too() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let a = UserRepo::create(
        &w.store,
        engine_domain::NewUser {
            name: "Alice".into(),
            password_hash: None,
            policy: engine_domain::Policy::default(),
            now: 1,
        },
    )
    .unwrap();
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(r.users.existing, 1);
    assert_eq!(
        UserRepo::by_alias(&w.store, Id::from_hex(&guid(1)).unwrap()).unwrap(),
        Some(a.id)
    );
}

#[test]
fn collections_import_by_content_and_a_rerun_changes_nothing() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Heat and Alien match; item 20 has no engine item; 999 is no item at all.
    box_set(&jf, 40, "Classics", &[1, 2, 20, 999]);
    box_set(&jf, 41, "Nothing here", &[20]);

    let dry = run(&w.store, &jf.path, &opts(true)).unwrap();
    let c = &dry.collections;
    assert_eq!(
        (
            c.in_source,
            c.created,
            c.existing,
            c.members_added,
            c.members_unmatched,
            c.skipped_empty
        ),
        (2, 1, 0, 2, 2 + 1, 1)
    );
    assert!(members(&w.store).is_empty(), "a dry run writes nothing");
    assert!(!dry.skipped_types.contains_key("BoxSet"));

    run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(
        members(&w.store),
        vec![
            ("Classics".to_owned(), "Heat".to_owned()),
            ("Classics".to_owned(), "Alien".to_owned())
        ]
    );
    let again = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(again.collections.created, 0);
    assert_eq!(again.collections.existing, 1);
    assert_eq!(again.collections.members_added, 0);
    assert!(again.is_noop());
    assert_eq!(members(&w.store).len(), 2);
    let n: i64 = w
        .store
        .db()
        .read_blocking(|c| {
            Ok(
                c.query_row("SELECT count(*) FROM collection", [], |r| r.get(0))
                    .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(n, 1, "no duplicate collection after the second run");

    // A member added in Jellyfin later (Dune, matched by name) is added, nothing else changes.
    box_set(&jf, 42, "Extra", &[]);
    jf.c.execute(
        "INSERT INTO LinkedChildren(ParentId, ChildId, ChildType, SortOrder) VALUES (?1, ?2, 0, 9)",
        rusqlite::params![guid(40), guid(3)],
    )
    .unwrap();
    let third = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(third.collections.members_added, 1);
    assert_eq!(members(&w.store).len(), 3);
}

/// Jellyfin lets an admin rename somebody. The id stays, so it is still the same person here.
#[test]
fn somebody_renamed_in_the_old_server_stays_one_account() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let alice = UserRepo::by_name(&w.store, "alice").unwrap().unwrap().id;

    jf.c.execute(
        "UPDATE Users SET Username = 'Alice M' WHERE Id = ?1",
        [guid(1)],
    )
    .unwrap();
    // Seen there after the first move.
    jf.data(1, 3, "k3", true, 1, 0, false, Some("2025-06-01 21:00:00"));
    let second = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(second.users.created, 0);
    assert_eq!(second.users.existing, 3);
    assert!(
        UserRepo::by_name(&w.store, "Alice M").unwrap().is_none(),
        "no second account for the same person"
    );
    let dune = engine_domain::ItemRepo::by_id(&w.store, w.ids["dune"])
        .unwrap()
        .unwrap()
        .content_key;
    let seen = engine_domain::UserItemDataRepo::get(&w.store, alice, &dune).unwrap();
    assert!(
        seen.is_some_and(|d| d.played),
        "what they saw since is theirs"
    );
}

/// A collection or playlist none of whose titles is here is named beside the titles that are missing. One
/// that is empty on the old server is not: nothing is missing. The name of a private playlist is nobody
/// else's business: those are only counted.
#[test]
fn what_arrives_without_titles_is_named() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    box_set(&jf, 40, "Classics", &[1]);
    box_set(&jf, 41, "Nothing here", &[20]);
    box_set(&jf, 42, "Always empty", &[]);
    jf.playlist(778, "Gone", 1, &[20], &[]);
    jf.playlist(779, "gone", 2, &[20], &[]);
    jf.playlist(780, "Not yet", 1, &[], &[]);
    jf.playlist(781, "My secret", 1, &[20], &[]);
    jf.playlist(782, "For one", 1, &[20], &[]);
    let open = "UPDATE BaseItems SET Data = json_set(Data, '$.OpenAccess', json('true')) WHERE lower(Name) = 'gone'";
    assert_eq!(jf.c.execute(open, []).unwrap(), 2);
    let share =
        "UPDATE BaseItems SET Data = json_set(Data, '$.Shares', json(?1)) WHERE Name = 'For one'";
    let with = format!(r#"[{{"UserId":"{}","CanEdit":false}}]"#, guid(2));
    assert_eq!(jf.c.execute(share, [with]).unwrap(), 1);
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    let named = |kind: &str| -> Vec<_> {
        let of = r.unmatched.iter().filter(|u| u.kind == kind);
        of.map(|u| u.name.as_str()).collect()
    };
    assert_eq!(named("collection"), ["Nothing here"]);
    assert_eq!(named("playlist"), ["Gone", "gone"]);
    assert_eq!(r.unmatched_total as usize, r.unmatched.len() + 2);
    let text = serde_json::to_value(&r).unwrap();
    assert_eq!(text["playlists"]["private_empty"], 2);
    assert!(!text.to_string().contains("My secret") && !text.to_string().contains("For one"));
}

/// Seasons and episodes come over in a collection like films, but the engine shows only films, series and
/// videos in one: the report names those collections and says how many titles stay out of sight.
#[test]
fn collections_with_seasons_or_episodes_are_named() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    box_set(&jf, 40, "Films and series", &[1, 10]);
    box_set(&jf, 41, "Pilots", &[11, 12]);
    box_set(&jf, 42, "Mixed", &[1, 12, 20]);
    let want = serde_json::json!([{"name": "Mixed", "count": 1}, {"name": "Pilots", "count": 2}]);
    // The same in a dry run, the first run and one that finds them here already.
    for (dry, created, existing) in [(true, 3, 0), (false, 3, 0), (false, 0, 3)] {
        let r = run(&w.store, &jf.path, &opts(dry)).unwrap();
        assert_eq!(
            (r.collections.created, r.collections.existing),
            (created, existing)
        );
        let r = serde_json::to_value(&r).unwrap();
        let mut got = r["collections"]["not_shown"].clone();
        if let Some(l) = got.as_array_mut() {
            l.sort_by_key(|c| c["name"].to_string());
        }
        assert_eq!(got, want);
    }
    // They are in there all the same.
    let of = |name: &str| members(&w.store).iter().filter(|m| m.0 == name).count();
    assert_eq!((of("Pilots"), of("Mixed")), (2, 2));
}

/// Lists others could see too belong to one person here: the report says how many.
#[test]
fn shared_playlists_are_counted() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    jf.playlist(778, "For all", 1, &[1], &[]);
    jf.playlist(779, "For one", 1, &[1], &[]);
    jf.playlist(780, "Shared but gone", 1, &[20], &[]);
    let with = |name: &str, key: &str, value: String| {
        let sql = "UPDATE BaseItems SET Data = json_set(Data, ?2, json(?3)) WHERE Name = ?1";
        assert_eq!(jf.c.execute(sql, [name, key, &value]).unwrap(), 1);
    };
    let share = format!(r#"[{{"UserId":"{}","CanEdit":false}}]"#, guid(2));
    with("For all", "$.OpenAccess", "true".into());
    // The owner may stand there as well.
    let own = format!(r#"[{{"UserId":"{}","CanEdit":true}}]"#, guid(1));
    with("Friday", "$.Shares", own);
    with("For one", "$.Shares", share);
    with("Shared but gone", "$.OpenAccess", "true".into());
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    let r = serde_json::to_value(&r).unwrap();
    // "Friday" is for nobody else.
    assert_eq!(r["playlists"]["created"], 3);
    assert_eq!(r["playlists"]["shared"], 2);
}

/// Jellyfin allows two collections of one name; here they are one, with the titles of both.
#[test]
fn two_collections_of_one_name_keep_all_their_titles() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    box_set(&jf, 40, "Classics", &[1]);
    box_set(&jf, 41, "Classics", &[2]);
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!((r.collections.in_source, r.collections.created), (2, 1));
    assert_eq!(r.collections.members_added, 2);
    let mut have = members(&w.store);
    have.sort();
    assert_eq!(
        have,
        vec![
            ("Classics".to_owned(), "Alien".to_owned()),
            ("Classics".to_owned(), "Heat".to_owned())
        ]
    );
    assert!(run(&w.store, &jf.path, &opts(false)).unwrap().is_noop());
}

/// Two lists of one name are two lists for their owner; neither is lost, nor made twice.
#[test]
fn two_playlists_of_one_name_both_arrive() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Next to the "Friday" that is there already.
    jf.playlist(778, "Friday", 1, &[2], &[]);
    let lists = || -> Vec<(String, i64)> {
        w.store
            .db()
            .read_blocking(|c| {
                let mut st = c
                    .prepare(
                        "SELECT p.name, count(e.playlist_id) FROM playlist p \
                         LEFT JOIN playlist_entry e ON e.playlist_id = p.id GROUP BY p.id ORDER BY 1",
                    )
                    .unwrap();
                let rows = st
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .unwrap();
                Ok(rows.map(Result::unwrap).collect())
            })
            .unwrap()
    };
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!((r.playlists.in_source, r.playlists.created), (2, 2));
    let first = lists();
    let mut sizes: Vec<i64> = first.iter().map(|(_, n)| *n).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [1, 3], "{first:?}");

    let again = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!((again.playlists.created, again.playlists.existing), (0, 2));
    assert_eq!(lists(), first);
}

/// Names are compared without case, umlauts included: a second run finds what the first one made.
#[test]
fn names_that_start_with_an_umlaut_are_not_made_twice() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    box_set(&jf, 40, "Österreich", &[1]);
    jf.playlist(778, "Ärger", 1, &[2], &[]);
    let first = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!((first.collections.created, first.playlists.created), (1, 2));
    let again = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!((again.collections.created, again.playlists.created), (0, 0));
    assert_eq!(
        (again.collections.existing, again.playlists.existing),
        (1, 2)
    );
}

/// The old server gave the name of an account here to somebody else. They get a free name; the account
/// that has theirs stays with its person, and the preview says so.
#[test]
fn a_new_person_whose_name_is_taken_gets_a_free_one() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let alice = UserRepo::by_name(&w.store, "alice").unwrap().unwrap().id;
    jf.c.execute(
        "UPDATE Users SET Username = 'alice-admin' WHERE Id = ?1",
        [guid(1)],
    )
    .unwrap();
    jf.user(4, "alice", None, false, None);
    jf.data(4, 3, "k4", true, 1, 0, false, Some("2025-06-01 21:00:00"));
    let renamed = serde_json::json!([{ "from": "alice", "to": "alice (2)" }]);
    for (dry, created) in [(true, 1), (false, 1), (false, 0)] {
        let r = run(&w.store, &jf.path, &opts(dry)).unwrap();
        assert_eq!(r.users.created, created, "dry={dry}");
        let r = serde_json::to_value(r).unwrap();
        assert_eq!(r["users"]["renamed"], renamed, "dry={dry}");
    }
    let new = UserRepo::by_name(&w.store, "alice (2)").unwrap().unwrap();
    assert_eq!(
        UserRepo::by_alias(&w.store, Id::from_hex(&guid(4)).unwrap()).unwrap(),
        Some(new.id)
    );
    assert!(!new.policy.is_administrator);
    let dune = engine_domain::ItemRepo::by_id(&w.store, w.ids["dune"])
        .unwrap()
        .unwrap()
        .content_key;
    let seen = |u| {
        engine_domain::UserItemDataRepo::get(&w.store, u, &dune)
            .unwrap()
            .is_some_and(|d| d.played)
    };
    assert!(seen(new.id), "what they saw is with them");
    assert!(!seen(alice), "and not with the account of that name");
}

/// The first of two lists of one name had nothing for this server yet: the second keeps its name of the
/// first import when the first one arrives later.
#[test]
fn a_list_that_fills_up_later_takes_nothing_from_its_namesake() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    jf.playlist(778, "Later", 1, &[20], &[]);
    jf.playlist(779, "Later", 1, &[2], &[]);
    let titles = || -> Vec<String> {
        w.store
            .db()
            .read_blocking(|c| {
                let mut st = c
                    .prepare(
                        "SELECT i.title FROM playlist p JOIN playlist_entry e ON e.playlist_id = p.id \
                         JOIN item i ON i.id = e.item_id WHERE p.name LIKE 'Later%' ORDER BY 1",
                    )
                    .unwrap();
                let rows = st.query_map([], |r| r.get(0)).unwrap();
                Ok(rows.map(Result::unwrap).collect())
            })
            .unwrap()
    };
    run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(titles(), ["Alien"]);

    let raw = |n: u32| guid(n).replace('-', "").to_lowercase();
    jf.c.execute(
        "UPDATE BaseItems SET Data = replace(Data, ?2, ?3) WHERE Id = ?1",
        rusqlite::params![guid(778), raw(20), raw(1)],
    )
    .unwrap();
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(r.playlists.created, 1);
    assert_eq!(titles(), ["Alien", "Heat"], "each list once");
}
