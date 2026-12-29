//! `GET /items/{id}/extras`: trailers first, then the other extras; kind, title, runtime, image.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{MOVIE_SIZE, bytes_of, file, get, item, world};
use engine_domain::{DirRef, DirRepo, ExtraType, ItemKind, ItemRepo, ParentRef, extra_logical_key};

#[tokio::test]
async fn extras_route_lists_trailers_first_and_hides_unseen_parents() {
    let w = world();
    let t = w.login("alice").await;
    let abs = w.root.join("movies").join("extras");
    std::fs::create_dir_all(&abs).unwrap();
    let dir = DirRef {
        library: w.lib_movies,
        abs_path: abs.clone(),
    };
    DirRepo::upsert(&w.repos, &dir, None, 0, 0, 0, 1).unwrap();
    let movie = ItemRepo::by_id(&w.repos, w.movie).unwrap().unwrap();
    let mut batch = Vec::new();
    for (kind, title, name) in [
        (ExtraType::Featurette, "Making of", "m.mkv"),
        (ExtraType::Trailer, "Teaser", "t.mkv"),
    ] {
        std::fs::write(abs.join(name), bytes_of(MOVIE_SIZE)).unwrap();
        let logical = extra_logical_key(kind, &movie.content_key, title);
        let mut up = item(
            w.lib_movies,
            ItemKind::Extra,
            title,
            &logical,
            Some(ParentRef::Existing(w.movie)),
            None,
            vec![file(&dir, name, MOVIE_SIZE as u64)],
        );
        up.provider_ids.clear();
        batch.push(up);
    }
    ItemRepo::upsert_batch(&w.repos, batch).unwrap();

    let r = w
        .send(get(&format!("/items/{}/extras", w.movie)).token(&t))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    let items = j["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{j}");
    assert_eq!(items[0]["kind"], "trailer");
    assert_eq!(items[0]["title"], "Teaser");
    assert_eq!(items[1]["kind"], "featurette");
    assert!(items[0]["id"].is_string());
    let all = w.send(get("/items?kind=movie").token(&t)).await.json();
    assert!(
        all["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["title"] != "Teaser")
    );
    let bob = w.login("bob").await;
    let r = w
        .send(get(&format!("/items/{}/extras", w.secret_movie)).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
}
