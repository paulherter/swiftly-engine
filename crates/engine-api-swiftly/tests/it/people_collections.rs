//! `GET /items?collection=`, `GET /items/{id}/people` and `GET /persons/{id}` over HTTP.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;
use axum::http::StatusCode;
use common::*;
use engine_domain::*;
use std::sync::{Arc, Mutex};

/// People and collections the test sets up after the items exist.
#[derive(Default)]
struct FakeMeta {
    person: Mutex<Option<Id>>,
    movies: Mutex<Vec<Id>>,
}

impl MetaRepo for FakeMeta {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn values(&self, _: Id, _: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
    fn people(&self, _: Id) -> Result<Vec<PersonView>> {
        Ok(vec![PersonView {
            person_id: self.person.lock().unwrap().unwrap(),
            name: "Mika Rosen".into(),
            kind: "actor".into(),
            role: Some("Lena".into()),
            tmdb_id: None,
        }])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> Result<()> {
        Ok(())
    }
    fn person(&self, id: Id) -> Result<Option<PersonRow>> {
        Ok(
            (Some(id) == *self.person.lock().unwrap()).then(|| PersonRow {
                id,
                name: "Mika Rosen".into(),
                overview: Some("Actor.".into()),
                birth_date: None,
                tmdb_id: Some(974_169),
            }),
        )
    }
    fn persons(&self, term: &str, _: u32, _: u32) -> Result<Vec<PersonRow>> {
        let me = self.person.lock().unwrap().unwrap();
        Ok(if "mika rosen".contains(&term.to_lowercase()) {
            self.person(me)?.into_iter().collect()
        } else {
            vec![]
        })
    }
    fn person_items(&self, _: Id) -> Result<Vec<Id>> {
        Ok(self.movies.lock().unwrap().clone())
    }
    fn collection_members(&self, _: Id) -> Result<Vec<Id>> {
        Ok(self.movies.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn collection_members_people_and_person_page() {
    let meta = Arc::new(FakeMeta::default());
    let w = world_meta(Arc::clone(&meta) as Arc<dyn MetaRepo>);
    *meta.person.lock().unwrap() = Some(Id::from_bytes([5; 16]));
    let ids = w.add_movies(&["Alpha".into(), "Beta".into()]);
    // `secret_movie` sits in a library bob may not see: it never shows up.
    *meta.movies.lock().unwrap() = vec![ids[0], ids[1], w.secret_movie];
    let col = ItemRepo::upsert_batch(
        &w.repos,
        vec![item(
            w.lib_movies,
            ItemKind::Collection,
            "Blender Set",
            "collection:test",
            None,
            None,
            vec![],
        )],
    )
    .unwrap()[0];
    let alice = w.login("bob").await;

    let r = w
        .send(get(&format!("/items?collection={col}")).token(&alice))
        .await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let j = r.json();
    // (`total` comes from the database filter; the fake store has none)
    assert_eq!(j["items"].as_array().unwrap().len(), 2);
    assert_eq!(j["items"][0]["title"], "Alpha");
    assert_eq!(j["items"][1]["title"], "Beta");

    // a movie is no collection
    let r = w
        .send(get(&format!("/items?collection={}", ids[0])).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    // no token
    let r = w.send(get(&format!("/items?collection={col}"))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    let r = w
        .send(get(&format!("/items/{}/people", ids[0])).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["people"][0]["name"], "Mika Rosen");
    assert_eq!(j["people"][0]["role"], "Lena");
    let pid = j["people"][0]["id"].as_str().unwrap().to_owned();

    // Search finds the person too (it used to skip the "person" group).
    let r = w.send(get("/search?q=mika").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["people"][0]["name"], "Mika Rosen");
    assert_eq!(j["people"][0]["id"], pid.as_str());
    // TMDB's number: with it the web finds what else the person made.
    assert_eq!(j["people"][0]["tmdbId"], 974_169);
    assert!(
        j["people"][0].get("imageTag").is_none(),
        "no picture: the page must not ask for one"
    );

    let r = w.send(get(&format!("/persons/{pid}")).token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    let j = r.json();
    assert_eq!(j["name"], "Mika Rosen");
    assert_eq!(j["tmdbId"], 974_169);
    assert_eq!(
        j["credits"].as_array().unwrap().len(),
        2,
        "hidden titles are left out"
    );

    let r = w
        .send(get(&format!("/persons/{}", ids[0])).token(&alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get(&format!("/persons/{pid}"))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
