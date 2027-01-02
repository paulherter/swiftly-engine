//! `GET /items/{id}/next`: where a series goes on and what follows the episode that is playing. The
//! page of the series, the player and the start page name the same one.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::*;
use serde_json::{Value, json};

use crate::common::*;

async fn next(w: &World, t: &str, id: Id) -> Value {
    let r = w.send(get(&format!("/items/{id}/next")).token(t)).await;
    assert_eq!(r.status, StatusCode::OK);
    r.json()
}

async fn watched(w: &World, t: &str, id: Id) {
    let r = w
        .send(
            get(&format!("/user-data/{id}"))
                .method(Method::PATCH)
                .token(t)
                .json(json!({"played": true})),
        )
        .await;
    assert!(r.status.is_success());
    w.clock
        .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
}

/// A show with `first` episodes in season 1 and two in season 2. Returns the series and its episodes.
fn show(w: &World, first: u32) -> (Id, Vec<Id>) {
    let numbers = |season, episode| {
        Some(Numbers {
            season: Some(season),
            episode,
            ..Numbers::default()
        })
    };
    let mut batch = vec![item(
        w.lib_shows,
        ItemKind::Series,
        "Long",
        "long",
        None,
        None,
        vec![],
    )];
    for (n, episodes) in [(1, first), (2, 2)] {
        let at = batch.len();
        batch.push(item(
            w.lib_shows,
            ItemKind::Season,
            &format!("Season {n}"),
            &format!("long:s{n}"),
            Some(ParentRef::InBatch(0)),
            numbers(n, None),
            vec![],
        ));
        for e in 1..=episodes {
            batch.push(item(
                w.lib_shows,
                ItemKind::Episode,
                &format!("L{n}x{e}"),
                &format!("long:s{n}e{e}"),
                Some(ParentRef::InBatch(at)),
                numbers(n, Some(e)),
                vec![],
            ));
        }
    }
    let kinds: Vec<_> = batch.iter().map(|i| i.kind).collect();
    let ids = ItemRepo::upsert_batch(&w.repos, batch).unwrap();
    let eps = ids
        .iter()
        .zip(kinds)
        .filter(|(_, k)| *k == ItemKind::Episode)
        .map(|(id, _)| *id)
        .collect();
    (ids[0], eps)
}

#[tokio::test]
async fn a_series_goes_on_after_the_episode_watched_last_everywhere() {
    let w = world();
    let t = w.login("alice").await;
    let (series, e) = show(&w, 3);
    let v = next(&w, &t, series).await;
    assert_eq!(
        (&v["episode"]["id"], &v["mode"]),
        (&json!(e[0]), &json!("start"))
    );
    // The whole season comes along, and only that one.
    let titles = |v: &Value| -> Vec<String> {
        let all = v["season"].as_array().unwrap().iter();
        all.map(|x| x["title"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(titles(&v), ["L1x1", "L1x2", "L1x3"]);
    watched(&w, &t, e[2]).await;
    let v = next(&w, &t, series).await;
    assert_eq!(
        (&v["episode"]["id"], &v["mode"]),
        (&json!(e[3]), &json!("next"))
    );
    assert_eq!(titles(&v), ["L2x1", "L2x2"]);
    let home = w.send(get("/home").token(&t)).await.json();
    assert_eq!(home["nextUp"][0]["id"], json!(e[3]));
    // The player: after the last of a season the first of the next; nothing after the last one.
    let v = next(&w, &t, e[2]).await;
    assert_eq!(v["episode"]["id"], json!(e[3]));
    assert!(v.get("mode").is_none() && v.get("season").is_none());
    assert_eq!(next(&w, &t, e[4]).await, json!({}));
    // An old one is played again: the one right after it, also when that was watched.
    watched(&w, &t, e[0]).await;
    watched(&w, &t, e[1]).await;
    assert_eq!(next(&w, &t, e[0]).await["episode"]["id"], json!(e[1]));
    // A film has nothing that follows.
    assert_eq!(next(&w, &t, w.movie).await, json!({}));
}

#[tokio::test]
async fn a_very_long_season_leaves_its_list_out_of_the_answer() {
    let w = world();
    let t = w.login("alice").await;
    let (series, e) = show(&w, 620);
    watched(&w, &t, e[549]).await;
    let v = next(&w, &t, series).await;
    assert_eq!(v["episode"]["id"], json!(e[550]));
    assert!(v.get("season").is_none());
}

async fn change(w: &World, t: &str, id: Id, body: Value) {
    let r = w
        .send(
            get(&format!("/user-data/{id}"))
                .method(Method::PATCH)
                .token(t)
                .json(body),
        )
        .await;
    assert!(r.status.is_success());
    w.clock
        .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
}

/// The rows "continue" and "next episode" of the start page, as ids.
async fn start_page(w: &World, t: &str) -> (Vec<String>, Vec<String>) {
    let home = w.send(get("/home").token(t)).await.json();
    let ids = |k: &str| {
        let l = home[k].as_array().unwrap().iter();
        l.map(|i| i["id"].as_str().unwrap().to_owned()).collect()
    };
    (ids("continueWatching"), ids("nextUp"))
}

/// "Out of the next episodes": the show is gone for this person and comes back with what they watch of it.
#[tokio::test]
async fn a_show_taken_off_the_start_page_comes_back_when_they_go_on() {
    let w = world();
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let (series, eps) = show(&w, 4);
    for t in [&alice, &root] {
        watched(&w, t, eps[0]).await;
    }
    let second = vec![eps[1].to_string()];
    assert_eq!(start_page(&w, &alice).await.1, second);

    change(&w, &alice, eps[1], json!({"dismissed": true})).await;
    assert!(start_page(&w, &alice).await.1.is_empty());
    // Only for them, and the page of the show still knows where they are.
    assert_eq!(start_page(&w, &root).await.1, second);
    assert_eq!(
        next(&w, &alice, series).await["episode"]["id"],
        eps[1].to_string()
    );

    watched(&w, &alice, eps[1]).await;
    assert_eq!(start_page(&w, &alice).await.1, [eps[2].to_string()]);

    // Out of "continue": it does not move over into the other row.
    change(&w, &alice, eps[2], json!({"positionMs": 60_000})).await;
    assert_eq!(start_page(&w, &alice).await.0, [eps[2].to_string()]);
    change(
        &w,
        &alice,
        eps[2],
        json!({"positionMs": 0, "dismissed": true}),
    )
    .await;
    assert_eq!(start_page(&w, &alice).await, (vec![], vec![]));
}

/// Somebody's own rating: theirs alone, taken back with `null`, left alone by every other change.
#[tokio::test]
async fn a_title_has_the_rating_each_person_gave_it() {
    let w = world();
    let (alice, root) = (w.login("alice").await, w.login("root").await);
    let (series, _) = show(&w, 1);
    let of = async |t: &str| {
        let r = w.send(get(&format!("/items/{series}")).token(t)).await;
        assert_eq!(r.status, StatusCode::OK);
        r.json()["userData"]["rating"].clone()
    };
    change(&w, &alice, series, json!({"rating": 8})).await;
    change(&w, &alice, series, json!({"isFavorite": true})).await;
    assert_eq!(of(&alice).await, json!(8.0));
    assert!(of(&root).await.is_null());

    let too_much = get(&format!("/user-data/{series}"))
        .method(Method::PATCH)
        .token(&alice)
        .json(json!({"rating": 11}));
    assert_eq!(w.send(too_much).await.status, StatusCode::BAD_REQUEST);
    change(&w, &alice, series, json!({"rating": null})).await;
    assert!(of(&alice).await.is_null());
}
