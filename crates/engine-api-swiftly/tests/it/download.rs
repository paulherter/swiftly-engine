//! `GET /items/{id}/download`: the browser keeps a file, when the person may.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::StatusCode;

use crate::common::*;

#[tokio::test]
async fn a_film_is_kept_by_whoever_may_and_sees_it() {
    let w = world();
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let boss = w.session(&w.login("root").await);
    let url = format!("/items/{}/download", w.movie);

    let r = w.send(get(&url).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, bytes_of(r.body.len()));
    let name = r.headers["content-disposition"].to_str().unwrap();
    assert!(
        name.starts_with("attachment") && name.contains("Movie (2020).mkv"),
        "{name}"
    );
    // A download that broke off goes on.
    let r = w
        .send(get(&url).token(&alice).header("range", "bytes=10-19"))
        .await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.body, bytes_of(20)[10..]);

    assert_eq!(w.send(get(&url)).await.status, StatusCode::UNAUTHORIZED);
    let secret = format!("/items/{}/download", w.secret_movie);
    assert_eq!(
        w.send(get(&secret).token(&bob)).await.status,
        StatusCode::NOT_FOUND
    );

    w.core
        .edit_policy(&boss, w.bob, |p| {
            p.enable_content_downloading = false;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        w.send(get(&url).token(&bob)).await.status,
        StatusCode::FORBIDDEN
    );
    let me = w.send(get("/me").token(&bob)).await.json();
    assert_eq!(me["user"]["canDownload"], false);
}
