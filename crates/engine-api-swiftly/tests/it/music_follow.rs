//! Follow an artist: `PUT/DELETE /music/artists/{id}/follow`, `GET /music/follows`, and the
//! `new_album` notice a scan that adds an album by a followed artist makes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::http::{Method, StatusCode};
use engine_domain::follow::ArtistFollowRepo;
use engine_domain::{Id, ItemRepo, NotifyEvent, ParentRef};
use engine_notify::{ItemBrief, Lookup, NoticeFacts, Notices, NoticesConfig, RequestBrief};
use engine_testkit::{FakeNotices, FakeRepos};
use serde_json::Value;

use crate::common::{World, get, item, world};
use crate::music_api::add_music;

fn put(uri: &str, token: &str) -> crate::common::Req<'static> {
    get(uri).method(Method::PUT).token(token)
}

fn delete(uri: &str, token: &str) -> crate::common::Req<'static> {
    get(uri).method(Method::DELETE).token(token)
}

fn names(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn follow_unfollow_and_list_are_per_person_and_only_for_artists() {
    let w = world();
    let m = add_music(&w);
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let follow = |id: Id| format!("/music/artists/{id}/follow");

    let r = w.send(get("/music/follows").token(&alice)).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(names(&r.json()).is_empty());

    for _ in 0..2 {
        // Twice is the same as once.
        let r = w.send(put(&follow(m.artist_a), &alice)).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.json());
        assert_eq!(r.json()["following"], true);
    }
    w.send(put(&follow(m.artist_b), &alice)).await;
    let v = w.send(get("/music/follows").token(&alice)).await.json();
    assert_eq!(v["total"], 2);
    assert_eq!(names(&v).len(), 2);
    // Bob follows nobody: the lists are per person.
    let v = w.send(get("/music/follows").token(&bob)).await.json();
    assert!(names(&v).is_empty());

    // Only an artist can be followed; an unknown id and a missing token are refused.
    for id in [m.first, m.t1] {
        let r = w.send(put(&follow(id), &alice)).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{id}");
    }
    let r = w
        .send(put(&follow(Id::from_bytes([0xee; 16])), &alice))
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = w.send(get(&follow(m.artist_a)).method(Method::PUT)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // Unfollow one; again is fine; the other stays.
    for _ in 0..2 {
        let r = w.send(delete(&follow(m.artist_a), &alice)).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.json()["following"], false);
    }
    let v = w.send(get("/music/follows").token(&alice)).await.json();
    assert_eq!(v["total"], 1);
}

#[tokio::test]
async fn the_routes_are_in_the_openapi_document() {
    let w = world();
    let alice = w.login("alice").await;
    let doc = w.send(get("/openapi.json").token(&alice)).await.json();
    let paths = &doc["paths"];
    assert!(paths["/music/artists/{id}/follow"]["put"].is_object());
    assert!(paths["/music/artists/{id}/follow"]["delete"].is_object());
    assert!(paths["/music/follows"]["get"].is_object());
}

/// What the notice service reads from the in-memory library and follow store of the test.
struct Facts(FakeRepos);

impl Lookup for Facts {
    fn item(&self, id: Id) -> Option<ItemBrief> {
        let r = ItemRepo::by_id(&self.0, id).ok().flatten()?;
        Some(ItemBrief {
            kind: r.kind,
            title: r.title,
            year: r.year,
            parent: r.parent_id,
        })
    }
    fn request(&self, _: Id) -> Option<RequestBrief> {
        None
    }
}

impl NoticeFacts for Facts {
    fn open_titles(&self, _: Id, titles: &[Id]) -> std::collections::HashSet<Id> {
        titles.iter().copied().collect()
    }
    fn may_see(&self, _: Id, rows: &[engine_domain::notice::Notice]) -> Vec<bool> {
        vec![true; rows.len()]
    }
    fn artist_followers(&self, artist: Id) -> Vec<Id> {
        ArtistFollowRepo::followers(&self.0, artist).unwrap()
    }
}

fn notices_of(w: &World) -> (FakeNotices, Notices) {
    let repo = FakeNotices::new();
    let n = Notices::new(NoticesConfig {
        repo: Arc::new(repo.clone()),
        lookup: Arc::new(Facts(w.repos.clone())),
        facts: Arc::new(Facts(w.repos.clone())),
        sink: Arc::new(w.core.hub().clone()),
        clock: Arc::new(|| 5_000),
        quiet: Duration::from_millis(10),
    });
    (repo, n)
}

#[tokio::test]
async fn a_scan_that_adds_an_album_by_a_followed_artist_tells_the_follower_only() {
    let mut w = world();
    let m = add_music(&w);
    let (repo, notices) = notices_of(&w);
    w.app = w.app.clone().layer(Extension(notices.clone()));
    let (alice, bob) = (w.login("alice").await, w.login("bob").await);
    let follow = |id: Id| format!("/music/artists/{id}/follow");
    w.send(put(&follow(m.artist_a), &alice)).await;

    // The scan adds one album of the followed artist and one of the other artist.
    let new = |title: &str, parent: Id| {
        item(
            m.lib,
            engine_domain::ItemKind::Album,
            title,
            &format!("album:{title}"),
            Some(ParentRef::Existing(parent)),
            None,
            vec![],
        )
    };
    let ids = ItemRepo::upsert_batch(
        &w.repos,
        vec![new("Brand New", m.artist_a), new("Elsewhere", m.artist_b)],
    )
    .unwrap();
    notices.on_added(&ids);

    let rows = repo.all();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].user_id, w.alice);
    assert_eq!(rows[0].event, NotifyEvent::NewAlbum);
    assert_eq!(rows[0].item_id, Some(m.artist_a));
    assert_eq!(rows[0].args["title"], "Brand New");
    // Alice sees it in her inbox, Bob does not.
    let v = w.send(get("/me/notices").token(&alice)).await.json();
    assert_eq!(v["notices"].as_array().unwrap().len(), 1);
    assert_eq!(v["notices"][0]["titleKey"], "notice.new_album");
    let v = w.send(get("/me/notices").token(&bob)).await.json();
    assert!(v["notices"].as_array().unwrap().is_empty());

    // After unfollowing, the next album is silent.
    w.send(delete(&follow(m.artist_a), &alice)).await;
    let more = ItemRepo::upsert_batch(&w.repos, vec![new("Later", m.artist_a)]).unwrap();
    notices.on_added(&more);
    assert_eq!(repo.all().len(), 1);
}
