//! `/Items/Suggestions` and `/Shows/Upcoming`: filled answers instead of empty lists.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use common::*;
use engine_domain::*;
use serde_json::Value;
use std::sync::atomic::Ordering;

const DAY: i64 = 86_400_000;

async fn page(w: &World, tok: &str, path: &str) -> Value {
    let r = w.send(get(path).token(tok)).await;
    assert_eq!(r.status, axum::http::StatusCode::OK, "{path}");
    r.json()
}

fn names(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

fn base(w: &World, kind: ItemKind, title: &str, parent: Option<usize>) -> ItemUpsert {
    ItemUpsert {
        library: w.lib_shows,
        kind,
        parent: parent.map(ParentRef::InBatch),
        existing: None,
        logical_key: format!("up:{title}"),
        content_key: format!("up:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: None,
        premiere_at: None,
        numbers: (kind == ItemKind::Season).then(|| Numbers {
            season: Some(1),
            ..Numbers::default()
        }),
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn episode(w: &World, n: u32, title: &str, premiere: i64, file: &str) -> ItemUpsert {
    let mut e = base(w, ItemKind::Episode, title, Some(1));
    e.premiere_at = Some(premiere);
    e.numbers = Some(Numbers {
        season: Some(1),
        episode: Some(n),
        ..Numbers::default()
    });
    e.files = vec![FileUpsert {
        dir: DirRef {
            library: w.lib_shows,
            abs_path: w.root.join("shows"),
        },
        name: file.into(),
        size: 10,
        mtime_ns: 5,
        created_ms: None,
        inode: None,
        kind: FileKind::Video,
        part_no: None,
        version_label: None,
        probe_tier: 1,
        media: None,
        existing_file: None,
    }];
    e
}

#[tokio::test]
async fn upcoming_lists_episodes_from_yesterday_on_soonest_first() {
    let w = world();
    let now = w.clock.load(Ordering::SeqCst);
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![
            base(&w, ItemKind::Series, "Up Show", None),
            base(&w, ItemKind::Season, "Up Season", Some(0)),
            episode(&w, 1, "Aired Long Ago", now - 40 * DAY, "a.mkv"),
            episode(&w, 2, "Next Week", now + 7 * DAY, "b.mkv"),
            episode(&w, 3, "Tomorrow", now + DAY, "c.mkv"),
            episode(&w, 4, "Today", now, "d.mkv"),
        ],
    )
    .unwrap();
    let t = w.login("alice").await;
    let v = page(
        &w,
        &t,
        &format!("/Shows/Upcoming?userId={}&Limit=10", w.alice),
    )
    .await;
    assert_eq!(names(&v), ["Today", "Tomorrow", "Next Week"]);
    assert_eq!(v["Items"][0]["Type"], "Episode");
    let v = page(&w, &t, "/Shows/Upcoming?Limit=1&StartIndex=1").await;
    assert_eq!(names(&v), ["Tomorrow"]);
    // A watched episode is not upcoming any more.
    let r = w
        .send(
            get(&format!("/Users/{}/PlayedItems/{}", w.alice, ids[4]))
                .method(axum::http::Method::POST)
                .token(&t),
        )
        .await;
    assert!(r.status.is_success(), "{:?}", r.status);
    let v = page(&w, &t, "/Shows/Upcoming").await;
    assert_eq!(names(&v), ["Today", "Next Week"]);
}

#[tokio::test]
async fn suggestions_are_a_stable_mix_of_unfinished_titles() {
    let w = world();
    let t = w.login("alice").await;
    let v = page(
        &w,
        &t,
        &format!(
            "/Items/Suggestions?userId={}&Limit=10&Type=Movie,Series",
            w.alice
        ),
    )
    .await;
    let got = names(&v);
    assert!(got.contains(&"Movie".to_owned()), "{got:?}");
    assert!(got.contains(&"Show".to_owned()), "{got:?}");
    // The same answer within a day.
    let again = page(&w, &t, "/Items/Suggestions?Limit=10&Type=Movie&Type=Series").await;
    assert_eq!(names(&again), got);
    // `Type` narrows, the legacy per-user route answers too.
    let movies = page(
        &w,
        &t,
        &format!("/Users/{}/Suggestions?Type=Movie&Limit=5", w.alice),
    )
    .await;
    assert!(names(&movies).iter().all(|n| n == "Movie" || n == "Secret"));
    let one = page(&w, &t, "/Items/Suggestions?Limit=1&Type=Movie").await;
    assert_eq!(one["Items"].as_array().unwrap().len(), 1);
    // A played movie is not suggested.
    let r = w
        .send(
            get(&format!("/Users/{}/PlayedItems/{}", w.alice, w.movie))
                .method(axum::http::Method::POST)
                .token(&t),
        )
        .await;
    assert!(r.status.is_success());
    let v = page(&w, &t, "/Items/Suggestions?Type=Movie").await;
    assert!(!names(&v).contains(&"Movie".to_owned()));
    // A restricted user never gets a title of a hidden library.
    let tb = w.login("bob").await;
    let v = page(&w, &tb, "/Items/Suggestions?Type=Movie,Series").await;
    assert!(!names(&v).contains(&"Secret".to_owned()), "{:?}", names(&v));
}
