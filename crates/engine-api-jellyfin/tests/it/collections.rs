//! COLL-1: Jellyfin `/Collections` (create, add, remove): the answers Jellyfin gives, admin only.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use engine_domain::UserRepo;

use crate::common::*;

#[tokio::test]
async fn collections_are_created_filled_and_emptied_the_jellyfin_way() {
    let meta = Arc::new(engine_testkit::FakeCollections::default());
    let m = Arc::clone(&meta);
    let w = world_with(move |c| c.with_meta(m));
    meta.attach(w.repos.clone());
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let admin = w.login("alice").await;
    let bob = w.login("bob").await;
    let sess = w.core.authenticate(&admin, None).unwrap();
    let movie = w.movie.to_string();

    // Create answers {Id}; unknown query names are ignored like Jellyfin does.
    let r = w
        .send(
            get(&format!("/Collections?Name=Set&Ids={movie}&IsLocked=true"))
                .method(Method::POST)
                .token(&admin),
        )
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let col = r.json()["Id"].as_str().unwrap().to_owned();
    let names: Vec<String> = w
        .core
        .collections_of(&sess, w.movie)
        .unwrap()
        .into_iter()
        .map(|c| c.1)
        .collect();
    assert_eq!(names, ["Set"]);

    // Removing and adding answer 204; adding twice is fine.
    let uri = format!("/Collections/{col}/Items?Ids={movie}");
    let r = w.send(get(&uri).method(Method::DELETE).token(&admin)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(w.core.collections_of(&sess, w.movie).unwrap().is_empty());
    for _ in 0..2 {
        let r = w.send(get(&uri).method(Method::POST).token(&admin)).await;
        assert_eq!(r.status, StatusCode::NO_CONTENT);
    }
    assert_eq!(w.core.collections_of(&sess, w.movie).unwrap().len(), 1);

    // Missing name is a 400; a normal user may not edit.
    let r = w
        .send(get("/Collections").method(Method::POST).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w
        .send(get("/Collections?Name=x").method(Method::POST).token(&bob))
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = w.send(get(&uri).method(Method::DELETE).token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(w.core.collections_of(&sess, w.movie).unwrap().len(), 1);
}

/// COLL-2: a box set answers `/Items?ParentId=<boxset>` and `/Users/{id}/Items?ParentId=<boxset>`
/// with its members, like Jellyfin's linked children; an empty box set answers an empty list.
#[tokio::test]
async fn a_box_set_lists_its_members_under_parent_id() {
    let meta = Arc::new(engine_testkit::FakeCollections::default());
    let m = Arc::clone(&meta);
    let w = world_with(move |c| c.with_meta(m));
    meta.attach(w.repos.clone());
    let mut policy = UserRepo::get(&w.repos, w.alice).unwrap().unwrap().policy;
    policy.is_administrator = true;
    UserRepo::set_policy(&w.repos, w.alice, policy).unwrap();
    let admin = w.login("alice").await;
    let (movie, series) = (w.movie.to_string(), w.series.to_string());
    let r = w
        .send(
            get(&format!("/Collections?Name=Set&Ids={movie},{series}"))
                .method(Method::POST)
                .token(&admin),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let col = r.json()["Id"].as_str().unwrap().to_owned();
    let names = |v: &serde_json::Value| -> Vec<String> {
        v["Items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["Id"].as_str().unwrap().to_owned())
            .collect()
    };
    let uid = w.alice.to_string();
    for uri in [
        format!("/Items?ParentId={col}"),
        format!("/Users/{uid}/Items?ParentId={col}"),
        format!("/Items?ParentId={col}&Recursive=true&IncludeItemTypes=Movie,Series"),
    ] {
        let r = w.send(get(&uri).token(&admin)).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        let v = r.json();
        let mut got = names(&v);
        got.sort();
        let mut want = vec![movie.replace('-', ""), series.replace('-', "")];
        want.sort();
        assert_eq!(got.len(), 2, "{uri}: {v}");
        assert_eq!(v["TotalRecordCount"], 2, "{uri}");
        assert_eq!(
            got.iter().map(|g| g.replace('-', "")).collect::<Vec<_>>(),
            want,
            "{uri}"
        );
    }
    // Only the movies of the box set when the client asks for movies.
    let r = w
        .send(get(&format!("/Items?ParentId={col}&IncludeItemTypes=Movie")).token(&admin))
        .await;
    assert_eq!(r.json()["TotalRecordCount"], 1);

    // Emptied: an empty list, not the whole library.
    let uri = format!("/Collections/{col}/Items?Ids={movie},{series}");
    let r = w.send(get(&uri).method(Method::DELETE).token(&admin)).await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = w
        .send(get(&format!("/Items?ParentId={col}")).token(&admin))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["TotalRecordCount"], 0);
    assert!(r.json()["Items"].as_array().unwrap().is_empty());
}
