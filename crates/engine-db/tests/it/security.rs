//! Security audit fixes: file modes, visibility in the query, device/api-key rules, input limits.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{Db, DbOptions, Store};
use engine_domain::*;

fn open() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    store.nothing_unread();
    (dir, store)
}

fn lib(s: &Store, name: &str, root: &str) -> Library {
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

fn user(s: &Store, name: &str, policy: Policy) -> User {
    UserRepo::create(
        s,
        NewUser {
            name: name.into(),
            password_hash: None,
            policy,
            now: 1,
        },
    )
    .unwrap()
}

fn movie(library: Id, title: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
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

#[cfg(unix)]
fn mode(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn files_and_backups_are_private() {
    // A loose umask must not matter: the file is created with 0600 before SQLite sees it.
    let (dir, s) = open();
    lib(&s, "L", "/m");
    let db = dir.path().join("e.db");
    assert_eq!(mode(&db), 0o600);
    for suffix in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{suffix}", db.display()));
        if p.exists() {
            assert_eq!(mode(&p), 0o600, "{suffix}");
        }
    }
    s.db()
        .backup_to(&dir.path().join("backups").join("n.db"))
        .unwrap();
    assert_eq!(mode(&dir.path().join("backups")), 0o700);
    assert_eq!(mode(&dir.path().join("backups").join("n.db")), 0o600);
}

#[cfg(unix)]
#[test]
fn pre_migration_backup_is_private() {
    // Simulate an older database: version 0 tables exist, user_version is lower than known.
    // With one migration only the backup helper's modes can be checked through backup_to above;
    // here the main file of an existing 0644 database is tightened on open.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.db");
    drop(Store::open(&path, DbOptions::default()).unwrap());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(Store::open(&path, DbOptions::default()).unwrap());
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn backup_target_must_be_a_plain_name_inside_the_backup_dir() {
    let (dir, s) = open();
    let b = dir.path().join("backups");
    for bad in [
        b.join("a b.db"),
        b.join("..").join("x.db"),
        dir.path().join("outside.db"),
        b.join("sub").join("x.db"),
    ] {
        assert!(s.db().backup_to(&bad).is_err(), "{}", bad.display());
    }
    #[cfg(unix)]
    {
        std::fs::create_dir_all(&b).unwrap();
        std::os::unix::fs::symlink(dir.path().join("victim"), b.join("link.db")).unwrap();
        assert!(
            s.db().backup_to(&b.join("link.db")).is_err(),
            "symlink target"
        );
        assert!(!dir.path().join("victim").exists());
    }
    s.db().backup_to(&b.join("ok-1.db")).unwrap();
}

#[test]
fn visibility_total_equals_can_see_count() {
    let (_d, s) = open();
    let l1 = lib(&s, "L1", "/a");
    let l2 = lib(&s, "L2", "/b");
    let ratings = [
        None,
        Some("G"),
        Some("PG"),
        Some("PG-13"),
        Some("R"),
        Some("FSK 12"),
        Some("junk"),
    ];
    for (i, r) in ratings.iter().enumerate() {
        for l in [&l1, &l2] {
            let id = ItemRepo::upsert_batch(&s, vec![movie(l.id, &format!("m{i}-{}", l.name))])
                .unwrap()[0];
            s.set_official_rating(id, *r).unwrap();
        }
    }
    let all = ItemRepo::query(
        &s,
        &ItemQuery {
            limit: 1000,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert_eq!(all.total, Some(14));
    let policies = [
        Policy::default(),
        Policy {
            parental_rating: Some("PG-13".into()),
            ..Policy::default()
        },
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![l1.id],
            ..Policy::default()
        },
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![l2.id],
            parental_rating: Some("PG".into()),
            ..Policy::default()
        },
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![],
            ..Policy::default()
        },
        Policy {
            parental_rating: Some("not a rating".into()),
            ..Policy::default()
        },
        // SEC-3: unrated (no rating, or one that cannot be read) is hidden without any age limit
        Policy {
            block_unrated_items: vec![UnratedItem::Movie],
            ..Policy::default()
        },
        Policy {
            block_unrated_items: vec![UnratedItem::Music],
            ..Policy::default()
        },
        Policy {
            block_unrated_items: vec![UnratedItem::Movie],
            parental_rating: Some("PG-13".into()),
            enable_all_folders: false,
            enabled_folders: vec![l1.id],
            ..Policy::default()
        },
        // As imported from Jellyfin: the limit judges known ratings, the list the unrated ones.
        Policy {
            parental_rating: Some("PG-13".into()),
            unrated_by_list: true,
            ..Policy::default()
        },
        Policy {
            parental_rating: Some("PG".into()),
            unrated_by_list: true,
            block_unrated_items: vec![UnratedItem::Movie],
            ..Policy::default()
        },
        Policy {
            parental_rating: Some("not a rating".into()),
            unrated_by_list: true,
            ..Policy::default()
        },
    ];
    for policy in policies {
        let expected = all.items.iter().filter(|i| policy.can_see(i)).count() as u64;
        let page = ItemRepo::query(
            &s,
            &ItemQuery {
                visibility: policy.visibility(),
                limit: 2,
                ..ItemQuery::default()
            },
        )
        .unwrap();
        assert_eq!(page.total, Some(expected), "{policy:?}");
        assert!(page.items.iter().all(|i| policy.can_see(i)), "{policy:?}");
        assert_eq!(page.items.len() as u64, expected.min(2));
    }
    // SEC-3: blocking unrated movies hides the two unrated and the two unreadable per library
    // (14 - 4 = 10); blocking another kind hides nothing.
    let count = |p: &Policy| {
        ItemRepo::query(
            &s,
            &ItemQuery {
                visibility: p.visibility(),
                limit: 1,
                ..ItemQuery::default()
            },
        )
        .unwrap()
        .total
    };
    let block = |k| Policy {
        block_unrated_items: vec![k],
        ..Policy::default()
    };
    assert_eq!(count(&block(UnratedItem::Movie)), Some(10));
    assert_eq!(count(&block(UnratedItem::Series)), Some(14));
}

#[test]
fn device_rules_idle_throttle_and_sign_out_everywhere() {
    let (_d, s) = open();
    let u = user(&s, "u", Policy::default());
    let now = 10_000_000_000_i64;
    s.set_now(now);
    let dev = |n: u8, hash: &str, id: &str, seen: i64| Device {
        id: Id::from_bytes([n; 16]),
        user_id: u.id,
        device_id: id.into(),
        name: "d".into(),
        app: "a".into(),
        app_version: "1".into(),
        token_hash: hash.into(),
        created_at: 1,
        last_seen_at: seen,
        last_ip: None,
        pin_login: false,
    };
    DeviceRepo::replace_on_login(&s, dev(1, "fresh", "d1", now - 1000)).unwrap();
    DeviceRepo::replace_on_login(&s, dev(2, "old", "d2", now - 91 * 24 * 3600 * 1000)).unwrap();
    DeviceRepo::replace_on_login(&s, dev(3, "third", "d3", now)).unwrap();
    assert!(DeviceRepo::by_token_hash(&s, "fresh").unwrap().is_some());
    assert!(
        DeviceRepo::by_token_hash(&s, "old").unwrap().is_none(),
        "idle for 91 days"
    );
    // touch: at most once per 60 s
    let id = Id::from_bytes([1; 16]);
    DeviceRepo::touch(&s, id, now - 1000 + 30_000, None).unwrap();
    assert_eq!(
        DeviceRepo::by_token_hash(&s, "fresh")
            .unwrap()
            .unwrap()
            .last_seen_at,
        now - 1000
    );
    DeviceRepo::touch(&s, id, now - 1000 + 60_000, None).unwrap();
    assert_eq!(
        DeviceRepo::by_token_hash(&s, "fresh")
            .unwrap()
            .unwrap()
            .last_seen_at,
        now + 59_000
    );
    assert_eq!(
        DeviceRepo::touch(&s, Id::from_bytes([9; 16]), now, None),
        Err(EngineError::NotFound)
    );
    // sign out everywhere except the current device
    assert_eq!(
        DeviceRepo::delete_for_user(&s, u.id, Some(Id::from_bytes([3; 16]))).unwrap(),
        2
    );
    assert!(DeviceRepo::by_token_hash(&s, "third").unwrap().is_some());
    assert!(DeviceRepo::by_token_hash(&s, "fresh").unwrap().is_none());
    assert_eq!(DeviceRepo::delete_for_user(&s, u.id, None).unwrap(), 1);
}

#[test]
fn api_keys_store_only_hashes() {
    let (_d, s) = open();
    let key = ApiKey {
        id: Id::from_bytes([1; 16]),
        name: "seerr".into(),
        key_hash: "abc123".into(),
        created_at: 1,
        last_used_at: None,
    };
    ApiKeyRepo::create(&s, key.clone()).unwrap();
    assert!(
        ApiKeyRepo::create(
            &s,
            ApiKey {
                id: Id::from_bytes([2; 16]),
                ..key.clone()
            }
        )
        .is_err()
    );
    assert_eq!(
        ApiKeyRepo::by_hash(&s, "abc123").unwrap(),
        Some(key.clone())
    );
    assert_eq!(ApiKeyRepo::by_hash(&s, "nope").unwrap(), None);
    assert_eq!(ApiKeyRepo::list(&s).unwrap(), vec![key.clone()]);
    let enc: Option<Vec<u8>> = s
        .db()
        .read_blocking(|c| {
            Ok(c.query_row("SELECT key_enc FROM api_key", [], |r| r.get(0))
                .unwrap())
        })
        .unwrap();
    assert!(enc.is_none(), "no readable key is stored");
    ApiKeyRepo::delete(&s, key.id).unwrap();
    assert_eq!(ApiKeyRepo::delete(&s, key.id), Err(EngineError::NotFound));
}

#[test]
fn input_limits_are_invalid_not_slow() {
    let (_d, s) = open();
    let many = |n: usize| (0..n as i32).collect::<Vec<_>>();
    let q = ItemQuery {
        years: many(501),
        ..ItemQuery::default()
    };
    assert!(matches!(
        ItemRepo::query(&s, &q),
        Err(EngineError::Invalid { .. })
    ));
    let q = ItemQuery {
        years: many(500),
        ..ItemQuery::default()
    };
    assert!(ItemRepo::query(&s, &q).is_ok());
    let q = ItemQuery {
        start: 10_000_001,
        ..ItemQuery::default()
    };
    assert!(matches!(
        ItemRepo::query(&s, &q),
        Err(EngineError::Invalid { .. })
    ));
    let q = ItemQuery {
        start: 10_000_000,
        ..ItemQuery::default()
    };
    assert!(ItemRepo::query(&s, &q).is_ok());
    let ids = (0..501u32).map(|i| Id::from_bytes([i as u8; 16])).collect();
    assert!(
        ItemRepo::query(
            &s,
            &ItemQuery {
                ids,
                ..ItemQuery::default()
            }
        )
        .is_err()
    );
}

#[test]
fn recursion_stops_at_depth_64() {
    let (_d, s) = open();
    let l = lib(&s, "L", "/m");
    let mut parent: Option<Id> = None;
    let mut all = Vec::new();
    for i in 0..70 {
        let mut it = movie(l.id, &format!("n{i}"));
        it.kind = ItemKind::Collection;
        it.parent = parent.map(ParentRef::Existing);
        let id = ItemRepo::upsert_batch(&s, vec![it]).unwrap()[0];
        all.push(id);
        parent = Some(id);
    }
    let q = ItemQuery {
        parent: Some(all[0]),
        recursive: true,
        limit: 1000,
        ..ItemQuery::default()
    };
    assert_eq!(ItemRepo::query(&s, &q).unwrap().total, Some(64));
    assert_eq!(
        ItemRepo::children_counts(&s, &[all[0]]).unwrap()[&all[0]].recursive,
        64
    );
}

#[test]
fn sync_limit_is_clamped_and_library_tombstones_respect_visibility() {
    let (_d, s) = open();
    let l1 = lib(&s, "Open", "/a");
    let l2 = lib(&s, "Secret", "/b");
    let seen = user(&s, "a", Policy::default());
    let blind = user(
        &s,
        "b",
        Policy {
            enable_all_folders: false,
            enabled_folders: vec![l1.id],
            ..Policy::default()
        },
    );
    for i in 0..5 {
        ItemRepo::upsert_batch(&s, vec![movie(l1.id, &format!("m{i}"))]).unwrap();
    }
    // limit 0 and a huge limit both work
    assert!(
        !SyncRepo::changes(&s, seen.id, None, 0)
            .unwrap()
            .changes
            .is_empty()
    );
    assert!(
        !SyncRepo::changes(&s, seen.id, None, u32::MAX)
            .unwrap()
            .has_more
    );
    let pa = SyncRepo::position(&s, seen.id).unwrap();
    let pb = SyncRepo::position(&s, blind.id).unwrap();
    LibraryRepo::delete(&s, l2.id).unwrap();
    let removed = |u: &User, p| {
        SyncRepo::changes(&s, u.id, Some(p), 100)
            .unwrap()
            .changes
            .iter()
            .any(|c| matches!(c, SyncChange::LibraryRemoved { .. }))
    };
    assert!(removed(&seen, pa));
    assert!(
        !removed(&blind, pb),
        "a user who could not see the library is not told"
    );
}

#[test]
fn db_open_refuses_nothing_new_for_plain_paths() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Db::open(&dir.path().join("x.db"), DbOptions::default()).is_ok());
}

/// SEC-3: an episode or season without its own rating counts as rated when an ancestor is; the
/// SQL filter and `can_see_inherited` agree.
#[test]
fn block_unrated_inherits_the_rating_of_the_series() {
    let (_d, s) = open();
    let l = lib(&s, "L", "/a");
    let mut rows = Vec::new();
    for (i, (kind, title)) in [
        (ItemKind::Series, "Rated"),
        (ItemKind::Season, "Rated S1"),
        (ItemKind::Episode, "Rated E1"),
        (ItemKind::Series, "Bare"),
        (ItemKind::Season, "Bare S1"),
        (ItemKind::Episode, "Bare E1"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut up = movie(l.id, title);
        up.kind = kind;
        up.content_key = format!("k{i}");
        up.logical_key = format!("series:{title}");
        up.parent = (i % 3 != 0).then(|| ParentRef::InBatch(i - 1));
        rows.push(up);
    }
    let ids = ItemRepo::upsert_batch(&s, rows).unwrap();
    s.set_official_rating(ids[0], Some("TV-14")).unwrap();
    let policy = Policy {
        block_unrated_items: vec![UnratedItem::Series],
        ..Policy::default()
    };
    let page = ItemRepo::query(
        &s,
        &ItemQuery {
            visibility: policy.visibility(),
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    let got: Vec<&str> = page.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(page.total, Some(3), "{got:?}");
    assert!(got.iter().all(|t| t.starts_with("Rated")), "{got:?}");
    // the Rust rule gives the same answer for every row
    for id in &ids {
        let row = ItemRepo::by_id(&s, *id).unwrap().unwrap();
        let rust = policy.can_see_inherited(&row, || {
            inherited_rating(&row, |p| ItemRepo::by_id(&s, p).unwrap())
        });
        assert_eq!(rust, got.contains(&row.title.as_str()), "{}", row.title);
    }
    // without the block everything is visible
    assert_eq!(
        ItemRepo::query(
            &s,
            &ItemQuery {
                limit: 100,
                ..ItemQuery::default()
            }
        )
        .unwrap()
        .total,
        Some(6)
    );
}

/// Age limit: an episode or season without its own rating inherits the series rating (Jellyfin);
/// the SQL filter and `can_see_inherited` agree.
#[test]
fn age_limit_inherits_the_rating_of_the_series() {
    let (_d, s) = open();
    let l = lib(&s, "L", "/a");
    let mut rows = Vec::new();
    for (i, (kind, title)) in [
        (ItemKind::Series, "Kids"),
        (ItemKind::Season, "Kids S1"),
        (ItemKind::Episode, "Kids E1"),
        (ItemKind::Series, "Adult"),
        (ItemKind::Season, "Adult S1"),
        (ItemKind::Episode, "Adult E1"),
        (ItemKind::Series, "Bare"),
        (ItemKind::Season, "Bare S1"),
        (ItemKind::Episode, "Bare E1"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut up = movie(l.id, title);
        up.kind = kind;
        up.content_key = format!("k{i}");
        up.logical_key = format!("series:{title}");
        up.parent = (i % 3 != 0).then(|| ParentRef::InBatch(i - 1));
        rows.push(up);
    }
    let ids = ItemRepo::upsert_batch(&s, rows).unwrap();
    s.set_official_rating(ids[0], Some("TV-Y7")).unwrap();
    s.set_official_rating(ids[3], Some("TV-MA")).unwrap();
    let policy = Policy {
        parental_rating: Some("TV-14".into()),
        ..Policy::default()
    };
    let page = ItemRepo::query(
        &s,
        &ItemQuery {
            visibility: policy.visibility(),
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    let got: Vec<&str> = page.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(page.total, Some(3), "{got:?}");
    assert!(got.iter().all(|t| t.starts_with("Kids")), "{got:?}");
    for id in &ids {
        let row = ItemRepo::by_id(&s, *id).unwrap().unwrap();
        let rust = policy.can_see_inherited(&row, || {
            inherited_rating(&row, |p| ItemRepo::by_id(&s, p).unwrap())
        });
        assert_eq!(rust, got.contains(&row.title.as_str()), "{}", row.title);
    }
}

/// Extras hang under their movie: a plain query never returns them, a query naming the kind does,
/// the counts split trailers from features, and sync never carries them.
#[test]
fn extras_stay_out_of_lists_and_sync_but_are_counted() {
    let (_d, s) = open();
    let l = lib(&s, "L", "/a");
    let parent = ItemRepo::upsert_batch(&s, vec![movie(l.id, "Heat")]).unwrap()[0];
    let content = ItemRepo::by_id(&s, parent).unwrap().unwrap().content_key;
    let mut rows = Vec::new();
    for (kind, name) in [
        (ExtraType::Trailer, "teaser"),
        (ExtraType::Featurette, "making"),
        (ExtraType::Other, "bloopers"),
    ] {
        let mut up = movie(l.id, name);
        up.kind = ItemKind::Extra;
        up.parent = Some(ParentRef::Existing(parent));
        up.logical_key = extra_logical_key(kind, &content, name);
        up.content_key = up.logical_key.clone();
        rows.push(up);
    }
    ItemRepo::upsert_batch(&s, rows).unwrap();
    let all = ItemRepo::query(
        &s,
        &ItemQuery {
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert_eq!(all.total, Some(1));
    assert_eq!(all.items[0].id, parent);
    let kids = ItemRepo::query(
        &s,
        &ItemQuery {
            parent: Some(parent),
            kinds: vec![ItemKind::Extra],
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert_eq!(kids.total, Some(3));
    let recursive = ItemRepo::query(
        &s,
        &ItemQuery {
            parent: Some(parent),
            recursive: true,
            limit: 100,
            ..ItemQuery::default()
        },
    )
    .unwrap();
    assert_eq!(recursive.total, Some(0));
    let c = ItemRepo::children_counts(&s, &[parent]).unwrap()[&parent];
    assert_eq!(
        (c.children, c.recursive, c.trailers, c.features),
        (0, 0, 1, 2)
    );
    let mut types: Vec<_> = kids
        .items
        .iter()
        .filter_map(|i| extra_type_of(&i.logical_key))
        .collect();
    types.sort();
    assert_eq!(
        types,
        vec![ExtraType::Trailer, ExtraType::Featurette, ExtraType::Other]
    );
    let u = user(&s, "u", Policy::default());
    let batch = SyncRepo::changes(&s, u.id, None, 100).unwrap();
    let synced: Vec<ItemKind> = batch
        .changes
        .iter()
        .filter_map(|c| match c {
            SyncChange::Item(r) => Some(r.kind),
            _ => None,
        })
        .collect();
    assert_eq!(synced, vec![ItemKind::Movie]);
}
