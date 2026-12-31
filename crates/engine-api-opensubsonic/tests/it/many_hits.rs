//! A word that hundreds of titles carry, on the real database: a list of more ids than one filter
//! of an app may name.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_core::Session;
use engine_domain::*;

use crate::common::*;

fn session(w: &World, user: Id) -> Session {
    Session {
        user: UserRepo::get(&w.store, user).unwrap().unwrap(),
        device: Device {
            id: Id::from_bytes([9; 16]),
            user_id: user,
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
    }
}

#[test]
fn a_word_in_hundreds_of_titles_is_found_and_sorted() {
    const MANY: usize = 1_300;
    let w = world();
    let batch = (0..MANY)
        .map(|n| container(w.lib, ItemKind::Album, &format!("The {n:04} Tide"), None))
        .collect();
    ItemRepo::upsert_batch(&w.store, batch).unwrap();
    let s = session(&w, w.alice);
    let query = |sort: Vec<(SortField, SortOrder)>, start: u32| ItemQuery {
        kinds: vec![ItemKind::Album],
        recursive: true,
        start,
        limit: 20,
        sort,
        ..ItemQuery::default()
    };
    let titles = |q: ItemQuery| {
        let page = w.core.search_items(&s, q, "tide", false, false).unwrap();
        assert_eq!(page.total, Some(MANY as u64));
        let of = page.items.into_iter().map(|v| v.row.title);
        of.collect::<Vec<String>>()
    };
    assert_eq!(titles(query(vec![], 0))[0], "The 0000 Tide");
    // Far behind the first steps.
    assert_eq!(titles(query(vec![], 1_100))[0], "The 1100 Tide");
    // An order of its own goes over all hits, not over one part after the other.
    let back = vec![(SortField::SortName, SortOrder::Descending)];
    assert_eq!(titles(query(back.clone(), 0))[0], "The 1299 Tide");
    assert_eq!(titles(query(back, 1_250))[0], "The 0049 Tide");
}
