//! Tag rules compare with full Unicode lower-casing in SQL and in Rust alike ("Ärger" vs "ärger").
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use engine_db::{DbOptions, Store};
use engine_domain::*;

fn movie(library: Id, title: &str, key: &str) -> ItemUpsert {
    ItemUpsert {
        library,
        kind: ItemKind::Movie,
        parent: None,
        existing: None,
        logical_key: format!("movie:{title}"),
        content_key: key.into(),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2000),
        premiere_at: None,
        numbers: None,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

#[test]
fn a_blocked_non_ascii_tag_hides_the_item_in_lists_and_detail() {
    let dir = tempfile::tempdir().unwrap();
    let st = Store::open(&dir.path().join("e.db"), DbOptions::default()).unwrap();
    st.nothing_unread();
    let lib = LibraryRepo::create(
        &st,
        NewLibrary {
            name: "A".into(),
            kind: LibraryKind::Movies,
            roots: vec![PathBuf::from("/a")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &st,
        vec![movie(lib.id, "Tagged", "k1"), movie(lib.id, "Plain", "k2")],
    )
    .unwrap();
    let blob = ids[0].as_bytes().to_vec();
    st.db()
        .write_blocking(move |tx| {
            tx.conn()
                .execute(
                    "INSERT INTO item_value (item_id, kind, value) VALUES (?1, 'tag', 'Ärger')",
                    [blob],
                )
                .map_err(engine_db::sql::map_sql)?;
            Ok(())
        })
        .unwrap();
    let policy = Policy {
        blocked_tags: vec!["ärger".into()],
        ..Policy::default()
    };
    // list
    let q = ItemQuery {
        library: Some(lib.id),
        visibility: policy.visibility(),
        ..ItemQuery::default()
    };
    let names: Vec<String> = ItemRepo::query(&st, &q)
        .unwrap()
        .items
        .into_iter()
        .map(|r| r.title)
        .collect();
    assert_eq!(names, ["Plain"]);
    // the tag list of a library follows the same rule
    let tags = |q: &ItemQuery| ItemRepo::distinct(&st, q, Distinct::Tag).unwrap();
    assert!(tags(&q).is_empty());
    assert_eq!(tags(&ItemQuery::default()), ["Ärger"]);
    // detail: the rule on the item's inherited tags
    let tags = ItemRepo::inherited_tags(&st, ids[0]).unwrap();
    assert!(!policy.tags_allow(&tags));
    assert!(policy.tags_allow(&ItemRepo::inherited_tags(&st, ids[1]).unwrap()));
}
