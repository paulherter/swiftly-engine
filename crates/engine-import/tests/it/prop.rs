//! Property: whatever the two databases hold, a second (and third) run over the same file changes nothing.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use crate::common;

use common::*;
use engine_db::Store;
use engine_domain::{
    Confidence, ItemKind, ItemRepo, ItemUpsert, LibraryKind, LibraryRepo, NewLibrary, NewUser,
    Policy, Provider, UserItemData, UserItemDataRepo, UserRepo,
};
use engine_import::{Options, run};
use proptest::prelude::*;

const DATES: [Option<&str>; 4] = [
    None,
    Some("2024-01-01 00:00:00"),
    Some("2025-06-01 12:30:00.5"),
    Some("2026-01-01 00:00:00"),
];

#[derive(Debug, Clone)]
struct Row {
    user: u32,
    item: u32,
    played: bool,
    count: i64,
    ticks: i64,
    fav: bool,
    date: usize,
    key: u8,
}

#[derive(Debug, Clone)]
struct Pre {
    user: u32,
    item: u32,
    played: bool,
    count: u32,
    pos: i64,
    fav: bool,
    last: Option<i64>,
}

fn rows() -> impl Strategy<Value = Vec<Row>> {
    prop::collection::vec(
        (
            1u32..4,
            1u32..7,
            any::<bool>(),
            0i64..4,
            0i64..3,
            any::<bool>(),
            0usize..4,
            0u8..3,
        )
            .prop_map(|(user, item, played, count, t, fav, date, key)| Row {
                user,
                item,
                played,
                count,
                ticks: t * 10_000_000,
                fav,
                date,
                key,
            }),
        0..25,
    )
}

fn pres() -> impl Strategy<Value = Vec<Pre>> {
    prop::collection::vec(
        (
            1u32..4,
            1u32..7,
            any::<bool>(),
            0u32..4,
            0i64..3,
            any::<bool>(),
            prop::option::of(1_700_000_000_000i64..1_800_000_000_000),
        )
            .prop_map(|(user, item, played, count, p, fav, last)| Pre {
                user,
                item,
                played,
                count,
                pos: p * 1000,
                fav,
                last,
            }),
        0..8,
    )
}

fn movie(lib: &engine_domain::Library, n: u32) -> ItemUpsert {
    ItemUpsert {
        library: lib.id,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{n}"),
        content_key: format!("tmdb:movie:{n}"),
        title: format!("Movie {n}"),
        original_title: None,
        sort_title: format!("movie {n}"),
        year: Some(2000),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: if n.is_multiple_of(2) {
            vec![(Provider::Tmdb, n.to_string())]
        } else {
            vec![]
        },
        files: vec![file(lib, &format!("M{n}"), &format!("m{n}.mkv"), 5_000)],
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn second_run_is_a_noop(rows in rows(), pre in pres(), existing_user in any::<bool>(), engine_items in 1u32..7) {
        let store = Store::new();
        let lib = LibraryRepo::create(&store, NewLibrary {
            name: "Filme".into(), kind: LibraryKind::Movies, roots: vec!["/data".into()],
            language: None, country: None, music_enabled: false, now: 1,
        }).unwrap();
        ItemRepo::upsert_batch(&store, (1..=engine_items).map(|n| movie(&lib, n)).collect()).unwrap();
        if existing_user {
            let u = UserRepo::create(&store, NewUser { name: "u1".into(), password_hash: None, policy: Policy::default(), now: 1 }).unwrap();
            for p in pre.iter().filter(|p| p.user == 1 && p.item <= engine_items) {
                let mut d = UserItemData::new(u.id, format!("tmdb:movie:{}", p.item), 1);
                d.played = p.played; d.play_count = p.count; d.position_ms = p.pos; d.is_favorite = p.fav; d.last_played_at = p.last;
                UserItemDataRepo::set(&store, d).unwrap();
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let jf = Jf::create(dir.path());
        for u in 1..4 { jf.user(u, &format!("u{u}"), None, u == 1, None); }
        for i in 1..7 {
            jf.item(i, MOVIE, &format!("Movie {i}"), Some(2000), Some(&format!("/media/M{i}/m{i}.mkv")), Some("2024-02-02 02:02:02"));
            if i % 3 == 0 { jf.provider(i, "Tmdb", &i.to_string()); }
        }
        for r in &rows {
            jf.c.execute(
                "INSERT OR IGNORE INTO UserData VALUES (?1,?2,?3,?4,?5,?6,?7,?8,NULL)",
                rusqlite::params![guid(r.item), guid(r.user), format!("k{}", r.key), i64::from(r.played), r.count, r.ticks, i64::from(r.fav), DATES[r.date]],
            ).unwrap();
        }
        let o = Options { path_maps: vec![("/media".into(), "/data".into())], dry_run: false };
        run(&store, &jf.path, &o).unwrap();
        let first = engine_dump(&store);
        for _ in 0..2 {
            let r = run(&store, &jf.path, &o).unwrap();
            prop_assert!(r.is_noop(), "{r:?}");
            prop_assert_eq!(&engine_dump(&store), &first);
        }
    }
}

fn engine_dump(s: &Store) -> String {
    s.db()
        .read_blocking(|c| {
            let mut out = String::new();
            for q in [
                "SELECT name, COALESCE(password_hash,'-'), policy, config FROM user ORDER BY name",
                "SELECT hex(user_id), content_key, played, play_count, position_ms, is_favorite, COALESCE(rating,-1), COALESCE(last_played_at,-1) FROM user_item_data ORDER BY 1,2",
                "SELECT hex(id), added_at, added_pinned FROM item ORDER BY 1",
                "SELECT hex(item_id), provider, external_id FROM provider_ref ORDER BY 1,2",
                "SELECT hex(old_id), hex(new_id) FROM item_redirect ORDER BY 1",
            ] {
                let mut st = c.prepare(q).unwrap();
                let n = st.column_count();
                let rows = st.query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("|"))).unwrap();
                for r in rows { out.push_str(&r.unwrap()); out.push('\n'); }
                out.push_str("--\n");
            }
            Ok(out)
        })
        .unwrap()
}
