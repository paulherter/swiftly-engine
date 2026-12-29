#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use common::*;
use engine_domain::{Id, ItemRepo, UserItemDataRepo, UserRepo};
use engine_import::{Options, run};

fn opts(dry: bool) -> Options {
    Options {
        path_maps: vec![("/media".into(), "/data".into())],
        dry_run: dry,
    }
}

pub fn snapshot(s: &engine_import::Store) -> String {
    s.db()
        .read_blocking(|c| {
            let mut out = String::new();
            for q in [
                "SELECT name, COALESCE(password_hash,'-'), policy, config FROM user ORDER BY name",
                "SELECT hex(user_id), content_key, played, play_count, position_ms, is_favorite, COALESCE(rating,-1), COALESCE(last_played_at,-1) FROM user_item_data ORDER BY 1,2",
                "SELECT hex(id), added_at, added_pinned, metadata_at IS NULL FROM item ORDER BY 1",
                "SELECT hex(item_id), provider, external_id FROM provider_ref ORDER BY 1,2",
                "SELECT hex(old_id), hex(new_id) FROM item_redirect ORDER BY 1",
            ] {
                let mut st = c.prepare(q).unwrap();
                let n = st.column_count();
                let rows = st
                    .query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|")))
                    .unwrap();
                for r in rows {
                    out.push_str(&r.unwrap());
                    out.push('\n');
                }
                out.push_str("--\n");
            }
            Ok(out)
        })
        .unwrap()
}

fn user_id(s: &engine_import::Store, name: &str) -> Id {
    UserRepo::by_name(s, name).unwrap().unwrap().id
}

#[test]
fn dry_run_reports_and_writes_nothing() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    read_through(&w.store);
    let before = snapshot(&w.store);
    let r = run(&w.store, &jf.path, &opts(true)).unwrap();
    assert_eq!(snapshot(&w.store), before);
    assert!(r.dry_run);
    assert_eq!(r.users.in_jellyfin, 3);
    assert_eq!(r.users.created, 3);
    assert_eq!(r.users.admins, 1);
    assert_eq!(r.users.password_kept, 1);
    assert_eq!(r.users.reset_required, 2);
    assert_eq!(r.users.reset_names, ["kid", "old"]);
    assert!(
        r.notes
            .iter()
            .any(|n| n.starts_with("No password came along for kid, old.")),
        "{:?}",
        r.notes
    );
    assert_eq!(r.users.folder_limited, 1);
    assert_eq!(r.users.folder_limited_unresolved, 0);
    assert_eq!(r.users.with_avatar_in_db, 1);
    // movies: Heat by provider, Alien by path, Dune by name, one unmatched.
    let m = &r.items["movie"];
    assert_eq!(
        (m.total, m.by_provider, m.by_path, m.by_name, m.unmatched),
        (4, 1, 1, 1, 1)
    );
    let s = &r.items["series"];
    assert_eq!((s.total, s.by_name), (1, 1));
    assert_eq!(r.items["season"].by_structure, 1);
    assert_eq!(r.items["episode"].by_structure, 1);
    assert_eq!(r.unmatched_total, 1);
    assert_eq!(r.unmatched[0].name, "Not in the engine");
    assert!(r.unmatched[0].has_watch_data);
    assert_eq!(r.skipped_types["Audio"], 1);
    // The fixture's one played track is music the engine has no item for: read, counted, dropped.
    assert_eq!(r.data.played, 5);
    assert_eq!(r.data.resume, 1);
    assert_eq!(r.data.favourites, 2);
    assert_eq!(
        r.data.parked, 1,
        "the unmatched movie keeps its data under its TMDB key"
    );
    assert_eq!(r.data.dropped, 1);
}

#[test]
fn real_import_moves_users_state_dates_ids_and_redirects() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    read_through(&w.store);
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert!(!r.dry_run);

    // Users and passwords.
    let alice = UserRepo::by_name(&w.store, "ALICE").unwrap().unwrap();
    assert!(alice.policy.is_administrator);
    assert_eq!(alice.password_hash.as_deref(), Some(HASH_VECTOR));
    assert!(engine_auth::verify_password(
        alice.password_hash.as_deref().unwrap(),
        HASH_PASSWORD
    ));
    assert!(!engine_auth::verify_password(
        alice.password_hash.as_deref().unwrap(),
        "wrong"
    ));
    assert!(engine_auth::needs_rehash(
        alice.password_hash.as_deref().unwrap()
    ));
    let kid = UserRepo::by_name(&w.store, "kid").unwrap().unwrap();
    assert!(kid.password_hash.is_none());
    assert!(!kid.policy.enable_all_folders);
    assert_eq!(kid.policy.enabled_folders, vec![w.lib.id]);
    assert_eq!(kid.policy.parental_rating.as_deref(), Some("FSK 6"));
    // SEC-3: BlockUnratedItems and RemoteClientBitrateLimit come along (an unknown number is dropped).
    assert_eq!(
        kid.policy.block_unrated_items,
        vec![
            engine_domain::UnratedItem::Movie,
            engine_domain::UnratedItem::Series
        ]
    );
    // Jellyfin's list decides about unrated titles: what it leaves open stays visible.
    assert!(kid.policy.unrated_by_list);
    assert!(kid.policy.hides_unrated(engine_domain::ItemKind::Movie));
    assert!(!kid.policy.hides_unrated(engine_domain::ItemKind::Track));
    assert_eq!(kid.policy.remote_client_bitrate_limit, 4_000_000);
    assert!(alice.policy.block_unrated_items.is_empty());
    assert_eq!(alice.policy.remote_client_bitrate_limit, 0);
    assert_eq!(kid.config["password_reset_required"], true);
    assert!(
        kid.password_missing(),
        "none in the old server is not open here"
    );
    let old = UserRepo::by_name(&w.store, "old").unwrap().unwrap();
    assert!(old.password_hash.is_none());
    assert_eq!(old.config["password_reset_required"], true);

    // Watch state, keyed by the engine item's content key.
    let heat = UserItemDataRepo::get(&w.store, alice.id, "tmdb:movie:949")
        .unwrap()
        .unwrap();
    assert!(heat.played && heat.is_favorite);
    assert_eq!(heat.play_count, 2);
    assert_eq!(heat.last_played_at, Some(1_738_440_000_000));
    let alien = UserItemDataRepo::get(&w.store, alice.id, "fp:10:aa")
        .unwrap()
        .unwrap();
    assert_eq!(alien.position_ms, 3_600_000, "ticks / 10000");
    assert!(!alien.played);
    let ep = UserItemDataRepo::get(
        &w.store,
        alice.id,
        "name:series:thebattleforthemoney:2020:S1E1",
    )
    .unwrap()
    .unwrap();
    assert!(ep.played);
    let series = UserItemDataRepo::get(&w.store, kid.id, "name:series:thebattleforthemoney:2020")
        .unwrap()
        .unwrap();
    assert!(series.is_favorite);
    assert!(
        UserItemDataRepo::get(&w.store, alice.id, "tmdb:movie:424242")
            .unwrap()
            .unwrap()
            .played,
        "parked"
    );
    assert!(
        UserItemDataRepo::get(
            &w.store,
            UserRepo::by_name(&w.store, "old").unwrap().unwrap().id,
            "fp:10:bb"
        )
        .unwrap()
        .unwrap()
        .played
    );

    // Date added survives (pinned) and provider ids are corrected.
    let heat_item = ItemRepo::by_id(&w.store, w.ids["heat"]).unwrap().unwrap();
    assert_eq!(heat_item.added_at, 1_709_632_800_123);
    let series_item = ItemRepo::by_id(&w.store, w.ids["series"]).unwrap().unwrap();
    assert!(
        series_item
            .provider_ids
            .contains(&(engine_domain::Provider::Tmdb, "70252".into()))
    );
    assert!(
        series_item
            .provider_ids
            .contains(&(engine_domain::Provider::Tvdb, "311581".into()))
    );
    assert_eq!(r.changes.provider_ids_corrected, 1);

    // The old Jellyfin id resolves to the engine item.
    let old_id = Id::from_hex(&guid(1)).unwrap();
    assert_eq!(
        ItemRepo::by_id(&w.store, old_id).unwrap().unwrap().id,
        w.ids["heat"]
    );

    // A rescan with newer file dates does not move a pinned date.
    let mut again = vec![];
    let mut u = ItemRepo::by_id(&w.store, w.ids["heat"]).unwrap().unwrap();
    u.files.clear();
    again.push(engine_domain::ItemUpsert {
        library: w.lib.id,
        kind: engine_domain::ItemKind::Movie,
        parent: None,
        existing: Some(w.ids["heat"]),
        logical_key: u.logical_key.clone(),
        content_key: u.content_key.clone(),
        title: u.title.clone(),
        original_title: None,
        sort_title: u.sort_title.clone(),
        year: u.year,
        premiere_at: None,
        numbers: None,
        confidence: engine_domain::Confidence::Strict,
        provider_ids: vec![],
        files: vec![file(&w.lib, "Heat (1995)", "Heat.mkv", 1_000)],
    });
    ItemRepo::upsert_batch(&w.store, again).unwrap();
    assert_eq!(
        ItemRepo::by_id(&w.store, w.ids["heat"])
            .unwrap()
            .unwrap()
            .added_at,
        1_709_632_800_123
    );
}

/// "Played" on a series or season only sums up its episodes: they bring their marks, the series brings none.
#[test]
fn a_series_brings_its_favourite_but_no_played_mark() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let last = Some("2025-03-02 21:00:00");
    jf.data(1, 10, "s", true, 3, 0, true, last);
    jf.data(1, 11, "n", true, 1, 0, false, last);
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    // As without the two marks (`dry_run_reports_and_writes_nothing`), one favourite more.
    assert_eq!((r.data.played, r.data.favourites), (5, 3));
    let alice = user_id(&w.store, "alice");
    let of = |part: &str| {
        let key = format!("name:series:thebattleforthemoney:2020{part}");
        UserItemDataRepo::get(&w.store, alice, &key).unwrap()
    };
    let series = of("").unwrap();
    assert_eq!(
        (series.played, series.play_count, series.is_favorite),
        (false, 0, true)
    );
    assert!(of(":S1").is_none());
    assert!(of(":S1E1").unwrap().played);
}

#[test]
fn a_second_run_changes_nothing() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let after_first = snapshot(&w.store);
    let r2 = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert!(r2.is_noop(), "{r2:?}");
    assert_eq!(snapshot(&w.store), after_first);
    assert_eq!(r2.users.created, 0);
    assert_eq!(r2.users.existing, 3);
}

#[test]
fn engine_plays_that_are_newer_win_and_favourites_add_up() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let alice = user_id(&w.store, "alice");
    // Later, in the engine: Heat watched again, favourite removed.
    let mut d = UserItemDataRepo::get(&w.store, alice, "tmdb:movie:949")
        .unwrap()
        .unwrap();
    d.play_count = 3;
    d.is_favorite = false;
    d.last_played_at = Some(2_000_000_000_000);
    UserItemDataRepo::set(&w.store, d.clone()).unwrap();
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    let now = UserItemDataRepo::get(&w.store, alice, "tmdb:movie:949")
        .unwrap()
        .unwrap();
    assert_eq!(now.play_count, 3);
    assert_eq!(now.last_played_at, Some(2_000_000_000_000));
    // The Jellyfin favourite is added back (favourites union); everything else is the newer engine play.
    assert!(now.is_favorite);
    assert_eq!(r.data.updated, 1);
}

#[test]
fn not_a_jellyfin_database_is_a_clear_error() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("x.db");
    rusqlite::Connection::open(&p)
        .unwrap()
        .execute_batch("CREATE TABLE t(a)")
        .unwrap();
    let e = run(&w.store, &p, &opts(true)).unwrap_err().to_string();
    assert!(e.contains("not a Jellyfin"), "{e}");
    let e = run(&w.store, &dir.path().join("missing.db"), &opts(true))
        .unwrap_err()
        .to_string();
    assert!(e.contains("does not exist"), "{e}");
}

#[test]
fn the_source_file_is_never_modified() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let path = jf.path.clone();
    drop(jf);
    let before = std::fs::read(&path).unwrap();
    run(&w.store, &path, &opts(false)).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        names.len(),
        1,
        "no -wal/-journal files next to it: {names:?}"
    );
}

#[test]
fn jellyfin_names_an_episode_the_engine_could_only_number() {
    use engine_domain::ItemKind;
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // Jellyfin (TheTVDB) knows the real name; the engine's file said "Folge 1" at best.
    jf.c.execute(
        "UPDATE BaseItems SET Name = 'Das Finale' WHERE Id = ?1",
        rusqlite::params![guid(12)],
    )
    .unwrap();
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(r.changes.titles_set, 1, "{r:?}");
    let q = engine_domain::ItemQuery {
        kinds: vec![ItemKind::Episode],
        recursive: true,
        ..Default::default()
    };
    let eps = ItemRepo::query(&w.store, &q).unwrap().items;
    assert_eq!(eps.iter().filter(|e| e.title == "Das Finale").count(), 1);
    // a second run has nothing left to do
    assert!(run(&w.store, &jf.path, &opts(false)).unwrap().is_noop());
}

#[test]
fn avatars_copied_for_users_without_one_and_only_once() {
    use engine_auth::avatar::AvatarStore;
    use engine_import::{AvatarOptions, run_with_avatars};
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // The copies: `kid` (jellyfin user 2) has an avatar row; the file lies as `<jellyfin id>.png`.
    let images = tempfile::tempdir().unwrap();
    let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    std::fs::write(
        images
            .path()
            .join(format!("{}.png", Id::from_hex(&guid(2)).unwrap())),
        png,
    )
    .unwrap();
    let store_dir = tempfile::tempdir().unwrap();
    let avatars = AvatarStore::new(store_dir.path().join("avatars"));
    let ao = AvatarOptions {
        images_dir: images.path().to_path_buf(),
        store: avatars.clone(),
        urls: None,
    };

    // Dry run: counts, writes nothing (no user, no file).
    let before = snapshot(&w.store);
    let r = run_with_avatars(&w.store, &jf.path, &opts(true), Some(&ao)).unwrap();
    assert_eq!((r.users.avatars_copied, r.users.avatars_missing), (1, 0));
    assert_eq!(snapshot(&w.store), before);
    assert!(!store_dir.path().join("avatars").exists());

    // First real run WITHOUT the folder: users are created, no avatar, a note says why.
    let r = run_with_avatars(&w.store, &jf.path, &opts(false), None).unwrap();
    assert_eq!(r.users.avatars_copied, 0);
    assert!(r.notes.iter().any(|n| n.contains("imagesDir")));
    let kid = user_id(&w.store, "kid");
    assert!(!avatars.has(kid));

    // Second run WITH the folder fills the avatar of the user created before.
    let r = run_with_avatars(&w.store, &jf.path, &opts(false), Some(&ao)).unwrap();
    assert_eq!(r.users.avatars_copied, 1);
    let got = avatars.get(kid).unwrap();
    assert_eq!(std::fs::read(got.path).unwrap(), png);

    // Third run: nothing more to do, and a changed avatar is not overwritten.
    std::fs::write(
        images
            .path()
            .join(format!("{}.png", Id::from_hex(&guid(2)).unwrap())),
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 9],
    )
    .unwrap();
    let r = run_with_avatars(&w.store, &jf.path, &opts(false), Some(&ao)).unwrap();
    assert_eq!((r.users.avatars_copied, r.users.avatars_missing), (0, 0));
    assert_eq!(std::fs::read(avatars.get(kid).unwrap().path).unwrap(), png);
}

#[test]
fn avatar_files_outside_the_folder_or_of_the_wrong_type_are_not_used() {
    use engine_auth::avatar::AvatarStore;
    use engine_import::{AvatarOptions, run_with_avatars};
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let images = tempfile::tempdir().unwrap();
    // A GIF named .png is no avatar; a symlink out of the folder is not followed.
    std::fs::write(
        images
            .path()
            .join(format!("{}.png", Id::from_hex(&guid(2)).unwrap())),
        b"GIF89a....",
    )
    .unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(
        outside.path().join("a.png"),
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1],
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::fs::create_dir(images.path().join("config")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("a.png"),
            images.path().join("config/a.png"),
        )
        .unwrap();
    }
    let store_dir = tempfile::tempdir().unwrap();
    let ao = AvatarOptions {
        images_dir: images.path().to_path_buf(),
        store: AvatarStore::new(store_dir.path().join("avatars")),
        urls: None,
    };
    let r = run_with_avatars(&w.store, &jf.path, &opts(false), Some(&ao)).unwrap();
    assert_eq!((r.users.avatars_copied, r.users.avatars_missing), (0, 1));
}

/// Reports ask to import once more. What somebody marked as not watched here in between stays so.
#[test]
fn a_title_marked_unwatched_here_stays_unwatched_on_another_import() {
    let w = world();
    // After the plays of the old server, like in real life.
    w.store.set_now(1_760_000_000_000);
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let alice = user_id(&w.store, "alice");
    let heat = || {
        UserItemDataRepo::get(&w.store, alice, "tmdb:movie:949")
            .unwrap()
            .unwrap()
    };
    let mut d = heat();
    assert!(d.played);
    // What "mark as unwatched" writes (`userdata::set_played`).
    d.played = false;
    d.play_count = 0;
    d.position_ms = 0;
    d.last_played_at = None;
    d.updated_at = w.store.db().now() + 1_000;
    UserItemDataRepo::set(&w.store, d).unwrap();

    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    let now = heat();
    assert_eq!((now.played, now.play_count), (false, 0));
    assert_eq!(now.last_played_at, None);
    assert_eq!(r.data.updated, 0);

    // Watched there once more after that: the newer play counts.
    jf.c.execute(
        "UPDATE UserData SET LastPlayedDate = '2099-01-01 20:00:00' WHERE CustomDataKey = '949'",
        [],
    )
    .unwrap();
    run(&w.store, &jf.path, &opts(false)).unwrap();
    assert!(heat().played);
}

/// Between reading and writing the server goes on: somebody may be watching.
#[test]
fn what_is_watched_while_the_import_plans_is_kept() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    let alice = UserRepo::create(
        &w.store,
        engine_domain::NewUser {
            name: "alice".into(),
            password_hash: None,
            policy: engine_domain::Policy::default(),
            now: 1,
        },
    )
    .unwrap()
    .id;
    let reader = engine_import::JellyfinReader::new(&jf.path);
    let newer = 2_000_000_000_000;
    engine_import::internals::run_meanwhile(&w.store, &reader, &opts(false), &|| {
        let mut d = engine_domain::UserItemData::new(alice, "tmdb:movie:949".to_string(), newer);
        d.position_ms = 1_234_000;
        d.last_played_at = Some(newer);
        UserItemDataRepo::set(&w.store, d).unwrap();
    })
    .unwrap();
    let now = UserItemDataRepo::get(&w.store, alice, "tmdb:movie:949")
        .unwrap()
        .unwrap();
    assert_eq!(now.position_ms, 1_234_000);
    assert_eq!(now.last_played_at, Some(newer));
    assert!(!now.played);
}

/// An admin gave a film the right match by hand. Another import does not bring the old one back.
#[test]
fn a_match_fixed_by_hand_survives_another_import() {
    use engine_domain::{Provider, ProviderRef, ProviderRefRepo};
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    // The old server had the wrong film all along, with every id of it.
    jf.provider(1, "Imdb", "tt0113277");
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let heat = w.ids["heat"];
    // What `identify` writes.
    ProviderRefRepo::set(
        &w.store,
        ProviderRef {
            item_id: heat,
            provider: Provider::Tmdb,
            external_id: "123456".into(),
            confidence: Some(1.0),
            fetched_at: 5,
        },
    )
    .unwrap();
    ProviderRefRepo::set(
        &w.store,
        ProviderRef {
            item_id: heat,
            provider: Provider::Imdb,
            external_id: "tt9999999".into(),
            confidence: None,
            fetched_at: 5,
        },
    )
    .unwrap();
    let r = run(&w.store, &jf.path, &opts(false)).unwrap();
    assert_eq!(r.changes.provider_ids_corrected, 0);
    let ids: Vec<String> = ProviderRefRepo::list(&w.store, heat)
        .unwrap()
        .into_iter()
        .map(|p| p.external_id)
        .collect();
    assert!(ids.contains(&"123456".to_owned()), "{ids:?}");
    assert!(ids.contains(&"tt9999999".to_owned()), "{ids:?}");
}

/// The old server is still in use next to this one. A play there after the first import is a real one,
/// also when the row here was touched later without a play.
#[test]
fn a_play_on_the_old_server_after_the_first_import_counts() {
    let w = world();
    let dir = tempfile::tempdir().unwrap();
    let jf = jellyfin(dir.path());
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let alice = user_id(&w.store, "alice");
    let dune = ItemRepo::by_id(&w.store, w.ids["dune"])
        .unwrap()
        .unwrap()
        .content_key;
    // Marked as a favourite here and taken back, in the year 2100. Nothing was played.
    let row = engine_domain::UserItemData::new(alice, dune.clone(), 4_102_444_800_000);
    UserItemDataRepo::set(&w.store, row).unwrap();
    jf.data(1, 3, "k3", true, 1, 0, false, Some("2099-01-01 20:00:00"));
    run(&w.store, &jf.path, &opts(false)).unwrap();
    let now = UserItemDataRepo::get(&w.store, alice, &dune)
        .unwrap()
        .unwrap();
    assert!(now.played);
    assert_eq!(now.play_count, 1);
}
