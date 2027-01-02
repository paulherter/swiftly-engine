//! A2.1: `Items/Latest` and search over a real SQLite database. Two guards:
//!
//! * a differential: 20 users (admin, restricted, rating-limited, folder subsets) x 4 libraries
//!   x group on/off x limits, plus search, return exactly the items recorded in
//!   `golden/latest_search.txt`. The golden was written by the code before the speed-up; a change
//!   of it is its own commit with the reason. `Policy::can_see` stays the only visibility filter.
//! * the statement count of one call is pinned, so a per-row read cannot creep back in.
//!
//! Write the golden again only on purpose: `GOLDEN_WRITE=1 cargo test -p engine-bench --test it`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write as _;
use std::sync::Arc;

use engine_core::{Core, CoreConfig, Repos, Session};
use engine_db::{DbOptions, Store, read_statements};
use engine_domain::{
    Confidence, Device, Id, ItemKind, ItemQuery, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo,
    NewLibrary, NewUser, Numbers, ParentRef, Policy, SortField, SortOrder, User, UserRepo,
};

struct World {
    core: Core,
    libs: [Id; 4],
    users: Vec<User>,
    _dir: tempfile::TempDir,
}

fn upsert(library: Id, kind: ItemKind, title: &str, key: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind,
        parent: None,
        existing: None,
        logical_key: format!("{kind}:{key}"),
        content_key: format!("name:{kind}:{key}"),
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

/// `scale` = series per library; every series has 3 episodes, every library 3x`scale` movies.
fn world(scale: usize) -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    // The titles are put in by hand, no NFO file has to be read before a person with an age limit may see them.
    store.nothing_unread();
    store.set_now(1_000);
    let mk_lib = |name: &str, kind: LibraryKind| {
        LibraryRepo::create(
            &store,
            NewLibrary {
                name: name.into(),
                kind,
                roots: vec![format!("/{name}").into()],
                language: None,
                country: None,
                music_enabled: false,
                now: 1,
            },
        )
        .unwrap()
        .id
    };
    let libs = [
        mk_lib("tv-a", LibraryKind::Shows),
        mk_lib("tv-b", LibraryKind::Shows),
        mk_lib("films", LibraryKind::Movies),
        mk_lib("tv-kids", LibraryKind::Shows),
    ];
    let mut clock = 1_000i64;
    let mut tick = |n: i64| {
        clock += n;
        store.set_now(clock);
    };
    // A few titles repeat across libraries on purpose (one title in two folders shows once).
    let names = [
        "Alpha",
        "Beta",
        "Gamma",
        "Same Name",
        "Delta",
        "Omega",
        "Night",
        "Star",
    ];
    for round in 0..3u32 {
        for (li, lib) in libs.iter().enumerate() {
            if li == 2 {
                continue;
            }
            for n in 0..scale {
                let title = names[(n + li) % names.len()];
                let key = format!("{li}-{n}-{title}");
                let mut ep = upsert(
                    *lib,
                    ItemKind::Episode,
                    &format!("{key} e{round}"),
                    &format!("{key}-e{round}"),
                );
                ep.numbers = Some(Numbers {
                    season: Some(1),
                    episode: Some(round + 1),
                    ..Numbers::default()
                });
                tick(3);
                if round == 0 {
                    let mut series = upsert(*lib, ItemKind::Series, title, &key);
                    series.year = Some(2000 + (n % 20) as i32);
                    let mut season = upsert(
                        *lib,
                        ItemKind::Season,
                        &format!("{key} s1"),
                        &format!("{key}-s1"),
                    );
                    season.parent = Some(ParentRef::InBatch(0));
                    ep.parent = Some(ParentRef::InBatch(1));
                    let ids = ItemRepo::upsert_batch(&store, vec![series, season, ep]).unwrap();
                    if n % 3 == 1 {
                        store.set_official_rating(ids[0], Some("TV-MA")).unwrap();
                    } else if n % 3 == 2 {
                        store.set_official_rating(ids[0], Some("TV-Y")).unwrap();
                    }
                } else {
                    let season = store
                        .all_items()
                        .into_iter()
                        .find(|r| r.logical_key == format!("season:{key}-s1"))
                        .unwrap()
                        .id;
                    ep.parent = Some(ParentRef::Existing(season));
                    ItemRepo::upsert_batch(&store, vec![ep]).unwrap();
                }
            }
        }
        for m in 0..scale * 3 {
            tick(2);
            let title = format!("Movie {} {round}", names[m % names.len()]);
            let movie = upsert(libs[2], ItemKind::Movie, &title, &format!("m{m}-{round}"));
            let ids = ItemRepo::upsert_batch(&store, vec![movie]).unwrap();
            if m % 4 == 1 {
                store.set_official_rating(ids[0], Some("R")).unwrap();
            }
        }
    }
    let mut users = Vec::new();
    for i in 0..20usize {
        let policy = match i {
            0 => Policy {
                is_administrator: true,
                ..Policy::default()
            },
            // The restricted user: two of the four libraries.
            1 => Policy {
                enable_all_folders: false,
                enabled_folders: vec![libs[0], libs[2]],
                ..Policy::default()
            },
            2..=5 => Policy {
                parental_rating: Some(["TV-Y", "TV-PG", "TV-14", "PG-13"][i - 2].into()),
                ..Policy::default()
            },
            6..=19 => {
                let mask = (i % 15) + 1;
                Policy {
                    enable_all_folders: false,
                    enabled_folders: (0..4)
                        .filter(|b| mask & (1 << b) != 0)
                        .map(|b| libs[b])
                        .collect(),
                    parental_rating: (i % 5 == 0).then(|| "TV-14".into()),
                    ..Policy::default()
                }
            }
            _ => Policy::default(),
        };
        users.push(
            UserRepo::create(
                &store,
                NewUser {
                    name: format!("u{i:02}"),
                    password_hash: None,
                    policy,
                    now: 1,
                },
            )
            .unwrap(),
        );
    }
    let core = Core::new(
        Repos::from_one(store.clone()),
        CoreConfig {
            server_id: Id::from_bytes([7; 16]),
            server_name: "T".into(),
            quick_connect_enabled: false,
        },
    )
    .with_meta(Arc::new(store));
    World {
        core,
        libs,
        users,
        _dir: dir,
    }
}

fn session(user: &User) -> Session {
    Session {
        device: Device {
            id: Id::from_bytes([9; 16]),
            user_id: user.id,
            device_id: "d".into(),
            name: "d".into(),
            app: "t".into(),
            app_version: "1".into(),
            token_hash: "h".into(),
            created_at: 1,
            last_seen_at: 1,
            last_ip: None,
            pin_login: false,
        },
        user: user.clone(),
    }
}

/// FNV-1a: stable across runs and platforms (the std hasher is not promised to be).
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn keys(views: &[engine_core::ItemView]) -> String {
    views
        .iter()
        .map(|v| v.row.logical_key.as_str())
        .collect::<Vec<_>>()
        .join(";")
}

fn snapshot(w: &World) -> String {
    let mut out = String::new();
    for u in &w.users {
        let s = session(u);
        let parents = [
            None,
            Some(w.libs[0]),
            Some(w.libs[1]),
            Some(w.libs[2]),
            Some(w.libs[3]),
        ];
        for (pi, parent) in parents.iter().enumerate() {
            for group in [true, false] {
                for limit in [1u32, 5, 20] {
                    let v = w.core.latest_ex(&s, *parent, limit, group).unwrap();
                    let k = keys(&v);
                    writeln!(
                        out,
                        "latest {} p{pi} g{} l{limit}: n={} h={:016x}",
                        u.name,
                        u8::from(group),
                        v.len(),
                        fnv(&k)
                    )
                    .unwrap();
                }
            }
        }
        for term in ["alp", "same", "movie", "gam", "ome", "zzz", "st"] {
            let page = w
                .core
                .items(
                    &s,
                    ItemQuery {
                        kinds: vec![ItemKind::Movie, ItemKind::Series, ItemKind::Episode],
                        recursive: true,
                        search: Some(term.into()),
                        sort: vec![(SortField::SortName, SortOrder::Ascending)],
                        limit: 20,
                        hide_missing: true,
                        ..ItemQuery::default()
                    },
                )
                .unwrap();
            writeln!(
                out,
                "search {} {term}: n={} total={:?} h={:016x}",
                u.name,
                page.items.len(),
                page.total,
                fnv(&keys(&page.items))
            )
            .unwrap();
        }
    }
    out
}

#[test]
fn latest_and_search_return_the_recorded_items_for_20_users_and_4_libraries() {
    let w = world(6);
    let now = snapshot(&w);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/it/golden/latest_search.txt"
    );
    if std::env::var_os("GOLDEN_WRITE").is_some() {
        std::fs::write(path, &now).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(path).unwrap();
    let (a, b): (Vec<_>, Vec<_>) = (golden.lines().collect(), now.lines().collect());
    assert_eq!(a.len(), b.len(), "line count");
    for (g, n) in a.iter().zip(&b) {
        assert_eq!(g, n);
    }
    // The restricted user really sees less than the admin (the data is not trivially equal).
    let admin = w
        .core
        .latest_ex(&session(&w.users[0]), None, 20, true)
        .unwrap();
    let restricted = w
        .core
        .latest_ex(&session(&w.users[1]), None, 20, true)
        .unwrap();
    assert_eq!(admin.len(), 20);
    assert_ne!(keys(&admin), keys(&restricted));
    assert!(
        now.lines().filter(|l| l.contains("n=0 ")).count() > 0,
        "some calls are empty by policy"
    );
}

/// Statements one call runs on the reader connections (BEGIN and COMMIT included).
fn statements(f: impl FnOnce()) -> u64 {
    let before = read_statements();
    f();
    read_statements() - before
}

#[test]
fn one_latest_call_and_one_search_call_run_a_fixed_number_of_statements() {
    let w = world(12);
    let admin = session(&w.users[0]);
    let restricted = session(&w.users[1]);
    // Warm: first calls fill caches that are not part of the steady state.
    let _ = w.core.latest_ex(&admin, None, 20, true).unwrap();
    for (name, s) in [("admin", &admin), ("restricted", &restricted)] {
        let mut shown = 0;
        let n = statements(|| shown = w.core.latest_ex(s, None, 20, true).unwrap().len());
        assert_eq!(shown, 20, "{name}: a full row");
        println!("latest {name}: {n} statements for {shown} rows");
        assert!(n <= LATEST_MAX, "latest {name}: {n} statements");
        let n = statements(|| {
            shown = w
                .core
                .latest_ex(s, Some(w.libs[2]), 20, true)
                .unwrap()
                .len()
        });
        println!("latest films {name}: {n} statements for {shown} rows");
        assert!(n <= LATEST_MAX, "latest films {name}: {n} statements");
        let mut found = 0;
        let n = statements(|| {
            found = w
                .core
                .items(
                    s,
                    ItemQuery {
                        kinds: vec![ItemKind::Movie, ItemKind::Series, ItemKind::Episode],
                        recursive: true,
                        search: Some("movie".into()),
                        sort: vec![(SortField::SortName, SortOrder::Ascending)],
                        limit: 20,
                        hide_missing: true,
                        ..ItemQuery::default()
                    },
                )
                .unwrap()
                .items
                .len();
        });
        println!("search {name}: {n} statements for {found} rows");
        assert!(found > 0);
        assert!(n <= SEARCH_MAX, "search {name}: {n} statements");
    }
}

/// Upper bounds for 20 rows (A2.1: Latest 1087, search 650; A2.2 batched loading: 28-33 and 19).
const LATEST_MAX: u64 = 40;
const SEARCH_MAX: u64 = 40;

/// The start page of a person who has begun two series, in a library of any size.
#[test]
fn the_home_does_not_read_series_nobody_began() {
    let asked = |scale: usize| {
        let w = world(scale);
        let s = session(&w.users[0]);
        for n in 0..2 {
            let title = ["Alpha", "Beta"][n];
            let seen = w.core.items(
                &s,
                ItemQuery {
                    kinds: vec![ItemKind::Episode],
                    recursive: true,
                    library: Some(w.libs[0]),
                    search: Some(format!("0-{n}-{title} e0")),
                    ..ItemQuery::default()
                },
            );
            let id = seen.unwrap().items[0].row.id;
            w.core.set_played(&s, id, true, Some(5_000)).unwrap();
        }
        let _ = w.core.home(&s, 20).unwrap();
        let mut home = None;
        let t = std::time::Instant::now();
        let n = statements(|| home = Some(w.core.home(&s, 20).unwrap()));
        println!(
            "home of {} series: {n} statements, {:?}",
            scale * 3,
            t.elapsed()
        );
        let home = home.unwrap();
        let mut next = keys(&home.next_up)
            .split(';')
            .map(str::to_owned)
            .collect::<Vec<_>>();
        next.sort();
        assert_eq!(next, ["episode:0-0-Alpha-e1", "episode:0-1-Beta-e1"]);
        assert_eq!(home.series.len(), 2, "each series once");
        n
    };
    let (small, large) = (asked(10), asked(60));
    assert!(
        large <= small + 4,
        "{small} statements for 30 series, {large} for 180"
    );
}

/// The letters beside a list read every title once, and nothing that belongs to a title.
#[test]
fn the_letters_of_a_large_list_take_a_few_statements() {
    let w = world(120);
    let s = session(&w.users[0]);
    let q = ItemQuery {
        kinds: vec![ItemKind::Movie],
        recursive: true,
        sort: vec![(SortField::SortName, SortOrder::Ascending)],
        limit: ItemQuery::MAX_LIMIT,
        ..ItemQuery::default()
    };
    let mut pages = Vec::new();
    let t = std::time::Instant::now();
    let before = statements(|| {
        for n in 0..3 {
            let mut page = q.clone();
            page.start = n * ItemQuery::MAX_LIMIT;
            let got = w.core.items(&s, page).unwrap().items;
            pages.extend(got.into_iter().map(|v| (v.row.title, v.row.sort_title)));
        }
    });
    let slow = t.elapsed();
    let mut titles = Vec::new();
    let t = std::time::Instant::now();
    let n = statements(|| titles = w.core.listed_titles(&s, q, 40_000).unwrap());
    println!(
        "letters of {} titles: {before} statements, {slow:?}; now {n}, {:?}",
        titles.len(),
        t.elapsed()
    );
    assert_eq!(titles, pages, "the same titles in the same order");
    assert!(n * 2 < before, "{n} statements, by pages {before}");
}
