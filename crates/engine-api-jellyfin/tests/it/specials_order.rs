//! SCAN-2: specials (season 0) with airs-before/after info are placed into season order like
//! Jellyfin's AiredEpisodeOrder: `/Shows/{id}/Episodes`, NextUp. Specials without airs info stay
//! in season 0.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::Method;
use common::*;
use engine_domain::*;
use serde_json::Value;

struct Show {
    w: World,
    series: Id,
    season0: Id,
    season1: Id,
    season2: Id,
    /// By name: E1.. = S1E1.., F1.. = S2E1.., A..D = specials.
    by_name: Vec<(String, Id)>,
}

fn n(season: u32, ep: Option<u32>) -> Option<Numbers> {
    Some(Numbers {
        season: Some(season),
        episode: ep,
        ..Numbers::default()
    })
}

fn up(
    l: Id,
    kind: ItemKind,
    title: &str,
    parent: Option<ParentRef>,
    numbers: Option<Numbers>,
) -> ItemUpsert {
    ItemUpsert {
        library: l,
        kind,
        parent,
        existing: None,
        logical_key: format!("scan2:{title}"),
        content_key: format!("scan2:{title}"),
        title: title.into(),
        original_title: None,
        sort_title: title.to_lowercase(),
        year: Some(2024),
        premiere_at: None,
        numbers,
        confidence: Confidence::Strict,
        provider_ids: vec![],
        files: vec![],
    }
}

fn show() -> Show {
    let w = world();
    let l = w.lib_shows;
    let sp = |ep, bs, be, af| {
        Some(Numbers {
            season: Some(0),
            episode: Some(ep),
            airs_before_season: bs,
            airs_before_episode: be,
            airs_after_season: af,
            ..Numbers::default()
        })
    };
    let mut b = vec![
        up(l, ItemKind::Series, "Airs", None, None),
        up(
            l,
            ItemKind::Season,
            "Specials",
            Some(ParentRef::InBatch(0)),
            n(0, None),
        ),
        up(
            l,
            ItemKind::Season,
            "Season 1",
            Some(ParentRef::InBatch(0)),
            n(1, None),
        ),
        up(
            l,
            ItemKind::Season,
            "Season 2",
            Some(ParentRef::InBatch(0)),
            n(2, None),
        ),
    ];
    let mut names = Vec::new();
    for (name, parent, nums) in [
        ("E1", 2, n(1, Some(1))),
        ("E2", 2, n(1, Some(2))),
        ("E3", 2, n(1, Some(3))),
        ("F1", 3, n(2, Some(1))),
        ("F2", 3, n(2, Some(2))),
        // before S1E2
        ("A", 1, sp(1, Some(1), Some(2), None)),
        // after season 1
        ("B", 1, sp(2, None, None, Some(1))),
        // before season 2
        ("C", 1, sp(3, Some(2), None, None)),
        // no airs info
        ("D", 1, sp(4, None, None, None)),
    ] {
        names.push(name.to_owned());
        b.push(up(
            l,
            ItemKind::Episode,
            name,
            Some(ParentRef::InBatch(parent)),
            nums,
        ));
    }
    let ids = ItemRepo::upsert_batch(&w.repos, b).unwrap();
    let by_name = names.into_iter().zip(ids[4..].iter().copied()).collect();
    Show {
        series: ids[0],
        season0: ids[1],
        season1: ids[2],
        season2: ids[3],
        by_name,
        w,
    }
}

fn titles(v: &Value) -> Vec<String> {
    v["Items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["Name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn specials_are_sorted_into_the_season_they_air_in() {
    let s = show();
    let t = s.w.login("alice").await;
    async fn get_titles(w: &World, t: &str, q: String) -> Vec<String> {
        titles(&w.send(get(&q).token(t)).await.json())
    }
    let sid = s.series;
    let s1 = get_titles(
        &s.w,
        &t,
        format!("/Shows/{sid}/Episodes?SeasonId={}", s.season1),
    )
    .await;
    assert_eq!(s1, ["E1", "A", "E2", "E3", "B"]);
    let s2 = get_titles(
        &s.w,
        &t,
        format!("/Shows/{sid}/Episodes?SeasonId={}", s.season2),
    )
    .await;
    assert_eq!(s2, ["C", "F1", "F2"]);
    // Season 0 keeps every special, airs info or not.
    let s0 = get_titles(
        &s.w,
        &t,
        format!("/Shows/{sid}/Episodes?SeasonId={}", s.season0),
    )
    .await;
    assert_eq!(s0, ["A", "B", "C", "D"]);
    // The whole series in aired order; the special without airs info comes first.
    let all = get_titles(&s.w, &t, format!("/Shows/{sid}/Episodes")).await;
    assert_eq!(all, ["D", "E1", "A", "E2", "E3", "B", "C", "F1", "F2"]);
}

async fn played(w: &World, t: &str, item: Id) {
    let r = w
        .send(
            get(&format!("/Users/{}/PlayedItems/{item}", w.alice))
                .method(Method::POST)
                .token(t),
        )
        .await;
    assert!(r.status.is_success());
}

#[tokio::test]
async fn next_up_leaves_the_specials_to_who_watches_them() {
    let s = show();
    let t = s.w.login("alice").await;
    let id = |name: &str| s.by_name.iter().find(|(n, _)| n == name).unwrap().1;
    async fn next(w: &World, t: &str) -> Vec<String> {
        w.clock
            .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
        let url = format!("/Shows/NextUp?userId={}", w.alice);
        titles(&w.send(get(&url).token(t)).await.json())
    }
    // B airs after season 1 and C before season 2: neither stands in the way of S2E1.
    for e in ["E1", "E2", "E3"] {
        played(&s.w, &t, id(e)).await;
    }
    assert_eq!(next(&s.w, &t).await, ["F1"]);
    // Somebody watches B: on from its place in the series.
    played(&s.w, &t, id("B")).await;
    assert_eq!(next(&s.w, &t).await, ["F1"]);
    played(&s.w, &t, id("F1")).await;
    assert_eq!(next(&s.w, &t).await, ["F2"]);
    // At the end no special is offered either.
    played(&s.w, &t, id("F2")).await;
    assert!(next(&s.w, &t).await.is_empty());
}
