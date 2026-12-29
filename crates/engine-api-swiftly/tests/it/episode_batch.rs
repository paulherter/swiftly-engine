//! J7: an administrator changes shared fields of several episodes of a season or series in ONE
//! call (`PATCH /admin/items/{id}/episodes`). The fake records the one batch the core hands to
//! the metadata store; the transaction itself is tested in `engine-db`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::json;

use crate::common::*;

#[derive(Default)]
struct Rec(Mutex<Vec<String>>);

impl Rec {
    fn log(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_music_batch(&self, steps: Vec<MusicEditStep>, _: i64) -> Result<Vec<Vec<String>>> {
        let line: Vec<String> = steps
            .iter()
            .map(|s| {
                format!(
                    "{} tags={:?} rating={:?} fields={} locked={:?}",
                    s.item,
                    s.patch.tags,
                    s.patch.official_rating,
                    s.named.join(","),
                    s.locked
                )
            })
            .collect();
        self.0.lock().unwrap().push(line.join(" | "));
        Ok(steps.iter().map(|s| s.named.clone()).collect())
    }
    // Every episode already has the tag "old".
    fn values(&self, _: Id, kind: &str) -> Result<Vec<String>> {
        Ok(if kind == "tag" {
            vec!["old".into()]
        } else {
            vec![]
        })
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
}

fn node(
    lib: Id,
    kind: ItemKind,
    title: &str,
    parent: Option<usize>,
    ep: Option<u32>,
) -> ItemUpsert {
    ItemUpsert {
        library: lib,
        kind,
        parent: parent.map(ParentRef::InBatch),
        existing: None,
        logical_key: format!("{kind:?}:{title}"),
        content_key: format!("{kind:?}:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: ep.map(|e| Numbers {
            season: Some(1),
            episode: Some(e),
            ..Numbers::default()
        }),
        confidence: Confidence::Optimistic,
        provider_ids: vec![],
        files: vec![],
    }
}

fn patch(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::PATCH).token(token).json(body)
}

#[tokio::test]
async fn episodes_of_a_season_are_changed_together_or_not_at_all() {
    let rec = Arc::new(Rec::default());
    let w = world_meta(Arc::clone(&rec) as _);
    let lib = LibraryRepo::create(
        &w.repos,
        NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            roots: vec![w.root.join("shows")],
            language: None,
            country: None,
            music_enabled: false,
            now: 1,
        },
    )
    .unwrap();
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            node(lib.id, ItemKind::Series, "Show", None, None),
            node(lib.id, ItemKind::Season, "S1", Some(0), None),
            node(lib.id, ItemKind::Episode, "E1", Some(1), Some(1)),
            node(lib.id, ItemKind::Episode, "E2", Some(1), Some(2)),
            node(lib.id, ItemKind::Season, "S2", Some(0), None),
            node(lib.id, ItemKind::Episode, "Far", Some(4), Some(1)),
            node(lib.id, ItemKind::Series, "Other", None, None),
        ],
    )
    .unwrap();
    let (series, season, e1, e2, far, other) = (ids[0], ids[1], ids[2], ids[3], ids[5], ids[6]);
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/items/{season}/episodes");
    let body = json!({"ids": [e1, e2], "tags": {"add": ["Finale"], "remove": ["old"]},
        "officialRating": "FSK 12", "lockFields": ["tags"]});

    let r = w.send(patch(&uri, &bob, body.clone())).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.log().is_empty());

    let r = w.send(patch(&uri, &root, body.clone())).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.json());
    let log = rec.log();
    assert_eq!(log.len(), 1, "one batch for every episode: {log:?}");
    let steps: Vec<&str> = log[0].split(" | ").collect();
    assert_eq!(steps.len(), 2);
    for (s, id) in steps.iter().zip([e1, e2]) {
        assert!(s.starts_with(&id.to_string()), "{s}");
        // "old" is taken away, "Finale" added, the rating written, the tag field locked.
        assert!(s.contains("tags=Some([\"Finale\"])"), "{s}");
        assert!(s.contains("rating=Some(\"FSK 12\")"), "{s}");
        assert!(
            s.contains("locked=Some([\"tags\"") || s.contains("\"tags\""),
            "{s}"
        );
    }

    // The whole series takes its episodes too.
    let r = w
        .send(patch(
            &format!("/admin/items/{series}/episodes"),
            &root,
            json!({"ids": [e1, far], "officialRating": "FSK 6"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT, "{:?}", r.json());
    assert_eq!(rec.log().len(), 2);

    // An episode of another season, a twice named one, a season as target, a bad field,
    // an empty list, an unknown field: 400 and nothing written.
    for (target, b) in [
        (season, json!({"ids": [e1, far], "officialRating": "X"})),
        (season, json!({"ids": [e1, e1], "officialRating": "X"})),
        (season, json!({"ids": [season], "officialRating": "X"})),
        (other, json!({"ids": [e1], "officialRating": "X"})),
        (season, json!({"ids": [e1], "lockFields": ["nonsense"]})),
        (season, json!({"ids": [], "officialRating": "X"})),
        (season, json!({"ids": [e1], "communityRating": 11})),
        (season, json!({"ids": [e1], "title": "Nope"})),
    ] {
        let r = w
            .send(patch(
                &format!("/admin/items/{target}/episodes"),
                &root,
                b.clone(),
            ))
            .await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::UNPROCESSABLE_ENTITY,
            "{b}: {}",
            r.status
        );
    }
    assert_eq!(rec.log().len(), 2);
}
