//! Removing titles whose files are gone (`/admin/libraries/{id}/missing`): administrators only,
//! exactly the list that was shown, never while a folder is not there, never a file.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::http::{Method, StatusCode};
use engine_domain::{Id, ItemRepo, LibraryRepo, ScanState};

use crate::common::*;

fn there(w: &World, id: Id) -> bool {
    ItemRepo::by_id(&w.repos, id).unwrap().is_some()
}

async fn remove(w: &World, token: &str, lib: Id, stamp: &str) -> Resp {
    let uri = format!("/admin/libraries/{lib}/missing?stamp={stamp}");
    w.send(get(&uri).method(Method::DELETE).token(token)).await
}

#[tokio::test]
async fn an_administrator_sees_the_missing_titles_and_removes_their_entries() {
    let w = world();
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let uri = format!("/admin/libraries/{}/missing", w.lib_movies);
    let j = w.send(get(&uri).token(&root)).await.json();
    assert_eq!(j["total"], 0);

    let more = w.add_movies(&["Another".to_owned(), "Third".to_owned()]);
    ItemRepo::mark_missing(&w.repos, &[w.movie, more[0]], 100).unwrap();
    ItemRepo::mark_missing(&w.repos, &[w.secret_movie], 100).unwrap();
    let r = w.send(get(&uri).token(&bob)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let j = w
        .send(get(&format!("{uri}?limit=1")).token(&root))
        .await
        .json();
    assert_eq!(j["total"], 2);
    assert_eq!(j["titles"].as_array().unwrap().len(), 1);
    assert_eq!(j["titles"][0]["title"], "Another");
    assert_eq!(j["titles"][0]["kind"], "movie");
    assert_eq!(j["titles"][0]["year"], 2020);
    assert_eq!(j["titles"][0]["missingSince"], 100);
    let stamp = j["stamp"].as_str().unwrap();

    let r = remove(&w, &bob, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = remove(&w, &root, w.lib_movies, "0000000000000000").await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "missing_changed");
    let nowhere = Id::from_bytes([1; 16]);
    let r = remove(&w, &root, nowhere, stamp).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert!(there(&w, w.movie) && there(&w, more[0]));

    let r = remove(&w, &root, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["removed"], 2);
    assert!(!there(&w, w.movie) && !there(&w, more[0]));
    assert!(there(&w, more[1]), "a title that is there stays");
    assert!(there(&w, w.secret_movie), "the other library is untouched");
    assert!(w.root.join("movies/Movie (2020).mkv").is_file());
    let log = w.send(get("/admin/activity").token(&root)).await;
    assert!(
        String::from_utf8_lossy(&log.body).contains("missing titles removed"),
        "the log says it"
    );
}

/// An unplugged disk leaves an empty mount point or none at all.
#[tokio::test]
async fn nothing_is_removed_while_a_folder_is_empty_or_gone_or_the_library_is_read() {
    let w = world();
    let root = w.login("root").await;
    ItemRepo::mark_missing(&w.repos, &[w.movie], 100).unwrap();
    let uri = format!("/admin/libraries/{}/missing", w.lib_movies);
    let j = w.send(get(&uri).token(&root)).await.json();
    let stamp = j["stamp"].as_str().unwrap();

    let state = |s: ScanState| LibraryRepo::set_state(&w.repos, w.lib_movies, &s).unwrap();
    state(ScanState::Reconciling);
    let r = remove(&w, &root, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "scan_running");
    state(ScanState::Idle);

    let (disk, away) = (w.root.join("movies"), w.root.join("unplugged"));
    std::fs::rename(&disk, &away).unwrap();
    let r = remove(&w, &root, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r.json()["code"], "offline");
    std::fs::create_dir(&disk).unwrap();
    let r = remove(&w, &root, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(there(&w, w.movie));

    std::fs::remove_dir(&disk).unwrap();
    std::fs::rename(&away, &disk).unwrap();
    let r = remove(&w, &root, w.lib_movies, stamp).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(!there(&w, w.movie));
}
