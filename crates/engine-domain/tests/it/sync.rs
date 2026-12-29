//! `Policy::can_see`, `rating_age` and the `SyncChange` shapes (M0b).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use engine_domain::*;

fn item(library: Id, rating: Option<&str>) -> ItemRow {
    ItemRow {
        id: Id::from_bytes([1; 16]),
        library_id: library,
        kind: ItemKind::Movie,
        parent_id: None,
        logical_key: "k".into(),
        content_key: "c".into(),
        title: "t".into(),
        original_title: None,
        sort_title: "t".into(),
        year: None,
        premiere_at: None,
        overview: None,
        tagline: None,
        runtime_ms: None,
        official_rating: rating.map(str::to_owned),
        community_rating: None,
        critic_rating: None,
        confidence: Confidence::Strict,
        locked_fields: vec![],
        numbers: None,
        provider_ids: vec![],
        added_at: 0,
        modified_at: 0,
        metadata_at: None,
        missing_since: None,
        files: vec![],
        rev: 3,
    }
}

#[test]
fn rating_ages() {
    let table: &[(&str, Option<u8>)] = &[
        ("G", Some(0)),
        ("PG", Some(8)),
        ("PG-13", Some(13)),
        ("R", Some(17)),
        ("NC-17", Some(18)),
        ("TV-Y", Some(0)),
        ("TV-Y7", Some(7)),
        ("TV-G", Some(0)),
        ("TV-PG", Some(8)),
        ("TV-14", Some(14)),
        ("TV-MA", Some(17)),
        ("pg-13", Some(13)),
        ("FSK 0", Some(0)),
        ("FSK 6", Some(6)),
        ("FSK 12", Some(12)),
        ("FSK-16", Some(16)),
        ("FSK18", Some(18)),
        ("de/12", Some(12)),
        ("DE:16", Some(16)),
        ("12", Some(12)),
        ("12+", Some(12)),
        (" 18 ", Some(18)),
        ("", None),
        ("NR", None),
        ("Unrated", None),
        ("FSK", None),
        ("999", None),
        ("MA15+", Some(15)),
        ("MA 15+", Some(15)),
        ("R18+", Some(18)),
        ("M", Some(15)),
        ("12A", Some(12)),
        ("14A", Some(14)),
        ("K-16", Some(16)),
        ("VM14", Some(14)),
        ("NC16", Some(16)),
        ("U", Some(0)),
        ("US:R", Some(17)),
        ("US-TV-14", Some(14)),
        ("AU-MA15+", Some(15)),
        ("GB-12A", Some(12)),
        ("DE-FSK 16", Some(16)),
        ("TV-MA-LSV", Some(17)),
        ("US:NR", None),
        ("Not Rated", None),
        ("S01E05", None),
        ("Oho", None),
    ];
    for (input, want) in table {
        assert_eq!(rating_age(input), *want, "{input:?}");
    }
}

#[test]
fn can_see_table() {
    let (a, b) = (Id::from_bytes([10; 16]), Id::from_bytes([11; 16]));
    let limited = |l: &str| Policy {
        parental_rating: Some(l.into()),
        ..Policy::default()
    };
    let only_a = Policy {
        enable_all_folders: false,
        enabled_folders: vec![a],
        ..Policy::default()
    };
    let only_a_pg = Policy {
        parental_rating: Some("PG".into()),
        ..only_a.clone()
    };
    let cases: Vec<(&str, Policy, Id, Option<&str>, bool)> = vec![
        (
            "default sees all",
            Policy::default(),
            b,
            Some("NC-17"),
            true,
        ),
        ("default sees unrated", Policy::default(), b, None, true),
        (
            "admin key sees all",
            Policy::admin(),
            b,
            Some("NC-17"),
            true,
        ),
        (
            "admin key sees unknown",
            Policy::admin(),
            a,
            Some("junk"),
            true,
        ),
        ("library listed", only_a.clone(), a, None, true),
        ("library not listed", only_a, b, None, false),
        ("rating within limit", limited("PG-13"), a, Some("PG"), true),
        (
            "rating equals limit",
            limited("PG-13"),
            a,
            Some("PG-13"),
            true,
        ),
        ("rating over limit", limited("PG-13"), a, Some("R"), false),
        ("fsk vs us limit", limited("PG-13"), a, Some("FSK 12"), true),
        ("fsk 16 over", limited("PG-13"), a, Some("de/16"), false),
        (
            "unknown hidden under limit",
            limited("PG-13"),
            a,
            Some("NR"),
            false,
        ),
        (
            "unrated hidden under limit",
            limited("PG-13"),
            a,
            None,
            false,
        ),
        ("bad limit hides rated", limited("??"), a, Some("G"), false),
        (
            "library and rating both",
            only_a_pg.clone(),
            a,
            Some("PG"),
            true,
        ),
        (
            "library ok, rating over",
            only_a_pg.clone(),
            a,
            Some("PG-13"),
            false,
        ),
        ("rating ok, library off", only_a_pg, b, Some("G"), false),
    ];
    for (name, policy, lib, rating, want) in cases {
        assert_eq!(policy.can_see(&item(lib, rating)), want, "{name}");
    }
}

#[test]
fn policy_json_without_parental_rating_still_reads() {
    let mut v = serde_json::to_value(Policy::default()).unwrap();
    v.as_object_mut().unwrap().remove("parental_rating");
    let p: Policy = serde_json::from_value(v).unwrap();
    assert_eq!(p.parental_rating, None);
}

#[test]
fn sync_types_build() {
    let pos = SyncPos {
        generation: 1,
        epoch: 0,
        seq: 5,
    };
    let batch = SyncBatch {
        changes: vec![SyncChange::LibraryRemoved {
            id: Id::from_bytes([2; 16]),
        }],
        next: pos,
        has_more: false,
    };
    assert_eq!(batch.clone(), batch);
    assert_eq!(
        EngineError::CursorExpired.to_string(),
        "sync cursor expired"
    );
}
