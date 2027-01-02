//! `GET /items?sort=&order=&begun=&played=`: the server orders and filters a library, so a client never has to load all of it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{World, file, get, item, world};
use engine_domain::{DirRef, Id, ItemKind, ItemRepo, Provider};
use serde_json::json;

const FILMS: &str = "/items?kind=movie&recursive=true";

async fn titles(w: &World, tok: &str, path: &str) -> Vec<String> {
    let r = w.send(get(path).token(tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {:?}", r.json());
    r.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect()
}

async fn mark(w: &World, tok: &str, id: Id, change: serde_json::Value) {
    let r = w
        .send(
            get(&format!("/user-data/{id}"))
                .method(Method::PATCH)
                .token(tok)
                .json(change),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
}

/// Three films, each added later than the one before; the names run the other way round.
fn shelf() -> (World, Vec<Id>) {
    let w = world();
    let mut ids = Vec::new();
    for (n, t) in ["Zeta", "Mitte", "Alpha"].iter().enumerate() {
        w.repos
            .set_now(5_000_000_000_000 + i64::try_from(n).unwrap() * 1_000_000);
        let dir = DirRef {
            library: w.lib_movies,
            abs_path: w.root.join("movies"),
        };
        let mut up = item(
            w.lib_movies,
            ItemKind::Movie,
            t,
            &format!("movie:order:{t}"),
            None,
            None,
            vec![file(&dir, &format!("{t}.mkv"), 1_000)],
        );
        // Different films never share a TMDB id (lists show one title once).
        up.provider_ids = vec![(Provider::Tmdb, format!("8{n}"))];
        ids.extend(ItemRepo::upsert_batch(&w.repos, vec![up]).unwrap());
    }
    w.core.hub().poke();
    (w, ids)
}

#[tokio::test]
async fn the_newest_come_first_and_the_order_turns() {
    let (w, _) = shelf();
    // Bob has one library; alice sees two films with one TMDB id, and which of them a list shows
    // depends on its order.
    let t = w.login("bob").await;
    let newest = titles(&w, &t, &format!("{FILMS}&sort=latest")).await;
    assert_eq!(&newest[..3], ["Alpha", "Mitte", "Zeta"]);
    let oldest = titles(&w, &t, &format!("{FILMS}&sort=latest&order=asc")).await;
    assert_eq!(oldest.len(), newest.len());
    assert_eq!(&oldest[oldest.len() - 3..], ["Zeta", "Mitte", "Alpha"]);

    let named = titles(&w, &t, &format!("{FILMS}&sort=name")).await;
    assert_eq!(named, titles(&w, &t, FILMS).await, "the order without sort");
    let mut back = titles(&w, &t, &format!("{FILMS}&sort=name&order=desc")).await;
    back.reverse();
    assert_eq!(back, named);
}

/// A new season yesterday puts a series that is there for years in front of last week's film.
#[tokio::test]
async fn a_series_with_a_new_season_is_among_the_newest() {
    let w = world();
    const DAY: i64 = 86_400_000;
    let at = |id: Id, day: i64| {
        let set = |i: &mut engine_domain::ItemRow| i.added_at = 5_000_000_000_000 + day * DAY;
        w.repos.edit_item(id, set).unwrap();
    };
    // The film came between the first and the newest episode of "Show".
    let film = item(
        w.lib_shows,
        ItemKind::Movie,
        "Film",
        "movie:f",
        None,
        None,
        vec![],
    );
    let film = ItemRepo::upsert_batch(&w.repos, vec![film]).unwrap()[0];
    for (id, day) in [(w.series, 0), (w.ep1, 0), (film, 50), (w.ep2, 99)] {
        at(id, day);
    }
    w.core.hub().poke();
    let t = w.login("alice").await;
    let base = format!(
        "/items?kind=movie,series&recursive=true&libraryId={}&sort=latest",
        w.lib_shows
    );
    assert_eq!(titles(&w, &t, &base).await, ["Show", "Film"]);
    let back = titles(&w, &t, &format!("{base}&order=asc")).await;
    assert_eq!(back, ["Film", "Show"]);
}

#[tokio::test]
async fn pages_of_an_order_neither_repeat_nor_miss_a_title() {
    let (w, _) = shelf();
    let t = w.login("alice").await;
    // Every film has the same year: the name decides, on every page.
    let whole = titles(&w, &t, &format!("{FILMS}&sort=year")).await;
    let mut paged = Vec::new();
    let mut cursor = String::new();
    loop {
        let r = w
            .send(get(&format!("{FILMS}&sort=year&limit=1&cursor={cursor}")).token(&t))
            .await
            .json();
        assert_eq!(r["total"].as_u64().unwrap() as usize, whole.len());
        paged.push(r["items"][0]["title"].as_str().unwrap().to_owned());
        match r["nextCursor"].as_str() {
            Some(c) => cursor = c.to_owned(),
            None => break,
        }
    }
    assert_eq!(paged, whole);
}

#[tokio::test]
async fn begun_and_unwatched_are_the_persons_own() {
    let (w, ids) = shelf();
    let t = w.login("alice").await;
    for (id, change) in [
        (ids[0], json!({"positionMs": 60_000})),
        (ids[1], json!({"played": true})),
    ] {
        mark(&w, &t, id, change).await;
    }
    assert_eq!(
        titles(&w, &t, &format!("{FILMS}&begun=true")).await,
        ["Zeta"]
    );
    let open = titles(&w, &t, &format!("{FILMS}&played=false")).await;
    assert!(open.contains(&"Alpha".to_owned()) && !open.contains(&"Mitte".to_owned()));
    assert_eq!(
        titles(&w, &t, &format!("{FILMS}&played=true")).await,
        ["Mitte"]
    );
}

/// A series has no mark of its own: its episodes say whether it is begun or watched.
#[tokio::test]
async fn a_series_is_begun_or_watched_as_its_episodes_are() {
    let w = world();
    let t = w.login("alice").await;
    let shelf = async |filter: &str| -> Vec<String> {
        titles(
            &w,
            &t,
            &format!("/items?kind=series&recursive=true&{filter}"),
        )
        .await
    };
    let none: [&str; 0] = [];
    assert_eq!(shelf("begun=true").await, none);
    assert_eq!(shelf("played=false").await, ["Show"]);

    mark(&w, &t, w.ep1, json!({"played": true})).await;
    assert_eq!(shelf("begun=true").await, ["Show"]);
    assert_eq!(shelf("played=false").await, ["Show"]);
    assert_eq!(shelf("played=true").await, none);

    mark(&w, &t, w.ep2, json!({"played": true})).await;
    assert_eq!(shelf("begun=true").await, none);
    assert_eq!(shelf("played=false").await, none);
    assert_eq!(shelf("played=true").await, ["Show"]);
}

/// What an answer would leave out is refused, not ignored.
#[tokio::test]
async fn a_collection_and_the_letters_refuse_an_order_they_do_not_have() {
    let (w, ids) = shelf();
    let t = w.login("bob").await;
    let collection = format!("/items?collection={}", w.movie);
    let letters = format!("/items/letters{}", &FILMS["/items".len()..]);
    for bad in [
        format!("{collection}&sort=name"),
        format!("{collection}&sort=year&order=asc"),
        format!("{collection}&begun=true"),
        format!("{collection}&played=false"),
        format!("{letters}&sort=year"),
        format!("{letters}&sort=name&order=desc"),
    ] {
        let r = w.send(get(&bad).token(&t)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    // The filters count for the letters as for the list.
    mark(&w, &t, ids[1], json!({"played": true})).await;
    for filter in ["sort=name", "played=true", "played=false&sort=name"] {
        let list = titles(&w, &t, &format!("{FILMS}&{filter}")).await;
        let r = w.send(get(&format!("{letters}&{filter}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::OK, "{filter}: {:?}", r.json());
        assert_eq!(r.json()["total"], list.len(), "{filter}");
    }
}

#[tokio::test]
async fn an_unknown_order_is_refused() {
    let w = world();
    let t = w.login("alice").await;
    for bad in ["sort=size", "sort=name&order=up", "order=desc"] {
        let r = w.send(get(&format!("{FILMS}&{bad}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

/// "Zuletzt gesehen": what this person watched last comes first, a series by its episodes, the rest behind it both ways.
#[tokio::test]
async fn watched_orders_by_the_day_somebody_watched_it() {
    let (w, ids) = shelf();
    let t = w.login("alice").await;
    for id in [ids[2], ids[0]] {
        mark(&w, &t, id, json!({"played": true})).await;
        w.clock
            .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
    }
    let got = titles(&w, &t, &format!("{FILMS}&sort=watched")).await;
    assert_eq!(got[..2], ["Zeta", "Alpha"]);
    let back = titles(&w, &t, &format!("{FILMS}&sort=watched&order=asc")).await;
    assert_eq!(back[..2], ["Alpha", "Zeta"]);
    assert_eq!(got.len(), back.len());
    // Somebody else has watched nothing.
    let b = w.login("root").await;
    let all = titles(&w, &b, &format!("{FILMS}&sort=watched")).await;
    assert_eq!(all, titles(&w, &b, &format!("{FILMS}&sort=name")).await);
}

#[tokio::test]
async fn random_keeps_its_order_from_page_to_page() {
    let (w, _) = shelf();
    let t = w.login("alice").await;
    let count = titles(&w, &t, FILMS).await.len();
    let mut paged = Vec::new();
    let mut cursor = String::new();
    loop {
        let r = w
            .send(get(&format!("{FILMS}&sort=random&limit=1&cursor={cursor}")).token(&t))
            .await
            .json();
        paged.push(r["items"][0]["title"].as_str().unwrap().to_owned());
        match r["nextCursor"].as_str() {
            Some(c) => cursor = c.to_owned(),
            None => break,
        }
    }
    assert_eq!(paged.len(), count);
    for film in ["Alpha", "Mitte", "Zeta"] {
        assert_eq!(paged.iter().filter(|t| *t == film).count(), 1, "{paged:?}");
    }
    let fixed = async |seed: u32| titles(&w, &t, &format!("{FILMS}&sort=random&seed={seed}")).await;
    assert_eq!(fixed(7).await, fixed(7).await);
    let first = fixed(1).await;
    let mut other = false;
    for seed in 2..12 {
        other |= fixed(seed).await != first;
    }
    assert!(other, "another number, another order");
    for wrong in [
        "&sort=random&cursor=o1",
        "&sort=random&cursor=o1rzz",
        "&resolution=8k",
        "&audio=german",
    ] {
        let r = w.send(get(&format!("{FILMS}{wrong}")).token(&t)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
}

/// A list that fills itself follows what its owner watches and what the library gets; nobody edits it by hand.
#[tokio::test]
async fn a_list_with_a_rule_fills_itself() {
    let (w, ids) = shelf();
    let t = w.login("alice").await;
    let make = async |name: &str, rule: serde_json::Value| {
        let body = json!({"name": name, "rule": rule});
        w.send(get("/playlists").method(Method::POST).token(&t).json(body))
            .await
    };
    let r = make(
        "Still to see",
        json!({"kind": "movie", "played": false, "sort": "name"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.json());
    let (list, auto) = (r.json()["id"].clone(), r.json()["auto"].clone());
    assert_eq!(auto, true);
    let list = list.as_str().unwrap().to_owned();
    let shown = async || {
        let r = w
            .send(get(&format!("/playlists/{list}")).token(&t))
            .await
            .json();
        let names: Vec<String> = r["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["item"]["title"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(r["playlist"]["itemCount"], names.len());
        (names, r["items"][0]["entryId"].clone())
    };
    let (before, entry) = shown().await;
    assert!(before.contains(&"Alpha".to_owned()) && before.contains(&"Zeta".to_owned()));
    assert_eq!(
        before,
        titles(&w, &t, &format!("{FILMS}&played=false&sort=name")).await
    );
    mark(&w, &t, ids[0], json!({"played": true})).await;
    let (after, _) = shown().await;
    assert_eq!(after.len(), before.len() - 1);
    assert!(!after.contains(&"Zeta".to_owned()));
    let all = w.send(get("/playlists").token(&t)).await.json();
    assert_eq!(all["playlists"][0]["itemCount"], after.len());

    for (path, body) in [
        ("items".to_owned(), json!({"itemIds": [ids[0]]})),
        ("items/remove".to_owned(), json!({"entryIds": [entry]})),
        (
            format!("items/{}/move", entry.as_str().unwrap()),
            json!({"index": 1}),
        ),
    ] {
        let r = w
            .send(
                get(&format!("/playlists/{list}/{path}"))
                    .method(Method::POST)
                    .token(&t)
                    .json(body),
            )
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }

    // Of series it holds the episodes, one after the other.
    let r = make("Show", json!({"kind": "series", "played": false})).await;
    assert_eq!(r.json()["itemCount"], 2, "{:?}", r.json());
    mark(&w, &t, w.ep1, json!({"played": true})).await;
    let show = r.json()["id"].as_str().unwrap().to_owned();
    let r = w
        .send(get(&format!("/playlists/{show}")).token(&t))
        .await
        .json();
    assert_eq!(r["items"][0]["item"]["id"], w.ep2.to_string());
    assert_eq!(r["total"], 1);
    let r = make("Begun", json!({"kind": "series", "begun": true})).await;
    assert_eq!(r.json()["itemCount"], 1, "{:?}", r.json());

    for wrong in [
        json!({"kind": "track"}),
        json!({"kind": "movie", "sort": "size"}),
        json!({"kind": "movie", "colour": "red"}),
    ] {
        let r = make("Wrong", wrong.clone()).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{wrong}");
    }
    // Somebody else has no such list.
    let root = w.login("root").await;
    let r = w
        .send(get(&format!("/playlists/{list}")).token(&root))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
