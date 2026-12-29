//! Behaviour of `FakeRepos`: the identity and path rules of the contract (ARCHITECTURE.md 2.2, 6.10).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::Duration;

use engine_domain::*;
use engine_testkit::{FakeEventSink, FakeHeaderProbe, FakeJobSink, FakeRepos};

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

fn library(repos: &FakeRepos, name: &str, roots: &[&str]) -> Library {
    LibraryRepo::create(
        repos,
        NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            roots: roots.iter().map(|r| p(r)).collect(),
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap()
}

fn file(library: Id, dir: &str, name: &str) -> FileUpsert {
    FileUpsert {
        dir: DirRef {
            library,
            abs_path: p(dir),
        },
        name: name.into(),
        size: 100,
        mtime_ns: 5,
        created_ms: None,
        inode: Some(77),
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 0,
        media: None,
        existing_file: None,
    }
}

fn item(library: Id, kind: ItemKind, title: &str, logical: &str, content: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: None,
        existing: None,
        logical_key: logical.into(),
        content_key: content.into(),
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

fn movie(library: Id, title: &str, dir: &str, name: &str, content: &str) -> ItemUpsert {
    let mut up = item(
        library,
        ItemKind::Movie,
        title,
        &format!("movie:{title}"),
        content,
    );
    up.files.push(file(library, dir, name));
    up
}

fn udata_get(repos: &FakeRepos, user: Id, key: &str) -> Option<UserItemData> {
    UserItemDataRepo::get(repos, user, key).unwrap()
}

fn udata_set(repos: &FakeRepos, data: UserItemData) {
    UserItemDataRepo::set(repos, data).unwrap();
}

fn lib_get(repos: &FakeRepos, id: Id) -> Library {
    LibraryRepo::get(repos, id).unwrap()
}

fn user(repos: &FakeRepos, name: &str) -> User {
    UserRepo::create(
        repos,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
    .unwrap()
}

#[test]
fn ids_are_not_derived_from_keys() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let a = item(
        lib.id,
        ItemKind::Movie,
        "Avatar",
        "movie:avatar:2009",
        "name:movie:avatar:2009",
    );
    let ids = repos.upsert_batch(vec![a.clone(), a]).unwrap();
    // The same keys twice in one library = two items (the folder is the identity; no unique key).
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[0].to_string(), "name:movie:avatar:2009");
    let found = repos
        .find_by_logical_key(lib.id, "movie:avatar:2009")
        .unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|c| !c.has_live_file));
}

#[test]
fn rename_and_move_keep_item_and_file_ids() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let id = repos
        .upsert_batch(vec![movie(
            lib.id,
            "Avatar",
            "/media/Filme/Avatar",
            "a.mkv",
            "fp:1:aa",
        )])
        .unwrap()[0];
    let before = repos.by_id(id).unwrap().unwrap();
    let file_id = before.files[0].id;

    // Rescan finds the same (dir, name): the scanner passes `existing`; the file row keeps its id.
    let mut again = movie(lib.id, "Avatar", "/media/Filme/Avatar", "a.mkv", "fp:1:aa");
    again.existing = Some(id);
    assert_eq!(repos.upsert_batch(vec![again]).unwrap(), vec![id]);
    assert_eq!(repos.by_id(id).unwrap().unwrap().files[0].id, file_id);

    // Move to another folder: same item id, new file row in the new dir.
    let mut moved = movie(
        lib.id,
        "Avatar",
        "/media/Filme/Avatar (2009)",
        "a.mkv",
        "fp:1:aa",
    );
    moved.existing = Some(id);
    assert_eq!(repos.upsert_batch(vec![moved]).unwrap(), vec![id]);
    assert_eq!(repos.all_items().len(), 1);
    // Without `existing_file` the new folder gets a NEW file row; the old row is left behind.
    let files = repos.by_id(id).unwrap().unwrap().files;
    assert!(files.iter().any(|f| f.id != file_id));
}

#[test]
fn a_moved_file_keeps_its_file_id_and_leaves_no_dead_row() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let id = repos
        .upsert_batch(vec![movie(
            lib.id,
            "Avatar",
            "/media/Filme/Avatar",
            "a.mkv",
            "fp:1:aa",
        )])
        .unwrap()[0];
    let file_id = repos.by_id(id).unwrap().unwrap().files[0].id;
    // The scanner no longer sees the file at its old place ...
    FileRepo::mark_missing(&repos, file_id, 10).unwrap();
    // ... finds it again by inode + size + mtime ...
    let found = repos.find_by_inode(lib.id, 100, 5, 77).unwrap();
    assert_eq!(
        found.iter().map(|f| f.id).collect::<Vec<_>>(),
        vec![file_id]
    );
    // ... and reports it as the same file in the new folder and under a new name.
    let mut moved = movie(
        lib.id,
        "Avatar",
        "/media/Filme/Avatar (2009)",
        "avatar.mkv",
        "fp:1:aa",
    );
    moved.existing = Some(id);
    moved.files[0].existing_file = Some(file_id);
    assert_eq!(repos.upsert_batch(vec![moved]).unwrap(), vec![id]);

    let files = repos.all_files();
    assert_eq!(files.len(), 1, "no dead row remains");
    assert_eq!(files[0].id, file_id, "file.id is stable on a move");
    assert_eq!(files[0].name, "avatar.mkv");
    assert_eq!(files[0].missing_since, None);
    let new_dir = DirRepo::find(
        &repos,
        &DirRef {
            library: lib.id,
            abs_path: p("/media/Filme/Avatar (2009)"),
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(files[0].dir_id, new_dir.id);
    assert_eq!(
        repos
            .find_by_dir_name(new_dir.id, "avatar.mkv")
            .unwrap()
            .map(|f| f.id),
        Some(file_id)
    );
    assert!(repos.find_by_inode(lib.id, 100, 5, 77).unwrap().is_empty());
    assert_eq!(repos.by_id(id).unwrap().unwrap().files[0].id, file_id);

    // An unknown `existing_file` fails and changes nothing.
    let mut bad = movie(lib.id, "Avatar", "/media/Filme/X", "x.mkv", "fp:1:aa");
    bad.existing = Some(id);
    bad.files[0].existing_file = Some(Id::from_bytes([9; 16]));
    assert_eq!(
        repos.upsert_batch(vec![bad]).unwrap_err(),
        EngineError::NotFound
    );
    assert_eq!(repos.all_files().len(), 1);
}

#[test]
fn same_file_in_two_libraries_is_two_items_with_shared_user_data() {
    let repos = FakeRepos::new();
    // Overlapping roots ACROSS libraries are fine (a 4K and a normal library over one folder).
    let normal = library(&repos, "Filme", &["/media/Filme"]);
    let uhd = library(&repos, "Filme 4K", &["/media/Filme"]);
    let key = "fp:100:abc";
    let ids = repos
        .upsert_batch(vec![
            movie(normal.id, "Avatar", "/media/Filme/Avatar", "a.mkv", key),
            movie(uhd.id, "Avatar", "/media/Filme/Avatar", "a.mkv", key),
        ])
        .unwrap();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(repos.all_dirs().len(), 2, "one dir row per library");
    assert_eq!(repos.all_files().len(), 2, "one file row per library");
    let who = user(&repos, "alice");
    let mut data = UserItemData::new(who.id, key, 10);
    data.played = true;
    udata_set(&repos, data);
    let played = repos
        .query(&ItemQuery {
            is_played: Some(true),
            user: Some(who.id),
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(played.total, Some(2), "both items share the user data");
}

#[test]
fn two_roots_with_the_same_subfolder_make_two_dir_rows() {
    let repos = FakeRepos::new();
    let lib = library(
        &repos,
        "Filme",
        &["/media/disk1/Filme", "/media/disk2/Filme"],
    );
    repos
        .upsert_batch(vec![
            movie(lib.id, "X", "/media/disk1/Filme/X", "x.mkv", "fp:1:1"),
            movie(lib.id, "X", "/media/disk2/Filme/X", "x.mkv", "fp:2:2"),
        ])
        .unwrap();
    assert_eq!(repos.all_dirs().len(), 2);
    assert_eq!(repos.all_files().len(), 2);
}

#[test]
fn overlapping_roots_are_rejected_inside_one_library() {
    let repos = FakeRepos::new();
    let err = LibraryRepo::create(
        &repos,
        NewLibrary {
            name: "L".into(),
            kind: LibraryKind::Movies,
            roots: vec![p("/media/a"), p("/media/a/b")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap_err();
    assert!(
        matches!(&err, EngineError::Invalid { field, .. } if field == "roots"),
        "{err:?}"
    );
    // disk1 and disk10 are different folders.
    let lib = library(&repos, "L", &["/media/disk1", "/media/disk10"]);
    assert!(
        repos
            .update_roots(lib.id, vec![p("/media/disk1"), p("/media/disk1/sub")])
            .is_err()
    );
    assert_eq!(
        lib_get(&repos, lib.id).roots,
        vec![p("/media/disk1"), p("/media/disk10")]
    );
}

#[test]
fn root_change_rewrites_prefixes_in_one_step_and_keeps_ids() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "L", &["/media/disk1", "/media/disk10"]);
    repos
        .upsert_batch(vec![
            movie(lib.id, "A", "/media/disk1/Filme/A", "a.mkv", "fp:1:1"),
            movie(lib.id, "B", "/media/disk10/Filme/B", "b.mkv", "fp:2:2"),
        ])
        .unwrap();
    let before: Vec<Id> = repos.all_dirs().iter().map(|d| d.id).collect();
    repos
        .change_roots(
            lib.id,
            vec![
                RootChange {
                    old: Some(p("/media/disk1")),
                    new: p("/mnt/d1"),
                },
                RootChange {
                    old: Some(p("/media/disk10")),
                    new: p("/media/disk10"),
                },
            ],
            50,
        )
        .unwrap();
    let mut paths: Vec<PathBuf> = repos.all_dirs().iter().map(|d| d.path.clone()).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![p("/media/disk10/Filme/B"), p("/mnt/d1/Filme/A")]
    );
    let after: Vec<Id> = repos.all_dirs().iter().map(|d| d.id).collect();
    assert_eq!(before, after, "dir ids stay");
    assert_eq!(repos.all_items().len(), 2, "items and files are untouched");
}

#[test]
fn two_folders_with_the_same_name_make_two_series_and_episodes_follow_their_folder() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let series = |folder: &str, key: &str| {
        let mut s = item(
            lib.id,
            ItemKind::Series,
            "The Office",
            "series:the office",
            key,
        );
        s.files = vec![];
        let _ = folder;
        s
    };
    let episode = |parent: usize, dir: &str, key: &str| {
        let mut e = item(
            lib.id,
            ItemKind::Episode,
            "Pilot",
            "episode:the office:S1E1",
            key,
        );
        e.parent = Some(ParentRef::InBatch(parent));
        e.files.push(file(lib.id, dir, "s01e01.mkv"));
        e
    };
    let ids = repos
        .upsert_batch(vec![
            series("The Office (US)", "name:series:the office:-"),
            episode(
                0,
                "/media/Serien/The Office (US)",
                "name:series:the office:-:S1E1",
            ),
            series("The Office (UK)", "name:series:the office:-"),
            episode(
                2,
                "/media/Serien/The Office (UK)",
                "name:series:the office:-:S1E1",
            ),
        ])
        .unwrap();
    assert_ne!(ids[0], ids[2]);
    let first = repos.by_id(ids[1]).unwrap().unwrap();
    let second = repos.by_id(ids[3]).unwrap().unwrap();
    assert_eq!(first.parent_id, Some(ids[0]));
    assert_eq!(second.parent_id, Some(ids[2]));
    assert_eq!(repos.all_dirs().len(), 2);
}

#[test]
fn in_batch_parent_must_come_first_and_a_failed_batch_changes_nothing() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let mut orphan = item(lib.id, ItemKind::Episode, "E", "e", "k:e");
    orphan.parent = Some(ParentRef::InBatch(1));
    let good = item(lib.id, ItemKind::Series, "S", "s", "k:s");
    let err = repos.upsert_batch(vec![good, orphan]).unwrap_err();
    assert!(matches!(err, EngineError::Invalid { .. }));
    assert!(
        repos.all_items().is_empty(),
        "the first item must not stay behind"
    );
}

#[test]
fn content_key_is_never_empty_and_never_the_item_id() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    assert!(
        repos
            .upsert_batch(vec![item(lib.id, ItemKind::Movie, "A", "a", "")])
            .is_err()
    );
    let id = repos
        .upsert_batch(vec![item(lib.id, ItemKind::Movie, "A", "a", "k")])
        .unwrap()[0];
    assert!(repos.set_content_key(id, "").is_err());
    assert!(repos.set_content_key(id, &id.to_string()).is_err());
}

#[test]
fn find_by_inode_only_returns_dead_rows_of_the_same_library() {
    let repos = FakeRepos::new();
    let a = library(&repos, "A", &["/media/a"]);
    let b = library(&repos, "B", &["/media/b"]);
    repos
        .upsert_batch(vec![
            movie(a.id, "X", "/media/a/X", "x.mkv", "fp:1:1"),
            movie(b.id, "X", "/media/b/X", "x.mkv", "fp:1:1"),
        ])
        .unwrap();
    // Alive: not a candidate.
    assert!(repos.find_by_inode(a.id, 100, 5, 77).unwrap().is_empty());
    let file_a = repos
        .all_files()
        .into_iter()
        .find(|f| f.dir_id == repos.all_dirs()[0].id)
        .unwrap();
    FileRepo::mark_missing(&repos, file_a.id, 50).unwrap();
    let found = repos.find_by_inode(a.id, 100, 5, 77).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, file_a.id);
    assert!(
        repos.find_by_inode(b.id, 100, 5, 77).unwrap().is_empty(),
        "library B's file is alive"
    );
    assert!(repos.find_by_inode(a.id, 100, 5, 78).unwrap().is_empty());
    // The dead item is a logical-key candidate without a live file.
    let candidates = repos.find_by_logical_key(a.id, "movie:X").unwrap();
    assert_eq!(candidates.len(), 1);
    assert!(!candidates[0].has_live_file);
}

#[test]
fn series_key_change_cascades_to_tree_and_user_data() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let old = "name:series:lost:2004";
    let ids = repos
        .upsert_batch(vec![
            item(lib.id, ItemKind::Series, "Lost", "series:lost", old),
            {
                let mut s = item(
                    lib.id,
                    ItemKind::Season,
                    "S1",
                    "season:lost:1",
                    &format!("{old}:S1"),
                );
                s.parent = Some(ParentRef::InBatch(0));
                s
            },
            {
                let mut e = item(
                    lib.id,
                    ItemKind::Episode,
                    "Pilot",
                    "episode:lost:S1E1",
                    &format!("{old}:S1E1"),
                );
                e.parent = Some(ParentRef::InBatch(1));
                e
            },
        ])
        .unwrap();
    let alice = user(&repos, "alice");
    for (key, last) in [(old.to_owned(), 5), (format!("{old}:S1E1"), 9)] {
        let mut d = UserItemData::new(alice.id, key, 1);
        d.last_played_at = Some(last);
        d.played = true;
        udata_set(&repos, d);
    }
    // A clash at the new key: an older row exists there; both are merged.
    let new = "tvdb:series:73739";
    let mut clash = UserItemData::new(alice.id, format!("{new}:S1E1"), 1);
    clash.last_played_at = Some(3);
    clash.play_count = 99;
    udata_set(&repos, clash);
    // An unrelated key stays.
    udata_set(
        &repos,
        UserItemData::new(alice.id, "name:series:other:-", 1),
    );

    repos.set_content_key(ids[0], new).unwrap();
    assert_eq!(repos.by_id(ids[0]).unwrap().unwrap().content_key, new);
    assert_eq!(
        repos.by_id(ids[1]).unwrap().unwrap().content_key,
        format!("{new}:S1")
    );
    assert_eq!(
        repos.by_id(ids[2]).unwrap().unwrap().content_key,
        format!("{new}:S1E1")
    );
    assert!(udata_get(&repos, alice.id, old).is_none());
    let moved = udata_get(&repos, alice.id, new).unwrap();
    assert_eq!(moved.content_key, new);
    let episode = udata_get(&repos, alice.id, &format!("{new}:S1E1")).unwrap();
    assert_eq!(episode.last_played_at, Some(9));
    assert_eq!(
        episode.play_count, 99,
        "a clash merges: the larger count stays"
    );
    assert!(udata_get(&repos, alice.id, "name:series:other:-").is_some());
}

#[test]
fn watched_state_survives_library_delete_and_recreate() {
    let repos = FakeRepos::new();
    let key = "tmdb:movie:19995";
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    repos
        .upsert_batch(vec![movie(
            lib.id,
            "Avatar",
            "/media/Filme/Avatar",
            "a.mkv",
            key,
        )])
        .unwrap();
    let alice = user(&repos, "alice");
    let mut data = UserItemData::new(alice.id, key, 1);
    data.played = true;
    udata_set(&repos, data);

    LibraryRepo::delete(&repos, lib.id).unwrap();
    assert!(
        repos.all_items().is_empty() && repos.all_files().is_empty() && repos.all_dirs().is_empty()
    );
    assert!(
        udata_get(&repos, alice.id, key).is_some(),
        "user data outlives the purge"
    );

    let again = library(&repos, "Filme", &["/media/Filme"]);
    let id = repos
        .upsert_batch(vec![movie(
            again.id,
            "Avatar",
            "/media/Filme/Avatar",
            "a.mkv",
            key,
        )])
        .unwrap()[0];
    let played = repos
        .query(&ItemQuery {
            is_played: Some(true),
            user: Some(alice.id),
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(
        played.items.iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![id]
    );
}

#[test]
fn an_old_id_resolves_through_the_redirect() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let new = repos
        .upsert_batch(vec![item(lib.id, ItemKind::Movie, "A", "a", "k:a")])
        .unwrap()[0];
    let old = Id::from_bytes([9; 16]);
    assert!(repos.by_id(old).unwrap().is_none());
    repos.add_redirect(old, new, "merge", 1).unwrap();
    assert_eq!(repos.by_id(old).unwrap().unwrap().id, new);
    let page = repos
        .query(&ItemQuery {
            ids: vec![old],
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
}

#[test]
fn query_filters_pages_and_clamps() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let ids = repos
        .upsert_batch(vec![
            item(lib.id, ItemKind::Series, "Zeta", "s:z", "k:z"),
            {
                let mut s = item(lib.id, ItemKind::Season, "S1", "s:z:1", "k:z:1");
                s.parent = Some(ParentRef::InBatch(0));
                s
            },
            {
                let mut e = item(lib.id, ItemKind::Episode, "Ep", "s:z:1:1", "k:z:1:1");
                e.parent = Some(ParentRef::InBatch(1));
                e
            },
            item(lib.id, ItemKind::Series, "Alpha", "s:a", "k:a"),
        ])
        .unwrap();
    let series = repos
        .query(&ItemQuery {
            kinds: vec![ItemKind::Series],
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(
        series
            .items
            .iter()
            .map(|i| i.title.as_str())
            .collect::<Vec<_>>(),
        ["Alpha", "Zeta"]
    );
    let direct = repos
        .query(&ItemQuery {
            parent: Some(ids[0]),
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(direct.total, Some(1));
    let deep = repos
        .query(&ItemQuery {
            parent: Some(ids[0]),
            recursive: true,
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(deep.total, Some(2));
    let page = repos
        .query(&ItemQuery {
            start: 1,
            limit: 1,
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!((page.items.len(), page.total, page.start), (1, Some(4), 1));
    let found = repos
        .query(&ItemQuery {
            search: Some("alp".into()),
            ..ItemQuery::default()
        })
        .unwrap();
    assert_eq!(found.total, Some(1));
    assert!(
        repos
            .query(&ItemQuery {
                is_played: Some(true),
                ..ItemQuery::default()
            })
            .is_err()
    );
    let counts = repos.children_counts(&[ids[0]]).unwrap();
    assert_eq!(
        counts[&ids[0]],
        ChildCounts {
            children: 1,
            recursive: 2,
            trailers: 0,
            features: 0
        }
    );
}

#[test]
fn jobs_enqueue_is_idempotent_and_fails_after_five_attempts() {
    let repos = FakeRepos::new();
    let spec = |prio| JobSpec {
        priority: prio,
        ..JobSpec::new(JobKind::Probe, "f1")
    };
    let id = repos.enqueue(spec(1), 0).unwrap();
    assert_eq!(
        repos.enqueue(spec(9), 0).unwrap(),
        id,
        "same (kind, key) = same job"
    );
    assert_eq!(
        repos.get_job(id).spec.priority,
        9,
        "waiting job gets the higher priority"
    );
    for attempt in 1..=5 {
        let job = repos.claim(JobKind::Probe, 100, 60_000).unwrap().unwrap();
        assert_eq!((job.id, job.attempts), (id, attempt));
        assert!(
            repos.claim(JobKind::Probe, 100, 60_000).unwrap().is_none(),
            "leased"
        );
        repos.fail(id, "boom", 100).unwrap();
    }
    let job = repos.get_job(id);
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.error.as_deref(), Some("boom"));
    // A finished job is queued again.
    assert_eq!(repos.enqueue(spec(1), 200).unwrap(), id);
    assert_eq!(repos.get_job(id).state, JobState::Queued);
    assert_eq!(repos.get_job(id).attempts, 0);
}

#[test]
fn expired_leases_go_back_to_queued() {
    let repos = FakeRepos::new();
    let id = repos
        .enqueue(JobSpec::new(JobKind::Scan, "lib"), 0)
        .unwrap();
    repos.claim(JobKind::Scan, 0, 60_000).unwrap().unwrap();
    assert_eq!(repos.requeue_expired(30_000).unwrap(), 0);
    assert_eq!(repos.requeue_expired(60_001).unwrap(), 1);
    assert_eq!(repos.get_job(id).state, JobState::Queued);
    let early = JobSpec {
        not_before: Some(500),
        ..JobSpec::new(JobKind::Probe, "later")
    };
    repos.enqueue(early, 0).unwrap();
    assert!(repos.claim(JobKind::Probe, 499, 1).unwrap().is_none());
    assert!(repos.claim(JobKind::Probe, 500, 1).unwrap().is_some());
}

#[test]
fn a_new_login_replaces_the_device_row() {
    let repos = FakeRepos::new();
    let alice = user(&repos, "alice");
    let device = |n: u8, hash: &str| Device {
        id: Id::from_bytes([n; 16]),
        user_id: alice.id,
        device_id: "phone".into(),
        name: "Phone".into(),
        app: "Swiftly".into(),
        app_version: "1".into(),
        token_hash: hash.into(),
        created_at: 1,
        last_seen_at: 1,
        last_ip: None,
        pin_login: false,
    };
    repos.replace_on_login(device(1, "h1")).unwrap();
    repos.replace_on_login(device(2, "h2")).unwrap();
    assert!(
        repos.by_token_hash("h1").unwrap().is_none(),
        "the old token is gone"
    );
    assert!(repos.by_token_hash("h2").unwrap().is_some());
    assert_eq!(repos.list_seen_since(0).unwrap().len(), 1);
    repos
        .touch(Id::from_bytes([2; 16]), 5_000, Some("10.0.0.2"))
        .unwrap();
    assert!(repos.list_seen_since(6_000).unwrap().is_empty());
    assert!(user_dup(&repos).is_err());
}

fn user_dup(repos: &FakeRepos) -> Result<User> {
    UserRepo::create(
        repos,
        NewUser {
            name: "ALICE".into(),
            password_hash: None,
            policy: Policy::default(),
            now: 1,
        },
    )
}

#[test]
fn fake_ports_record_and_answer() {
    let probe = FakeHeaderProbe::new();
    probe.insert(
        "a.mkv",
        Tier1Info {
            container: "matroska".into(),
            ..Tier1Info::default()
        },
    );
    probe.insert_error("bad.mkv", ProbeError::Corrupt);
    probe.set_delay(Duration::from_millis(1));
    let budget = ProbeBudget::local();
    assert_eq!(
        probe.probe(&p("/x/a.mkv"), budget).unwrap().container,
        "matroska"
    );
    assert_eq!(
        probe.probe(&p("/x/bad.mkv"), budget),
        Err(ProbeError::Corrupt)
    );
    assert_eq!(
        probe.probe(&p("/x/none.mkv"), budget),
        Err(ProbeError::Unsupported)
    );
    assert_eq!(probe.calls().len(), 3);

    let jobs = FakeJobSink::new();
    jobs.enqueue(JobSpec::new(JobKind::Probe, "k"));
    assert_eq!(jobs.jobs().len(), 1);

    let events = FakeEventSink::new();
    events.emit(Event::SessionsChanged);
    assert_eq!(events.take(), vec![Event::SessionsChanged]);
    assert!(events.events().is_empty());
}

#[test]
fn tier1_info_is_stored_with_the_file() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let mut up = movie(lib.id, "A", "/media/Filme/A", "a.mkv", "fp:1:1");
    up.files[0].probe_tier = 1;
    up.files[0].media = Some(Tier1Info {
        container: "matroska".into(),
        duration_ms: Some(1000),
        bitrate: None,
        streams: vec![StreamRow {
            idx: 0,
            width: Some(3840),
            ..StreamRow::default()
        }],
        tags: None,
    });
    let id = repos.upsert_batch(vec![up]).unwrap()[0];
    let row = repos.by_id(id).unwrap().unwrap();
    let info = repos.media_info(row.files[0].id).unwrap().unwrap();
    assert_eq!(info.streams[0].width, Some(3840));
    // Over budget at first, header read later.
    let mut late = movie(lib.id, "B", "/media/Filme/B", "b.mkv", "fp:2:2");
    late.files[0].probe_tier = 0;
    let late_id = repos.upsert_batch(vec![late]).unwrap()[0];
    let late_file = repos.by_id(late_id).unwrap().unwrap().files[0].id;
    repos.set_probe(late_file, info).unwrap();
    assert_eq!(
        FileRepo::get(&repos, late_file)
            .unwrap()
            .unwrap()
            .probe_tier,
        1
    );
}

trait JobPeek {
    fn get_job(&self, id: Id) -> JobRow;
}

impl JobPeek for FakeRepos {
    fn get_job(&self, id: Id) -> JobRow {
        JobRepo::get(self, id).unwrap().unwrap()
    }
}

// --- Review findings: live descendants, delete/purge, roots, search -----------------------

/// A tiny scanner step: the matching rule of ARCHITECTURE.md 2.2 over the repository only
/// (nothing hand-fed): `existing` is set only when exactly one candidate has no live file.
fn scan_node(repos: &FakeRepos, mut up: ItemUpsert, parent: Option<Id>) -> Id {
    let candidates = repos
        .find_by_logical_key(up.library, &up.logical_key)
        .unwrap();
    if let [only] = candidates.as_slice()
        && !only.has_live_file
    {
        up.existing = Some(only.id);
    }
    up.parent = parent.map(ParentRef::Existing);
    repos.upsert_batch(vec![up]).unwrap()[0]
}

/// Scans `series > season 1 > episode` of one folder; returns the three ids.
fn scan_series_folder(repos: &FakeRepos, lib: Id, dir: &str) -> [Id; 3] {
    let series = scan_node(
        repos,
        item(
            lib,
            ItemKind::Series,
            "The Office",
            "series:the office",
            "name:series:the office",
        ),
        None,
    );
    let season = scan_node(
        repos,
        item(
            lib,
            ItemKind::Season,
            "Season 1",
            "season:the office:1",
            "name:series:the office:S1",
        ),
        Some(series),
    );
    let mut ep = item(
        lib,
        ItemKind::Episode,
        "Pilot",
        "episode:the office:S1E1",
        "name:series:the office:S1E1",
    );
    ep.files.push(file(lib, dir, "e1.mkv"));
    let episode = scan_node(repos, ep, Some(season));
    [series, season, episode]
}

#[test]
fn live_files_below_a_series_make_it_a_live_candidate() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/The Office");
    for (id, key) in [(a[0], "series:the office"), (a[1], "season:the office:1")] {
        let found = repos.find_by_logical_key(lib.id, key).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, id);
        assert!(found[0].has_live_file, "{key} has a live episode below it");
    }
    // A second folder with the same name becomes its OWN series, season and episode.
    let b = scan_series_folder(&repos, lib.id, "/media/Serien/The Office (US)");
    assert!(a.iter().zip(b.iter()).all(|(x, y)| x != y));
    assert_eq!(repos.all_items().len(), 6);
    let season_b = repos.by_id(b[1]).unwrap().unwrap();
    assert_eq!(season_b.parent_id, Some(b[0]));
    let episode_b = repos.by_id(b[2]).unwrap().unwrap();
    assert_eq!(episode_b.parent_id, Some(b[1]));
}

#[test]
fn a_series_without_any_live_file_is_matched_again() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/The Office");
    let file_id = repos.by_id(a[2]).unwrap().unwrap().files[0].id;
    FileRepo::mark_missing(&repos, file_id, 10).unwrap();
    let found = repos
        .find_by_logical_key(lib.id, "series:the office")
        .unwrap();
    assert!(!found[0].has_live_file, "the only descendant file is gone");
    // The folder was renamed: the single dead candidate is reused at every level.
    let again = scan_series_folder(&repos, lib.id, "/media/Serien/The Office (2005)");
    assert_eq!(again, a);
    assert_eq!(repos.all_items().len(), 3);
}

#[test]
fn item_mark_missing_and_purge_remove_items_files_and_children() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/A");
    let keep = repos
        .upsert_batch(vec![movie(
            lib.id,
            "Keep",
            "/media/Serien/K",
            "k.mkv",
            "fp:2:2",
        )])
        .unwrap()[0];
    ItemRepo::mark_missing(&repos, &a, 100).unwrap();
    // The first timestamp wins.
    ItemRepo::mark_missing(&repos, &a[..1], 500).unwrap();
    assert_eq!(repos.by_id(a[0]).unwrap().unwrap().missing_since, Some(100));
    assert_eq!(repos.by_id(keep).unwrap().unwrap().missing_since, None);
    assert_eq!(
        ItemRepo::mark_missing(&repos, &[Id::from_bytes([9; 16])], 1).unwrap_err(),
        EngineError::NotFound
    );

    assert_eq!(
        repos.purge_missing_before(100).unwrap(),
        0,
        "strictly before"
    );
    assert_eq!(repos.all_items().len(), 4);
    assert_eq!(repos.purge_missing_before(101).unwrap(), 3);
    assert_eq!(repos.all_items().len(), 1);
    assert!(repos.by_id(a[0]).unwrap().is_none());
    assert_eq!(
        repos.all_files().len(),
        1,
        "the purged episode's file row is gone"
    );
    assert!(repos.by_id(keep).unwrap().is_some());

    // A rescan that sees the item again clears the mark (upsert) before the purge.
    ItemRepo::mark_missing(&repos, &[keep], 200).unwrap();
    let mut again = movie(lib.id, "Keep", "/media/Serien/K", "k.mkv", "fp:2:2");
    again.existing = Some(keep);
    repos.upsert_batch(vec![again]).unwrap();
    assert_eq!(repos.purge_missing_before(1000).unwrap(), 0);
}

fn names(list: &MissingTitles) -> Vec<&str> {
    list.titles.iter().map(|t| t.title.as_str()).collect()
}

#[test]
fn a_missing_series_is_one_entry_and_a_single_episode_names_its_series() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/A");
    let film = |t: &str, key| movie(lib.id, t, &format!("/media/Serien/{t}"), "f.mkv", key);
    let films = repos
        .upsert_batch(vec![film("Gone", "fp:1:1"), film("Keep", "fp:2:2")])
        .unwrap();
    ItemRepo::mark_missing(&repos, &a, 100).unwrap();
    ItemRepo::mark_missing(&repos, &films[..1], 200).unwrap();

    let all = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!((all.total, names(&all)), (2, vec!["Gone", "The Office"]));
    let (gone, office) = (&all.titles[0], &all.titles[1]);
    assert_eq!(
        (gone.id, gone.parts, gone.missing_since),
        (films[0], 0, 200)
    );
    assert_eq!((office.id, office.parts), (a[0], 1));
    assert_eq!((office.kind, &office.within), (ItemKind::Series, &None));
    assert!(!office.edited && !office.collected);
    // The second page belongs to the same list.
    let page = repos.missing_titles(lib.id, 1, 1).unwrap();
    assert_eq!((page.total, names(&page)), (2, vec!["The Office"]));
    assert_eq!(page.stamp, all.stamp);

    // The series is still there, one episode is not.
    let other = library(&repos, "Mehr", &["/media/Mehr"]);
    let b = scan_series_folder(&repos, other.id, "/media/Mehr/B");
    assert_eq!(repos.missing_titles(other.id, 0, 50).unwrap().total, 0);
    ItemRepo::mark_missing(&repos, &b[2..], 100).unwrap();
    let one = &repos.missing_titles(other.id, 0, 50).unwrap().titles[0];
    assert_eq!((one.id, one.kind), (b[2], ItemKind::Episode));
    assert_eq!(one.within.as_deref(), Some("The Office"));
}

#[test]
fn a_missing_photo_album_says_how_many_photos_go_with_it() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Fotos", &["/media/Fotos"]);
    let node = |kind, title: &str, parent| {
        let key = format!("photos:{title}");
        scan_node(&repos, item(lib.id, kind, title, &key, &key), parent)
    };
    let album = node(ItemKind::PhotoAlbum, "Rom", None);
    let all = [
        album,
        node(ItemKind::Photo, "1", Some(album)),
        node(ItemKind::Photo, "2", Some(album)),
        node(ItemKind::Video, "3", Some(album)),
    ];
    ItemRepo::mark_missing(&repos, &all, 100).unwrap();
    let list = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!((list.total, names(&list)), (1, vec!["Rom"]));
    assert_eq!(list.titles[0].parts, 3);
}

/// What was shown and confirmed is what goes. The same number of other titles is another list.
#[test]
fn a_removal_takes_the_list_that_was_shown_or_nothing() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let user = user(&repos, "anna");
    let film = |t: &str| {
        let (dir, key) = (format!("/media/Filme/{t}"), format!("name:movie:{t}"));
        movie(lib.id, t, &dir, &format!("{t}.mkv"), &key)
    };
    let ids = repos
        .upsert_batch(["A", "B", "C", "D"].map(film).to_vec())
        .unwrap();
    udata_set(&repos, UserItemData::new(user.id, "name:movie:B", 1));
    ItemRepo::mark_missing(&repos, &ids[..2], 100).unwrap();
    let there = |n: usize| repos.by_id(ids[n]).unwrap().is_some();
    let code = |r: Result<u32>| match r {
        Err(EngineError::Conflict { code, .. }) => code,
        other => panic!("{other:?}"),
    };

    // A is back and C went missing in a scan that began before the list was shown.
    let shown = repos.missing_titles(lib.id, 0, 50).unwrap();
    let mut back = film("A");
    back.existing = Some(ids[0]);
    repos.upsert_batch(vec![back]).unwrap();
    ItemRepo::mark_missing(&repos, &ids[2..3], 100).unwrap();
    let now = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!(now.total, shown.total);
    assert_eq!(
        code(repos.remove_missing(lib.id, &shown.stamp)),
        "missing_changed"
    );
    assert!((0..4).all(there), "nothing was removed");

    // While the library is read a title may come back at any moment.
    LibraryRepo::set_state(&repos, lib.id, &ScanState::Walking { dirs_seen: 1 }).unwrap();
    assert_eq!(
        code(repos.remove_missing(lib.id, &now.stamp)),
        "scan_running"
    );
    assert!((0..4).all(there), "nothing was removed");

    LibraryRepo::set_state(&repos, lib.id, &ScanState::Idle).unwrap();
    assert_eq!(repos.remove_missing(lib.id, &now.stamp).unwrap(), 2);
    assert_eq!(
        (0..4).map(there).collect::<Vec<_>>(),
        [true, false, false, true]
    );
    assert!(udata_get(&repos, user.id, "name:movie:B").is_some());
    assert_eq!(repos.missing_titles(lib.id, 0, 50).unwrap().total, 0);
}

/// A series, season or album nothing is in, not even something missing, is no title anybody lost.
#[test]
fn an_empty_shell_is_no_missing_title() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/A");
    let shell = |kind, title: &str, parent| {
        let key = format!("shell:{title}");
        scan_node(&repos, item(lib.id, kind, title, &key, &key), parent)
    };
    let series = shell(ItemKind::Series, "Empty", None);
    let season = shell(ItemKind::Season, "Empty 1", Some(series));
    let album = shell(ItemKind::Album, "Empty album", None);
    // One without episodes in a series that has some elsewhere goes with the series.
    let inside = shell(ItemKind::Season, "Season 2", Some(a[0]));
    let shells = [series, season, album];
    ItemRepo::mark_missing(&repos, &shells, 100).unwrap();
    ItemRepo::mark_missing(&repos, &[inside], 100).unwrap();
    let there = |id: &Id| repos.by_id(*id).unwrap().is_some();

    let none = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!((none.total, names(&none)), (0, vec![]));
    assert_eq!(repos.remove_missing(lib.id, &none.stamp).unwrap(), 0);
    assert!(shells.iter().chain([&inside]).all(there));

    ItemRepo::mark_missing(&repos, &a, 200).unwrap();
    let list = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!((list.total, names(&list)), (1, vec!["The Office"]));
    assert_eq!(list.titles[0].parts, 1);
    // One more shell is not another list.
    let late = shell(ItemKind::Series, "Late", None);
    ItemRepo::mark_missing(&repos, &[late], 300).unwrap();
    assert_eq!(repos.remove_missing(lib.id, &list.stamp).unwrap(), 1);
    assert!(!a.iter().chain([&inside]).any(there));
    assert!(shells.iter().all(there));
    // The nightly maintenance clears them away as before.
    assert_eq!(repos.purge_missing_in_library(lib.id, 1000).unwrap(), 4);
}

/// Only what is missing goes: a series whose own mark is stale still holds an episode.
#[test]
fn a_series_that_holds_a_visible_episode_is_not_missing() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Serien", &["/media/Serien"]);
    let a = scan_series_folder(&repos, lib.id, "/media/Serien/A");
    ItemRepo::mark_missing(&repos, &a[..2], 100).unwrap();
    let list = repos.missing_titles(lib.id, 0, 50).unwrap();
    assert_eq!(list.total, 0);
    assert_eq!(repos.remove_missing(lib.id, &list.stamp).unwrap(), 0);
    assert_eq!(repos.purge_missing_in_library(lib.id, 1000).unwrap(), 0);
    assert!(repos.by_id(a[2]).unwrap().is_some());
}

#[test]
fn file_and_dir_delete() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let id = repos
        .upsert_batch(vec![movie(
            lib.id,
            "A",
            "/media/Filme/A",
            "a.mkv",
            "fp:1:1",
        )])
        .unwrap()[0];
    let f = repos.by_id(id).unwrap().unwrap().files[0].clone();
    FileRepo::delete(&repos, f.id).unwrap();
    assert!(FileRepo::get(&repos, f.id).unwrap().is_none());
    assert!(repos.media_info(f.id).unwrap().is_none());
    assert_eq!(
        FileRepo::delete(&repos, f.id).unwrap_err(),
        EngineError::NotFound
    );
    assert!(repos.by_id(id).unwrap().unwrap().files.is_empty());

    // Deleting a dir takes its files with it.
    let id2 = repos
        .upsert_batch(vec![movie(
            lib.id,
            "B",
            "/media/Filme/B",
            "b.mkv",
            "fp:2:2",
        )])
        .unwrap()[0];
    let f2 = repos.by_id(id2).unwrap().unwrap().files[0].clone();
    DirRepo::delete(&repos, f2.dir_id).unwrap();
    assert!(DirRepo::get(&repos, f2.dir_id).unwrap().is_none());
    assert!(FileRepo::get(&repos, f2.id).unwrap().is_none());
    assert_eq!(
        DirRepo::delete(&repos, f2.dir_id).unwrap_err(),
        EngineError::NotFound
    );
    assert_eq!(repos.all_dirs().len(), 1, "the dir of the first file stays");
}

fn change(old: Option<&str>, new: &str) -> RootChange {
    RootChange {
        old: old.map(p),
        new: p(new),
    }
}

fn two_root_library(repos: &FakeRepos) -> Library {
    let lib = library(repos, "L", &["/media/disk1", "/media/disk2"]);
    repos
        .upsert_batch(vec![
            movie(lib.id, "A", "/media/disk1/A", "a.mkv", "fp:1:1"),
            movie(lib.id, "B", "/media/disk2/B", "b.mkv", "fp:2:2"),
        ])
        .unwrap();
    lib
}

fn dir_paths(repos: &FakeRepos) -> Vec<(PathBuf, Option<i64>)> {
    let mut v: Vec<_> = repos
        .all_dirs()
        .iter()
        .map(|d| (d.path.clone(), d.missing_since))
        .collect();
    v.sort();
    v
}

#[test]
fn update_roots_in_another_order_is_a_no_op() {
    let repos = FakeRepos::new();
    let lib = two_root_library(&repos);
    let before = dir_paths(&repos);
    let out = repos
        .update_roots(lib.id, vec![p("/media/disk2"), p("/media/disk1")])
        .unwrap();
    assert_eq!(
        out.roots,
        vec![p("/media/disk1"), p("/media/disk2")],
        "stored order stays"
    );
    assert_eq!(
        dir_paths(&repos),
        before,
        "nothing re-prefixed, nothing missing"
    );
}

#[test]
fn update_roots_removal_marks_dirs_missing_and_never_re_prefixes() {
    let repos = FakeRepos::new();
    let lib = two_root_library(&repos);
    repos.set_now(70);
    // Dropping the FIRST root must not turn disk2 into disk1's replacement.
    repos.update_roots(lib.id, vec![p("/media/disk2")]).unwrap();
    assert_eq!(lib_get(&repos, lib.id).roots, vec![p("/media/disk2")]);
    assert_eq!(
        dir_paths(&repos),
        vec![(p("/media/disk1/A"), Some(70)), (p("/media/disk2/B"), None)]
    );
    // Adding a root adds it and touches no dir.
    repos
        .update_roots(lib.id, vec![p("/media/disk2"), p("/media/disk3")])
        .unwrap();
    assert_eq!(dir_paths(&repos).len(), 2);
}

#[test]
fn change_roots_rename_keeps_ids_and_a_swap_is_planned_on_the_old_paths() {
    let repos = FakeRepos::new();
    let lib = two_root_library(&repos);
    let ids: Vec<Id> = repos.all_dirs().iter().map(|d| d.id).collect();
    // Rename disk1 and drop nothing; disk2 stays, listed in another order.
    let out = repos
        .change_roots(
            lib.id,
            vec![
                change(Some("/media/disk2"), "/media/disk2"),
                change(Some("/media/disk1"), "/mnt/d1"),
            ],
            80,
        )
        .unwrap();
    assert_eq!(out.roots, vec![p("/media/disk2"), p("/mnt/d1")]);
    assert_eq!(
        dir_paths(&repos),
        vec![(p("/media/disk2/B"), None), (p("/mnt/d1/A"), None)]
    );
    assert_eq!(
        repos.all_dirs().iter().map(|d| d.id).collect::<Vec<_>>(),
        ids
    );

    // Swap: both are re-prefixed from the OLD paths, so the result has no clash.
    repos
        .change_roots(
            lib.id,
            vec![
                change(Some("/media/disk2"), "/mnt/d1"),
                change(Some("/mnt/d1"), "/media/disk2"),
            ],
            81,
        )
        .unwrap();
    assert_eq!(
        dir_paths(&repos),
        vec![(p("/media/disk2/A"), None), (p("/mnt/d1/B"), None)]
    );

    // An `old` that is not a root of the library, or listed twice, is rejected.
    assert!(
        repos
            .change_roots(lib.id, vec![change(Some("/nope"), "/x")], 82)
            .is_err()
    );
    assert!(
        repos
            .change_roots(
                lib.id,
                vec![change(Some("/mnt/d1"), "/a"), change(Some("/mnt/d1"), "/b")],
                82
            )
            .is_err()
    );
    // A rename plus a removal: the removed root's dirs are missing, not re-prefixed.
    repos
        .change_roots(lib.id, vec![change(Some("/media/disk2"), "/media/new")], 90)
        .unwrap();
    assert_eq!(
        dir_paths(&repos),
        vec![(p("/media/new/A"), None), (p("/mnt/d1/B"), Some(90))]
    );
}

#[test]
fn search_is_prefix_on_sort_title_below_three_chars_and_substring_from_three() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]);
    let mut alpha = item(lib.id, ItemKind::Movie, "Alpha Dog", "movie:a", "k:a");
    alpha.sort_title = "alpha dog".into();
    let mut beta = item(lib.id, ItemKind::Movie, "The Alamo", "movie:b", "k:b");
    beta.sort_title = "alamo, the".into();
    beta.original_title = Some("Remember Zed".into());
    let mut gamma = item(lib.id, ItemKind::Movie, "Gamma", "movie:g", "k:g");
    gamma.sort_title = "gamma".into();
    repos.upsert_batch(vec![alpha, beta, gamma]).unwrap();
    let titles = |q: &str| -> Vec<String> {
        repos
            .query(&ItemQuery {
                search: Some(q.into()),
                ..ItemQuery::default()
            })
            .unwrap()
            .items
            .into_iter()
            .map(|i| i.title)
            .collect()
    };
    assert_eq!(
        titles("al"),
        vec!["The Alamo", "Alpha Dog"],
        "prefix on sort_title"
    );
    assert_eq!(titles("AL"), vec!["The Alamo", "Alpha Dog"]);
    assert!(
        titles("la").is_empty(),
        "1-2 chars never match inside the title"
    );
    assert_eq!(titles("g"), vec!["Gamma"]);
    assert_eq!(titles("lam"), vec!["The Alamo"], "substring from 3 chars");
    assert_eq!(
        titles("ZED"),
        vec!["The Alamo"],
        "original title, case-insensitive"
    );
    assert_eq!(titles("amm"), vec!["Gamma"]);
}

fn new_lib(name: &str, kind: LibraryKind, root: &str) -> NewLibrary {
    NewLibrary {
        name: name.into(),
        kind,
        roots: vec![p(root)],
        language: None,
        country: None,
        music_enabled: false,
        now: 1,
    }
}

/// Wizard step 2: new libraries and retyped ones get `kind_chosen` in one go; a retype marks
/// every folder unprocessed like `set_kind`.
#[test]
fn save_choices_creates_retypes_and_marks_every_library_chosen() {
    let repos = FakeRepos::new();
    let guessed = library(&repos, "Dokus", &["/media/Dokus"]);
    assert!(!guessed.kind_chosen, "a plain create is a guess");
    repos
        .upsert_batch(vec![movie(
            guessed.id,
            "A",
            "/media/Dokus/A",
            "a.mkv",
            "fp:1:1",
        )])
        .unwrap();
    let created = repos
        .save_choices(
            vec![new_lib("Serien", LibraryKind::Shows, "/media/Serien")],
            vec![(guessed.id, LibraryKind::Shows)],
        )
        .unwrap();
    assert_eq!(created.len(), 1);
    let serien = lib_get(&repos, created[0]);
    assert_eq!(
        (serien.kind, serien.kind_chosen),
        (LibraryKind::Shows, true)
    );
    let dokus = lib_get(&repos, guessed.id);
    assert_eq!((dokus.kind, dokus.kind_chosen), (LibraryKind::Shows, true));
    assert!(
        repos
            .all_dirs()
            .iter()
            .filter(|d| d.library == guessed.id)
            .all(|d| d.fingerprint == 0),
        "a retype must mark the folders unprocessed"
    );
    // The same type again keeps the flag and changes nothing else.
    repos
        .save_choices(vec![], vec![(guessed.id, LibraryKind::Shows)])
        .unwrap();
    assert!(lib_get(&repos, guessed.id).kind_chosen);
}

/// An error in the middle of the list (an empty name, an unknown id) leaves nothing behind: no
/// library made before it, no type changed, no flag set.
#[test]
fn save_choices_with_an_error_midway_writes_nothing() {
    let repos = FakeRepos::new();
    let guessed = library(&repos, "Dokus", &["/media/Dokus"]);
    let err = repos
        .save_choices(
            vec![
                new_lib("Serien", LibraryKind::Shows, "/media/Serien"),
                new_lib("  ", LibraryKind::Movies, "/media/Leer"),
            ],
            vec![(guessed.id, LibraryKind::Shows)],
        )
        .unwrap_err();
    assert!(
        matches!(&err, EngineError::Invalid { field, .. } if field == "name"),
        "{err:?}"
    );
    let err = repos
        .save_choices(
            vec![new_lib("Musik", LibraryKind::Music, "/media/Musik")],
            vec![
                (guessed.id, LibraryKind::Shows),
                (Id::from_bytes([9; 16]), LibraryKind::Shows),
            ],
        )
        .unwrap_err();
    assert!(matches!(err, EngineError::NotFound), "{err:?}");
    let libs = LibraryRepo::list(&repos).unwrap();
    assert_eq!(
        libs.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
        vec!["Dokus"],
        "a failed save made a library"
    );
    let dokus = lib_get(&repos, guessed.id);
    assert_eq!(
        (dokus.kind, dokus.kind_chosen),
        (LibraryKind::Movies, false),
        "a failed save changed the existing library"
    );
}

#[test]
fn excluded_kinds_and_distinct_years_follow_the_query() {
    let repos = FakeRepos::new();
    let lib = library(&repos, "Filme", &["/media/Filme"]).id;
    let other = library(&repos, "Mehr", &["/media/Mehr"]).id;
    let with_year = |mut up: ItemUpsert, y: Option<i32>| {
        up.year = y;
        up
    };
    repos
        .upsert_batch(vec![
            with_year(item(lib, ItemKind::Movie, "A", "movie:a", "a"), Some(2001)),
            with_year(item(lib, ItemKind::Movie, "B", "movie:b", "b"), Some(2001)),
            with_year(
                item(lib, ItemKind::Collection, "S", "set:s", "s"),
                Some(1999),
            ),
            with_year(item(lib, ItemKind::Movie, "C", "movie:c", "c"), None),
            with_year(
                item(other, ItemKind::Movie, "D", "movie:d", "d"),
                Some(2010),
            ),
        ])
        .unwrap();
    let mut q = ItemQuery {
        library: Some(lib),
        limit: 1,
        ..ItemQuery::default()
    };
    let years = |q: &ItemQuery| {
        let mut y = repos.distinct(q, Distinct::Year).unwrap();
        y.sort();
        y
    };
    assert_eq!(years(&q), ["1999", "2001"], "every match, not one page");
    q.filter.exclude_kinds = vec![ItemKind::Collection];
    assert_eq!(years(&q), ["2001"]);
    assert_eq!(repos.query(&q).unwrap().total, Some(3));
}
