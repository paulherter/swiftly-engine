//! `GET /items?favorite=true` lists only what the signed-in user put on the watchlist.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::{Method, StatusCode};
use common::{get, world};
use serde_json::json;

#[tokio::test]
async fn favorite_filter_lists_only_the_users_watchlist() {
    let w = world();
    let t = w.login("alice").await;
    let ids = w.add_movies(&["Alpha".to_owned(), "Beta".to_owned()]);

    let all = w.send(get("/items?kind=movie").token(&t)).await;
    assert_eq!(all.status, StatusCode::OK);
    assert!(all.json()["items"].as_array().unwrap().len() >= 2);

    let none = w.send(get("/items?favorite=true").token(&t)).await;
    assert_eq!(none.status, StatusCode::OK);
    assert!(none.json()["items"].as_array().unwrap().is_empty());

    let r = w
        .send(
            get(&format!("/user-data/{}", ids[0]))
                .method(Method::PATCH)
                .token(&t)
                .json(json!({"isFavorite": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());

    let fav = w.send(get("/items?favorite=true").token(&t)).await;
    let v = fav.json();
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "Alpha");

    let rest = w
        .send(get("/items?favorite=false&kind=movie").token(&t))
        .await;
    let v = rest.json();
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["title"] != "Alpha")
    );
}
