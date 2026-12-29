//! Genre filter for films and series: `GET /items?genre=` and `GET /genres`. The genre list shows only what the
//! signed-in person may see (parental rules hide a title and so its genres), with counts, A to Z.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use axum::http::StatusCode;
use common::{World, get, world_meta};
use engine_domain::{Id, MetaPatch, MetaRepo, PersonView, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn ids(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_owned())
        .collect()
}

fn names(v: &Value) -> Vec<(String, u64)> {
    v["genres"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            (
                g["name"].as_str().unwrap().to_owned(),
                g["count"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// The genres of every item, as the metadata repo of a real server would hold them.
#[derive(Default)]
struct Genres(Mutex<HashMap<Id, Vec<String>>>);

impl MetaRepo for Genres {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, id: Id, kind: &str) -> Result<Vec<String>> {
        let all = self.0.lock().unwrap();
        Ok(match kind {
            "genre" => all.get(&id).cloned().unwrap_or_default(),
            _ => vec![],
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

struct Shelf {
    w: World,
    /// Drama
    a: Id,
    /// Horror and Drama
    b: Id,
}

fn shelf() -> Shelf {
    let meta = Arc::new(Genres::default());
    let w = world_meta(Arc::<Genres>::clone(&meta));
    let m = w.add_movies(&["Alpha".to_owned(), "Bravo".to_owned()]);
    let (a, b) = (m[0], m[1]);
    for (id, g) in [
        (a, &["Drama"][..]),
        (b, &["Horror", "Drama"][..]),
        (w.series, &["Comedy"][..]),
    ] {
        w.repos.set_genres(id, g);
        meta.0
            .lock()
            .unwrap()
            .insert(id, g.iter().map(|x| (*x).to_owned()).collect());
    }
    Shelf { w, a, b }
}

async fn list(w: &World, tok: &str, path: &str) -> Value {
    let r = w.send(get(path).token(tok)).await;
    assert_eq!(r.status, StatusCode::OK, "{path}: {:?}", r.json());
    r.json()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

#[tokio::test]
async fn the_genre_filter_narrows_the_item_list() {
    let Shelf { w, a, b } = shelf();
    let t = w.login("alice").await;
    let (a, b) = (a.to_string(), b.to_string());
    let all = ids(&list(&w, &t, "/items?kind=movie&recursive=true").await);
    assert!(
        all.contains(&a) && all.contains(&b) && all.len() > 2,
        "{all:?}"
    );
    let drama = ids(&list(&w, &t, "/items?kind=movie&recursive=true&genre=Drama").await);
    assert_eq!(sorted(drama), sorted(vec![a.clone(), b.clone()]));
    let horror = ids(&list(&w, &t, "/items?kind=movie&recursive=true&genre=Horror").await);
    assert_eq!(horror, std::slice::from_ref(&b));
    // A comma list matches any of the names.
    let any = ids(&list(
        &w,
        &t,
        "/items?kind=movie,series&recursive=true&genre=Horror,Comedy",
    )
    .await);
    assert_eq!(sorted(any), sorted(vec![b, w.series.to_string()]));
    // The A-Z strip follows the same filter.
    let letters = list(
        &w,
        &t,
        "/items/letters?kind=movie&recursive=true&genre=Horror",
    )
    .await;
    assert_eq!(letters["total"], 1);
}

#[tokio::test]
async fn an_unknown_genre_gives_an_empty_list() {
    let Shelf { w, .. } = shelf();
    let t = w.login("alice").await;
    let v = list(&w, &t, "/items?kind=movie&recursive=true&genre=Polka").await;
    assert!(ids(&v).is_empty());
    assert_eq!(v["total"], 0);
}

#[tokio::test]
async fn the_genre_list_has_counts_sorted_and_per_library_and_kind() {
    let Shelf { w, .. } = shelf();
    let t = w.login("alice").await;
    let v = list(&w, &t, "/genres?kind=movie").await;
    assert_eq!(
        names(&v),
        [("Drama".to_owned(), 2), ("Horror".to_owned(), 1)]
    );
    let v = list(&w, &t, "/genres?kind=series").await;
    assert_eq!(names(&v), [("Comedy".to_owned(), 1)]);
    let v = list(&w, &t, "/genres").await;
    assert_eq!(names(&v).len(), 3);
    // One library only: the films live in one, the series in another.
    let v = list(
        &w,
        &t,
        &format!("/genres?kind=movie&libraryId={}", w.lib_movies),
    )
    .await;
    assert_eq!(names(&v).len(), 2);
    let v = list(
        &w,
        &t,
        &format!("/genres?kind=movie&libraryId={}", w.lib_shows),
    )
    .await;
    assert!(names(&v).is_empty());
    let v = list(
        &w,
        &t,
        &format!("/genres?kind=series&libraryId={}", w.lib_shows),
    )
    .await;
    assert_eq!(names(&v), [("Comedy".to_owned(), 1)]);
    let r = w.send(get("/genres?kind=episode").token(&t)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = w.send(get("/genres?kind=movie")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_hidden_title_does_not_leak_its_genre() {
    let Shelf { w, b, .. } = shelf();
    w.repos.set_tags(b, &["Adult"]);
    let root = w.session(&w.login("root").await);
    let mut p = w.core.user(&root, w.alice).unwrap().policy;
    p.blocked_tags = vec!["adult".into()];
    w.core.set_policy(&root, w.alice, p).unwrap();
    let t = w.login("alice").await;
    let v = list(&w, &t, "/genres?kind=movie").await;
    assert_eq!(names(&v), [("Drama".to_owned(), 1)]);
    let v = list(&w, &t, "/items?kind=movie&recursive=true&genre=Horror").await;
    assert!(ids(&v).is_empty());
    // The unrestricted administrator still sees Horror.
    let r = w.login("root").await;
    let v = list(&w, &r, "/genres?kind=movie").await;
    assert!(names(&v).iter().any(|(n, _)| n == "Horror"));
}
