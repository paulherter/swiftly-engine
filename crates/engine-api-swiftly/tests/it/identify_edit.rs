//! IDENT-1: administrators re-match a title, edit fields and pick a provider picture. The fakes
//! record what the core hands to the metadata store and the provider; no network.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use engine_domain::{Id, Identifier, MetaPatch, MetaRepo, Provider, RemoteHit, RemoteImage};
use serde_json::json;

use crate::common::*;

#[derive(Default)]
struct Rec {
    log: Mutex<Vec<String>>,
}

impl Rec {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl MetaRepo for Rec {
    fn apply_meta(&self, _: Id, _: MetaPatch, _: i64) -> engine_domain::Result<Vec<String>> {
        Ok(vec![])
    }
    fn edit_meta(
        &self,
        _: Id,
        p: MetaPatch,
        _: Vec<String>,
        _: i64,
    ) -> engine_domain::Result<Vec<String>> {
        let f = engine_domain::patch_fields(&p);
        self.log.lock().unwrap().push(format!(
            "edit {} title={:?} year={:?} overview={:?} genres={:?} rating={:?} sort={:?}",
            f.join(","),
            p.title,
            p.year,
            p.overview,
            p.genres,
            p.community_rating,
            p.sort_title
        ));
        Ok(f)
    }
    fn values(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<String>> {
        Ok(if kind == "genre" {
            vec!["Drama".into(), "Crime".into()]
        } else {
            vec![]
        })
    }
    fn people(&self, _: Id) -> engine_domain::Result<Vec<engine_domain::PersonView>> {
        Ok(vec![])
    }
    fn pending_meta(&self, _: &[&str], _: i64, _: u32) -> engine_domain::Result<Vec<Id>> {
        Ok(vec![])
    }
    fn set_locked_fields(&self, _: Id, _: Vec<String>) -> engine_domain::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Ident {
    log: Mutex<Vec<String>>,
}

impl Ident {
    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Identifier for Ident {
    fn search(
        &self,
        kind: &str,
        name: &str,
        year: Option<i32>,
    ) -> engine_domain::Result<Vec<RemoteHit>> {
        self.log
            .lock()
            .unwrap()
            .push(format!("search {kind} {name} {year:?}"));
        Ok(vec![RemoteHit {
            provider: Provider::Tmdb,
            external_id: "603".into(),
            title: "The Matrix".into(),
            year: Some(1999),
            overview: Some("A hacker.".into()),
            kind: None,
        }])
    }
    fn identify(&self, item: Id, _: Provider, ext: &str) -> engine_domain::Result<()> {
        self.log
            .lock()
            .unwrap()
            .push(format!("identify {item} {ext}"));
        Ok(())
    }
    fn remote_images(&self, _: Id, kind: &str) -> engine_domain::Result<Vec<RemoteImage>> {
        self.log.lock().unwrap().push(format!("images {kind}"));
        Ok(vec![RemoteImage {
            kind: "primary".into(),
            url: "https://image.tmdb.org/t/p/original/a.jpg".into(),
            thumb_url: "https://image.tmdb.org/t/p/w342/a.jpg".into(),
            width: Some(2000),
            height: Some(3000),
            language: Some("en".into()),
            rating: Some(5.5),
            votes: Some(10),
        }])
    }
    fn set_remote_image(&self, _: Id, kind: &str, url: &str) -> engine_domain::Result<()> {
        self.log.lock().unwrap().push(format!("set {kind} {url}"));
        Ok(())
    }
}

fn post(uri: &str, token: &str, body: serde_json::Value) -> Req<'static> {
    get(uri).method(Method::POST).token(token).json(body)
}

#[tokio::test]
async fn admins_rematch_edit_and_pick_pictures() {
    let (rec, ident) = (Arc::new(Rec::default()), Arc::new(Ident::default()));
    let w = world_ident(Arc::clone(&rec) as _, Arc::clone(&ident) as _);
    let (root, bob) = (w.login("root").await, w.login("bob").await);
    let m = w.movie;

    // Everybody else: no.
    for (method, path, body) in [
        (
            Method::POST,
            format!("/admin/items/{m}/identify/search"),
            json!({}),
        ),
        (
            Method::POST,
            format!("/admin/items/{m}/identify"),
            json!({"id": "603"}),
        ),
        (
            Method::PATCH,
            format!("/admin/items/{m}"),
            json!({"title": "X"}),
        ),
        (
            Method::POST,
            format!("/admin/items/{m}/remote-images"),
            json!({"kind": "primary", "url": "u"}),
        ),
    ] {
        let r = w
            .send(get(&path).method(method).token(&bob).json(body))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        w.send(get(&format!("/admin/items/{m}/remote-images")).token(&bob))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert!(rec.log().is_empty() && ident.log().is_empty());

    // Search defaults to the item's own title and year.
    let r = w
        .send(post(
            &format!("/admin/items/{m}/identify/search"),
            &root,
            json!({}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["candidates"][0]["id"], "603");
    assert_eq!(r.json()["candidates"][0]["provider"], "tmdb");
    let r = w
        .send(post(
            &format!("/admin/items/{m}/identify/search"),
            &root,
            json!({"name": "Matrix", "year": 1999}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(ident.log()[0], "search movie Movie Some(2020)");
    assert_eq!(ident.log()[1], "search movie Matrix Some(1999)");

    // Apply: a number only.
    let r = w
        .send(post(
            &format!("/admin/items/{m}/identify"),
            &root,
            json!({"id": "603"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(ident.log()[2], format!("identify {m} 603"));
    for bad in ["x/../y", "", "1234567890123"] {
        let r = w
            .send(post(
                &format!("/admin/items/{m}/identify"),
                &root,
                json!({"id": bad}),
            ))
            .await;
        assert!(r.status.is_client_error(), "{bad}");
    }
    // A series is matched like a movie; an episode is no title to match.
    let series = w.series;
    let r = w
        .send(post(
            &format!("/admin/items/{series}/identify/search"),
            &root,
            json!({}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        ident
            .log()
            .last()
            .unwrap()
            .starts_with("search series Show")
    );
    let ep = w.ep1;
    let r = w
        .send(post(
            &format!("/admin/items/{ep}/identify/search"),
            &root,
            json!({}),
        ))
        .await;
    assert!(r.status.is_client_error());

    // Edit: trimmed, deduplicated, rounded; bad values refused and nothing written for them.
    let r = w
        .send(get(&format!("/admin/items/{m}")).method(Method::PATCH).token(&root).json(json!({
            "title": "  New Title ", "year": 2001, "overview": "Text", "genres": ["Drama", "drama", " Crime "],
            "communityRating": 7.26, "sortTitle": "title, new"
        })))
        .await;
    assert_eq!(
        r.status,
        StatusCode::NO_CONTENT,
        "{}",
        String::from_utf8_lossy(&r.body)
    );
    let l = rec.log();
    assert_eq!(
        l[0],
        "edit title,sort_title,overview,year,community_rating,genres title=Some(\"New Title\") year=Some(2001) overview=Some(\"Text\") genres=Some([\"Drama\", \"Crime\"]) rating=Some(7.3) sort=Some(\"title, new\")"
    );
    for bad in [
        json!({"year": 1700}),
        json!({"title": "  "}),
        json!({"communityRating": 11}),
        json!({"genres": [""]}),
    ] {
        let r = w
            .send(
                get(&format!("/admin/items/{m}"))
                    .method(Method::PATCH)
                    .token(&root)
                    .json(bad.clone()),
            )
            .await;
        assert!(r.status.is_client_error(), "{bad}");
    }
    assert_eq!(rec.log().len(), 1);

    // Pictures: list, choose.
    let r = w
        .send(get(&format!("/admin/items/{m}/remote-images?kind=primary")).token(&root))
        .await;
    assert_eq!(
        r.json()["images"][0]["url"],
        "https://image.tmdb.org/t/p/original/a.jpg"
    );
    assert_eq!(
        r.json()["images"][0]["thumbUrl"],
        "https://image.tmdb.org/t/p/w342/a.jpg"
    );
    let r = w
        .send(post(
            &format!("/admin/items/{m}/remote-images"),
            &root,
            json!({"kind": "primary", "url": "https://image.tmdb.org/t/p/original/a.jpg"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        ident.log().last().unwrap(),
        "set primary https://image.tmdb.org/t/p/original/a.jpg"
    );

    // The detail call names the genres (and the locked fields, for administrators).
    let j = w
        .send(get(&format!("/items/{m}")).token(&root))
        .await
        .json();
    assert_eq!(j["genres"], json!(["Drama", "Crime"]));
    let j = w.send(get(&format!("/items/{m}")).token(&bob)).await;
    assert!(j.status == StatusCode::OK || j.status == StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_film_search_without_a_metadata_provider_says_why_instead_of_no_hits() {
    let w = world();
    let root = w.login("root").await;
    let m = w.movie;
    let r = w
        .send(post(
            &format!("/admin/items/{m}/identify/search"),
            &root,
            json!({"name": "Matrix"}),
        ))
        .await;
    assert_eq!(r.status, StatusCode::CONFLICT);
    assert_eq!(r.json()["code"], "metadata_off");
    assert!(
        r.json()["message"]
            .as_str()
            .unwrap()
            .starts_with("Filmdaten sind aus")
    );
}
